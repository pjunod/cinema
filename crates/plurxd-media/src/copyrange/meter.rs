//! Where a growing Source copy's production time goes. One line per published
//! segment, one warning when the producer makes no progress for a whole
//! advertised target duration, and one line when production ends. It only
//! observes: nothing here changes what the producer does or when.
use std::{future::Future, time::Duration};
use tokio::time::Instant;

/// Production's own accounting between two published segments.
///
/// `child` is time spent waiting for the FFmpeg child's next output, which
/// covers the source read (through the held Source input), demux and the
/// child's own mux. `convert` is plurx's normalisation, Dolby Vision RPU
/// rewrite and segment kernel. `memory` is waiting for node memory to grow
/// the copy's charge while other copies hold it. `commit` is writing and checkpointing what the
/// kernel produced. A slow NAS read shows as `child`, a slow conversion as
/// `convert`, a slow disk as `commit`.
pub struct ProductionMeter {
    incarnation: String,
    range_id: uuid::Uuid,
    started: Instant,
    interval_started: Instant,
    interval_media_start_ms: Option<f64>,
    child: Duration,
    convert: Duration,
    memory: Duration,
    commit: Duration,
    segments: u32,
    media_end_ms: Option<f64>,
}

impl ProductionMeter {
    pub fn new(incarnation: String, range_id: uuid::Uuid, now: Instant) -> Self {
        Self {
            incarnation,
            range_id,
            started: now,
            interval_started: now,
            interval_media_start_ms: None,
            child: Duration::ZERO,
            convert: Duration::ZERO,
            memory: Duration::ZERO,
            commit: Duration::ZERO,
            segments: 0,
            media_end_ms: None,
        }
    }
    pub fn child(&mut self, spent: Duration) {
        self.child = self.child.saturating_add(spent);
    }
    pub fn convert(&mut self, spent: Duration) {
        self.convert = self.convert.saturating_add(spent);
    }
    pub fn memory(&mut self, spent: Duration) {
        self.memory = self.memory.saturating_add(spent);
    }
    pub fn commit(&mut self, spent: Duration) {
        self.commit = self.commit.saturating_add(spent);
    }

    /// Log one published segment and start the next interval. The rate is
    /// media seconds produced per wall second since the previous segment.
    /// One child output can complete several segments at once; every one
    /// after the first is `batched`: the interval's wall time, split and rate
    /// belong to the first line, and a batched line claims none of them.
    pub fn segment(
        &mut self,
        now: Instant,
        index: u32,
        media_start_ms: f64,
        media_end_ms: f64,
        bytes: u64,
        batched: bool,
    ) {
        if batched {
            tracing::info!(
                target: "plurxd::transcode",
                incarnation = %self.incarnation,
                range = %self.range_id,
                segment = index,
                media_start_ms = media_start_ms.round() as i64,
                media_end_ms = media_end_ms.round() as i64,
                bytes,
                since_start_ms = now.saturating_duration_since(self.started).as_millis() as u64,
                batched = true,
                "Source copy segment published"
            );
            self.segments = self.segments.saturating_add(1);
            self.media_end_ms = Some(media_end_ms);
            self.interval_media_start_ms = Some(media_end_ms);
            return;
        }
        let wall = now.saturating_duration_since(self.interval_started);
        let produced_from = self.interval_media_start_ms.unwrap_or(media_start_ms);
        let media_ms = (media_end_ms - produced_from).max(0.0);
        let rate = if wall.is_zero() {
            None
        } else {
            Some((media_ms / wall.as_secs_f64() / 1000.0 * 100.0).round() / 100.0)
        };
        tracing::info!(
            target: "plurxd::transcode",
            incarnation = %self.incarnation,
            range = %self.range_id,
            segment = index,
            media_start_ms = media_start_ms.round() as i64,
            media_end_ms = media_end_ms.round() as i64,
            bytes,
            wall_ms = wall.as_millis() as u64,
            since_start_ms = now.saturating_duration_since(self.started).as_millis() as u64,
            rate = rate.unwrap_or(f64::NAN),
            child_ms = self.child.as_millis() as u64,
            convert_ms = self.convert.as_millis() as u64,
            memory_ms = self.memory.as_millis() as u64,
            commit_ms = self.commit.as_millis() as u64,
            "Source copy segment published"
        );
        self.segments = self.segments.saturating_add(1);
        self.media_end_ms = Some(media_end_ms);
        self.interval_started = now;
        self.interval_media_start_ms = Some(media_end_ms);
        self.child = Duration::ZERO;
        self.convert = Duration::ZERO;
        self.memory = Duration::ZERO;
        self.commit = Duration::ZERO;
    }

    /// One line for a wait for node memory that outlasted the advertised
    /// target duration: the copy paused behind other copies' holds.
    pub fn waited_for_memory(&self, waited: Duration) {
        tracing::info!(
            target: "plurxd::transcode",
            incarnation = %self.incarnation,
            range = %self.range_id,
            waited_ms = waited.as_millis() as u64,
            segments = self.segments,
            media_end_ms = self.media_end_ms.map_or(-1, |end| end.round() as i64),
            "Source copy producer waited for node memory"
        );
    }

    /// One line for a wait that outlasted the advertised target duration.
    /// `held` says the Source read bank held reads at some point during the
    /// wait. A held bank is the producer running far enough ahead (its
    /// watermarks are two target durations apart, so a healthy hold outlasts
    /// one): debug. A wait with no hold is the child itself being slow: warn.
    pub fn stalled(&self, stage: &'static str, waited: Duration, held: bool) {
        macro_rules! line {
            ($level:ident, $message:literal) => {
                tracing::$level!(
                    target: "plurxd::transcode",
                    incarnation = %self.incarnation,
                    range = %self.range_id,
                    stage,
                    waited_ms = waited.as_millis() as u64,
                    read_bank_held = held,
                    segments = self.segments,
                    media_end_ms = self.media_end_ms.map_or(-1, |end| end.round() as i64),
                    $message
                )
            };
        }
        if held {
            line!(debug, "Source copy producer waited on its read bank's hold");
        } else {
            line!(
                warn,
                "Source copy producer made no progress for a target duration"
            );
        }
    }

    /// The one line production ends with: how far it got and how long it
    /// ran. A failure's producer cause is warned where it is relabelled; this
    /// line carries the outcome code beside the totals.
    pub fn finished(
        &self,
        now: Instant,
        outcome: &Result<(), String>,
        peak_held_bytes: usize,
        charged_bytes: u64,
    ) {
        tracing::info!(
            target: "plurxd::transcode",
            incarnation = %self.incarnation,
            range = %self.range_id,
            outcome = outcome.as_ref().err().map_or("complete", String::as_str),
            segments = self.segments,
            peak_held_bytes,
            charged_bytes,
            media_end_ms = self.media_end_ms.map_or(-1, |end| end.round() as i64),
            elapsed_ms = now.saturating_duration_since(self.started).as_millis() as u64,
            "Source copy production ended"
        );
    }
}

/// Await `work`, calling `on_stall` once if it is still pending after
/// `target`. The wait itself is unchanged; this only reports it.
pub async fn await_reporting_stall<F: Future>(
    work: F,
    target: Duration,
    on_stall: impl FnOnce(Duration),
) -> F::Output {
    let started = Instant::now();
    tokio::pin!(work);
    tokio::select! {
        biased;
        output = &mut work => return output,
        () = tokio::time::sleep(target) => {}
    }
    on_stall(started.elapsed());
    work.await
}
