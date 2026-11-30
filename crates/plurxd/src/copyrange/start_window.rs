//! The first presentation window of a shared growing copy, produced and
//! measured without a range to land it in.
//!
//! A Source start answers once its primary generation has produced the
//! requested position plus the transport's forward window
//! ([`super::CopyRangeProduction::wait_eligible`]). The shared-start qualifier
//! needs the same answer for a title nobody is watching: it drives the same
//! child, mux, normalizer and HEVC trace as [`super::fill_copy_gap`] does,
//! applies the same seek-landing and origin projection as the production
//! owner, and stops at the same window rule. Segment media is dropped as it
//! is verified; nothing is written, served or recorded.
use super::{
    meter::HoldMirror, production::landing_failure, spawn_source_generation, CopyClockCensus,
    CopyGenerationOwner, CopyMuxEvent, ObservedCopyMux,
};
use crate::{
    copy_analysis::CopyRecipe, copy_normalization::CopyNormalizationContract,
    prodrun::ProducerSlot, source_input::SourceInput,
};
use plurx_core::domain::MediaFile;
use std::{path::Path, sync::Arc, time::Instant};
use tokio_util::sync::CancellationToken;

/// Where a start stands against its window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartWindowState {
    /// The start would answer now.
    Eligible,
    /// More media is needed.
    Pending,
    /// The copy ended without reaching the requested position.
    PastEnd,
}

/// The rule [`super::CopyRangeProduction::wait_eligible`] applies to a range:
/// some segment is committed, the produced end is past the request, and it
/// leads the request by the forward window or the copy is complete. A
/// complete copy that never passed the request is a seek past its end.
///
/// This is that method's arithmetic restated, because the production owner
/// reads it from a range a rehearsal does not have. `the_window_rule_is_the_
/// production_rule` pins the cases; the rule belongs in one function both
/// call (W4, `copyrange/production.rs`).
pub(crate) fn start_window_state(
    origin_ms: Option<i64>,
    produced_seconds: f64,
    segments: usize,
    complete: bool,
    requested_ms: i64,
    forward_ms: u64,
) -> StartWindowState {
    let Some(origin) = origin_ms.filter(|_| produced_seconds.is_finite()) else {
        return StartWindowState::Pending;
    };
    let end = origin as f64 + produced_seconds * 1000.0;
    let request = requested_ms as f64;
    if segments != 0 && end > request && (end - request >= forward_ms as f64 || complete) {
        StartWindowState::Eligible
    } else if complete {
        StartWindowState::PastEnd
    } else {
        StartWindowState::Pending
    }
}

pub(crate) struct StartWindowRehearsal<'a> {
    pub(crate) file: &'a MediaFile,
    pub(crate) recipe: &'a CopyRecipe,
    pub(crate) contract: Arc<CopyNormalizationContract>,
    /// The head census of the same held object the primary Input reads.
    pub(crate) census: &'a CopyClockCensus,
    pub(crate) memory: Arc<crate::admission::CopyMemoryPermit>,
    /// The request's start position, as the Source start reads it.
    pub(crate) start_seconds: f64,
    /// The transport's forward window (`RollingStartupPolicy::bootstrap_ms`).
    pub(crate) forward_ms: u64,
    pub(crate) runtime_cache: &'a Path,
    pub(crate) stop: &'a CancellationToken,
    /// The start's own deadline. A window not produced by then is the
    /// `copy_range_start_deadline` a viewer's start would report.
    pub(crate) deadline: Instant,
}

/// What the primary generation produced before the start would have answered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StartWindow {
    pub(crate) media_origin_ms: i64,
    /// Media produced from the origin when the window was reached.
    pub(crate) produced_ms: u64,
    pub(crate) segments: usize,
    /// The copy reached its end inside the window (a short title).
    pub(crate) complete: bool,
    /// From the primary child's spawn to the window.
    pub(crate) wall: std::time::Duration,
    pub(crate) eligible_at: Instant,
}

