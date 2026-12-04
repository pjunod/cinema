use super::*;

/// A split family proves one source: its shared video and every soundtrack
/// were prepared from the same source object, or the family is refused.
pub(super) fn split_family_shares_source<'a>(
    video: Option<&str>,
    soundtracks: impl IntoIterator<Item = &'a str>,
) -> bool {
    video.is_some_and(|video| {
        soundtracks
            .into_iter()
            .all(|soundtrack| soundtrack == video)
    })
}

/// One verified child of a split copy presentation.
pub(super) struct SplitChild {
    pub(super) rendition: Arc<Rendition>,
    pub(super) init: plurx_core::fmp4::Init,
}

impl VodServe {
    /// Whether this node holds a live shared video-only copy of `file`, so a
    /// split copy placed here reuses it instead of packaging the video again
    /// (P62 S2 §4). Retained generations on disk are not consulted; placement
    /// still converges on one node through the split copy's placement key.
    pub(crate) async fn holds_split_video(&self, file: &plurx_core::domain::MediaFile) -> bool {
        self.shared
            .renditions
            .lock()
            .await
            .values()
            .any(|rendition| {
                let recipe = &rendition.recipe;
                recipe.audio_excluded
                    && recipe.encoding.is_none()
                    && recipe.file.id == file.id
                    && recipe.file.size == file.size
                    && recipe.file.mtime == file.mtime
                    && !rendition.closed.load(Relaxed)
                    && rendition.failure().is_none()
            })
    }

    /// The session's live rendition is the shared video of a split copy.
    pub(super) async fn split_copy_session(&self, session_id: &str) -> bool {
        let sessions = self.shared.sessions.lock().await;
        sessions
            .get(session_id)
            .and_then(|session| session.live_rendition())
            .is_some_and(|rendition| {
                rendition.recipe.audio_excluded && rendition.recipe.encoding.is_none()
            })
    }

