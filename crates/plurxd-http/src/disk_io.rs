//! How the disks behind this node's NFS mounts are doing, from this node's
//! side: read and write rates and the time the server takes to answer, per
//! export, from `/proc/self/mountstats`.
//!
//! The library disks are shared. Curator imports to them, playback and the
//! catalogue walks read them, and a USB disk behind
//! a NAS serves one whole-file reader well and two badly. Cinema cannot see
//! the others' I/O, but it can see what the server does with its own: an
//! export whose reads take seconds is saturated, whoever saturated it.
//!
//! The reading is advisory: it decides nothing on the playback path. The
//! catalogue walks and the Disks view read it, and `GET /api/v1/system/io`
//! offers it to Curator, which publishes the same shape and reads this one.
//! Runner is not a peer: it writes to its own processing volume, and the
//! move onto a library disk is Curator's import (Curator ADR 0032).
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// One export's counters, as the kernel keeps them since the mount.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Counters {
    pub(crate) read_bytes: u64,
    pub(crate) write_bytes: u64,
    pub(crate) read_ops: u64,
    pub(crate) write_ops: u64,
    /// Milliseconds READ calls took, queue to reply, summed.
    pub(crate) read_ms: u64,
    pub(crate) write_ms: u64,
}

/// One export's mount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Export {
    /// `server:/export`, as every node names it.
    pub(crate) source: String,
    pub(crate) mount_point: String,
    pub(crate) counters: Counters,
}

/// Every NFS mount in a `mountstats` text, one per source (the first mount of
/// an export carries its counters; bind mounts repeat them).
pub(crate) fn parse_mountstats(text: &str) -> Vec<Export> {
    let mut exports: Vec<Export> = Vec::new();
    let mut current: Option<Export> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("device ") {
            exports.extend(current.take());
            // device SOURCE mounted on POINT with fstype TYPE ...
            let mut words = rest.split(' ');
            let source = words.next().unwrap_or_default();
            let point = words.nth(2).unwrap_or_default();
            let fstype = words.nth(2).unwrap_or_default();
            if fstype.starts_with("nfs") && !exports.iter().any(|e| e.source == source) {
                current = Some(Export {
                    source: source.to_owned(),
                    mount_point: point.replace("\\040", " "),
                    counters: Counters::default(),
                });
            }
            continue;
        }
        let Some(export) = current.as_mut() else {
            continue;
        };
        let line = line.trim();
        if let Some(bytes) = line.strip_prefix("bytes:") {
            // normal-read normal-write direct-read direct-write server-read server-write ...
            let fields: Vec<u64> = bytes
                .split_whitespace()
                .filter_map(|field| field.parse().ok())
                .collect();
            if fields.len() >= 6 {
                export.counters.read_bytes = fields[4];
                export.counters.write_bytes = fields[5];
            }
        } else if let Some((op, numbers)) = line.split_once(':') {
            // OP: ops transmissions timeouts bytes-sent bytes-received queue rtt execute ...
            let fields: Vec<u64> = numbers
                .split_whitespace()
                .filter_map(|field| field.parse().ok())
                .collect();
            if fields.len() < 8 {
                continue;
            }
            match op {
                "READ" => {
                    export.counters.read_ops = fields[0];
                    export.counters.read_ms = fields[7];
                }
                "WRITE" => {
                    export.counters.write_ops = fields[0];
                    export.counters.write_ms = fields[7];
                }
                _ => {}
            }
        }
    }
    exports.extend(current);
    exports
}

/// What a disk's answers say about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Pressure {
    Ok,
    Strained,
    Saturated,
}

/// One export over the last interval.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(crate) struct Reading {
    pub(crate) source: String,
    pub(crate) mount_point: String,
    pub(crate) read_bytes_per_s: u64,
    pub(crate) write_bytes_per_s: u64,
    /// Mean milliseconds a READ took over the interval; `None` with no reads.
    pub(crate) read_ms: Option<u64>,
    pub(crate) write_ms: Option<u64>,
    pub(crate) pressure: Pressure,
}

