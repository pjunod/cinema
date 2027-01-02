//! Source policy is read after grant and revision validation. The ingress
//! fingerprint is over the original peer recipe, never these planning inputs.
use super::{error::ApiError, hls::CreateSession, stream::DecisionResponse};
use crate::{
    state::AppState,
    transcode::{self, Rung, SessionKind, SessionRequest},
};
use axum::http::{HeaderMap, StatusCode};
use plurx_core::{
    domain::MediaFile,
    playback::{is_dolby_vision, DeviceCaps, PlaybackMethod},
    sharing_limits::{merge_limits, LimitsBlock, Reduction, SharedPlaybackLimits, WhenOverLimit},
    transcode::{dv_processing::DvDestination, OutputGrade},
};

pub(super) fn affirmed(headers: &HeaderMap) -> bool {
    let mut values = headers
        .get_all(crate::sharing_client::PLAYBACK_LIMITS_HEADER)
        .iter();
    values.next().is_some_and(|v| v == "v1") && values.next().is_none()
}

fn refused(code: &'static str) -> ApiError {
    ApiError::typed(
        StatusCode::UNPROCESSABLE_ENTITY,
        code,
        super::shared_receiver_ingress::viewer_sentence(code),
    )
}

pub(super) fn unsatisfiable() -> ApiError {
    refused("sharing_limits_unsatisfiable")
}

// Round up, including sub-bit/s remainders. Missing evidence never proves a copy fits.
fn source_bps(file: &MediaFile) -> Option<i64> {
    file.bitrate.filter(|b| *b > 0).or_else(|| {
        let ms = i128::from(file.duration_ms.filter(|ms| *ms > 0)?);
        let bits_ms = i128::from(file.size) * 8_000;
        (bits_ms > 0).then(|| i64::try_from((bits_ms + ms - 1) / ms).unwrap_or(i64::MAX))
    })
}

pub(super) struct SourcePolicy {
    pub block: LimitsBlock,
    height: Option<i64>,
    // A DV metadata strip can be a copy. Neither rate nor geometry can.
    must_encode: bool,
    unknown: bool,
}

impl SourcePolicy {
    pub async fn read(
        state: &AppState,
        grant: uuid::Uuid,
    ) -> Result<SharedPlaybackLimits, ApiError> {
        Ok(state
            .store
            .share_export_limits(grant)
            .await?
            .ok_or_else(unsatisfiable)?
            .effective)
    }

    pub fn plan(
        state: &AppState,
        limits: SharedPlaybackLimits,
        file: &MediaFile,
    ) -> Result<Self, ApiError> {
        let policy = Self::new(limits, file)?;
        // Per-title pixel proof belongs to the owned Source actor. A negative
        // verdict or a missing boot renderer is already definitive at preview.
        if !policy.block.reduced.is_empty()
            && plurx_core::playback::dolby_vision_needs_rpu_render(file)
            && (!state.system.dovi_reshape
                || state.transcode.dovi_proof_verdict(file) == Some(false))
        {
            return Err(unsatisfiable());
        }
        Ok(policy)
    }

    pub async fn load(
        state: &AppState,
        grant: uuid::Uuid,
        file: &MediaFile,
    ) -> Result<Self, ApiError> {
        Self::plan(state, Self::read(state, grant).await?, file)
    }

    fn new(limits: SharedPlaybackLimits, file: &MediaFile) -> Result<Self, ApiError> {
        let mut block = merge_limits(limits, Default::default(), Default::default());
        let height = file.height.filter(|h| *h > 0);
        let rate = source_bps(file);
        let high = limits
            .max_height
            .is_some_and(|max| height.is_none_or(|h| h > i64::from(max)));
        let fast = limits
            .max_bitrate_kbps
            .is_some_and(|max| rate.is_none_or(|b| b > i64::from(max) * 1000));
        let hdr = limits.allow_hdr == Some(false) && file.hdr.is_some();
        let dv = is_dolby_vision(file) && (hdr || limits.allow_dolby_vision == Some(false));
        for (changed, field) in [
            (high, Reduction::Resolution),
            (fast, Reduction::Bitrate),
            (hdr, Reduction::Hdr),
            (dv, Reduction::DolbyVision),
        ] {
            if changed {
                block.reduced.push(field);
            }
        }
        if !block.reduced.is_empty() && limits.when_over_limit == Some(WhenOverLimit::DontOffer) {
            return Err(refused("sharing_limits_not_offered"));
        }
        Ok(Self {
            block,
            height,
            must_encode: high || fast || hdr,
            unknown: (high && height.is_none()) || (fast && rate.is_none()),
        })
    }

