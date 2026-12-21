//! Time to first cue (TTFC) for viewer AI subtitle work, as the producing
//! node observes it. Per boot and in memory: no schema and no replicated
//! write. The demand time is the creation of the work the viewer's request
//! queued (an audio operation's current preparation job, or a text
//! translation job), and the first cue is the first viewer-window segment
//! (audio) or slice (text) whose fenced publication was accepted, or before
//! it the provisional head an audio preparation read at the playhead.
//!
//! One INFO line per traced operation, and a second for the published range
//! when a provisional head came first (target `plurxd::subtitle_ttfc`)
//! splits the wait into its steps; `/metrics` carries the TTFC and
//! heavy-permit-wait histograms; the ai-subtitles operation status carries
//! the producer's latest `ttfc_ms`.
use std::{
    collections::VecDeque,
    fmt::Write as _,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, MutexGuard, PoisonError,
    },
    time::Duration,
};

/// Which producer a trace belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Speech from the audio track (progressive translation operation).
    Audio,
    /// Translation of an existing text subtitle.
    Text,
}
impl Kind {
    const ALL: [Kind; 2] = [Kind::Audio, Kind::Text];
    pub fn label(self) -> &'static str {
        match self {
            Kind::Audio => "audio",
            Kind::Text => "text",
        }
    }
    fn slot(self) -> usize {
        self as usize
    }
}

/// A step inside the first range (audio) or slice (text) run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Audio: the window is decoded. Text: setup is done and inference starts.
    Decoded,
    /// Inference returned its cues.
    Inferred,
}

/// One traced operation (audio) or job (text). Times are cluster-clock ms.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Trace {
    kind: Option<Kind>,
    key: String,
    epoch: i64,
    file_id: i64,
    demand_at_ms: Option<i64>,
    prepare_claimed_at_ms: Option<i64>,
    prepare_finished_at_ms: Option<i64>,
    decoded_at_ms: Option<i64>,
    inferred_at_ms: Option<i64>,
    permit_wait_ms: i64,
    /// The provisional head became readable, before any published range.
    provisional_ms: Option<i64>,
    ttfc_ms: Option<i64>,
}

/// The first readable cue and the steps it waited on. A step that did not
/// run on this boot, or does not apply to the kind, is `None` (logged as -1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub kind: Kind,
    pub key: String,
    pub file_id: i64,
    pub ttfc_ms: i64,
    /// The cue is the preparation's provisional head, not a published range.
    pub provisional: bool,
    /// Audio: preparation job created to claimed.
    pub demand_to_prepare_claim_ms: Option<i64>,
    /// Audio: the preparation's run (source proof and binding).
    pub prepare_run_ms: Option<i64>,
    /// Queue wait of the first range or slice: from the end of preparation
    /// (audio) or from the demand (text) to its claim.
    pub queue_wait_ms: Option<i64>,
    /// Claim to decoded window (audio) or to inference start (text).
    pub decode_ms: Option<i64>,
    pub inference_ms: Option<i64>,
    /// Inference end to accepted publication.
    pub publish_ms: Option<i64>,
    /// Viewer waits for the heavy permit across the traced jobs.
    pub heavy_permit_wait_ms: i64,
}

/// Times of the job whose publication made the first cue readable.
#[derive(Clone, Copy, Debug, Default)]
pub struct FirstJob {
    pub claimed_at_ms: i64,
    pub published_at_ms: i64,
}

const TRACES: usize = 64;

#[derive(Default)]
pub struct Ttfc {
    traces: Mutex<VecDeque<Trace>>,
}

fn span(from: Option<i64>, to: Option<i64>) -> Option<i64> {
    match (from, to) {
        (Some(from), Some(to)) if to >= from => Some(to - from),
        _ => None,
    }
}

impl Ttfc {
    fn traces(&self) -> MutexGuard<'_, VecDeque<Trace>> {
        self.traces.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn with<T>(
        &self,
        kind: Kind,
        key: &str,
        epoch: i64,
        create: bool,
        apply: impl FnOnce(&mut Trace) -> T,
    ) -> Option<T> {
        let mut traces = self.traces();
        let index = match traces
            .iter()
            .position(|t| t.kind == Some(kind) && t.key == key && t.epoch == epoch)
        {
            Some(index) => index,
            None if create => {
                if traces.len() >= TRACES {
                    // Evict a reported trace first, so a burst of new
                    // operations cannot drop one still waiting for its cue.
                    let reported = traces.iter().position(|t| t.ttfc_ms.is_some());
                    traces.remove(reported.unwrap_or(0));
                }
                traces.push_back(Trace {
                    kind: Some(kind),
                    key: key.to_owned(),
                    epoch,
                    ..Trace::default()
                });
                traces.len() - 1
            }
            None => return None,
        };
        Some(apply(&mut traces[index]))
    }

