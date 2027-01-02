//! The provisional head of a text translation: the lines around the playhead,
//! read and translated while the whole source track is still being extracted.
//!
//! The translation job needs the whole track, and on a busy disk reading one
//! can take a minute or wait its turn for longer. The lines near the viewer
//! are a few small reads. As for speech ([`crate::subtitle_translation::head`])
//! they only fill the wait: they live in this node's memory, are never
//! coverage or part of the saved track, and a published line replaces them.
use super::{
    artifacts, engine,
    text::{self, TextCue},
    TextWorker,
};
use plurx_core::{domain::MediaFile, store::subtitle_translation::TranslationCue};
use std::{
    collections::BTreeMap,
    future::Future,
    path::{Path, PathBuf},
    sync::{atomic::AtomicUsize, Arc},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

/// How much is read at a time. Short, because the first read is the wait.
const SPAN_SECONDS: i64 = 60;
/// How far ahead of the viewer the head runs before it pauses.
const AHEAD_MS: i64 = 180_000;
/// With less than this read ahead, a read asks as the viewer's own work, which
/// background work makes room for. Beyond it, it only takes what is spare.
const SOON_MS: i64 = 30_000;
const SLICE: usize = 8;
const PAUSE: Duration = Duration::from_secs(2);
/// How long one read waits for a CPU thread.
const CPU_WAIT: Duration = Duration::from_secs(5);
const NO_CAPACITY: &str = "waiting_for_playback_capacity";
/// Failures in a row after which the viewer simply waits for the track.
const ATTEMPTS: usize = 3;
/// A track that is already extracted links at once and needs no head.
const SETTLE: Duration = Duration::from_millis(500);

/// A source line: when it shows, and what it says.
type Line = (i64, i64, String);

/// Keep translated lines ready from the playhead onwards until dropped.
/// `playhead` answers where the viewer is, or `None` once they left.
/// Returns whether it gave up on a viewer who is still there. Only a track
/// with an index can be read a little at a time; others wait for the whole.
pub async fn fill<P, F>(
    state: &TextWorker<'_>,
    file: &MediaFile,
    index: i64,
    operation_id: &str,
    playhead: P,
) -> bool
where
    P: Fn() -> F,
    F: Future<Output = Result<Option<i64>, String>>,
{
    if !crate::subtitle_ranges::indexed_text(file, index) {
        return true;
    }
    tokio::time::sleep(SETTLE).await;
    let started = Instant::now();
    // Dropping this future stops an inference already on its own thread.
    let cancel = CancellationToken::new();
    let _stop = cancel.clone().drop_guard();
    let bundle = match artifacts::inspect(&state.local.models.root, &cancel).await {
        Ok(bundle) => Arc::new(bundle),
        Err(why) => {
            tracing::debug!(why, "no text model for provisional subtitle lines");
            return true;
        }
    };
    let span = crate::subtitles::bounded_window_seconds(SPAN_SECONDS);
    let translated = AtomicUsize::new(0);
    run(
        playhead,
        |anchor, soon| read(state, file, index, anchor, span, soon),
        |cues| {
            let first = translated.load(std::sync::atomic::Ordering::Relaxed) == 0;
            translate(state, Arc::clone(&bundle), cues, first, &cancel)
        },
        |cues| {
            if translated.swap(cues.len(), std::sync::atomic::Ordering::Relaxed) == 0 {
                tracing::info!(
                    target: "plurxd::subtitle_ttfc",
                    operation_id,
                    file_id = file.id,
                    elapsed_ms = started.elapsed().as_millis(),
                    "first provisional text subtitle lines readable"
                );
            }
            state.local.models.translation.heads.set(operation_id, cues);
        },
        span * 1_000,
        file.duration_ms.unwrap_or(i64::MAX),
    )
    .await
}

async fn run<P, PF, R, RF, T, TF>(
    playhead: P,
    read: R,
    translate: T,
    publish: impl Fn(Vec<TranslationCue>),
    span_ms: i64,
    duration_ms: i64,
) -> bool
where
    P: Fn() -> PF,
    PF: Future<Output = Result<Option<i64>, String>>,
    R: Fn(i64, bool) -> RF,
    RF: Future<Output = Result<Vec<TextCue>, String>>,
    T: Fn(Vec<TextCue>) -> TF,
    TF: Future<Output = Result<Vec<TextCue>, String>>,
{
    let mut lines = BTreeMap::<Line, Option<TextCue>>::new();
    // The unbroken stretch already read around the viewer.
    let (mut from, mut to) = (0, 0);
    let mut failures = 0;
    let mut waited = false;
    while failures < ATTEMPTS {
        let at = match playhead().await {
            Ok(Some(at)) => at,
            Ok(None) => return false,
            Err(why) => {
                failures += 1;
                tracing::info!(why, failures, "the viewer's position could not be read");
                tokio::time::sleep(PAUSE).await;
                continue;
            }
        };
        if at < from || at >= to {
            // Whole seconds: that is what a window is read from.
            (from, to) = (at / 1_000 * 1_000, at / 1_000 * 1_000);
        }
        let next: Vec<_> = lines
            .iter()
            .filter(|((_, end, _), done)| done.is_none() && *end > at)
            .filter(|((start, _, _), _)| *start < to)
            .map(|(line, _)| line.clone())
            .take(SLICE)
            .collect();
        let step = if !next.is_empty() {
            let cues = next
                .iter()
                .enumerate()
                .map(|(index, (start_ms, end_ms, text))| TextCue {
                    id: index.to_string(),
                    start_ms: *start_ms,
                    end_ms: *end_ms,
                    text: text.clone(),
                })
                .collect();
            translate(cues).await.map(|output| {
                for (line, cue) in next.into_iter().zip(output) {
                    lines.insert(line, Some(cue));
                }
                publish(
                    lines
                        .values()
                        .flatten()
                        .map(|cue| TranslationCue {
                            cue_id: cue.id.clone(),
                            start_ms: cue.start_ms,
                            end_ms: cue.end_ms,
                            text: cue.text.clone(),
                        })
                        .collect(),
                );
            })
        } else if to >= duration_ms || to - at >= AHEAD_MS {
            tokio::time::sleep(PAUSE).await;
            Ok(())
        } else {
            read(to / 1_000, to - at < SOON_MS).await.map(|cues| {
                for cue in cues {
                    lines
                        .entry((cue.start_ms, cue.end_ms, cue.text))
                        .or_default();
                }
                to += span_ms;
            })
        };
        match step {
            Ok(()) => failures = 0,
            // A busy server is a wait: nothing is wrong with the track.
            Err(why) if why == NO_CAPACITY || crate::subtitles::is_sidecar_pending_error(&why) => {
                if !std::mem::replace(&mut waited, true) {
                    tracing::info!(why, "provisional subtitle lines wait for the server");
                }
                tokio::time::sleep(PAUSE).await;
            }
            Err(why) => {
                failures += 1;
                tracing::info!(why, failures, "no provisional subtitle lines this time");
                tokio::time::sleep(PAUSE).await;
            }
        }
    }
    true
}

/// Removes the window's file however its reader ends.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn read(
    state: &TextWorker<'_>,
    file: &MediaFile,
    index: i64,
    anchor_seconds: i64,
    span_seconds: i64,
    soon: bool,
) -> Result<Vec<TextCue>, String> {
    let access = state.source.open_access();
    crate::source_custody::with_request(
        access.foreground_source_request(file, "subtitle-text-head"),
        read_window(
            state.subs_dir,
            access.flight_admission().cloned(),
            file,
            index,
            anchor_seconds,
            span_seconds,
            soon,
        ),
    )
    .await
}

