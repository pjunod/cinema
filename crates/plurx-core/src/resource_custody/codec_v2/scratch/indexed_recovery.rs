//! Metadata eligibility for reattaching a single complete indexed output.
//! The eventual serving caller must still verify actual bytes through the
//! retained descriptor-backed reader before constructing its rendition.
use super::{OutputKey, OutputNamesV1, OutputNamingV1};
use crate::resource_custody::codec_v2::SourceAssociation;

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

fn indexed_inventory_matches(
    outputs: &OutputNamesV1,
    files: impl IntoIterator<Item = (Option<OutputKey>, u64)>,
) -> bool {
    if !outputs.init
        || outputs.first_segment != 0
        || outputs.segment_end_exclusive != 1
        || outputs.naming
            != (OutputNamingV1::FiniteVodMetadataV2 {
                encoded_process: false,
            })
    {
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