    /// Prove all children using their real, immutable init bytes while the
    /// caller holds the build gates and any AAC reservations. No session
    /// reader or published route exists yet.
    pub(super) async fn prepare_split_copy_group(
        &self,
        video: &Arc<Rendition>,
        audio: &[Arc<Rendition>],
        requested_audio: Option<i64>,
        deadline: Instant,
    ) -> Result<(), String> {
        let mut verified = Vec::with_capacity(audio.len() + 1);
        let meter = Arc::new(crate::meter::Meter::for_method("remux"));
        for child in std::iter::once(video).chain(audio) {
            super::init::prepare_init_head(&self.shared, child).await?;
            let metadata = self
                .read_split_child(child, Duration::ZERO, deadline, Arc::clone(&meter))
                .await
                .map_err(|error| format!("{error:?}"))?
                .ok_or("split child init has no verified identity")?;
            verified.push(metadata);
        }
        split_copy_presentation(verified, requested_audio)
            .map_err(|error| format!("{error:?}"))?
            .master_text()
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Verify the shared copy video and every soundtrack from their actual
    /// served inits, then render the master. None when the session is not a
    /// split copy; Ok(None) when the session changed underneath the request.
    pub(super) async fn split_copy_master_before(
        &self,
        session_id: &str,
        deadline: Instant,
    ) -> Option<VodPublication<Option<plurx_core::transcode::split_master::SplitPresentation>>>
    {
        if !self.split_copy_session(session_id).await {
            return None;
        }
        let publication = self.session_rendition(session_id).await?;
        let owner = publication.owner;
        let result = async {
            let (_, _, _) = publication.result?;
            let (primary, children, requested_audio) = {
                let sessions = self.shared.sessions.lock().await;
                let Some(session) = sessions.get(session_id) else {
                    return Ok(None);
                };
                if !Arc::ptr_eq(&session.incarnation, &owner.incarnation)
                    || !session.owns_response_media(&owner)
                {
                    return Ok(None);
                }
                let Some(primary) = session.live_rendition() else {
                    return Ok(None);
                };
                (
                    Arc::clone(primary),
                    session
                        .children
                        .iter()
                        .map(|child| Arc::clone(&child.rendition))
                        .collect::<Vec<_>>(),
                    session.requested_audio_index,
                )
            };
            // The shared video first: it bounds the request for every soundtrack.
            let mut ordered = children
                .iter()
                .filter(|rendition| rendition.recipe.encoding.is_none())
                .collect::<Vec<_>>();
            if ordered.len() != 1 || !Arc::ptr_eq(ordered[0], &primary) {
                return Ok(None);
            }
            ordered.extend(
                children
                    .iter()
                    .filter(|rendition| rendition.recipe.encoding.is_some()),
            );
            let mut verified = Vec::with_capacity(ordered.len());
            for rendition in ordered {
                match self
                    .verified_split_child(session_id, &owner, rendition, deadline)
                    .await?
                {
                    Some(child) => verified.push(child),
                    None => return Ok(None),
                }
            }
            let presentation = split_copy_presentation(verified, requested_audio)?;
            for rendition in std::iter::once(&primary).chain(children.iter()) {
                if rendition.closed.load(Relaxed)
                    || rendition.failure().is_some()
                    || self.source_changed(rendition)
                {
                    return Err(VodError::ProducerFailed(
                        "split copy source or rendition changed during verification".into(),
                    ));
                }
            }
            Ok(Some(presentation))
        }
        .await;
        Some(VodPublication { result, owner })
    }

    /// Open one child's init through the session's own reader and parse it.
    async fn verified_split_child(
        &self,
        session_id: &str,
        owner: &ResponseOwner,
        rendition: &Arc<Rendition>,
        deadline: Instant,
    ) -> Result<Option<SplitChild>, VodError> {
        let Some(lookup) = self
            .session_media_rendition(session_id, Some(&rendition.key))
            .await
        else {
            return Ok(None);
        };
        let Some(found) = lookup.result? else {
            return Ok(None);
        };
        if !Arc::ptr_eq(&lookup.owner.incarnation, &owner.incarnation)
            || !Arc::ptr_eq(&found.rendition, rendition)
        {
            return Ok(None);
        }
        let now = Instant::now();
        let budget = found
            .block_budget
            .min(deadline.saturating_duration_since(now));
        let read_deadline = deadline.min(now + budget);
        self.read_split_child(rendition, budget, read_deadline, found.delivery)
            .await
    }

    async fn read_split_child(
        &self,
        rendition: &Arc<Rendition>,
        readiness_budget: Duration,
        deadline: Instant,
        delivery: Arc<crate::meter::Meter>,
    ) -> Result<Option<SplitChild>, VodError> {
        let mut ready = self
            .serve_init(rendition, readiness_budget, delivery)
            .await?;
        let expected = rendition
            .identity
            .lock()
            .await
            .identity
            .as_ref()
            .map(|identity| identity.served_init.clone());
        let Some(expected) = expected else {
            return Ok(None);
        };
        let Some(bytes) =
            super::vod_serve_delivery::read_child_init(&mut ready, &expected, deadline).await?
        else {
            return Ok(None);
        };
        let mut reader = FragmentReader::new();
        reader.push(&bytes);
        match reader.next_unit() {
            Ok(Some(Unit::Init(init))) if reader.buffered() == 0 => Ok(Some(SplitChild {
                rendition: Arc::clone(rendition),
                init,
            })),
            _ => Err(VodError::ProducerFailed(
                "split copy init is not one verified record".into(),
            )),
        }
    }

    /// Child playlist for the shared video, from its actual served init.
    pub(super) async fn split_copy_child_playlist(
        &self,
        found: &ResolvedMediaReader,
    ) -> Result<Option<Vec<u8>>, VodError> {
        let expected = found
            .rendition
            .identity
            .lock()
            .await
            .identity
            .as_ref()
            .map(|identity| identity.served_init.clone());
        let Some(expected) = expected else {
            return Ok(None);
        };
        // The child init read is bounded by the same budget its serving gets.
        let deadline = Instant::now() + found.block_budget;
        let mut ready = self
            .serve_init(
                &found.rendition,
                found.block_budget,
                Arc::clone(&found.delivery),
            )
            .await?;
        let Some(bytes) =
            super::vod_serve_delivery::read_child_init(&mut ready, &expected, deadline).await?
        else {
            return Ok(None);
        };
        let mut reader = FragmentReader::new();
        reader.push(&bytes);
        let init = match reader.next_unit() {
            Ok(Some(Unit::Init(init))) if reader.buffered() == 0 => init,
            _ => {
                return Err(VodError::ProducerFailed(
                    "split copy init is not one verified record".into(),
                ))
            }
        };
        let playlist = self
            .split_copy_video_playlist(&found.rendition, &init)
            .await?;
        if self.source_changed(&found.rendition)
            || found
                .rendition
                .identity
                .lock()
                .await
                .identity
                .as_ref()
                .is_none_or(|identity| identity.served_init != expected)
        {
            return Err(VodError::ProducerFailed(
                "split copy source or init changed during playlist verification".into(),
            ));
        }
        Ok(Some(playlist.into_bytes()))
    }

    /// The video-only copy's media playlist over its immutable keyframe plan.
    pub(super) async fn split_copy_video_playlist(
        &self,
        rendition: &Arc<Rendition>,
        init: &plurx_core::fmp4::Init,
    ) -> Result<String, VodError> {
        let version = rendition
            .recipe
            .source_object_version
            .as_deref()
            .ok_or_else(|| VodError::ProducerFailed("split video has no source revision".into()))?;
        plurx_core::transcode::VodCopyVideoRendition::from_verified_init(
            init,
            &rendition.key,
            version,
            None,
        )
        .and_then(|video| video.media_playlist(&rendition.plan))
        .map_err(|error| VodError::ProducerFailed(error.to_string()))
    }
}

#[cfg(unix)]
impl VodServe {
    pub(super) async fn attach_prepared_truehd_soundtrack(
        &self,
        request: &crate::transcode::SessionRequest,
        audio_request: &crate::transcode::SessionRequest,
        file: &MediaFile,
        video: &Arc<Rendition>,
        encoding: &mut Arc<crate::vodencode::Encoding>,
        deadline: Option<Instant>,
    ) -> Result<bool, String> {
        use crate::transcode::VodCopyLayout;
        let Some(source_index) = audio_request.audio_index else {
            return Ok(false);
        };
        let Some(stream) = file.audio_streams.iter().find(|stream| {
            stream.index == source_index
                && stream.codec == "truehd"
                && stream.sample_rate == Some(48_000)
        }) else {
            return Ok(false);
        };
        let issued = match request.vod_copy_layout.as_ref() {
            Some(VodCopyLayout::SplitV1 { soundtracks, .. }) => {
                let Some(result) = soundtracks
                    .iter()
                    .find(|track| track.source_index == source_index)
                    .and_then(|track| track.prepared_truehd.as_deref())
                else {
                    return Ok(false);
                };
                Some(result)
            }
            Some(VodCopyLayout::PendingV1)
                if request.audio_offset_ms == 0
                    && request.audio_claim.as_ref().is_some_and(|claim| {
                        claim.hls_truehd_sample_entry.as_deref() == Some("mlpa")
                            && stream.channels.is_some_and(|channels| {
                                claim.sinks.iter().any(|sink| {
                                    sink.codec == "truehd"
                                        && sink.passthrough
                                        && sink.sample_rates_hz.contains(&48_000)
                                        && (1..=i64::from(sink.max_channels)).contains(&channels)
                                })
                            })
                    }) =>
            {
                None
            }
            _ => return Ok(false),
        };
        let bindings = (
            video.recipe.split_video_index_artifact.as_ref(),
            video.recipe.source_object_version.as_deref(),
            self.shared.cluster_node_id.as_deref(),
            u32::try_from(source_index).ok(),
        );
        let (Some(artifact), Some(version), Some(node), Some(source_index)) = bindings else {
            return if issued.is_some() {
                Err("the issued TrueHD video index is unavailable".into())
            } else {
                Ok(false)
            };
        };
        let demand = crate::copy_analysis::truehd_artifact::SplitTrueHdDemand {
            source_object_version: version.to_owned(),
            source_index,
            video_stream_index: 0,
            video: (**artifact).clone(),
            plan: video.plan.clone(),
        };
        let open = crate::copy_analysis::truehd_work::soundtrack_ready(
            self.shared.store.as_ref(),
            &self.shared.runtime_cache,
            node,
            file,
            demand,
            issued,
        );
        let result = match deadline {
            Some(deadline) => {
                tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), open)
                    .await
                    .map_err(|_| "split TrueHD readiness budget elapsed".to_owned())
                    .and_then(|value| value.map_err(|error| error.to_string()))
            }
            None => open.await.map_err(|error| error.to_string()),
        };
        let (witness, reader) = match result {
            Ok(Some(ready)) => ready,
            Ok(None) if issued.is_none() => return Ok(false),
            Err(_) if issued.is_none() => return Ok(false),
            _ => return Err("the issued TrueHD soundtrack preparation is unavailable".into()),
        };
        let plan = match reader.plan_on_unshifted_video(&video.plan) {
            Ok(plan) => plan,
            Err(_) if issued.is_none() => return Ok(false),
            Err(error) => return Err(error.to_string()),
        };
        let encoding =
            Arc::get_mut(encoding).ok_or("prepared soundtrack recipe is already shared")?;
        encoding.prepared_truehd = Some(Arc::new(crate::vodencode::PreparedTrueHdPlayback {
            reader: Arc::new(reader),
            witness,
            plan: Arc::new(plan),
        }));
        Ok(true)
    }
}

