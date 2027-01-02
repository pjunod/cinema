//! The plan the shared-start qualifier rehearses.
//!
//! [`prepare_source_playback`] plans a shared start after a grant produced
//! the exact Source tuple. A rehearsal has no grant, viewer or witness: it
//! asks what that same planning resolves for one catalogue file and one
//! client capability document. It calls the same [`plan_source_playback`],
//! so the two cannot drift, and builds the same [`PreparedSourcePlayback`]
//! the Source actor validates a copy head against.
//!
//! The value it returns names no sharing server, catalogue epoch or grant
//! (all nil), which [`prepare_source_playback`] refuses and no Source binding
//! carries: it can be planned and validated against, never bound or started.
use super::*;

/// Plan `body` for `file_id` and `caps` as shared playback would, without
/// any sharing authority. Reads the catalogue; writes nothing.
pub(crate) async fn plan_source_start_rehearsal(
    state: &AppState,
    file_id: i64,
    mut caps: plurx_core::playback::DeviceCaps,
    body: CreateSession,
) -> Result<PreparedSourcePlayback, ApiError> {
    if caps.v != plurx_core::playback::DeviceCaps::VERSION || caps.is_empty() {
        return Err(ApiError::BadRequest(
            "a rehearsal needs a version 2 capability document".into(),
        ));
    }
    crate::http::stream::validate_device_caps(&caps)?;
    let invalid = |_| ApiError::BadRequest("invalid rehearsal file".into());
    let nil_id = plurx_core::sharing::SourceId::parse("0").map_err(invalid)?;
    let target = SourcePlaybackTarget {
        server_id: uuid::Uuid::nil(),
        catalogue_epoch: uuid::Uuid::nil(),
        library_id: nil_id.clone(),
        item_id: nil_id,
        file_id: plurx_core::sharing::SourceId::parse(&file_id.to_string()).map_err(invalid)?,
        revision: plurx_core::sharing_catalogue_details::FileRevision::parse(&"0".repeat(64))
            .map_err(invalid)?,
    };
    let principal = plurx_core::playback_principal::PlaybackPrincipal::sharing(
        uuid::Uuid::nil(),
        &"0".repeat(64),
    )
    .map_err(|_| ApiError::BadRequest("invalid rehearsal principal".into()))?;
    let SourcePlan {
        file,
        resolved,
        decision,
        processed_upgrade_ask,
        processed_upgrade_requested,
        processed_upgrade_offered,
    } = plan_source_playback(
        state,
        &principal,
        file_id,
        &mut caps,
        body,
        Default::default(),
    )
    .await?;
    let source_fingerprint = source_playback_fingerprint(
        &resolved.intent_fingerprint,
        resolved.native_subtitles,
        resolved.native_subtitle,
    );
    Ok(PreparedSourcePlayback::new(
        target,
        principal,
        file,
        resolved,
        source_fingerprint,
        caps,
        processed_upgrade_requested,
        processed_upgrade_offered,
        processed_upgrade_ask,
        decision,
        false,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Air (shared-library file 7020, 2026-11-28): a Dolby Vision Profile 5 title the
    /// scan reads as 10-bit, whose copy head carries a `dvh1` record with
    /// 8-bit depth fields over a 10-bit SPS.
    fn air() -> MediaFile {
        MediaFile {
            audio_equivalence: Vec::new(),
            id: 7020,
            item_id: 1,
            path: "/source/air.mkv".into(),
            size: 1,
            mtime: 1,
            duration_ms: Some(6_720_000),
            container: Some("matroska".into()),
            video_codec: Some("hevc".into()),
            video_codec_tag: Some("hvc1".into()),
            field_order: Some("progressive".into()),
            video_profile: Some("Main 10".into()),
            width: Some(3840),
            height: Some(2160),
            bit_depth: Some(10),
            hdr: Some("dolby_vision".into()),
            hdr_format: Some("Dolby Vision · Profile 5".into()),
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            hdr10plus_authored: None,
            dolby_vision: plurx_core::domain::DolbyVisionFacts {
                profile: Some(5),
                level: Some(6),
                bl_compat_id: Some(0),
                el_present: Some(false),
                rpu_present: Some(true),
                in_band_only: false,
            },
            bitrate: None,
            audio_streams: vec![],
            subtitle_streams: vec![],
            downloaded_subtitles: vec![],
            scanned_at: 1,
            audio_offset_ms: 0,
            probed: true,
        }
    }

    fn head(bit_depth: u8) -> plurx_core::fmp4::CopyVideoSampleEntryFacts {
        plurx_core::fmp4::CopyVideoSampleEntryFacts {
            codec: plurx_core::fmp4::VideoCodec::Hevc,
            sample_entry: *b"dvh1",
            width: 3840,
            height: 2160,
            profile_idc: 2,
            avc_profile_compatibility: None,
            level_idc: 153,
            bit_depth,
            chroma_format_idc: 1,
            color: Some((9, 16, 9, false)),
            dolby_vision_config: true,
        }
    }

    /// The qualifier's Safari client asks for this title as a Dolby Vision
    /// preserve. The head validation the shared start runs
    /// (`growing.copy_head_caps`) refuses the head whose depth fields say 8
    /// while the scan says 10, and depth is the only condition that fails:
    /// the same head declaring 10-bit is admitted.
    #[test]
    fn air_7020_copy_head_with_8_bit_depth_fields_is_refused_for_safari() {
        let safari = crate::http::shared_start_qualifier::CLIENTS
            .iter()
            .find(|client| client.name == "safari-macos")
            .expect("the Safari client")
            .caps();
        let source = air();
        let refusal = validate_prepared_copy_head(&source, &safari, (true, false), &head(8))
            .expect_err("Air's 8-bit declared head fails its 10-bit scan");
        assert_eq!(refusal.condition_for_test(), "bit_depth");
        assert!(validate_prepared_copy_head(&source, &safari, (true, false), &head(10)).is_ok());
    }
}
