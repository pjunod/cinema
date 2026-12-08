//! Complete-title Dolby Vision metadata, stored in the source's probe document.
//!
//! This is not a window sample or a count of RPU NAL units. The scanner accounts
//! for every display frame the decoder would output, judging each access unit
//! by the renderer pipeline's own rules without decoding it, and reaches clean
//! EOF.
//! The probe publisher owns the source-revision fence and replaces the complete
//! probe document atomically; these facts must never be copied to a new source.

use serde::{Deserialize, Serialize};

pub const PROBE_FIELD: &str = "plurx_dv_title_v1";
pub const SCHEMA: u32 = 1;

/// Enhancement layer declaration across every displayed RPU of this source.
/// Old schema-1 documents lack the field and remain unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleElKind {
    Fel,
    Mel,
}

fn unknown_el_kind() -> TitleConstant<TitleElKind> {
    TitleConstant::Unknown
}

/// A title constant cannot be selected by taking the last frame's value.
/// Missing metadata anywhere leaves it unknown; conflicting observations leave
/// it inconsistent. Neither can supply an endpoint or mastering declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "value", rename_all = "snake_case")]
pub enum TitleConstant<T> {
    Unknown,
    Consistent(T),
    Inconsistent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MasteringLuminance {
    /// L6 minimum mastering luminance, in units of 0.0001 cd/m².
    pub min_1e4_nits: u32,
    /// L6 maximum mastering luminance, in whole cd/m². Never L6 MaxCLL.
    pub max_nits: u32,
}

/// Raw L9 representation, retained for the later HDR10 metadata writer. A
/// preset index is not a BT.2020 declaration. Custom coordinates are the
/// original integer metadata units, not a guessed conversion to SEI units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MasteringPrimaries {
    pub index: u8,
    pub custom_xy: Option<[u16; 8]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DvTitleStats {
    pub schema: u32,
    /// True only after successful demux EOF over every access unit, without a
    /// refusal.
    pub complete: bool,
    pub decoded_frames: u64,
    pub valid_l1_frames: u64,
    pub missing_l1_frames: u64,
    pub invalid_l1_frames: u64,
    /// Maximum valid L1 max_pq in original 12-bit PQ code units.
    pub max_l1_pq: Option<u16>,
    pub mastering_luminance: TitleConstant<MasteringLuminance>,
    pub mastering_primaries: TitleConstant<MasteringPrimaries>,
    #[serde(default = "unknown_el_kind")]
    pub el_kind: TitleConstant<TitleElKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleEligibility {
    Eligible,
    Incomplete,
    MissingL1,
    InvalidL1,
    InvalidAggregate,
}

impl TitleEligibility {
    /// The eventual session owner names this decline once for the whole
    /// session; individual windows cannot choose a different output policy.
    pub fn master_reason(self) -> Option<&'static str> {
        match self {
            Self::Eligible => None,
            Self::Incomplete => {
                Some("complete-title Dolby Vision L1 scan unavailable; master grade sent")
            }
            Self::MissingL1 => Some(
                "Dolby Vision L1 missing on a title frame; master grade sent for the whole session",
            ),
            Self::InvalidL1 => Some(
                "Dolby Vision L1 invalid on a title frame; master grade sent for the whole session",
            ),
            Self::InvalidAggregate => {
                Some("invalid complete-title Dolby Vision scan; master grade sent")
            }
        }
    }
}

/// A recorded kind with no full layer to reconstruct; see
/// [`title_scan_rules_out_fel`].
pub fn el_kind_rules_out_fel(kind: TitleConstant<TitleElKind>) -> bool {
    match kind {
        TitleConstant::Consistent(kind) => kind != TitleElKind::Fel,
        TitleConstant::Inconsistent => true,
        TitleConstant::Unknown => false,
    }
}

impl DvTitleStats {
    /// The enhancement-layer kind, when every displayed RPU declared the same
    /// one. The scanner reads it from each RPU's NLQ: an identity residual
    /// (zero offset, dead-zone slope and threshold) is a minimal layer (MEL),
    /// anything else a full one (FEL).
    pub fn consistent_el_kind(self) -> Option<TitleElKind> {
        match self.el_kind {
            TitleConstant::Consistent(kind) => Some(kind),
            TitleConstant::Unknown | TitleConstant::Inconsistent => None,
        }
    }

