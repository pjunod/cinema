//! One Analysis-owned generation of the observed copy engine. It produces the
//! canonical rows a playback range left unobserved: the same recipe, mux,
//! normalizer and companion verification, with nothing kept for serving.
use super::{
    production::landing_failure, run_source_census, spawn_source_generation, CopyClockCensus,
    CopyGenerationOwner, CopyMuxEvent, ObservedCopyMux,
};
use crate::{
    copy_analysis::{AnalysisCopyRows, CopyRecipe, CopyRowInspection},
    copy_normalization::CopyNormalizationContract,
    prodrun::ProducerSlot,
    source_input::{SourceInput, SourceSeekBootstrap},
};
use plurx_core::{
    domain::MediaFile,
    fmp4::Init,
    hevc_configuration::RangeInspection,
    segplan::{
        ranges::{RangeBoundaries, RangeGap},
        IndexRow,
    },
    store::analysis_coordination::AnalysisPhysicalPhase,
};
use std::{future::Future, path::Path, sync::Arc};
use tokio_util::sync::CancellationToken;

pub(crate) struct CopyGapFill<'a> {
    pub(crate) file: &'a MediaFile,
    pub(crate) recipe: &'a CopyRecipe,
    /// The exact phase whose active custody every Input here reads under.
    pub(crate) phase: &'a AnalysisPhysicalPhase,
    /// What the rows already observed for this source were produced under.
    /// None when nothing has been observed: this generation's own head then
    /// establishes the contract instead of being checked against one.
    pub(crate) init_contract_sha256: Option<&'a str>,
    pub(crate) canonical_title_start: u64,
    pub(crate) timescale: u32,
    pub(crate) gap: RangeGap,
    pub(crate) max_rows: usize,
    pub(crate) runtime_cache: &'a Path,
    /// The phase's loss token. There is no deadline: a paused budget waits.
    pub(crate) stop: &'a CancellationToken,
    /// Requested work wants this source's reader. A fill that must wait for
    /// copy memory gives it up at once ([`CopyGapFillError::Yielded`]). One
    /// that has cut rows past the gap's start ends at the next segment
    /// boundary and returns them, as a fill that reached an observed row
    /// does, so the rows stand and the remaining gap is filled later.
    pub(crate) yield_turn: Option<&'a CancellationToken>,
    /// Read to the gap's end once reading starts, whoever asks. The wait for
    /// copy memory still gives way: nothing has been read then.
    pub(crate) read_through: bool,
    /// The node's copy memory pool; a gap fill is a copy, and counts.
    pub(crate) copy_memory: &'a Arc<crate::admission::CopyMemoryPool>,
}

