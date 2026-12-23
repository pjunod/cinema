//! Metadata eligibility for reattaching a single complete indexed output.
//! The eventual serving caller must still verify actual bytes through the
//! retained descriptor-backed reader before constructing its rendition.
use super::{OutputKey, OutputNamesV1, OutputNamingV1};
use crate::resource_custody::codec_v2::SourceAssociation;

/// Fixed facts for one byte slice already owned by its writer.
#[derive(Clone, Copy)]
pub(crate) struct IndexedFileDigest {
    pub(crate) len: u64,
    pub(crate) sha256: [u8; 32],
}

impl IndexedFileDigest {
    pub(crate) fn from_bytes(bytes: &[u8]) -> Self {
        use sha2::{Digest, Sha256};
        Self {
            len: bytes.len() as u64,
            sha256: Sha256::digest(bytes).into(),
        }
    }
}

/// The indexed writer carries only this fixed commitment across task join.
pub(crate) fn indexed_output_commitment(
    command: [u8; 32],
    init: IndexedFileDigest,
    identity: IndexedFileDigest,
    segment_zero: IndexedFileDigest,
) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(b"plurx-finite-indexed-output-v1");
    hash.update(command);
    for (tag, file) in [(1u8, init), (2, identity), (3, segment_zero)] {
        hash.update([tag]);
        hash.update(file.len.to_le_bytes());
        hash.update(file.sha256);
    }
    hash.finalize().into()
}

pub(crate) fn is_indexed_output_mode(outputs: &OutputNamesV1) -> bool {
    outputs.naming
        == (OutputNamingV1::FiniteVodMetadataV2 {
            encoded_process: false,
        })
}

pub(crate) fn is_single_indexed_output(outputs: &OutputNamesV1) -> bool {
    is_indexed_output_mode(outputs)
        && outputs.init
        && outputs.first_segment == 0
        && outputs.segment_end_exclusive == 1
}

/// Frozen audit metadata only. An exact profile match carries neither a
/// descriptor nor authority to import, serve or evict a retained output.
pub(crate) struct IndexedRecoveryMetadata<'a> {
    source: &'a SourceAssociation,
    binding: [u8; 32],
}

impl<'a> IndexedRecoveryMetadata<'a> {
    pub(crate) fn from_frozen(
        generation_epoch: u64,
        outputs: &OutputNamesV1,
        source: &'a SourceAssociation,
        media_source_member_count: usize,
        files: impl IntoIterator<Item = (Option<OutputKey>, u64)>,
    ) -> Option<Self> {
        let digest = source.recipe_source_binding.as_bytes();
        let mut binding = [0; 32];
        if generation_epoch != 1
            || media_source_member_count != 1
            || digest.len() != 64
            || !digest
                .iter()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            || hex::decode_to_slice(digest, &mut binding).is_err()
            || !indexed_inventory_matches(outputs, files)
        {
            return None;
        }
        Some(Self { source, binding })
    }

    pub(crate) fn matches(&self, expected: &SourceAssociation, expected_binding: [u8; 32]) -> bool {
        self.source == expected && self.binding == expected_binding
    }
}