pub(crate) async fn read_window(
    subs_dir: &Path,
    admission: Option<crate::subtitle_source::FlightAdmission>,
    file: &MediaFile,
    index: i64,
    anchor_seconds: i64,
    span_seconds: i64,
    soon: bool,
) -> Result<Vec<TextCue>, String> {
    tokio::fs::create_dir_all(subs_dir)
        .await
        .map_err(|error| error.to_string())?;
    let scratch = Scratch(subs_dir.join(format!(".tmp-{}.vtt", uuid::Uuid::new_v4())));
    let window =
        crate::subtitles::extract_vtt_window(&scratch.0, file, index, anchor_seconds, span_seconds);
    match admission {
        Some(admission) => {
            let admissions = admission.admissions().clone();
            let read = if soon {
                crate::subtitles::with_viewer_steps(admission, CPU_WAIT, window).await
            } else {
                crate::subtitles::with_companion_steps(admission, CPU_WAIT, window).await
            };
            read.map_err(|why| {
                // What was in the way, for the node log.
                let threads = admissions.software_in_use();
                let waiting = admissions.live_is_waiting();
                format!("{why} ({threads} threads in use, a viewer waiting: {waiting})")
            })?;
        }
        None => window.await?,
    }
    let bytes = plurx_core::fs_secure::read_bounded_regular(&scratch.0, text::MAX_BYTES as u64)
        .await
        .map_err(|error| error.to_string())?;
    match text::parse(&bytes) {
        // Nobody speaks here.
        Err(why) if why == "subtitle_has_no_text" => Ok(Vec::new()),
        parsed => parsed,
    }
}

