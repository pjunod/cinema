use super::manager_source_scans::{SourceFactsPending, SourceScan, SourceScanKey};
use super::*;
use plurx_core::playback::candidate::{
    CandidateId, CandidateRoute, QualityCandidate, CONSTRAINED_BASELINE_CODEC,
};

// Scoped to the test's original decision future; never shared across tests.
#[cfg(any(test, feature = "test-support"))]
tokio::task_local! {
    static CATALOG_OMISSIONS: std::cell::RefCell<Vec<String>>;
}

#[cfg(any(test, feature = "test-support"))]
fn note_catalog_omission(height: i64, stage: &str, detail: &str) {
    let _ = CATALOG_OMISSIONS.try_with(|rows| {
        let mut rows = rows.borrow_mut();
        if rows.len() < 64 {
            rows.push(format!("height={height} stage={stage}: {detail}"));
        }
    });
}

#[cfg(any(test, feature = "test-support"))]
impl TranscodeManager {
    pub(crate) fn note_catalog_result(result: &crate::media_pool::QualityCatalogResult) {
        let _ = CATALOG_OMISSIONS.try_with(|rows| {
            let mut rows = rows.borrow_mut();
            if rows.len() == 64 {
                rows.pop();
            }
            rows.insert(
                0,
                format!(
                    "catalog complete={} authority_refused={} candidates={} causes={:?}",
                    result.complete,
                    result.authority_refused,
                    result.candidates.len(),
                    result.causes
                ),
            );
        });
    }

    pub async fn capture_catalog_omissions<T>(
        future: impl std::future::Future<Output = T>,
    ) -> (T, Vec<String>) {
        CATALOG_OMISSIONS
            .scope(std::cell::RefCell::new(Vec::new()), async move {
                let result = future.await;
                let rows = CATALOG_OMISSIONS.with(|rows| rows.take());
                (result, rows)
            })
            .await
    }
}

/// Descriptions only: no source descriptor, executable, parent or admission.
/// A query can retain several full recipe identities at distinct rung ceilings.
#[cfg(any(target_os = "linux", test, feature = "test-support"))]
#[derive(Default)]
pub(super) struct ProcessedCandidateHints {
    rows: std::sync::Mutex<VecDeque<ProcessedCandidateHint>>,
}

#[cfg(any(target_os = "linux", test, feature = "test-support"))]
struct ProcessedCandidateHint {
    query: [u8; 32],
    candidate: QualityCandidate,
    qualified_at: Instant,
}

#[cfg(any(target_os = "linux", test, feature = "test-support"))]
impl ProcessedCandidateHints {
    fn remember(&self, query: [u8; 32], candidate: &QualityCandidate) {
        if !candidate.processed_dv || !candidate.identity_matches() || !candidate.playable() {
            return;
        }
        let now = Instant::now();
        let mut rows = self.rows.lock().expect("processed candidate descriptions");
        rows.retain(|row| {
            row.qualified_at.elapsed() < Duration::from_secs(7200)
                && !(row.query == query && row.candidate.recipe_digest == candidate.recipe_digest)
        });
        while rows.len() >= 64 {
            rows.pop_front();
        }
        rows.push_back(ProcessedCandidateHint {
            query,
            candidate: candidate.clone(),
            qualified_at: now,
        });
    }

    fn project(
        &self,
        query: [u8; 32],
        proofs: &crate::vodencode::CandidateProductionProofs,
    ) -> Vec<QualityCandidate> {
        let mut rows = self.rows.lock().expect("processed candidate descriptions");
        rows.retain(|row| row.qualified_at.elapsed() < Duration::from_secs(7200));
        rows.iter()
            .rev()
            .filter(|row| row.query == query)
            .take(8)
            .map(|row| {
                let mut candidate = row.candidate.clone();
                candidate.complete_cache = false;
                candidate.sustainable = proofs.get(candidate.recipe_digest).is_some_and(|proof| {
                    proof.milli_realtime >= 1150
                        && proof.active_ms >= 2000
                        && proof.completed_segments >= 2
                });
                candidate
            })
            .collect()
    }
}

/// The facts of a session request that bound its processed envelope.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy)]
pub(super) struct EnvelopeDelivery {
    /// The source's own pictures: no burned-in subtitle and no continuous
    /// adaptive route.
    pub(super) source_pictures: bool,
    pub(super) finite_bitrate_limit_bps: Option<u32>,
}

impl TranscodeManager {
    /// Ordinary catalog and source-copy enhancement use the same current
    /// routing decision, including expiring learned decoder limits.
    ///
    /// The second value is whether that decision lets the video be copied
    /// into a rendition ([`plurx_core::playback::DeviceProfile::admits_video_copy`]):
    /// a direct play of a codec the client claims for whole files only does
    /// not.
    fn catalog_copy_decision(
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
        file: &plurx_core::domain::MediaFile,
        caps: &plurx_core::playback::DeviceCaps,
        strip_dovi: bool,
    ) -> (plurx_core::playback::Decision, bool) {
        let mut profile = plurx_core::playback::DeviceProfile::from_caps_v2(caps);
        profile.retain_applicable_learned_limits(crate::media_sessions::unix_ms());
        let mut node = plurx_core::playback::RenderCaps::strip_only(strip_dovi);
        node.dolby_vision_convert = plurx_core::store::stored_switch(
            snapshot.settings.get(keys::DV_CONVERT).map(String::as_str),
            true,
        );
        let decision = plurx_core::playback::decide(file, &profile, &node);
        let copy_admitted = profile.admits_video_copy(file, &decision);
        (decision, copy_admitted)
    }

    /// Resolve one of two server-derived HDR10-E recipes before executing a
    /// helper. Descriptive bandwidth can disambiguate a cold processed row;
    /// it grants no source, decoder, producer or admission authority. The
    /// caller still requires the freshly prepared full recipe digest/ID.
    #[cfg(test)]
    pub(crate) fn processed_enhancement_envelope(
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
        request: &SessionRequest,
        options: &TranscodeOptions,
        input_has_audio: bool,
        strip_dovi: bool,
        destination: plurx_core::transcode::dv_processing::DvDestination,
    ) -> Result<transcode::EnhancementRateEnvelope, String> {
        Self::processed_enhancement_envelope_with_source_rate(
            snapshot,
            request,
            options,
            input_has_audio,
            strip_dovi,
            destination,
            None,
        )
    }

    #[cfg(test)]
    pub(crate) fn processed_enhancement_envelope_with_source_rate(
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
        request: &SessionRequest,
        options: &TranscodeOptions,
        input_has_audio: bool,
        strip_dovi: bool,
        destination: plurx_core::transcode::dv_processing::DvDestination,
        held_video_bps: Option<u64>,
    ) -> Result<transcode::EnhancementRateEnvelope, String> {
        let ask = request
            .processed_upgrade_ask()
            .ok_or("processed rate requires its current candidate context")?;
        Self::processed_enhancement_envelope_with_ask(
            snapshot,
            request,
            options,
            input_has_audio,
            strip_dovi,
            destination,
            held_video_bps,
            &ask,
            None,
        )
    }

    #[cfg(any(target_os = "linux", test))]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn processed_enhancement_envelope_with_ask(
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
        request: &SessionRequest,
        options: &TranscodeOptions,
        input_has_audio: bool,
        strip_dovi: bool,
        destination: plurx_core::transcode::dv_processing::DvDestination,
        held_video_bps: Option<u64>,
        context: &ProcessedUpgradeAsk,
        incumbent_hevc_level_idc: Option<u8>,
    ) -> Result<transcode::EnhancementRateEnvelope, String> {
        Self::processed_enhancement_envelope_for(
            snapshot,
            EnvelopeDelivery {
                source_pictures: request.subtitle_burn.is_none()
                    && request.continuous_media.is_none(),
                finite_bitrate_limit_bps: request.finite_bitrate_limit_bps,
            },
            options,
            input_has_audio,
            strip_dovi,
            destination,
            held_video_bps,
            context,
            incumbent_hevc_level_idc,
        )
    }

    /// The envelope of a play, or of the ordinary start the Picture row
    /// describes, which has no session request yet.
    #[cfg(any(target_os = "linux", test))]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn processed_enhancement_envelope_for(
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
        delivery: EnvelopeDelivery,
        options: &TranscodeOptions,
        input_has_audio: bool,
        strip_dovi: bool,
        destination: plurx_core::transcode::dv_processing::DvDestination,
        held_video_bps: Option<u64>,
        context: &ProcessedUpgradeAsk,
        incumbent_hevc_level_idc: Option<u8>,
    ) -> Result<transcode::EnhancementRateEnvelope, String> {
        let caps = context
            .canonical_caps
            .as_ref()
            .ok_or("processed rate requires current client capabilities")?;
        let file = &snapshot.file;
        let rung = if !context.names_processed && context.route == CandidateRoute::Encode {
            options.video_bitrate_kbps
        } else {
            super::bitrate_for_height(options.target_height)
        };
        let audio_bps = if input_has_audio {
            u64::from(options.audio_bitrate_kbps) * 1000
        } else {
            0
        };
        let facts = Self::quality_facts_from_snapshot(snapshot);
        let rate = facts
            .as_ref()
            .and_then(|facts| facts.frame_rate().value())
            .map(|rate| (rate.numerator(), rate.denominator()));
        let raster = file
            .width
            .and_then(|width| u32::try_from(width).ok())
            .zip(file.height.and_then(|height| u32::try_from(height).ok()));
        let native = raster.filter(|(width, height)| {
            *width > 0
                && *height > 0
                && i64::from(*height) == options.target_height
                && transcode::output_size(file, options.target_height)
                    == Some((i64::from(*width), i64::from(*height)))
        });
        let copy_allowed = native.is_some()
            && delivery.source_pictures
            && Self::catalog_copy_decision(snapshot, file, caps, strip_dovi).1
            && copy_decoder_compatible(file, caps, rate);
        let (width, height) = transcode::output_size(file, options.target_height)
            .and_then(|(w, h)| u32::try_from(w).ok().zip(u32::try_from(h).ok()))
            .ok_or("enhancement raster unavailable")?;
        let rate = rate.ok_or("enhancement cadence unavailable")?;
        let profile81 =
            destination == plurx_core::transcode::dv_processing::DvDestination::Profile81;
        let limits = {
            // Union of actual Main10/PQ decoder entries at this raster/rate;
            // unrelated codec/profile entries cannot lend their ceiling.
            let mut peak = Some(0_u64);
            for entry in caps.video.iter().filter(|entry| {
                entry.codec == "hevc"
                    && entry
                        .profiles
                        .iter()
                        .any(|profile| normalized_profile(profile) == "main10")
                    && entry.present.contains(&plurx_core::playback::Transfer::Pq)
                    && (!profile81
                        || entry.dv_profiles.contains(&8)
                        || caps.legacy_blanket_dolby_vision)
                    && caps.video_geometry_admission(entry, width, height, Some(rate))
                        != Some(false)
            }) {
                match entry.max_bitrate_bps {
                    None => {
                        peak = None;
                        break;
                    }
                    Some(limit) => {
                        if let Some(current) = peak.as_mut() {
                            *current = (*current).max(u64::try_from(limit).unwrap_or(0));
                        }
                    }
                }
            }
            if let Some(limit) = delivery.finite_bitrate_limit_bps {
                peak = Some(peak.map_or(u64::from(limit), |current| current.min(u64::from(limit))));
            }
            let video_peak = peak.map(|limit| limit.saturating_sub(audio_bps));
            // Without a committed native split, a Profile 8.1 window prefers the
            // level the source signals: the split copies that stream, so a
            // session with or without one asks for the same envelope (and one
            // FEL verdict). Other destinations keep their envelopes unchanged.
            let source_hevc_level_idc = || {
                if !profile81 {
                    return None;
                }
                let document = snapshot
                    .probe_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())?;
                transcode::source_hevc_level_idc(&document, facts.as_ref()?.input_video_stream())
            };
            transcode::EnhancementRateLimits {
                video_peak_bps: video_peak,
                preferred_hevc_level: incumbent_hevc_level_idc
                    .and_then(transcode::EnhancementRateEnvelope::hevc_level_name)
                    .or_else(|| {
                        source_hevc_level_idc()
                            .and_then(transcode::EnhancementRateEnvelope::hevc_level_name)
                    }),
                ..Default::default()
            }
        };
        let make = |target, provenance| {
            let envelope = transcode::EnhancementRateEnvelope::resolve(
                target, provenance, width, height, rate, profile81, limits,
            )
            .map_err(str::to_owned)?;
            if incumbent_hevc_level_idc.is_some_and(|limit| envelope.hevc_level_idc() > limit) {
                return Err("the processed window exceeds the incumbent HEVC level".to_owned());
            }
            Ok(envelope)
        };
        let rung_envelope = || make(rung, transcode::EnhancementRateProvenance::ExplicitEncode);
        let source_envelope = || {
            let held_rate = held_video_bps.or_else(|| {
                snapshot
                    .probe_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
                    .and_then(|document| {
                        facts.as_ref().and_then(|facts| {
                            transcode::enhancement_stream_rate(
                                &document,
                                facts.input_video_stream(),
                            )
                        })
                    })
            });
            let (target, provenance) =
                transcode::enhancement_source_budget(file, held_rate).map_err(str::to_owned)?;
            let envelope = make(target, provenance)?;
            if !copy_allowed {
                return Err(
                    "enhancement source-copy budget requires fresh native copy compatibility"
                        .to_owned(),
                );
            }
            Ok(envelope)
        };
        if !context.names_processed {
            return if matches!(
                context.route,
                CandidateRoute::Original | CandidateRoute::Remux
            ) {
                source_envelope()
            } else {
                rung_envelope()
            };
        }
        let costs_match = |envelope: transcode::EnhancementRateEnvelope| {
            context.average_bps == Some(u64::from(envelope.target_kbps()) * 1000 + audio_bps)
                && context.peak_bps == Some(envelope.peak_bps() + audio_bps)
        };
        // Bandwidth descriptions select only independently derived recipes;
        // fresh full recipe identity is still mandatory after preparation.
        if let Ok(rung) = rung_envelope() {
            if costs_match(rung) {
                return Ok(rung);
            }
        }
        let source = source_envelope()?;
        if costs_match(source) {
            Ok(source)
        } else {
            Err("the processed candidate's nominal rate matches no current quality recipe".into())
        }
    }

    #[cfg(test)]
    pub(crate) fn processed_hdr10_video_kbps(
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
        request: &SessionRequest,
        options: &TranscodeOptions,
        input_has_audio: bool,
        strip_dovi: bool,
    ) -> Result<u32, String> {
        Self::processed_enhancement_envelope(
            snapshot,
            request,
            options,
            input_has_audio,
            strip_dovi,
            plurx_core::transcode::dv_processing::DvDestination::Hdr10,
        )
        .map(|envelope| envelope.target_kbps())
    }

    /// The physical carrier can be Encode after catalog selection. Only the
    /// original service-reviewed conversion scope can restore its P81 intent;
    /// source tags, client preferences and a serialized description cannot.
    #[cfg(any(target_os = "linux", test, feature = "test-support"))]
    pub(super) fn processed_qualification_destination_with_ask(
        request: &SessionRequest,
        ask: Option<&ProcessedUpgradeAsk>,
    ) -> Result<Option<plurx_core::transcode::dv_processing::DvDestination>, String> {
        use plurx_core::transcode::dv_processing::DvDestination;
        let (_, destination, _) = request.dv_processing_route()?;
        if request.dv_processing_destination.is_none()
            && matches!(request.kind, SessionKind::Transcode { .. })
        {
            match ask
                .and_then(|context| context.catalog_query.as_ref())
                .and_then(|query| query.copy_contract)
            {
                Some((_, _, true)) => return Ok(Some(DvDestination::Profile81)),
                Some((_, true, false)) => return Ok(None),
                _ => {}
            }
        }
        if request.dv_processing_destination.is_none()
            && matches!(request.kind, SessionKind::Transcode { .. })
            && !request.hdr10
            && ask
                .and_then(|context| context.canonical_caps.as_ref())
                .and_then(|caps| caps.display.as_ref())
                .is_some_and(|display| !display.hdr && !display.dolby_vision)
        {
            return Ok(Some(DvDestination::Sdr));
        }
        Ok(Some(destination))
    }

    /// Pure qualification-input seam shared with ingress regressions. Its
    /// caller must still validate current planning authority and acquire the
    /// admitted local producer; this grants no prepared lease or executable.
    #[cfg(any(test, feature = "test-support"))]
    pub fn processed_qualification_input(
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
        request: &SessionRequest,
        height: i64,
    ) -> Result<(SessionRequest, crate::media_pool::QualityCatalogRequest), String> {
        let ask = request
            .processed_upgrade_ask()
            .ok_or("processed trial context missing")?;
        Self::processed_qualification_input_with_ask(snapshot, request, height, &ask)
    }

    #[cfg(any(target_os = "linux", test, feature = "test-support"))]
    pub fn processed_qualification_input_with_ask(
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
        request: &SessionRequest,
        height: i64,
        original: &ProcessedUpgradeAsk,
    ) -> Result<(SessionRequest, crate::media_pool::QualityCatalogRequest), String> {
        let destination =
            Self::processed_qualification_destination_with_ask(request, Some(original))?
                .ok_or("native Dolby Vision copy has no processed destination")?;
        let query = original
            .catalog_query
            .as_ref()
            .ok_or("processed qualification requires its original catalog query")?;
        // Keep equality even for an explicit serialized destination. The
        // original scope and current policy must independently authorize it.
        if Self::processed_catalog_destination(snapshot, query) != Some(destination) {
            return Err(
                "the original catalog query disagrees with the processed destination".into(),
            );
        }
        let projected = Self::processed_catalog_query(snapshot, query)
            .ok_or("the client has no compatible canonical encoded audio claim")?;
        let caps = original
            .canonical_caps
            .as_ref()
            .ok_or("the client did not report its playback capabilities")?;
        let offset = if snapshot.file.audio_streams.is_empty() {
            0
        } else {
            request.audio_offset_ms.clamp(-15_000, 15_000)
        };
        if projected.audio_index
            != Self::candidate_audio_from_snapshot(snapshot, request.audio_index)
            || projected.audio_offset_ms != offset
            || caps.legacy_blanket_dolby_vision != query.caps.legacy_blanket_dolby_vision
            || serde_json::to_value(caps).map_err(|error| error.to_string())?
                != serde_json::to_value(&query.caps).map_err(|error| error.to_string())?
        {
            return Err(
                "the original processed query no longer matches the selected track, offset or caps"
                    .into(),
            );
        }
        let mut trial = request.clone();
        trial.audio_index = projected.audio_index;
        trial.audio_offset_ms = projected.audio_offset_ms;
        trial.audio_claim = projected.audio_claim.clone();
        trial.kind = SessionKind::Transcode { height };
        trial.hdr10 = true;
        trial.dv_processing_destination = Some(destination);
        trial.dv_processing_route()?;
        if matches!(request.kind, SessionKind::Copy { .. }) {
            // Copy's passthrough answer cannot describe reconstructed AAC.
            trial.audio_delivery = None;
        }
        if trial.audio_delivery.as_ref().is_some_and(|audio| {
            projected
                .audio_delivery
                .as_ref()
                .is_none_or(|expected| expected.byte_identity() != audio.byte_identity())
        }) {
            return Err("the retained encoded audio differs from the current client claim".into());
        }
        Ok((trial, projected))
    }

    /// The original query, naming the soundtrack the trial resolved. A client
    /// may leave the track to the server; the trial's request then names one,
    /// and a staged recipe whose query and request disagree is refused.
    #[cfg(any(target_os = "linux", test, feature = "test-support"))]
    pub fn processed_trial_query(
        original: &ProcessedUpgradeAsk,
        trial: &SessionRequest,
    ) -> Option<crate::media_pool::QualityCatalogRequest> {
        let mut query = original.catalog_query.clone()?;
        query.audio_index = trial.audio_index;
        query.audio_offset_ms = trial.audio_offset_ms;
        Some(query)
    }

    #[cfg(any(target_os = "linux", test, feature = "test-support"))]
    pub fn processed_catalog_destination(
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
        query: &crate::media_pool::QualityCatalogRequest,
    ) -> Option<plurx_core::transcode::dv_processing::DvDestination> {
        query.validate().ok()?;
        if query.file_id != snapshot.file.id
            || query.source_size != snapshot.file.size
            || query.source_mtime != snapshot.file.mtime
            || query.subtitle_burn.is_some()
            || query.presentation != Presentation::Vod
        {
            return None;
        }
        match plurx_core::transcode::dv_processing::processed_destination(
            &Self::processed_destination_inputs(
                snapshot,
                query.caps.display.as_ref(),
                query.copy_contract,
            ),
        ) {
            plurx_core::transcode::dv_processing::ProcessedDestination::Admitted(destination) => {
                Some(destination)
            }
            _ => None,
        }
    }

    /// The saved choices, display and ordinary copy that decide a processed
    /// destination, for the catalogue and for the item window's Picture row.
    #[cfg(any(target_os = "linux", test, feature = "test-support"))]
    pub fn processed_destination_inputs<'a>(
        snapshot: &'a plurx_core::store::PlaybackPlanningSnapshot,
        display: Option<&plurx_core::playback::caps::DisplayCaps>,
        copy_contract: Option<(bool, bool, bool)>,
    ) -> plurx_core::transcode::dv_processing::ProcessedDestinationInputs<'a> {
        plurx_core::transcode::dv_processing::ProcessedDestinationInputs {
            preferences: Self::vod_dv_preferences_from_snapshot(snapshot),
            display_target_enabled: plurx_core::store::stored_switch(
                snapshot
                    .settings
                    .get(plurx_core::store::keys::DV_DISPLAY_TARGET)
                    .map(String::as_str),
                false,
            ),
            sdr_display: display.is_some_and(|display| !display.hdr && !display.dolby_vision),
            copy_preserves_dv: matches!(copy_contract, Some((_, true, _))),
            copy_converts_dv: matches!(copy_contract, Some((_, _, true))),
            catalog: &snapshot.file.dolby_vision,
        }
    }

    /// One encoded audio projection for qualification and every hint consumer.
    /// Preserve the original copy provenance while replacing its audio route.
    #[cfg(any(target_os = "linux", test, feature = "test-support"))]
    pub fn processed_catalog_query(
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
        query: &crate::media_pool::QualityCatalogRequest,
    ) -> Option<crate::media_pool::QualityCatalogRequest> {
        use plurx_core::playback::audio::{AudioClaim, AudioRoute};
        Self::processed_catalog_destination(snapshot, query)?;
        let claim = AudioClaim::from_caps(&query.caps).ok()??;
        if !claim.valid_snapshot()
            || query
                .audio_claim
                .as_ref()
                .is_some_and(|saved| saved.clone().without_muxed_copy().as_ref() != Some(&claim))
        {
            return None;
        }
        let mut canonical = query.clone();
        canonical.audio_index = Self::candidate_audio_from_snapshot(snapshot, query.audio_index);
        canonical.audio_offset_ms = if snapshot.file.audio_streams.is_empty() {
            0
        } else {
            query.audio_offset_ms.clamp(-15_000, 15_000)
        };
        let selected = canonical.audio_index.map_or_else(
            || snapshot.file.audio_streams.first(),
            |index| {
                snapshot
                    .file
                    .audio_streams
                    .iter()
                    .find(|stream| stream.index == index)
            },
        );
        let mut audio = plurx_core::playback::audio::resolve_program_audio(
            &snapshot.file.audio_streams,
            &snapshot.file.audio_equivalence,
            selected,
            &claim.profile(),
            AudioRoute::EncodedVod,
            canonical.audio_offset_ms,
        );
        if !processed_audio_client_compatible(&claim, &audio)
            || (query.copy_contract.is_none()
                && query.audio_delivery.as_ref().is_some_and(|retained| {
                    !retained.is_encoded_vod_compatible()
                        || retained.byte_identity() != audio.byte_identity()
                }))
        {
            return None;
        }
        audio.reason.clear();
        canonical.audio_claim = Some(claim);
        canonical.audio_delivery = Some(audio);
        Some(canonical)
    }

    pub(crate) async fn before_quality_catalog_ordinary(&self) {
        self.hooks.get().before_quality_catalog_ordinary().await;
    }
    #[cfg(any(target_os = "linux", test, feature = "test-support"))]
    pub(super) fn processed_hint_key(
        &self,
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
        query: &crate::media_pool::QualityCatalogRequest,
    ) -> Option<[u8; 32]> {
        let destination = Self::processed_catalog_destination(snapshot, query)?;
        let canonical = Self::processed_catalog_query(snapshot, query)?;
        let runtime = format!(
            "{:?}:{:?}:{:?}",
            self.caps,
            self.pipeline,
            *self.rate_control.read().expect("rate control snapshot")
        );
        let bytes = serde_json::to_vec(&(
            "plurx:processed-catalog-description:v4-source-budget-envelope",
            destination,
            Self::vod_dv_preferences_from_snapshot(snapshot),
            crate::media_pool::PlanningBinding::from_snapshot(snapshot),
            canonical,
            crate::ffmpeg::encoded_process_identity(),
            self.cache_location().map(|(_, node)| node),
            runtime,
        ))
        .ok()?;
        Some(Sha256::digest(bytes).into())
    }

    pub fn remember_processed_candidate(&self, request: &SessionRequest) {
        #[cfg(any(target_os = "linux", test, feature = "test-support"))]
        if let Some(context) = request.candidate_context.as_ref() {
            if let Some((snapshot, query)) = context
                .planning_snapshot
                .as_deref()
                .zip(context.catalog_query.as_ref())
            {
                if let Some(key) = self.processed_hint_key(snapshot, query) {
                    self.processed_candidate_hints
                        .remember(key, &context.selected_candidate);
                }
            }
        }
        #[cfg(not(any(target_os = "linux", test, feature = "test-support")))]
        let _ = request;
    }

    pub fn processed_quality_descriptions(
        &self,
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
        query: &crate::media_pool::QualityCatalogRequest,
    ) -> Vec<QualityCandidate> {
        #[cfg(any(target_os = "linux", test, feature = "test-support"))]
        return self
            .processed_hint_key(snapshot, query)
            .map_or_else(Vec::new, |key| {
                self.processed_candidate_hints
                    .project(key, &self.candidate_production_proofs)
            });
        #[cfg(not(any(target_os = "linux", test, feature = "test-support")))]
        {
            let _ = (snapshot, query);
            Vec::new()
        }
    }
}

#[cfg(feature = "test-support")]
impl ResolvedQualityCatalog {
    pub fn selected_unavailable_for_test(&self) -> Option<&str> {
        self.selected_unavailable.as_deref()
    }
}
pub struct ResolvedQualityCatalog {
    pub(crate) candidates: Vec<QualityCandidate>,
    pub measured_candidate_outputs: Vec<crate::vodserve::retained::MeasuredCandidateOutput>,
    pub(crate) create_receipts: Option<crate::media_pool::CreateReceiptMeasurements>,
    /// Actual selected construction availability, never a public permission.
    pub(crate) selected_unavailable: Option<String>,
    /// Why rungs were left out (closed; the free text stays in this node's log).
    pub(crate) omissions: Vec<crate::media_pool::CatalogOmission>,
    /// The Encode rungs are missing only because this source's facts were not
    /// known by the deadline (FFprobe discovery or the scan was still
    /// running). The catalog is unfinished, not a verdict on the title.
    pub(crate) source_facts_pending: bool,
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
impl ResolvedQualityCatalog {
    pub fn candidates_for_test(&self) -> &[QualityCandidate] {
        &self.candidates
    }
}

#[derive(Debug)]
pub enum CandidateRestoreError {
    Incompatible(String),
    Unavailable(String),
}

impl CandidateRestoreError {
    pub fn is_incompatible(&self) -> bool {
        matches!(self, Self::Incompatible(_))
    }
}

impl std::fmt::Display for CandidateRestoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Incompatible(message) | Self::Unavailable(message) => {
                formatter.write_str(message)
            }
        }
    }
}

/// What a source-video copy is expected to send. An object render's PCM comes
/// on top of the source's rate, as the copy master declares.
fn copy_candidate_average_bps(
    file: &plurx_core::domain::MediaFile,
    audio: Option<&plurx_core::playback::audio::AudioDelivery>,
) -> Option<u64> {
    plurxd_media::hls_codecs::object_render_bandwidth(file, audio)
        .map(|bandwidth| bandwidth.average_bps)
        .or_else(|| file.bitrate.and_then(|value| u64::try_from(value).ok()))
}

pub(super) fn copy_candidate_grade(file: &plurx_core::domain::MediaFile) -> OutputGrade {
    match transcode::routing_hdr(file) {
        Some("hlg" | "hdr10" | "hdr10plus" | "dolby_vision") => OutputGrade::Hdr10,
        _ => OutputGrade::Sdr,
    }
}

/// Catalog and dispatch share the copy identity. Only a qualified muxed
/// source-audio copy adds typed audio bytes to the established hash.
/// This is a recipe equality check, not measured-output authority.
#[allow(clippy::too_many_arguments)]
pub fn copy_candidate_recipe_digest(
    file: &plurx_core::domain::MediaFile,
    audio: Option<i64>,
    audio_offset_ms: i64,
    subtitle: Option<i64>,
    copy: (bool, bool, bool),
    source_version: Option<&str>,
    executable: Option<&str>,
    runtime_engine: Option<&str>,
    raster: (u32, u32),
    audio_delivery: Option<&plurx_core::playback::audio::AudioDelivery>,
) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"plurx:auto-quality-copy-fmp4:v1\0");
    hash.update(
        serde_json::to_vec(&serde_json::json!([
            file.id,
            file.size,
            file.mtime,
            &file.video_codec,
            &file.video_profile,
            audio,
            audio_offset_ms,
            subtitle,
            copy.0,
            copy.1,
            copy.2,
            file.dolby_vision,
            source_version,
            executable,
            runtime_engine,
            raster.0,
            raster.1,
            transcode::routing_hdr(file),
        ]))
        .expect("bounded candidate source identity is serializable"),
    );
    if let Some(audio) = audio_delivery.filter(|audio| audio.muxed_fmp4_copy_codec().is_some()) {
        hash.update(b"\0muxed-hls-audio\0");
        hash.update(audio.byte_identity());
    }
    hash.finalize().into()
}

