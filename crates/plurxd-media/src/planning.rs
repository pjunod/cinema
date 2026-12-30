//! Planning identity shared by catalog generation and finite worker placement.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Main's saved operator choice, read only from the held atomic query.
pub fn vod_reorder_from_snapshot(snapshot: &plurx_core::store::PlaybackPlanningSnapshot) -> bool {
    snapshot
        .settings
        .get("playback.vod_reorder_frames")
        .map(String::as_str)
        == Some("2")
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PlanningBinding {
    pub generation: i64,
    pub source_digest: String,
}
impl PlanningBinding {
    fn snapshot_inputs(
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
    ) -> impl Serialize + '_ {
        (
            "plurx:planning-source-reorder-capacity:v2",
            &snapshot.file,
            &snapshot.probe_json,
            vod_reorder_from_snapshot(snapshot),
            &snapshot.capacity.binding,
            [
                plurx_core::store::keys::MAX_HW_SESSIONS,
                plurx_core::store::keys::SW_POOL_THREADS,
                plurx_core::store::keys::MAX_HW_SESSIONS_PROVENANCE,
                plurx_core::store::keys::SW_POOL_THREADS_PROVENANCE,
            ]
            .map(|key| (key, snapshot.settings.get(key))),
        )
    }

    pub fn from_snapshot(snapshot: &plurx_core::store::PlaybackPlanningSnapshot) -> Self {
        let mut digest = Sha256::new();
        serde_json::to_writer(&mut digest, &Self::snapshot_inputs(snapshot))
            .expect("source snapshot serializes");
        Self {
            generation: snapshot.generation,
            source_digest: hex::encode(digest.finalize()),
        }
    }

    #[cfg(target_os = "linux")]
    pub fn bounded_source_digest(
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
    ) -> Option<[u8; 32]> {
        bounded_digest_bytes(&Self::snapshot_inputs(snapshot)).ok()
    }
}

/// An additive query attached only to the selected ordinary finite route.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FiniteServiceRequest {
    pub recipe_inputs: [u8; 32],
    pub planning_generation: i64,
    pub planning_source_digest: [u8; 32],
}

impl FiniteServiceRequest {
    pub fn observation_key(
        &self,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        target_height: i64,
        audio_index: Option<i64>,
    ) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(b"plurx:finite-service-offer:v1");
        for value in [
            file_id,
            source_size,
            source_mtime,
            target_height,
            audio_index.unwrap_or(-1),
        ] {
            hash.update(value.to_le_bytes());
        }
        hash.update(self.planning_generation.to_le_bytes());
        hash.update(self.planning_source_digest);
        hash.update(self.recipe_inputs);
        hash.finalize().into()
    }
}

/// Adopt carries the canonical response and recipe plus the separate Prepared
/// preview. The aggregate is charged and checked before transport entry.
#[cfg(any(target_os = "linux", test, feature = "test-support"))]
pub const MAX_ADAPTIVE_ATTEMPT_REQUEST_BYTES: usize = 256 * 1024;

#[cfg(any(target_os = "linux", test, feature = "test-support"))]
pub fn bounded_digest<T: serde::Serialize>(value: &T) -> Result<String, String> {
    bounded_digest_bytes(value).map(hex::encode)
}

#[cfg(any(target_os = "linux", test, feature = "test-support"))]
pub fn bounded_digest_bytes<T: serde::Serialize>(value: &T) -> Result<[u8; 32], String> {
    struct HashedEnvelope {
        hash: Sha256,
        bytes: usize,
    }
    impl std::io::Write for HashedEnvelope {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.bytes = self
                .bytes
                .checked_add(bytes.len())
                .filter(|count| *count <= MAX_ADAPTIVE_ATTEMPT_REQUEST_BYTES)
                .ok_or_else(|| {
                    std::io::Error::other("adaptive binding exceeds its fixed envelope")
                })?;
            self.hash.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut output = HashedEnvelope {
        hash: Sha256::new(),
        bytes: 0,
    };
    serde_json::to_writer(&mut output, value)
        .map_err(|_| "adaptive source binding exceeds its bounded request envelope".to_owned())?;
    Ok(output.hash.finalize().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use plurx_core::store::{PlanningCapacity, PlaybackPlanningSnapshot};

    #[test]
    fn binding_uses_exact_saved_reorder_choice_and_ignores_attribution() {
        let mut snapshot = PlaybackPlanningSnapshot {
            file: plurx_core::testfixtures::hevc_media_file("title.mkv".into()),
            probe_json: None,
            settings: Default::default(),
            capacity: PlanningCapacity::unverified(&Default::default()),
            generation: 7,
            item_title: None,
        };
        let original = PlanningBinding::from_snapshot(&snapshot);
        assert_eq!(original.generation, 7);
        snapshot.item_title = Some("edited title".into());
        for off in ["0", "02", "2 ", "true"] {
            snapshot
                .settings
                .insert("playback.vod_reorder_frames".into(), off.into());
            assert!(!vod_reorder_from_snapshot(&snapshot));
            assert_eq!(PlanningBinding::from_snapshot(&snapshot), original);
        }
        snapshot
            .settings
            .insert("playback.vod_reorder_frames".into(), "2".into());
        assert!(vod_reorder_from_snapshot(&snapshot));
        let enabled = PlanningBinding::from_snapshot(&snapshot);
        assert_ne!(enabled.source_digest, original.source_digest);
        assert_eq!(
            bounded_digest(&PlanningBinding::snapshot_inputs(&snapshot))
                .expect("small planning snapshot"),
            enabled.source_digest
        );
    }

    #[test]
    fn bounded_digest_counts_serialized_bytes_including_quotes() {
        let mut value = "x".repeat(MAX_ADAPTIVE_ATTEMPT_REQUEST_BYTES - 2);
        assert_eq!(
            bounded_digest(&value).expect("exact boundary"),
            hex::encode(Sha256::digest(
                serde_json::to_vec(&value).expect("JSON string")
            ))
        );
        value.push('x');
        assert!(bounded_digest(&value).is_err());
    }

    #[test]
    fn finite_service_key_preserves_v1_byte_order_and_absent_audio_sentinel() {
        let request = FiniteServiceRequest {
            recipe_inputs: [4; 32],
            planning_generation: 7,
            planning_source_digest: [5; 32],
        };
        assert_eq!(
            hex::encode(request.observation_key(1, 2, 3, 720, None)),
            "9f69269ff2fb910d737faf8b4a5c0794cc836c2613422cbebb827713fd4c0be1"
        );
    }
}