    pub fn narrow(&self, caps: &mut DeviceCaps, force: &mut Option<String>, file: &mut MediaFile) {
        let limits = self.block.effective;
        if limits.max_bitrate_kbps.is_some() {
            file.bitrate = source_bps(file);
        }
        if self.unknown {
            *force = Some("transcode".into());
        } else if !self.block.reduced.is_empty() && force.as_deref() == Some("original") {
            *force = Some("auto".into());
        }
        // Apply the same per-decoder ceilings and fallback as the Receiver,
        // but preserve an Original ask when this particular file is allowed.
        super::sharing::limits::narrow_receiver(caps, limits, &mut None);
    }

    pub fn direct(&self) -> Result<(), ApiError> {
        if self.block.reduced.is_empty() {
            Ok(())
        } else {
            Err(unsatisfiable())
        }
    }

    fn ceiling(&self, asked: Option<i64>) -> i64 {
        [
            self.height,
            self.block.effective.max_height.map(i64::from),
            asked,
        ]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(transcode::MAX_HEIGHT)
    }

    fn check_range(&self, range: &str) -> Result<(), ApiError> {
        let limits = self.block.effective;
        if (limits.allow_hdr == Some(false) && range != "sdr")
            || (limits.allow_dolby_vision == Some(false) && range == "dolby_vision")
        {
            return Err(unsatisfiable());
        }
        Ok(())
    }

    // The persisted caller can lie about copy, grade and force. Inspect the
    // actual method and the encoder's selected peak independently of those asks.
    fn check_video(&self, encode: Option<(i64, u32)>, range: &str) -> Result<(), ApiError> {
        let limits = self.block.effective;
        match encode {
            None if self.must_encode => return Err(unsatisfiable()),
            Some((height, peak))
                if limits.max_height.is_some_and(|h| height > i64::from(h))
                    || limits.max_bitrate_kbps.is_some_and(|k| peak > k) =>
            {
                return Err(unsatisfiable())
            }
            _ => {}
        }
        self.check_range(range)
    }

    fn candidate_allowed(&self, row: &plurx_core::playback::candidate::QualityCandidate) -> bool {
        use plurx_core::playback::candidate::CandidateRoute;
        let limits = self.block.effective;
        if row.processed_dv && limits.allow_dv_processing == Some(false) {
            return false;
        }
        match row.route {
            CandidateRoute::Original => self.block.reduced.is_empty(),
            CandidateRoute::Remux => !self.must_encode,
            CandidateRoute::Encode => {
                limits
                    .max_height
                    .is_none_or(|h| row.target_height <= h && row.height <= h)
                    && limits.max_bitrate_kbps.is_none_or(|k| {
                        row.peak_bps.is_some_and(|peak| peak <= u64::from(k) * 1000)
                    })
                    && (limits.allow_hdr != Some(false) || row.grade == OutputGrade::Sdr)
            }
        }
    }

    pub fn bounded_encode(&self) -> bool {
        let limits = self.block.effective;
        limits.max_height.is_some() || limits.max_bitrate_kbps.is_some()
    }

    /// A requested successor can lower the ceiling. The Source limit also
    /// applies when Auto has no link evidence and no explicit height.
    pub fn height_bound(&self, requested: Option<i64>) -> Option<i64> {
        self.block
            .effective
            .max_height
            .map(i64::from)
            .into_iter()
            .chain(requested)
            .min()
    }

    pub fn decision(&self, decision: &mut DecisionResponse) -> Result<(), ApiError> {
        let limits = self.block.effective;
        let encode = if decision.decision.method == PlaybackMethod::Transcode {
            let height = self.ceiling(decision.shared_rung.map(|r| r.height));
            // Auto has already considered the actual output width, selected
            // audio and decoder. A capped encode must carry that exact proof.
            if self.bounded_encode() && decision.shared_rung.is_none() {
                return Err(unsatisfiable());
            }
            Some(
                decision
                    .shared_rung
                    .map_or((height, transcode::shared_peak_kbps(height)), |r| {
                        (r.height, r.peak_kbps)
                    }),
            )
        } else {
            if decision.decision.method == PlaybackMethod::DirectPlay {
                self.direct()?;
            }
            None
        };
        self.check_video(encode, decision.decision.delivered_dynamic_range)?;
        if let Some(rows) = decision.quality_candidates.as_mut() {
            rows.retain(|row| self.candidate_allowed(row));
            decision.quality_candidate_id = decision
                .quality_candidate_id
                .filter(|id| rows.iter().any(|row| row.id == *id));
        }
        if let Some(rung) = decision.shared_rung.filter(|_| self.bounded_encode()) {
            decision.ladder = transcode::advertised_ladder_with_audio(
                self.height,
                rung.height,
                Some(&decision.decision.delivered_audio),
            );
        }
        decision.ladder.retain(|r| {
            limits.max_height.is_none_or(|h| r.height <= i64::from(h))
                && limits.max_bitrate_kbps.is_none_or(|k| r.peak_kbps <= k)
        });
        if let Some(rung) = decision.shared_rung.filter(|_| self.bounded_encode()) {
            // The raw file ladder knows neither the decoder nor the selected
            // soundtrack. Advertise the admitted step first and only offer
            // lower steps for a subsequent decision.
            decision.quality_candidate_id = None;
            decision.ladder.retain(|row| row.height < rung.height);
            decision.ladder.insert(0, rung);
        }
        Ok(())
    }

