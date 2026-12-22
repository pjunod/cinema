//! Fixed result from the worker's ordinary software-decoded SDR AVC selection.
//! The receiver materializes that graph from the original typed context and
//! verifies its artifact identity. There is no general plan decoder or second
//! call to the resolver.

use super::*;

const HEADER: &[u8; 4] = b"RTW1";
const REASONS: [DecodeReason; 4] = [
    DecodeReason::LegacyPreference,
    DecodeReason::OperatorSoftwareOverride,
    DecodeReason::ContinuationRestriction,
    DecodeReason::CapabilityFallback,
];
const EVIDENCE: [DecodeEvidence; 2] = [DecodeEvidence::LegacyUnverified, DecodeEvidence::Qualified];

fn invalid() -> PlanError {
    PlanError::InvalidFact("resolved worker frame")
}

fn tag<T: Eq>(choices: &[T], value: T) -> Result<u8, PlanError> {
    choices
        .iter()
        .position(|choice| *choice == value)
        .and_then(|index| u8::try_from(index).ok())
        .ok_or_else(invalid)
}

fn finite_pipeline(pipeline: Pipeline) -> bool {
    matches!(pipeline, Pipeline::Cpu | Pipeline::LibplaceboSoftware)
}

fn finite_codec_contract(contract: &super::super::OutputCodecContract, pipeline: Pipeline) -> bool {
    contract.encoder == Encoder::Software
        && contract.pipeline == pipeline
        && contract.codec == super::super::VideoCodec::H264
        && contract.bit_depth == 8
        && contract.grade == OutputGrade::Sdr
}

fn finite_surface(surface: &DecodeSurfaceContract) -> bool {
    surface.decode_domain == FrameDomain::SystemMemory
        && surface.renderer_domain == FrameDomain::SystemMemory
        && surface.decoder_download_format.is_none()
        && surface.renderer_upload_format.is_none()
        && surface.renderer_download_format.is_none()
        && surface.encoder_upload_domain.is_none()
        && surface.encoder_upload_format.is_none()
        && !surface.required_side_data
}

impl ResolvedTranscode {
    #[doc(hidden)]
    pub const WORKER_WIRE_MAX_BYTES: usize = 4 + 32 + 64 + 64 + 4 + 64 + 3;

