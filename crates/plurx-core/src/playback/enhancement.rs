//! What Dolby Vision enhancement the delivered picture actually carries, as
//! the player shows it: short badges for what is active (FEL, RPU, DYN) and
//! plain detail rows for everything, including why something is not in use.
//!
//! A badge is active only for Cinema's own work: the server applied the
//! enhancement itself, or it reaches the display because of what the server
//! did to the stream. A source's own Dolby Vision handed to the display
//! unchanged is the file's normal use; its rows say so and no badge is active.
//! Those rows state what was delivered, never what the device is doing with
//! it: a player that fell back from Dolby Vision still shows them truthfully.
//!
//! A Profile 7 enhancement layer is full (FEL) or minimal (MEL). A MEL's
//! residual is the identity, so it adds no picture detail and the Dolby grade
//! is all in the RPU. The complete-title scan records which one a title has;
//! a MEL title's enhancement-layer row says MEL and is never active.
//!
//! The server computes this once so every client renders the same thing and
//! none has to reconstruct the delivery route from wire fields.

use serde::{Deserialize, Serialize};

/// The enhancements a badge can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EnhancementBadge {
    /// The enhancement-layer row. Active only while a full enhancement
    /// layer's residual is in the delivered picture. A minimal layer (MEL)
    /// keeps this row, inactive, and its text names it MEL; the wire label
    /// stays `FEL` so a receiver built before MEL was named still decodes it.
    #[serde(rename = "FEL")]
    Fel,
    /// The RPU's reshaping (polynomial/MMR) was applied by the server.
    #[serde(rename = "RPU")]
    Rpu,
    /// Dolby Vision dynamic display metadata (L1/L2/L8) the server applied
    /// itself, or that reaches the display in a stream the server rewrote.
    #[serde(rename = "DYN")]
    Dyn,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnhancementDetail {
    pub badge: EnhancementBadge,
    pub active: bool,
    /// One plain sentence: what it is when active, why not when inactive.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaybackEnhancement {
    /// Badges for the active enhancements only, in display order.
    pub active: Vec<EnhancementBadge>,
    /// Every enhancement that applies to this source, active or not.
    pub details: Vec<EnhancementDetail>,
    /// The FEL/RPU badges of a processed HDR10 delivery are shown only while
    /// the client holds a current `effective_processing` report for this
    /// generation (they clear on seek, fallback or replacement with it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub requires_effective_processing: bool,
    /// `fel` or `mel`: the source's enhancement layer as the complete-title
    /// scan classified it, so a client naming the layer it composed itself
    /// (the Linux player's EL pill) says which one. Absent for a source
    /// without one, or before the scan has run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub el_kind: Option<crate::scan::dv_title::TitleElKind>,
    /// The `Dolby Vision metadata` row of a delivery the server does not
    /// process. A processed delivery's row describes its current processing
    /// report, so it travels with that report (`effective_processing`), not
    /// here, and this is omitted.
    ///
    /// Decoded leniently: a row this build cannot read is dropped, never the
    /// enhancement it rides in (a relayed start must not fail over a
    /// diagnostic row).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_rows"
    )]
    pub dv_metadata: Option<super::dv_provenance::DvMetadataRows>,
}

fn lenient_rows<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<super::dv_provenance::DvMetadataRows>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

impl PlaybackEnhancement {
    /// Drop a Dolby Vision metadata row that is out of shape, keeping the
    /// rest. A receiver calls this before relaying.
    pub fn drop_ill_formed_rows(&mut self) {
        if self
            .dv_metadata
            .as_ref()
            .is_some_and(|rows| !rows.is_well_formed())
        {
            self.dv_metadata = None;
        }
    }

    /// Whether a decoded value has the shape [`playback_enhancement`] builds:
    /// at most one detail per badge, each with one bounded sentence, and
    /// `active` exactly the active details' badges in order. A receiver
    /// relays a Source's rows only when they hold.
    pub fn is_well_formed(&self) -> bool {
        const MAX_TEXT: usize = 1024;
        let mut seen = Vec::with_capacity(3);
        for detail in &self.details {
            if seen.contains(&detail.badge)
                || detail.text.trim().is_empty()
                || detail.text.len() > MAX_TEXT
                || detail.text.chars().any(char::is_control)
            {
                return false;
            }
            seen.push(detail.badge);
        }
        self.details.len() <= 3
            && self
                .details
                .iter()
                .filter(|detail| detail.active)
                .map(|detail| detail.badge)
                .eq(self.active.iter().copied())
    }
}

/// How many of the served frames' display mappings applied the title's creative trims.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CreativeTrims {
    #[default]
    None,
    Partial,
    All,
}