/// A read that takes this long means the disk is queueing.
const READ_STRAINED_MS: u64 = 60;
const READ_SATURATED_MS: u64 = 250;
/// Writes wait on the server's commit, so they are slower when healthy.
const WRITE_STRAINED_MS: u64 = 1_000;
const WRITE_SATURATED_MS: u64 = 5_000;
/// Shorter than this, an interval says too little: the last reading stands.
const MIN_INTERVAL: Duration = Duration::from_secs(5);

/// The pressure an interval's latencies show, with hysteresis: a disk leaves
/// a state only once its latency is under half the threshold that entered it,
/// so a disk at the edge does not flap.
fn pressure(previous: Pressure, read_ms: Option<u64>, write_ms: Option<u64>) -> Pressure {
    let level = |ms: Option<u64>, strained: u64, saturated: u64, scale: u64| match ms {
        Some(ms) if ms * scale >= saturated * 2 => Pressure::Saturated,
        Some(ms) if ms * scale >= strained * 2 => Pressure::Strained,
        _ => Pressure::Ok,
    };
    // Entering: at the threshold. Staying: above half of it.
    let entering = level(read_ms, READ_STRAINED_MS, READ_SATURATED_MS, 2).max(level(
        write_ms,
        WRITE_STRAINED_MS,
        WRITE_SATURATED_MS,
        2,
    ));
    let staying = level(read_ms, READ_STRAINED_MS, READ_SATURATED_MS, 4).max(level(
        write_ms,
        WRITE_STRAINED_MS,
        WRITE_SATURATED_MS,
        4,
    ));
    entering.max(staying.min(previous))
}

impl PartialOrd for Pressure {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Pressure {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let rank = |pressure: &Self| match pressure {
            Self::Ok => 0,
            Self::Strained => 1,
            Self::Saturated => 2,
        };
        rank(self).cmp(&rank(other))
    }
}

/// One export's reading from two samples of its counters.
fn reading(export: &Export, before: &Counters, elapsed: Duration, previous: Pressure) -> Reading {
    let now = &export.counters;
    let seconds = elapsed.as_secs_f64().max(0.001);
    let rate = |after: u64, before: u64| (after.saturating_sub(before) as f64 / seconds) as u64;
    let mean = |ms: u64, ms_before: u64, ops: u64, ops_before: u64| {
        let ops = ops.saturating_sub(ops_before);
        (ops > 0).then(|| ms.saturating_sub(ms_before) / ops)
    };
    let read_ms = mean(now.read_ms, before.read_ms, now.read_ops, before.read_ops);
    let write_ms = mean(
        now.write_ms,
        before.write_ms,
        now.write_ops,
        before.write_ops,
    );
    Reading {
        source: export.source.clone(),
        mount_point: export.mount_point.clone(),
        read_bytes_per_s: rate(now.read_bytes, before.read_bytes),
        write_bytes_per_s: rate(now.write_bytes, before.write_bytes),
        read_ms,
        write_ms,
        pressure: pressure(previous, read_ms, write_ms),
    }
}

struct Sampler {
    at: Instant,
    counters: HashMap<String, Counters>,
    readings: Vec<Reading>,
}

fn sampler() -> &'static std::sync::Mutex<Option<Sampler>> {
    static SAMPLER: std::sync::OnceLock<std::sync::Mutex<Option<Sampler>>> =
        std::sync::OnceLock::new();
    SAMPLER.get_or_init(Default::default)
}