    #[doc(hidden)]
    pub fn encode_worker_wire(&self, authority: &[u8; 32]) -> Result<Vec<u8>, PlanError> {
        if self.source_binding != PlanSourceBinding::DescriptorBound
            || self.encoder != Encoder::Software
            || self.decode.backend != DecodeBackend::Software
            || !finite_pipeline(self.options.pipeline)
            || !finite_codec_contract(&self.codec_contract, self.options.pipeline)
            || !finite_surface(&self.decode.surface)
            || self.output_contract.output_grade != self.codec_contract.grade
            || self.output_contract.output_codec != self.codec_contract.codec.name()
            || Some(self.output_contract.output_encoder.as_str())
                != self.codec_contract.encoder_name()
            || self.output_contract.output_pixel_format != self.codec_contract.grade.pixel_format()
            || self.options.strict_dolby.is_some()
            || self.options.subtitle_burn.is_some()
            || self.enhancement_rate.is_some()
            || self.macos_processing_identity.is_some()
            || self.macos_processing_selection.is_some()
            || self.output_contract.vaapi_hdr_policy.is_some()
        {
            return Err(invalid());
        }
        validate_sha256(&self.source_facts_digest).map_err(|_| invalid())?;
        let mut frame = Vec::with_capacity(Self::WORKER_WIRE_MAX_BYTES);
        frame.extend_from_slice(HEADER);
        frame.extend_from_slice(authority);
        frame.extend_from_slice(self.source_identity.as_str().as_bytes());
        frame.extend_from_slice(self.source_facts_digest.as_bytes());
        frame.extend_from_slice(&self.decode.input_video_stream.to_le_bytes());
        frame.extend_from_slice(self.plan_digest().as_bytes());
        frame.extend_from_slice(&[
            tag(&REASONS, self.decode.reason)?,
            tag(&EVIDENCE, self.decode.evidence)?,
            u8::from(self.output_contract.sdr_avc.is_some()),
        ]);
        Ok(frame)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "The original typed selection and its capability authority are checked directly against the fixed worker reply."
    )]
    #[doc(hidden)]
    pub fn decode_worker_wire(
        frame: &[u8],
        request: &TranscodeRequest,
        facts: &DecodeFacts,
        capabilities: &DecodeCapabilities,
        policy: &DecodePolicySnapshot,
        restrictions: &AttemptRestrictions,
        avc_qualification: Option<(&super::super::EncoderCaps, Option<Rational>, bool)>,
        expected_authority: &[u8; 32],
    ) -> Result<Self, PlanError> {
        let frame: &[u8; Self::WORKER_WIRE_MAX_BYTES] = frame.try_into().map_err(|_| invalid())?;
        if &frame[..4] != HEADER
            || &frame[4..36] != expected_authority
            || &frame[36..100] != facts.source_identity.as_str().as_bytes()
            || &frame[100..164] != facts.facts_digest.as_bytes()
            || frame[164..168] != facts.input_video_stream.to_le_bytes()
        {
            return Err(invalid());
        }
        let reported_digest = &frame[168..232];
        let reason = *REASONS.get(usize::from(frame[232])).ok_or_else(invalid)?;
        let evidence = *EVIDENCE.get(usize::from(frame[233])).ok_or_else(invalid)?;
        let qualified_avc = match frame[234] {
            0 => false,
            1 => true,
            _ => return Err(invalid()),
        };
        let options = &request.options;
        if request.encoder != Encoder::Software
            || !finite_pipeline(options.pipeline)
            || options.output_codec == Some(super::super::VideoCodec::Hevc)
            || options.strict_dolby.is_some()
            || options.subtitle_burn.is_some()
            || facts.binding != PlanSourceBinding::DescriptorBound
            || facts.requires_dolby_rpu_processing()
            || policy.macos_processing().is_some()
            || !restrictions.permits(DecodeBackend::Software)
            || !reason_allowed(reason, policy, restrictions)
        {
            return Err(invalid());
        }
        validate_media_options(options)?;
        let deinterlace = Deinterlace::for_scan_type(facts.scan_type());
        let pipeline = if options.pipeline == Pipeline::LibplaceboSoftware
            && deinterlace == Deinterlace::BwdifSendFrame
        {
            grade_preserving_software_renderer(options.pipeline)?
        } else {
            options.pipeline
        };
        if !pipeline.handles(facts.routing_dynamic_range()) {
            return Err(PlanError::IncompatibleRenderer);
        }
        let codec = facts.codec().ok_or(PlanError::MissingCodec)?;
        let codec_contract = super::super::OutputCodecContract::resolve_with_codec(
            Encoder::Software,
            pipeline,
            options.effective_rate_control,
            options.output_codec,
        )
        .ok_or(PlanError::IncompatibleRenderer)?;
        let output_encoder = codec_contract
            .encoder_name()
            .ok_or(PlanError::IncompatibleRenderer)?;
        let surface = surface_contract(
            DecodeBackend::Software,
            pipeline,
            facts,
            Encoder::Software,
            SubtitleRendering::None,
        );
        if !finite_codec_contract(&codec_contract, pipeline)
            || !finite_surface(&surface)
            || software_evidence(capabilities, facts, &surface, policy)? != evidence
        {
            return Err(invalid());
        }
        let height_limit = u32::try_from(options.target_height)
            .map_err(|_| PlanError::InvalidMediaOption("target_height"))?;
        let (normalization, dimensions) = geometry(request, facts, pipeline, height_limit)?;
        validate_cadence(request, facts, dimensions, deinterlace)?;
        let output_grade = OutputGrade::Sdr;
        let output_contract = PresentationContract {
            output_grade,
            output_codec: codec_contract.codec.name().to_owned(),
            output_encoder: output_encoder.to_owned(),
            output_profile: Some(
                options
                    .video_sample_envelope
                    .avc_output_profile()
                    .unwrap_or("high")
                    .to_owned(),
            ),
            sdr_avc: None,
            vaapi_hdr_policy: None,
            output_pixel_format: output_grade.pixel_format().to_owned(),
            output_dynamic_range: output_grade.delivered_dynamic_range().to_owned(),
            output_transfer: output_grade.transfer().to_owned(),
            output_matrix: output_grade.matrix().to_owned(),
            output_primaries: output_grade.primaries().to_owned(),
            width_rule: if normalization.is_some() {
                OutputWidthRule::UprightSquareEvenV1
            } else {
                OutputWidthRule::PreserveAspectEven
            },
            normalized_geometry: normalization,
            audio_present: normalization.map(|_| options.input_has_audio),
            requested_max_height: height_limit,
            effective_width: dimensions.map(|geometry| geometry.0),
            effective_height: dimensions.map(|geometry| geometry.1),
            audio_channels: options.audio_channels,
            audio_bitrate_kbps: options.audio_bitrate_kbps,
            audio: options.audio.clone(),
            audio_index: options.audio_index,
            subtitle_index: None,
            subtitle_rendering: SubtitleRendering::None,
            audio_offset_ms: options.audio_offset_ms,
        };
        let mut plan = Self {
            artifact_qualification: policy.artifact_qualification(),
            enhancement_rate: None,
            decode: ResolvedDecode {
                backend: DecodeBackend::Software,
                software_decoder: capabilities.software_decoder(codec).map(str::to_owned),
                input_codec: Some(codec.to_owned()),
                input_video_stream: facts.input_video_stream,
                surface,
                reason,
                evidence,
                policy_revision: policy.policy_revision(),
            },
            encoder: Encoder::Software,
            options: TranscodeMediaOptions {
                pipeline,
                ..options.clone()
            },
            source_facts_digest: facts.facts_digest.clone(),
            source_identity: facts.source_identity.clone(),
            source_binding: PlanSourceBinding::DescriptorBound,
            output_contract,
            codec_contract,
            input_dynamic_range: facts.dynamic_range,
            routing_dynamic_range: facts.routing_dynamic_range().map(str::to_owned),
            deinterlace,
            macos_processing_identity: None,
            macos_processing_selection: None,
            output_metadata_policy: super::super::output_metadata_policy_for(
                pipeline,
                options.tone_map,
                facts.is_hdr(),
            ),
        };
        if let Some((caps, cadence, forced_idr)) = avc_qualification {
            plan = plan.with_sdr_avc_qualification(caps, cadence, forced_idr);
        }
        if plan.output_contract.sdr_avc.is_some() != qualified_avc
            || plan.plan_digest().as_bytes() != reported_digest
        {
            return Err(invalid());
        }
        Ok(plan)
    }
}