/// How the picture reaches the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnhancementRoute {
    /// Dolby Vision delivered as the source's own profile.
    NativeDolbyVision,
    /// Profile 7 rewritten to 8.1 from the base layer: the EL is dropped.
    ConvertedProfile81,
    /// The reconstructed picture re-encoded as 8.1 with the FEL baked in.
    ReconstructedProfile81 { fel_contributed: bool },
    /// Server-processed HDR10 (HDR10-E).
    ProcessedHdr10 {
        fel_contributed: bool,
        display_target: Option<u32>,
        /// How many served frames' display mappings applied the title's creative trims.
        creative_trims: CreativeTrims,
    },
    /// Server reconstructed SDR, awarded only from its current processing report.
    ProcessedSdr {
        fel_contributed: bool,
        display_target: Option<u32>,
        /// How many served frames' display mappings applied the title's creative trims.
        creative_trims: CreativeTrims,
    },
    /// The HDR10 base layer with the Dolby Vision metadata removed.
    Hdr10Base,
    /// Tone-mapped to SDR for an SDR display: nothing of Dolby Vision reaches
    /// the picture, and the rows say so rather than showing nothing.
    ToneMappedSdr,
    /// SDR or any other output: no Dolby Vision enhancement applies.
    Other,
}

/// What the title scans recorded in a source's probe document that these
/// rows read: the display-metadata levels and the enhancement-layer kind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TitleScanFacts {
    /// `plurx_dv_levels_v1`; `None` until the levels pass has read the title.
    pub levels: Option<crate::scan::dv_levels::DvTitleLevels>,
    /// `plurx_dv_title_v1`'s consistent enhancement-layer kind.
    pub el_kind: Option<crate::scan::dv_title::TitleElKind>,
}

impl TitleScanFacts {
    pub fn from_probe(document: Option<&str>) -> Self {
        Self {
            levels: crate::scan::dv_levels::title_levels_from_probe(document),
            el_kind: crate::scan::dv_title::title_el_kind_from_probe(document),
        }
    }
}

#[derive(Debug, Clone)]
pub struct EnhancementFacts<'a> {
    /// Source Dolby Vision profile (5, 7, 8); `None` for a non-DV source.
    pub source_profile: Option<u8>,
    /// Whether the source declares an enhancement layer.
    pub source_el_present: Option<bool>,
    /// Full or minimal, as the complete-title scan classified the layer from
    /// its RPUs; `None` until the scan has run or when its RPUs disagree.
    pub el_kind: Option<crate::scan::dv_title::TitleElKind>,
    pub route: EnhancementRoute,
    /// Developer tab: "Process Dolby Vision for HDR output". `None` when the
    /// caller does not hold the settings snapshot (a prepared successor).
    pub hdr_processing_enabled: Option<bool>,
    /// Developer tab: FEL re-encode to Profile 8.1.
    pub fel_reencode_enabled: Option<bool>,
    /// Why processing was declined for this play, when it was.
    pub decline_reason: Option<&'a str>,
    /// The title's recorded display-metadata levels (`plurx_dv_levels_v1`);
    /// `None` until the levels pass has read it.
    pub levels: Option<&'a crate::scan::dv_levels::DvTitleLevels>,
}

fn detail(badge: EnhancementBadge, active: bool, text: impl Into<String>) -> EnhancementDetail {
    EnhancementDetail {
        badge,
        active,
        text: text.into(),
    }
}