    pub fn eligibility(self) -> TitleEligibility {
        let total = self
            .valid_l1_frames
            .checked_add(self.missing_l1_frames)
            .and_then(|n| n.checked_add(self.invalid_l1_frames));
        if self.schema != SCHEMA
            || total != Some(self.decoded_frames)
            || self.max_l1_pq.is_some_and(|code| code > 4095)
            || (self.valid_l1_frames > 0) != self.max_l1_pq.is_some()
            || matches!(self.mastering_luminance,
                TitleConstant::Consistent(value)
                if value.max_nits == 0 || value.max_nits > 10_000
                    || value.min_1e4_nits > 10_000
                    || u64::from(value.min_1e4_nits) >= u64::from(value.max_nits) * 10_000)
            || matches!(self.mastering_primaries,
                TitleConstant::Consistent(value)
                if (value.index == 255) != value.custom_xy.is_some())
        {
            return TitleEligibility::InvalidAggregate;
        }
        if !self.complete || self.decoded_frames == 0 {
            return TitleEligibility::Incomplete;
        }
        if self.invalid_l1_frames != 0 {
            return TitleEligibility::InvalidL1;
        }
        if self.missing_l1_frames != 0 {
            return TitleEligibility::MissingL1;
        }
        TitleEligibility::Eligible
    }

    /// The fixed per-title fallback is 4000 / 0.005 nits. L1 min never enters
    /// this value, so a scene change cannot pump the black floor.
    pub fn mastering_or_default(self) -> MasteringLuminance {
        match self.mastering_luminance {
            TitleConstant::Consistent(value)
                if value.max_nits > 0
                    && value.max_nits <= 10_000
                    && value.min_1e4_nits <= 10_000
                    && u64::from(value.min_1e4_nits) < u64::from(value.max_nits) * 10_000 =>
            {
                value
            }
            _ => MasteringLuminance {
                min_1e4_nits: 50,
                max_nits: 4000,
            },
        }
    }

    /// Old or future probe documents are unknown, never eligible by default.
    pub fn from_probe_json(document: &str) -> Option<Self> {
        Self::from_probe_value(&serde_json::from_str(document).ok()?)
    }