fn reason_allowed(
    reason: DecodeReason,
    policy: &DecodePolicySnapshot,
    restrictions: &AttemptRestrictions,
) -> bool {
    if policy.force_software_decode() {
        reason == DecodeReason::OperatorSoftwareOverride
    } else if restrictions.required.is_some() {
        reason == DecodeReason::ContinuationRestriction
    } else if reason == DecodeReason::ContinuationRestriction {
        !restrictions.permits(DecodeBackend::V4l2Request)
    } else {
        matches!(
            reason,
            DecodeReason::LegacyPreference | DecodeReason::CapabilityFallback
        )
    }
}

type OutputGeometry = (Option<NormalizedGeometry>, Option<(u32, u32)>);

fn geometry(
    request: &TranscodeRequest,
    facts: &DecodeFacts,
    pipeline: Pipeline,
    height_limit: u32,
) -> Result<OutputGeometry, PlanError> {
    if !request.normalized_geometry {
        return Ok((None, effective_output_geometry(facts, height_limit)));
    }
    let rotation_degrees = facts
        .rotation_degrees
        .ok_or(PlanError::InvalidFact("rotation"))?;
    if rotation_degrees != 0 && pipeline != Pipeline::Cpu {
        return Err(PlanError::IncompatibleRenderer);
    }
    let sample_aspect_ratio = facts
        .sample_aspect_ratio
        .ok_or(PlanError::InvalidFact("sample_aspect_ratio"))?;
    if !facts.normalization_transform_known {
        return Err(PlanError::InvalidFact("display_matrix"));
    }
    let (width, height) = (
        facts.width.ok_or(PlanError::InvalidFact("width"))?,
        facts.height.ok_or(PlanError::InvalidFact("height"))?,
    );
    let width = u32::try_from(
        u64::from(width) * u64::from(sample_aspect_ratio.numerator())
            / u64::from(sample_aspect_ratio.denominator()),
    )
    .map_err(|_| PlanError::InvalidFact("square_pixel_source_width"))?;
    let (width, height) = if matches!(rotation_degrees, 90 | 270) {
        (height, width)
    } else {
        (width, height)
    };
    let dimensions = facts
        .displayed_aspect()
        .ok_or(PlanError::InvalidFact("display_geometry"))?
        .output_within(width, height.min(height_limit))
        .ok_or(PlanError::InvalidFact("output_geometry"))?;
    let normalization = NormalizedGeometry {
        rotation_degrees,
        sample_aspect_ratio,
        rate_profile: request.rate_profile,
        frame_rate: request
            .rate_profile
            .and_then(|_| facts.planned_frame_rate()),
    };
    Ok((Some(normalization), Some(dimensions)))
}