/// Every NFS export this node mounts, over the interval since the last call
/// at least [`MIN_INTERVAL`] ago. Empty where there is no `mountstats`.
pub(crate) fn readings() -> Vec<Reading> {
    let Ok(text) = std::fs::read_to_string("/proc/self/mountstats") else {
        return Vec::new();
    };
    let exports = parse_mountstats(&text);
    let mut sampler = sampler().lock().expect("disk I/O sampler");
    let now = Instant::now();
    if let Some(last) = sampler.as_ref() {
        if now.duration_since(last.at) < MIN_INTERVAL {
            return last.readings.clone();
        }
    }
    let readings = exports
        .iter()
        .map(|export| {
            let (before, previous) =
                sampler
                    .as_ref()
                    .map_or((export.counters, Pressure::Ok), |last| {
                        (
                            last.counters
                                .get(&export.source)
                                .copied()
                                .unwrap_or(export.counters),
                            last.readings
                                .iter()
                                .find(|reading| reading.source == export.source)
                                .map_or(Pressure::Ok, |reading| reading.pressure),
                        )
                    });
            let elapsed = sampler
                .as_ref()
                .map_or(Duration::from_secs(1), |last| now.duration_since(last.at));
            reading(export, &before, elapsed, previous)
        })
        .collect::<Vec<_>>();
    *sampler = Some(Sampler {
        at: now,
        counters: exports
            .into_iter()
            .map(|export| (export.source, export.counters))
            .collect(),
        readings: readings.clone(),
    });
    readings
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTSTATS: &str = "\
device rootfs mounted on / with fstype rootfs
device nas:/20T mounted on /mnt/media/20t with fstype nfs4 statvers=1.1
\topts:\trw,vers=4.1
\tbytes:\t100 200 0 0 5000 7000 1 2
\tper-op statistics
\t        NULL: 0 0 0 0 0 0 0 0
\t        READ: 10 10 0 1000 5000 30 300 320 0
\t       WRITE: 4 4 0 7000 400 100 4000 4100 0
device nas:/20T mounted on /srv/bind with fstype nfs4 statvers=1.1
\tbytes:\t1 1 1 1 1 1 1 1
device lab1:/processing mounted on /processing with fstype fuse.glusterfs
";

    #[test]
    fn mountstats_give_each_nfs_export_once_with_its_server_counters() {
        let exports = parse_mountstats(MOUNTSTATS);
        assert_eq!(exports.len(), 1);
        let export = &exports[0];
        assert_eq!(export.source, "nas:/20T");
        assert_eq!(export.mount_point, "/mnt/media/20t");
        assert_eq!(
            export.counters,
            Counters {
                read_bytes: 5000,
                write_bytes: 7000,
                read_ops: 10,
                write_ops: 4,
                read_ms: 320,
                write_ms: 4100,
            }
        );
    }

    #[test]
    fn an_interval_gives_rates_mean_latency_and_pressure() {
        let export = &parse_mountstats(MOUNTSTATS)[0];
        let before = Counters {
            read_bytes: 0,
            write_bytes: 0,
            read_ops: 0,
            write_ops: 0,
            read_ms: 0,
            write_ms: 0,
        };
        let reading = reading(export, &before, Duration::from_secs(10), Pressure::Ok);
        assert_eq!(reading.read_bytes_per_s, 500);
        assert_eq!(reading.write_bytes_per_s, 700);
        assert_eq!(reading.read_ms, Some(32));
        assert_eq!(reading.write_ms, Some(1025));
        // A 1 s write is strained; a 32 ms read alone would be fine.
        assert_eq!(reading.pressure, Pressure::Strained);
    }

    #[test]
    fn pressure_enters_at_its_threshold_and_leaves_under_half_of_it() {
        assert_eq!(pressure(Pressure::Ok, Some(59), None), Pressure::Ok);
        assert_eq!(pressure(Pressure::Ok, Some(60), None), Pressure::Strained);
        assert_eq!(pressure(Pressure::Ok, Some(250), None), Pressure::Saturated);
        // Saturated stays saturated above half its threshold...
        assert_eq!(
            pressure(Pressure::Saturated, Some(130), None),
            Pressure::Saturated
        );
        // ...falls to strained below it, and to ok under half of strained.
        assert_eq!(
            pressure(Pressure::Saturated, Some(100), None),
            Pressure::Strained
        );
        assert_eq!(
            pressure(Pressure::Strained, Some(31), None),
            Pressure::Strained
        );
        assert_eq!(pressure(Pressure::Strained, Some(29), None), Pressure::Ok);
        // No reads or writes in an interval: nothing to hold a state on.
        assert_eq!(pressure(Pressure::Saturated, None, None), Pressure::Ok);
    }
}