    pub fn prepare(
        &self,
        file: &MediaFile,
        body: &mut CreateSession,
        decision: &DecisionResponse,
    ) -> Result<(), ApiError> {
        let limits = self.block.effective;
        if limits.allow_dv_processing == Some(false) {
            if body.processed_upgrade == Some(true) {
                return Err(unsatisfiable());
            }
            body.processed_upgrade = None;
        }
        if limits.allow_hdr == Some(false) {
            body.hdr10 = Some(false);
        }
        if limits.allow_hdr == Some(false) || limits.allow_dolby_vision == Some(false) {
            body.preserve_dolby_vision = Some(false);
        }
        if self.must_encode
            || (!self.block.reduced.is_empty()
                && decision.decision.method == PlaybackMethod::Transcode)
        {
            body.copy = Some(false);
        }
        if let Some(rung) = decision.shared_rung {
            // The selected default is the policy choice, even if the caller
            // omitted audio. Track DTOs follow the probed stream order.
            body.audio = decision
                .audio
                .iter()
                .zip(&file.audio_streams)
                .find(|(track, _)| track.default)
                .map(|(_, stream)| stream.index)
                .or_else(|| file.audio_streams.first().map(|stream| stream.index));
            // Preserve the planned encode through local candidate selection,
            // even for a height-only limit without a measured link.
            body.shared_max_kbps = Some(rung.peak_kbps);
        }
        Ok(())
    }

    pub fn bind_encode(
        &self,
        request: &mut SessionRequest,
        decision: &DecisionResponse,
    ) -> Result<(), ApiError> {
        let SessionKind::Transcode { height } = request.kind else {
            return Ok(());
        };
        if let Some(rung) = decision.shared_rung {
            let delivery = &decision.decision.delivered_audio;
            if height != rung.height
                || !delivery.is_encoded_vod_compatible()
                || request
                    .audio_delivery
                    .as_ref()
                    .is_some_and(|selected| selected != delivery)
            {
                return Err(unsatisfiable());
            }
            // Retain exactly what the planner charged. The producer's
            // fallback would otherwise pick the first track, or charge a
            // default stereo allowance for a silent title.
            request.audio_delivery = Some(delivery.clone());
        } else if self.bounded_encode() {
            return Err(unsatisfiable());
        }
        Ok(())
    }

    pub fn check_request(
        &self,
        file: &MediaFile,
        request: &SessionRequest,
        rung: Option<Rung>,
    ) -> Result<(), ApiError> {
        if request
            .candidate_context
            .as_ref()
            .is_some_and(|ctx| !self.candidate_allowed(&ctx.selected_candidate))
        {
            return Err(unsatisfiable());
        }
        let grade = if request.hdr10 {
            OutputGrade::Hdr10
        } else {
            OutputGrade::Sdr
        };
        let range = match request.dv_processing_destination {
            Some(_) if self.block.effective.allow_dv_processing == Some(false) => {
                return Err(unsatisfiable())
            }
            Some(DvDestination::Profile81) => "dolby_vision",
            Some(DvDestination::Hdr10) => "hdr10",
            Some(DvDestination::Sdr) => "sdr",
            None => transcode::session_description::session_delivered_dynamic_range(
                Some(file),
                &request.kind,
                grade,
            )
            .ok_or_else(unsatisfiable)?,
        };
        let encode = match request.kind {
            SessionKind::Copy { .. } => None,
            SessionKind::Transcode { height } => {
                let peak = if self.block.effective.max_bitrate_kbps.is_some() {
                    let r = rung
                        .filter(|r| r.height == height)
                        .ok_or_else(unsatisfiable)?;
                    let audio = request
                        .audio_delivery
                        .as_ref()
                        .ok_or_else(unsatisfiable)?
                        .budget_kbps();
                    // The encoder sets video target to twice the peak delta
                    // and VBV maximum to 1.5 times that target.
                    ((r.peak_kbps - r.total_kbps) * 3).saturating_add(audio)
                } else {
                    transcode::shared_peak_kbps(height)
                };
                Some((height, peak))
            }
        };
        self.check_video(encode, range)
    }
}