    /// The same, from a probe document a caller already parsed.
    pub fn from_probe_value(document: &serde_json::Value) -> Option<Self> {
        let stats: Self = serde_json::from_value(document.get(PROBE_FIELD)?.clone()).ok()?;
        (stats.schema == SCHEMA).then_some(stats)
    }
}

/// The enhancement-layer kind the complete-title scan recorded in a probe
/// document; `None` before the scan, for an unreadable record, or when the
/// title's RPUs disagree.
pub fn title_el_kind_from_probe(document: Option<&str>) -> Option<TitleElKind> {
    DvTitleStats::from_probe_json(document?)?.consistent_el_kind()
}

/// Whether the complete-title scan recorded that this title has no full
/// enhancement layer to reconstruct: every RPU declared a minimal layer
/// (MEL), or the RPUs disagree. The renderer refuses those RPUs, so measuring
/// such a title can only fail. An unknown kind rules nothing out: a reused
/// aggregate from before the field is republished as unknown without its
/// frames ever being classified. Neither does a malformed record or a
/// document without one.
/// [`crate::store`]'s FEL sweeps apply the same test in SQL.
pub fn title_scan_rules_out_fel(document: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(document)
        .ok()
        .and_then(|doc| doc.get(PROBE_FIELD)?.get("el_kind").cloned())
        .is_some_and(|recorded| {
            serde_json::from_value::<TitleConstant<TitleElKind>>(recorded)
                .is_ok_and(el_kind_rules_out_fel)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MEL titles were FEL-qualified, refused by the renderer on every
    /// window, and looped their title scans for days. A recorded MEL or
    /// inconsistent kind takes a title out of qualification; an unknown or
    /// missing record does not.
    #[test]
    fn a_recorded_mel_or_inconsistent_layer_leaves_fel_qualification() {
        let doc = |el_kind: serde_json::Value| {
            serde_json::json!({ PROBE_FIELD: { "complete": 1, "el_kind": el_kind } }).to_string()
        };
        assert!(!title_scan_rules_out_fel(&doc(
            serde_json::json!({"state":"consistent","value":"fel"})
        )));
        assert!(!title_scan_rules_out_fel(&doc(
            serde_json::json!({"state":"unknown"})
        )));
        assert!(!title_scan_rules_out_fel(&doc(serde_json::json!(
            "garbage"
        ))));
        for ruled_out in [
            serde_json::json!({"state":"consistent","value":"mel"}),
            serde_json::json!({"state":"inconsistent"}),
        ] {
            assert!(
                title_scan_rules_out_fel(&doc(ruled_out.clone())),
                "{ruled_out}"
            );
        }
        assert!(!title_scan_rules_out_fel(
            r#"{"plurx_dv_title_v1":{"complete":1}}"#
        ));
        assert!(!title_scan_rules_out_fel("{}"));
        assert!(!title_scan_rules_out_fel("not json"));
    }

    fn complete() -> DvTitleStats {
        DvTitleStats {
            schema: SCHEMA,
            complete: true,
            decoded_frames: 3,
            valid_l1_frames: 3,
            missing_l1_frames: 0,
            invalid_l1_frames: 0,
            max_l1_pq: Some(0),
            mastering_luminance: TitleConstant::Unknown,
            mastering_primaries: TitleConstant::Unknown,
            el_kind: TitleConstant::Unknown,
        }
    }

    #[test]
    fn title_eligibility_requires_complete_exact_display_frame_coverage() {
        let good = complete();
        assert_eq!(good.eligibility(), TitleEligibility::Eligible);
        assert_eq!(
            DvTitleStats {
                complete: false,
                ..good
            }
            .eligibility(),
            TitleEligibility::Incomplete
        );
        assert_eq!(
            DvTitleStats {
                decoded_frames: 4,
                ..good
            }
            .eligibility(),
            TitleEligibility::InvalidAggregate
        );
        assert_eq!(
            DvTitleStats {
                valid_l1_frames: 2,
                missing_l1_frames: 1,
                ..good
            }
            .eligibility(),
            TitleEligibility::MissingL1
        );
        assert_eq!(
            DvTitleStats {
                valid_l1_frames: 2,
                invalid_l1_frames: 1,
                ..good
            }
            .eligibility(),
            TitleEligibility::InvalidL1
        );
        assert_eq!(
            DvTitleStats {
                valid_l1_frames: u64::MAX,
                missing_l1_frames: 1,
                ..good
            }
            .eligibility(),
            TitleEligibility::InvalidAggregate
        );
        assert_eq!(
            DvTitleStats {
                max_l1_pq: Some(4096),
                ..good
            }
            .eligibility(),
            TitleEligibility::InvalidAggregate
        );
        assert_eq!(
            DvTitleStats {
                max_l1_pq: None,
                ..good
            }
            .eligibility(),
            TitleEligibility::InvalidAggregate
        );
        assert_eq!(
            DvTitleStats {
                decoded_frames: 0,
                valid_l1_frames: 0,
                max_l1_pq: None,
                ..good
            }
            .eligibility(),
            TitleEligibility::Incomplete
        );
    }

    #[test]
    fn title_defaults_are_constant_and_old_probe_documents_remain_unknown() {
        let good = complete();
        assert_eq!(
            good.mastering_or_default(),
            MasteringLuminance {
                min_1e4_nits: 50,
                max_nits: 4000
            }
        );
        assert_eq!(
            DvTitleStats {
                mastering_luminance: TitleConstant::Inconsistent,
                ..good
            }
            .mastering_or_default(),
            good.mastering_or_default()
        );
        assert!(DvTitleStats::from_probe_json("{}").is_none());
        let mut doc = serde_json::json!({ PROBE_FIELD: good });
        assert_eq!(DvTitleStats::from_probe_json(&doc.to_string()), Some(good));
        doc[PROBE_FIELD]
            .as_object_mut()
            .expect("probe fixture object")
            .remove("el_kind");
        assert_eq!(DvTitleStats::from_probe_json(&doc.to_string()), Some(good));
        doc[PROBE_FIELD]["el_kind"] = serde_json::json!({"state":"consistent","value":"fel"});
        assert_eq!(
            DvTitleStats::from_probe_json(&doc.to_string())
                .expect("valid FEL probe fixture")
                .el_kind,
            TitleConstant::Consistent(TitleElKind::Fel)
        );
        doc[PROBE_FIELD]["schema"] = serde_json::json!(2);
        assert!(DvTitleStats::from_probe_json(&doc.to_string()).is_none());
    }
}