    /// A viewer job's wait for the heavy permit, granted or not: the
    /// histogram only. A claimed job adds its wait with [`Self::waited`].
    pub fn permit_wait(&self, kind: Kind, waited: Duration, granted: bool) {
        PERMIT_WAIT[kind.slot()][usize::from(granted)].observe(waited);
    }

    /// A viewer job claimed after waiting `waited` for its permit. It counts
    /// toward a traced operation's first cue until that cue is readable;
    /// untraced work (resumed from an earlier boot) records nothing.
    pub fn waited(&self, kind: Kind, key: &str, epoch: i64, waited: Duration) {
        let waited = i64::try_from(waited.as_millis()).unwrap_or(i64::MAX);
        self.with(kind, key, epoch, false, |trace| {
            if trace.ttfc_ms.is_none() {
                trace.permit_wait_ms = trace.permit_wait_ms.saturating_add(waited);
            }
        });
    }

    /// A viewer's preparation (audio) or fresh translation job (text) was
    /// claimed. `demand_at_ms` is the job's creation. Starts the trace: the
    /// only call that does.
    pub fn claimed(
        &self,
        kind: Kind,
        key: &str,
        epoch: i64,
        file_id: i64,
        demand_at_ms: i64,
        now_ms: i64,
    ) {
        self.with(kind, key, epoch, true, |trace| {
            trace.file_id = file_id;
            trace.demand_at_ms.get_or_insert(demand_at_ms);
            if kind == Kind::Audio && trace.ttfc_ms.is_none() {
                trace.prepare_claimed_at_ms = Some(now_ms);
            }
        });
    }

    /// The viewer's preparation bound its source.
    pub fn prepared(&self, key: &str, epoch: i64, now_ms: i64) {
        self.with(Kind::Audio, key, epoch, false, |trace| {
            if trace.ttfc_ms.is_none() {
                trace.prepare_finished_at_ms = Some(now_ms);
            }
        });
    }

    /// The preparation's provisional head became readable: the viewer's
    /// first cue. The first published range still reports its own time.
    pub fn provisional(&self, key: &str, epoch: i64, now_ms: i64) -> Option<Report> {
        let report = self.with(Kind::Audio, key, epoch, false, |trace| {
            let demand = trace
                .demand_at_ms
                .filter(|_| trace.ttfc_ms.is_none() && trace.provisional_ms.is_none())?;
            let ttfc_ms = now_ms.saturating_sub(demand).max(0);
            trace.provisional_ms = Some(ttfc_ms);
            Some(Report {
                kind: Kind::Audio,
                key: trace.key.clone(),
                file_id: trace.file_id,
                ttfc_ms,
                provisional: true,
                demand_to_prepare_claim_ms: span(trace.demand_at_ms, trace.prepare_claimed_at_ms),
                prepare_run_ms: span(trace.prepare_claimed_at_ms, Some(now_ms)),
                queue_wait_ms: None,
                decode_ms: None,
                inference_ms: None,
                publish_ms: None,
                heavy_permit_wait_ms: trace.permit_wait_ms,
            })
        })??;
        observe_first(&report);
        Some(report)
    }

    /// A step inside the running range or slice. Only a traced operation
    /// still waiting for its first cue records it; the latest attempt wins.
    pub fn stage(&self, kind: Kind, key: &str, epoch: i64, stage: Stage, now_ms: i64) {
        self.with(kind, key, epoch, false, |trace| {
            if trace.ttfc_ms.is_none() {
                match stage {
                    Stage::Decoded => trace.decoded_at_ms = Some(now_ms),
                    Stage::Inferred => trace.inferred_at_ms = Some(now_ms),
                }
            }
        });
    }