/// Runs one primary generation of `rehearsal.recipe` over `input` until its
/// start window is reached, and returns only after the child, every pipe
/// task and the Input have joined. A refusal carries the producer's own code,
/// exactly as the Source start logs it ("Source copy range window refused").
pub(crate) async fn rehearse_start_window(
    rehearsal: StartWindowRehearsal<'_>,
    input: SourceInput,
) -> Result<StartWindow, String> {
    let StartWindowRehearsal {
        file,
        recipe,
        contract,
        census,
        memory,
        start_seconds,
        forward_ms,
        runtime_cache,
        stop,
        deadline,
    } = rehearsal;
    // The two readings `run_source_growing_owner` and `prepare_source_growing`
    // take of the same request position.
    let requested_ms = (start_seconds * 1000.0).round().clamp(0.0, i64::MAX as f64) as i64;
    let wanted_ms = (start_seconds * 1000.0).round().max(0.0) as i64;
    let prepared = (|| {
        if forward_ms == 0 {
            return Err("copy_range_start_invalid".to_owned());
        }
        let mux = ObservedCopyMux::new(
            contract,
            census.first_dts,
            0,
            recipe.tracks(file),
            recipe.video,
            file.video_codec.as_deref() == Some("hevc"),
            memory,
        )?;
        let args = recipe.args(file, start_seconds).map_err(str::to_owned)?;
        let seek_bootstrap = input.seal_seek_bootstrap_limit(super::SOURCE_SEEK_BOOTSTRAP_BYTES)?;
        Ok((mux, args, seek_bootstrap))
    })();
    let (mut mux, args, seek_bootstrap) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            let _ = input.close_and_wait().await;
            return Err(error);
        }
    };
    let started = Instant::now();
    let mut running = spawn_source_generation(
        input,
        &file.path,
        &args,
        runtime_cache,
        CopyGenerationOwner::Rehearsal,
        Arc::new(ProducerSlot::new()),
    )
    .await?;
    let mut origin = None;
    let mut seconds = 0.0_f64;
    let mut segments = 0_usize;
    let mut init_seen = false;
    let mut reached = None;
    let observed = async {
        let expires = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline));
        tokio::pin!(expires);
        // Applies one step's events and says whether the window is reached.
        let mut apply = |events: Vec<CopyMuxEvent>| -> Result<bool, String> {
            for event in events {
                match event {
                    CopyMuxEvent::Init { .. } => {
                        if std::mem::replace(&mut init_seen, true) {
                            return Err("copy_init_contract_changed".to_owned());
                        }
                    }
                    CopyMuxEvent::Origin {
                        first_packet,
                        canonical_dts,
                        av_dts,
                        timescale,
                    } => {
                        census.verify_seek_landing(first_packet, wanted_ms)?;
                        origin =
                            Some(census.media_origin_ms(canonical_dts, 0, av_dts, timescale)?);
                        seek_bootstrap.verified_landing();
                    }
                    // The kernel verified this segment against its canonical
                    // rows before emitting it; only its span is kept.
                    CopyMuxEvent::Segment(output) => {
                        seconds += output.segment.seconds;
                        segments += 1;
                    }
                }
                if reached.is_none()
                    && start_window_state(
                        origin,
                        seconds,
                        segments,
                        false,
                        requested_ms,
                        forward_ms,
                    ) == StartWindowState::Eligible
                {
                    reached = Some(Instant::now());
                }
            }
            Ok(reached.is_some())
        };
        loop {
            let pipes = running
                .pipes
                .as_mut()
                .ok_or("copy_output_readers_missing")?;
            let event = tokio::select! {biased;
                ()=stop.cancelled()=>return Err("copy_range_cancelled".to_owned()),
                ()=&mut expires=>return Err("copy_range_start_deadline".to_owned()),
                event=pipes.next()=>event.ok_or("copy_output_readers_lost")?,
            };
            let eof = pipes.all_eof();
            // No stall rule judges a rehearsal, so its memory wait is not
            // mirrored; its stop token ends that wait.
            let pause = HoldMirror::default();
            let step_stop = stop.child_token();
            let (events, _) = {
                let step = mux.step(event, &step_stop, &pause);
                tokio::pin!(step);
                tokio::select! { biased;
                    () = &mut expires => {
                        step_stop.cancel();
                        let _ = step.await;
                        return Err("copy_range_start_deadline".to_owned());
                    }
                    result = &mut step => result?,
                }
            };
            let cut = super::observed::cuts(&events);
            let at_window = apply(events)?;
            mux.after_apply(cut).await;
            if at_window {
                return Ok(false);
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
            ()=stop.cancelled()=>return Err("copy_range_cancelled".to_owned()),
            ()=&mut expires=>return Err("copy_range_start_deadline".to_owned()),
            status=running.registration.wait_child_exit()=>status,
        };
        if !status.success() {
            return Err("copy_child_failed".into());
        }
        running.join_completed_outputs().await?;
        if Instant::now() >= deadline {
            return Err("copy_range_start_deadline".to_owned());
        }
        let (tail, _) = mux.finish()?;
        apply(tail)?;
        Ok::<_, String>(true)
    }
    .await;
    let observed = observed.map_err(|error| landing_failure(&seek_bootstrap, error));
    // Retirement, every pipe task, the Input and the reap join here, on
    // success, early stop and failure alike.
    let settled = running.settle(matches!(observed, Ok(true))).await;
    let complete = observed?;
    let receipt = settled?;
    if complete && !receipt.exit_success() {
        return Err("copy_child_failed".into());
    }
    match start_window_state(
        origin,
        seconds,
        segments,
        complete,
        requested_ms,
        forward_ms,
    ) {
        StartWindowState::Eligible => Ok(StartWindow {
            media_origin_ms: origin.unwrap_or(0),
            produced_ms: (seconds * 1000.0).round().max(0.0) as u64,
            segments,
            complete,
            wall: reached.unwrap_or_else(Instant::now).duration_since(started),
            eligible_at: reached.unwrap_or_else(Instant::now),
        }),
        // A complete copy that never passed the request, as the production
        // owner answers it.
        StartWindowState::PastEnd | StartWindowState::Pending => {
            Err("copy_range_seek_past_end".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{start_window_state, StartWindowState::*};

    /// The cases `CopyRangeProduction::wait_eligible` decides
    /// (`copyrange/production.rs`), one per branch of its condition.
    #[test]
    fn the_window_rule_is_the_production_rule() {
        // Nothing projected yet, or no segment committed: wait.
        assert_eq!(start_window_state(None, 60.0, 4, false, 0, 16_000), Pending);
        assert_eq!(
            start_window_state(Some(0), 0.0, 0, false, 0, 16_000),
            Pending
        );
        // The forward window is measured from the request, not the origin.
        assert_eq!(
            start_window_state(Some(0), 15.9, 2, false, 0, 16_000),
            Pending
        );
        assert_eq!(
            start_window_state(Some(0), 16.0, 2, false, 0, 16_000),
            Eligible
        );
        // Avatar 6751 in Safari (2026-11-28): a resume at 17.9 s against a
        // copy anchored at 0 needs 17,897 + 48,000 ms; 22 s is not it.
        assert_eq!(
            start_window_state(Some(0), 22.022, 2, false, 17_897, 48_000),
            Pending
        );
        assert_eq!(
            start_window_state(Some(0), 65.897, 6, false, 17_897, 48_000),
            Eligible
        );
        // A B-frame head projects a negative origin.
        assert_eq!(
            start_window_state(Some(-83), 16.0, 2, false, 0, 16_000),
            Pending
        );
        // A short title is eligible once complete and past the request.
        assert_eq!(
            start_window_state(Some(0), 9.0, 1, true, 0, 48_000),
            Eligible
        );
        // A complete copy that ends at or before the request refuses.
        assert_eq!(
            start_window_state(Some(0), 9.0, 1, true, 9_000, 48_000),
            PastEnd
        );
        assert_eq!(
            start_window_state(Some(0), 0.0, 0, true, 0, 48_000),
            PastEnd
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
#[path = "start_window_tests.rs"]
mod engine_tests;