#[derive(Debug)]
pub(crate) enum CopyGapFillError {
    /// This attempt did not finish; the observations already held stand.
    Failed(String),
    /// The source no longer produces what the held observations bind.
    Contradicted(String),
    /// Requested work took the reader before this fill read anything: not an
    /// attempt, and nothing is lost.
    Yielded,
    /// This gap can never be filled by repeating the same generation: the
    /// answer is a property of the file, not of this attempt.
    Refused(String),
    /// This title holds a segment no copy index can hold. Every read of this
    /// revision that reaches it stops there: with any soundtrack when its
    /// keyframes are too far apart, else with this one.
    Unindexable(&'static str),
    /// The container cannot be entered where this gap starts: the seek landed
    /// too far from it. Repeating the seek changes nothing, but a read from
    /// the title's start needs none.
    Unseekable(String),
    /// The first segment after the seek is over-long, which may be the
    /// landing's doing. Repeating the seek meets it again; only a read from
    /// the title's start can tell whether it is the file's own.
    Unjudged(&'static str),
}

use super::observed::{KEYFRAMES_TOO_FAR, TARGET_EXCEEDED};

/// What the reason a generation stopped says about its gap. The first segment
/// after a seek may owe its span to the landing, so an over-long one there is
/// not judged by this read. It is the file's own when the generation began at
/// the title's start, or had already cut a segment past the gap's start, and
/// every read was served: a read that failed can lose the keyframe that would
/// have ended the segment, so that is an attempt that failed too. A read the
/// seek's own allowance refused (`seek_refused`) recurs with the seek, so it
/// leaves the first segment unjudged like any other landing.
fn generation_failure(
    gap: RangeGap,
    past_start: bool,
    read_failed: bool,
    seek_refused: bool,
    reason: String,
) -> CopyGapFillError {
    let code = match reason.as_str() {
        KEYFRAMES_TOO_FAR => KEYFRAMES_TOO_FAR,
        TARGET_EXCEEDED => TARGET_EXCEEDED,
        _ => return failure(reason),
    };
    let landing = gap.start.is_some() && !past_start;
    if read_failed && !(landing && seek_refused) {
        CopyGapFillError::Failed("copy_source_read_failed".into())
    } else if landing {
        CopyGapFillError::Unjudged(code)
    } else {
        CopyGapFillError::Unindexable(code)
    }
}

/// Causes that recur on every repeat of the same generation, so a retry only
/// spends another phase. Anything else (an I/O error, a lost reader, a
/// cancelled phase) is this attempt's and is retried.
fn failure(reason: String) -> CopyGapFillError {
    match reason.as_str() {
        // The seek landed beyond the bootstrap allowance (sparse cues), or
        // landed after the gap's first missing row.
        "copy_sync_unverified" | "copy_fill_landed_late" => {
            CopyGapFillError::Unseekable(reason)
        }
        // More rows than one index blob can hold.
        "copy_range_row_limit"
        // The container exposes no format start to place a seek against.
        | "copy_clock_unknown"
        // The muxer wrote a second init: the decoder contract changed.
        | "copy_init_contract_changed"
        // The head needs more of the file than the census may read.
        | "copy_head_source_ceiling"
        // The source's fragments outgrow the copy's in-memory pairing hold.
        | "copy_range_input_limit"
        // The child's output pipes fell out of step: its protocol, not this
        // attempt.
        | "copy_observation_skew"
        | "hevc_configuration_unsupported" => CopyGapFillError::Refused(reason),
        // The held object changed after the phase resolved it.
        "source changed after cluster index resolution" => {
            CopyGapFillError::Contradicted(reason)
        }
        _ => CopyGapFillError::Failed(reason),
    }
}

enum FillEnd {
    /// A row at or past the gap's end was verified: the child is retired.
    NextObservedRow,
    /// Requested work asked for the reader after rows were held: the child is
    /// retired and the rows cut so far are returned.
    Yielded,
    Eof(Option<RangeInspection>),
}

/// Resolves once `turn` is cancelled; never without one.
async fn turn_requested(turn: Option<&CancellationToken>) {
    match turn {
        Some(turn) => turn.cancelled().await,
        None => std::future::pending().await,
    }
}

struct FillBatch<'a> {
    census: &'a CopyClockCensus,
    seek_bootstrap: &'a SourceSeekBootstrap,
    wanted_ms: i64,
    max_rows: usize,
    raw_init: Option<Arc<Init>>,
    init: Option<Arc<Init>>,
    rows: Vec<IndexRow>,
    row_inspections: Vec<CopyRowInspection>,
}
impl FillBatch<'_> {
    fn apply(&mut self, events: Vec<CopyMuxEvent>) -> Result<(), String> {
        for event in events {
            match event {
                CopyMuxEvent::Init {
                    raw_canonical,
                    canonical,
                    ..
                } => {
                    self.raw_init = Some(raw_canonical);
                    if self.init.replace(canonical).is_some() {
                        return Err("copy_init_contract_changed".into());
                    }
                }
                CopyMuxEvent::Origin { first_packet, .. } => {
                    self.census
                        .verify_seek_landing(first_packet, self.wanted_ms)?;
                    self.seek_bootstrap.verified_landing();
                }
                // The kernel verified this segment's AV companion against its
                // canonical rows before emitting it. Only now is the AV dropped.
                CopyMuxEvent::Segment(output) => {
                    if self.rows.len().saturating_add(output.segment.rows.len()) > self.max_rows {
                        return Err("copy_range_row_limit".into());
                    }
                    self.rows.extend(output.segment.rows);
                    self.row_inspections.extend(output.row_inspections);
                }
            }
        }
        Ok(())
    }
}