async fn translate(
    state: &TextWorker<'_>,
    bundle: Arc<artifacts::VerifiedBundle>,
    cues: Vec<TextCue>,
    first: bool,
    cancel: &CancellationToken,
) -> Result<Vec<TextCue>, String> {
    let transcode = state.local.transcode;
    transcode.note_viewer_text();
    // As for the job's own slices: only the first asks other work to yield.
    let admission = if first {
        transcode
            .admit_viewer_text(cancel)
            .await
            .filter(|admission| transcode.speech_capacity_available(admission))
    } else {
        transcode.admit_speech().await
    };
    let admission = Arc::new(admission.ok_or(NO_CAPACITY)?);
    let stop = cancel.child_token();
    let expected = cues.len();
    let inference = engine::translate_with_progress(
        bundle,
        cues,
        stop.clone(),
        admission.clone(),
        Arc::default(),
    );
    tokio::pin!(inference);
    let output = tokio::select! {
        output = &mut inference => output?,
        () = crate::subtitle_transcription::watch_speech_capacity(transcode, &admission) => {
            stop.cancel();
            let _ = inference.await;
            return Err(NO_CAPACITY.into());
        }
    };
    if output.len() != expected {
        return Err("output_invalid".into());
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A film with one line every ten seconds.
    fn window(anchor: i64, span: i64) -> Vec<TextCue> {
        (0..60)
            .map(|index| index * 10)
            .filter(|start| *start + 5 > anchor && *start < anchor + span)
            .map(|start| TextCue {
                id: String::new(),
                start_ms: start * 1_000,
                end_ms: start * 1_000 + 5_000,
                text: format!("{start}"),
            })
            .collect()
    }

    #[derive(Default)]
    struct Seen {
        reads: Mutex<Vec<i64>>,
        soon: Mutex<Vec<bool>>,
        slices: Mutex<Vec<Vec<i64>>>,
        published: Mutex<Vec<i64>>,
        gave_up: bool,
    }

    /// Runs the head with the viewer at each position in turn, then gone.
    async fn watch(positions: Vec<i64>, failing_reads: usize) -> Seen {
        let positions = positions.into_iter().map(|at| Ok(Some(at))).collect();
        watch_store(positions, failing_reads, "disk").await
    }

    async fn watch_store(
        positions: Vec<Result<Option<i64>, String>>,
        failing_reads: usize,
        why: &str,
    ) -> Seen {
        let mut seen = Seen::default();
        let turn = AtomicUsize::new(0);
        let failing = AtomicUsize::new(failing_reads);
        let next = || turn.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let gave_up = run(
            || std::future::ready(positions.get(next()).cloned().unwrap_or(Ok(None))),
            |anchor, soon| {
                seen.reads.lock().expect("reads").push(anchor);
                seen.soon.lock().expect("soon").push(soon);
                let refuse = failing
                    .fetch_update(
                        std::sync::atomic::Ordering::Relaxed,
                        std::sync::atomic::Ordering::Relaxed,
                        |left| left.checked_sub(1),
                    )
                    .is_ok();
                std::future::ready(if refuse {
                    Err(why.to_owned())
                } else {
                    Ok(window(anchor, 60))
                })
            },
            |cues| {
                let starts = cues.iter().map(|cue| cue.start_ms / 1_000).collect();
                seen.slices.lock().expect("slices").push(starts);
                std::future::ready(Ok(cues))
            },
            |cues| {
                *seen.published.lock().expect("published") =
                    cues.iter().map(|cue| cue.start_ms / 1_000).collect();
            },
            60_000,
            600_000,
        )
        .await;
        seen.gave_up = gave_up;
        seen
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_read_is_at_the_playhead_and_the_head_stays_a_little_ahead() {
        let seen = watch(vec![302_500; 30], 0).await;
        assert_eq!(*seen.reads.lock().expect("reads"), [302, 362, 422, 482]);
        assert_eq!(
            *seen.soon.lock().expect("soon"),
            [true, false, false, false],
            "only the lines the viewer needs now ask others to make room"
        );
        let slices = seen.slices.lock().expect("slices");
        assert_eq!(
            slices[0],
            [300, 310, 320, 330, 340, 350, 360],
            "the line still showing comes first"
        );
        assert!(slices.iter().all(|slice| slice.len() <= SLICE));
        let published = seen.published.lock().expect("published");
        assert_eq!(published.first(), Some(&300));
        assert_eq!(
            published.last(),
            Some(&540),
            "and nothing twice: {published:?}"
        );
        assert_eq!(published.len(), 25);
    }

    #[tokio::test(start_paused = true)]
    async fn a_seek_reads_at_the_new_place_and_keeps_what_is_translated() {
        let seen = watch([vec![0; 2], vec![450_000; 2], vec![0; 2]].concat(), 0).await;
        assert_eq!(*seen.reads.lock().expect("reads"), [0, 450, 0, 60]);
        let published = seen.published.lock().expect("published");
        assert!(published.contains(&0) && published.contains(&450));
    }

    #[tokio::test(start_paused = true)]
    async fn a_source_that_keeps_failing_is_left_to_the_whole_track() {
        let failing = watch(vec![0; 30], usize::MAX).await;
        assert!(failing.gave_up);
        assert_eq!(failing.reads.lock().expect("reads").len(), ATTEMPTS);
        let recovered = watch(vec![0; 30], ATTEMPTS - 1).await;
        assert!(!recovered.gave_up, "the viewer left");
        assert!(!recovered.published.lock().expect("published").is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_server_is_waited_out_however_long_it_lasts() {
        let pending = format!("{}no thread", crate::subtitles::SIDECAR_PENDING_PREFIX);
        for why in [NO_CAPACITY, pending.as_str()] {
            let seen = watch_store(vec![Ok(Some(0)); 30], 4 * ATTEMPTS, why).await;
            assert!(!seen.gave_up, "{why}");
            assert!(!seen.published.lock().expect("published").is_empty());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_position_that_cannot_be_read_is_not_a_viewer_who_left() {
        let error = || Err("store".to_owned());
        let once = watch_store([vec![error()], vec![Ok(Some(0)); 9]].concat(), 0, "").await;
        assert!(!once.published.lock().expect("published").is_empty());
        assert!(watch_store(vec![error(); 9], 0, "").await.gave_up);
    }
}
