use crate::m7_copy::{
    copy_landing_probe, first_packet_time, measure_landing, read_muxer_init_bounded,
};

use crate::queue_fixture::QueueFixture;

pub(super) use super::copy_preparation_fixture::media_file_at;
pub(super) use super::copy_preparation_fixture::retained_support::{
    bare_serve, synthetic_rendition,
};
use super::copy_preparation_fixture::retained_support::{local_serve, synthetic_index};
use super::copy_preparation_fixture::{
    d2_job_state, d2_queue_copy_row, d2_store_with_file, d2_store_with_source_len, fixture_file,
    CopyPreparationAuthority,
};

include!("tests/chunk_01.rs");
include!("tests/chunk_02.rs");
include!("tests/chunk_03.rs");
include!("tests/source_lifetime.rs");
include!("tests/retained_durable.rs");
include!("tests/copy_preparation.rs");
include!("tests/encoded_preparation.rs");

include!("tests/preparation_storage.rs");
include!("tests/split_copy.rs");
include!("tests/copied_audio.rs");
#[cfg(all(target_os = "linux", feature = "cluster-integration-tests"))]
include!("tests/finite_software.rs");
#[cfg(all(target_os = "linux", feature = "cluster-integration-tests"))]
include!("tests/finite_software_restart.rs");

#[cfg(all(target_os = "linux", feature = "cluster-integration-tests"))]
include!("tests/automatic_static.rs");