/// Where a generation that fills `gap` asks its child to start, in film
/// milliseconds from the container's format start. The gap's first missing
/// row begins at `gap.start`; a keyframe presented later than that decode
/// time lands the seek on the row before it, which is then compared for
/// equality with the row already observed there.
fn fill_start_ms(
    census: &CopyClockCensus,
    gap: RangeGap,
    canonical_title_start: u64,
    timescale: u32,
) -> Result<i64, String> {
    match gap.start {
        None => Ok(0),
        Some(ticks) => census
            .media_origin_ms(ticks, canonical_title_start, 0, timescale)
            .map(|start| start.max(0)),
    }
}

/// Whether the rows cut so far reach past the gap's start, so ending the fill
/// now leaves a shorter gap. A seeked fill can land on the observed row
/// before the gap; ending on that overlap alone would leave the gap open.
fn progressed(gap: RangeGap, canonical_title_start: u64, rows: &[IndexRow]) -> bool {
    let start = gap.start.unwrap_or(canonical_title_start);
    rows.last()
        .is_some_and(|row| row.dts.saturating_add(row.duration) > start)
}

fn reached(gap: RangeGap, rows: &[IndexRow]) -> bool {
    gap.end
        .is_some_and(|end| rows.last().is_some_and(|row| row.dts >= end))
}

