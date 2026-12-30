//! Daemon adapters for the application-owned Plex façade census.

use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

#[cfg(test)]
pub(crate) use plurxd_app::plex_census::test_support::CENSUS_FILE;
#[cfg(test)]
pub(crate) use plurxd_app::plex_census::PLEX_OUTCOMES;
pub(crate) use plurxd_app::plex_census::{PlexCensus, PlexOutcome, PLEX_HANDLERS};

/// How often the counts reach disk, and so the most a crash can lose.
pub(crate) const FLUSH_INTERVAL: Duration = Duration::from_secs(60);

/// The wall clock in unix seconds, or `None` when it cannot be read. Never 0
/// for an error: a census must not start, or count time, from a fake epoch.
pub(crate) fn unix_now_s() -> Option<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|elapsed| elapsed.as_secs())
}

/// This build's source date as unix seconds: the earliest clock reading the
/// census trusts. `None` only if the stamp is malformed, which `build.rs`
/// does not produce; the census then has no floor beyond a readable clock.
pub(crate) fn build_source_floor() -> Option<u64> {
    parse_utc_stamp(crate::version::BUILT_AT)
}

/// `YYYY-MM-DDTHH:MM:SSZ` → unix seconds.
fn parse_utc_stamp(stamp: &str) -> Option<u64> {
    let bytes = stamp.as_bytes();
    if bytes.len() != 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return None;
    }
    let field = |range: std::ops::Range<usize>| stamp.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (field(0..4)?, field(5..7)?, field(8..10)?);
    let (hour, minute, second) = (field(11..13)?, field(14..16)?, field(17..19)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let year_of_era = shifted - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    u64::try_from(days * 86_400 + hour * 3_600 + minute * 60 + second).ok()
}