    /// A viewer range (audio) or slice (text) was published. The first one
    /// of a traced operation returns its report and observes the histogram;
    /// later ones, and untraced work, return `None`.
    pub fn published(&self, kind: Kind, key: &str, epoch: i64, job: FirstJob) -> Option<Report> {
        let (report, first) = self.with(kind, key, epoch, false, |trace| {
            // Only a trace whose demand this boot saw claimed reports: work
            // resumed from an earlier boot has no first cue to measure here.
            let demand = trace.demand_at_ms.filter(|_| trace.ttfc_ms.is_none())?;
            let ttfc_ms = job.published_at_ms.saturating_sub(demand).max(0);
            trace.ttfc_ms = Some(ttfc_ms);
            let claimed = Some(job.claimed_at_ms);
            let decoded = trace.decoded_at_ms.filter(|at| *at >= job.claimed_at_ms);
            let inferred = trace.inferred_at_ms.filter(|at| *at >= job.claimed_at_ms);
            let queue_from = match kind {
                Kind::Audio => trace.prepare_finished_at_ms,
                Kind::Text => trace.demand_at_ms,
            };
            let report = Report {
                kind,
                key: trace.key.clone(),
                file_id: trace.file_id,
                ttfc_ms,
                provisional: false,
                demand_to_prepare_claim_ms: match kind {
                    Kind::Audio => span(trace.demand_at_ms, trace.prepare_claimed_at_ms),
                    Kind::Text => None,
                },
                prepare_run_ms: span(trace.prepare_claimed_at_ms, trace.prepare_finished_at_ms),
                queue_wait_ms: span(queue_from, claimed),
                decode_ms: span(claimed, decoded),
                inference_ms: span(decoded, inferred),
                publish_ms: span(inferred, Some(job.published_at_ms)),
                heavy_permit_wait_ms: trace.permit_wait_ms,
            };
            Some((report, trace.provisional_ms.is_none()))
        })??;
        // One observation per viewer wait: a provisional head ended it.
        if first {
            observe_first(&report);
        }
        Some(report)
    }

    /// The latest TTFC this node observed for an operation (audio, any
    /// epoch) or a text translation job.
    pub fn latest(&self, key: &str) -> Option<i64> {
        self.traces()
            .iter()
            .rev()
            .filter(|trace| trace.key == key)
            .find_map(|trace| trace.provisional_ms.or(trace.ttfc_ms))
    }
}

fn observe_first(report: &Report) {
    TTFC[report.kind.slot()].observe(Duration::from_millis(
        u64::try_from(report.ttfc_ms).unwrap_or(0),
    ));
}

/// Log a first-cue report.
pub fn log(report: &Report, node_id: &str) {
    let ms = |value: Option<i64>| value.unwrap_or(-1);
    tracing::info!(
        target: "plurxd::subtitle_ttfc",
        operation_id = %report.key,
        file_id = report.file_id,
        kind = report.kind.label(),
        node = %node_id,
        ttfc_ms = report.ttfc_ms,
        provisional = report.provisional,
        demand_to_prepare_claim_ms = ms(report.demand_to_prepare_claim_ms),
        prepare_run_ms = ms(report.prepare_run_ms),
        queue_wait_ms = ms(report.queue_wait_ms),
        decode_ms = ms(report.decode_ms),
        inference_ms = ms(report.inference_ms),
        publish_ms = ms(report.publish_ms),
        heavy_permit_wait_ms = report.heavy_permit_wait_ms,
        "first AI subtitle cue readable"
    );
}

struct Histogram<const N: usize> {
    bounds_ms: [u64; N],
    buckets: [AtomicU64; 16],
    sum_ms: AtomicU64,
}
impl<const N: usize> Histogram<N> {
    const fn new(bounds_ms: [u64; N]) -> Self {
        Self {
            bounds_ms,
            buckets: [const { AtomicU64::new(0) }; 16],
            sum_ms: AtomicU64::new(0),
        }
    }
    fn observe(&self, value: Duration) {
        let ms = u64::try_from(value.as_millis()).unwrap_or(u64::MAX);
        self.sum_ms.fetch_add(ms, Ordering::Relaxed);
        let slot = self
            .bounds_ms
            .iter()
            .position(|bound| ms <= *bound)
            .unwrap_or(N);
        self.buckets[slot].fetch_add(1, Ordering::Relaxed);
    }
    fn render(&self, out: &mut String, name: &str, labels: &str) {
        let mut count = 0;
        for index in 0..=N {
            count += self.buckets[index].load(Ordering::Relaxed);
            let bound = self
                .bounds_ms
                .get(index)
                .map_or_else(|| "+Inf".to_owned(), |ms| (*ms as f64 / 1000.0).to_string());
            let _ = writeln!(out, "{name}_bucket{{{labels},le=\"{bound}\"}} {count}");
        }
        let _ = writeln!(out, "{name}_count{{{labels}}} {count}");
        let _ = writeln!(
            out,
            "{name}_sum{{{labels}}} {}",
            self.sum_ms.load(Ordering::Relaxed) as f64 / 1000.0
        );
    }
}