/// Runs the head census and one primary generation, both owned by `phase`,
/// and returns only after every child, pipe task and Input has joined.
/// `open` yields a fresh background Input of the exact held object, read
/// under the phase's budget; each Input serves one child.
pub(crate) async fn fill_copy_gap<Open, Opening>(
    fill: CopyGapFill<'_>,
    mut open: Open,
) -> Result<AnalysisCopyRows, CopyGapFillError>
where
    Open: FnMut() -> Opening,
    Opening: Future<Output = Result<SourceInput, String>>,
{
    use CopyGapFillError::{Contradicted, Failed};
    let file = fill.file;
    let failed = failure;
    let video = fill.recipe.video;
    // Before the head is read, so a wait discards no work. As the rest of
    // this fill, the wait has no deadline of its own: it ends when the memory
    // is free or the phase is lost. Live copies are served first.
    let charge = crate::copyrange::admission_charge(
        file.size,
        file.duration_ms,
        fill.recipe.tracks(file).audio_bits_per_second,
    );
    // Biased: memory that is free now is taken even when a turn is already
    // requested, so the fill cuts rows and yields at a segment boundary; only
    // a fill that would actually wait for memory gives the reader up at once.
    let memory = tokio::select! {
        biased;
        memory = fill.copy_memory.acquire(
            charge,
            crate::admission::CopyPriority::Background,
            tokio::time::Instant::now() + std::time::Duration::from_secs(365 * 24 * 3600),
        ) => Arc::new(memory.map_err(|refusal| match refusal {
            // More than this node can hold even alone: a property of the file.
            crate::admission::CopyMemoryRefusal::OverCeiling => failed("copy_range_input_limit".into()),
            crate::admission::CopyMemoryRefusal::Busy => failed("copy_memory_unavailable".into()),
        })?),
        () = fill.stop.cancelled() => return Err(failed("copy_range_cancelled".into())),
        () = turn_requested(fill.yield_turn) => return Err(CopyGapFillError::Yielded),
    };
    let census = run_source_census(
        open().await.map_err(failed)?,
        fill.phase.source.object_version.clone(),
        file,
        video,
        CopyGenerationOwner::Analysis { phase: fill.phase },
        Arc::new(ProducerSlot::new()),
        fill.runtime_cache,
        None,
        fill.stop,
    )
    .await
    .map_err(failed)?;
    if census.format_start.is_none() {
        return Err(failed("copy_clock_unknown".into()));
    }
    let contract = Arc::new(
        CopyNormalizationContract::from_head(
            file,
            video,
            &census.raw_canonical_init,
            &census.raw_canonical_fragment,
        )
        .map_err(|error| Failed(error.to_string()))?,
    );
    if fill
        .init_contract_sha256
        .is_some_and(|held| held != contract.init_contract_sha256())
    {
        return Err(Contradicted("copy_init_contract_changed".into()));
    }
    let wanted_ms = fill_start_ms(
        &census,
        fill.gap,
        fill.canonical_title_start,
        fill.timescale,
    )
    .map_err(Failed)?;
    let mut mux = ObservedCopyMux::new(
        Arc::clone(&contract),
        census.first_dts,
        fill.canonical_title_start,
        fill.recipe.tracks(file),
        video,
        plurx_core::transcode::copy_inspects_hevc(file),
        memory,
    )
    .map_err(Failed)?;
    let args = fill
        .recipe
        .args(file, wanted_ms as f64 / 1000.0)
        .map_err(|error| Failed(error.into()))?;
    // The census Input and its readers are joined. A seeked start may read
    // only the bounded bootstrap allowance until its landing is verified.
    let input = open().await.map_err(failed)?;
    let seek_bootstrap = match input.seal_seek_bootstrap_limit(super::SOURCE_SEEK_BOOTSTRAP_BYTES) {
        Ok(handle) => handle,
        Err(error) => {
            let _ = input.close_and_wait().await;
            return Err(Failed(error));
        }
    };
    let reads = input.served_reads();
    let mut running = spawn_source_generation(
        input,
        &file.path,
        &args,
        fill.runtime_cache,
        CopyGenerationOwner::Analysis { phase: fill.phase },
        Arc::new(ProducerSlot::new()),
    )
    .await
    .map_err(Failed)?;
    let mut batch = FillBatch {
        census: &census,
        seek_bootstrap: &seek_bootstrap,
        wanted_ms,
        max_rows: fill.max_rows,
        raw_init: None,
        init: None,
        rows: Vec::new(),
        row_inspections: Vec::new(),
    };
    let observed = async {
        loop {
            let pipes = running
                .pipes
                .as_mut()
                .ok_or("copy_output_readers_missing")?;
            // The batch holds only whole segments, so a yield between events
            // returns a prefix that ends on a segment boundary, and only once
            // that prefix shortens the gap.
            let event = tokio::select! {biased;
                ()=fill.stop.cancelled()=>return Err("copy_range_cancelled".to_owned()),
                ()=turn_requested(fill.yield_turn),
                    if !fill.read_through
                        && progressed(fill.gap, fill.canonical_title_start, &batch.rows) => {
                    return Ok(FillEnd::Yielded);
                }
                event=pipes.next()=>event.ok_or("copy_output_readers_lost")?,
            };
            let eof = pipes.all_eof();
            // No stall rule judges a gap fill, so its memory wait is not
            // mirrored; the fill's phase stop ends that wait.
            let (events, _) = mux
                .step(event, fill.stop, &super::meter::HoldMirror::default())
                .await?;
            let cut = super::observed::cuts(&events);
            // The batch keeps only rows and inspections (bounded by
            // max_rows); the segment's media is dropped with `events`.
            batch.apply(events)?;
            mux.after_apply(cut).await;
            if reached(fill.gap, &batch.rows) {
                return Ok(FillEnd::NextObservedRow);
            }
            if eof {
                break;
            }
        }
        running
            .slot
            .request_registered_completion(&running.registration)
            .await
            .map_err(|_| "copy_reap_unavailable".to_owned())?;
        let status = tokio::select! {biased;
            ()=fill.stop.cancelled()=>return Err("copy_range_cancelled".to_owned()),
            status=running.registration.wait_child_exit()=>status,
        };
        if !status.success() {
            return Err("copy_child_failed".into());
        }
        running.join_completed_outputs().await?;
        let (tail, inspection) = mux.finish()?;
        batch.apply(tail)?;
        Ok::<_, String>(FillEnd::Eof(inspection))
    }
    .await;
    let observed = observed.map_err(|error| landing_failure(&seek_bootstrap, error));
    // Asked before retirement, which may cut a read the child still wants.
    let read_failed = reads.failed();
    // Retirement, every pipe task, the Input and the reap join here, on
    // success, early stop and failure alike, before the phase can finish.
    let settled = running
        .settle(matches!(observed, Ok(FillEnd::Eof(_))))
        .await;
    let past_start = progressed(fill.gap, fill.canonical_title_start, &batch.rows);
    let seek_refused = seek_bootstrap.refused_read();
    let end = observed.map_err(|reason| {
        generation_failure(fill.gap, past_start, read_failed, seek_refused, reason)
    })?;
    let receipt = settled.map_err(Failed)?;
    let (eof, inspection) = match end {
        FillEnd::Eof(inspection) => {
            if !receipt.exit_success() {
                return Err(Failed("copy_child_failed".into()));
            }
            (true, inspection)
        }
        FillEnd::NextObservedRow | FillEnd::Yielded => (false, None),
    };
    let FillBatch {
        raw_init,
        init,
        rows,
        row_inspections,
        ..
    } = batch;
    let raw_init = raw_init.ok_or_else(|| Failed("copy_init_missing".into()))?;
    let init = init.ok_or_else(|| Failed("copy_init_missing".into()))?;
    let first = rows
        .first()
        .ok_or_else(|| Failed("copy_fill_empty".into()))?
        .dts;
    // The generation must cover the gap's first missing row itself; a later
    // landing would leave it open and repeat identically on every retry.
    if first > fill.gap.start.unwrap_or(fill.canonical_title_start) {
        return Err(failed("copy_fill_landed_late".into()));
    }
    let begins_title = first == fill.canonical_title_start;
    Ok(AnalysisCopyRows {
        raw_init,
        init,
        source_origin: census.first_dts,
        canonical_title_start: fill.canonical_title_start,
        rows,
        boundaries: RangeBoundaries { begins_title, eof },
        inspection,
        row_inspections,
        promotion: contract.promotion().clone(),
        retains_parameter_sets: video.retains_hevc_parameter_sets(),
    })
}

