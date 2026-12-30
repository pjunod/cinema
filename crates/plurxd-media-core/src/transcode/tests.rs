use super::test_mount_support::{seed_file_with_probe_at, snapshot_probe_request};

include!("tests/chunk_01.rs");
include!("tests/chunk_02.rs");
include!("tests/chunk_03.rs");
include!("tests/chunk_04.rs");
include!("tests/chunk_05.rs");
include!("tests/chunk_06.rs");
include!("tests/chunk_07.rs");
include!("tests/chunk_08.rs");
include!("tests/chunk_09.rs");

#[cfg(unix)]
#[path = "tests/attempt_settlement.rs"]
mod attempt_settlement;
#[cfg(unix)]
#[path = "tests/split_truehd.rs"]
mod split_truehd;

#[path = "tests/output_preparation_turn.rs"]
mod output_preparation_turn;

#[path = "tests/rolling_sent_stream.rs"]
mod rolling_sent_stream;

// TRANSCODE-DECOMPOSITION-PLAN §7 Q3: the syn pass over test-only seams.
#[path = "tests/seam_census.rs"]
mod seam_census;