impl TranscodeManager {
    /// Catalog and dispatch derive the codec from the same explicit HLS claim
    /// and saved preference. The immutable resolver still proves source and
    /// complete graph compatibility before any producer can launch.
    pub(super) fn negotiate_macos_output_codec(
        &self,
        caps: Option<&plurx_core::playback::DeviceCaps>,
        encoder: Encoder,
        presentation: Presentation,
        file: &plurx_core::domain::MediaFile,
        facts: Option<&DecodeFacts>,
        options: &mut TranscodeOptions,
    ) {
        use plurx_core::transcode::{
            MacosProcessingAvailability, MacosProcessingGraph, VideoCodec,
        };
        if presentation != Presentation::Vod {
            return;
        }
        let Some(caps) = caps else {
            return;
        };
        let grade = options.pipeline.output_grade();
        let profile = if grade == OutputGrade::Hdr10 {
            "main10"
        } else {
            "main"
        };
        let transfer = if grade == OutputGrade::Hdr10 {
            plurx_core::playback::Transfer::Pq
        } else {
            plurx_core::playback::Transfer::Sdr
        };
        let explicit = caps.validate_hls_hevc_sample_entries().is_ok()
            && caps
                .hls_hevc_sample_entries
                .as_ref()
                .is_some_and(|entries| entries.iter().any(|entry| entry == "hvc1"))
            && caps.transports.iter().any(|transport| transport == "hls")
            && caps.containers.iter().any(|container| container == "mp4")
            && caps.video.iter().any(|entry| {
                entry.codec == "hevc"
                    && entry
                        .profiles
                        .iter()
                        .any(|value| normalized_profile(value) == profile)
                    && entry.present.contains(&transfer)
            });
        if !explicit
            || !self.macos_hevc_output_enabled()
            || encoder != Encoder::VideoToolbox
            || options.subtitle_burn.is_some()
            || options.auto_quality_rate_profile.is_some()
            || options.effective_rate_control != EffectiveRateControl::Vbr
        {
            return;
        }
        let report = self.macos_video_report();
        let Some(context) = report.context(self.macos_video_processing_enabled()) else {
            return;
        };
        let graphs = if grade == OutputGrade::Hdr10 {
            [
                MacosProcessingGraph::HevcHdr10,
                MacosProcessingGraph::HevcHdr10Host,
            ]
        } else {
            [
                MacosProcessingGraph::HevcSdr,
                MacosProcessingGraph::HevcSdrHost,
            ]
        };
        if graphs
            .iter()
            .any(|graph| context.graph(*graph) == MacosProcessingAvailability::Available)
        {
            let Some(facts) = facts else {
                return;
            };
            let mut proposed = options.clone();
            proposed.output_codec = Some(VideoCodec::Hevc);
            if self
                .resolve_movie_plan_with_facts(
                    file,
                    &proposed,
                    encoder,
                    facts,
                    &AttemptRestrictions::none(),
                )
                .is_ok_and(|plan| encoded_client_compatible(caps, &plan, facts))
            {
                options.output_codec = Some(VideoCodec::Hevc);
            }
        }
    }
    pub async fn measured_candidate_cost(
        &self,
        candidate: &QualityCandidate,
        request: &SessionRequest,
        held_source: Option<&crate::fragment_index_cluster::SourceFence>,
    ) -> Option<crate::vodserve::retained::MeasuredCandidateCostProof> {
        let mut resolved = request.clone();
        if candidate.route == CandidateRoute::Encode {
            resolved.discard_muxed_audio();
        }
        // A proof needs the actual audio delivery. Without a resolved one it
        // is derived from the client's audio claim, and with neither no proof
        // can exist, so answer before reading the source row: a caps-v2
        // client that sends no audio sinks would otherwise pay one Authority
        // `get_file` per catalog rung for an answer that is always `None`.
        if resolved.audio_delivery.is_none() && resolved.audio_claim.is_none() {
            return None;
        }
        let file = if held_source.is_none() || resolved.audio_delivery.is_none() {
            Some(self.store.get_file(request.file_id).await.ok()??)
        } else {
            None
        };
        if resolved.audio_delivery.is_none() {
            let file = file.as_ref()?;
            let claim = resolved.audio_claim.as_ref()?;
            let selected = request.audio_index.map_or_else(
                || file.audio_streams.first(),
                |index| {
                    file.audio_streams
                        .iter()
                        .find(|stream| stream.index == index)
                },
            );
            let route = match candidate.route {
                CandidateRoute::Remux => claim.muxed_copy_route(),
                CandidateRoute::Encode => plurx_core::playback::audio::AudioRoute::EncodedVod,
                CandidateRoute::Original => return None,
            };
            resolved.audio_delivery = Some(plurx_core::playback::audio::resolve_program_audio(
                &file.audio_streams,
                &file.audio_equivalence,
                selected,
                &claim.profile(),
                route,
                request.audio_offset_ms,
            ));
        }
        let opened;
        let source = if let Some(source) = held_source {
            source
        } else {
            opened = crate::fragment_index_cluster::open_source_fence(file.as_ref()?, None)
                .await
                .ok()?;
            &opened
        };
        self.vod
            .measured_candidate_cost(candidate, &resolved, source)
    }
    pub fn note_catalog_measurements_used(
        &self,
        outputs: &[crate::vodserve::retained::MeasuredCandidateOutput],
    ) {
        self.vod.note_catalog_measurements_used(outputs);
    }
    /// Companion PUBLIC descriptor projection from the same actual resolution.
    #[allow(clippy::too_many_arguments)]
    pub async fn quality_candidates_with_measured_outputs(
        &self,
        file: &plurx_core::domain::MediaFile,
        caps: &plurx_core::playback::DeviceCaps,
        audio: Option<i64>,
        audio_offset_ms: i64,
        subtitle: Option<i64>,
        presentation: Presentation,
        retained_copy: Option<(bool, bool, bool)>,
        retained_audio: Option<&plurx_core::playback::audio::AudioDelivery>,
        retained_claim: Option<&plurx_core::playback::audio::AudioClaim>,
    ) -> ResolvedQualityCatalog {
        let snapshot = match self
            .store
            .playback_planning_snapshot(file.id, &QUALITY_PLANNING_KEYS)
            .await
        {
            Ok(Some(snapshot)) => snapshot,
            other => {
                let detail = match other {
                    Err(error) => error.to_string(),
                    _ => "no planning snapshot is stored".to_owned(),
                };
                return Self::whole_catalog_omitted(
                    file.id,
                    crate::media_pool::CatalogOmissionStage::PlanningSnapshot,
                    &detail,
                );
            }
        };
        let identities = (
            Self::plan_source_identity(file),
            Self::plan_source_identity(&snapshot.file),
        );
        if !matches!(identities, (Ok(expected), Ok(actual)) if expected == actual)
            || file.size != snapshot.file.size
            || file.mtime != snapshot.file.mtime
        {
            return Self::whole_catalog_omitted(
                file.id,
                crate::media_pool::CatalogOmissionStage::SourceChanged,
                "the file's identity, size or mtime differs from its planning snapshot",
            );
        }
        self.quality_catalog_from_snapshot_progress(
            &snapshot,
            caps,
            audio,
            audio_offset_ms,
            subtitle,
            presentation,
            retained_copy,
            retained_audio,
            retained_claim,
            None,
            None,
        )
        .await
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn quality_candidates_from_snapshot_progress(
        &self,
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
        caps: &plurx_core::playback::DeviceCaps,
        audio: Option<i64>,
        audio_offset_ms: i64,
        subtitle: Option<i64>,
        presentation: Presentation,
        retained_copy: Option<(bool, bool, bool)>,
        progress: Option<&std::sync::Mutex<Vec<QualityCandidate>>>,
        selected: Option<&QualityCandidate>,
    ) -> Vec<QualityCandidate> {
        let resolved = self
            .quality_catalog_from_snapshot_progress(
                snapshot,
                caps,
                audio,
                audio_offset_ms,
                subtitle,
                presentation,
                retained_copy,
                None,
                None,
                progress,
                selected,
            )
            .await;
        drop(resolved.measured_candidate_outputs);
        resolved.candidates
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn quality_catalog_from_snapshot_progress(
        &self,
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
        caps: &plurx_core::playback::DeviceCaps,
        audio: Option<i64>,
        audio_offset_ms: i64,
        subtitle: Option<i64>,
        presentation: Presentation,
        retained_copy: Option<(bool, bool, bool)>,
        retained_audio: Option<&plurx_core::playback::audio::AudioDelivery>,
        retained_claim: Option<&plurx_core::playback::audio::AudioClaim>,
        progress: Option<&std::sync::Mutex<Vec<QualityCandidate>>>,
        selected: Option<&QualityCandidate>,
    ) -> ResolvedQualityCatalog {
        self.quality_catalog_from_snapshot_with_probe_policy(
            snapshot,
            caps,
            audio,
            audio_offset_ms,
            subtitle,
            presentation,
            retained_copy,
            retained_audio,
            retained_claim,
            progress,
            selected,
            true,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn quality_catalog_from_snapshot_with_probe_policy(
        &self,
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
        caps: &plurx_core::playback::DeviceCaps,
        audio: Option<i64>,
        audio_offset_ms: i64,
        subtitle: Option<i64>,
        presentation: Presentation,
        retained_copy: Option<(bool, bool, bool)>,
        retained_audio: Option<&plurx_core::playback::audio::AudioDelivery>,
        retained_claim: Option<&plurx_core::playback::audio::AudioClaim>,
        progress: Option<&std::sync::Mutex<Vec<QualityCandidate>>>,
        selected: Option<&QualityCandidate>,
        source_probes_allowed: bool,
        receipt_caps: Option<&plurx_core::playback::DeviceCaps>,
    ) -> ResolvedQualityCatalog {
        crate::media_pool::note_local_catalog_resolution();
        let scan_deadline = crate::media_pool::create_stage_deadline(
            crate::media_pool::QUALITY_CATALOG_DEADLINE.min(DECODE_PLAN_PROBE_BUDGET),
        );
        #[cfg(any(target_os = "linux", test, feature = "test-support"))]
        let processed_hint_key = self.processed_hint_key(
            snapshot,
            &crate::media_pool::QualityCatalogRequest {
                file_id: snapshot.file.id,
                source_size: snapshot.file.size,
                source_mtime: snapshot.file.mtime,
                caps: caps.clone(),
                audio_index: audio,
                audio_offset_ms,
                subtitle_burn: subtitle,
                presentation,
                copy_contract: retained_copy,
                audio_claim: retained_claim.cloned(),
                audio_delivery: retained_audio.cloned(),
            },
        );
        let mut catalog_file = snapshot.file.clone();
        catalog_file.audio_offset_ms = audio_offset_ms;
        let file = &catalog_file;
        let reorder_frames = Self::vod_reorder_from_snapshot(snapshot);
        let requested_audio_index = audio;
        let audio = Self::candidate_audio_from_snapshot(snapshot, audio);
        let probe: serde_json::Value = match snapshot.probe_json.as_deref() {
            Some(encoded) => match serde_json::from_str(encoded) {
                Ok(probe) => probe,
                Err(error) => {
                    let mut omissions = crate::media_pool::CatalogOmissions::default();
                    omissions.note(
                        0,
                        false,
                        crate::media_pool::CatalogOmissionStage::SourceProbe,
                        Some(error.to_string().as_str()),
                    );
                    return Self::omitted_catalog(file.id, omissions);
                }
            },
            None => Self::catalog_plan_probe(file),
        };
        let mut source_facts = Self::quality_facts_from_probe(file, &probe);
        let audio_claim = match plurx_core::playback::audio::AudioClaim::from_caps(caps) {
            Ok(claim) => claim,
            Err(error) => {
                let mut omissions = crate::media_pool::CatalogOmissions::default();
                omissions.note(
                    0,
                    false,
                    crate::media_pool::CatalogOmissionStage::AudioClaim,
                    Some(error),
                );
                return Self::omitted_catalog(file.id, omissions);
            }
        };
        let copy_audio_claim = retained_claim.cloned().or(audio_claim);
        let audio_claim = copy_audio_claim
            .clone()
            .and_then(plurx_core::playback::audio::AudioClaim::without_muxed_copy);
        let preference = snapshot
            .settings
            .get(keys::HWACCEL)
            .map(String::as_str)
            .unwrap_or_default();
        let (requested_mode, requested_quality, _) = super::normalize_rate_control_request(
            snapshot
                .settings
                .get(keys::TRANSCODE_RATE_MODE)
                .map(String::as_str),
            snapshot
                .settings
                .get(keys::TRANSCODE_QUALITY)
                .map(String::as_str),
        );
        let rate_control = RateControlSnapshot {
            requested_mode,
            requested_quality,
            quality_rc: self.rate_control_snapshot().quality_rc,
        };
        let mut result = Vec::new();
        let strip_dovi = crate::ffmpeg::has_dovi_rpu().await;
        let (copy_decision, copy_admitted) =
            Self::catalog_copy_decision(snapshot, file, caps, strip_dovi);
        // Discovery has no retained Copy tuple. Resolve its canonical selected
        // track with the same sink/route/offset contract as session creation;
        // decide() alone still inspects the source's default audio track.
        let resolved_copy_delivery = retained_audio
            .filter(|_| retained_copy.is_some())
            .cloned()
            .or_else(|| {
                copy_audio_claim.as_ref().map(|claim| {
                    let selected = audio.map_or_else(
                        || file.audio_streams.first(),
                        |index| {
                            file.audio_streams
                                .iter()
                                .find(|stream| stream.index == index)
                        },
                    );
                    plurx_core::playback::audio::resolve_program_audio(
                        &file.audio_streams,
                        &file.audio_equivalence,
                        selected,
                        &claim.profile(),
                        claim.muxed_copy_route(),
                        audio_offset_ms,
                    )
                })
            });
        let resolved_copy_audio = resolved_copy_delivery.as_ref().map_or_else(
            || {
                crate::transcode::session_description::claimless_copy_converts_audio(
                    file,
                    &plurx_core::playback::DeviceProfile::from_caps_v2(caps),
                    audio,
                    copy_decision.transcode_audio,
                )
            },
            plurx_core::playback::audio::AudioDelivery::transcodes,
        );
        let (copy_audio, copy_dv, copy_conversion) = retained_copy.unwrap_or((
            resolved_copy_audio,
            copy_decision.preserve_dolby_vision,
            copy_decision.convert_dolby_vision,
        ));
        let copy_possible = copy_admitted
            && subtitle.is_none()
            && selected.is_none_or(|candidate| candidate.route != CandidateRoute::Encode);
        let mut selected_unavailable = None;
        let selected_copy =
            selected.is_some_and(|candidate| candidate.route == CandidateRoute::Remux);
        let copy_engine = if copy_possible {
            match crate::ffmpeg::EncodedExecutable::capture().await {
                Ok(executable) => Some(executable),
                Err(error) => {
                    if selected_copy {
                        selected_unavailable = Some(error);
                    }
                    None
                }
            }
        } else {
            None
        };
        let copy_runtime_engine = if copy_possible {
            match crate::ffmpeg::EncodedEngine::capture(None).await {
                Ok(engine) => Some(engine),
                Err(error) => {
                    if selected_copy {
                        selected_unavailable = Some(error);
                    }
                    None
                }
            }
        } else {
            None
        };
        let copy_source = match crate::fragment_index_cluster::open_source_fence(file, None).await {
            Ok(source) => Some(source),
            Err(error) => {
                if selected_copy {
                    selected_unavailable = Some(error);
                }
                None
            }
        };
        let coded_rate = source_facts
            .as_ref()
            .and_then(|facts| facts.frame_rate().value())
            .map(|rate| (rate.numerator(), rate.denominator()));
        let mut create_receipts =
            receipt_caps.map(|_| crate::media_pool::CreateReceiptMeasurements {
                audio_index: requested_audio_index,
                audio_offset_ms,
                subtitle_burn: subtitle,
                copy_contract: None,
                copy_matches_default: false,
                outputs: Vec::new(),
            });
        let mut receipt_encodes = std::collections::HashSet::new();
        if let (Some(width), Some(height)) = (
            file.width.and_then(|value| u32::try_from(value).ok()),
            file.height.and_then(|value| u32::try_from(value).ok()),
        ) {
            let compatible = copy_admitted
                && copy_source.is_some()
                && copy_engine.is_some()
                && copy_runtime_engine.is_some()
                && subtitle.is_none()
                && copy_decoder_compatible(file, caps, coded_rate);
            if compatible {
                if let (Some(caps), Some(receipts)) = (receipt_caps, create_receipts.as_mut()) {
                    let (decision, receipt_copy_admitted) =
                        Self::catalog_copy_decision(snapshot, file, caps, strip_dovi);
                    if receipt_copy_admitted && copy_decoder_compatible(file, caps, coded_rate) {
                        let fallback = (
                            copy_audio_claim
                                .as_ref()
                                .map_or(decision.transcode_audio, |_| resolved_copy_audio),
                            decision.preserve_dolby_vision,
                            decision.convert_dolby_vision,
                        );
                        let contract = (copy_audio, copy_dv, copy_conversion);
                        receipts.copy_contract = Some(contract);
                        receipts.copy_matches_default = contract == fallback;
                    }
                }
                let recipe_digest = copy_candidate_recipe_digest(
                    file,
                    audio,
                    audio_offset_ms,
                    subtitle,
                    (copy_audio, copy_dv, copy_conversion),
                    copy_source.as_ref().map(|source| source.object_version()),
                    copy_engine.as_ref().map(|engine| engine.digest.as_str()),
                    copy_runtime_engine
                        .as_ref()
                        .map(|engine| engine.digest.as_str()),
                    (width, height),
                    resolved_copy_delivery.as_ref().filter(|_| !copy_audio),
                );
                let candidate = QualityCandidate {
                    processed_dv: false,
                    id: CandidateId::for_recipe_digest(recipe_digest),
                    recipe_digest,
                    route: CandidateRoute::Remux,
                    planned_codec: None,
                    normalized_geometry: true,
                    width,
                    height,
                    target_height: height,
                    average_bps: copy_candidate_average_bps(file, resolved_copy_delivery.as_ref()),
                    peak_bps: None,
                    grade: copy_candidate_grade(file),
                    decoder_compatible: true,
                    complete_cache: false,
                    sustainable: true,
                };
                if let Some(progress) = progress {
                    progress
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(candidate.clone());
                }
                result.push(candidate);
            }
        }

        let mut source_facts_pending = false;
        if !selected_copy && source_probes_allowed {
            source_facts = match self
                .quality_catalog_source_facts(
                    file,
                    copy_source.as_ref(),
                    source_facts,
                    scan_deadline,
                )
                .await
            {
                Ok(facts) => facts,
                Err(SourceFactsPending) => {
                    source_facts_pending = true;
                    None
                }
            };
            if source_facts.is_none()
                && selected.is_some_and(|candidate| candidate.route == CandidateRoute::Encode)
            {
                selected_unavailable = Some("selected source scan evidence unavailable".to_owned());
            }
        }

        let source_height = source_facts
            .as_ref()
            .and_then(|facts| match facts.rotation_degrees()? {
                90 | 270 => {
                    let sar = facts.sample_aspect_ratio()?;
                    i64::try_from(
                        u64::from(facts.width()?).checked_mul(u64::from(sar.numerator()))?
                            / u64::from(sar.denominator()),
                    )
                    .ok()
                }
                0 | 180 => facts.height().map(i64::from),
                _ => None,
            })
            .or(file.height);
        let heights = candidate_heights(source_height);
        use crate::media_pool::CatalogOmissionStage as Omit;
        let mut omissions = crate::media_pool::CatalogOmissions::default();
        let legacy_geometry_known = source_facts.as_ref().is_some_and(|facts| {
            facts.normalization_transform_known()
                && facts.rotation_degrees() == Some(0)
                && facts
                    .sample_aspect_ratio()
                    .is_some_and(|sar| sar.numerator() == sar.denominator())
        });
        let offer_baseline = caps.reports_constrained_avc()
            && caps.video.iter().any(|entry| {
                entry.codec == "h264" && entry.accepts_h264_profile(Some("constrainedbaseline"))
            });
        for (height, hdr_requested, normalized_geometry, offer_hevc, constrained_baseline) in
            heights.into_iter().flat_map(|height| {
                [false, true].into_iter().flat_map(move |hdr| {
                    [true, false].into_iter().flat_map(move |normalized| {
                        [
                            Some((height, hdr, normalized, false, false)),
                            Some((height, hdr, normalized, true, false)),
                            (offer_baseline && !hdr && normalized)
                                .then_some((height, hdr, normalized, false, true)),
                        ]
                        .into_iter()
                        .flatten()
                    })
                })
            })
        {
            if selected.is_some_and(|candidate| {
                candidate.route != CandidateRoute::Encode
                    || i64::from(candidate.target_height) != height
                    || (candidate.grade == OutputGrade::Hdr10) != hdr_requested
                    || candidate.normalized_geometry != normalized_geometry
                    || (candidate.planned_codec.as_deref() == Some(CONSTRAINED_BASELINE_CODEC))
                        != constrained_baseline
            }) {
                continue;
            }
            if !normalized_geometry && !legacy_geometry_known {
                omissions.note(height, hdr_requested, Omit::LegacyGeometryUnknown, None);
                continue;
            }
            let (encoder, grade) = if constrained_baseline {
                (Encoder::Software, OutputGrade::Sdr)
            } else {
                match self
                    .encoder_and_grade_for_with_preference(
                        file,
                        hdr_requested,
                        height,
                        subtitle.is_some(),
                        preference,
                    )
                    .await
                {
                    Ok(resolved) => resolved,
                    Err(error) => {
                        omissions.note(
                            height,
                            hdr_requested,
                            Omit::EncoderAndGrade,
                            Some(error.as_str()),
                        );
                        #[cfg(any(test, feature = "test-support"))]
                        if normalized_geometry {
                            note_catalog_omission(height, "encoder_and_grade", &error);
                        }
                        if selected.is_some() {
                            selected_unavailable = Some(error);
                        }
                        continue;
                    }
                }
            };
            if hdr_requested && grade != OutputGrade::Hdr10 {
                omissions.note(height, hdr_requested, Omit::HdrGradeUnavailable, None);
                continue;
            }
            // A selected subtitle no graph can draw has no candidate at all;
            // looking one up without the burn would offer the picture without
            // the subtitle the viewer chose, so the selection says why instead.
            let subtitle_burn = match subtitle {
                Some(subtitle_index) => match file
                    .subtitle_streams
                    .get(subtitle_index as usize)
                    .map(|stream| transcode::SubtitleBurn::for_codec(subtitle_index, &stream.codec))
                {
                    Some(Ok(burn)) => Some(burn),
                    Some(Err(refusal)) => {
                        omissions.note(
                            height,
                            hdr_requested,
                            Omit::SubtitleBurn,
                            Some(refusal.to_string().as_str()),
                        );
                        if selected.is_some() {
                            selected_unavailable = Some(refusal.to_string());
                        }
                        continue;
                    }
                    None => {
                        omissions.note(
                            height,
                            hdr_requested,
                            Omit::SubtitleBurn,
                            Some("the selected subtitle stream is missing"),
                        );
                        if selected.is_some() {
                            selected_unavailable =
                                Some(format!("subtitle stream {subtitle_index} is missing"));
                        }
                        continue;
                    }
                },
                None => None,
            };
            let mut options = self.live_lookup_options(
                rate_control,
                encoder,
                file,
                height,
                0.0,
                audio,
                subtitle_burn,
                None,
                grade,
            );
            options.normalized_geometry = normalized_geometry;
            options = match self.candidate_audio_options(
                file,
                audio_claim.as_ref(),
                retained_audio,
                presentation,
                options,
            ) {
                Ok(options) => options,
                Err(error) => {
                    omissions.note(
                        height,
                        hdr_requested,
                        Omit::AudioOptions,
                        Some(error.as_str()),
                    );
                    #[cfg(any(test, feature = "test-support"))]
                    if normalized_geometry {
                        note_catalog_omission(height, "audio_options", &error);
                    }
                    continue;
                }
            };
            if constrained_baseline {
                Self::apply_constrained_baseline_options(&mut options);
            } else if normalized_geometry && grade == OutputGrade::Sdr && height == 1440 {
                let profile = transcode::AutoQualityRateProfile::H264Sdr1440P30V1;
                options.auto_quality_rate_profile = Some(profile);
                options.video_bitrate_kbps = profile.video_bitrate_kbps();
                options.effective_rate_control = EffectiveRateControl::Vbr;
            }
            if offer_hevc {
                self.negotiate_macos_output_codec(
                    Some(caps),
                    encoder,
                    presentation,
                    file,
                    source_facts.as_ref(),
                    &mut options,
                );
                if options.output_codec != Some(transcode::VideoCodec::Hevc) {
                    omissions.note(height, hdr_requested, Omit::HevcNotNegotiated, None);
                    continue;
                }
            }
            let Some(facts) = source_facts.as_ref() else {
                omissions.note(
                    height,
                    hdr_requested,
                    Omit::SourceFacts,
                    source_facts_pending.then_some("not known by the catalog deadline"),
                );
                #[cfg(any(test, feature = "test-support"))]
                if normalized_geometry {
                    note_catalog_omission(height, "facts", "source facts unavailable");
                }
                continue;
            };
            let plan = match self.resolve_movie_plan_with_facts(
                file,
                &options,
                encoder,
                facts,
                &AttemptRestrictions::none(),
            ) {
                Ok(plan) => plan,
                Err(error) => {
                    omissions.note(height, hdr_requested, Omit::MoviePlan, Some(error.as_str()));
                    #[cfg(any(test, feature = "test-support"))]
                    if normalized_geometry {
                        note_catalog_omission(height, "resolve_movie_plan_with_facts", &error);
                    }
                    continue;
                }
            };
            let contract = plan.output_contract();
            let (Some(width), Some(height_px)) =
                (contract.effective_width(), contract.effective_height())
            else {
                omissions.note(height, hdr_requested, Omit::OutputContract, None);
                #[cfg(any(test, feature = "test-support"))]
                if normalized_geometry {
                    note_catalog_omission(
                        height,
                        "output_contract",
                        "effective dimensions unavailable",
                    );
                }
                continue;
            };
            if height == 1440 && height_px <= 1080 {
                omissions.note(height, hdr_requested, Omit::Collapsed1440, None);
                continue;
            }
            if !offer_hevc && encoder == Encoder::VideoToolbox && contract.output_codec() == "hevc"
            {
                omissions.note(height, hdr_requested, Omit::VideoToolboxHevc, None);
                continue;
            }
            let decoder_compatible = encoded_client_compatible(caps, &plan, facts);
            if constrained_baseline
                && (!decoder_compatible
                    || result.iter().any(|candidate| {
                        candidate.target_height == height as u32
                            && candidate.normalized_geometry
                            && candidate.planned_codec.as_deref() == Some("h264")
                            && candidate.grade == grade
                            && candidate.decoder_compatible
                    }))
            {
                // A rung ordinary H.264 already covers is not an omission.
                if !decoder_compatible {
                    omissions.note(height, hdr_requested, Omit::BaselineNotDecodable, None);
                }
                continue;
            }
            let reorder_frames = reorder_frames && !constrained_baseline;
            let recipe_digest =
                match self.candidate_recipe_digest(&plan, presentation, reorder_frames) {
                    Ok(digest) => digest,
                    Err(error) => {
                        omissions.note(
                            height,
                            hdr_requested,
                            Omit::RecipeDigest,
                            Some(error.as_str()),
                        );
                        #[cfg(any(test, feature = "test-support"))]
                        if normalized_geometry {
                            note_catalog_omission(height, "candidate_recipe_digest", &error);
                        }
                        if selected.is_some() {
                            selected_unavailable = Some(error);
                        }
                        continue;
                    }
                };
            let complete_cache = match presentation {
                Presentation::Live => self.verified_cache_hit(&plan).await,
                Presentation::Vod => {
                    self.candidate_complete_vod_cache(
                        file.id,
                        &plan,
                        copy_source.as_ref().map(|source| source.object_version()),
                        reorder_frames,
                    )
                    .await
                }
            };
            // An unnormalized route is offered only when its exact legacy
            // bytes already exist and passed the same integrity/source checks.
            if !normalized_geometry && !complete_cache {
                omissions.note(height, hdr_requested, Omit::UnnormalizedUncached, None);
                continue;
            }
            let sustainable = self
                .candidate_production_proof(recipe_digest)
                .is_some_and(|speed| speed >= 1150);
            let audio_budget = if file.audio_streams.is_empty() {
                0
            } else {
                plan.options().audio_bitrate_kbps
            };
            let average_bps =
                (u64::from(plan.options().video_bitrate_kbps) + u64::from(audio_budget)) * 1000;
            let peak_bps =
                plurx_core::transcode::vbv_maxrate_bps(plan.options().video_bitrate_kbps)
                    + u64::from(audio_budget) * 1000;
            let candidate = QualityCandidate {
                processed_dv: false,
                id: CandidateId::for_recipe_digest(recipe_digest),
                recipe_digest,
                route: CandidateRoute::Encode,
                planned_codec: Some(if constrained_baseline {
                    CONSTRAINED_BASELINE_CODEC.to_owned()
                } else {
                    contract.output_codec().to_owned()
                }),
                normalized_geometry,
                width,
                height: height_px,
                target_height: height as u32,
                average_bps: Some(average_bps),
                peak_bps: Some(peak_bps),
                grade,
                decoder_compatible,
                complete_cache,
                sustainable,
            };
            if receipt_caps.is_some_and(|caps| encoded_client_compatible(caps, &plan, facts)) {
                receipt_encodes.insert(candidate.recipe_digest);
            }
            if let Some(progress) = progress {
                progress
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(candidate.clone());
            }
            result.push(candidate);
        }
        // The catalog can expose a complete retained measurement, but its
        // serialized numbers never carry authority. Dispatch still resolves
        // the actual recipe and reacquires an exact private artifact.
        let mut measured_candidate_outputs = Vec::new();
        for candidate in &mut result {
            let receipt_encode = receipt_encodes.contains(&candidate.recipe_digest);
            // The response decoder snapshot can project extra transfers,
            // such as mapping a Dolby Vision constraint to PQ. Its eligible
            // row can carry a receipt without becoming playable in discovery.
            let response_candidate =
                (receipt_encode && !candidate.decoder_compatible).then(|| QualityCandidate {
                    decoder_compatible: true,
                    ..candidate.clone()
                });
            let measured_candidate = response_candidate.as_ref().unwrap_or(candidate);
            let kind = match candidate.route {
                CandidateRoute::Remux => SessionKind::Copy {
                    aac: copy_audio,
                    preserve_dolby_vision: copy_dv,
                    convert_dolby_vision: copy_conversion,
                    dual_layer_as_copied: false,
                },
                CandidateRoute::Encode => SessionKind::Transcode {
                    height: i64::from(candidate.target_height),
                },
                CandidateRoute::Original => continue,
            };
            let claim = if candidate.route == CandidateRoute::Remux {
                &copy_audio_claim
            } else {
                &audio_claim
            };
            let retained_audio = retained_audio.filter(|audio| {
                candidate.route == CandidateRoute::Remux || audio.muxed_fmp4_copy_codec().is_none()
            });
            let request = SessionRequest {
                // A catalog ask does not say the palette choice. A session
                // with the other one never takes the output measured here.
                subtitle_burn_pq: false,
                split_audio: false,
                vod_copy_layout: None,
                rolling_hls_layout: None,
                source_telemetry: None,
                speaker_atmos_source: None,
                dv_processing_destination: None,
                retain_output: None,
                dv_refit_digest: None,
                continuous_media: None,
                vod_only: false,
                passive_vod: false,
                finite_bitrate_limit_bps: None,
                // This request probes a row while its catalog is still being
                // built; it is not the dispatch request retaining that catalog.
                quality_catalog: None,
                accepted_processed_ask: None,
                hdr10plus_known_peak: false,
                candidate_context: Some(Box::new(Self::candidate_context(candidate))),
                file_id: file.id,
                playback_id: String::new(),
                request_id: None,
                control_sequence: None,
                automatic: true,
                previous_session_id: None,
                reopen_reason: None,
                kind,
                start_seconds: 0.0,
                audio_index: audio,
                audio_delivery: retained_audio.cloned().or_else(|| {
                    claim.as_ref().map(|claim| {
                        let selected = audio.map_or_else(
                            || file.audio_streams.first(),
                            |index| {
                                file.audio_streams
                                    .iter()
                                    .find(|stream| stream.index == index)
                            },
                        );
                        let route = match candidate.route {
                            CandidateRoute::Remux => claim.muxed_copy_route(),
                            _ => plurx_core::playback::audio::AudioRoute::EncodedVod,
                        };
                        plurx_core::playback::audio::resolve_program_audio(
                            &file.audio_streams,
                            &file.audio_equivalence,
                            selected,
                            &claim.profile(),
                            route,
                            audio_offset_ms,
                        )
                    })
                }),
                audio_claim: claim.clone(),
                subtitle_burn: subtitle,
                audio_offset_ms,
                hdr10: candidate.grade == OutputGrade::Hdr10,
                presentation,
                block_budget_secs: None,
                transport: None,
            };
            let proof = if let Some((source, receipts)) = copy_source
                .as_ref()
                .zip(create_receipts.as_mut())
                .filter(|(_, receipts)| {
                    candidate.route == CandidateRoute::Remux && receipts.copy_contract.is_some()
                }) {
                let (proof, outputs) =
                    self.vod
                        .catalog_remux_costs(measured_candidate, &request, source);
                receipts.outputs.extend(outputs);
                proof
            } else if let Some(source) = copy_source.as_ref() {
                self.measured_candidate_cost(measured_candidate, &request, Some(source))
                    .await
            } else {
                None
            };
            if let Some(proof) = proof {
                let measured = proof.public_descriptor();
                if let Some((receipts, audio)) = create_receipts
                    .as_mut()
                    .zip(request.audio_delivery.as_ref())
                    .filter(|_| receipt_encode)
                {
                    // The encoded recipe digest already includes the resolved
                    // audio plan. The response still matches the artifact's
                    // independently attested byte identity.
                    receipts
                        .outputs
                        .push(crate::vodserve::retained::CatalogMeasuredOutput {
                            audio_identity: audio.byte_identity(),
                            canonical_audio: true,
                            output: measured.clone(),
                        });
                }
                if !candidate.decoder_compatible {
                    continue;
                }
                candidate.average_bps = Some(measured.average_bps);
                candidate.peak_bps = Some(measured.peak_bps);
                candidate.complete_cache = true;
                if let Some(progress) = progress {
                    let mut progress = progress
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(emitted) = progress.iter_mut().find(|emitted| {
                        emitted.id == candidate.id
                            && emitted.recipe_digest == candidate.recipe_digest
                    }) {
                        *emitted = candidate.clone();
                    }
                }
                if measured_candidate_outputs.len() < 64 {
                    measured_candidate_outputs.push(measured);
                }
            }
        }
        #[cfg(any(target_os = "linux", test, feature = "test-support"))]
        if let Some(key) = processed_hint_key {
            let hints = self
                .processed_candidate_hints
                .project(key, &self.candidate_production_proofs);
            if !hints.is_empty() {
                // Reserve the bounded worker projection's prefix for known
                // processed identities. Stale descriptions cannot be Auto
                // fallback, but remain available for explicit requalification.
                if let Some(progress) = progress {
                    let mut progress = progress
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    progress.retain(|row| !hints.iter().any(|hint| row.id == hint.id));
                    progress.splice(0..0, hints.iter().cloned());
                }
                result.splice(0..0, hints);
            }
        }
        Self::log_catalog_omissions(
            file.id,
            result.len(),
            &omissions,
            selected_unavailable.as_deref(),
        );
        ResolvedQualityCatalog {
            selected_unavailable,
            candidates: result,
            measured_candidate_outputs,
            create_receipts,
            omissions: omissions.omissions,
            source_facts_pending,
        }
    }

    /// An empty catalog that says why, for a refusal before the rung loop.
    /// A catalog that could not be resolved at all, for one named reason.
    fn whole_catalog_omitted(
        file_id: i64,
        stage: crate::media_pool::CatalogOmissionStage,
        detail: &str,
    ) -> ResolvedQualityCatalog {
        let mut omissions = crate::media_pool::CatalogOmissions::default();
        omissions.note(0, false, stage, Some(detail));
        Self::omitted_catalog(file_id, omissions)
    }

    fn omitted_catalog(
        file_id: i64,
        omissions: crate::media_pool::CatalogOmissions,
    ) -> ResolvedQualityCatalog {
        Self::log_catalog_omissions(file_id, 0, &omissions, None);
        ResolvedQualityCatalog {
            selected_unavailable: None,
            candidates: Vec::new(),
            measured_candidate_outputs: Vec::new(),
            create_receipts: None,
            omissions: omissions.omissions,
            source_facts_pending: false,
        }
    }

    /// A catalog that offers nothing is what a viewer meets as
    /// `candidate_encode_route_unavailable`; its rungs' reasons, free text
    /// included, belong in this node's log at WARN. Otherwise they are routine.
    fn log_catalog_omissions(
        file_id: i64,
        candidates: usize,
        omissions: &crate::media_pool::CatalogOmissions,
        selected_unavailable: Option<&str>,
    ) {
        let summary = crate::media_pool::catalog_omission_summary(&omissions.omissions);
        if candidates == 0 {
            tracing::warn!(target: "plurxd::transcode", file_id, omissions = %summary,
                details = ?omissions.details, selected_unavailable,
                "quality catalog resolved no candidates");
        } else {
            tracing::debug!(target: "plurxd::transcode", file_id, candidates, omissions = %summary,
                details = ?omissions.details, "quality catalog omitted rungs");
        }
    }

    pub fn candidate_audio_from_snapshot(
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
        audio: Option<i64>,
    ) -> Option<i64> {
        let mut prefs = plurx_core::tracks::LangPrefs::default();
        if let Some(value) = snapshot
            .settings
            .get(keys::AUDIO_LANG)
            .filter(|value| !value.trim().is_empty())
        {
            prefs.audio_lang = value.trim().to_owned();
        }
        if let Some(value) = snapshot
            .settings
            .get(keys::SUB_LANG)
            .filter(|value| !value.trim().is_empty())
        {
            prefs.sub_lang = value.trim().to_owned();
        }
        if let Some(value) = snapshot.settings.get(keys::SUB_MODE) {
            prefs.sub_mode = plurx_core::tracks::SubMode::parse(value.trim());
        }
        Self::select_tracks_with_prefs(&snapshot.file, audio, None, &prefs, false).audio_index
    }

    pub async fn candidate_audio_index(
        &self,
        file: &plurx_core::domain::MediaFile,
        audio: Option<i64>,
    ) -> Option<i64> {
        self.select_tracks(file, audio, None, false)
            .await
            .audio_index
    }

    pub async fn quality_display_aspect(
        &self,
        file: &plurx_core::domain::MediaFile,
    ) -> Option<plurx_core::playback::geometry::DisplayAspect> {
        let facts = self.quality_source_facts(file).await?;
        facts
            .normalization_transform_known()
            .then(|| facts.displayed_aspect())
            .flatten()
    }

    /// Missing HEVC scan metadata can change the execution graph after a
    /// bounded binary refinement. Advertise that same graph, never a legacy
    /// CPU recipe that a later successful probe would silently replace.
    async fn quality_catalog_source_facts(
        &self,
        file: &plurx_core::domain::MediaFile,
        source: Option<&crate::fragment_index_cluster::SourceFence>,
        stored: Option<DecodeFacts>,
        deadline: tokio::time::Instant,
    ) -> Result<Option<DecodeFacts>, SourceFactsPending> {
        let Some(facts) = stored else {
            return Ok(None);
        };
        if facts.codec() != Some("hevc")
            || facts.scan_type() != plurx_core::domain::ScanType::Unknown
            || facts.field_order().is_some_and(|order| order != "unknown")
        {
            return Ok(Some(facts));
        }
        let Some(probe) = tokio::time::timeout_at(deadline, self.decode_probe_identity.settled())
            .await
            .map_err(|_| SourceFactsPending)?
        else {
            return Ok(Some(facts));
        };
        let Some(source) = source else {
            return Ok(None);
        };
        let Ok(catalog) = DecodeCatalogMetadata::from_media_file(file) else {
            return Ok(None);
        };
        let key = SourceScanKey::new(file, source, &catalog);
        if let Some(running) = self.source_scans.running(&key) {
            return running.verdict_by(deadline).await;
        }
        // Reopen against the already held object version and scanner identity;
        // this demuxer then owns an independent offset lane.
        let Ok(source) = source.reopen(file).await else {
            return Ok(None);
        };
        let Ok(handle) = source.handle.try_clone().map(Arc::new) else {
            return Ok(None);
        };
        let scan = SourceScan {
            decode_facts: Arc::clone(&self.decode_facts),
            store: Arc::clone(&self.store),
            probe: probe.clone(),
            fact_source: self.hooks.get().decode_fact_source(
                BoundPlanCaller::Vod
                    .decode_fact_source(handle, Arc::new(tokio::sync::Semaphore::new(1))),
            ),
            source,
            catalog,
            file_id: file.id,
            size: file.size,
            mtime: file.mtime,
        };
        // A job's reads end with the job that was admitted for them, so its
        // check stays inside the caller.
        if crate::background_jobs::source_budget().is_some()
            || plurx_core::process::bounded::original_keeper().is_some()
        {
            return scan
                .run(deadline.saturating_duration_since(tokio::time::Instant::now()))
                .await;
        }
        self.source_scans
            .start(key, scan.run(self.source_scans.budget))
            .verdict_by(deadline)
            .await
    }

    pub async fn quality_source_facts(
        &self,
        file: &plurx_core::domain::MediaFile,
    ) -> Option<DecodeFacts> {
        let probe: serde_json::Value =
            serde_json::from_str(&self.store.get_file_probe_json(file.id).await.ok()??).ok()?;
        Self::quality_facts_from_probe(file, &probe)
    }

    pub fn quality_facts_from_snapshot(
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
    ) -> Option<DecodeFacts> {
        let probe = snapshot
            .probe_json
            .as_deref()
            .and_then(|encoded| serde_json::from_str(encoded).ok())
            .unwrap_or_else(|| Self::catalog_plan_probe(&snapshot.file));
        Self::quality_facts_from_probe(&snapshot.file, &probe)
    }

    pub(crate) fn quality_facts_from_probe(
        file: &plurx_core::domain::MediaFile,
        probe: &serde_json::Value,
    ) -> Option<DecodeFacts> {
        let index = crate::decode_facts::absolute_video_ordinal(probe, 0)?;
        let catalog = DecodeCatalogMetadata::from_media_file(file).ok()?;
        crate::decode_facts::legacy_ordinal_facts(
            probe,
            Self::plan_source_identity(file).ok()?,
            index,
            Some(&catalog),
        )
        .ok()
    }

    #[cfg(test)]
    pub(crate) async fn restore_candidate_context(
        &self,
        envelope: &mut crate::media_sessions::RemoteStartRequest,
    ) -> Result<(), CandidateRestoreError> {
        self.restore_candidate_context_with_deadline(
            envelope,
            crate::media_pool::create_stage_deadline(Duration::from_secs(2)),
            None,
        )
        .await
    }

    /// Ingress and takeover retain their original deadline even before the
    /// startup-budget task-local scope is installed. Compatibility tests can
    /// still use the existing bounded wrapper above.
    ///
    /// `plan` is a remote owner's plan at the ingress's binding (D3b,
    /// `start_plan::owner_plan`): the restore checks the candidate against
    /// it instead of reading the source and settings again. Takeover and
    /// resurrection pass `None` and read, as before.
    pub async fn restore_candidate_context_with_deadline(
        &self,
        envelope: &mut crate::media_sessions::RemoteStartRequest,
        deadline: tokio::time::Instant,
        plan: Option<&crate::transcode::start_plan::StartPlan>,
    ) -> Result<(), CandidateRestoreError> {
        let Some(id) = envelope.candidate_id else {
            if envelope
                .request
                .continuous_media
                .as_ref()
                .is_some_and(|media| media.autonomous_companion.is_some())
            {
                return Err(CandidateRestoreError::Incompatible(
                    "autonomous family primary catalog identity missing".to_owned(),
                ));
            }
            return Ok(());
        };
        let catalog = envelope.candidate_catalog.as_ref().ok_or_else(|| {
            CandidateRestoreError::Incompatible("candidate canonical evidence missing".to_owned())
        })?;
        let restore_deadline = deadline.min(crate::media_pool::create_stage_deadline(
            Duration::from_secs(2),
        ));
        let context = self
            .restore_catalog_context_planned(
                &envelope.request,
                catalog,
                id,
                envelope.source_size,
                envelope.source_mtime,
                envelope.decoder_caps.as_ref(),
                restore_deadline,
                plan,
            )
            .await?;
        let companion_context = match envelope
            .request
            .continuous_media
            .as_ref()
            .and_then(|media| media.autonomous_companion)
        {
            Some(companion_id) => Some(Box::new(
                self.restore_continuous_companion_context(
                    &envelope.request,
                    &context,
                    companion_id,
                    restore_deadline,
                )
                .await?,
            )),
            None => None,
        };
        if let Some(media) = envelope.request.continuous_media.as_mut() {
            media.companion_context = companion_context;
        }
        envelope.request.candidate_context = Some(Box::new(context));
        Ok(())
    }

    /// An autonomous continuous family re-derives its one companion rung from
    /// the primary's held planning snapshot and canonical caps, scoped to the
    /// exact companion recipe the owner bound. Persistence alone grants nothing.
    async fn restore_continuous_companion_context(
        &self,
        request: &SessionRequest,
        primary: &CandidateExecutionContext,
        companion_id: CandidateId,
        deadline: tokio::time::Instant,
    ) -> Result<ContinuousCompanionContext, CandidateRestoreError> {
        let incompatible = |message: &str| CandidateRestoreError::Incompatible(message.to_owned());
        let selected_companion = request
            .continuous_media
            .as_ref()
            .and_then(|media| media.companion_catalog.as_deref())
            .filter(|row| row.id == companion_id && row.identity_matches())
            .ok_or_else(|| incompatible("continuous companion canonical evidence missing"))?;
        let (Some(planning), Some(canonical_caps)) = (
            primary.planning_snapshot.as_ref(),
            primary.canonical_caps.as_ref(),
        ) else {
            return Err(incompatible(
                "continuous companion planning evidence missing",
            ));
        };
        let retained_copy = match request.kind {
            SessionKind::Copy {
                aac,
                preserve_dolby_vision,
                convert_dolby_vision,
                ..
            } => Some((aac, preserve_dolby_vision, convert_dolby_vision)),
            SessionKind::Transcode { .. } => None,
        };
        let resolved = tokio::time::timeout_at(
            deadline,
            self.quality_catalog_from_snapshot_progress(
                planning,
                canonical_caps,
                request.audio_index,
                request.audio_offset_ms,
                request.subtitle_burn,
                request.presentation,
                retained_copy,
                request.audio_delivery.as_ref(),
                request.audio_claim.as_ref(),
                None,
                Some(selected_companion),
            ),
        )
        .await
        .map_err(|_| CandidateRestoreError::Unavailable("candidate restoration deadline".into()))?;
        if let Some(error) = resolved.selected_unavailable {
            return Err(CandidateRestoreError::Unavailable(error));
        }
        let companion = resolved
            .candidates
            .iter()
            .find(|row| {
                row.id == companion_id
                    && row.id != primary.candidate_id
                    && row.decoder_compatible
                    && row.route == CandidateRoute::Encode
                    && row.normalized_geometry
                    && row.grade == OutputGrade::Sdr
                    && row.recipe_digest == selected_companion.recipe_digest
                    && row.target_height != primary.selected_candidate.target_height
            })
            .ok_or_else(|| incompatible("autonomous companion recipe or decoder changed"))?;
        let mut context = Self::candidate_context(companion);
        context.bind_canonical_caps(canonical_caps.clone());
        context.planning_binding = primary.planning_binding.clone();
        context.planning_snapshot = Some(Arc::clone(planning));
        Ok(ContinuousCompanionContext {
            height: i64::from(companion.target_height),
            candidate: context,
        })
    }

    /// Worker envelopes and claimed background intents re-enter the same
    /// catalog authority. Neither persistence nor an id alone grants dispatch.
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn restore_catalog_context(
        &self,
        request: &SessionRequest,
        catalog: &crate::media_sessions::CandidateCatalogContext,
        id: CandidateId,
        source_size: i64,
        source_mtime: i64,
        decoder: Option<&crate::playback_control::DecoderCapsSnapshot>,
        deadline: tokio::time::Instant,
    ) -> Result<CandidateExecutionContext, CandidateRestoreError> {
        self.restore_catalog_context_planned(
            request,
            catalog,
            id,
            source_size,
            source_mtime,
            decoder,
            deadline,
            None,
        )
        .await
    }

    /// [`Self::restore_catalog_context`] against a remote owner's plan at
    /// the ingress's binding (D3b) instead of a second source read.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn restore_catalog_context_planned(
        &self,
        request: &SessionRequest,
        catalog: &crate::media_sessions::CandidateCatalogContext,
        id: CandidateId,
        source_size: i64,
        source_mtime: i64,
        decoder: Option<&crate::playback_control::DecoderCapsSnapshot>,
        deadline: tokio::time::Instant,
        plan: Option<&crate::transcode::start_plan::StartPlan>,
    ) -> Result<CandidateExecutionContext, CandidateRestoreError> {
        if catalog.candidate.processed_dv {
            return Err(CandidateRestoreError::Unavailable(
                "processed candidate requires fresh admitted owner qualification".into(),
            ));
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(CandidateRestoreError::Unavailable(
                "candidate restoration deadline".into(),
            ));
        }
        tokio::time::timeout_at(deadline, async {
            let mut query = catalog
                .validated_catalog_query(request, source_size, source_mtime)
                .ok_or_else(|| {
                    CandidateRestoreError::Incompatible(
                        "candidate catalog provenance changed".into(),
                    )
                })?;
            let retained_copy = query.copy_contract;
            if let Some(decoder) = decoder {
                query.caps.video = decoder.device_caps().video;
                query
                    .validate()
                    .map_err(|error| CandidateRestoreError::Incompatible(format!("{error:?}")))?;
            }
            let planning = match plan.filter(|plan| plan.snapshot.file.id == request.file_id) {
                Some(plan) => Arc::clone(&plan.snapshot),
                None => Arc::new(
                    self.store
                        .playback_planning_snapshot(request.file_id, &QUALITY_PLANNING_KEYS)
                        .await
                        .map_err(|error| CandidateRestoreError::Unavailable(error.to_string()))?
                        .ok_or_else(|| {
                            CandidateRestoreError::Incompatible(
                                "candidate source missing".to_owned(),
                            )
                        })?,
                ),
            };
            if catalog.binding != crate::media_pool::PlanningBinding::from_snapshot(&planning) {
                return Err(CandidateRestoreError::Incompatible(
                    "candidate source or settings changed".to_owned(),
                ));
            }
            let file = &planning.file;
            if file.size != source_size || file.mtime != source_mtime {
                return Err(CandidateRestoreError::Incompatible(
                    "candidate source changed".to_owned(),
                ));
            }
            let canonical_caps = query.caps.clone();
            // An issued split dropped the muxed copy its request also offered,
            // but the selected Copy was identified with it. Find it again
            // under the claim it was discovered with.
            let (retained_audio, retained_claim) =
                if matches!(request.kind, SessionKind::Copy { .. })
                    && query.offered_muxed_copy_beyond(request)
                {
                    (None, query.audio_claim.clone())
                } else {
                    (request.audio_delivery.as_ref(), request.audio_claim.clone())
                };
            let selected = &catalog.candidate;
            if selected.id != id || !selected.identity_matches() {
                return Err(CandidateRestoreError::Incompatible(
                    "candidate descriptor identity mismatch".to_owned(),
                ));
            }
            match request.kind {
                SessionKind::Transcode { height }
                    if selected.route == CandidateRoute::Encode
                        && height == i64::from(selected.target_height)
                        && request.hdr10 == (selected.grade == OutputGrade::Hdr10) => {}
                SessionKind::Copy { .. } if selected.route == CandidateRoute::Remux => {}
                _ => {
                    return Err(CandidateRestoreError::Incompatible(
                        "candidate delivery mismatch".into(),
                    ))
                }
            }
            let candidates = self
                .quality_catalog_from_snapshot_progress(
                    &planning,
                    &canonical_caps,
                    request.audio_index,
                    request.audio_offset_ms,
                    request.subtitle_burn,
                    request.presentation,
                    retained_copy,
                    retained_audio,
                    retained_claim.as_ref(),
                    None,
                    Some(selected),
                )
                .await;
            if let Some(error) = candidates.selected_unavailable {
                return Err(CandidateRestoreError::Unavailable(error));
            }
            let candidate = candidates
                .candidates
                .iter()
                .find(|candidate| {
                    candidate.id == id
                        && candidate.decoder_compatible
                        && candidate.recipe_digest == selected.recipe_digest
                        && candidate.processed_dv == selected.processed_dv
                        && candidate.route == selected.route
                        && candidate.grade == selected.grade
                        && candidate.width == selected.width
                        && candidate.height == selected.height
                        && candidate.target_height == selected.target_height
                        && candidate.normalized_geometry == selected.normalized_geometry
                })
                .ok_or_else(|| {
                    CandidateRestoreError::Incompatible(
                        "candidate recipe or worker changed".to_owned(),
                    )
                })?;
            match request.kind {
                SessionKind::Transcode { height }
                    if candidate.route == CandidateRoute::Encode
                        && height == i64::from(candidate.target_height)
                        && request.hdr10 == (candidate.grade == OutputGrade::Hdr10) => {}
                SessionKind::Copy { .. } if candidate.route != CandidateRoute::Encode => {}
                _ => {
                    return Err(CandidateRestoreError::Incompatible(
                        "candidate delivery mismatch".to_owned(),
                    ))
                }
            }
            let mut context = Self::candidate_context(candidate);
            context.catalog_query = Some(query);
            context.bind_canonical_caps(canonical_caps);
            context.planning_binding =
                Some(crate::media_pool::PlanningBinding::from_snapshot(&planning));
            context.planning_snapshot = Some(planning);
            Ok(context)
        })
        .await
        .map_err(|_| CandidateRestoreError::Unavailable("candidate restoration deadline".into()))?
    }

    pub(super) fn candidate_audio_options(
        &self,
        file: &plurx_core::domain::MediaFile,
        claim: Option<&plurx_core::playback::audio::AudioClaim>,
        retained: Option<&plurx_core::playback::audio::AudioDelivery>,
        presentation: Presentation,
        options: TranscodeOptions,
    ) -> Result<TranscodeOptions, String> {
        let retained = retained.filter(|audio| audio.muxed_fmp4_copy_codec().is_none());
        if presentation == Presentation::Vod {
            Self::encoded_audio_options(file, options.audio_index, claim, retained, options)
        } else {
            Ok(self.rolling_start_audio_options(file, options, claim, retained))
        }
    }

    /// Bind only a current ordinary eligible row to the validated restored
    /// context. Costs/cache availability are advisory; recipe/source/owner are
    /// exact. Failure leaves the context unchanged and forbids fresh reuse.
    pub(crate) fn bind_prepared_candidate_owner(
        context: &mut CandidateExecutionContext,
        reserved_owner: &str,
        eligible: Option<&crate::media_pool::WorkerQualityCandidate>,
    ) -> bool {
        let Some(entry) = eligible else {
            return false;
        };
        let selected = &context.selected_candidate;
        let actual = &entry.candidate;
        if reserved_owner.is_empty()
            || entry.node_id != reserved_owner
            || !entry.dispatch_supported
            || entry.partial
            || !actual.decoder_compatible
            || !actual.identity_matches()
            || context.planning_binding.is_none()
            || context.planning_binding != entry.binding
            || context
                .owner_node_id
                .as_ref()
                .is_some_and(|current| current != &entry.node_id)
            || context.candidate_id != actual.id
            || context.recipe_digest != actual.recipe_digest
            || selected.id != actual.id
            || selected.recipe_digest != actual.recipe_digest
            || selected.route != actual.route
            || selected.planned_codec != actual.planned_codec
            || selected.processed_dv != actual.processed_dv
            || selected.grade != actual.grade
            || selected.width != actual.width
            || selected.height != actual.height
            || selected.target_height != actual.target_height
            || selected.normalized_geometry != actual.normalized_geometry
        {
            return false;
        }
        context.owner_node_id = Some(entry.node_id.clone());
        true
    }

    /// Read only the catalog row restored and bound by this server. Wire echo
    /// never supplies this private execution context or changes its digest.
    pub(super) fn selected_output_codec(
        context: Option<&CandidateExecutionContext>,
        encoder: Encoder,
    ) -> Option<transcode::VideoCodec> {
        context.and_then(|context| {
            (context.selected_candidate.planned_codec.as_deref() == Some("hevc")
                && encoder == Encoder::VideoToolbox)
                .then_some(transcode::VideoCodec::Hevc)
        })
    }

    pub(in crate::transcode) fn selected_constrained_baseline(
        context: Option<&CandidateExecutionContext>,
    ) -> bool {
        context.is_some_and(CandidateExecutionContext::uses_constrained_baseline)
    }

    pub(in crate::transcode) fn apply_constrained_baseline_options(options: &mut TranscodeOptions) {
        options.normalized_geometry = true;
        options.video_sample_envelope = transcode::VideoSampleEnvelope::AvcConstrainedBaseline;
        options.auto_quality_rate_profile = None;
        options.effective_rate_control = transcode::EffectiveRateControl::Vbr;
    }

    pub fn candidate_context(candidate: &QualityCandidate) -> CandidateExecutionContext {
        CandidateExecutionContext {
            required_fel_qualification: None,
            catalog_query: None,
            display_target: None,
            display_target_note: None,
            dv_row_facts: None,
            ordinary_request: None,
            retained_output: None,
            canonical_caps: None,
            selected_candidate: candidate.clone(),
            planning_binding: None,
            planning_snapshot: None,
            owner_node_id: None,
            candidate_id: candidate.id,
            recipe_digest: candidate.recipe_digest,
            normalized_geometry: candidate.normalized_geometry,
            grade: candidate.grade,
            profile: (candidate.normalized_geometry
                && candidate.grade == OutputGrade::Sdr
                && candidate.target_height == 1440)
                .then_some(transcode::AutoQualityRateProfile::H264Sdr1440P30V1),
        }
    }

    #[cfg(feature = "test-support")]
    pub fn vod_reorder_from_snapshot_for_test(
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
    ) -> bool {
        Self::vod_reorder_from_snapshot(snapshot)
    }

    /// Main's saved operator choice, read only from the held atomic query.
    pub(crate) fn vod_reorder_from_snapshot(
        snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
    ) -> bool {
        plurxd_media::planning::vod_reorder_from_snapshot(snapshot)
    }
}

#[cfg(any(target_os = "linux", test, feature = "test-support"))]
pub(super) fn processed_audio_client_compatible(
    claim: &plurx_core::playback::audio::AudioClaim,
    audio: &plurx_core::playback::audio::AudioDelivery,
) -> bool {
    use plurx_core::playback::audio::AudioAction;
    claim.valid_snapshot()
        && audio.is_encoded_vod_compatible()
        && match &audio.action {
            AudioAction::None => true,
            AudioAction::Encode {
                codec,
                channels,
                sample_rate,
                ..
            } => claim.sinks.iter().any(|sink| {
                if sink.limits.is_some() {
                    return &sink.codec == codec && sink.admits_encoded(*channels, *sample_rate);
                }
                &sink.codec == codec
                    && sink.channel_ceiling() >= *channels
                    && sink.sample_rates_hz.contains(sample_rate)
                    && (sink.passthrough || claim.decoders.contains(codec))
            }),
            AudioAction::Copy { .. } => false,
        }
}

/// Project a privately prepared recipe only after its actual decoder and
/// canonical audio contracts agree. This description grants no execution authority;
/// the prepared root and completed-window receipt remain separately owned.
#[cfg(any(target_os = "linux", test, feature = "test-support"))]
pub(super) fn prepared_processed_candidate(
    digest: [u8; 32],
    plan: &ResolvedTranscode,
    options: &TranscodeOptions,
    caps: &plurx_core::playback::DeviceCaps,
    facts: &DecodeFacts,
    destination: plurx_core::transcode::dv_processing::DvDestination,
    expected_audio: Option<&plurx_core::playback::audio::AudioDelivery>,
) -> Result<QualityCandidate, String> {
    let actual_audio = options
        .audio
        .as_ref()
        .ok_or("the processed recipe has no resolved audio answer")?;
    if expected_audio
        .is_none_or(|expected| expected.byte_identity() != actual_audio.byte_identity())
    {
        return Err("the processed audio differs from its canonical encoded claim".into());
    }
    let audio = if plan.options().input_has_audio {
        u64::from(options.audio_bitrate_kbps) * 1000
    } else {
        0
    };
    prepared_processed_picture(digest, plan, options, caps, facts, destination, audio)
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn prepared_hdr10_picture_candidate(
    digest: [u8; 32],
    plan: &ResolvedTranscode,
    options: &TranscodeOptions,
    caps: &plurx_core::playback::DeviceCaps,
    facts: &DecodeFacts,
    soundtrack_bps: u64,
) -> Result<QualityCandidate, String> {
    if plan.options().input_has_audio || options.audio.is_some() {
        return Err("the HDR10 picture-only recipe still owns audio".into());
    }
    prepared_processed_picture(
        digest,
        plan,
        options,
        caps,
        facts,
        plurx_core::transcode::dv_processing::DvDestination::Hdr10,
        soundtrack_bps,
    )
}

#[cfg(any(target_os = "linux", test, feature = "test-support"))]
fn prepared_processed_picture(
    digest: [u8; 32],
    plan: &ResolvedTranscode,
    options: &TranscodeOptions,
    caps: &plurx_core::playback::DeviceCaps,
    facts: &DecodeFacts,
    destination: plurx_core::transcode::dv_processing::DvDestination,
    audio: u64,
) -> Result<QualityCandidate, String> {
    use plurx_core::transcode::dv_processing::DvDestination;
    let contract = plan.output_contract();
    let (width, height) = contract
        .effective_width()
        .zip(contract.effective_height())
        .ok_or("the processed recipe has no effective geometry")?;
    if contract.output_codec() != "hevc"
        || contract.output_profile().map(normalized_profile).as_deref() != Some("main10")
    {
        return Err("the processed recipe has no proved HEVC Main10 output contract".into());
    }
    if !processed_client_compatible_with_audio(caps, plan, facts, destination, audio) {
        return Err("the processed recipe is not one this client can decode".into());
    }
    Ok(QualityCandidate {
        id: CandidateId::for_recipe_digest(digest),
        recipe_digest: digest,
        route: CandidateRoute::Encode,
        planned_codec: Some("hevc".into()),
        processed_dv: true,
        normalized_geometry: options.normalized_geometry,
        width,
        height,
        target_height: u32::try_from(options.target_height)
            .map_err(|_| "processed rung overflow")?,
        average_bps: Some(u64::from(options.video_bitrate_kbps) * 1000 + audio),
        peak_bps: Some(
            plan.enhancement_rate_envelope().map_or_else(
                || transcode::vbv_maxrate_bps(options.video_bitrate_kbps),
                |envelope| envelope.peak_bps(),
            ) + audio,
        ),
        grade: if destination == DvDestination::Sdr {
            OutputGrade::Sdr
        } else {
            OutputGrade::Hdr10
        },
        decoder_compatible: true,
        complete_cache: false,
        sustainable: true,
    })
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn processed_client_compatible(
    caps: &plurx_core::playback::DeviceCaps,
    plan: &ResolvedTranscode,
    facts: &DecodeFacts,
    destination: plurx_core::transcode::dv_processing::DvDestination,
) -> bool {
    processed_client_compatible_with_audio(caps, plan, facts, destination, encoded_audio_bps(plan))
}

#[cfg(any(target_os = "linux", test, feature = "test-support"))]
fn processed_client_compatible_with_audio(
    caps: &plurx_core::playback::DeviceCaps,
    plan: &ResolvedTranscode,
    facts: &DecodeFacts,
    destination: plurx_core::transcode::dv_processing::DvDestination,
    audio_bps: u64,
) -> bool {
    use plurx_core::transcode::dv_processing::DvDestination;
    if !caps.transports.iter().any(|value| value == "hls")
        || !caps.containers.iter().any(|value| value == "mp4")
        || caps.max_height.is_some_and(|maximum| {
            plan.output_contract()
                .effective_height()
                .is_none_or(|height| i64::from(height) > maximum)
        })
        || (destination != DvDestination::Profile81
            && !caps
                .hls_hevc_sample_entries
                .as_ref()
                .is_some_and(|entries| entries.iter().any(|entry| entry == "hvc1")))
    {
        return false;
    }
    // dv_transport makes original preserved DV require an HLS envelope;
    // "progressive" does not prohibit encoded HLS when transports admits it.
    // The actual HLS/MP4 and same-entry decoder claims decide this output.
    let mut eligible = caps.clone();
    eligible.video.retain(|entry| {
        entry.codec == "hevc"
            && entry
                .profiles
                .iter()
                .any(|profile| normalized_profile(profile) == "main10")
            && (destination != DvDestination::Profile81
                || entry.dv_profiles.contains(&8)
                || caps.legacy_blanket_dolby_vision)
    });
    encoded_client_compatible_for_grade(
        &eligible,
        plan,
        facts,
        if destination == DvDestination::Sdr {
            OutputGrade::Sdr
        } else {
            OutputGrade::Hdr10
        },
        audio_bps,
    )
}

pub(super) fn encoded_client_compatible(
    caps: &plurx_core::playback::DeviceCaps,
    plan: &ResolvedTranscode,
    facts: &DecodeFacts,
) -> bool {
    encoded_client_compatible_for_grade(
        caps,
        plan,
        facts,
        plan.output_contract().output_grade(),
        encoded_audio_bps(plan),
    )
}

fn encoded_audio_bps(plan: &ResolvedTranscode) -> u64 {
    if plan.options().input_has_audio {
        u64::from(plan.options().audio_bitrate_kbps) * 1000
    } else {
        0
    }
}

fn encoded_client_compatible_for_grade(
    caps: &plurx_core::playback::DeviceCaps,
    plan: &ResolvedTranscode,
    facts: &DecodeFacts,
    grade: OutputGrade,
    audio_bps: u64,
) -> bool {
    let contract = plan.output_contract();
    let (Some(width), Some(height_px)) = (contract.effective_width(), contract.effective_height())
    else {
        return false;
    };
    let explicit_hevc =
        plan.encoder() == Encoder::VideoToolbox && contract.output_codec() == "hevc";
    let rate = contract
        .normalized_geometry()
        .and_then(|geometry| geometry.frame_rate)
        .or_else(|| facts.frame_rate().value())
        .map(|rate| (rate.numerator(), rate.denominator()));
    (!explicit_hevc
        || (caps
            .hls_hevc_sample_entries
            .as_ref()
            .is_some_and(|entries| entries.iter().any(|entry| entry == "hvc1"))
            && caps.transports.iter().any(|transport| transport == "hls")
            && caps.containers.iter().any(|container| container == "mp4")))
        && caps.video.iter().any(|entry| {
            let profile_fits = if entry.codec == "h264" {
                entry.accepts_h264_profile(contract.output_profile())
            } else {
                contract.output_profile().is_none_or(|profile| {
                    (!explicit_hevc && entry.profiles.is_empty())
                        || entry
                            .profiles
                            .iter()
                            .any(|value| normalized_profile(value) == normalized_profile(profile))
                })
            };
            entry.codec == contract.output_codec()
                && profile_fits
                && caps.video_geometry_admission(entry, width, height_px, rate) != Some(false)
                && (entry.max_frame_rate.is_none() || rate.is_some())
                && entry.max_bitrate_bps.is_none_or(|ceiling| {
                    plan.enhancement_rate_envelope().map_or_else(
                        || transcode::vbv_maxrate_bps(plan.options().video_bitrate_kbps),
                        |envelope| envelope.peak_bps(),
                    ) + audio_bps
                        <= u64::try_from(ceiling).unwrap_or(0)
                })
                && entry.present.contains(&if grade == OutputGrade::Hdr10 {
                    plurx_core::playback::Transfer::Pq
                } else {
                    plurx_core::playback::Transfer::Sdr
                })
        })
}

/// The same native-copy decoder predicate serves ordinary catalog discovery
/// and source-quality processing. Source/executable custody remains with each
/// caller's existing bound preparation.
fn copy_decoder_compatible(
    file: &plurx_core::domain::MediaFile,
    caps: &plurx_core::playback::DeviceCaps,
    coded_rate: Option<(u32, u32)>,
) -> bool {
    let Some((width, height)) = file
        .width
        .and_then(|value| u32::try_from(value).ok())
        .zip(file.height.and_then(|value| u32::try_from(value).ok()))
    else {
        return false;
    };
    let transfer = match transcode::routing_hdr(file) {
        Some("hlg") => plurx_core::playback::Transfer::Hlg,
        Some("hdr10" | "hdr10plus" | "dolby_vision") => plurx_core::playback::Transfer::Pq,
        _ => plurx_core::playback::Transfer::Sdr,
    };
    caps.video.iter().any(|entry| {
        let profile_fits = if entry.codec == "h264" {
            entry.accepts_h264_profile(file.video_profile.as_deref())
        } else {
            file.video_profile.as_ref().is_none_or(|profile| {
                entry.profiles.is_empty()
                    || entry
                        .profiles
                        .iter()
                        .any(|claim| normalized_profile(claim) == normalized_profile(profile))
            })
        };
        file.video_codec.as_deref() == Some(entry.codec.as_str())
            && caps.video_geometry_admission(entry, width, height, coded_rate) != Some(false)
            && (entry.max_frame_rate.is_none() || coded_rate.is_some())
            && entry
                .max_bitrate_bps
                .is_none_or(|ceiling| file.bitrate.is_some_and(|bitrate| bitrate <= ceiling))
            && entry.present.contains(&transfer)
            && profile_fits
    })
}

fn normalized_profile(value: &str) -> String {
    value
        .chars()
        .filter(|character| !character.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

fn candidate_heights(source_height: Option<i64>) -> Vec<i64> {
    let mut heights: Vec<i64> = ladder(source_height)
        .into_iter()
        .map(|rung| rung.height)
        .collect();
    if let Some(source_height) = source_height.filter(|height| *height >= MIN_HEIGHT) {
        let ceiling = source_height.min(MAX_HEIGHT);
        heights.extend([1440, 2160].into_iter().filter(|height| *height <= ceiling));
        heights.push(ceiling);
    }
    heights.sort_unstable();
    heights.dedup();
    heights
}

/// Every setting a playback plan or a rolling start reads, fetched in the one
/// statement that also returns the file, its probe and the planning
/// generation. One list on purpose: every snapshot that reaches a
/// `CandidateExecutionContext` is fetched with it, so a start bound to a
/// candidate sees exactly the keys an unbound start reads instead of reading
/// some of them as unset. Capacity's four raw keys and verified installation
/// also participate in the versioned admission binding, without normalizing
/// this map or changing recipe-content identities.
pub const QUALITY_PLANNING_KEYS: [&str; 33] = [
    keys::HWACCEL,
    keys::DV_CONVERT,
    keys::DV_HDR_PROCESSING,
    keys::DV_DISPLAY_TARGET,
    keys::DV_FEL_REENCODE,
    keys::AUDIO_LANG,
    keys::SUB_LANG,
    keys::SUB_MODE,
    keys::PLAYBACK_CONTROL_PROTOCOL_V1,
    keys::TRANSCODE_RATE_MODE,
    keys::TRANSCODE_QUALITY,
    "playback.vod_reorder_frames",
    // The rolling start path (D4, main-merge defects 2026-10-04): retention
    // budget, input pacing, admission pools, the three scratch/ahead limits,
    // and the complete-output preparation selector.
    keys::CACHE_MAX_GB,
    keys::HLS_READRATE,
    keys::HLS_BURST_SECS,
    keys::SW_POOL_THREADS,
    keys::MAX_HW_SESSIONS,
    keys::SW_POOL_THREADS_PROVENANCE,
    keys::MAX_HW_SESSIONS_PROVENANCE,
    keys::HLS_AHEAD_MAX_SECS,
    keys::HLS_AHEAD_MAX_BYTES,
    keys::HLS_SCRATCH_MAX_BYTES,
    keys::VOD_OUTPUT_PREPARATION,
    // D3b (§4.2): the settings the create chain read after the snapshot,
    // so the one plan answers them. `vod_settings`' admission policy:
    keys::VOD_PRESENTATION,
    keys::VOD_WORKING_SET_BYTES,
    keys::VOD_BLOCK_BUDGET_SECS,
    keys::VOD_MATERIALIZE_BUDGET_SECS,
    keys::VOD_BLOCKED_GET_CAP,
    keys::HEVC_UNVERIFIED_COPY,
    keys::VOD_LIVE_RECOVERY,
    // the recorded playlist shape (`cluster_playlist_is_typeless`):
    keys::HLS_TYPELESS_SLIDING,
    keys::CLUSTER_SESSION_TAKEOVER_ENABLED,
    // and placement (`remote_placement_ready`).
    keys::CLUSTER_MEDIA_POOL_ENABLED,
];

/// The [`keys::HWACCEL`] preference a planning snapshot carries; empty
/// (auto) when unset, exactly as a direct read of the setting answers. A
/// caller that holds the snapshot decides the encoder from this rather than
/// reading the preference again.
pub fn planning_hwaccel_preference(snapshot: &plurx_core::store::PlaybackPlanningSnapshot) -> &str {
    snapshot
        .settings
        .get(keys::HWACCEL)
        .map_or("", String::as_str)
}

#[cfg(test)]
mod tests {
    #[test]
    fn candidate_catalog_keeps_qualified_2160_and_scope_source_recipes() {
        assert_eq!(
            super::candidate_heights(Some(2160)),
            vec![144, 240, 360, 480, 720, 1080, 1440, 2160]
        );
        assert_eq!(
            super::candidate_heights(Some(1600)),
            vec![144, 240, 360, 480, 720, 1080, 1440, 1600]
        );
        assert_eq!(
            super::candidate_heights(Some(1080)),
            vec![144, 240, 360, 480, 720, 1080]
        );
        assert_eq!(super::candidate_heights(Some(4320)).last(), Some(&2160));
    }

    /// D3t census: a key in the planning list that no generation trigger
    /// covers would let a settings change leave a binding standing. The
    /// original triggers cover `playback.*`/`transcode.*`; the D3t extension
    /// covers `PLAYBACK_INPUT_EXTRA_KEYS`. A key added to the list without
    /// either fails here.
    #[test]
    fn every_planning_key_moves_the_playback_input_generation() {
        let uncovered = super::QUALITY_PLANNING_KEYS
            .iter()
            .filter(|key| {
                !plurx_core::store::playback_input_keys::playback_input_key_moves_generation(key)
            })
            .collect::<Vec<_>>();
        assert!(
            uncovered.is_empty(),
            "planning keys outside every generation trigger: {uncovered:?}"
        );
        // Two of the three keys that were outside the triggers before D3t;
        // the third, `vod.rolling_retention`, is always on and no longer read.
        for key in ["cache.max_gb", "vod.output_preparation"] {
            assert!(super::QUALITY_PLANNING_KEYS.contains(&key), "{key}");
        }
    }

    /// The store-contract test writes `PLAYBACK_PLANNING_KEYS`; it is only a
    /// pin of this list if the two agree. D3b widens both together.
    #[test]
    fn the_store_contract_key_list_is_the_planning_list() {
        let mut ours = super::QUALITY_PLANNING_KEYS.to_vec();
        let mut theirs = plurx_core::store::playback_input_keys::PLAYBACK_PLANNING_KEYS.to_vec();
        ours.sort_unstable();
        theirs.sort_unstable();
        assert_eq!(
            ours, theirs,
            "update plurx_core::store::playback_input_keys::PLAYBACK_PLANNING_KEYS with the list"
        );
    }

    /// Setting reads in the create chain that are deliberately not bound, each
    /// with the reason. A key a create-chain file reads that is neither bound
    /// by a generation trigger nor listed here fails
    /// `every_setting_the_create_chain_reads_is_bound_or_excluded`.
    const UNBOUND_CHAIN_READS: [(&str, &str); 1] = [(
        "subtitles.cluster_sources",
        "the cluster subtitle consumer switch (`SubtitleSourceAccess::cluster_enabled`): read by cluster consumers after the answer, not by the create plan; the stored-source switch beside it is bound",
    )];

    /// `pub const NAME: &str = "value";` lines of the `keys` module, by name.
    fn key_values() -> std::collections::BTreeMap<String, String> {
        let source = include_str!("../../../../plurx-core/src/store/mod.rs");
        let start = source.find("pub mod keys {").expect("keys module");
        source[start..]
            .lines()
            .filter_map(|line| {
                let rest = line.trim().strip_prefix("pub const ")?;
                let (name, rest) = rest.split_once(": &str = \"")?;
                let (value, _) = rest.split_once('"')?;
                Some((name.to_owned(), value.to_owned()))
            })
            .collect()
    }

    /// The text of a file up to its test module.
    fn production_text(source: &str) -> &str {
        ["#[cfg(test)]\nmod ", "#[cfg(test)]\n#[path"]
            .iter()
            .filter_map(|marker| source.find(marker))
            .min()
            .map_or(source, |end| &source[..end])
    }

    /// D3t source scan: every setting key the create chain's files name
    /// (`keys::NAME`) must move the generation (a glob or the extension) or be
    /// on `UNBOUND_CHAIN_READS` with a reason. Replaces a hand-typed list: a
    /// key read in these files and bound nowhere fails here, which is how
    /// `subtitles.stored_sources` (read by the burn guard on both sides of a
    /// start) was found missing.
    #[test]
    fn every_setting_the_create_chain_reads_is_bound_or_excluded() {
        let http = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace crates")
            .join("plurxd-http/src/http");
        let http_create =
            std::fs::read_to_string(http.join("hls/create.rs")).expect("read hls/create.rs");
        let files = [
            ("transcode/manager/create.rs", include_str!("create.rs")),
            ("transcode/manager/describe.rs", include_str!("describe.rs")),
            ("transcode/manager/start.rs", include_str!("start.rs")),
            ("http/hls/create.rs", http_create.as_str()),
            (
                "transcode/session_description.rs",
                include_str!("../session_description.rs"),
            ),
            ("media_pool.rs", include_str!("../../media_pool.rs")),
            (
                "subtitle_source.rs",
                include_str!("../../subtitle_source.rs"),
            ),
            (
                "plurxd-media/src/subtitle_source_storage.rs",
                include_str!("../../../../plurxd-media/src/subtitle_source_storage.rs"),
            ),
            ("vodencode.rs", include_str!("../../vodencode.rs")),
        ];
        let values = key_values();
        assert!(values.len() > 100, "the keys module was not parsed");
        let mut unbound = Vec::new();
        let mut seen = 0;
        for (file, source) in files {
            let text = production_text(source);
            let mut rest = text;
            while let Some(at) = rest.find("keys::") {
                rest = &rest[at + "keys::".len()..];
                let name = rest
                    .chars()
                    .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_')
                    .collect::<String>();
                let Some(value) = values.get(&name) else {
                    continue;
                };
                seen += 1;
                let bound =
                    plurx_core::store::playback_input_keys::playback_input_key_moves_generation(
                        value,
                    );
                let excluded = UNBOUND_CHAIN_READS.iter().any(|(key, _)| key == value);
                if !bound && !excluded {
                    unbound.push(format!("{file}: keys::{name} = {value}"));
                }
            }
        }
        assert!(seen > 40, "the scan found only {seen} key reads");
        unbound.sort();
        unbound.dedup();
        assert!(
            unbound.is_empty(),
            "settings the create chain reads that move no generation: bind them in playback_input_keys.sql (a new revision) or list them in UNBOUND_CHAIN_READS with a reason: {unbound:?}"
        );
        for (key, reason) in UNBOUND_CHAIN_READS {
            assert!(!reason.is_empty());
            assert!(
                !plurx_core::store::playback_input_keys::playback_input_key_moves_generation(key),
                "{key} is bound; drop it from the exclusion list"
            );
        }
    }
}

#[cfg(feature = "test-support")]
pub async fn assert_prepared_candidates_at_hls_admission_for_test(
    root: &std::path::Path,
    processed_candidate_kept: for<'a> fn(
        &'a [QualityCandidate],
        &QualityCandidate,
    ) -> Option<&'a QualityCandidate>,
) {
    use plurx_core::playback::audio::{AudioAction, AudioDelivery};
    use plurx_core::playback::candidate::select_quality_candidate;
    use plurx_core::playback::geometry::DisplayAspect;
    use plurx_core::transcode::dv_processing::DvDestination;
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let (mut file, _) = macos_test_sdr_source(&store).await;
    file.hdr = Some("hdr10".into());
    let mut document = macos_test_sdr_document();
    document["streams"][0]["profile"] = serde_json::json!("Main 10");
    document["streams"][0]["pix_fmt"] = serde_json::json!("yuv420p10le");
    document["streams"][0]["color_transfer"] = serde_json::json!("smpte2084");
    document["streams"][0]["color_primaries"] = serde_json::json!("bt2020");
    document["streams"][0]["color_space"] = serde_json::json!("bt2020nc");
    let facts = DecodeFacts::from_ffprobe_json(
        &document,
        DecodeSourceIdentity::from_sha256("a".repeat(64)).expect("source"),
    )
    .expect("Main10 source facts");
    let manager = TranscodeManager::new(
        store,
        root.join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let audio = AudioDelivery {
        source_index: None,
        action: AudioAction::None,
        downmix: None,
        reason: "no audio".into(),
    };
    let options = TranscodeOptions {
        target_height: 180,
        pipeline: Pipeline::Hdr10Passthrough,
        audio: Some(audio.clone()),
        ..TranscodeOptions::default()
    };
    // The ordinary HDR source plan is the actual prepared SDR carrier too;
    // its completed reconstructed-output exporter owns the final SDR grade.
    let plan = manager
        .resolve_movie_plan_with_facts(
            &file,
            &options,
            Encoder::Software,
            &facts,
            &AttemptRestrictions::none(),
        )
        .expect("actual Main10 carrier");
    let ordinary_options = TranscodeOptions {
        pipeline: Pipeline::Cpu,
        ..options.clone()
    };
    let ordinary_plan = manager
        .resolve_movie_plan_with_facts(
            &file,
            &ordinary_options,
            Encoder::Software,
            &facts,
            &AttemptRestrictions::none(),
        )
        .expect("ordinary AVC output");
    assert_eq!(ordinary_plan.output_contract().output_codec(), "h264");
    let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(serde_json::json!({
        "v":2,"video":[{"codec":"hevc","profiles":["main10"],"dv_profiles":[8],"present":["sdr","pq"],"max_width":320,"max_height":180}],
        "containers":["mp4"],"transports":["hls"],"hls_hevc_sample_entries":["hvc1"],"dv_transport":"hls",
        "audio":["aac"],"audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000]}]
    })).expect("client");
    let aspect = DisplayAspect::from_source(320, 180, Some((1, 1)), Some(0)).expect("aspect");
    for (seed, destination, grade) in [
        (31, DvDestination::Sdr, OutputGrade::Sdr),
        (32, DvDestination::Hdr10, OutputGrade::Hdr10),
        (33, DvDestination::Profile81, OutputGrade::Hdr10),
    ] {
        assert!(
            prepared_processed_candidate(
                [seed; 32],
                &ordinary_plan,
                &ordinary_options,
                &caps,
                &facts,
                destination,
                Some(&audio)
            )
            .is_err(),
            "ordinary AVC cannot acquire a processed HEVC identity"
        );
        let prepared = prepared_processed_candidate(
            [seed; 32],
            &plan,
            &options,
            &caps,
            &facts,
            destination,
            Some(&audio),
        )
        .expect("production preparation projection");
        assert_eq!(prepared.grade, grade);
        assert!(prepared.playable());
        assert!(
            processed_candidate_kept(std::slice::from_ref(&prepared), &prepared)
                .is_some_and(|row| row.playable())
        );
        let mut collision = prepared.clone();
        collision.recipe_digest = [99; 32];
        assert!(
            !processed_candidate_kept(std::slice::from_ref(&collision), &prepared)
                .is_some_and(|row| row.playable()),
            "same short id cannot substitute another recipe"
        );
        let wire = serde_json::to_value(&prepared).expect("legacy wire");
        assert_eq!(wire["processed_hdr10"], true);
        assert!(wire.get("processed_dv").is_none());
        assert_eq!(
            serde_json::from_value::<QualityCandidate>(wire).expect("legacy key"),
            prepared
        );
        let hints = ProcessedCandidateHints::default();
        let proofs = crate::vodencode::CandidateProductionProofs::default();
        hints.remember([1; 32], &prepared);
        let cold = hints.project([1; 32], &proofs);
        assert_eq!(cold.len(), 1, "qualified SDR must be remembered too");
        assert!(
            !processed_candidate_kept(&cold, &prepared).is_some_and(|row| row.playable()),
            "a description has no current production proof"
        );
        let mut ordinary = prepared.clone();
        ordinary.recipe_digest = [90; 32];
        ordinary.id = CandidateId::for_recipe_digest(ordinary.recipe_digest);
        ordinary.processed_dv = false;
        ordinary.route = CandidateRoute::Remux;
        let mut choices = cold;
        choices.push(ordinary.clone());
        assert_eq!(
            select_quality_candidate(&choices, aspect, None, None)
                .expect("ordinary fallback")
                .id,
            ordinary.id
        );
        proofs.record_for_test(
            prepared.recipe_digest,
            crate::vodencode::ActiveProductionEvidence {
                milli_realtime: 1220,
                active_ms: 3282,
                completed_segments: 2,
                observed_at: Instant::now(),
            },
        );
        let warm = hints.project([1; 32], &proofs);
        let mut choices = warm.clone();
        choices.push(ordinary);
        let selected =
            select_quality_candidate(&choices, aspect, None, None).expect("processed selection");
        assert_eq!(selected.id, prepared.id);
        assert_eq!(selected.grade, grade, "SDR never acquires an HDR grade");
        assert!(processed_candidate_kept(&warm, selected).is_some_and(|row| row.playable()));
        for mutation in ["codec", "profile", "transfer", "transport"] {
            let mut bad = caps.clone();
            match mutation {
                "codec" => bad.video[0].codec = "h264".into(),
                "profile" => bad.video[0].profiles = vec!["main".into()],
                "transfer" => bad.video[0].present.clear(),
                "transport" => bad.transports.clear(),
                _ => unreachable!(),
            }
            assert!(
                prepared_processed_candidate(
                    [seed; 32],
                    &plan,
                    &options,
                    &bad,
                    &facts,
                    destination,
                    Some(&audio)
                )
                .is_err(),
                "{mutation}"
            );
        }
        assert!(
            prepared_processed_candidate(
                [seed; 32],
                &plan,
                &options,
                &caps,
                &facts,
                destination,
                None
            )
            .is_err(),
            "unproved canonical audio"
        );
        let mut changed_audio = audio.clone();
        changed_audio.action = AudioAction::Encode {
            codec: "aac".into(),
            channels: 2,
            layout: None,
            bitrate_kbps: 160,
            sample_rate: 48000,
        };
        assert!(
            prepared_processed_candidate(
                [seed; 32],
                &plan,
                &options,
                &caps,
                &facts,
                destination,
                Some(&changed_audio)
            )
            .is_err(),
            "different audio identity"
        );
        let mut unavailable = prepared.clone();
        unavailable.sustainable = false;
        let excluded = ProcessedCandidateHints::default();
        excluded.remember([1; 32], &unavailable);
        assert!(excluded.project([1; 32], &proofs).is_empty());
        unavailable.sustainable = true;
        unavailable.planned_codec = Some("h264".into());
        excluded.remember([1; 32], &unavailable);
        assert!(excluded.project([1; 32], &proofs).is_empty());
    }
}

#[cfg(any(test, feature = "test-support"))]
fn macos_test_sdr_document() -> serde_json::Value {
    serde_json::json!({"format":{"duration":"1.0"}, "streams":[{"index":0,"codec_type":"video","codec_name":"hevc","profile":"Main","width":320,"height":180,"pix_fmt":"yuv420p","field_order":"progressive","sample_aspect_ratio":"1:1","avg_frame_rate":"24/1","r_frame_rate":"24/1","color_transfer":"bt709","color_primaries":"bt709","color_space":"bt709","color_range":"tv","side_data_list":[{"side_data_type":"Display Matrix","rotation":0,"displaymatrix":"00000000: 65536 0 0\n00000001: 0 65536 0\n00000002: 0 0 1073741824\n"}]}]})
}

#[cfg(any(test, feature = "test-support"))]
async fn macos_test_sdr_source(
    store: &Arc<dyn Store>,
) -> (plurx_core::domain::MediaFile, DecodeFacts) {
    test_sdr_source_with(store, macos_test_sdr_document()).await
}

#[cfg(any(test, feature = "test-support"))]
async fn test_sdr_source_with(
    store: &Arc<dyn Store>,
    probe: serde_json::Value,
) -> (plurx_core::domain::MediaFile, DecodeFacts) {
    use plurx_core::{
        domain::{ItemKind, LibraryKind, NewItem, NewLibrary},
        transcode::DecodeSourceIdentity,
    };
    let library = store
        .create_library(&NewLibrary {
            name: "exact-codec".into(),
            kind: LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "synthetic".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let parsed = plurx_core::scan::probe::parse_probe_json(&probe);
    let id = store
        .upsert_file(item, "/sanitized/exact-codec.mkv", 1234, 123, &parsed)
        .await
        .expect("file");
    let file = store.get_file(id).await.expect("lookup").expect("file");
    let facts = DecodeFacts::from_ffprobe_json(
        &probe,
        DecodeSourceIdentity::from_sha256("a".repeat(64)).expect("source identity"),
    )
    .expect("facts");
    (file, facts)
}

#[cfg(test)]
mod snapshot_catalog_regression {
    use super::*;

    #[tokio::test]
    async fn a_height_render_copy_is_costed_with_its_pcm() {
        use plurx_core::playback::audio::{AudioAction, AudioDelivery};
        let (snapshot, _, _) = hdr10_source_quality_fixture().await;
        let render = AudioDelivery {
            source_index: None,
            action: AudioAction::Encode {
                codec: "pcm_s24le".into(),
                channels: 12,
                layout: Some("7.1.4".into()),
                bitrate_kbps: 13_824,
                sample_rate: 48_000,
            },
            downmix: None,
            reason: String::new(),
        };
        assert_eq!(
            copy_candidate_average_bps(&snapshot.file, Some(&render)),
            Some(93_824_000)
        );
        assert_eq!(
            copy_candidate_average_bps(&snapshot.file, None),
            Some(80_000_000)
        );
    }

    async fn hdr10_source_quality_fixture() -> (
        plurx_core::store::PlaybackPlanningSnapshot,
        SessionRequest,
        TranscodeOptions,
    ) {
        use plurx_core::playback::audio::AudioClaim;
        let store: Arc<dyn Store> = Arc::new(
            plurx_core::store::SqliteStore::open_in_memory().expect("source-quality store"),
        );
        let (mut file, _) = macos_test_sdr_source(&store).await;
        file.width = Some(3840);
        file.height = Some(2160);
        file.video_profile = Some("Main 10".into());
        file.bit_depth = Some(10);
        file.bitrate = Some(80_000_000);
        file.size = 1_200_000_000;
        file.duration_ms = Some(120_000);
        file.hdr = Some("dolby_vision".into());
        file.dolby_vision.profile = Some(7);
        file.dolby_vision.bl_compat_id = Some(1);
        file.dolby_vision.el_present = Some(true);
        file.dolby_vision.rpu_present = Some(true);
        file.audio_streams = vec![plurx_core::domain::AudioStream {
            stream_id: None,
            sample_entry: None,
            commentary: false,
            descriptions: false,
            profile: None,
            index: 1,
            codec: "aac".into(),
            channels: Some(2),
            sample_rate: Some(48_000),
            channel_layout: Some("stereo".into()),
            language: None,
            title: None,
            default: true,
        }];
        let mut document = macos_test_sdr_document();
        let video = &mut document["streams"][0];
        video["width"] = serde_json::json!(3840);
        video["height"] = serde_json::json!(2160);
        video["profile"] = serde_json::json!("Main 10");
        video["pix_fmt"] = serde_json::json!("yuv420p10le");
        video["color_transfer"] = serde_json::json!("smpte2084");
        video["color_primaries"] = serde_json::json!("bt2020");
        video["color_space"] = serde_json::json!("bt2020nc");
        document["streams"]
            .as_array_mut()
            .expect("streams")
            .push(serde_json::json!({
                "index":1,"codec_type":"audio","codec_name":"aac","sample_rate":"48000",
                "channels":2,"channel_layout":"stereo"
            }));
        let snapshot = plurx_core::store::PlaybackPlanningSnapshot {
            file,
            probe_json: Some(document.to_string()),
            settings: Default::default(),
            capacity: plurx_core::store::PlanningCapacity::unverified(&Default::default()),
            generation: 1,
            item_title: Some("source-quality control".into()),
        };
        let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(serde_json::json!({
            "v":2,"video":[{"codec":"hevc","profiles":["main10"],"present":["pq"],"max_width":3840,"max_height":2160}],
            "containers":["mp4"],"transports":["hls"],"hls_hevc_sample_entries":["hvc1"],
            "audio":["aac"],"audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000]}]
        })).expect("HDR10 client");
        let digest = [17; 32];
        let candidate = QualityCandidate {
            id: CandidateId::for_recipe_digest(digest),
            recipe_digest: digest,
            route: CandidateRoute::Remux,
            planned_codec: None,
            processed_dv: false,
            normalized_geometry: true,
            width: 3840,
            height: 2160,
            target_height: 2160,
            average_bps: Some(80_000_000),
            peak_bps: None,
            grade: OutputGrade::Hdr10,
            decoder_compatible: true,
            complete_cache: false,
            sustainable: true,
        };
        let mut context = TranscodeManager::candidate_context(&candidate);
        context.canonical_caps = Some(caps.clone());
        let mut request: SessionRequest = serde_json::from_value(serde_json::json!({
            "file_id":snapshot.file.id,"playback_id":"source-quality","automatic":false,
            "kind":{"kind":"transcode","height":2160},"start_seconds":0.0,
            "audio_offset_ms":0,"hdr10":true,"presentation":"vod"
        }))
        .expect("trial request");
        request.dv_processing_destination =
            Some(plurx_core::transcode::dv_processing::DvDestination::Hdr10);
        request.candidate_context = Some(Box::new(context));
        request.audio_index = Some(1);
        request.audio_claim = AudioClaim::from_caps(&caps).expect("canonical audio");
        let options = TranscodeManager::encoded_audio_options(
            &snapshot.file,
            Some(1),
            request.audio_claim.as_ref(),
            None,
            TranscodeOptions {
                target_height: 2160,
                pipeline: Pipeline::Hdr10Passthrough,
                video_bitrate_kbps: 20_000,
                audio_index: Some(1),
                software_threads: Some(1),
                ..Default::default()
            },
        )
        .expect("actual encoded soundtrack");
        (snapshot, request, options)
    }

    /// The Picture row's recipe is the one the processed trial freezes for the
    /// same device, so a device's own limits reach the row.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_picture_row_asks_for_the_recipe_this_devices_play_would() {
        use plurx_core::playback::picture::{FelAnswer, FelDecline};
        use plurx_core::transcode::dv_fel_qualification as q;
        use plurx_core::transcode::dv_processing::DvDestination;

        let (mut snapshot, mut request, options) = hdr10_source_quality_fixture().await;
        snapshot
            .settings
            .insert(plurx_core::store::keys::DV_FEL_REENCODE.into(), "1".into());
        snapshot.file.dolby_vision.level = Some(6);
        let mut probe: serde_json::Value =
            serde_json::from_str(snapshot.probe_json.as_deref().expect("source probe"))
                .expect("probe JSON");
        probe["streams"][0]["level"] = serde_json::json!(153);
        probe["streams"][0]["time_base"] = serde_json::json!("1/1000");
        probe["streams"][0]["start_pts"] = serde_json::json!(0);
        snapshot.probe_json = Some(probe.to_string());
        request.dv_processing_destination = Some(DvDestination::Profile81);
        let mut ask = request.processed_upgrade_ask().expect("source-copy ask");
        let mut caps = ask.canonical_caps.clone().expect("device caps");
        caps.video[0].dv_profiles.push(8);

        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let root = crate::test_tempdir().expect("work");
        let manager = |name: &str, caps| {
            TranscodeManager::new(
                Arc::clone(&store),
                root.path().join(name),
                caps,
                Pipeline::Cpu,
            )
            .with_hdr10_passthrough_vaapi(true)
        };
        let node = manager(
            "hardware",
            plurx_core::transcode::EncoderCaps {
                vaapi: true,
                vaapi_hdr_policy: Some(plurx_core::transcode::VaapiHdrPolicy::MesaRadeonsiVbaq),
                vaapi_driver: Some("Mesa Gallium driver for AMD fixture (radeonsi)".into()),
                ..Default::default()
            },
        );
        let copy = (false, true, true);
        let strip_dovi = crate::ffmpeg::has_dovi_rpu().await;
        let mut targets = Vec::new();
        for limit in [None, Some(100_000_000)] {
            caps.video[0].max_bitrate_bps = limit;
            ask.canonical_caps = Some(caps.clone());
            let row = node
                .device_fel_request(&snapshot, Some(&caps), copy)
                .await
                .expect("the device's recipe");
            let play = TranscodeManager::processed_enhancement_envelope_with_ask(
                &snapshot,
                &request,
                &options,
                true,
                strip_dovi,
                DvDestination::Profile81,
                None,
                &ask,
                None,
            )
            .expect("the play's envelope");
            assert_eq!(row.envelope, play, "limit {limit:?}");
            targets.push(row);
        }
        assert!(targets[1].envelope.peak_kbps() < targets[0].envelope.peak_kbps());

        // An admission at the uncapped rate does not answer the capped device:
        // its play is measured first. The uncapped device reads it.
        let mut verdict = q::FelVerdict::unmeasurable(
            targets[0].identity.clone(),
            targets[0].source_size,
            targets[0].source_mtime,
            1,
        );
        verdict.admitted = true;
        verdict.windows = vec![
            q::WindowScore {
                start_ms: 0,
                served_mean: 1.0,
                served_p99: 2.0,
                dropped_mean: 3.0,
                dropped_p99: 4.0,
                samples: 2,
            };
            q::MIN_WINDOWS
        ];
        probe[q::VARIANTS_KEY] = serde_json::json!({ targets[0].identity.clone():
            q::FelRecipeVerdict { request: targets[0].clone(), verdict, encoder: None } });
        snapshot.probe_json = Some(probe.to_string());
        assert_eq!(
            node.native_fel_outlook(&snapshot, Some(&caps), copy, false)
                .await,
            None
        );
        caps.video[0].max_bitrate_bps = None;
        assert_eq!(
            node.native_fel_outlook(&snapshot, Some(&caps), copy, false)
                .await,
            Some(FelAnswer::Measured(q::FelOutcome::Admitted))
        );
        // Play's own gate answers both devices the same way.
        let gate = |request| {
            TranscodeManager::fel_gate(
                true,
                q::verdict_for(snapshot.probe_json.as_deref(), request),
            )
        };
        assert!(matches!(
            gate(&targets[0]),
            crate::transcode::FelGate::Serve
        ));
        assert!(matches!(
            gate(&targets[1]),
            crate::transcode::FelGate::Measure
        ));

        // A node that cannot rebuild it, unless a peer can.
        let software = manager("software", Default::default());
        for (peer, answer) in [
            (false, Some(FelAnswer::Declined(FelDecline::NoEncoder))),
            (true, None),
        ] {
            assert_eq!(
                software
                    .native_fel_outlook(&snapshot, Some(&caps), copy, peer)
                    .await,
                answer
            );
        }
        // Nor does a probe that names no recipe hide it.
        let mut unread = snapshot.clone();
        let mut document = probe.clone();
        document["streams"][0]
            .as_object_mut()
            .expect("video stream")
            .remove("start_pts");
        unread.probe_json = Some(document.to_string());
        for (manager, answer) in [
            (&software, Some(FelAnswer::Declined(FelDecline::NoEncoder))),
            (&node, None),
        ] {
            assert_eq!(
                manager
                    .native_fel_outlook(&unread, Some(&caps), copy, false)
                    .await,
                answer
            );
        }

        // A display that lists Dolby Vision without HDR10 (Android sends no PQ
        // for it) still gets the 8.1 copy, but Play finds no decoder entry for
        // the rebuilt picture, on this node or a peer.
        caps.video[0].present = vec![plurx_core::playback::Transfer::Sdr];
        for peer in [false, true] {
            assert_eq!(
                node.native_fel_outlook(&snapshot, Some(&caps), copy, peer)
                    .await,
                Some(FelAnswer::Declined(FelDecline::Device))
            );
        }
    }

    #[tokio::test]
    async fn native_profile81_source_copy_respects_the_committed_hevc_level() {
        use plurx_core::transcode::dv_processing::DvDestination;

        let (mut snapshot, mut request, options) = hdr10_source_quality_fixture().await;
        let mut probe: serde_json::Value =
            serde_json::from_str(snapshot.probe_json.as_deref().expect("source probe"))
                .expect("probe JSON");
        probe["streams"][0]["avg_frame_rate"] = serde_json::json!("24000/1001");
        probe["streams"][0]["r_frame_rate"] = serde_json::json!("24000/1001");
        // First the source signals no level: only a committed split binds one.
        probe["streams"][0]
            .as_object_mut()
            .expect("video stream")
            .remove("level");
        snapshot.probe_json = Some(probe.to_string());
        let mut signalled = snapshot.clone();
        probe["streams"][0]["level"] = serde_json::json!(153);
        signalled.probe_json = Some(probe.to_string());
        request.dv_processing_destination = Some(DvDestination::Profile81);
        let mut ask = request.processed_upgrade_ask().expect("source-copy ask");
        ask.canonical_caps.as_mut().expect("device caps").video[0]
            .dv_profiles
            .push(8);
        let envelope_for = |snapshot: &plurx_core::store::PlaybackPlanningSnapshot, level| {
            TranscodeManager::processed_enhancement_envelope_with_ask(
                snapshot,
                &request,
                &options,
                true,
                true,
                DvDestination::Profile81,
                Some(85_237_164),
                &ask,
                level,
            )
        };
        // A source that signals level 5.1 asks for the same envelope whether or
        // not a native split is already committed, so one verdict serves both.
        assert_eq!(
            envelope_for(&signalled, None).expect("source-level preference"),
            envelope_for(&signalled, Some(153)).expect("committed level 5.1"),
        );
        let envelope_at_level = |level| {
            TranscodeManager::processed_enhancement_envelope_with_ask(
                &snapshot,
                &request,
                &options,
                true,
                true,
                DvDestination::Profile81,
                Some(85_237_164),
                &ask,
                level,
            )
        };

        let unrestricted = envelope_at_level(None).expect("unrestricted Profile 8.1");
        let committed = envelope_at_level(Some(153)).expect("committed High tier level 5.1");
        assert_eq!(unrestricted.hevc_level_idc(), 156);
        assert_eq!(committed.hevc_level_idc(), 153);
        assert_eq!(committed.target_kbps(), 85_238);
        assert_eq!(committed.peak_kbps(), unrestricted.peak_kbps());
        assert_eq!(committed.buffer_kbits(), 160_000);
        assert_eq!(committed.dv_level(), Some(6));
        assert!(envelope_at_level(Some(123)).is_err());
    }

    #[tokio::test]
    async fn hdr10_source_copy_quality_freezes_rate_and_advertises_the_real_peak() {
        use plurx_core::playback::candidate::{select_quality_candidate, NetworkTransferEvidence};
        use plurx_core::playback::geometry::DisplayAspect;
        use plurx_core::transcode::dv_processing::DvDestination;
        use plurx_core::transcode::{Pacing, TranscodeExecution, VodFrameGrid, VodSourceClock};
        let (snapshot, request, mut options) = hdr10_source_quality_fixture().await;
        let rate =
            TranscodeManager::processed_hdr10_video_kbps(&snapshot, &request, &options, true, true)
                .expect("source-copy quality");
        assert_eq!(rate, 80_000);
        assert_ne!(
            options.video_bitrate_kbps, rate,
            "a stale 20 Mb/s root cannot be reused"
        );
        options.video_bitrate_kbps = rate;
        let ask = request.processed_upgrade_ask().expect("source-copy ask");
        let source_rate = Some(85_237_164);
        let envelope_at_level = |level| {
            TranscodeManager::processed_enhancement_envelope_with_ask(
                &snapshot,
                &request,
                &options,
                true,
                true,
                DvDestination::Hdr10,
                source_rate,
                &ask,
                level,
            )
        };
        let unconstrained = envelope_at_level(None).expect("unconstrained HDR10 recipe");
        let capped = envelope_at_level(Some(153)).expect("the incumbent signals HEVC level 5.1");
        assert_eq!(unconstrained.hevc_level_idc(), 156);
        assert_eq!(capped.hevc_level_idc(), 153);
        assert_eq!(capped.target_kbps(), 85_238);
        assert_eq!(capped.peak_kbps(), unconstrained.peak_kbps());
        assert_eq!(capped.buffer_kbits(), 160_000);
        assert!(envelope_at_level(Some(123)).is_err());
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let root = crate::test_tempdir().expect("source-quality plan");
        let manager = TranscodeManager::new(
            store,
            root.path().join("work"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let facts =
            TranscodeManager::quality_facts_from_snapshot(&snapshot).expect("native source facts");
        let mut provisional_options = TranscodeOptions {
            pipeline: Pipeline::Cpu,
            ..options.clone()
        };
        let provisional = manager
            .resolve_movie_plan_with_facts(
                &snapshot.file,
                &provisional_options,
                Encoder::Software,
                &facts,
                &AttemptRestrictions::none(),
            )
            .expect("ordinary source plan before the completed HDR10 recipe");
        assert!(provisional.options().input_has_audio);
        assert!(TranscodeManager::bind_completed_hdr10_picture_recipe(
            provisional,
            &mut provisional_options
        )
        .is_err());
        assert!(provisional_options.audio.is_some());
        assert_eq!(provisional_options.audio_index, Some(1));
        let plan = manager
            .resolve_movie_plan_with_facts(
                &snapshot.file,
                &options,
                Encoder::Software,
                &facts,
                &AttemptRestrictions::none(),
            )
            .expect("source-quality plan")
            .with_enhancement_rate_envelope(
                TranscodeManager::processed_enhancement_envelope(
                    &snapshot,
                    &request,
                    &options,
                    true,
                    true,
                    DvDestination::Hdr10,
                )
                .expect("envelope"),
            )
            .expect("freeze envelope");
        let output = plan
            .completed_reconstructed_output(Encoder::Vaapi)
            .expect("completed Main10 output")
            .with_vaapi_hdr_policy(Some(transcode::VaapiHdrPolicy::MesaRadeonsiVbaq));
        let execution =
            TranscodeExecution::from_options(&snapshot.file, &options, Pacing::unpaced(), ".")
                .expect("source-quality execution");
        let args = transcode::vod_completed_reconstructed_pipe_args(
            &snapshot.file,
            &output,
            &execution,
            VodFrameGrid::new(24, 1).expect("grid"),
            2.0,
            "/proc/self/fd/3",
            "/proc/self/fd/4",
            VodSourceClock::ProducerDefaultZero,
        )
        .expect("actual completed recipe");
        for pair in [
            ["-b:v", "80000k"],
            ["-maxrate", "120000k"],
            ["-level:v", "5.1"],
            ["-compression_level", "19"],
        ] {
            assert!(args.windows(2).any(|actual| actual == pair), "{pair:?}");
        }
        let context = request.candidate_context.as_ref().expect("context");
        let prepared = prepared_processed_candidate(
            [18; 32],
            &plan,
            &options,
            context.canonical_caps.as_ref().expect("caps"),
            &facts,
            DvDestination::Hdr10,
            options.audio.as_ref(),
        )
        .expect("source-quality advertised recipe");
        let audio = u64::from(options.audio_bitrate_kbps) * 1000;
        assert_eq!(prepared.average_bps, Some(80_000_000 + audio));
        assert_eq!(prepared.peak_bps, Some(120_000_000 + audio));
        let mut picture_options = options.clone();
        let pictures = TranscodeManager::bind_completed_hdr10_picture_recipe(
            plan.clone(),
            &mut picture_options,
        )
        .expect("picture-only HDR10");
        assert!(!pictures.options().input_has_audio);
        assert!(picture_options.audio.is_none());
        assert!(picture_options.audio_index.is_none());
        assert_eq!(pictures.options().audio_offset_ms, 0);
        let picture_candidate = prepared_hdr10_picture_candidate(
            [20; 32],
            &pictures,
            &picture_options,
            context.canonical_caps.as_ref().expect("caps"),
            &facts,
            audio,
        )
        .expect("the rolling audio has a separate owner");
        assert_eq!(picture_candidate.peak_bps, prepared.peak_bps);
        let mut capped = context.canonical_caps.as_ref().expect("caps").clone();
        for entry in &mut capped.video {
            entry.max_bitrate_bps = Some((120_000_000 + audio - 1) as i64);
        }
        assert!(prepared_hdr10_picture_candidate(
            [20; 32],
            &pictures,
            &picture_options,
            &capped,
            &facts,
            audio,
        )
        .is_err());
        assert!(prepared_hdr10_picture_candidate(
            [20; 32],
            &plan,
            &picture_options,
            context.canonical_caps.as_ref().expect("caps"),
            &facts,
            audio,
        )
        .is_err());
        let choices = [context.selected_candidate.clone(), prepared.clone()];
        let aspect = DisplayAspect::from_source(3840, 2160, Some((1, 1)), Some(0)).expect("aspect");
        let network = |bytes| {
            Some(NetworkTransferEvidence {
                bytes,
                elapsed_ms: 1000,
                age_ms: 0,
                completed: true,
                from_cache: false,
                producer_paced: false,
            })
        };
        assert_eq!(
            select_quality_candidate(&choices, aspect, None, network(10_000_000))
                .expect("ordinary still playable")
                .route,
            CandidateRoute::Remux
        );
        assert_eq!(
            select_quality_candidate(&choices, aspect, None, network(20_000_000))
                .expect("source-quality rate admitted")
                .id,
            prepared.id
        );
    }

    #[tokio::test]
    async fn hdr10_source_quality_keeps_explicit_rungs_and_revalidates_native_copy_caps() {
        let (mut snapshot, mut request, mut options) = hdr10_source_quality_fixture().await;
        request
            .candidate_context
            .as_mut()
            .expect("context")
            .selected_candidate
            .route = CandidateRoute::Encode;
        assert_eq!(
            TranscodeManager::processed_hdr10_video_kbps(&snapshot, &request, &options, true, true)
                .expect("explicit rung"),
            20_000
        );
        request
            .candidate_context
            .as_mut()
            .expect("context")
            .selected_candidate
            .route = CandidateRoute::Remux;
        snapshot.file.bitrate = Some(8_000_000);
        assert_eq!(
            TranscodeManager::processed_hdr10_video_kbps(&snapshot, &request, &options, true, true)
                .expect("source budget"),
            8_000
        );
        snapshot.file.bitrate = None;
        snapshot.file.size = 0;
        snapshot.file.duration_ms = None;
        assert!(TranscodeManager::processed_hdr10_video_kbps(
            &snapshot, &request, &options, true, true
        )
        .is_err());
        snapshot.file.bitrate = Some(80_000_000);
        request
            .candidate_context
            .as_mut()
            .expect("context")
            .canonical_caps
            .as_mut()
            .expect("caps")
            .video[0]
            .max_bitrate_bps = Some(40_000_000);
        assert!(
            TranscodeManager::processed_hdr10_video_kbps(&snapshot, &request, &options, true, true)
                .is_err(),
            "stale source intent cannot silently downshift"
        );
        request
            .candidate_context
            .as_mut()
            .expect("context")
            .canonical_caps
            .as_mut()
            .expect("caps")
            .video[0]
            .max_bitrate_bps = None;
        snapshot.file.width = Some(1920);
        snapshot.file.height = Some(1080);
        options.target_height = 1080;
        let mut doc: serde_json::Value =
            serde_json::from_str(snapshot.probe_json.as_deref().expect("probe")).expect("JSON");
        doc["streams"][0]["width"] = serde_json::json!(1920);
        doc["streams"][0]["height"] = serde_json::json!(1080);
        snapshot.probe_json = Some(doc.to_string());
        let envelope = TranscodeManager::processed_enhancement_envelope(
            &snapshot,
            &request,
            &options,
            true,
            true,
            plurx_core::transcode::dv_processing::DvDestination::Hdr10,
        )
        .expect("higher legal level");
        assert_eq!(envelope.target_kbps(), 80_000);
        assert_eq!(envelope.hevc_level(), "5.1");
    }

    #[tokio::test]
    async fn hdr10_odd_source_rate_prepares_admits_and_replays_the_exact_vbv_peak() {
        use plurx_core::transcode::dv_processing::DvDestination;
        let (mut snapshot, mut request, mut options) = hdr10_source_quality_fixture().await;
        snapshot.file.bitrate = Some(43_567_000);
        options.video_bitrate_kbps =
            TranscodeManager::processed_hdr10_video_kbps(&snapshot, &request, &options, true, true)
                .expect("measured odd source rate");
        assert_eq!(options.video_bitrate_kbps, 43_567);
        let audio = u64::from(options.audio_bitrate_kbps) * 1000;
        let peak = 65_350_000 + audio;
        request
            .candidate_context
            .as_mut()
            .expect("context")
            .canonical_caps
            .as_mut()
            .expect("caps")
            .video[0]
            .max_bitrate_bps = Some(peak as i64);
        let root = crate::test_tempdir().expect("odd source-quality plan");
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let manager = TranscodeManager::new(
            store,
            root.path().join("work"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let facts = TranscodeManager::quality_facts_from_snapshot(&snapshot).expect("source facts");
        let plan = manager
            .resolve_movie_plan_with_facts(
                &snapshot.file,
                &options,
                Encoder::Software,
                &facts,
                &AttemptRestrictions::none(),
            )
            .expect("odd-rate source plan");
        let prepared = prepared_processed_candidate(
            [19; 32],
            &plan,
            &options,
            request
                .candidate_context
                .as_ref()
                .expect("context")
                .canonical_caps
                .as_ref()
                .expect("caps"),
            &facts,
            DvDestination::Hdr10,
            options.audio.as_ref(),
        )
        .expect("actual decoder ceiling admits the exact encoder peak");
        assert_eq!(prepared.peak_bps, Some(peak));
        let context = request.candidate_context.as_mut().expect("context");
        context.selected_candidate = prepared;
        assert_eq!(TranscodeManager::processed_hdr10_video_kbps(
            &snapshot, &request, &options, true, true,
        ).expect("cold recipe uses the same nominal VBV arithmetic"), 43_567);
        request
            .candidate_context
            .as_mut()
            .expect("context")
            .selected_candidate
            .peak_bps = Some(peak + 500);
        assert!(TranscodeManager::processed_hdr10_video_kbps(
            &snapshot, &request, &options, true, true,
        ).is_err(), "legacy fractional-kbps descriptor cannot grant a different recipe");
    }

    #[tokio::test]
    async fn hdr10_processed_rate_replay_selects_only_current_recipes_and_canonical_audio_costs() {
        let (snapshot, mut request, options) = hdr10_source_quality_fixture().await;
        let audio = u64::from(options.audio_bitrate_kbps) * 1000;
        for (video, peak) in [(20_000, 30_000_000), (80_000, 120_000_000)] {
            let row = &mut request
                .candidate_context
                .as_mut()
                .expect("context")
                .selected_candidate;
            row.route = CandidateRoute::Encode;
            row.processed_dv = true;
            row.planned_codec = Some("hevc".into());
            row.average_bps = Some(video * 1000 + audio);
            row.peak_bps = Some(peak + audio);
            assert_eq!(
                TranscodeManager::processed_hdr10_video_kbps(
                    &snapshot, &request, &options, true, true
                )
                .expect("fresh legal recipe"),
                video as u32
            );
        }
        for (avg, peak) in [
            (60_000_000 + audio, 90_000_000 + audio),
            (80_000_000, 120_000_000),
            (80_000_000 + audio, 120_000_001 + audio),
        ] {
            let row = &mut request
                .candidate_context
                .as_mut()
                .expect("context")
                .selected_candidate;
            row.average_bps = Some(avg);
            row.peak_bps = Some(peak);
            assert!(
                TranscodeManager::processed_hdr10_video_kbps(
                    &snapshot, &request, &options, true, true
                )
                .is_err(),
                "stale/forged rates grant no recipe"
            );
        }
        let context = request.candidate_context.as_mut().expect("context");
        context.selected_candidate.processed_dv = false;
        context.selected_candidate.route = CandidateRoute::Remux;
        context.canonical_caps.as_mut().expect("caps").video[0].max_bitrate_bps = Some(90_000_000);
        let envelope = TranscodeManager::processed_enhancement_envelope(
            &snapshot,
            &request,
            &options,
            true,
            true,
            plurx_core::transcode::dv_processing::DvDestination::Hdr10,
        )
        .expect("bounded peak preserves target");
        assert_eq!(envelope.target_kbps(), 80_000);
        assert_eq!(envelope.peak_bps() + audio, 90_000_000);
    }

    #[tokio::test]
    async fn processed_profile81_caps_require_one_actual_main10_pq_raster_and_audio_contract() {
        use plurx_core::transcode::dv_processing::DvDestination;
        let root = crate::test_tempdir().expect("actual output caps");
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let (mut file, _) = macos_test_sdr_source(&store).await;
        file.hdr = Some("hdr10".into());
        let mut document = macos_test_sdr_document();
        document["streams"][0]["profile"] = serde_json::json!("Main 10");
        document["streams"][0]["pix_fmt"] = serde_json::json!("yuv420p10le");
        document["streams"][0]["color_transfer"] = serde_json::json!("smpte2084");
        document["streams"][0]["color_primaries"] = serde_json::json!("bt2020");
        document["streams"][0]["color_space"] = serde_json::json!("bt2020nc");
        let facts = DecodeFacts::from_ffprobe_json(
            &document,
            DecodeSourceIdentity::from_sha256("a".repeat(64)).expect("source"),
        )
        .expect("Main10 facts");
        let manager = TranscodeManager::new(
            store,
            root.path().join("work"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let options = TranscodeOptions {
            target_height: 180,
            pipeline: Pipeline::Hdr10Passthrough,
            ..TranscodeOptions::default()
        };
        let plan = manager
            .resolve_movie_plan_with_facts(
                &file,
                &options,
                Encoder::Software,
                &facts,
                &AttemptRestrictions::none(),
            )
            .expect("resolved PQ base output");
        assert_eq!(plan.output_contract().output_grade(), OutputGrade::Hdr10);
        assert_eq!(
            plan.output_contract()
                .output_profile()
                .map(normalized_profile)
                .as_deref(),
            Some("main10")
        );
        let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(serde_json::json!({
            "v":2,"video":[{"codec":"hevc","profiles":["main10"],"dv_profiles":[8],"present":["pq"],"max_width":320,"max_height":180}],
            "containers":["mp4"],"transports":["hls"],"dv_transport":"hls",
            "audio":["aac"],"audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000]}]
        })).expect("canonical P8 caps");
        assert!(processed_client_compatible(
            &caps,
            &plan,
            &facts,
            DvDestination::Profile81
        ));
        assert!(
            !processed_client_compatible(&caps, &plan, &facts, DvDestination::Hdr10),
            "HDR10 still requires hvc1"
        );
        // Safari supports both envelopes and advertises progressive original
        // DV. That requirement must not veto its actual encoded-HLS decoder.
        for dv_transport in [Some("hls"), Some("progressive"), None] {
            let mut safari = caps.clone();
            safari.transports = vec!["progressive".into(), "hls".into()];
            safari.dv_transport = dv_transport.map(str::to_owned);
            assert!(
                processed_client_compatible(&safari, &plan, &facts, DvDestination::Profile81),
                "original DV requirement {dv_transport:?} does not exclude HLS"
            );
            assert!(!processed_client_compatible(
                &safari,
                &plan,
                &facts,
                DvDestination::Hdr10
            ));
            safari.hls_hevc_sample_entries = Some(vec!["hvc1".into()]);
            assert!(processed_client_compatible(
                &safari,
                &plan,
                &facts,
                DvDestination::Hdr10
            ));
        }
        let mut bad = caps.clone();
        bad.video[0].dv_profiles.clear();
        assert!(!processed_client_compatible(
            &bad,
            &plan,
            &facts,
            DvDestination::Profile81
        ));
        let mut dv_only = caps.video[0].clone();
        dv_only.max_height = Some(32);
        bad.video.push(dv_only);
        assert!(
            !processed_client_compatible(&bad, &plan, &facts, DvDestination::Profile81),
            "entries cannot combine DV support with another entry's geometry"
        );
        for mutation in [
            "profile",
            "width",
            "height",
            "rate",
            "bitrate",
            "transfer",
            "transport",
            "container",
        ] {
            let mut bad = caps.clone();
            match mutation {
                "profile" => bad.video[0].profiles = vec!["main".into()],
                "width" => bad.video[0].max_width = Some(160),
                "height" => bad.video[0].max_height = Some(32),
                "rate" => {
                    bad.video[0].max_frame_rate = Some(
                        serde_json::from_value(serde_json::json!({"numerator":1,"denominator":1}))
                            .expect("rate limit"),
                    )
                }
                "bitrate" => bad.video[0].max_bitrate_bps = Some(1),
                "transfer" => bad.video[0].present.clear(),
                "transport" => bad.transports = vec!["progressive".into()],
                "container" => bad.containers.clear(),
                _ => unreachable!(),
            }
            assert!(
                !processed_client_compatible(&bad, &plan, &facts, DvDestination::Profile81),
                "{mutation}"
            );
        }
    }

    #[tokio::test]
    async fn processed_profile81_scope_projects_encoded_audio_and_uses_its_own_preference() {
        use plurx_core::playback::audio::{AudioAction, AudioClaim, AudioDelivery};
        use plurx_core::transcode::dv_processing::{DvDestination, DvFallbackReason, DvSelection};
        let root = crate::test_tempdir().expect("processed scope");
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let (file, _) = macos_test_sdr_source(&store).await;
        let manager = TranscodeManager::new(
            Arc::clone(&store),
            root.path().join("work"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let mut snapshot = store
            .playback_planning_snapshot(file.id, &QUALITY_PLANNING_KEYS)
            .await
            .expect("snapshot")
            .expect("file");
        snapshot.file.dolby_vision.profile = Some(7);
        snapshot.file.dolby_vision.bl_compat_id = Some(1);
        snapshot.file.dolby_vision.level = Some(6);
        snapshot.file.dolby_vision.el_present = Some(true);
        snapshot.file.dolby_vision.rpu_present = Some(true);
        snapshot.file.audio_streams = vec![plurx_core::domain::AudioStream {
            stream_id: None,
            sample_entry: None,
            commentary: false,
            descriptions: false,
            profile: None,
            index: 2,
            codec: "eac3".into(),
            channels: Some(6),
            sample_rate: Some(48_000),
            channel_layout: Some("5.1".into()),
            language: None,
            title: None,
            default: true,
        }];
        let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(serde_json::json!({
            "v":2,"video":[{"codec":"hevc","profiles":["main10"],"dv_profiles":[8],"present":["hdr10"]}],
            "containers":["mp4"],"transports":["hls"],"dv_transport":"hls","audio":["aac","eac3"],
            "audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000]},
                {"codec":"eac3","max_channels":6,"sample_rates_hz":[48000],"passthrough":true}]
        })).expect("Safari-shaped caps");
        let mut query = crate::media_pool::QualityCatalogRequest {
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            audio_claim: AudioClaim::from_caps(&caps).expect("claim"),
            caps,
            audio_delivery: Some(AudioDelivery {
                source_index: None,
                action: AudioAction::Copy {
                    codec: "eac3".into(),
                    channels: 6,
                },
                downmix: None,
                reason: "copy answer".into(),
            }),
            copy_contract: Some((false, true, true)),
            audio_index: Some(2),
            audio_offset_ms: 175,
            subtitle_burn: None,
            presentation: Presentation::Vod,
        };
        let mut request: SessionRequest = serde_json::from_value(serde_json::json!({
            "file_id":file.id,"playback_id":"processed-scope","automatic":false,
            "kind":{"kind":"copy","aac":false,"preserve_dolby_vision":true,"convert_dolby_vision":true},
            "start_seconds":0.0,"audio_offset_ms":175,"hdr10":false,"presentation":"vod"
        })).expect("converted ordinary request");
        for hdr in [false, true] {
            for fel in [false, true] {
                snapshot
                    .settings
                    .insert(keys::DV_HDR_PROCESSING.into(), u8::from(hdr).to_string());
                snapshot
                    .settings
                    .insert(keys::DV_FEL_REENCODE.into(), u8::from(fel).to_string());
                assert_eq!(
                    TranscodeManager::processed_catalog_destination(&snapshot, &query),
                    fel.then_some(DvDestination::Profile81)
                );
                assert!(
                    matches!(TranscodeManager::vod_dv_processing_from_snapshot(&snapshot, &request).expect("preflight"),
                    DvSelection::KeepExisting(reason) if reason == if fel { DvFallbackReason::AwaitingFirstWindow } else { DvFallbackReason::PreferenceDisabled })
                );
            }
        }
        snapshot
            .settings
            .insert(keys::DV_HDR_PROCESSING.into(), "0".into());
        let baseline = manager
            .processed_hint_key(&snapshot, &query)
            .expect("FEL-only scope");
        let projected = TranscodeManager::processed_catalog_query(&snapshot, &query)
            .expect("encoded projection");
        assert_eq!(
            projected.copy_contract, query.copy_contract,
            "conversion provenance retained"
        );
        assert_eq!(projected.audio_offset_ms, 175);
        assert!(
            matches!(projected.audio_delivery.as_ref().expect("actual audio").action,
            AudioAction::Encode { ref codec, channels: 2, sample_rate: 48_000, .. } if codec == "aac")
        );
        query.audio_delivery = None;
        assert_eq!(
            manager.processed_hint_key(&snapshot, &query),
            Some(baseline)
        );
        let mut normalized = request.clone();
        normalized.kind = SessionKind::Transcode { height: 180 };
        normalized.hdr10 = true;
        normalized.dv_processing_destination = Some(DvDestination::Profile81);
        assert!(matches!(
            TranscodeManager::vod_dv_processing_from_snapshot(&snapshot, &normalized)
                .expect("normalized"),
            DvSelection::KeepExisting(DvFallbackReason::AwaitingFirstWindow)
        ));
        for profile in [None, Some(0), Some(5), Some(8)] {
            snapshot.file.dolby_vision.profile = profile;
            assert!(TranscodeManager::processed_catalog_destination(&snapshot, &query).is_none());
            assert!(matches!(
                TranscodeManager::vod_dv_processing_from_snapshot(&snapshot, &normalized)
                    .expect("named decline"),
                DvSelection::KeepExisting(DvFallbackReason::UnsupportedProfileOrBase)
            ));
        }
        snapshot.file.dolby_vision.profile = Some(7);
        snapshot.file.dolby_vision.el_present = Some(false);
        assert!(TranscodeManager::processed_catalog_destination(&snapshot, &query).is_none());
        snapshot.file.dolby_vision.el_present = None;
        assert!(
            manager.processed_hint_key(&snapshot, &query).is_some(),
            "unknown EL still needs held-window proof"
        );
        snapshot
            .settings
            .insert(keys::DV_CONVERT.into(), "0".into());
        assert!(manager.processed_hint_key(&snapshot, &query).is_none());
        assert!(matches!(
            TranscodeManager::vod_dv_processing_from_snapshot(&snapshot, &normalized)
                .expect("policy"),
            DvSelection::KeepExisting(DvFallbackReason::ConversionForbidden)
        ));
        snapshot
            .settings
            .insert(keys::DV_CONVERT.into(), "1".into());
        query.copy_contract = Some((false, true, false));
        request.kind = SessionKind::Copy {
            aac: false,
            preserve_dolby_vision: true,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        };
        assert!(manager.processed_hint_key(&snapshot, &query).is_none());
        assert!(matches!(
            TranscodeManager::vod_dv_processing_from_snapshot(&snapshot, &request).expect("native"),
            DvSelection::KeepExisting(DvFallbackReason::NativeCompatible)
        ));
        query.copy_contract = None;
        assert!(
            manager.processed_hint_key(&snapshot, &query).is_none(),
            "numeric transcode is HDR10, not FEL-only P81"
        );
        snapshot
            .settings
            .insert(keys::DV_HDR_PROCESSING.into(), "1".into());
        assert!(manager.processed_hint_key(&snapshot, &query).is_some());
        query.caps.audio_sinks.retain(|sink| sink.codec != "aac");
        query.audio_claim = AudioClaim::from_caps(&query.caps).expect("changed claim");
        assert!(
            manager.processed_hint_key(&snapshot, &query).is_none(),
            "cannot invent AAC support"
        );
    }

    #[tokio::test]
    async fn processed_catalog_scope_canonicalizes_audio_without_aliasing_changed_contracts() {
        let base = crate::test_tempdir().expect("processed query scope");
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let (file, _) = macos_test_sdr_source(&store).await;
        store
            .put_setting(keys::DV_HDR_PROCESSING, "1")
            .await
            .expect("processing preference");
        let manager = TranscodeManager::new(
            Arc::clone(&store),
            base.path().join("work"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let mut snapshot = store
            .playback_planning_snapshot(file.id, &QUALITY_PLANNING_KEYS)
            .await
            .expect("snapshot")
            .expect("file");
        snapshot.file.dolby_vision.profile = Some(7);
        snapshot.file.dolby_vision.bl_compat_id = Some(1);
        snapshot.file.dolby_vision.level = Some(6);
        snapshot.file.dolby_vision.rpu_present = Some(true);
        snapshot.file.dolby_vision.el_present = Some(true);
        snapshot.file.audio_streams = vec![plurx_core::domain::AudioStream {
            stream_id: None,
            sample_entry: None,
            commentary: false,
            descriptions: false,
            profile: None,
            index: 0,
            codec: "ac3".into(),
            channels: Some(6),
            sample_rate: Some(48_000),
            channel_layout: Some("5.1".into()),
            language: None,
            title: None,
            default: true,
        }];
        let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(serde_json::json!({
            "v":2, "video":[{"codec":"hevc","profiles":["main10"],"present":["hdr10"]}],
            "containers":["mp4"],"transports":["hls"],"hls_hevc_sample_entries":["hvc1"],"audio":["aac"],
            "audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000],"passthrough":false}]
        })).expect("caps");
        let mut query = crate::media_pool::QualityCatalogRequest {
            audio_claim: plurx_core::playback::audio::AudioClaim::from_caps(&caps).expect("claim"),
            audio_delivery: None,
            copy_contract: None,
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            caps,
            audio_index: Some(0),
            audio_offset_ms: 0,
            subtitle_burn: None,
            presentation: Presentation::Vod,
        };
        let baseline = manager
            .processed_hint_key(&snapshot, &query)
            .expect("canonical scope");
        let delivery = plurx_core::playback::audio::resolve_audio(
            snapshot.file.audio_streams.first(),
            &query.audio_claim.as_ref().expect("claim").profile(),
            plurx_core::playback::audio::AudioRoute::EncodedVod,
            0,
        );
        query.audio_delivery = Some(delivery);
        query.audio_delivery.as_mut().expect("resolved").reason = "same byte contract".into();
        assert_eq!(
            manager.processed_hint_key(&snapshot, &query),
            Some(baseline)
        );
        if let plurx_core::playback::audio::AudioAction::Encode { bitrate_kbps, .. } =
            &mut query.audio_delivery.as_mut().expect("resolved").action
        {
            *bitrate_kbps += 32;
        } else {
            panic!("fixture must resolve encoded AAC");
        }
        assert_ne!(
            manager.processed_hint_key(&snapshot, &query),
            Some(baseline),
            "changed retained bytes cannot alias"
        );
        let mut muxed_snapshot = snapshot.clone();
        muxed_snapshot.file.audio_streams[0].codec = "truehd".into();
        let selected = muxed_snapshot.file.audio_streams.first();
        let mut muxed_query = query.clone();
        muxed_query.caps.audio.push("truehd".into());
        muxed_query
            .caps
            .hls_audio_sample_entries
            .push("mlpa".into());
        let muxed_claim =
            plurx_core::playback::audio::AudioClaim::for_muxed_copy(&muxed_query.caps, selected, 0)
                .expect("valid caps")
                .expect("qualified muxed claim");
        let copied_audio = plurx_core::playback::audio::resolve_audio(
            selected,
            &muxed_claim.profile(),
            muxed_claim.muxed_copy_route(),
            0,
        );
        assert_eq!(copied_audio.muxed_fmp4_copy_codec(), Some("truehd"));
        let ordinary_claim = plurx_core::playback::audio::AudioClaim::from_caps(&muxed_query.caps)
            .expect("valid caps");
        let alternative = manager
            .candidate_audio_options(
                &muxed_snapshot.file,
                ordinary_claim.as_ref(),
                Some(&copied_audio),
                Presentation::Vod,
                TranscodeOptions {
                    audio_index: Some(0),
                    ..Default::default()
                },
            )
            .expect("retained muxed audio must not exclude the ordinary encoded alternative");
        let alternative_audio = alternative.audio.expect("encoded alternative audio");
        assert!(alternative_audio.transcodes());
        assert_eq!(alternative_audio.codec(), Some("aac"));
        muxed_query.audio_claim = Some(muxed_claim);
        muxed_query.audio_delivery = Some(copied_audio);
        muxed_query.copy_contract = Some((false, false, false));
        let canonical = TranscodeManager::processed_catalog_query(&muxed_snapshot, &muxed_query)
            .expect("an encoded candidate can project the muxed copy's audio claim");
        assert_eq!(canonical.audio_claim, ordinary_claim);
        assert_eq!(canonical.copy_contract, muxed_query.copy_contract);
        let audio = canonical.audio_delivery.expect("encoded audio");
        assert!(audio.transcodes());
        assert_eq!(audio.codec(), Some("aac"));
        assert!(muxed_query
            .audio_claim
            .as_ref()
            .expect("original claim")
            .muxed_copy
            .is_some());

        query.audio_delivery = None;
        query
            .audio_claim
            .as_mut()
            .expect("claim")
            .decoders
            .push("ac3".into());
        assert_ne!(
            manager.processed_hint_key(&snapshot, &query),
            Some(baseline),
            "changed claim stays bound"
        );
        query.copy_contract = Some((false, true, false));
        assert!(
            manager.processed_hint_key(&snapshot, &query).is_none(),
            "native DV cannot gain a processed HDR10 descriptor"
        );
        query.copy_contract = None;
        snapshot
            .settings
            .insert(keys::DV_HDR_PROCESSING.into(), "0".into());
        assert!(
            manager.processed_hint_key(&snapshot, &query).is_none(),
            "saved off preference removes projection"
        );
    }

    #[test]
    fn processed_descriptions_keep_rung_identities_and_require_fresh_exact_production() {
        let hints = ProcessedCandidateHints::default();
        let proofs = crate::vodencode::CandidateProductionProofs::default();
        let make = |digest, height| {
            let mut candidate = crate::transcode::continuous_test_candidate_context(
                CandidateId::for_recipe_digest(digest),
                digest,
                height,
            )
            .selected_candidate;
            candidate.processed_dv = true;
            candidate.planned_codec = Some("hevc".into());
            candidate.grade = OutputGrade::Hdr10;
            candidate
        };
        let first = make([3; 32], 480);
        let second = make([4; 32], 720);
        hints.remember([1; 32], &first);
        hints.remember([1; 32], &second);
        let cold = hints.project([1; 32], &proofs);
        assert_eq!(
            cold.len(),
            2,
            "one query keeps both qualified recipe identities"
        );
        assert!(cold
            .iter()
            .all(|row| !row.playable() && !row.complete_cache));
        assert!(cold.iter().any(|row| row.id == first.id));
        assert!(cold.iter().any(|row| row.id == second.id));
        assert!(
            hints.project([2; 32], &proofs).is_empty(),
            "different query has no descriptor"
        );
        proofs.record_for_test(
            second.recipe_digest,
            crate::vodencode::ActiveProductionEvidence {
                milli_realtime: 1220,
                active_ms: 3282,
                completed_segments: 2,
                observed_at: Instant::now(),
            },
        );
        let warm = hints.project([1; 32], &proofs);
        assert!(warm
            .iter()
            .find(|row| row.id == second.id)
            .expect("second identity")
            .playable());
        assert!(!warm
            .iter()
            .find(|row| row.id == first.id)
            .expect("first identity")
            .playable());
        proofs.record_for_test(
            second.recipe_digest,
            crate::vodencode::ActiveProductionEvidence {
                milli_realtime: 1220,
                active_ms: 3282,
                completed_segments: 2,
                observed_at: Instant::now() - Duration::from_secs(16),
            },
        );
        assert!(hints
            .project([1; 32], &proofs)
            .iter()
            .all(|row| !row.playable()));
        for value in 5..80 {
            hints.remember([value; 32], &make([value; 32], 720));
        }
        assert_eq!(hints.rows.lock().expect("bounded descriptors").len(), 64);
        assert!(
            hints.project([1; 32], &proofs).is_empty(),
            "old descriptors evict without keeping resources"
        );
        hints
            .rows
            .lock()
            .expect("bounded descriptors")
            .back_mut()
            .expect("latest")
            .qualified_at = Instant::now() - Duration::from_secs(7201);
        assert!(
            hints.project([79; 32], &proofs).is_empty(),
            "read cannot renew descriptive expiry"
        );
    }

    /// 2026-12-28, Breaking Dawn Part 2: a start that left the soundtrack to
    /// the server had its finished FEL successor withdrawn, because the trial
    /// named track 0 and the kept query still named none.
    #[test]
    fn a_processed_trial_keeps_a_query_that_names_the_soundtrack_it_resolved() {
        let original: SessionRequest = serde_json::from_value(serde_json::json!({
            "file_id": 1, "playback_id": "unnamed-soundtrack", "automatic": true,
            "kind": {"kind": "transcode", "height": 2160}, "start_seconds": 0.0,
            "audio_offset_ms": 0, "hdr10": true, "presentation": "vod"
        }))
        .expect("bounded request");
        assert_eq!(original.audio_index, None);
        let caps: plurx_core::playback::DeviceCaps =
            serde_json::from_value(serde_json::json!({"v": 2})).expect("caps");
        let ask = ProcessedUpgradeAsk::accepted(
            caps.clone(),
            2160,
            OutputGrade::Hdr10,
            true,
            crate::media_pool::QualityCatalogRequest {
                file_id: 1,
                source_size: 1,
                source_mtime: 1,
                caps: caps.clone(),
                audio_index: None,
                audio_offset_ms: 0,
                audio_claim: None,
                audio_delivery: None,
                subtitle_burn: None,
                presentation: Presentation::Vod,
                copy_contract: Some((true, true, true)),
            },
        );
        let trial = SessionRequest {
            audio_index: Some(0),
            ..original
        };
        let mut candidate = crate::transcode::continuous_test_candidate_context(
            CandidateId::for_recipe_digest([4; 32]),
            [4; 32],
            2160,
        )
        .selected_candidate;
        candidate.processed_dv = true;
        let staged = |catalog_query| crate::media_sessions::CandidateCatalogContext {
            caps: caps.clone(),
            candidate: candidate.clone(),
            binding: crate::media_pool::PlanningBinding {
                generation: 1,
                source_digest: "source".into(),
            },
            catalog_query,
        };
        assert!(
            staged(ask.catalog_query.clone())
                .validated_catalog_query(&trial, 1, 1)
                .is_none(),
            "the control exchange refuses a query that names another track"
        );
        let kept = staged(TranscodeManager::processed_trial_query(&ask, &trial))
            .validated_catalog_query(&trial, 1, 1)
            .expect("the staged recipe agrees with its own request");
        assert_eq!(kept.audio_index, Some(0));
        assert_eq!(
            kept.copy_contract,
            Some((true, true, true)),
            "the original copy scope is kept"
        );
    }

    #[tokio::test]
    async fn serialized_processed_candidate_requires_new_admitted_qualification() {
        let base = crate::test_tempdir().expect("processed restore");
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let manager = TranscodeManager::new(
            store,
            base.path().join("work"),
            plurx_core::transcode::EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let request: SessionRequest = serde_json::from_value(serde_json::json!({
            "file_id": 1, "playback_id": "processed-restore", "automatic": true,
            "kind": {"kind": "transcode", "height": 720}, "start_seconds": 0.0,
            "audio_offset_ms": 0, "hdr10": true, "presentation": "vod"
        }))
        .expect("bounded request");
        let mut candidate = crate::transcode::continuous_test_candidate_context(
            CandidateId::for_recipe_digest([4; 32]),
            [4; 32],
            720,
        )
        .selected_candidate;
        candidate.processed_dv = true;
        candidate.planned_codec = Some("hevc".into());
        candidate.grade = OutputGrade::Hdr10;
        let catalog = crate::media_sessions::CandidateCatalogContext {
            caps: serde_json::from_value(serde_json::json!({"v": 2})).expect("caps"),
            candidate,
            binding: crate::media_pool::PlanningBinding {
                generation: 1,
                source_digest: "source".into(),
            },
            catalog_query: None,
        };
        let restored =
            serde_json::from_slice(&serde_json::to_vec(&catalog).expect("durable descriptor"))
                .expect("restored descriptor");
        let error = manager
            .restore_catalog_context(
                &request,
                &restored,
                catalog.candidate.id,
                1,
                1,
                None,
                tokio::time::Instant::now() + Duration::from_secs(2),
            )
            .await
            .expect_err("description cannot restore an executable credit");
        assert!(
            !error.is_incompatible(),
            "absence of live owner qualification is unavailable"
        );
        assert!(error
            .to_string()
            .contains("fresh admitted owner qualification"));
    }
    /// The Man with the Bag on a TCL tablet: a 3840x1600 scope source, and an
    /// H.264 decoder that measured High at 1920x1080 plus a sibling entry (a
    /// Constrained High level Android could not name) that stated only its
    /// height. The width-less entry used to admit the 2592x1080 rung, which
    /// Media3 then refused before the first frame; it is bounded by the
    /// document's measured width, and the 1728x720 rung stays compatible.
    #[tokio::test]
    async fn widthless_decoder_entry_cannot_admit_a_scope_rung_wider_than_the_measured_decoder() {
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let mut document = macos_test_sdr_document();
        let video = &mut document["streams"][0];
        video["codec_name"] = serde_json::json!("h264");
        video["profile"] = serde_json::json!("High");
        video["width"] = serde_json::json!(3840);
        video["height"] = serde_json::json!(1600);
        let (file, facts) = test_sdr_source_with(&store, document).await;
        let base = crate::test_tempdir().expect("work");
        let manager = TranscodeManager::new(
            Arc::clone(&store),
            base.path().join("work"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        )
        .with_cache(
            base.path().join("cache"),
            "synthetic-ffmpeg".into(),
            "synthetic".into(),
        );
        let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(serde_json::json!({
            "v":2,"containers":["mp4"],"transports":["hls"],
            "video":[
                {"codec":"h264","profiles":["high"],"present":["sdr"],"max_width":1920,"max_height":1080,
                 "max_frame_rate":{"numerator":60,"denominator":1}},
                {"codec":"h264","present":["sdr"],"max_height":1080}
            ]
        }))
        .expect("tablet capabilities");
        for (height, width, compatible) in [(1080, 2592, false), (720, 1728, true)] {
            let plan = manager
                .resolve_movie_plan_with_facts(
                    &file,
                    &TranscodeOptions {
                        target_height: height,
                        ..TranscodeOptions::default()
                    },
                    Encoder::Software,
                    &facts,
                    &AttemptRestrictions::none(),
                )
                .expect("scope plan");
            assert_eq!(
                (
                    plan.output_contract().effective_width(),
                    plan.output_contract().effective_height()
                ),
                (Some(width), u32::try_from(height).ok()),
                "fixture: the scope rung keeps the source aspect"
            );
            assert_eq!(
                encoded_client_compatible(&caps, &plan, &facts),
                compatible,
                "{width}x{height}"
            );
        }
    }

    /// An HEVC source whose stored probe has no scan type, and a manager bound
    /// to a scripted FFprobe that answers for it.
    #[cfg(unix)]
    struct HevcScanFixture {
        root: tempfile::TempDir,
        media: PathBuf,
        probe_path: PathBuf,
        store: Arc<dyn Store>,
        snapshot: plurx_core::store::PlaybackPlanningSnapshot,
        manager: TranscodeManager,
        caps: plurx_core::playback::DeviceCaps,
    }

    #[cfg(unix)]
    async fn hevc_scan_fixture(case: &str) -> HevcScanFixture {
        use plurx_core::{
            domain::{ItemKind, LibraryKind, NewItem, NewLibrary},
            transcode::{
                MacosProcessingAvailability, MacosProcessingContext, MacosProcessingIdentity,
            },
        };
        use std::os::unix::fs::MetadataExt;
        let root = crate::test_tempdir().expect("fixture root");
        let media = root.path().join("source.mkv");
        std::fs::write(&media, b"bounded HEVC fixture").expect("source");
        let metadata = std::fs::metadata(&media).expect("metadata");
        let mut document = macos_test_sdr_document();
        let video = &mut document["streams"][0];
        video.as_object_mut().expect("stream").remove("field_order");
        video["width"] = serde_json::json!(3840);
        video["height"] = serde_json::json!(2160);
        video["profile"] = serde_json::json!("Main 10");
        video["pix_fmt"] = serde_json::json!("yuv420p10le");
        video["color_transfer"] = serde_json::json!("smpte2084");
        video["color_primaries"] = serde_json::json!("bt2020");
        video["color_space"] = serde_json::json!("bt2020nc");
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let library = store
            .create_library(&NewLibrary {
                name: "scan".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "fixture".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let id = store
            .upsert_file(
                item,
                media.to_str().expect("path"),
                i64::try_from(metadata.len()).expect("size"),
                metadata.mtime(),
                &plurx_core::scan::probe::parse_probe_json(&document),
            )
            .await
            .expect("file");
        store
            .put_setting(keys::HWACCEL, "videotoolbox")
            .await
            .expect("backend");
        let snapshot = store
            .playback_planning_snapshot(id, &QUALITY_PLANNING_KEYS)
            .await
            .expect("snapshot")
            .expect("source");
        let mut configuration: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../crates/plurx-core/tests/fixtures/hevc-progressive-configuration.json"
        ))
        .expect("captured PTL");
        if case == "missing" {
            configuration["streams"][0]
                .as_object_mut()
                .expect("stream")
                .remove("extradata");
        }
        if case == "contradictory" {
            let data = configuration["streams"][0]["extradata"]
                .as_str()
                .expect("data")
                .replace("b000", "f000");
            configuration["streams"][0]["extradata"] = serde_json::json!(data);
        }
        std::fs::write(root.path().join("document.json"), document.to_string()).expect("document");
        std::fs::write(
            root.path().join("configuration.json"),
            configuration.to_string(),
        )
        .expect("configuration");
        let probe_path = root.path().join("ffprobe-scan");
        crate::write_test_executable(
            &probe_path,
            r#"#!/bin/sh
if test "$1" = "-version"; then printf '%s\n' 'ffprobe version hevc-catalog'; exit 0; fi
touch "$PLURX_TEST_PROBE_PATH.invoked"
test ! -e "$PLURX_TEST_PROBE_PATH.blocked" || exit 71
test ! -e "$PLURX_TEST_PROBE_PATH.slow" || sleep 5
if test -e "$PLURX_TEST_PROBE_PATH.outlasting"; then case "$*" in *-show_data*) ;; *)
  if test -e "$PLURX_TEST_PROBE_PATH.collections"; then again=1; fi
  echo collection >> "$PLURX_TEST_PROBE_PATH.collections"
  test -z "$again" || sleep 30
  until test -e "$PLURX_TEST_PROBE_PATH.released"; do sleep 0.05; done;;
esac; fi
case "$*" in *-show_data*) cat "$(dirname "$PLURX_TEST_PROBE_PATH")/configuration.json";;
*) cat "$(dirname "$PLURX_TEST_PROBE_PATH")/document.json";; esac
"#,
            0o755,
        );
        let probe = crate::decode_facts::DecodeProbeIdentity::discover_fixture(
            probe_path.to_str().expect("probe path"),
        )
        .await
        .expect("bound parser");
        let manager = TranscodeManager::new(
            Arc::clone(&store),
            root.path().join("work"),
            EncoderCaps {
                videotoolbox: true,
                ..Default::default()
            },
            Pipeline::Cpu,
        )
        .with_cache(
            root.path().join("cache"),
            "fixture-ffmpeg".into(),
            "fixture".into(),
        )
        .with_decoders(vec!["hevc".into()])
        .with_decode_probe(Some(probe));
        let identity = MacosProcessingIdentity::new(
            "1".repeat(64),
            "2".repeat(64),
            "3".repeat(64),
            "4".repeat(64),
            "fixture".into(),
            "arm64".into(),
            "fixture".into(),
        )
        .expect("identity");
        manager
            .macos_video_probe
            .publish_context_for_test(&MacosProcessingContext::new(
                true,
                identity,
                MacosProcessingAvailability::Available,
                MacosProcessingAvailability::Available,
            ));
        manager.set_macos_video_processing_enabled(case != "off");
        let caps = serde_json::from_value(serde_json::json!({"v":2,"containers":["mp4"],"transports":["hls"],"video":[{"codec":"h264","present":["sdr"]}]})).expect("caps");
        HevcScanFixture {
            root,
            media,
            probe_path,
            store,
            snapshot,
            manager,
            caps,
        }
    }

    /// A source whose scan always takes longer than one catalogue stage. Every
    /// start used to cancel the check it had waited for and begin another, so
    /// no number of retries could reach a verdict.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_source_check_slower_than_the_catalog_deadline_serves_a_later_start() {
        let mut fixture = hevc_scan_fixture("progressive").await;
        // Room for a loaded machine; the starts keep their own deadline.
        fixture.manager.source_scans.budget = Duration::from_secs(60);
        let manager = &fixture.manager;
        let caps = &fixture.caps;
        std::fs::write(fixture.probe_path.with_extension("outlasting"), b"")
            .expect("every collection outlasts the stage");
        let start = |snapshot: plurx_core::store::PlaybackPlanningSnapshot| async move {
            manager
                .quality_catalog_from_snapshot_with_probe_policy(
                    &snapshot,
                    caps,
                    None,
                    0,
                    None,
                    Presentation::Vod,
                    None,
                    None,
                    None,
                    None,
                    None,
                    true,
                    None,
                )
                .await
        };
        let first = start(fixture.snapshot.clone()).await;
        assert!(first.source_facts_pending, "unfinished is not a refusal");
        assert!(first
            .candidates
            .iter()
            .all(|row| row.route != CandidateRoute::Encode));

        // The collection the first start gave up on finishes now. One begun
        // by a later start never would inside a catalogue stage.
        std::fs::write(fixture.probe_path.with_extension("released"), b"")
            .expect("release the first collection");
        let mut retries = 0;
        let ready = loop {
            let snapshot = fixture
                .store
                .playback_planning_snapshot(fixture.snapshot.file.id, &QUALITY_PLANNING_KEYS)
                .await
                .expect("snapshot")
                .expect("source");
            let catalog = start(snapshot).await;
            if !catalog.source_facts_pending {
                break catalog;
            }
            retries += 1;
            assert!(retries < 20, "retries must reach the verdict");
        };
        assert!(
            ready
                .candidates
                .iter()
                .any(|row| row.route == CandidateRoute::Encode),
            "the later start has an encode to play: {:?}",
            ready.candidates
        );
        let collections = std::fs::read_to_string(fixture.probe_path.with_extension("collections"))
            .expect("recorded collections");
        assert_eq!(
            collections.lines().count(),
            1,
            "one check served both starts"
        );
        let stored = fixture
            .store
            .get_file_probe_json(fixture.snapshot.file.id)
            .await
            .expect("stored probe")
            .expect("probe document");
        let facts = TranscodeManager::quality_facts_from_probe(
            &fixture.snapshot.file,
            &serde_json::from_str(&stored).expect("document"),
        )
        .expect("stored facts");
        assert_ne!(facts.scan_type(), plurx_core::domain::ScanType::Unknown);
    }

    /// Hardware acceptance: stored Unknown must not advertise CPU while the
    /// fresh held-source plan proves progressive and selects Metal.
    #[cfg(unix)]
    #[tokio::test]
    async fn hevc_catalog_and_prepared_source_share_refined_scan_recipe() {
        for case in [
            "progressive",
            "off",
            "missing",
            "contradictory",
            "collection_error",
            "slow_copy",
        ] {
            let HevcScanFixture {
                root: _root,
                media,
                probe_path,
                store: _store,
                snapshot,
                manager,
                caps,
            } = hevc_scan_fixture(case).await;
            if case == "slow_copy" {
                let copy_caps = serde_json::from_value(serde_json::json!({"v":2,"containers":["mp4"],"transports":["hls"],"video":[{"codec":"hevc","present":["pq"]},{"codec":"h264","present":["sdr"]}]})).expect("HDR copy caps");
                std::fs::write(probe_path.with_extension("slow"), b"").expect("slow collection");
                let stored = manager
                    .quality_catalog_from_snapshot_with_probe_policy(
                        &snapshot,
                        &copy_caps,
                        None,
                        0,
                        None,
                        Presentation::Vod,
                        None,
                        None,
                        None,
                        None,
                        None,
                        false,
                        None,
                    )
                    .await;
                assert!(stored
                    .candidates
                    .iter()
                    .any(|row| row.route == CandidateRoute::Remux));
                assert!(!probe_path.with_extension("invoked").exists());
                // Before any catalogue check, which would keep the probe lane.
                let handle = Arc::new(std::fs::File::open(&media).expect("held source"));
                let error = manager
                    .probe_vod_source_with_budget(
                        &snapshot.file,
                        handle,
                        Duration::from_millis(300),
                        false,
                        manager.decode_probe_identity.identity(),
                    )
                    .await
                    .err()
                    .expect("the slow held-source check runs out of time");
                assert!(is_source_proof_pending_error(&error), "{error}");
                assert!(vod_refusal(&error).is_none(), "{error}");
                let progress = std::sync::Mutex::new(Vec::new());
                let timed = tokio::time::timeout(
                    Duration::from_secs(2),
                    manager.quality_candidates_from_snapshot_progress(
                        &snapshot,
                        &copy_caps,
                        None,
                        0,
                        None,
                        Presentation::Vod,
                        None,
                        Some(&progress),
                        None,
                    ),
                )
                .await;
                if let Ok(rows) = timed {
                    assert!(
                        rows.iter().any(|row| row.route == CandidateRoute::Remux),
                        "an inner deadline may finish first, preserving the remux offer"
                    );
                }
                let copied = progress
                    .lock()
                    .expect("progress")
                    .iter()
                    .find(|row| row.route == CandidateRoute::Remux)
                    .cloned()
                    .expect("valid remux is emitted before the slow encode probe");
                let restored = tokio::time::timeout(
                    Duration::from_secs(2),
                    manager.quality_candidates_from_snapshot_progress(
                        &snapshot,
                        &copy_caps,
                        None,
                        0,
                        None,
                        Presentation::Vod,
                        None,
                        None,
                        Some(&copied),
                    ),
                )
                .await
                .expect("restoring remux skips the scan probe");
                assert!(restored
                    .iter()
                    .any(|row| row.recipe_digest == copied.recipe_digest));
                // Running out of time is "not known yet", never a verdict on
                // the title or a request to rescan it.
                let timed_out = manager
                    .quality_catalog_from_snapshot_with_probe_policy(
                        &snapshot,
                        &copy_caps,
                        None,
                        0,
                        None,
                        Presentation::Vod,
                        None,
                        None,
                        None,
                        None,
                        None,
                        true,
                        None,
                    )
                    .await;
                assert!(timed_out.source_facts_pending);
                continue;
            }
            if case == "collection_error" {
                std::fs::write(probe_path.with_extension("blocked"), b"").expect("fail collection");
                let failed = manager
                    .quality_candidates_from_snapshot_progress(
                        &snapshot,
                        &caps,
                        None,
                        0,
                        None,
                        Presentation::Vod,
                        None,
                        None,
                        None,
                    )
                    .await;
                assert!(
                    failed.iter().all(|row| row.route != CandidateRoute::Encode),
                    "a failed collection cannot offer an unstable CPU recipe"
                );
                let handle = Arc::new(std::fs::File::open(&media).expect("held source"));
                let error = manager
                    .probe_vod_source_once(
                        &snapshot.file,
                        handle,
                        manager.decode_probe_identity.identity(),
                    )
                    .await
                    .err()
                    .expect("the refused held-source check fails");
                assert_eq!(
                    vod_refusal(&error).map(|(code, _)| code),
                    Some("vod_source_rescan_required"),
                    "a check that ran and failed still asks for a rescan"
                );
                std::fs::remove_file(probe_path.with_extension("blocked"))
                    .expect("restore collection");
            }
            let rows = manager
                .quality_candidates_from_snapshot_progress(
                    &snapshot,
                    &caps,
                    None,
                    0,
                    None,
                    Presentation::Vod,
                    None,
                    None,
                    None,
                )
                .await;
            let row = rows
                .iter()
                .find(|row| {
                    row.route == CandidateRoute::Encode
                        && row.target_height == 1080
                        && row.grade == OutputGrade::Sdr
                        && row.normalized_geometry
                })
                .unwrap_or_else(|| panic!("1080 SDR offer for {case}: {rows:?}"));
            let context = TranscodeManager::candidate_context(row);
            let mut options = manager.live_lookup_options(
                manager.rate_control_snapshot(),
                Encoder::VideoToolbox,
                &snapshot.file,
                1080,
                0.0,
                None,
                None,
                None,
                OutputGrade::Sdr,
            );
            options.normalized_geometry = row.normalized_geometry;
            options.output_codec =
                TranscodeManager::selected_output_codec(Some(&context), Encoder::VideoToolbox);
            let handle = Arc::new(std::fs::File::open(&media).expect("held source"));
            let fresh = manager
                .probe_vod_source_once(
                    &snapshot.file,
                    Arc::clone(&handle),
                    manager.decode_probe_identity.identity(),
                )
                .await
                .expect("fresh verification")
                .expect("bound parser");
            let plan = manager
                .resolve_vod_prepared_source(
                    &snapshot.file,
                    &options,
                    Encoder::VideoToolbox,
                    handle,
                    fresh,
                    None,
                )
                .await
                .expect("canonical prepared-source plan");
            manager
                .validate_prepared_candidate_recipe(
                    &plan,
                    Presentation::Vod,
                    TranscodeManager::vod_reorder_from_snapshot(&snapshot),
                    &context,
                )
                .unwrap_or_else(|error| panic!("catalog/preparation equality for {case}: {error}"));
            let expected = if matches!(case, "progressive" | "collection_error") {
                Pipeline::VtToneMapMetal
            } else {
                Pipeline::Cpu
            };
            assert_eq!(plan.options().pipeline, expected, "{case}");
        }
    }

    #[tokio::test]
    async fn macos_hevc_negotiation_requires_hls_profile_and_observed_encoder_graph() {
        use plurx_core::transcode::{
            MacosProcessingAvailability, MacosProcessingContext, MacosProcessingGraph,
            MacosProcessingIdentity, VideoCodec,
        };
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let (file, facts) = macos_test_sdr_source(&store).await;
        let base = crate::test_tempdir().expect("work");
        let manager = TranscodeManager::new(
            store,
            base.path().join("work"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let identity = MacosProcessingIdentity::new(
            "1".repeat(64),
            "2".repeat(64),
            "3".repeat(64),
            "4".repeat(64),
            "synthetic".into(),
            "arm64".into(),
            "synthetic".into(),
        )
        .expect("identity");
        let observed = MacosProcessingContext::new(
            false,
            identity,
            MacosProcessingAvailability::Unavailable,
            MacosProcessingAvailability::Unavailable,
        )
        .with_graph(
            MacosProcessingGraph::HevcSdrHost,
            MacosProcessingAvailability::Available,
        );
        manager
            .macos_video_probe
            .publish_context_for_test(&observed);
        manager.set_macos_hevc_output_enabled(true);
        let exact: plurx_core::playback::DeviceCaps = serde_json::from_value(serde_json::json!({"v":2,"hls_hevc_sample_entries":["hvc1"],"containers":["mp4"],"transports":["hls"],"video":[{"codec":"hevc","profiles":["main"],"present":["sdr"]}]})).expect("exact HLS claim");
        let mut options = TranscodeOptions {
            effective_rate_control: EffectiveRateControl::Vbr,
            ..TranscodeOptions::default()
        };
        manager.negotiate_macos_output_codec(
            Some(&exact),
            Encoder::VideoToolbox,
            Presentation::Vod,
            &file,
            Some(&facts),
            &mut options,
        );
        assert_eq!(options.output_codec, Some(VideoCodec::Hevc));
        assert!(!manager.macos_video_processing_enabled());
        for missing in 0..10 {
            let mut caps = exact.clone();
            match missing {
                0 => {
                    caps.hls_hevc_sample_entries = None;
                    caps.progressive_hevc_sample_entries = Some(vec!["hvc1".into()]);
                }
                1 => caps.hls_hevc_sample_entries = Some(vec![]),
                2 => caps.hls_hevc_sample_entries = Some(vec!["hev1".into()]),
                3 => caps.transports.clear(),
                4 => caps.video[0].profiles.clear(),
                5 => caps.video[0].present.clear(),
                6 => caps.video[0].max_height = Some(100),
                7 => {
                    caps.video[0].max_frame_rate =
                        Some(plurx_core::playback::caps::DecoderFrameRate {
                            numerator: 23,
                            denominator: 1,
                        })
                }
                8 => caps.video[0].max_bitrate_bps = Some(500_000),
                _ => caps.containers.clear(),
            }
            options.output_codec = None;
            manager.negotiate_macos_output_codec(
                Some(&caps),
                Encoder::VideoToolbox,
                Presentation::Vod,
                &file,
                Some(&facts),
                &mut options,
            );
            assert_eq!(options.output_codec, None, "missing proof {missing}");
        }
        options.output_codec = None;
        manager.negotiate_macos_output_codec(
            Some(&exact),
            Encoder::VideoToolbox,
            Presentation::Live,
            &file,
            Some(&facts),
            &mut options,
        );
        assert_eq!(
            options.output_codec, None,
            "MP4 claim does not authorize rolling MPEG-TS"
        );
        for unsupported in ["rotated", "hdr", "unknown_range"] {
            let mut document = macos_test_sdr_document();
            let stream = &mut document["streams"][0];
            match unsupported {
                "rotated" => stream["side_data_list"][0]["rotation"] = serde_json::json!(90),
                "hdr" => {
                    stream["profile"] = serde_json::json!("Main 10");
                    stream["pix_fmt"] = serde_json::json!("yuv420p10le");
                    stream["color_transfer"] = serde_json::json!("smpte2084");
                    stream["color_primaries"] = serde_json::json!("bt2020");
                    stream["color_space"] = serde_json::json!("bt2020nc");
                }
                _ => stream["color_range"] = serde_json::Value::Null,
            }
            let incompatible = DecodeFacts::from_ffprobe_json(
                &document,
                plurx_core::transcode::DecodeSourceIdentity::from_sha256("a".repeat(64))
                    .expect("identity"),
            )
            .expect("facts");
            options.output_codec = None;
            manager.negotiate_macos_output_codec(
                Some(&exact),
                Encoder::VideoToolbox,
                Presentation::Vod,
                &file,
                Some(&incompatible),
                &mut options,
            );
            assert_eq!(
                options.output_codec, None,
                "incompatible source retains H264: {unsupported}"
            );
            assert!(
                manager
                    .resolve_movie_plan_with_facts(
                        &file,
                        &options,
                        Encoder::VideoToolbox,
                        &incompatible,
                        &AttemptRestrictions::none()
                    )
                    .is_ok(),
                "incumbent source remains encodable: {unsupported}"
            );
        }
        manager.set_macos_hevc_output_enabled(false);
        options.output_codec = None;
        manager.negotiate_macos_output_codec(
            Some(&exact),
            Encoder::VideoToolbox,
            Presentation::Vod,
            &file,
            Some(&facts),
            &mut options,
        );
        assert_eq!(options.output_codec, None);
    }

    #[tokio::test]
    async fn exact_hevc_candidate_rejects_legacy_h264_before_producer_construction() {
        use plurx_core::{
            store::SqliteStore,
            transcode::{
                MacosProcessingAvailability, MacosProcessingContext, MacosProcessingGraph,
                MacosProcessingIdentity, VideoCodec,
            },
        };
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let (file, facts) = macos_test_sdr_source(&store).await;
        let base = crate::test_tempdir().expect("work");
        let manager = TranscodeManager::new(
            Arc::clone(&store),
            base.path().join("work"),
            EncoderCaps {
                videotoolbox: true,
                ..EncoderCaps::default()
            },
            Pipeline::Cpu,
        )
        .with_cache(
            base.path().join("cache"),
            "synthetic-ffmpeg".into(),
            "synthetic".into(),
        )
        .with_decoders(vec!["hevc".into()]);
        let identity = MacosProcessingIdentity::new(
            "1".repeat(64),
            "2".repeat(64),
            "3".repeat(64),
            "4".repeat(64),
            "synthetic".into(),
            "arm64".into(),
            "synthetic".into(),
        )
        .expect("identity");
        let context = MacosProcessingContext::new(
            false,
            identity,
            MacosProcessingAvailability::Unavailable,
            MacosProcessingAvailability::Unavailable,
        )
        .with_graph(
            MacosProcessingGraph::HevcSdrHost,
            MacosProcessingAvailability::Available,
        );
        manager.macos_video_probe.publish_context_for_test(&context);
        manager.set_macos_hevc_output_enabled(true);
        store
            .put_setting(keys::HWACCEL, "videotoolbox")
            .await
            .expect("preference");
        let snapshot = store
            .playback_planning_snapshot(file.id, &QUALITY_PLANNING_KEYS)
            .await
            .expect("snapshot")
            .expect("file");
        let caps = serde_json::from_value(serde_json::json!({"v":2,"hls_hevc_sample_entries":["hvc1"],"containers":["mp4"],"transports":["hls"],"video":[{"codec":"h264","present":["sdr"]},{"codec":"hevc","profiles":["main"],"present":["sdr"]}]})).expect("caps");
        let rows = manager
            .quality_candidates_from_snapshot_progress(
                &snapshot,
                &caps,
                None,
                0,
                None,
                Presentation::Vod,
                None,
                None,
                None,
            )
            .await;
        let hevc_row = rows
            .iter()
            .find(|row| {
                row.route == CandidateRoute::Encode
                    && row.normalized_geometry
                    && row.planned_codec.as_deref() == Some("hevc")
                    && row.decoder_compatible
            })
            .expect("compatible finite HEVC offer");
        assert!(
            rows.iter().any(|row| row.route == CandidateRoute::Encode
                && row.target_height == hevc_row.target_height
                && row.normalized_geometry
                && row.planned_codec.as_deref() == Some("h264")
                && row.decoder_compatible),
            "same rung retains the AVC offer"
        );
        let restored = manager
            .quality_candidates_from_snapshot_progress(
                &snapshot,
                &caps,
                None,
                0,
                None,
                Presentation::Vod,
                None,
                None,
                Some(hevc_row),
            )
            .await;
        assert!(
            restored
                .iter()
                .any(|row| row.recipe_digest == hevc_row.recipe_digest
                    && row.planned_codec.as_deref() == Some("hevc")),
            "selected server recipe survives catalog reconstruction"
        );
        let mut options = TranscodeOptions {
            target_height: 144,
            output_codec: Some(VideoCodec::Hevc),
            effective_rate_control: EffectiveRateControl::Vbr,
            ..TranscodeOptions::default()
        };
        let exact = manager
            .resolve_movie_plan_with_facts(
                &file,
                &options,
                Encoder::VideoToolbox,
                &facts,
                &AttemptRestrictions::none(),
            )
            .expect("exact HEVC plan");
        let digest = manager
            .candidate_recipe_digest(&exact, Presentation::Vod, false)
            .expect("digest");
        let candidate = QualityCandidate {
            processed_dv: false,
            id: CandidateId::for_recipe_digest(digest),
            recipe_digest: digest,
            route: CandidateRoute::Encode,
            planned_codec: Some("hevc".into()),
            normalized_geometry: false,
            width: exact.output_contract().effective_width().expect("width"),
            height: exact.output_contract().effective_height().expect("height"),
            target_height: 144,
            average_bps: None,
            peak_bps: None,
            grade: OutputGrade::Sdr,
            decoder_compatible: true,
            complete_cache: false,
            sustainable: false,
        };
        let context = TranscodeManager::candidate_context(&candidate);
        // Reconstruction reads the authenticated selected row, never runs the
        // codec preference again and never upgrades the separate AVC offer.
        assert_eq!(
            TranscodeManager::selected_output_codec(Some(&context), Encoder::VideoToolbox),
            Some(VideoCodec::Hevc)
        );
        let mut avc = candidate.clone();
        avc.planned_codec = Some("h264".into());
        assert_eq!(
            TranscodeManager::selected_output_codec(
                Some(&TranscodeManager::candidate_context(&avc)),
                Encoder::VideoToolbox
            ),
            None
        );
        avc.planned_codec = Some("future_codec".into());
        assert_eq!(
            TranscodeManager::selected_output_codec(
                Some(&TranscodeManager::candidate_context(&avc)),
                Encoder::VideoToolbox
            ),
            None
        );
        assert_eq!(
            manager
                .validate_prepared_candidate_recipe(&exact, Presentation::Vod, false, &context)
                .expect("new worker accepts exact codec"),
            digest
        );
        // An older worker ignores the additive HLS capability and retains its
        // H264 encoder. Existing full recipe equality must reject that result.
        options.output_codec = None;
        let legacy = manager
            .resolve_movie_plan_with_facts(
                &file,
                &options,
                Encoder::VideoToolbox,
                &facts,
                &AttemptRestrictions::none(),
            )
            .expect("legacy H264 plan");
        assert_eq!(legacy.output_contract().output_codec(), "h264");
        let error = manager
            .validate_prepared_candidate_recipe(&legacy, Presentation::Vod, false, &context)
            .expect_err("old worker must reject before constructing producer");
        assert!(error.contains("candidate_recipe_changed"));
        // The recipe is the job's own, so a queued preparation that meets this
        // refusal stops at once; only another error is worth an attempt.
        use crate::background_jobs::PreparationError;
        assert_eq!(
            TranscodeManager::unresolved_preparation(error),
            PreparationError::Stop("candidate_recipe_changed")
        );
        for retried in [
            "reading the source failed: candidate_recipe_changed".to_owned(),
            vod_refusal_error("vod_source_rescan_required", "the source moved"),
        ] {
            assert_eq!(
                TranscodeManager::unresolved_preparation(retried.clone()),
                PreparationError::Retry(retried)
            );
        }
    }

    #[tokio::test]
    async fn dv_choices_are_atomic_and_cannot_grant_an_unqualified_worker_route() {
        use plurx_core::{
            domain::{ItemKind, LibraryKind, NewItem, NewLibrary},
            store::SqliteStore,
            transcode::dv_processing::{DvFallbackReason as Reason, DvSelection},
        };
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let library = store
            .create_library(&NewLibrary {
                name: "dv-choice".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "bounded control".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let parsed = plurx_core::scan::probe::parse_probe_json(&serde_json::json!({
            "streams":[{"index":0,"codec_type":"video","codec_name":"hevc", "profile":"Main 10",
                "width":64,"height":64,"pix_fmt":"yuv420p10le",
                "side_data_list":[{"side_data_type":"DOVI configuration record",
                    "dv_profile":7,"dv_level":1,"dv_bl_signal_compatibility_id":6,
                    "el_present_flag":1,"rpu_present_flag":1}]}]
        }));
        let id = store
            .upsert_file(item, "/sanitized/dv-choice.mkv", 1234, 123, &parsed)
            .await
            .expect("file");
        let initial = store
            .playback_planning_snapshot(id, &QUALITY_PLANNING_KEYS)
            .await
            .expect("snapshot")
            .expect("source");
        let prefs = TranscodeManager::vod_dv_preferences_from_snapshot(&initial);
        assert!(!prefs.hdr_processing && !prefs.fel_reencode && prefs.conversion_permitted);
        let mut request: SessionRequest = serde_json::from_value(serde_json::json!({
            "file_id":id,"playback_id":"dv-choice","automatic":false,
            "kind":{"kind":"transcode","height":64},"start_seconds":0.0,
            "audio_offset_ms":0,"hdr10":true,"presentation":"vod"
        }))
        .expect("request");
        assert!(matches!(
            TranscodeManager::vod_dv_processing_from_snapshot(&initial, &request).expect("route"),
            DvSelection::KeepExisting(Reason::PreferenceDisabled)
        ));
        store
            .put_setting(keys::DV_HDR_PROCESSING, "1")
            .await
            .expect("HDR preference");
        store
            .put_setting(keys::DV_FEL_REENCODE, "0")
            .await
            .expect("FEL preference");
        store
            .put_setting(keys::DV_CONVERT, "0")
            .await
            .expect("conversion permission");
        let hdr = store
            .playback_planning_snapshot(id, &QUALITY_PLANNING_KEYS)
            .await
            .expect("snapshot")
            .expect("source");
        let prefs = TranscodeManager::vod_dv_preferences_from_snapshot(&hdr);
        assert!(prefs.hdr_processing && !prefs.fel_reencode && !prefs.conversion_permitted);
        assert_eq!(prefs.planning_input_generation, hdr.generation);
        assert!(hdr.generation > initial.generation);
        assert!(
            !TranscodeManager::vod_dv_preferences_from_snapshot(&initial).hdr_processing,
            "an attached rendition retains its atomic saved choices"
        );
        assert_ne!(
            crate::media_pool::PlanningBinding::from_snapshot(&initial),
            crate::media_pool::PlanningBinding::from_snapshot(&hdr)
        );
        let mut same_revision = initial.clone();
        same_revision.settings = hdr.settings.clone();
        assert_eq!(
            crate::media_pool::PlanningBinding::from_snapshot(&initial),
            crate::media_pool::PlanningBinding::from_snapshot(&same_revision),
            "unavailable processing intent must preserve the ordinary worker binding"
        );
        assert!(
            matches!(
                TranscodeManager::vod_dv_processing_from_snapshot(&hdr, &request)
                    .expect("HDR route"),
                DvSelection::KeepExisting(Reason::AwaitingFirstWindow)
            ),
            "HDR processing does not depend on DV conversion permission, nor grant qualification"
        );
        request.kind = SessionKind::Copy {
            aac: false,
            preserve_dolby_vision: true,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        };
        assert!(matches!(
            TranscodeManager::vod_dv_processing_from_snapshot(&hdr, &request)
                .expect("native route"),
            DvSelection::KeepExisting(Reason::NativeCompatible)
        ));
        request.kind = SessionKind::Copy {
            aac: false,
            preserve_dolby_vision: true,
            convert_dolby_vision: true,
            dual_layer_as_copied: false,
        };
        store
            .put_setting(keys::DV_FEL_REENCODE, "1")
            .await
            .expect("FEL preference");
        let fel = store
            .playback_planning_snapshot(id, &QUALITY_PLANNING_KEYS)
            .await
            .expect("snapshot")
            .expect("source");
        assert!(matches!(
            TranscodeManager::vod_dv_processing_from_snapshot(&fel, &request).expect("P8.1 route"),
            DvSelection::KeepExisting(Reason::ConversionForbidden)
        ));
        store
            .put_setting(keys::DV_CONVERT, "1")
            .await
            .expect("conversion permission");
        let allowed = store
            .playback_planning_snapshot(id, &QUALITY_PLANNING_KEYS)
            .await
            .expect("snapshot")
            .expect("source");
        assert!(
            matches!(
                TranscodeManager::vod_dv_processing_from_snapshot(&allowed, &request)
                    .expect("P8.1 route"),
                DvSelection::KeepExisting(Reason::AwaitingFirstWindow)
            ),
            "saved choices and scanner flags cannot grant a runtime qualification"
        );
    }

    /// A request that offers a split and the muxed TrueHD copy is identified
    /// with the muxed one. An issued split, and an encode, keep only the
    /// ordinary claim, and both must still find their own candidate again.
    #[tokio::test]
    async fn a_candidate_offered_with_a_muxed_copy_restores_without_that_authority() {
        use plurx_core::playback::audio::AudioClaim;

        use plurx_core::{
            domain::{ItemKind, LibraryKind, NewItem, NewLibrary},
            store::SqliteStore,
        };
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let library = store
            .create_library(&NewLibrary {
                name: "reorder".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "synthetic".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let probe = serde_json::json!({"format":{"duration":"10.0"}, "streams":[
            {"index":0, "codec_type":"video", "codec_name":"h264", "profile":"High",
             "width":1920, "height":1080, "sample_aspect_ratio":"1:1", "pix_fmt":"yuv420p",
             "avg_frame_rate":"24/1", "r_frame_rate":"24/1", "color_transfer":"bt709"},
            {"index":1, "codec_type":"audio", "codec_name":"truehd", "channels":8,
             "sample_rate":"48000"}
        ]});
        let parsed = plurx_core::scan::probe::parse_probe_json(&probe);
        // A copy is identified with the exact source object it opens.
        let base = crate::test_tempdir().expect("work");
        let source = base.path().join("offers-both.mkv");
        std::fs::write(&source, b"source").expect("source");
        let metadata = std::fs::metadata(&source).expect("source metadata");
        let mtime = metadata
            .modified()
            .expect("mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("unix mtime")
            .as_secs() as i64;
        let id = store
            .upsert_file(
                item,
                source.to_str().expect("path"),
                metadata.len() as i64,
                mtime,
                &parsed,
            )
            .await
            .expect("file");
        store
            .put_setting(keys::HWACCEL, "software")
            .await
            .expect("preference");
        let snapshot = store
            .playback_planning_snapshot(id, &QUALITY_PLANNING_KEYS)
            .await
            .expect("snapshot")
            .expect("source");
        let manager = TranscodeManager::new(
            Arc::clone(&store),
            base.path().join("work"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        )
        .with_cache(
            base.path().join("cache"),
            "synthetic-ffmpeg".into(),
            "synthetic".into(),
        );
        let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(serde_json::json!({
            "v":2, "video":[{"codec":"h264", "decode":true, "present":["sdr"]}],
            "audio":["aac", "truehd"],
            "audio_sinks":[{"codec":"truehd", "max_channels":8, "passthrough":true,
                "sample_rates_hz":[48000]}],
            "hls_audio_sample_entries":["mlpa", "mp4a.A9"],
            "hls_truehd_sample_entry":"mlpa",
            "containers":["mp4", "hls"], "transports":["hls"]
        }))
        .expect("caps");
        let offered = AudioClaim::for_muxed_copy(&caps, snapshot.file.audio_streams.first(), 0)
            .expect("valid caps")
            .expect("claim");
        assert!(offered.muxed_copy.is_some());
        let settled = offered.clone().without_muxed_copy();
        let query = crate::media_pool::QualityCatalogRequest {
            file_id: id,
            source_size: snapshot.file.size,
            source_mtime: snapshot.file.mtime,
            caps: caps.clone(),
            audio_index: Some(1),
            audio_offset_ms: 0,
            subtitle_burn: None,
            presentation: Presentation::Vod,
            audio_claim: Some(offered),
            audio_delivery: None,
            copy_contract: Some((false, false, false)),
        };
        let rows = manager
            .quality_catalog_from_snapshot_progress(
                &snapshot,
                &caps,
                query.audio_index,
                0,
                None,
                Presentation::Vod,
                query.copy_contract,
                None,
                query.audio_claim.as_ref(),
                None,
                None,
            )
            .await
            .candidates;
        let request = |kind| SessionRequest {
            subtitle_burn_pq: false,
            split_audio: matches!(kind, SessionKind::Copy { .. }),
            vod_copy_layout: None,
            rolling_hls_layout: None,
            source_telemetry: None,
            speaker_atmos_source: None,
            dv_processing_destination: None,
            retain_output: None,
            dv_refit_digest: None,
            continuous_media: None,
            vod_only: false,
            passive_vod: false,
            finite_bitrate_limit_bps: None,
            quality_catalog: None,
            candidate_context: None,
            accepted_processed_ask: None,
            hdr10plus_known_peak: false,
            file_id: id,
            playback_id: "offers-both".into(),
            request_id: Some("00000000-0000-4000-8000-0000000000f3".into()),
            control_sequence: None,
            automatic: true,
            previous_session_id: None,
            reopen_reason: None,
            kind,
            start_seconds: 0.0,
            audio_index: Some(1),
            audio_delivery: None,
            audio_claim: settled.clone(),
            subtitle_burn: None,
            audio_offset_ms: 0,
            hdr10: false,
            presentation: Presentation::Vod,
            block_budget_secs: None,
            transport: None,
        };
        for route in [CandidateRoute::Remux, CandidateRoute::Encode] {
            let candidate = rows
                .iter()
                .find(|row| row.route == route)
                .unwrap_or_else(|| panic!("{route:?} row"))
                .clone();
            let kind = if route == CandidateRoute::Remux {
                // The split recipe's provisional audio, not the muxed copy's.
                SessionKind::Copy {
                    aac: true,
                    preserve_dolby_vision: false,
                    convert_dolby_vision: false,
                    dual_layer_as_copied: false,
                }
            } else {
                SessionKind::Transcode {
                    height: i64::from(candidate.target_height),
                }
            };
            let mut envelope = crate::media_sessions::RemoteStartRequest {
                retained_output_receiver: None,
                retained_output: None,
                candidate_id: Some(candidate.id),
                candidate_catalog: Some(crate::media_sessions::CandidateCatalogContext {
                    caps: caps.clone(),
                    candidate: candidate.clone(),
                    binding: crate::media_pool::PlanningBinding::from_snapshot(&snapshot),
                    catalog_query: Some(query.clone()),
                }),
                presentation_target: None,
                decoder_caps: Some(
                    crate::playback_control::DecoderCapsSnapshot::from_device_caps(&caps, 1)
                        .expect("decoder snapshot"),
                ),
                protocol_version: crate::media_pool::PROTOCOL_VERSION,
                incarnation_id: "00000000-0000-4000-8000-0000000000f3".into(),
                principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                    user_id: 7,
                },
                source_size: snapshot.file.size,
                source_mtime: snapshot.file.mtime,
                typeless_playlist: true,
                library_channel: None,
                request: request(kind),
            };
            assert!(envelope.is_valid(), "{route:?}: the durable recipe reopens");
            manager
                .restore_candidate_context(&mut envelope)
                .await
                .unwrap_or_else(|error| panic!("{route:?}: {error:?}"));
            let context = envelope
                .request
                .candidate_context
                .as_ref()
                .expect("context");
            assert_eq!(context.selected_candidate.id, candidate.id, "{route:?}");
            assert_eq!(envelope.request.audio_claim, settled, "{route:?}");

            // Only that authority may differ.
            envelope.request.audio_claim = None;
            assert!(!envelope.is_valid(), "{route:?}: another claim is refused");
        }
    }

    #[tokio::test]
    async fn encoded_vod_reorder_choice_is_exact_across_catalog_evidence_and_restore() {
        use plurx_core::{
            domain::{ItemKind, LibraryKind, NewItem, NewLibrary},
            store::SqliteStore,
        };
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let library = store
            .create_library(&NewLibrary {
                name: "reorder".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "synthetic".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        // HEVC source/H264 client cannot take the copy branch that attests an
        // executable. Only the existing bounded -bsfs catalog probe is needed.
        let probe = serde_json::json!({"format":{"duration":"10.0"}, "streams":[{
            "index":0, "codec_type":"video", "codec_name":"hevc", "profile":"Main",
            "width":1280, "height":720, "sample_aspect_ratio":"1:1", "pix_fmt":"yuv420p",
            "avg_frame_rate":"30/1", "r_frame_rate":"30/1", "color_transfer":"bt709",
            "side_data_list":[{"side_data_type":"Display Matrix", "rotation":0,
                "displaymatrix":"00000000: 65536 0 0\n00000001: 0 65536 0\n00000002: 0 0 1073741824\n"}]
        }]});
        let parsed = plurx_core::scan::probe::parse_probe_json(&probe);
        let id = store
            .upsert_file(item, "/sanitized/reorder.mkv", 1234, 123, &parsed)
            .await
            .expect("file");
        store
            .put_setting(keys::HWACCEL, "software")
            .await
            .expect("preference");
        store
            .put_setting("playback.vod_reorder_frames", "0")
            .await
            .expect("off");
        let off_snapshot = store
            .playback_planning_snapshot(id, &QUALITY_PLANNING_KEYS)
            .await
            .expect("snapshot")
            .expect("source");
        // 31 settings plus the two limit-provenance keys the frozen
        // capacity authority reads (8ddae0e39).
        assert_eq!(QUALITY_PLANNING_KEYS.len(), 33);
        assert!(QUALITY_PLANNING_KEYS.contains(&keys::DV_DISPLAY_TARGET));
        assert!(
            QUALITY_PLANNING_KEYS.len() <= plurx_core::store::PLANNING_SNAPSHOT_KEYS_MAX,
            "one planning snapshot binds at most PLANNING_SNAPSHOT_KEYS_MAX keys"
        );
        for always_on in [
            "playback.display_aware_auto",
            "transcode.content_aware_encoding",
            keys::VOD_ROLLING_RETENTION,
        ] {
            assert!(!QUALITY_PLANNING_KEYS.contains(&always_on), "{always_on}");
        }
        assert!(QUALITY_PLANNING_KEYS.contains(&"playback.vod_reorder_frames"));
        assert!(!TranscodeManager::vod_reorder_from_snapshot(&off_snapshot));
        let base = crate::test_tempdir().expect("work");
        let manager = TranscodeManager::new(
            Arc::clone(&store),
            base.path().join("work"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        )
        .with_cache(
            base.path().join("cache"),
            "synthetic-ffmpeg".into(),
            "synthetic".into(),
        )
        .with_decoders(vec!["hevc".into()]);
        let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(serde_json::json!({
            "v":2, "video":[{"codec":"h264", "decode":true, "present":["sdr"]}],
            "audio":["aac"],
            "audio_sinks":[{"codec":"aac", "max_channels":2, "sample_rates_hz":[48000]}],
            "transports":["hls"]
        }))
        .expect("caps");
        let off_rows = manager
            .quality_candidates_from_snapshot_progress(
                &off_snapshot,
                &caps,
                None,
                0,
                None,
                Presentation::Vod,
                None,
                None,
                None,
            )
            .await;
        let off = off_rows
            .iter()
            .find(|row| {
                row.route == CandidateRoute::Encode
                    && row.normalized_geometry
                    && row.target_height == 720
                    && row.grade == OutputGrade::Sdr
            })
            .expect("off encoded row")
            .clone();
        let mut on_snapshot = off_snapshot.clone();
        on_snapshot
            .settings
            .insert("playback.vod_reorder_frames".into(), "2".into());
        // Equal generations/source facts still cannot alias effective choices.
        assert_ne!(
            crate::media_pool::PlanningBinding::from_snapshot(&off_snapshot),
            crate::media_pool::PlanningBinding::from_snapshot(&on_snapshot)
        );
        let on_rows = manager
            .quality_candidates_from_snapshot_progress(
                &on_snapshot,
                &caps,
                None,
                0,
                None,
                Presentation::Vod,
                None,
                None,
                Some(&off),
            )
            .await;
        let on = on_rows
            .iter()
            .find(|row| {
                row.target_height == off.target_height
                    && row.normalized_geometry == off.normalized_geometry
                    && row.grade == off.grade
            })
            .expect("on encoded row")
            .clone();
        assert_ne!(off.recipe_digest, on.recipe_digest);
        assert_ne!(off.id, on.id);
        manager.candidate_production_proofs.record_for_test(
            off.recipe_digest,
            crate::vodencode::ActiveProductionEvidence {
                milli_realtime: 1500,
                active_ms: 2000,
                completed_segments: 2,
                observed_at: std::time::Instant::now(),
            },
        );
        assert_eq!(
            manager.candidate_production_proof(off.recipe_digest),
            Some(1500)
        );
        assert_eq!(manager.candidate_production_proof(on.recipe_digest), None);
        let (measured_off, measured_on) =
            crate::vodserve::retained::test_reorder_candidate_cost_isolation(&off, &on).await;
        assert_eq!(measured_off, off.recipe_digest);
        assert!(
            measured_on.is_none(),
            "the other digest cannot inherit a complete artifact's cost"
        );

        let file = &off_snapshot.file;
        let (encoder, grade) = manager
            .encoder_and_grade_for_with_preference(
                file,
                false,
                i64::from(off.target_height),
                false,
                "software",
            )
            .await
            .expect("software");
        let mut options = manager.live_lookup_options(
            manager.rate_control_snapshot(),
            encoder,
            file,
            i64::from(off.target_height),
            0.0,
            None,
            None,
            None,
            grade,
        );
        options.normalized_geometry = true;
        let claim = plurx_core::playback::audio::AudioClaim::from_caps(&caps).expect("claim");
        options = manager
            .candidate_audio_options(file, claim.as_ref(), None, Presentation::Vod, options)
            .expect("audio");
        let facts = TranscodeManager::quality_facts_from_snapshot(&off_snapshot).expect("facts");
        let plan = manager
            .resolve_movie_plan_with_facts(
                file,
                &options,
                encoder,
                &facts,
                &AttemptRestrictions::none(),
            )
            .expect("plan");
        let context = TranscodeManager::candidate_context(&off);
        assert_eq!(
            manager
                .validate_prepared_candidate_recipe(
                    &plan,
                    Presentation::Vod,
                    TranscodeManager::vod_reorder_from_snapshot(&off_snapshot),
                    &context
                )
                .expect("accepted preparation seam"),
            off.recipe_digest
        );
        assert!(manager
            .validate_prepared_candidate_recipe(&plan, Presentation::Vod, true, &context)
            .is_err());
        assert_eq!(
            manager
                .candidate_recipe_digest(&plan, Presentation::Live, false)
                .expect("rolling"),
            manager
                .candidate_recipe_digest(&plan, Presentation::Live, true)
                .expect("rolling unchanged")
        );
        let mut reopened = off_snapshot.clone();
        reopened.generation += 1;
        assert_ne!(
            crate::media_pool::PlanningBinding::from_snapshot(&off_snapshot),
            crate::media_pool::PlanningBinding::from_snapshot(&reopened)
        );
        let reopened_rows = manager
            .quality_candidates_from_snapshot_progress(
                &reopened,
                &caps,
                None,
                0,
                None,
                Presentation::Vod,
                None,
                None,
                Some(&off),
            )
            .await;
        assert!(reopened_rows
            .iter()
            .any(|row| row.id == off.id && row.recipe_digest == off.recipe_digest));
        for value in ["", "0", "1", " 2", "garbage"] {
            let mut snapshot = off_snapshot.clone();
            snapshot
                .settings
                .insert("playback.vod_reorder_frames".into(), value.into());
            assert!(!TranscodeManager::vod_reorder_from_snapshot(&snapshot));
        }
        let request = SessionRequest {
            subtitle_burn_pq: false,
            split_audio: false,
            vod_copy_layout: None,
            rolling_hls_layout: None,
            source_telemetry: None,
            speaker_atmos_source: None,
            dv_processing_destination: None,
            retain_output: None,
            dv_refit_digest: None,
            continuous_media: None,
            vod_only: false,
            passive_vod: false,
            finite_bitrate_limit_bps: None,
            quality_catalog: None,
            candidate_context: None,
            accepted_processed_ask: None,
            hdr10plus_known_peak: false,
            file_id: id,
            playback_id: "reorder".into(),
            request_id: Some("00000000-0000-4000-8000-0000000000f3".into()),
            control_sequence: None,
            automatic: true,
            previous_session_id: None,
            reopen_reason: None,
            kind: SessionKind::Transcode { height: 720 },
            start_seconds: 0.0,
            audio_index: None,
            audio_delivery: None,
            audio_claim: claim,
            subtitle_burn: None,
            audio_offset_ms: 0,
            hdr10: false,
            presentation: Presentation::Vod,
            block_budget_secs: None,
            transport: None,
        };
        let mut envelope = crate::media_sessions::RemoteStartRequest {
            retained_output_receiver: None,
            retained_output: None,
            candidate_catalog: Some(crate::media_sessions::CandidateCatalogContext {
                caps: caps.clone(),
                candidate: off.clone(),
                binding: crate::media_pool::PlanningBinding::from_snapshot(&off_snapshot),
                catalog_query: None,
            }),
            candidate_id: Some(off.id),
            presentation_target: None,
            decoder_caps: Some(
                crate::playback_control::DecoderCapsSnapshot::from_device_caps(&caps, 1)
                    .expect("decoder snapshot"),
            ),
            protocol_version: crate::media_pool::PROTOCOL_VERSION,
            incarnation_id: "00000000-0000-4000-8000-0000000000f3".into(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            source_size: file.size,
            source_mtime: file.mtime,
            typeless_playlist: true,
            library_channel: None,
            request,
        };
        assert!(
            envelope.is_valid(),
            "actual worker envelope bounds apply to the synthetic metadata"
        );
        manager
            .restore_candidate_context(&mut envelope)
            .await
            .expect("same choice restore");
        let held = manager
            .vod_preparation_snapshot(&envelope.request, file)
            .await
            .expect("actual restored carrier");
        assert!(!TranscodeManager::vod_reorder_from_snapshot(&held));
        let encoded = serde_json::to_value(&envelope).expect("strict worker JSON");
        assert!(encoded["request"].get("candidate_context").is_none());
        assert!(encoded["request"].get("quality_catalog").is_none());
        assert!(encoded["request"].get("planning_snapshot").is_none());
        let mut extra_wire_choice = encoded.clone();
        extra_wire_choice["reorder_frames"] = serde_json::json!(true);
        assert!(
            serde_json::from_value::<crate::media_sessions::RemoteStartRequest>(extra_wire_choice)
                .is_err(),
            "the strict worker wire cannot inject a second choice authority"
        );
        let mut wire: crate::media_sessions::RemoteStartRequest =
            serde_json::from_value(encoded).expect("strict restore");
        assert!(
            wire.request.candidate_context.is_none(),
            "serde cannot mint private authority"
        );
        manager
            .restore_candidate_context(&mut wire)
            .await
            .expect("same wire binding reconstructs authority");
        let mut fallback = wire.request.clone();
        fallback
            .candidate_context
            .as_mut()
            .expect("context")
            .planning_snapshot = None;
        assert!(!TranscodeManager::vod_reorder_from_snapshot(
            &manager
                .vod_preparation_snapshot(&fallback, file)
                .await
                .expect("real atomic fallback")
        ));
        let mut mismatched_file = file.clone();
        mismatched_file.mtime += 1;
        assert!(manager
            .vod_preparation_snapshot(&wire.request, &mismatched_file)
            .await
            .is_err());
        let mut unbound = wire.request.clone();
        unbound
            .candidate_context
            .as_mut()
            .expect("context")
            .planning_binding = None;
        assert!(
            manager
                .vod_preparation_snapshot(&unbound, file)
                .await
                .is_err(),
            "held but unbound is not authority"
        );
        unbound
            .candidate_context
            .as_mut()
            .expect("context")
            .planning_snapshot = None;
        assert!(
            manager
                .vod_preparation_snapshot(&unbound, file)
                .await
                .is_err(),
            "absence of both carrier and binding cannot mint candidate authority"
        );
        store
            .put_setting("playback.vod_reorder_frames", "2")
            .await
            .expect("current on");
        assert!(manager
            .restore_candidate_context(&mut wire)
            .await
            .expect_err("stale off binding refuses")
            .is_incompatible());
        assert!(
            manager
                .vod_preparation_snapshot(&fallback, file)
                .await
                .is_err(),
            "fallback cannot replace accepted choice"
        );
        let current = store
            .playback_planning_snapshot(id, &QUALITY_PLANNING_KEYS)
            .await
            .expect("current")
            .expect("source");
        envelope.candidate_id = Some(on.id);
        envelope.candidate_catalog = Some(crate::media_sessions::CandidateCatalogContext {
            caps,
            candidate: on.clone(),
            binding: crate::media_pool::PlanningBinding::from_snapshot(&current),
            catalog_query: None,
        });
        envelope.request.candidate_context = None;
        manager
            .restore_candidate_context(&mut envelope)
            .await
            .expect("same on choice restore");
        let held = manager
            .vod_preparation_snapshot(&envelope.request, file)
            .await
            .expect("on carrier");
        assert!(TranscodeManager::vod_reorder_from_snapshot(&held));
        assert_eq!(
            envelope
                .request
                .candidate_context
                .as_ref()
                .expect("restored")
                .recipe_digest,
            on.recipe_digest
        );

        // Extend this still-unexecuted control, rather than relabelling any
        // historical manual pass as automatic authority. All fixtures below
        // are metadata-only: no encoder or media producer is opened.
        use plurx_core::store::background_jobs::*;
        struct CarrierAuthority;
        #[plurx_core::cluster::coordination::cluster_job_async_trait]
        impl plurx_core::cluster::coordination::ClusterJobAuthority for CarrierAuthority {
            async fn may_run_cluster_jobs(&self) -> bool {
                true
            }
        }
        async fn claimed_metadata(
            store: &Arc<dyn Store>,
            file: &plurx_core::domain::MediaFile,
            carrier: Option<serde_json::Value>,
        ) -> (BackgroundJob, crate::background_jobs::ActiveBackgroundJob) {
            let now = crate::media_sessions::unix_ms();
            let id = uuid::Uuid::new_v4().to_string();
            let payload = JobPayload::CopyOutputPrepare {
                copy_output_version: 1,
                file_id: file.id,
                source_generation: "metadata:1".into(),
                source_size: file.size,
                source_mtime: file.mtime,
                source_object_version: "metadata:1".into(),
                policy_generation: "copy_output_v1".into(),
                intent: CopyOutputIntent {
                    target_node_id: "synthetic".into(),
                    audio_index: None,
                    audio_offset_ms: 0,
                    audio_claim: Some(plurx_core::playback::audio::AudioClaim {
                        muxed_copy: None,
                        hls_truehd_sample_entry: None,
                        decoders: vec!["aac".into()],
                        sinks: vec![],
                    }),
                    audio_delivery: plurx_core::playback::audio::AudioDelivery {
                        source_index: None,
                        action: plurx_core::playback::audio::AudioAction::None,
                        downmix: None,
                        reason: "no_audio".into(),
                    },
                    aac: false,
                    preserve_dolby_vision: false,
                    convert_dolby_vision: false,
                    grade: OutputGrade::Sdr,
                    hdr10_requested: false,
                    normalized_geometry: true,
                    profile: None,
                    width: 1280,
                    height: 720,
                    video_identity: "a".repeat(64),
                    pipeline_identity: "b".repeat(64),
                },
                candidate_catalog: carrier,
                scratch_bytes: 4096,
                reason: "recent_demand".into(),
            };
            store
                .enqueue_job(EnqueueJob {
                    id: id.clone(),
                    payload,
                    dedupe_key: id.clone(),
                    priority: 1,
                    not_before_ms: now,
                    now_ms: now,
                    request: JobRequest {
                        scope: "copy_output_prepare".into(),
                        request_id: id.clone(),
                        request_digest: "c".repeat(64),
                        consumer_kind: "copy_output".into(),
                        consumer_ref: file.id.to_string(),
                        target_node_id: Some("synthetic".into()),
                        deadline_ms: None,
                        retain_identity: false,
                    },
                })
                .await
                .expect("metadata enqueue");
            let claimed = match store
                .claim_job(ClaimJob {
                    job_id: id,
                    expected_revision: 0,
                    node_id: "synthetic".into(),
                    boot_id: uuid::Uuid::new_v4().to_string(),
                    claim_id: uuid::Uuid::new_v4().to_string(),
                    kind: JobKind::CopyOutputPrepare,
                    payload_version: 1,
                    now_ms: now,
                    dispatched_at_ms: now,
                })
                .await
                .expect("metadata claim")
            {
                ClaimOutcome::Claimed { job } => *job,
                other => panic!("metadata claim {other:?}"),
            };
            let active = crate::background_jobs::ActiveBackgroundJob::start(
                Arc::clone(store),
                Arc::new(CarrierAuthority),
                claimed.token.clone().expect("token"),
                tokio::time::Instant::now() + Duration::from_secs(10),
                JobKind::CopyOutputPrepare,
            )
            .await
            .expect("metadata fence");
            (claimed, active)
        }
        let mut queued = envelope.request.clone();
        queued
            .candidate_context
            .as_mut()
            .expect("actual on context")
            .owner_node_id = Some("synthetic".into());
        let carrier = manager
            .queued_candidate_catalog(&queued, file, "synthetic")
            .await
            .expect("actual enqueue authority")
            .expect("carrier");
        let decoded: crate::media_sessions::CandidateCatalogContext =
            serde_json::from_value(carrier.clone()).expect("strict canonical parser");
        assert_eq!(decoded.candidate.id, on.id);
        assert_eq!(
            decoded.binding,
            crate::media_pool::PlanningBinding::from_snapshot(&current)
        );
        let (job, active) = claimed_metadata(&store, file, Some(carrier.clone())).await;
        assert_eq!(
            TranscodeManager::claimed_preparation_file(
                store.as_ref(),
                file.id,
                file.size,
                file.mtime,
                &active.fence()
            )
            .await
            .expect("matching claimed row")
            .expect("present")
            .id,
            file.id
        );
        let mut restored = queued.clone();
        restored.candidate_context = None;
        assert!(manager
            .restore_queued_candidate(
                &mut restored,
                file,
                Some(&carrier),
                Some((on.id, on.recipe_digest)),
                "synthetic",
                &active.fence(),
                Instant::now() + Duration::from_secs(2)
            )
            .await
            .expect("actual queued restore"));
        assert_eq!(
            restored
                .candidate_context
                .as_ref()
                .expect("restored")
                .recipe_digest,
            on.recipe_digest
        );
        assert!(TranscodeManager::vod_reorder_from_snapshot(
            restored
                .candidate_context
                .as_ref()
                .expect("held authority")
                .planning_snapshot
                .as_ref()
                .expect("snapshot")
        ));
        // A selected Remux descriptor with unavailable actual source must
        // preserve typed availability from THAT enumeration, not a separate
        // preflight. This sanitized metadata fixture has no physical source.
        let mut unavailable_catalog = decoded.clone();
        unavailable_catalog.candidate.route = CandidateRoute::Remux;
        unavailable_catalog.caps.video[0].codec = "hevc".into();
        let mut unavailable_request = queued.clone();
        unavailable_request.candidate_context = None;
        unavailable_request.kind = SessionKind::Copy {
            aac: false,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        };
        // Keep the recorded provenance consistent with the edited descriptor
        // (2f33da401 refuses a catalog whose caps disagree with its query), so
        // only the absence of the physical source is under test here.
        if let Some(query) = unavailable_catalog.catalog_query.as_mut() {
            query.caps = unavailable_catalog.caps.clone();
            query.copy_contract = unavailable_request.kind.copy_contract();
        }
        let unavailable = serde_json::to_value(unavailable_catalog).expect("bounded descriptor");
        let error = manager
            .restore_queued_candidate(
                &mut unavailable_request,
                file,
                Some(&unavailable),
                None,
                "synthetic",
                &active.fence(),
                Instant::now() + Duration::from_secs(2),
            )
            .await
            .expect_err("actual source unavailable retries");
        assert!(!error.is_empty());
        assert!(unavailable_request.candidate_context.is_none());
        let still_claimed = store
            .background_job(&job.id)
            .await
            .expect("readback")
            .expect("row");
        assert_eq!(
            still_claimed.state,
            JobState::Running,
            "unavailability never Stops the claim"
        );
        assert_eq!(still_claimed.failed_attempts, 0);
        assert!(!manager
            .restore_catalog_context(
                &queued,
                &decoded,
                on.id,
                file.size,
                file.mtime,
                None,
                tokio::time::Instant::now() - Duration::from_millis(1)
            )
            .await
            .expect_err("expired inherited deadline")
            .is_incompatible());
        let mut expired_envelope = envelope.clone();
        expired_envelope.request.candidate_context = None;
        assert!(!manager
            .restore_candidate_context_with_deadline(
                &mut expired_envelope,
                tokio::time::Instant::now() - Duration::from_millis(1),
                None,
            )
            .await
            .expect_err("entry retains expired ingress deadline")
            .is_incompatible());
        assert!(
            expired_envelope.request.candidate_context.is_none(),
            "expired entry mints no authority"
        );
        manager
            .restore_candidate_context(&mut expired_envelope)
            .await
            .expect("existing bounded test wrapper still restores current authority");
        assert_eq!(
            expired_envelope
                .request
                .candidate_context
                .as_ref()
                .expect("restored")
                .recipe_digest,
            on.recipe_digest
        );
        // Actual source/catalog restoration loses process-private dispatch
        // ownership on the wire. Only current ordinary eligible source authority
        // may restore it, without changing the audio claim or recipe.
        let restored = expired_envelope
            .request
            .candidate_context
            .as_ref()
            .expect("restored")
            .clone();
        assert!(restored.owner_node_id.is_none());
        let eligible = crate::media_pool::WorkerQualityCandidate {
            node_id: "prepared-owner".into(),
            candidate: restored.selected_candidate.clone(),
            binding: restored.planning_binding.clone(),
            partial: false,
            dispatch_supported: true,
        };
        let original_claim = expired_envelope.request.audio_claim.clone();
        let mut bound = restored.clone();
        assert!(TranscodeManager::bind_prepared_candidate_owner(
            &mut bound,
            "prepared-owner",
            Some(&eligible),
        ));
        assert_eq!(bound.owner_node_id.as_deref(), Some("prepared-owner"));
        assert_eq!(bound.selected_candidate, restored.selected_candidate);
        assert_eq!(bound.planning_binding, restored.planning_binding);
        assert_eq!(expired_envelope.request.audio_claim, original_claim);
        let mut refusals = Vec::new();
        let mut wrong_owner = eligible.clone();
        wrong_owner.node_id = "another-owner".into();
        refusals.push(wrong_owner);
        let mut wrong_binding = eligible.clone();
        wrong_binding
            .binding
            .as_mut()
            .expect("actual source binding")
            .generation += 1;
        refusals.push(wrong_binding);
        let mut absent_binding = eligible.clone();
        absent_binding.binding = None;
        refusals.push(absent_binding);
        let mut wrong_candidate = eligible.clone();
        wrong_candidate.candidate.recipe_digest[0] ^= 1;
        refusals.push(wrong_candidate);
        let mut wrong_codec = eligible.clone();
        wrong_codec.candidate.planned_codec = Some("unproven-codec".into());
        refusals.push(wrong_codec);
        let mut unsupported = eligible.clone();
        unsupported.dispatch_supported = false;
        refusals.push(unsupported);
        let mut partial = eligible.clone();
        partial.partial = true;
        refusals.push(partial);
        let mut incompatible = eligible.clone();
        incompatible.candidate.decoder_compatible = false;
        refusals.push(incompatible);
        for refused in &refusals {
            let mut unchanged = restored.clone();
            assert!(!TranscodeManager::bind_prepared_candidate_owner(
                &mut unchanged,
                "prepared-owner",
                Some(refused),
            ));
            assert!(
                unchanged.owner_node_id.is_none(),
                "no unproven owner injected"
            );
            assert_eq!(unchanged.selected_candidate, restored.selected_candidate);
            assert_eq!(unchanged.planning_binding, restored.planning_binding);
        }
        let mut unavailable = restored.clone();
        assert!(!TranscodeManager::bind_prepared_candidate_owner(
            &mut unavailable,
            "prepared-owner",
            None,
        ));
        assert!(unavailable.owner_node_id.is_none());
        let mut already_owned = restored.clone();
        already_owned.owner_node_id = Some("another-owner".into());
        assert!(!TranscodeManager::bind_prepared_candidate_owner(
            &mut already_owned,
            "prepared-owner",
            Some(&eligible),
        ));
        assert_eq!(
            already_owned.owner_node_id.as_deref(),
            Some("another-owner")
        );
        // Old reader/manual byte shape remains exact when the field is absent.
        let mut legacy = job.supported_payload().expect("payload");
        if let JobPayload::CopyOutputPrepare {
            candidate_catalog, ..
        } = &mut legacy
        {
            *candidate_catalog = None;
        }
        let absent = serde_json::to_value(&legacy).expect("legacy serialization");
        assert!(absent.get("candidate_catalog").is_none());
        assert_eq!(
            serde_json::to_vec(&legacy).expect("legacy bytes"),
            serde_json::to_vec(
                &serde_json::from_value::<JobPayload>(absent.clone()).expect("old parser")
            )
            .expect("roundtrip")
        );
        let mut outer_unknown = absent.clone();
        outer_unknown["unknown_carrier_permission"] = true.into();
        assert!(serde_json::from_value::<JobPayload>(outer_unknown).is_err());
        let mut oversized = legacy.clone();
        if let JobPayload::CopyOutputPrepare {
            candidate_catalog, ..
        } = &mut oversized
        {
            *candidate_catalog = Some(serde_json::json!({"caps":"x".repeat(MAX_PAYLOAD_BYTES)}));
        }
        assert!(
            oversized.validate().is_err(),
            "entire payload still capped at 16KiB"
        );
        let encoded = JobPayload::EncodedOutputPrepare {
            encoded_output_version: 1,
            file_id: file.id,
            source_generation: "metadata:1".into(),
            source_size: file.size,
            source_mtime: file.mtime,
            source_object_version: "metadata:1".into(),
            policy_generation: "metadata:1".into(),
            intent: EncodedOutputIntent {
                target_node_id: "synthetic".into(),
                target_height: on.target_height,
                requested_height: Some(on.target_height),
                copy_for_burn: None,
                audio_index: queued.audio_index,
                audio_offset_ms: queued.audio_offset_ms,
                audio_claim: queued.audio_claim.clone().expect("actual claim"),
                audio_delivery: plurx_core::playback::audio::AudioDelivery {
                    source_index: None,
                    action: plurx_core::playback::audio::AudioAction::None,
                    downmix: None,
                    reason: "metadata has no audio stream".into(),
                },
                subtitle_burn: None,
                subtitle_digest: None,
                hdr10_requested: false,
                grade: on.grade,
                normalized_geometry: on.normalized_geometry,
                profile: None,
                width: on.width,
                height: on.height,
                plan_digest: "a".repeat(64),
                executable_digest: "b".repeat(64),
                engine_digest: "c".repeat(64),
                candidate_id: Some(on.id),
                candidate_digest: Some(on.recipe_digest),
            },
            candidate_catalog: Some(carrier.clone()),
            scratch_bytes: 4096,
            reason: "recent_demand".into(),
        };
        encoded
            .validate()
            .expect("bounded encoded metadata payload");
        let roundtrip: JobPayload = serde_json::from_value(
            serde_json::to_value(&encoded).expect("encoded carrier serialization"),
        )
        .expect("strict payload parser");
        assert_eq!(
            roundtrip, encoded,
            "all closed encoded intent and carrier fields survive"
        );
        let mut manual_encoded = encoded.clone();
        if let JobPayload::EncodedOutputPrepare {
            candidate_catalog,
            intent,
            ..
        } = &mut manual_encoded
        {
            *candidate_catalog = None;
            intent.candidate_id = None;
            intent.candidate_digest = None;
            intent.normalized_geometry = false;
            intent.profile = None;
        }
        manual_encoded
            .validate()
            .expect("manual encoded absence remains supported");
        let manual_bytes = serde_json::to_vec(&manual_encoded).expect("manual bytes");
        assert!(!serde_json::to_value(&manual_encoded)
            .expect("manual shape")
            .as_object()
            .expect("payload object")
            .contains_key("candidate_catalog"));
        assert_eq!(
            manual_bytes,
            serde_json::to_vec(
                &serde_json::from_slice::<JobPayload>(&manual_bytes).expect("legacy manual parser")
            )
            .expect("exact manual bytes")
        );
        let mut unknown = carrier.clone();
        unknown["reorder_frames"] = true.into();
        assert!(
            serde_json::from_value::<crate::media_sessions::CandidateCatalogContext>(unknown)
                .is_err()
        );
        let mut oversized_caps = decoded.clone();
        oversized_caps.caps.video = vec![
            oversized_caps.caps.video[0].clone();
            plurx_core::playback::MAX_CLIENT_DECODER_ENTRIES + 1
        ];
        let mut refusals = vec![oversized_caps];
        let mut wrong_source = decoded.clone();
        wrong_source.binding.source_digest = "0".repeat(64);
        refusals.push(wrong_source);
        let mut stale_reorder = decoded.clone();
        stale_reorder.candidate = off.clone();
        refusals.push(stale_reorder);
        let mut wrong_route = decoded.clone();
        wrong_route.candidate.route = CandidateRoute::Remux;
        refusals.push(wrong_route);
        let mut wrong_raster = decoded.clone();
        wrong_raster.candidate.width += 2;
        refusals.push(wrong_raster);
        let mut wrong_grade = decoded.clone();
        wrong_grade.candidate.grade = OutputGrade::Hdr10;
        refusals.push(wrong_grade);
        let mut wrong_version = decoded.clone();
        wrong_version.caps.v = 1;
        refusals.push(wrong_version);
        for refusal in refusals {
            assert!(manager
                .restore_catalog_context(
                    &queued,
                    &refusal,
                    refusal.candidate.id,
                    file.size,
                    file.mtime,
                    None,
                    tokio::time::Instant::now() + Duration::from_secs(2)
                )
                .await
                .expect_err("bounded real restore refusal")
                .is_incompatible());
        }
        let mut wrong_offset = queued.clone();
        wrong_offset.audio_offset_ms = 15_001;
        let mut wrong_claim = queued.clone();
        wrong_claim.audio_claim = Some(plurx_core::playback::audio::AudioClaim {
            muxed_copy: None,
            hls_truehd_sample_entry: None,
            decoders: vec!["unknown".into()],
            sinks: vec![],
        });
        let mut wrong_delivery = queued.clone();
        wrong_delivery.audio_delivery = Some(plurx_core::playback::audio::AudioDelivery {
            source_index: None,
            action: plurx_core::playback::audio::AudioAction::None,
            downmix: None,
            reason: "x".repeat(257),
        });
        let mut wrong_request_route = queued.clone();
        wrong_request_route.kind = SessionKind::Copy {
            aac: false,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        };
        for contradictory in [
            wrong_offset,
            wrong_claim,
            wrong_delivery,
            wrong_request_route,
        ] {
            assert!(manager
                .restore_catalog_context(
                    &contradictory,
                    &decoded,
                    on.id,
                    file.size,
                    file.mtime,
                    None,
                    tokio::time::Instant::now() + Duration::from_secs(2)
                )
                .await
                .expect_err("invalid audio cannot restore")
                .is_incompatible());
        }
        assert!(manager
            .restore_catalog_context(
                &queued,
                &decoded,
                on.id,
                file.size + 1,
                file.mtime,
                None,
                tokio::time::Instant::now() + Duration::from_secs(2)
            )
            .await
            .expect_err("source size mismatch")
            .is_incompatible());
        let mut target = queued.clone();
        target
            .candidate_context
            .as_mut()
            .expect("context")
            .owner_node_id = Some("other".into());
        assert!(manager
            .queued_candidate_catalog(&target, file, "synthetic")
            .await
            .is_err());
        let mut manual = queued.clone();
        manual.candidate_context = None;
        assert!(manager
            .queued_candidate_catalog(&manual, file, "synthetic")
            .await
            .expect("manual")
            .is_none());
        active.finish().await;
        for (id, size, mtime) in [
            (file.id + 99_999, file.size, file.mtime),
            (file.id, file.size + 1, file.mtime),
            (file.id, file.size, file.mtime + 1),
        ] {
            let (changed, active) = claimed_metadata(&store, file, None).await;
            assert!(TranscodeManager::claimed_preparation_file(
                store.as_ref(),
                id,
                size,
                mtime,
                &active.fence()
            )
            .await
            .expect("proved stale row")
            .is_none());
            let stopped = store
                .background_job(&changed.id)
                .await
                .expect("readback")
                .expect("row");
            assert_eq!(stopped.state, JobState::Cancelled);
            assert_eq!(stopped.failed_attempts, 0);
            assert_eq!(stopped.last_error_code.as_deref(), Some("source_changed"));
            assert!(!active
                .fence()
                .settle(JobSettlement::Yield {
                    error_code: None,
                    checkpoint: None,
                    not_before_ms: crate::media_sessions::unix_ms()
                })
                .await
                .expect("stopped token cannot yield again"));
            active.finish().await;
        }
        for (malformed, expected, target) in [
            (
                serde_json::json!({"unrecognized":true}),
                Some((on.id, on.recipe_digest)),
                "synthetic",
            ),
            (
                carrier.clone(),
                Some((off.id, off.recipe_digest)),
                "synthetic",
            ),
            (
                carrier.clone(),
                Some((on.id, on.recipe_digest)),
                "other-node",
            ),
        ] {
            let (refused, active) = claimed_metadata(&store, file, Some(malformed.clone())).await;
            let mut request = queued.clone();
            request.candidate_context = None;
            assert!(!manager
                .restore_queued_candidate(
                    &mut request,
                    file,
                    Some(&malformed),
                    expected,
                    target,
                    &active.fence(),
                    Instant::now() + Duration::from_secs(2)
                )
                .await
                .expect("typed/identity/target refusal"));
            assert_eq!(
                store
                    .background_job(&refused.id)
                    .await
                    .expect("readback")
                    .expect("row")
                    .state,
                JobState::Cancelled
            );
            assert!(
                request.candidate_context.is_none(),
                "no authority minted on refusal"
            );
            active.finish().await;
        }
        // A genuinely claimed legacy automatic row is cancelled through its
        // existing fence before any producer; no fake completion or reset.
        let (old, active) = claimed_metadata(&store, file, None).await;
        assert!(!manager
            .restore_queued_candidate(
                &mut manual,
                file,
                None,
                Some((on.id, on.recipe_digest)),
                "synthetic",
                &active.fence(),
                Instant::now() + Duration::from_secs(2)
            )
            .await
            .expect("legacy refusal"));
        let stopped = store
            .background_job(&old.id)
            .await
            .expect("readback")
            .expect("row");
        assert_eq!(stopped.state, JobState::Cancelled);
        assert_eq!(stopped.failed_attempts, 0);
        assert_eq!(
            stopped.last_error_code.as_deref(),
            Some("candidate_authority_stale_or_missing")
        );
        assert!(!active
            .fence()
            .settle(JobSettlement::Yield {
                error_code: None,
                checkpoint: None,
                not_before_ms: crate::media_sessions::unix_ms()
            })
            .await
            .expect("no token revival"));
        active.finish().await;
    }

    #[tokio::test]
    async fn tcl_fixture_catalog_uses_frozen_inputs_and_keeps_executable_rungs() {
        use plurx_core::{
            domain::{ItemKind, LibraryKind, NewItem, NewLibrary},
            store::SqliteStore,
        };
        let j: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../docs/evidence/tcl-candidate-catalog-source-2026-10-02.json"
        ))
        .expect("retained source facts");
        let mut p = plurx_core::scan::probe::parse_probe_json(&j["probe"]);
        p.max_cll = Some(2259);
        p.max_fall = Some(183);
        p.mastering_max_luminance = Some(1000);
        let store: Arc<dyn Store> =
            Arc::new(SqliteStore::open_in_memory().expect("incident fixture operation"));
        let l = store
            .create_library(&NewLibrary {
                name: "incident".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("incident fixture operation");
        let item = store
            .insert_item(&NewItem {
                library_id: l.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "fixture".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("incident fixture operation");
        let id = store
            .upsert_file(item, "/sanitized/movie.mkv", 18986891679, 1790349395, &p)
            .await
            .expect("incident fixture operation");
        let file = store
            .get_file(id)
            .await
            .expect("incident fixture operation")
            .expect("incident fixture operation");
        let base = crate::test_tempdir().expect("incident fixture operation");
        let manager = TranscodeManager::new(
            Arc::clone(&store),
            base.path().join("work"),
            EncoderCaps {
                vaapi: true,
                ..Default::default()
            },
            Pipeline::Cpu,
        )
        .with_cache(
            base.path().join("cache"),
            "incident-ffmpeg".into(),
            "incident".into(),
        )
        .with_decoders(vec!["hevc".into()]);
        let caps:plurx_core::playback::DeviceCaps=serde_json::from_value(serde_json::json!({"v":2,"video":[{"codec":"h264","decode":true,"present":["sdr"]}],"audio":["aac"],"transports":["hls"]})).expect("incident fixture operation");
        let planning = store
            .playback_planning_snapshot(id, &QUALITY_PLANNING_KEYS)
            .await
            .expect("incident fixture operation")
            .expect("incident fixture operation");
        assert_eq!(planning.file.id, file.id);
        let rows = manager
            .quality_candidates_from_snapshot_progress(
                &planning,
                &caps,
                Some(1),
                0,
                None,
                Presentation::Vod,
                None,
                None,
                None,
            )
            .await;
        let constrained: plurx_core::playback::DeviceCaps =
            serde_json::from_value(serde_json::json!({
                "v":2, "video":[
                    {"codec":"h264","profiles":["constrainedhigh"],"max_width":1920,"max_height":1080,"present":["sdr"]},
                    {"codec":"h264","profiles":["high"],"max_width":1280,"max_height":1080,"present":["sdr"]},
                    {"codec":"h264","profiles":["constrainedbaseline"],"max_width":1920,"max_height":1080,"present":["sdr"]}
                ], "audio":["aac"], "containers":["mp4"], "transports":["hls"]
            }))
            .expect("explicit tablet caps");
        let constrained_rows = manager
            .quality_candidates_from_snapshot_progress(
                &planning,
                &constrained,
                Some(1),
                0,
                None,
                Presentation::Vod,
                None,
                None,
                None,
            )
            .await;
        let constrained_rung = constrained_rows
            .iter()
            .filter(|row| row.route == CandidateRoute::Encode && row.decoder_compatible)
            .max_by_key(|row| row.height)
            .expect("explicit constrained claims keep a playable encode");
        assert_eq!(constrained_rung.target_height, 720);
        assert_eq!(
            constrained_rung.planned_codec.as_deref(),
            Some(CONSTRAINED_BASELINE_CODEC)
        );
        assert!(constrained_rung.width <= 1920);
        assert_eq!(
            crate::transcode::source_playback::exact_manual_encode_candidate(
                &constrained_rows,
                720,
                false
            )
            .map(|candidate| candidate.id),
            Some(constrained_rung.id)
        );
        assert!(
            crate::transcode::source_playback::exact_manual_encode_candidate(
                &constrained_rows,
                1080,
                false
            )
            .is_none()
        );
        let mut constrained_context = TranscodeManager::candidate_context(constrained_rung);
        constrained_context.bind_canonical_caps(constrained);
        assert!(TranscodeManager::selected_constrained_baseline(Some(
            &constrained_context
        )));
        assert!(!rows
            .iter()
            .any(|ordinary| ordinary.id == constrained_rung.id));
        let mut context =
            TranscodeManager::candidate_context(rows.first().expect("healthy catalog control"));
        context.canonical_caps = Some(caps.clone());
        context.planning_binding =
            Some(crate::media_pool::PlanningBinding::from_snapshot(&planning));
        let mut request = SessionRequest {
            subtitle_burn_pq: false,
            split_audio: false,
            vod_copy_layout: None,
            rolling_hls_layout: None,
            source_telemetry: None,
            speaker_atmos_source: None,
            dv_processing_destination: None,
            retain_output: None,
            dv_refit_digest: None,
            continuous_media: None,
            quality_catalog: None,
            accepted_processed_ask: None,
            hdr10plus_known_peak: false,
            candidate_context: Some(Box::new(context)),
            vod_only: false,
            passive_vod: false,
            finite_bitrate_limit_bps: None,
            file_id: id,
            playback_id: "binding-regression".to_owned(),
            audio_claim: None,
            audio_delivery: None,
            request_id: None,
            control_sequence: None,
            automatic: true,
            previous_session_id: None,
            reopen_reason: None,
            kind: SessionKind::Transcode { height: 720 },
            start_seconds: 0.0,
            audio_index: Some(1),
            audio_offset_ms: 0,
            subtitle_burn: None,
            hdr10: false,
            presentation: Presentation::Vod,
            block_budget_secs: None,
            transport: None,
        };
        manager
            .validate_candidate_planning_binding(&request, None, None)
            .await
            .expect("unchanged snapshot is admissible");
        // A later settings revision must not leak into this enumeration.
        store
            .put_setting(keys::HWACCEL, "software")
            .await
            .expect("incident fixture operation");
        store
            .put_setting(keys::TRANSCODE_RATE_MODE, "quality")
            .await
            .expect("incident fixture operation");
        for presentation in [Presentation::Vod, Presentation::Live] {
            for kind in [
                SessionKind::Transcode { height: 720 },
                SessionKind::Copy {
                    aac: true,
                    preserve_dolby_vision: false,
                    convert_dolby_vision: false,
                    dual_layer_as_copied: false,
                },
            ] {
                request.presentation = presentation;
                request.kind = kind;
                let error = manager
                    .create_session(&request, "binding-regression")
                    .await
                    .err()
                    .expect("changed generation must fail before either producer starts");
                assert!(crate::transcode::is_catalog_input_error(&error), "{error}");
            }
        }
        let repeated = manager
            .quality_candidates_from_snapshot_progress(
                &planning,
                &caps,
                Some(1),
                0,
                None,
                Presentation::Vod,
                None,
                None,
                None,
            )
            .await;
        assert_eq!(
            rows.iter().map(|row| row.id).collect::<Vec<_>>(),
            repeated.iter().map(|row| row.id).collect::<Vec<_>>()
        );
        let heights: Vec<_> = rows.iter().map(|row| row.target_height).collect();
        for height in [144, 240, 360, 480, 720, 1080, 1918] {
            assert!(
                heights.contains(&height),
                "missing incident rung {height}: {heights:?}"
            );
        }
        let different_audio = manager
            .quality_candidates_from_snapshot_progress(
                &planning,
                &caps,
                Some(0),
                0,
                None,
                Presentation::Vod,
                None,
                None,
                None,
            )
            .await;
        assert!(!different_audio.is_empty());
        assert!(
            rows.iter()
                .all(|row| different_audio.iter().all(|other| row.id != other.id)),
            "an audio change must replace recipe identities"
        );
        for selected in &rows {
            let followup = manager
                .quality_candidates_from_snapshot_progress(
                    &planning,
                    &caps,
                    Some(1),
                    0,
                    None,
                    Presentation::Vod,
                    None,
                    None,
                    Some(selected),
                )
                .await;
            assert!(
                followup
                    .iter()
                    .any(|row| row.id == selected.id && row.decoder_compatible),
                "selected recipe must survive a follow-up without a synthetic capability document"
            );
        }
        assert!(rows.iter().all(|row| row.decoder_compatible));
    }

    /// A client that reads a codec from named file packagings claimed whole
    /// files. The catalogue's copy decision for such a file is a direct play,
    /// which is "not a transcode" and was read here as "a copy rendition is
    /// possible": the same stream in fragmented MP4, which nothing claimed.
    #[tokio::test]
    async fn a_whole_file_claim_admits_no_copy_rendition() {
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let (mut file, _) = macos_test_sdr_source(&store).await;
        file.container = Some("mp4".into());
        file.video_codec = Some("mpeg4".into());
        file.audio_streams = vec![plurx_core::domain::AudioStream {
            stream_id: None,
            sample_entry: None,
            commentary: false,
            descriptions: false,
            profile: None,
            index: 1,
            codec: "aac".into(),
            channels: Some(2),
            sample_rate: Some(48_000),
            channel_layout: Some("stereo".into()),
            language: None,
            title: None,
            default: true,
        }];
        let snapshot = plurx_core::store::PlaybackPlanningSnapshot {
            file: file.clone(),
            probe_json: None,
            settings: Default::default(),
            capacity: plurx_core::store::PlanningCapacity::unverified(&Default::default()),
            generation: 1,
            item_title: None,
        };
        let client = |video: serde_json::Value| -> plurx_core::playback::DeviceCaps {
            serde_json::from_value(serde_json::json!({
                "v":2,"video":[video],"containers":["mp4"],"transports":["hls"],"audio":["aac"],
                "audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000]}],
            }))
            .expect("client")
        };

        let packaged = client(serde_json::json!({
            "codec":"mpeg4","packaging":[{"container":"mp4"}]
        }));
        let (decision, copy_admitted) =
            TranscodeManager::catalog_copy_decision(&snapshot, &file, &packaged, false);
        assert_eq!(
            decision.method,
            plurx_core::playback::PlaybackMethod::DirectPlay,
            "{:?}",
            decision.reasons
        );
        assert!(!copy_admitted);

        // The same file to a client that claims the codec wherever it sits.
        let plain = client(serde_json::json!({"codec":"mpeg4"}));
        let (decision, copy_admitted) =
            TranscodeManager::catalog_copy_decision(&snapshot, &file, &plain, false);
        assert_eq!(
            decision.method,
            plurx_core::playback::PlaybackMethod::DirectPlay,
            "{:?}",
            decision.reasons
        );
        assert!(copy_admitted);
    }
}