/// Writes the census every [`FLUSH_INTERVAL`] until shutdown. The final write
/// is the daemon's, after its HTTP server stops, not this loop's: this loop is
/// cancelled while requests may still be in flight.
pub(crate) async fn flush_loop(census: Arc<PlexCensus>, shutdown: CancellationToken) {
    let mut ticker =
        tokio::time::interval_at(tokio::time::Instant::now() + FLUSH_INTERVAL, FLUSH_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut failing = false;
    loop {
        tokio::select! {
            () = shutdown.cancelled() => return,
            _ = ticker.tick() => {}
        }
        match census.flush_durable(unix_now_s(), false).await {
            Ok(_) if failing => {
                failing = false;
                tracing::info!("Plex façade census writes recovered");
            }
            Ok(_) => {}
            Err(error) => {
                if !failing {
                    tracing::warn!(
                        %error,
                        "could not write the Plex façade census; counts stay in memory and every \
                         later write retries them"
                    );
                }
                failing = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::plex_outcome;
    use axum::http::StatusCode;
    use plurxd_app::plex_census::test_support::{
        self, cell_index, cell_key, parse, CensusFile, ASIDE_PREFIX, CELLS, FORMAT_VERSION,
        MAX_FILE_BYTES,
    };
    use plurxd_app::plex_census::CensusStart;
    use std::collections::BTreeMap;
    use std::path::Path;

    const SECTION_ALL: usize = 4;
    const PART: usize = 8;
    const DAY: u64 = 86_400;

    fn cell(census: &PlexCensus, handler: &str, outcome: &str) -> u64 {
        let index = cell_index(&format!("{handler}/{outcome}")).expect("known cell");
        census.since_census().expect("restored census")[index]
    }

    fn ledger(census: &PlexCensus) -> test_support::LedgerObservation {
        test_support::ledger(census).expect("restored census")
    }

    fn gap(census: &PlexCensus) -> u64 {
        ledger(census).gap_seconds
    }

    fn started(census: &PlexCensus) -> u64 {
        ledger(census).started_unix_s
    }

    async fn restored(dir: &Path, now: u64) -> PlexCensus {
        restored_with_start(dir, now).await.0
    }

    async fn restored_with_start(dir: &Path, now: u64) -> (PlexCensus, CensusStart) {
        restored_with_floor(dir, Some(now), 0).await
    }

    async fn restored_with_floor(
        dir: &Path,
        now: Option<u64>,
        floor: u64,
    ) -> (PlexCensus, CensusStart) {
        let census = PlexCensus::default();
        let start = census.restore_durable(dir, now, floor).await;
        (census, start)
    }

    fn read_file(dir: &Path) -> CensusFile {
        parse(&std::fs::read(dir.join(CENSUS_FILE)).expect("census file")).expect("valid file")
    }

    fn aside_names(dir: &Path) -> Vec<String> {
        let mut names = std::fs::read_dir(dir)
            .expect("list")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(ASIDE_PREFIX))
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    #[test]
    fn census_cell_keys_round_trip_and_name_only_known_cells() {
        assert_eq!(PLEX_HANDLERS[SECTION_ALL], "section_all");
        assert_eq!(PLEX_HANDLERS[PART], "part");
        for index in 0..CELLS {
            assert_eq!(cell_index(&cell_key(index)), Some(index));
        }
        assert_eq!(
            cell_index("section_all/ok"),
            Some(SECTION_ALL * PLEX_OUTCOMES.len())
        );
        assert_eq!(cell_index("section_all/teapot"), None);
        assert_eq!(cell_index("future_handler/ok"), None);
        assert_eq!(cell_index("section_all"), None);
    }

    #[test]
    fn the_plex_census_clock_floor_is_the_build_source_date() {
        assert_eq!(parse_utc_stamp("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_utc_stamp("2026-10-02T17:52:19Z"), Some(1_790_963_539));
        assert_eq!(parse_utc_stamp("2000-02-29T00:00:00Z"), Some(951_782_400));
        for malformed in [
            "",
            "2026-10-02 17:52:19Z",
            "2026-13-02T00:00:00Z",
            "unknown",
        ] {
            assert_eq!(parse_utc_stamp(malformed), None, "{malformed}");
        }
        // `build.rs` always stamps a parseable source date, and it is after the
        // census existed, so the floor is a real date.
        let floor = build_source_floor().expect("this build's source date");
        assert!(floor >= parse_utc_stamp("2026-10-01T00:00:00Z").expect("date"));
    }

    #[tokio::test]
    async fn a_plex_census_survives_a_clean_restart_and_stays_monotone() {
        let dir = crate::test_tempdir().expect("tempdir");
        let (first, start) = restored_with_start(dir.path(), 1_000).await;
        assert_eq!(
            start,
            CensusStart::Fresh {
                reason: "no census file".to_owned(),
                unusable: false,
            }
        );
        for _ in 0..3 {
            first.record(SECTION_ALL, plex_outcome(StatusCode::OK));
        }
        first.record(PART, plex_outcome(StatusCode::UNAUTHORIZED));
        assert!(first
            .flush_durable(Some(1_100), true)
            .await
            .expect("clean stop"));
        let before = first.since_census().expect("census");
        drop(first);

        let (second, start) = restored_with_start(dir.path(), 1_200).await;
        assert_eq!(start, CensusStart::Continued { unclean: false });
        let after = second.since_census().expect("census");
        assert_eq!(after, before, "a clean restart loses nothing");
        assert_eq!(cell(&second, "section_all", "ok"), 3);
        assert_eq!(cell(&second, "part", "unauthorized"), 1);
        second.record(SECTION_ALL, plex_outcome(StatusCode::OK));
        second.record(SECTION_ALL, plex_outcome(StatusCode::NOT_FOUND));
        let later = second.since_census().expect("census");
        assert!(later
            .iter()
            .zip(before.iter())
            .all(|(now, then)| now >= then));
        assert_eq!(cell(&second, "section_all", "ok"), 4);
        assert_eq!(cell(&second, "section_all", "not_found"), 1);
        // The process counter keeps its in-process meaning.
        let process = second.prometheus();
        assert!(process
            .contains("plurx_plex_requests_total{handler=\"section_all\",outcome=\"ok\"} 1\n"));
        assert!(process.contains(
            "plurx_plex_requests_since_census_total{handler=\"section_all\",outcome=\"ok\"} 4\n"
        ));
        assert_eq!(started(&second), 1_000);
        assert_eq!(ledger(&second).unclean_stops, 0);
        // The hundred seconds between the clean stop and this start were not
        // counted, clean or not.
        assert_eq!(gap(&second), 100);
    }

    #[tokio::test]
    async fn plex_census_downtime_after_a_clean_stop_is_unobserved_time() {
        let dir = crate::test_tempdir().expect("tempdir");
        let first = restored(dir.path(), 1_000).await;
        assert!(first
            .flush_durable(Some(1_100), true)
            .await
            .expect("clean stop"));
        drop(first);
        // Six days stopped cleanly, then one running: one day of census time,
        // not seven.
        let restart = 1_100 + 6 * DAY;
        let second = restored(dir.path(), restart).await;
        assert_eq!(
            ledger(&second).unclean_stops,
            0,
            "a clean stop is not an unclean one"
        );
        assert_eq!(gap(&second), 6 * DAY);
        assert_eq!(
            read_file(dir.path()).gap_seconds,
            6 * DAY,
            "persisted at once"
        );
        assert!(second
            .flush_durable(Some(restart + DAY), false)
            .await
            .expect("write"));
        let census_time = (restart + DAY) - started(&second) - gap(&second);
        assert_eq!(census_time, DAY + 100);
    }

    #[tokio::test]
    async fn a_crash_loses_at_most_the_plex_census_counts_since_the_last_write() {
        let dir = crate::test_tempdir().expect("tempdir");
        let first = restored(dir.path(), 1_000).await;
        // Restoring writes at once, so a crash before the first periodic
        // write still has a bounded window.
        assert_eq!(read_file(dir.path()).last_flush_unix_s, 1_000);
        assert!(!read_file(dir.path()).stopped_cleanly);
        for _ in 0..4 {
            first.record(SECTION_ALL, plex_outcome(StatusCode::OK));
        }
        assert!(first
            .flush_durable(Some(1_060), false)
            .await
            .expect("periodic write"));
        for _ in 0..7 {
            first.record(SECTION_ALL, plex_outcome(StatusCode::OK));
        }
        // A crash, or a lifetime whose later writes all failed: no further
        // write and no clean stop.
        drop(first);

        let (second, start) = restored_with_start(dir.path(), 1_300).await;
        assert_eq!(start, CensusStart::Continued { unclean: true });
        // Exactly the seven requests after the last write are lost: the
        // census is a lower bound, never an over-count.
        assert_eq!(cell(&second, "section_all", "ok"), 4);
        assert_eq!(ledger(&second).unclean_stops, 1);
        assert_eq!(gap(&second), 1_300 - 1_060);
        assert_eq!(started(&second), 1_000);
        // The gap is persisted at once, so a second crash cannot forget it.
        let on_disk = read_file(dir.path());
        assert_eq!((on_disk.unclean_stops, on_disk.gap_seconds), (1, 240));
        drop(second);

        let third = restored(dir.path(), 1_310).await;
        assert_eq!(ledger(&third).unclean_stops, 2);
        assert_eq!(gap(&third), 240 + 10);
        assert!(third
            .flush_durable(Some(1_400), true)
            .await
            .expect("clean stop"));
        drop(third);
        let fourth = restored(dir.path(), 1_500).await;
        assert_eq!(
            ledger(&fourth).unclean_stops,
            2,
            "a clean stop is not an unclean one"
        );
        assert_eq!(gap(&fourth), 250 + 100, "its downtime is still unobserved");
        assert_eq!(cell(&fourth, "section_all", "ok"), 4);
    }

    #[tokio::test]
    async fn the_plex_census_clean_stop_write_is_final() {
        let dir = crate::test_tempdir().expect("tempdir");
        let census = restored(dir.path(), 1_000).await;
        census.record(SECTION_ALL, plex_outcome(StatusCode::OK));
        assert!(census
            .flush_durable(Some(1_050), true)
            .await
            .expect("clean stop"));
        census.record(SECTION_ALL, plex_outcome(StatusCode::OK));
        // A periodic write that lost the race to the clean stop must not
        // overwrite the clean mark.
        assert!(!census
            .flush_durable(Some(1_060), false)
            .await
            .expect("no-op"));
        let on_disk = read_file(dir.path());
        assert!(on_disk.stopped_cleanly);
        assert_eq!(on_disk.last_flush_unix_s, 1_050);
    }

    #[tokio::test]
    async fn a_plex_census_trusts_no_clock_below_the_build_source_date() {
        let dir = crate::test_tempdir().expect("tempdir");
        let floor = 1_000;
        // A clock near 1970 at a fresh start: no start time, no file.
        let (census, start) = restored_with_floor(dir.path(), Some(500), floor).await;
        assert!(matches!(
            start,
            CensusStart::Fresh {
                unusable: false,
                ..
            }
        ));
        assert_eq!(started(&census), 0);
        assert!(census
            .prometheus()
            .contains("\nplurx_plex_census_started_seconds 0\n"));
        assert!(
            !dir.path().join(CENSUS_FILE).exists(),
            "no durable write below the floor"
        );
        census.record(SECTION_ALL, plex_outcome(StatusCode::OK));
        assert!(!census
            .flush_durable(Some(999), false)
            .await
            .expect("deferred"));
        // An unreadable clock is the same, never "0".
        assert!(!census.flush_durable(None, false).await.expect("deferred"));
        assert!(!dir.path().join(CENSUS_FILE).exists());
        // The first trustworthy reading starts the census and keeps the count.
        assert!(census
            .flush_durable(Some(1_500), false)
            .await
            .expect("write"));
        let on_disk = read_file(dir.path());
        assert_eq!(on_disk.started_unix_s, 1_500);
        assert_eq!(on_disk.gap_seconds, 0);
        assert_eq!(on_disk.cells.get("section_all/ok"), Some(&1));
        assert!(census
            .flush_durable(Some(1_600), true)
            .await
            .expect("clean stop"));
        drop(census);

        // A continued census on a bad clock: the unobserved stretch is added
        // at the first trustworthy reading, not from a fake one.
        let (census, start) = restored_with_floor(dir.path(), Some(10), floor).await;
        assert_eq!(start, CensusStart::Continued { unclean: false });
        assert_eq!(gap(&census), 0);
        assert!(read_file(dir.path()).stopped_cleanly, "nothing written yet");
        assert!(!census.flush_durable(None, false).await.expect("deferred"));
        assert!(census
            .flush_durable(Some(2_000), false)
            .await
            .expect("write"));
        assert_eq!(gap(&census), 400);
        assert_eq!(started(&census), 1_500);
    }

    #[tokio::test]
    async fn an_unusable_plex_census_file_starts_a_new_census_without_failing() {
        let cases: [(&str, Vec<u8>, &str); 4] = [
            ("garbage", b"{ not json".to_vec(), "not a census file"),
            (
                "wrong version",
                br#"{"version":2,"started_unix_s":1,"last_flush_unix_s":1,"stopped_cleanly":true,"unclean_stops":0,"gap_seconds":0,"cells":{}}"#.to_vec(),
                "census format v2",
            ),
            (
                "unknown field",
                br#"{"version":1,"started_unix_s":1,"last_flush_unix_s":1,"stopped_cleanly":true,"unclean_stops":0,"gap_seconds":0,"cells":{},"extra":1}"#.to_vec(),
                "unknown field",
            ),
            (
                "oversized",
                vec![b' '; MAX_FILE_BYTES as usize + 1],
                "census cap",
            ),
        ];
        for (name, bytes, why) in cases {
            let dir = crate::test_tempdir().expect("tempdir");
            std::fs::write(dir.path().join(CENSUS_FILE), &bytes).expect("seed");
            let (census, start) = restored_with_start(dir.path(), 5_000).await;
            match &start {
                CensusStart::Fresh {
                    reason,
                    unusable: true,
                } => assert!(reason.contains(why), "{name}: {reason}"),
                other => panic!("{name}: {other:?}"),
            }
            assert_eq!(started(&census), 5_000, "{name}");
            assert!(
                census
                    .since_census()
                    .expect("census")
                    .iter()
                    .all(|count| *count == 0),
                "{name}"
            );
            assert_eq!(
                std::fs::read(dir.path().join(format!("{ASIDE_PREFIX}5000"))).expect("kept aside"),
                bytes,
                "{name}"
            );
            // The new census is written whole, and the next start reads it.
            assert_eq!(read_file(dir.path()).started_unix_s, 5_000, "{name}");
            drop(census);
            let (_again, start) = restored_with_start(dir.path(), 5_100).await;
            assert!(matches!(start, CensusStart::Continued { .. }), "{name}");
        }
    }

    #[tokio::test]
    async fn plex_census_read_errors_are_retried_and_nothing_kept_aside_is_overwritten() {
        let dir = crate::test_tempdir().expect("tempdir");
        // Something at the census path that every read fails on.
        std::fs::create_dir(dir.path().join(CENSUS_FILE)).expect("seed a directory");
        let (census, start) = restored_with_start(dir.path(), 7_000).await;
        match &start {
            CensusStart::Fresh {
                reason,
                unusable: true,
            } => assert!(reason.contains("unreadable after a retry"), "{reason}"),
            other => panic!("{other:?}"),
        }
        assert!(dir.path().join(format!("{ASIDE_PREFIX}7000")).is_dir());
        assert_eq!(read_file(dir.path()).started_unix_s, 7_000);
        drop(census);

        // Two unusable files in the same second keep two copies.
        std::fs::write(dir.path().join(CENSUS_FILE), b"first").expect("seed");
        let _ = restored(dir.path(), 7_000).await;
        std::fs::write(dir.path().join(CENSUS_FILE), b"second").expect("seed");
        let _ = restored(dir.path(), 7_000).await;
        assert_eq!(
            aside_names(dir.path()),
            vec![
                format!("{ASIDE_PREFIX}7000"),
                format!("{ASIDE_PREFIX}7000-1"),
                format!("{ASIDE_PREFIX}7000-2"),
            ]
        );
        assert_eq!(
            std::fs::read(dir.path().join(format!("{ASIDE_PREFIX}7000-1"))).expect("read"),
            b"first"
        );
        assert_eq!(
            std::fs::read(dir.path().join(format!("{ASIDE_PREFIX}7000-2"))).expect("read"),
            b"second"
        );
    }

    #[tokio::test]
    async fn the_plex_census_exposition_is_exactly_the_known_cells() {
        let dir = crate::test_tempdir().expect("tempdir");
        // A cell a newer build wrote for a handler this build does not know.
        let mut cells = BTreeMap::new();
        cells.insert("future_handler/ok".to_owned(), 9);
        cells.insert("section_all/ok".to_owned(), 2);
        let seeded = CensusFile {
            version: FORMAT_VERSION,
            started_unix_s: 700,
            last_flush_unix_s: 900,
            stopped_cleanly: true,
            unclean_stops: 0,
            gap_seconds: 0,
            cells,
        };
        std::fs::write(
            dir.path().join(CENSUS_FILE),
            serde_json::to_vec(&seeded).expect("json"),
        )
        .expect("seed");
        let census = restored(dir.path(), 1_000).await;
        let exposition = census.prometheus();
        let lines = exposition
            .lines()
            .filter(|line| line.starts_with("plurx_plex_requests_since_census_total{"))
            .collect::<Vec<_>>();
        assert_eq!(lines.len(), CELLS);
        let mut index = 0;
        for handler in PLEX_HANDLERS {
            for outcome in PLEX_OUTCOMES {
                let expected = if handler == "section_all" && outcome == "ok" {
                    2
                } else {
                    0
                };
                assert_eq!(
                    lines[index],
                    format!(
                        "plurx_plex_requests_since_census_total{{handler=\"{handler}\",outcome=\"{outcome}\"}} {expected}"
                    )
                );
                index += 1;
            }
        }
        assert!(!exposition.contains("future_handler"));
        for (series, value) in [
            ("plurx_plex_census_started_seconds", 700),
            ("plurx_plex_census_last_flush_seconds", 1_000),
            ("plurx_plex_census_unclean_stops_total", 0),
            ("plurx_plex_census_gap_seconds", 100),
            ("plurx_plex_census_flush_failures_total", 0),
        ] {
            assert!(
                exposition.contains(&format!("\n{series} {value}\n")),
                "{series} {value} in {exposition}"
            );
            assert!(exposition.contains(&format!("# TYPE {series} ")));
        }
        // The unknown cell is carried, not dropped.
        assert_eq!(
            read_file(dir.path()).cells.get("future_handler/ok"),
            Some(&9)
        );
        // A census that was never restored (every test router) exposes the
        // process counter alone.
        let bare = PlexCensus::default().prometheus();
        assert!(!bare.contains("plurx_plex_requests_since_census_total"));
        assert!(!bare.contains("plurx_plex_census_"));
    }
}