/// Only the Receiver knows which limits came from this device. Attribute
/// against the original caps, before the Receiver narrowed the peer request.
/// This labels the Source verdict; it never selects a different rendition.
pub(super) fn viewer_limits(
    source: Option<LimitsBlock>,
    receiver: SharedPlaybackLimits,
    caps: &DeviceCaps,
    payload: &serde_json::Value,
) -> Option<LimitsBlock> {
    if source.is_none() && receiver == SharedPlaybackLimits::default() {
        return None;
    }
    let facts = &payload["source"];
    let profile = plurx_core::playback::DeviceProfile::from_caps_v2(caps);
    let codec_height = facts["video_codec"]
        .as_str()
        .and_then(|codec| profile.video_max_heights.get(codec))
        .copied();
    let height = profile.max_height.into_iter().chain(codec_height).min();
    let device = SharedPlaybackLimits {
        max_height: height
            .and_then(|h| u32::try_from(h).ok())
            .filter(|v| matches!(v, 480 | 720 | 1080 | 1440 | 2160)),
        max_bitrate_kbps: profile
            .max_bitrate
            .and_then(|b| u32::try_from(b / 1000).ok()),
        allow_hdr: (!profile.supports_hdr && !profile.supports_dolby_vision).then_some(false),
        allow_dolby_vision: (!profile.supports_dolby_vision).then_some(false),
        ..Default::default()
    };
    let source = source.unwrap_or_default();
    let mut block = merge_limits(source.effective, receiver, device);
    block.reduced = source.reduced;
    let limits = block.effective;
    let transcode = payload["delivery"]["mode"] == "transcode";
    let delivered = &payload["delivered_dynamic_range"];
    for (field, changed) in [
        (
            Reduction::Resolution,
            transcode
                && limits
                    .max_height
                    .zip(facts["height"].as_u64())
                    .is_some_and(|(h, actual)| actual > u64::from(h)),
        ),
        (
            Reduction::Bitrate,
            transcode
                && limits
                    .max_bitrate_kbps
                    .zip(facts["bitrate"].as_u64())
                    .is_some_and(|(k, actual)| actual > u64::from(k) * 1000),
        ),
        (
            Reduction::Hdr,
            limits.allow_hdr == Some(false) && facts["hdr"].is_string() && delivered == "sdr",
        ),
        (
            Reduction::DolbyVision,
            limits.allow_dolby_vision == Some(false)
                && facts["hdr"] == "dolby_vision"
                && delivered != "dolby_vision",
        ),
    ] {
        if changed && !block.reduced.contains(&field) {
            block.reduced.push(field);
        }
    }
    Some(block)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sharing_limits_fixture_forced_original_and_ladder_are_bounded() {
        let fixtures: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../tests/sharing/limits-fixtures.json"
        ))
        .expect("C5 fixtures");
        let expected = &fixtures["decisions"]["limited"]["limits"];
        let limits: SharedPlaybackLimits =
            serde_json::from_value(expected["effective"].clone()).expect("limits");
        let mut file = MediaFile {
            height: Some(2160),
            size: 585_000_000,
            duration_ms: Some(60_000),
            hdr: Some("dolby_vision".into()),
            ..Default::default()
        };
        let mut caps: DeviceCaps = serde_json::from_value(json!({
            "v":2,"video":[{"codec":"h264","max_height":720,"max_bitrate_bps":2000000,"present":["sdr"]},
            {"codec":"hevc","max_height":2160,"max_bitrate_bps":90000000,"present":["sdr","pq"],"dv_profiles":[8]},
            {"codec":"av1"}],"audio":["aac"],"containers":["mp4"]
        })).expect("hostile caps");
        let policy = SourcePolicy::new(limits, &file).expect("convert by default");
        assert_eq!(json!(policy.block), *expected);
        let mut force = Some("original".into());
        policy.narrow(&mut caps, &mut force, &mut file);
        assert_eq!(force.as_deref(), Some("auto"));
        assert_eq!(file.bitrate, Some(78_000_000));
        assert_eq!(caps.video[0].max_height, Some(720));
        assert_eq!(caps.video[0].max_bitrate_bps, Some(2_000_000));
        for entry in &caps.video {
            assert!(entry.max_height.is_some_and(|h| h <= 1080));
            assert!(entry.max_bitrate_bps.is_some_and(|b| b <= 20_000_000));
            assert!(entry.dv_profiles.is_empty());
        }
        assert!(policy.direct().is_err());
        assert!(policy.check_video(None, "sdr").is_err());
        assert!(policy.check_video(Some((2160, 10_000)), "sdr").is_err());
        assert!(policy.check_video(Some((1080, 20_001)), "sdr").is_err());
        assert!(policy
            .check_video(Some((1080, 20_000)), "dolby_vision")
            .is_err());
        let rung = transcode::shared_encode_rung(policy.ceiling(None), 20_000).expect("legal rung");
        assert_eq!(rung.height, 1080);
        assert!(policy
            .check_video(Some((rung.height, rung.peak_kbps)), "hdr10")
            .is_ok());
        assert!(matches!(
            SourcePolicy::new(
                SharedPlaybackLimits {
                    when_over_limit: Some(WhenOverLimit::DontOffer),
                    ..limits
                },
                &file
            ),
            Err(ApiError::Typed {
                code: "sharing_limits_not_offered",
                ..
            })
        ));
    }

    #[test]
    fn sharing_limits_unknown_rate_and_hdr_never_authorize_an_unproved_copy() {
        let mut file = MediaFile {
            size: 376,
            duration_ms: Some(3001),
            ..Default::default()
        };
        assert_eq!(source_bps(&file), Some(1003));
        file.duration_ms = None;
        let policy = SourcePolicy::new(
            SharedPlaybackLimits {
                max_bitrate_kbps: Some(5000),
                allow_hdr: Some(false),
                ..Default::default()
            },
            &file,
        )
        .expect("plan");
        assert!(policy.direct().is_err());
        let mut caps: DeviceCaps = serde_json::from_value(json!({"v":2,"video":[{"codec":"hevc","present":["sdr","pq","hlg"],"dv_profiles":[5]}],"display":{"hdr":true,"dolby_vision":true}})).expect("caps");
        let mut force = Some("original".into());
        policy.narrow(&mut caps, &mut force, &mut file);
        assert_eq!(force.as_deref(), Some("transcode"));
        let profile = plurx_core::playback::DeviceProfile::from_caps_v2(&caps);
        assert!(!profile.supports_hdr && !profile.supports_hdr10_transcode);
        assert!(policy.check_video(Some((480, 3200)), "hlg").is_err());
        assert!(policy.check_video(Some((480, 3200)), "sdr").is_ok());
        assert!(transcode::shared_encode_rung(1080, 1).is_none());
    }

    #[test]
    fn sharing_limits_viewer_attributes_original_caps_independently_of_receiver() {
        let caps = serde_json::from_value(
            json!({"v":2,"video":[{"codec":"h264","max_height":720,"present":["sdr"]}]}),
        )
        .expect("caps");
        let payload = json!({"delivery":{"mode":"transcode"}, "source":{"video_codec":"h264","height":2160,"bitrate":50000000,"hdr":"hdr10"},"delivered_dynamic_range":"sdr"});
        let source = merge_limits(
            SharedPlaybackLimits {
                max_height: Some(1080),
                allow_hdr: Some(false),
                ..Default::default()
            },
            Default::default(),
            Default::default(),
        );
        let receiver = SharedPlaybackLimits {
            max_bitrate_kbps: Some(8000),
            ..Default::default()
        };
        let block = viewer_limits(Some(source), receiver, &caps, &payload).expect("project");
        use plurx_core::sharing_limits::LimitParty;
        assert_eq!(block.bound_by.max_height, Some(LimitParty::Device));
        assert_eq!(block.bound_by.max_bitrate_kbps, Some(LimitParty::Receiver));
        assert_eq!(block.bound_by.allow_hdr, Some(LimitParty::Source));
        assert_eq!(
            block.reduced,
            [Reduction::Resolution, Reduction::Bitrate, Reduction::Hdr]
        );
        assert!(viewer_limits(None, Default::default(), &caps, &payload).is_none());
    }

    #[test]
    fn sharing_limits_affirmation_is_exact_and_unique() {
        let mut headers = HeaderMap::new();
        assert!(!affirmed(&headers));
        headers.insert("x-plurx-receiver-limits", "v1".parse().expect("header"));
        assert!(affirmed(&headers));
        headers.append("x-plurx-receiver-limits", "v1".parse().expect("header"));
        assert!(!affirmed(&headers));
    }
}