pub(super) fn split_copy_presentation(
    verified: Vec<SplitChild>,
    requested_audio: Option<i64>,
) -> Result<plurx_core::transcode::split_master::SplitPresentation, VodError> {
    let fail = |error: plurx_core::fmp4::Fmp4Error| VodError::ProducerFailed(error.to_string());
    let mut verified = verified.into_iter();
    let video = verified.next().expect("verified shared video");
    let file = &video.rendition.recipe.file;
    let version = video
        .rendition
        .recipe
        .source_object_version
        .as_deref()
        .ok_or_else(|| VodError::ProducerFailed("split video has no source revision".into()))?;
    let copy = plurx_core::transcode::VodCopyVideoRendition::from_verified_init(
        &video.init,
        &video.rendition.key,
        version,
        None,
    )
    .map_err(fail)?;
    let video_budget = copy_video_budget(&video.rendition)?;
    let mut soundtracks = Vec::new();
    let mut audio_budgets = Vec::new();
    for child in verified {
        let encoding = child
            .rendition
            .recipe
            .encoding
            .as_ref()
            .expect("encoded soundtrack");
        let source_index =
            child.rendition.recipe.audio_index.ok_or_else(|| {
                VodError::ProducerFailed("soundtrack names no source stream".into())
            })?;
        let stream = file
            .audio_streams
            .iter()
            .find(|stream| stream.index == source_index)
            .ok_or_else(|| VodError::ProducerFailed("soundtrack stream disappeared".into()))?;
        let audio = encoding
            .verified_soundtrack(&child.init, &child.rendition.key)
            .map_err(fail)?;
        audio_budgets.push(plurx_core::transcode::VodRenditionBandwidth {
            rendition_id: child.rendition.key.clone(),
            average_bps: None,
            peak_bps: encoding
                .continuous_peak_bps(&child.rendition.plan)
                .ok_or_else(|| VodError::ProducerFailed("audio delivery budget missing".into()))?,
            sustained_bps: encoding.continuous_sustained_bps(),
        });
        soundtracks.push(plurx_core::transcode::VodSplitSoundtrack {
            audio,
            source_index,
            language: stream.language.clone(),
            title: stream.title.clone(),
        });
    }
    let default = requested_audio
        .filter(|index| soundtracks.iter().any(|track| track.source_index == *index))
        .or_else(|| soundtracks.first().map(|track| track.source_index))
        .ok_or_else(|| VodError::ProducerFailed("split copy has no soundtrack".into()))?;
    let family =
        plurx_core::transcode::VodSplitCopyFamily::new(copy, soundtracks, default).map_err(fail)?;
    family
        .presentation(&video_budget, &audio_budgets, default)
        .map_err(fail)
}