/// `None` for a source without Dolby Vision: the player shows nothing.
pub fn playback_enhancement(facts: &EnhancementFacts<'_>) -> Option<PlaybackEnhancement> {
    use EnhancementBadge::{Dyn, Fel, Rpu};
    let profile = facts.source_profile?;
    let has_el = profile == 7 && facts.source_el_present != Some(false);
    // A minimal layer contributes nothing, so its row never claims the layer
    // as missing detail or as a dropped enhancement; only a receipt that the
    // server composed a full layer can make the row active.
    let mel = has_el && facts.el_kind == Some(crate::scan::dv_title::TitleElKind::Mel);
    let mel_row = |how: &str| {
        detail(
            Fel,
            false,
            format!(
                "MEL: minimal enhancement layer{how} — it adds no picture detail; \
                 the Dolby grade is in the RPU"
            ),
        )
    };
    let not_used = |setting: Option<bool>, setting_name: &str| -> String {
        match (setting, facts.decline_reason) {
            (Some(false), _) => {
                format!("not used — {setting_name} is off in Settings → Playback")
            }
            (_, Some(reason)) => format!("not used for this play — {reason}"),
            (_, None) => "not used for this play".to_owned(),
        }
    };
    let mut details = Vec::new();
    let mut requires_effective_processing = false;
    match &facts.route {
        EnhancementRoute::NativeDolbyVision => {
            if mel {
                details.push(mel_row(" delivered for the display"));
            } else if has_el && facts.el_kind.is_none() {
                // Unscanned, or its RPUs disagree: the version line says
                // "type not yet scanned", and this row does not guess FEL.
                details.push(detail(
                    Fel,
                    false,
                    "Enhancement layer: delivered for the display to decode — the title \
                     scan has not yet said whether it is full (FEL) or minimal (MEL)",
                ));
            } else if has_el {
                details.push(detail(
                    Fel,
                    false,
                    "FEL: delivered for the display to decode",
                ));
            } else if profile == 7 {
                details.push(detail(Fel, false, "FEL: not in this source"));
            }
            details.push(detail(
                Rpu,
                false,
                "RPU: delivered unchanged for the display to apply",
            ));
            details.push(detail(
                Dyn,
                false,
                "DYN: delivered unchanged for the display to apply",
            ));
        }
        EnhancementRoute::ConvertedProfile81 => {
            if mel {
                details.push(mel_row(" dropped for Profile 8.1, losing nothing"));
            } else if has_el {
                // Said outright (Curator ADR 0031 §7): a viewer who chose the
                // FEL remux should read that this play drops its layer, not
                // infer it from the RPU line.
                details.push(detail(
                    Fel,
                    false,
                    format!(
                        "FEL: {} — the enhancement layer is dropped and this plays as Profile 8.1",
                        not_used(facts.fel_reencode_enabled, "FEL re-encode")
                    ),
                ));
            }
            details.push(detail(
                Rpu,
                false,
                "RPU: converted to Profile 8.1 — without the enhancement layer its \
                 reshaping is a pass-through; its dynamic metadata is DYN",
            ));
            details.push(detail(
                Dyn,
                true,
                "DYN: Dolby Vision dynamic metadata carried to the display in the \
                 converted Profile 8.1 stream",
            ));
        }
        EnhancementRoute::ReconstructedProfile81 { fel_contributed } => {
            if mel && !*fel_contributed {
                details.push(mel_row(""));
            } else {
                details.push(detail(
                    Fel,
                    *fel_contributed,
                    if *fel_contributed {
                        "FEL: full enhancement layer reconstructed into the picture"
                    } else {
                        // Only the selected plan or its served-window receipt can
                        // say the base layer came from composition; neither did.
                        "FEL: not confirmed for this play — the processing receipt does not \
                     report the enhancement layer composed into the picture"
                    },
                ));
            }
            details.push(detail(
                Rpu,
                true,
                "RPU: reshaping applied by the server; a rewritten 8.1 RPU carries \
                 its dynamic metadata (DYN)",
            ));
            details.push(detail(
                Dyn,
                true,
                "DYN: Dolby Vision dynamic metadata carried to the display",
            ));
        }
        EnhancementRoute::ProcessedHdr10 {
            fel_contributed,
            display_target,
            creative_trims,
        } => {
            requires_effective_processing = true;
            if mel && !*fel_contributed {
                details.push(mel_row(""));
            } else if has_el {
                details.push(detail(
                    Fel,
                    *fel_contributed,
                    if *fel_contributed {
                        "FEL: full enhancement layer reconstructed into the picture"
                    } else {
                        "FEL: no enhancement-layer detail in this window"
                    },
                ));
            }
            details.push(detail(
                Rpu,
                true,
                "RPU: base reshaping (polynomial and MMR) applied by the server",
            ));
            details.push(detail(
                Dyn,
                display_target.is_some(),
                display_target.map_or_else(
                    || "DYN: not carried — HDR10 has no Dolby Vision dynamic metadata".into(),
                    |nits| match creative_trims {
                        CreativeTrims::All => format!("DYN: per-shot Dolby display mapping for a {nits}-nit display by the server, with the colourist's creative trims"),
                        CreativeTrims::Partial => format!("DYN: per-shot Dolby display mapping for a {nits}-nit display by the server, with the colourist's creative trims on some shots"),
                        CreativeTrims::None => format!("DYN: per-shot L1 metadata mapped for a {nits}-nit display by the server (L1 only; creative trims are not applied)"),
                    },
                ),
            ));
        }
        EnhancementRoute::ProcessedSdr {
            fel_contributed,
            display_target,
            creative_trims,
        } => {
            requires_effective_processing = true;
            if mel && !*fel_contributed {
                details.push(mel_row(""));
            } else if has_el {
                details.push(detail(
                    Fel,
                    *fel_contributed,
                    if *fel_contributed {
                        "FEL: full enhancement layer reconstructed into the SDR picture"
                    } else {
                        "FEL: no enhancement-layer detail in this window"
                    },
                ));
            }
            details.push(detail(
                Rpu,
                true,
                "RPU: base reshaping applied by the server before SDR conversion",
            ));
            details.push(detail(
                Dyn,
                *display_target == Some(100),
                match (*display_target == Some(100), creative_trims) {
                    (true, CreativeTrims::All) => "DYN: per-shot Dolby display mapping for 100-nit BT.709 SDR by the server, with the colourist's creative trims",
                    (true, CreativeTrims::Partial) => "DYN: per-shot Dolby display mapping for 100-nit BT.709 SDR by the server, with the colourist's creative trims on some shots",
                    (true, CreativeTrims::None) => "DYN: per-shot L1 mapped for 100-nit BT.709 SDR by the server (L1 only; creative trims are not applied)",
                    (false, _) => "DYN: no current per-shot L1 mapping receipt",
                },
            ));
        }
        EnhancementRoute::Hdr10Base => {
            let why = not_used(facts.hdr_processing_enabled, "Dolby Vision processing");
            if mel {
                details.push(mel_row(""));
            } else if has_el {
                details.push(detail(Fel, false, format!("FEL: {why}")));
            }
            details.push(detail(Rpu, false, format!("RPU: {why}")));
            details.push(detail(
                Dyn,
                false,
                "DYN: not carried — HDR10 has no Dolby Vision dynamic metadata",
            ));
        }
        EnhancementRoute::ToneMappedSdr => {
            // A declined processed SDR output names its reason here, as the
            // HDR10 base does; the SDR statement stays (docs/API.md). The
            // reason is formatted directly, not through `not_used`, because a
            // worker-degraded decline can arrive while the setting reads off.
            let sdr = "this display gets SDR, tone-mapped from the HDR10 base";
            let why = match facts.decline_reason {
                Some(reason) => format!("not used for this play — {reason}; {sdr}"),
                None => format!("not used — {sdr}"),
            };
            if mel {
                details.push(mel_row(""));
            } else if has_el {
                details.push(detail(Fel, false, format!("FEL: {why}")));
            }
            details.push(detail(Rpu, false, format!("RPU: {why}")));
            details.push(detail(
                Dyn,
                false,
                "DYN: not carried — SDR has no Dolby Vision dynamic metadata",
            ));
        }
        EnhancementRoute::Other => return None,
    }
    let active = details
        .iter()
        .filter(|detail| detail.active)
        .map(|detail| detail.badge)
        .collect();
    let dv_metadata = if requires_effective_processing {
        None
    } else {
        super::dv_provenance::dv_metadata_rows(&facts.route, facts.levels)
    };
    Some(PlaybackEnhancement {
        active,
        details,
        requires_effective_processing,
        el_kind: facts.el_kind.filter(|_| has_el),
        dv_metadata,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use EnhancementBadge::{Dyn, Fel, Rpu};

    fn facts(route: EnhancementRoute) -> EnhancementFacts<'static> {
        EnhancementFacts {
            source_profile: Some(7),
            source_el_present: Some(true),
            el_kind: None,
            route,
            hdr_processing_enabled: Some(true),
            fel_reencode_enabled: Some(false),
            decline_reason: None,
            levels: None,
        }
    }

    #[test]
    fn processed_sdr_dyn_requires_the_actual_100_nit_mapping() {
        for target in [None, Some(100)] {
            let enhancement = playback_enhancement(&EnhancementFacts {
                source_profile: Some(7),
                source_el_present: Some(true),
                el_kind: None,
                route: EnhancementRoute::ProcessedSdr {
                    fel_contributed: true,
                    display_target: target,
                    creative_trims: CreativeTrims::None,
                },
                hdr_processing_enabled: Some(true),
                fel_reencode_enabled: None,
                decline_reason: None,
                levels: None,
            })
            .expect("DV source");
            assert!(enhancement.requires_effective_processing);
            assert_eq!(enhancement.active.contains(&Dyn), target == Some(100));
            assert!(enhancement.active.contains(&Fel));
            assert!(enhancement.active.contains(&Rpu));
            assert!(!enhancement
                .details
                .iter()
                .any(|detail| detail.text.contains("trims applied")));
        }
    }
    #[test]
    fn processed_hdr10_with_fel_shows_fel_and_rpu_only() {
        let shown = playback_enhancement(&facts(EnhancementRoute::ProcessedHdr10 {
            fel_contributed: true,
            display_target: None,
            creative_trims: CreativeTrims::None,
        }))
        .expect("DV source");
        assert_eq!(shown.active, [Fel, Rpu]);
        assert!(shown.requires_effective_processing);
        assert!(shown.details.iter().any(|d| d.badge == Dyn && !d.active));
    }

    #[test]
    fn targeted_hdr10_dyn_names_bucket_and_l1_limit() {
        let shown = playback_enhancement(&facts(EnhancementRoute::ProcessedHdr10 {
            fel_contributed: true,
            display_target: Some(1600),
            creative_trims: CreativeTrims::None,
        }))
        .expect("DV source");
        assert_eq!(shown.active, [Fel, Rpu, Dyn]);
        let dyn_detail = shown.details.iter().find(|d| d.badge == Dyn).expect("DYN");
        assert!(dyn_detail.text.contains("1600-nit"));
        assert!(dyn_detail.text.contains("L1 only"));
        assert!(shown.requires_effective_processing);
        let trimmed = playback_enhancement(&facts(EnhancementRoute::ProcessedHdr10 {
            fel_contributed: true,
            display_target: Some(1600),
            creative_trims: CreativeTrims::All,
        }))
        .expect("DV source");
        let dyn_detail = trimmed
            .details
            .iter()
            .find(|d| d.badge == Dyn)
            .expect("DYN");
        assert!(dyn_detail.text.contains("1600-nit") && dyn_detail.text.contains("creative trims"));
        assert!(!dyn_detail.text.contains("L1 only") && !dyn_detail.text.contains("some shots"));
        let partial = playback_enhancement(&facts(EnhancementRoute::ProcessedHdr10 {
            fel_contributed: true,
            display_target: Some(1600),
            creative_trims: CreativeTrims::Partial,
        }))
        .expect("DV source");
        let dyn_detail = partial
            .details
            .iter()
            .find(|d| d.badge == Dyn)
            .expect("DYN");
        assert!(dyn_detail.text.contains("creative trims on some shots"));
        assert!(!dyn_detail.text.contains("L1 only"));
    }

    #[test]
    fn converted_p81_shows_dyn_and_says_why_fel_is_unused() {
        let shown =
            playback_enhancement(&facts(EnhancementRoute::ConvertedProfile81)).expect("DV source");
        assert_eq!(shown.active, [Dyn]);
        let fel = shown
            .details
            .iter()
            .find(|d| d.badge == Fel)
            .expect("FEL row");
        assert!(!fel.active);
        assert!(fel.text.contains("FEL re-encode is off"), "{}", fel.text);
        assert!(
            fel.text.contains("enhancement layer is dropped"),
            "{}",
            fel.text
        );
    }

    #[test]
    fn reconstructed_p81_carries_fel_and_dyn() {
        let shown = playback_enhancement(&facts(EnhancementRoute::ReconstructedProfile81 {
            fel_contributed: true,
        }))
        .expect("DV source");
        // The server applied the RPU's reshaping with the FEL; the display
        // applies the rewritten RPU's dynamic metadata.
        assert_eq!(shown.active, [Fel, Rpu, Dyn]);
        assert!(!shown.requires_effective_processing);
        // Without the plan or receipt confirming composition, FEL is not claimed.
        let unconfirmed = playback_enhancement(&facts(EnhancementRoute::ReconstructedProfile81 {
            fel_contributed: false,
        }))
        .expect("DV source");
        assert_eq!(unconfirmed.active, [Rpu, Dyn]);
        let fel = unconfirmed
            .details
            .iter()
            .find(|d| d.badge == Fel)
            .expect("FEL row");
        assert!(
            !fel.active && fel.text.contains("not confirmed"),
            "{}",
            fel.text
        );
    }

    #[test]
    fn hdr10_base_has_no_badges_and_a_neutral_reason() {
        let mut base = facts(EnhancementRoute::Hdr10Base);
        base.decline_reason = Some("the client does not report HLS fMP4 HEVC (hvc1)");
        let shown = playback_enhancement(&base).expect("DV source");
        assert!(shown.active.is_empty());
        assert!(shown.details[0]
            .text
            .contains("not used for this play — the client"));
        base.hdr_processing_enabled = Some(false);
        let shown = playback_enhancement(&base).expect("DV source");
        assert!(shown.details[0]
            .text
            .contains("is off in Settings → Playback"));
    }

    #[test]
    fn tone_mapped_sdr_names_a_declined_processing_reason() {
        let mut sdr = facts(EnhancementRoute::ToneMappedSdr);
        let plain = playback_enhancement(&sdr).expect("DV source");
        assert!(plain.active.is_empty());
        assert!(plain.details.iter().any(|row| row.text
            == "RPU: not used — this display gets SDR, tone-mapped from the HDR10 base"));
        sdr.decline_reason =
            Some("the client does not report HLS fMP4 HEVC (hvc1), which processed output needs");
        // The decline wins over a setting that reads off: a worker-degraded
        // decline is reported whatever the setting says.
        sdr.hdr_processing_enabled = Some(false);
        let shown = playback_enhancement(&sdr).expect("DV source");
        assert!(shown.active.is_empty());
        let rpu = shown
            .details
            .iter()
            .find(|row| row.text.starts_with("RPU: "))
            .expect("RPU row");
        assert_eq!(
            rpu.text,
            "RPU: not used for this play — the client does not report HLS fMP4 HEVC (hvc1), \
             which processed output needs; this display gets SDR, tone-mapped from the HDR10 base"
        );
        // Every client's processing-skip overlay keys on the "{badge}: not used" prefix.
        assert!(shown
            .details
            .iter()
            .filter(|row| !row.text.starts_with("DYN: "))
            .all(|row| row.text.contains(": not used")));
    }

    #[test]
    fn unknown_settings_give_a_neutral_reason() {
        let mut base = facts(EnhancementRoute::Hdr10Base);
        base.hdr_processing_enabled = None;
        let shown = playback_enhancement(&base).expect("DV source");
        assert!(shown
            .details
            .iter()
            .all(|detail| !detail.text.contains("Settings")));
    }

    /// The file's own Dolby Vision handed to the display unchanged is its
    /// normal use, not Cinema's work: rows for what the display gets, no pills.
    #[test]
    fn native_delivery_has_rows_and_no_badges() {
        for (profile, el) in [(5, false), (7, true), (8, false)] {
            let mut native = facts(EnhancementRoute::NativeDolbyVision);
            native.source_profile = Some(profile);
            native.source_el_present = Some(el);
            let shown = playback_enhancement(&native).expect("DV source");
            assert!(shown.active.is_empty(), "profile {profile}: {shown:?}");
            assert_eq!(shown.details.iter().any(|d| d.badge == Fel), el);
            for badge in [Rpu, Dyn] {
                let row = shown
                    .details
                    .iter()
                    .find(|d| d.badge == badge)
                    .expect("row");
                assert!(
                    !row.active
                        && row
                            .text
                            .ends_with("delivered unchanged for the display to apply")
                );
            }
        }
    }

    #[test]
    fn non_dv_sources_and_other_outputs_show_nothing() {
        let mut none = facts(EnhancementRoute::Hdr10Base);
        none.source_profile = None;
        assert!(playback_enhancement(&none).is_none());
        assert!(playback_enhancement(&facts(EnhancementRoute::Other)).is_none());
    }

    /// An SDR display still learns what the source carries and why none of
    /// it is in its picture: rows, no pills.
    #[test]
    fn a_tone_mapped_sdr_play_lists_every_enhancement_as_unused() {
        let shown =
            playback_enhancement(&facts(EnhancementRoute::ToneMappedSdr)).expect("DV source");
        assert!(shown.active.is_empty());
        assert_eq!(
            shown.details.iter().map(|d| d.badge).collect::<Vec<_>>(),
            [Fel, Rpu, Dyn]
        );
        assert!(shown.details.iter().all(|d| !d.active));
        assert!(
            shown.details[0].text.contains("SDR"),
            "{}",
            shown.details[0].text
        );
    }

    #[test]
    fn every_built_enhancement_is_well_formed_for_a_receiver_to_relay() {
        let mut routes = vec![
            EnhancementRoute::NativeDolbyVision,
            EnhancementRoute::ConvertedProfile81,
            EnhancementRoute::Hdr10Base,
            EnhancementRoute::ToneMappedSdr,
        ];
        for fel_contributed in [false, true] {
            routes.push(EnhancementRoute::ReconstructedProfile81 { fel_contributed });
            for creative_trims in [
                CreativeTrims::None,
                CreativeTrims::Partial,
                CreativeTrims::All,
            ] {
                for display_target in [None, Some(1000)] {
                    routes.push(EnhancementRoute::ProcessedHdr10 {
                        fel_contributed,
                        display_target,
                        creative_trims,
                    });
                    routes.push(EnhancementRoute::ProcessedSdr {
                        fel_contributed,
                        display_target,
                        creative_trims,
                    });
                }
            }
        }
        let mut built = 0;
        for route in routes {
            for profile in [5, 7, 8] {
                for el in [false, true] {
                    for decline in [None, Some("the display does not take Dolby Vision")] {
                        let mut facts = facts(route.clone());
                        facts.source_profile = Some(profile);
                        facts.source_el_present = Some(el);
                        facts.decline_reason = decline;
                        if let Some(shown) = playback_enhancement(&facts) {
                            assert!(shown.is_well_formed(), "{route:?}: {shown:?}");
                            built += 1;
                        }
                    }
                }
            }
        }
        assert!(built > 0);
        let mut reordered =
            playback_enhancement(&facts(EnhancementRoute::ReconstructedProfile81 {
                fel_contributed: true,
            }))
            .expect("DV source");
        reordered.active.reverse();
        reordered.active.push(Fel);
        assert!(!reordered.is_well_formed());
    }
    #[test]
    fn wire_names_are_the_badge_labels() {
        assert_eq!(
            serde_json::to_string(&[Fel, Rpu, Dyn]).expect("badges serialize"),
            r#"["FEL","RPU","DYN"]"#
        );
    }

    #[test]
    fn an_unreadable_or_out_of_shape_metadata_row_never_costs_the_enhancement() {
        let mut built =
            playback_enhancement(&facts(EnhancementRoute::NativeDolbyVision)).expect("DV source");
        let levels = crate::scan::dv_levels::DvTitleLevels {
            levels: [1, 2, 6].into(),
            untyped: Default::default(),
            cm_v40: false,
        };
        built.dv_metadata = crate::playback::dv_provenance::dv_metadata_rows(
            &EnhancementRoute::NativeDolbyVision,
            Some(&levels),
        );
        let mut wire = serde_json::to_value(&built).expect("serialize");
        // A peer's row this build cannot read decodes to nothing.
        wire["dv_metadata"] = serde_json::json!({"in_file": 7});
        let decoded: PlaybackEnhancement = serde_json::from_value(wire.clone()).expect("decodes");
        assert_eq!(decoded.dv_metadata, None);
        assert!(decoded.is_well_formed());
        // A newer peer's additive field is tolerated.
        let mut newer = serde_json::to_value(&built).expect("serialize");
        newer["dv_metadata"]["in_file"]["extra"] = serde_json::json!(true);
        let decoded: PlaybackEnhancement = serde_json::from_value(newer).expect("decodes");
        assert!(decoded.dv_metadata.is_some());
        // An out-of-shape row is dropped and the rest relays.
        let mut bad = serde_json::to_value(&built).expect("serialize");
        bad["dv_metadata"]["applied"]["text"] = serde_json::json!("");
        let mut decoded: PlaybackEnhancement = serde_json::from_value(bad).expect("decodes");
        assert!(decoded.dv_metadata.is_some());
        decoded.drop_ill_formed_rows();
        assert_eq!(decoded.dv_metadata, None);
        assert!(decoded.is_well_formed());
    }

    fn every_route() -> Vec<EnhancementRoute> {
        let mut routes = vec![
            EnhancementRoute::NativeDolbyVision,
            EnhancementRoute::ConvertedProfile81,
            EnhancementRoute::Hdr10Base,
            EnhancementRoute::ToneMappedSdr,
        ];
        for fel_contributed in [false, true] {
            routes.push(EnhancementRoute::ReconstructedProfile81 { fel_contributed });
            routes.push(EnhancementRoute::ProcessedHdr10 {
                fel_contributed,
                display_target: Some(1000),
                creative_trims: CreativeTrims::All,
            });
            routes.push(EnhancementRoute::ProcessedSdr {
                fel_contributed,
                display_target: Some(100),
                creative_trims: CreativeTrims::None,
            });
        }
        routes
    }

    /// A Profile 7 MEL title (an identity NLQ residual) used to read
    /// "FEL: delivered for the display to decode". Its layer row now names
    /// MEL on every route and never claims the layer, unless a processing
    /// receipt proves a full layer was composed.
    #[test]
    fn profile7_mel_title_names_mel_not_fel() {
        use crate::scan::dv_title::TitleElKind;
        for route in every_route() {
            let mut mel = facts(route.clone());
            mel.el_kind = Some(TitleElKind::Mel);
            let shown = playback_enhancement(&mel).expect("DV source");
            assert!(shown.is_well_formed(), "{route:?}: {shown:?}");
            assert_eq!(shown.el_kind, Some(TitleElKind::Mel), "{route:?}");
            let layer = shown
                .details
                .iter()
                .find(|detail| detail.badge == Fel)
                .expect("a Profile 7 source keeps its layer row");
            let receipt_proves_fel = matches!(
                route,
                EnhancementRoute::ReconstructedProfile81 {
                    fel_contributed: true
                } | EnhancementRoute::ProcessedHdr10 {
                    fel_contributed: true,
                    ..
                } | EnhancementRoute::ProcessedSdr {
                    fel_contributed: true,
                    ..
                }
            );
            // The planner composes only a FEL (dv_processing refuses a
            // non-FEL source for composition), so a receipt saying a full
            // layer was composed means the scan and the processor disagree;
            // the receipt is the measurement of this play and wins.
            if receipt_proves_fel {
                assert!(layer.active && layer.text.starts_with("FEL:"), "{route:?}");
            } else {
                assert!(!layer.active, "{route:?}");
                assert!(
                    layer.text.starts_with("MEL: minimal enhancement layer"),
                    "{route:?}"
                );
                assert!(layer.text.contains("adds no picture detail"), "{route:?}");
                assert!(!layer.text.contains("FEL"), "{route:?}: {}", layer.text);
                assert!(!shown.active.contains(&Fel), "{route:?}");
            }
        }
        let mut native = facts(EnhancementRoute::NativeDolbyVision);
        native.el_kind = Some(TitleElKind::Mel);
        let shown = playback_enhancement(&native).expect("DV source");
        assert_eq!(
            shown.details[0].text,
            "MEL: minimal enhancement layer delivered for the display — it adds no \
             picture detail; the Dolby grade is in the RPU"
        );
        let wire = serde_json::to_value(&shown).expect("serialize");
        assert_eq!(wire["el_kind"], "mel");
        // The wire badge stays FEL, so a receiver built before MEL was named
        // still decodes the row.
        assert_eq!(wire["details"][0]["badge"], "FEL");
    }

    #[test]
    fn fel_and_unscanned_titles_are_not_called_mel() {
        use crate::scan::dv_title::TitleElKind;
        for el_kind in [Some(TitleElKind::Fel), None] {
            for route in every_route() {
                let mut fel = facts(route.clone());
                fel.el_kind = el_kind;
                let shown = playback_enhancement(&fel).expect("DV source");
                assert_eq!(shown.el_kind, el_kind);
                let unscanned_native =
                    el_kind.is_none() && route == EnhancementRoute::NativeDolbyVision;
                let prefix = if unscanned_native {
                    "Enhancement layer:"
                } else {
                    "FEL:"
                };
                assert!(shown
                    .details
                    .iter()
                    .filter(|detail| detail.badge == Fel)
                    .all(|detail| detail.text.starts_with(prefix)));
            }
        }
        let mut native = facts(EnhancementRoute::NativeDolbyVision);
        native.el_kind = Some(TitleElKind::Fel);
        let shown = playback_enhancement(&native).expect("DV source");
        assert_eq!(
            shown.details[0].text,
            "FEL: delivered for the display to decode"
        );
        // An unscanned title is not called FEL: the state the Gran Turismo
        // (2023) MEL remux was in when its row read "FEL: delivered".
        native.el_kind = None;
        let shown = playback_enhancement(&native).expect("DV source");
        assert!(shown.details[0]
            .text
            .contains("has not yet said whether it is full (FEL) or minimal (MEL)"));
        // A single-layer source names no layer kind, whatever the scan said.
        let mut p8 = facts(EnhancementRoute::NativeDolbyVision);
        p8.source_profile = Some(8);
        p8.source_el_present = Some(false);
        p8.el_kind = Some(TitleElKind::Mel);
        let shown = playback_enhancement(&p8).expect("DV source");
        assert_eq!(shown.el_kind, None);
        assert!(shown.details.iter().all(|detail| detail.badge != Fel));
        // An older peer's enhancement without the field still decodes.
        let mut wire = serde_json::to_value(&shown).expect("serialize");
        wire.as_object_mut().expect("object").remove("el_kind");
        let decoded: PlaybackEnhancement = serde_json::from_value(wire).expect("decodes");
        assert_eq!(decoded.el_kind, None);
    }

    #[test]
    fn title_scan_facts_read_the_layer_kind_from_the_probe_document() {
        use crate::scan::dv_title::{
            DvTitleStats, TitleConstant, TitleElKind, PROBE_FIELD, SCHEMA,
        };
        let stats = |el_kind| DvTitleStats {
            schema: SCHEMA,
            complete: true,
            decoded_frames: 1,
            valid_l1_frames: 1,
            missing_l1_frames: 0,
            invalid_l1_frames: 0,
            max_l1_pq: Some(3079),
            mastering_luminance: TitleConstant::Unknown,
            mastering_primaries: TitleConstant::Unknown,
            el_kind,
        };
        let probe = |el_kind| serde_json::json!({ PROBE_FIELD: stats(el_kind) }).to_string();
        for (recorded, read) in [
            (
                TitleConstant::Consistent(TitleElKind::Mel),
                Some(TitleElKind::Mel),
            ),
            (
                TitleConstant::Consistent(TitleElKind::Fel),
                Some(TitleElKind::Fel),
            ),
            (TitleConstant::Inconsistent, None),
            (TitleConstant::Unknown, None),
        ] {
            let document = probe(recorded);
            assert_eq!(TitleScanFacts::from_probe(Some(&document)).el_kind, read);
        }
        assert_eq!(TitleScanFacts::from_probe(None), TitleScanFacts::default());
        assert_eq!(
            TitleScanFacts::from_probe(Some("{}")),
            TitleScanFacts::default()
        );
    }
}