#[cfg(test)]
mod failure_tests {
    use plurx_core::fmp4::CutClass;
    use plurx_core::segplan::{ranges::RangeGap, IndexRow};

    fn row(dts: u64, duration: u64) -> IndexRow {
        IndexRow {
            dts,
            first_cto: None,
            duration,
            bytes: 0,
            video_bytes: 0,
            class: CutClass::CleanIdr,
        }
    }

    /// A yield ends a fill only after it cut a row past the gap's start: the
    /// observed row a seek lands on before the gap is not progress, and
    /// ending on it alone would leave the same gap open and charge a retry.
    #[test]
    fn a_yield_waits_for_rows_past_the_gap_start() {
        let gap = RangeGap {
            start: Some(1000),
            end: None,
        };
        assert!(!super::progressed(gap, 0, &[]));
        assert!(!super::progressed(gap, 0, &[row(500, 500)]));
        assert!(super::progressed(gap, 0, &[row(500, 500), row(1000, 500)]));
        let title = RangeGap {
            start: None,
            end: None,
        };
        assert!(!super::progressed(title, 0, &[]));
        assert!(super::progressed(title, 0, &[row(0, 500)]));
    }

    /// A source whose fragments outgrow the pairing hold refuses every
    /// repeat of the same generation: a gap fill must not retry it each phase.
    #[test]
    fn an_input_limit_is_refused_not_retried() {
        assert!(matches!(
            super::failure("copy_range_input_limit".into()),
            super::CopyGapFillError::Refused(_)
        ));
        assert!(matches!(
            super::failure("copy_observation_skew".into()),
            super::CopyGapFillError::Refused(_)
        ));
        assert!(matches!(
            super::failure("copy_output_readers_lost".into()),
            super::CopyGapFillError::Failed(_)
        ));
    }

    /// An over-long segment ends the title's index, except in the first
    /// segment after a seek: its span may be the landing's.
    #[test]
    fn an_over_long_segment_is_the_files_own_unless_a_seek_landed_in_it() {
        use super::CopyGapFillError::{Failed, Unindexable, Unjudged};
        let judge = |start, past_start, read_failed, seek_refused, code: &str| {
            let gap = RangeGap { start, end: None };
            super::generation_failure(gap, past_start, read_failed, seek_refused, code.into())
        };
        for code in ["copy_keyframes_too_far", "copy_target_exceeded"] {
            for (start, past_start) in [(None, false), (Some(1000), true)] {
                assert!(matches!(
                    judge(start, past_start, false, false, code),
                    Unindexable(found) if found == code
                ));
                // A read that failed may have lost the keyframe: no verdict.
                for seek_refused in [false, true] {
                    assert!(matches!(
                        judge(start, past_start, true, seek_refused, code),
                        Failed(_)
                    ));
                }
            }
            assert!(matches!(
                judge(Some(1000), false, false, false, code),
                Unjudged(found) if found == code
            ));
            assert!(matches!(
                judge(Some(1000), false, true, false, code),
                Failed(_)
            ));
            // The seek's allowance refuses the same read at every repeat.
            assert!(matches!(
                judge(Some(1000), false, true, true, code),
                Unjudged(_)
            ));
        }
        assert!(matches!(
            judge(None, true, false, false, "copy_output_readers_lost"),
            Failed(_)
        ));
    }
}