/// Peak and average from the copy's own planned bytes. The plan's estimates
/// are the generous admission numbers the muxed copy master already uses.
fn copy_video_budget(
    rendition: &Arc<Rendition>,
) -> Result<plurx_core::transcode::VodRenditionBandwidth, VodError> {
    let plan = &rendition.plan;
    let mut peak = 0u64;
    let (mut bytes, mut ticks) = (0u128, 0u128);
    for entry in &plan.entries {
        if entry.duration_ticks == 0 {
            continue;
        }
        let rate = u128::from(entry.est_bytes) * 8 * u128::from(plan.timescale)
            / u128::from(entry.duration_ticks);
        peak = peak.max(u64::try_from(rate).unwrap_or(u64::MAX));
        bytes += u128::from(entry.est_bytes);
        ticks += u128::from(entry.duration_ticks);
    }
    let average = (ticks > 0)
        .then(|| bytes * 8 * u128::from(plan.timescale) / ticks)
        .and_then(|average| u64::try_from(average).ok())
        .filter(|average| *average > 0 && *average <= peak);
    if peak == 0 {
        return Err(VodError::ProducerFailed(
            "split video plan has no bytes".into(),
        ));
    }
    Ok(plurx_core::transcode::VodRenditionBandwidth {
        rendition_id: rendition.key.clone(),
        peak_bps: peak,
        average_bps: average,
        sustained_bps: None,
    })
}