pub(crate) fn indexed_inventory_matches(
    outputs: &OutputNamesV1,
    files: impl IntoIterator<Item = (Option<OutputKey>, u64)>,
) -> bool {
    if !is_single_indexed_output(outputs) {
        return false;
    }

    let mut init = false;
    let mut identity = false;
    let mut segment = false;
    for (key, len) in files {
        if len == 0 {
            return false;
        }
        let present = match key {
            Some(OutputKey::Init) => &mut init,
            Some(OutputKey::IdentityMetadata) => &mut identity,
            Some(OutputKey::Segment { index: 0 }) => &mut segment,
            _ => return false,
        };
        if *present {
            return false;
        }
        *present = true;
    }
    init && identity && segment
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_output_commitment_changes_for_each_same_length_mutation() {
        let refs: [&[u8]; 3] = [b"init", b"meta", b"seg0"];
        let digest = |parts: [&[u8]; 3], binding| {
            indexed_output_commitment(
                binding,
                IndexedFileDigest::from_bytes(parts[0]),
                IndexedFileDigest::from_bytes(parts[1]),
                IndexedFileDigest::from_bytes(parts[2]),
            )
        };
        let expected = digest(refs, [1; 32]);
        for entry in 0..3 {
            let mut changed = refs;
            changed[entry] = b"edit";
            assert_ne!(digest(changed, [1; 32]), expected);
        }
        assert_ne!(digest(refs, [2; 32]), expected);
        assert_ne!(digest([refs[1], refs[0], refs[2]], [1; 32]), expected);
    }

    #[test]
    fn indexed_recovery_metadata_matches_only_fresh_exact_source_and_binding() {
        let plan = OutputNamesV1 {
            init: true,
            first_segment: 0,
            segment_end_exclusive: 1,
            naming: OutputNamingV1::FiniteVodMetadataV2 {
                encoded_process: false,
            },
        };
        let files = [
            (Some(OutputKey::Init), 32),
            (Some(OutputKey::IdentityMetadata), 32),
            (Some(OutputKey::Segment { index: 0 }), 256),
        ];
        let stored = SourceAssociation {
            media_file_id: "8".into(),
            object_version: "s1:1:2:3:4:5:6:7".into(),
            recipe_source_binding: hex::encode([7; 32]),
        };
        let candidate = IndexedRecoveryMetadata::from_frozen(1, &plan, &stored, 1, files).unwrap();
        assert!(candidate.matches(&stored, [7; 32]));
        assert!(!candidate.matches(&stored, [8; 32]));
        let mut changed = stored.clone();
        changed.object_version = "s1:1:9:3:4:5:6:7".into();
        assert!(!candidate.matches(&changed, [7; 32]));
        changed = stored.clone();
        changed.recipe_source_binding = "legacy-canonical-rendition-key".into();
        assert!(IndexedRecoveryMetadata::from_frozen(1, &plan, &changed, 1, files).is_none());
        assert!(IndexedRecoveryMetadata::from_frozen(2, &plan, &stored, 1, files).is_none());
        assert!(IndexedRecoveryMetadata::from_frozen(1, &plan, &stored, 2, files).is_none());
    }

    #[test]
    fn indexed_recovery_inventory_requires_exact_zero_origin_and_no_encoded_marker() {
        let plan = OutputNamesV1 {
            init: true,
            first_segment: 0,
            segment_end_exclusive: 1,
            naming: OutputNamingV1::FiniteVodMetadataV2 {
                encoded_process: false,
            },
        };
        let good = [
            (Some(OutputKey::Init), 8),
            (Some(OutputKey::IdentityMetadata), 8),
            (Some(OutputKey::Segment { index: 0 }), 8),
        ];
        assert!(indexed_inventory_matches(&plan, good));

        assert!(!indexed_inventory_matches(&plan, good[..2].iter().copied()));
        assert!(!indexed_inventory_matches(
            &plan,
            good.into_iter()
                .chain([(Some(OutputKey::EncodedProcessMetadata), 1),])
        ));
        for wrong in [
            (Some(OutputKey::Segment { index: 1 }), 8),
            (Some(OutputKey::Segment { index: 0 }), 0),
            (Some(OutputKey::Init), 8),
            (None, 8),
        ] {
            assert!(!indexed_inventory_matches(&plan, [good[0], good[1], wrong]));
        }
        let mut changed = plan.clone();
        changed.first_segment = 1;
        assert!(!indexed_inventory_matches(&changed, good));
        changed = plan.clone();
        changed.segment_end_exclusive = 2;
        assert!(!indexed_inventory_matches(&changed, good));
        changed = plan;
        changed.naming = OutputNamingV1::FiniteVodMetadataV2 {
            encoded_process: true,
        };
        assert!(!indexed_inventory_matches(&changed, good));
    }
}