fn validate_cadence(
    request: &TranscodeRequest,
    facts: &DecodeFacts,
    dimensions: Option<(u32, u32)>,
    deinterlace: Deinterlace,
) -> Result<(), PlanError> {
    let options = &request.options;
    let continuous = options.video_sample_envelope == VideoSampleEnvelope::ContinuousAvcHigh50;
    if options.video_sample_envelope == VideoSampleEnvelope::AvcConstrainedBaseline {
        return validate_constrained_baseline(request, facts, dimensions, deinterlace);
    }
    if !continuous && request.rate_profile.is_none() {
        return Ok(());
    }
    let (width, height) = dimensions.ok_or(PlanError::InvalidFact("output_geometry"))?;
    let rate = facts
        .frame_rate()
        .value()
        .ok_or(PlanError::InvalidFact("frame_rate"))?;
    let common = options.effective_rate_control == EffectiveRateControl::Vbr
        && facts.frame_rate().provenance() != FrameRateProvenance::Nominal
        && deinterlace == Deinterlace::None;
    if continuous
        && (!common
            || !request.normalized_geometry
            || options.input_has_audio
            || !continuous_avc_envelope_accepts(
                width,
                height,
                rate.numerator(),
                rate.denominator(),
                options.video_bitrate_kbps,
            ))
    {
        return Err(PlanError::InvalidMediaOption("continuous_video_envelope"));
    }
    if request.rate_profile.is_some_and(|profile| {
        !common
            || height != 1440
            || width > 2560
            || options.video_bitrate_kbps != profile.video_bitrate_kbps()
            || u64::from(rate.numerator()) > 30 * u64::from(rate.denominator())
    }) {
        return Err(PlanError::InvalidMediaOption("auto_quality_rate_profile"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const AUTHORITY: [u8; 32] = [0x51; 32];

    fn fixture(encoder: Encoder) -> (TranscodeRequest, DecodeFacts, DecodeCapabilities) {
        let facts = DecodeFacts::from_ffprobe_json_at(
            &json!({"streams":[{
                "index":2, "codec_type":"video", "codec_name":"hevc",
                "profile":"Main 10", "pix_fmt":"yuv420p10le", "width":3840, "height":2160, "sample_aspect_ratio":"1:1",
                "field_order":"progressive", "avg_frame_rate":"24000/1001",
                "color_transfer":"smpte2084"
            }]}),
            DecodeSourceIdentity::from_sha256("a".repeat(64)).expect("source identity"),
            2,
        )
        .expect("held decode facts")
        .descriptor_bound();
        let caps = DecodeCapabilities::new(
            DecodeCapabilitySnapshotIdentity::new("b".repeat(64), "test-node".into(), None)
                .expect("capability identity"),
            vec![],
            vec![SoftwareDecoder {
                codec: "hevc".into(),
                implementation: Some("hevc".into()),
            }],
        )
        .expect("decoder inventory");
        let request = TranscodeRequest::new(
            encoder,
            TranscodeMediaOptions {
                output_codec: None,
                strict_dolby: None,
                video_sample_envelope: VideoSampleEnvelope::EncoderDefault,
                target_height: 1440,
                video_bitrate_kbps: 12_000,
                effective_rate_control: EffectiveRateControl::Vbr,
                audio_channels: 2,
                audio_bitrate_kbps: 160,
                audio: None,
                audio_index: Some(3),
                audio_offset_ms: 25,
                input_has_audio: true,
                tone_map: ToneMap::Zscale,
                tone_map_peak_nits: 1000,
                tone_map_peak_source: ToneMapPeakSource::Default,
                pipeline: Pipeline::Cpu,
                subtitle_burn: None,
                cache_identity: DecodeCacheIdentity("c".repeat(64)),
            },
        );
        (request, facts, caps)
    }

    #[test]
    fn resolved_worker_wire_preserves_canonical_finite_plans() {
        let (request, facts, caps) = fixture(Encoder::Software);
        let auto = request
            .clone()
            .with_auto_quality_rate_profile(AutoQualityRateProfile::H264Sdr1440P30V1);
        let policy = DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, None);
        let override_policy = DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, Some("off"))
            .qualifying_artifacts(ArtifactQualification::HealthQualified);
        let restrictions = AttemptRestrictions::none();
        let restricted = AttemptRestrictions::requiring(DecodeBackend::Software);
        // The worker rebuilds the planned rate, so it must round it the same way.
        let mut off_nominal = facts.clone();
        off_nominal.frame_rate.value = Rational::new(2_397, 100);
        for (request, facts, policy, restrictions) in [
            (&request, &facts, &policy, &restrictions),
            (&auto, &facts, &policy, &restricted),
            (&auto, &facts, &override_policy, &restrictions),
            (&auto, &off_nominal, &policy, &restrictions),
        ] {
            let expected = resolve_transcode(request, facts, &caps, policy, restrictions)
                .expect("canonical finite plan");
            let frame = expected.encode_worker_wire(&AUTHORITY).expect("plan frame");
            assert_eq!(frame.len(), ResolvedTranscode::WORKER_WIRE_MAX_BYTES);
            let decoded = ResolvedTranscode::decode_worker_wire(
                &frame,
                request,
                facts,
                &caps,
                policy,
                restrictions,
                None,
                &AUTHORITY,
            )
            .expect("checked plan");
            assert_eq!(decoded, expected);
        }
    }

    #[test]
    fn resolved_worker_wire_preserves_progressive_hdr10_libplacebo_software() {
        let (mut request, facts, caps) = fixture(Encoder::Software);
        request.options.pipeline = Pipeline::LibplaceboSoftware;
        let policy = DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, None);
        let restrictions = AttemptRestrictions::none();
        assert!(super::super::super::heavy_hevc_source(
            facts.codec(),
            facts.is_hdr(),
            facts.width(),
            facts.height(),
        ));
        assert_eq!(facts.dynamic_range_class(), Some(DynamicRangeClass::Hdr10));
        assert_eq!(facts.scan_type(), ScanType::Progressive);
        let expected = resolve_transcode(&request, &facts, &caps, &policy, &restrictions)
            .expect("canonical progressive HDR10 plan");
        assert_eq!(expected.options().pipeline, Pipeline::LibplaceboSoftware);
        assert!(finite_surface(expected.decode().surface()));
        let frame = expected
            .encode_worker_wire(&AUTHORITY)
            .expect("software libplacebo frame");
        let decoded = ResolvedTranscode::decode_worker_wire(
            &frame,
            &request,
            &facts,
            &caps,
            &policy,
            &restrictions,
            None,
            &AUTHORITY,
        )
        .expect("same software libplacebo plan");
        assert_eq!(decoded, expected);
    }

    #[test]
    fn resolved_worker_wire_binds_the_explicit_avc_qualification_grid() {
        let (mut request, facts, caps) = fixture(Encoder::Software);
        request.options.target_height = 360;
        request.options.video_bitrate_kbps = 1200;
        let output_caps =
            super::super::super::EncoderCaps::decode_finite_worker_avc(b"AVC1\x01\x00\x01\x00")
                .expect("software AVC measurement");
        let policy = DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, None);
        let restrictions = AttemptRestrictions::none();
        let cadence = Rational::new(24_000, 1001);
        let expected = resolve_transcode(&request, &facts, &caps, &policy, &restrictions)
            .expect("canonical finite plan")
            .with_sdr_avc_qualification(&output_caps, cadence, true);
        assert!(expected.output_contract().sdr_avc().is_some());
        let frame = expected
            .encode_worker_wire(&AUTHORITY)
            .expect("qualified worker plan");
        let decode = |cadence| {
            ResolvedTranscode::decode_worker_wire(
                &frame,
                &request,
                &facts,
                &caps,
                &policy,
                &restrictions,
                Some((&output_caps, cadence, true)),
                &AUTHORITY,
            )
        };
        assert_eq!(decode(cadence).expect("same held output grid"), expected);
        assert!(decode(Rational::new(30_000, 1001)).is_err());
    }

    #[test]
    fn resolved_worker_wire_refuses_corrupted_or_foreign_plan() {
        let (request, facts, caps) = fixture(Encoder::Software);
        let policy = DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, None);
        let restrictions = AttemptRestrictions::none();
        let plan = resolve_transcode(&request, &facts, &caps, &policy, &restrictions)
            .expect("canonical finite plan");
        let frame = plan.encode_worker_wire(&AUTHORITY).expect("plan frame");
        let decode = |frame: &[u8], request: &TranscodeRequest, authority: &[u8; 32]| {
            ResolvedTranscode::decode_worker_wire(
                frame,
                request,
                &facts,
                &caps,
                &policy,
                &restrictions,
                None,
                authority,
            )
        };
        assert!(decode(&frame, &request, &[0; 32]).is_err());
        let hardware = fixture(Encoder::Vaapi).0;
        assert!(decode(&frame, &hardware, &AUTHORITY).is_err());
        let mut changed_request = request.clone();
        changed_request.options.video_bitrate_kbps = 13_000;
        assert!(decode(&frame, &changed_request, &AUTHORITY).is_err());
        for offset in [0, 36, 100, 164, 168, 232, 233, 234] {
            let mut corrupted = frame.clone();
            corrupted[offset] = u8::MAX;
            assert!(
                decode(&corrupted, &request, &AUTHORITY).is_err(),
                "offset {offset}"
            );
        }
        let mut forged_avc_qualification = frame.clone();
        forged_avc_qualification[234] = 1;
        assert!(decode(&forged_avc_qualification, &request, &AUTHORITY).is_err());
        assert!(decode(&frame[1..], &request, &AUTHORITY).is_err());
        let mut trailing = frame;
        trailing.push(0);
        assert!(decode(&trailing, &request, &AUTHORITY).is_err());
    }
}