const TTFC_BOUNDS_MS: [u64; 11] = [
    1_000, 2_000, 5_000, 10_000, 15_000, 20_000, 30_000, 45_000, 60_000, 120_000, 300_000,
];
const WAIT_BOUNDS_MS: [u64; 10] = [
    10, 100, 250, 500, 1_000, 2_000, 5_000, 10_000, 30_000, 60_000,
];
static TTFC: [Histogram<11>; 2] = [const { Histogram::new(TTFC_BOUNDS_MS) }; 2];
/// By kind, then by outcome: declined, granted.
static PERMIT_WAIT: [[Histogram<10>; 2]; 2] =
    [const { [const { Histogram::new(WAIT_BOUNDS_MS) }; 2] }; 2];

/// Prometheus exposition of this node's viewer subtitle latency.
pub fn prometheus() -> String {
    let mut out = String::from(
        "# HELP plurx_subtitle_ttfc_seconds Viewer AI subtitle time to first cue on the producing node: demand (the preparation or text job's creation) to the first accepted viewer-window publication.\n\
         # TYPE plurx_subtitle_ttfc_seconds histogram\n",
    );
    for kind in Kind::ALL {
        TTFC[kind.slot()].render(
            &mut out,
            "plurx_subtitle_ttfc_seconds",
            &format!("kind=\"{}\"", kind.label()),
        );
    }
    out.push_str(
        "# HELP plurx_subtitle_viewer_permit_wait_seconds Viewer AI subtitle waits for the node's heavy permit, by outcome.\n\
         # TYPE plurx_subtitle_viewer_permit_wait_seconds histogram\n",
    );
    for kind in Kind::ALL {
        for (index, outcome) in ["declined", "granted"].into_iter().enumerate() {
            PERMIT_WAIT[kind.slot()][index].render(
                &mut out,
                "plurx_subtitle_viewer_permit_wait_seconds",
                &format!("kind=\"{}\",outcome=\"{outcome}\"", kind.label()),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The steps of an audio first cue come from the preparation, the
    /// range's own stages and the publication; later publications and
    /// untraced operations report nothing; the latest TTFC is readable.
    #[test]
    fn audio_first_cue_splits_its_steps_and_reports_once() {
        let ttfc = Ttfc::default();
        let op = "6c1d5c3e-41ad-4d4e-9b8e-4a7ad4a3f001";
        ttfc.waited(Kind::Audio, op, 3, Duration::from_millis(900));
        assert!(
            ttfc.traces().is_empty(),
            "only a claimed demand starts a trace"
        );
        ttfc.claimed(Kind::Audio, op, 3, 42, 10_000, 10_500);
        ttfc.waited(Kind::Audio, op, 3, Duration::from_millis(400));
        ttfc.prepared(op, 3, 11_000);
        ttfc.waited(Kind::Audio, op, 3, Duration::from_millis(600));
        ttfc.stage(Kind::Audio, op, 3, Stage::Decoded, 14_000);
        ttfc.stage(Kind::Audio, op, 3, Stage::Inferred, 22_000);
        let job = FirstJob {
            claimed_at_ms: 13_000,
            published_at_ms: 22_400,
        };
        let report = ttfc
            .published(Kind::Audio, op, 3, job)
            .expect("first viewer cue reports");
        assert_eq!(
            report,
            Report {
                kind: Kind::Audio,
                key: op.into(),
                file_id: 42,
                ttfc_ms: 12_400,
                provisional: false,
                demand_to_prepare_claim_ms: Some(500),
                prepare_run_ms: Some(500),
                queue_wait_ms: Some(2_000),
                decode_ms: Some(1_000),
                inference_ms: Some(8_000),
                publish_ms: Some(400),
                heavy_permit_wait_ms: 1_000,
            }
        );
        assert_eq!(ttfc.published(Kind::Audio, op, 3, job), None);
        assert_eq!(ttfc.latest(op), Some(12_400));
        assert_eq!(
            ttfc.published(Kind::Audio, op, 4, job),
            None,
            "untraced epoch"
        );
        assert_eq!(ttfc.latest("missing"), None);
        // A wait alone starts no trace: the demand was claimed on an
        // earlier boot, so this boot has no first cue.
        ttfc.waited(Kind::Audio, op, 5, Duration::from_millis(1));
        assert_eq!(ttfc.published(Kind::Audio, op, 5, job), None);
        assert_eq!(ttfc.traces().len(), 1);
    }

    /// A provisional head is the viewer's first cue. The first published
    /// range still reports its own steps, and the wait counts once.
    #[test]
    fn a_provisional_head_is_the_first_cue_and_the_range_still_reports() {
        let ttfc = Ttfc::default();
        let op = "0b8f7a52-6f0e-4b52-8c39-5e6b7a1c2d03";
        assert_eq!(ttfc.provisional(op, 1, 9_000), None, "untraced");
        ttfc.claimed(Kind::Audio, op, 1, 42, 1_000, 1_600);
        ttfc.prepared(op, 1, 5_600);
        let head = ttfc.provisional(op, 1, 5_600).expect("head report");
        assert!(head.provisional);
        assert_eq!((head.ttfc_ms, head.prepare_run_ms), (4_600, Some(4_000)));
        assert_eq!(ttfc.provisional(op, 1, 5_700), None, "once");
        ttfc.stage(Kind::Audio, op, 1, Stage::Decoded, 6_500);
        let range = ttfc
            .published(
                Kind::Audio,
                op,
                1,
                FirstJob {
                    claimed_at_ms: 5_700,
                    published_at_ms: 14_000,
                },
            )
            .expect("range report");
        assert!(!range.provisional);
        assert_eq!((range.ttfc_ms, range.decode_ms), (13_000, Some(800)));
        assert_eq!(ttfc.latest(op), Some(4_600), "what the viewer waited");
    }

    /// Text has no preparation: its queue wait runs from the job's creation.
    /// A stage left by an earlier attempt before this claim is ignored.
    #[test]
    fn text_first_slice_counts_from_its_job() {
        let ttfc = Ttfc::default();
        let job_id = "1f0e2d3c-4b5a-4968-8776-655443322110";
        ttfc.stage(Kind::Text, job_id, 0, Stage::Decoded, 1);
        ttfc.permit_wait(Kind::Text, Duration::from_millis(50), false);
        ttfc.stage(Kind::Text, job_id, 0, Stage::Decoded, 900);
        ttfc.claimed(Kind::Text, job_id, 0, 7, 1_000, 1_200);
        ttfc.waited(Kind::Text, job_id, 0, Duration::from_millis(50));
        ttfc.stage(Kind::Text, job_id, 0, Stage::Decoded, 1_300);
        ttfc.stage(Kind::Text, job_id, 0, Stage::Inferred, 2_300);
        let report = ttfc
            .published(
                Kind::Text,
                job_id,
                0,
                FirstJob {
                    claimed_at_ms: 1_200,
                    published_at_ms: 2_350,
                },
            )
            .expect("first slice");
        assert_eq!(report.ttfc_ms, 1_350);
        assert_eq!(report.demand_to_prepare_claim_ms, None);
        assert_eq!(report.prepare_run_ms, None);
        assert_eq!(report.queue_wait_ms, Some(200));
        assert_eq!(report.decode_ms, Some(100));
        assert_eq!(report.inference_ms, Some(1_000));
        assert_eq!(report.publish_ms, Some(50));
        assert_eq!(report.heavy_permit_wait_ms, 50);
        let metrics = prometheus();
        assert!(
            metrics.contains("# TYPE plurx_subtitle_ttfc_seconds histogram"),
            "{metrics}"
        );
        assert!(
            metrics.contains("plurx_subtitle_ttfc_seconds_bucket{kind=\"text\",le=\"2\"}"),
            "{metrics}"
        );
        assert!(metrics.contains(
            "plurx_subtitle_viewer_permit_wait_seconds_count{kind=\"text\",outcome=\"declined\"}"
        ), "{metrics}");
    }

    /// The bound evicts reported traces before any still waiting for a cue,
    /// and the oldest waiting one only when none has reported.
    #[test]
    fn traces_stay_bounded_and_keep_waiting_ones() {
        let ttfc = Ttfc::default();
        let job = FirstJob {
            claimed_at_ms: 1,
            published_at_ms: 2,
        };
        ttfc.claimed(Kind::Text, "waiting", 0, 1, 0, 1);
        for index in 0..(TRACES as i64 + 8) {
            let key = index.to_string();
            ttfc.claimed(Kind::Text, &key, 0, index, 0, 1);
            ttfc.published(Kind::Text, &key, 0, job).expect("reported");
        }
        assert_eq!(ttfc.traces().len(), TRACES);
        assert!(ttfc.with(Kind::Text, "waiting", 0, false, |_| ()).is_some());
        assert!(ttfc.with(Kind::Text, "0", 0, false, |_| ()).is_none());
        for index in 0..(TRACES as i64) {
            ttfc.claimed(Kind::Text, &format!("w{index}"), 0, index, 0, 1);
        }
        assert_eq!(ttfc.traces().len(), TRACES);
        assert!(ttfc.with(Kind::Text, "waiting", 0, false, |_| ()).is_none());
    }
}
