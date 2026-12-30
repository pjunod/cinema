use super::*;

/// The rendition key: the copy recipe EXCLUDING `start_seconds` (the cache's
/// key discipline, plan §2.4), hashed into a directory-safe hex name.
pub(super) fn rendition_key(recipe: &Recipe, identity: &SourceIdentity) -> String {
    if recipe.audio_excluded && recipe.encoding.is_none() {
        return split_copy_rendition_key(
            &recipe.file,
            recipe.video,
            identity,
            recipe.source_object_version.as_deref(),
            recipe.cluster_cache_key.as_deref(),
        );
    }
    let mut hasher = rendition_source_hash(
        &recipe.file,
        identity,
        recipe.encoding.is_none(),
        recipe.source_object_version.as_deref(),
    );
    hasher.update(recipe.audio_index.unwrap_or(-1).to_le_bytes());
    hasher.update([
        u8::from(recipe.aac),
        u8::from(recipe.video.preserves_dolby_vision()),
        u8::from(recipe.video.promotes_parameter_sets()),
    ]);
    if recipe.encoding.is_none() {
        // The copy pipe maps the first audio stream even when the probe did
        // not record one, so every copy here can hold the reordered payload.
        hasher.update(b"muxed-copy-sound-at-keyframes-v1\0");
        if copy_has_audio(recipe) {
            // A container-based plan can promise a segment this producer never emits.
            hasher.update(b"muxed-copy-selected-audio-end-v2\0");
        } else {
            // Persisted silent copy plans could promise audio beyond video EOF.
            hasher.update(b"silent-copy-plan-v1\0");
        }
    }
    hasher.update(recipe.file.audio_offset_ms.to_le_bytes());
    if let Some(audio) = &recipe.audio_delivery {
        hasher.update(b"audio-delivery-v1\0");
        hasher.update(audio.byte_identity().as_bytes());
    }
    finish_rendition_key(hasher, recipe.cluster_cache_key.as_deref())
}

pub(super) fn split_copy_rendition_key(
    file: &MediaFile,
    video: CopyVideoOptions,
    identity: &SourceIdentity,
    source_object_version: Option<&str>,
    cluster_cache_key: Option<&str>,
) -> String {
    let mut hasher = rendition_source_hash(file, identity, true, source_object_version);
    // Audio settings select no bytes of a video-only copy. The exact source
    // object does, including a same-size, same-mtime replacement.
    hasher.update(b"video-only-v1\0");
    hasher.update([
        u8::from(video.preserves_dolby_vision()),
        u8::from(video.promotes_parameter_sets()),
    ]);
    hasher.update(b"split-source-object-v1\0");
    hasher.update(source_object_version.unwrap_or_default().as_bytes());
    finish_rendition_key(hasher, cluster_cache_key)
}

fn rendition_source_hash(
    file: &MediaFile,
    identity: &SourceIdentity,
    copy: bool,
    source_object_version: Option<&str>,
) -> Sha256 {
    let mut hasher = Sha256::new();
    hasher.update(file.id.to_le_bytes());
    hasher.update(identity.size.to_le_bytes());
    hasher.update(identity.mtime_ms.to_le_bytes());
    hasher.update(identity.argv_fingerprint.as_bytes());
    if copy && matches!(file.video_codec.as_deref(), Some("hevc" | "h265")) {
        hasher.update(b"hevc-source-object\0");
        hasher.update(source_object_version.unwrap_or_default().as_bytes());
    }
    hasher
}

fn finish_rendition_key(mut hasher: Sha256, cluster_cache_key: Option<&str>) -> String {
    match cluster_cache_key {
        // A v2 artifact key, or `copy-index-v3:` and a v3 contract key.
        Some(cache_key) => {
            hasher.update(b"cluster-v2\0");
            hasher.update(cache_key.as_bytes());
        }
        None => hasher.update(b"legacy-v1\0"),
    }
    hex::encode(hasher.finalize())
}

/// Source-only cache namespace binds the full current Source file revision to
/// the actual existing recipe. Local and anonymous recipe keys stay unchanged.
pub(super) fn source_rendition_key(
    binding: &plurx_core::sharing_source_sessions::SourceBindingHandle,
    recipe: &Recipe,
    identity: &SourceIdentity,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"source-rendition-v1\0");
    hasher.update(binding.source_server_id().as_bytes());
    hasher.update(binding.catalogue_epoch().as_bytes());
    for component in [
        binding.library_id().as_str(),
        binding.item_id().as_str(),
        binding.file_id().as_str(),
        binding.file_revision().as_str(),
    ] {
        hasher.update((component.len() as u64).to_le_bytes());
        hasher.update(component.as_bytes());
    }
    hasher.update(rendition_key(recipe, identity).as_bytes());
    format!("source-{}", hex::encode(hasher.finalize()))
}

/// Measure only on a plan cache miss. A refusal must leave the shared
/// put-if-absent slot empty so a later attempt can prepare it.
impl Shared {
    pub(super) async fn copy_audio_end_ms(
        &self,
        recipe: &Recipe,
        index: &FragmentIndex,
    ) -> Result<i64, String> {
        if !copy_has_audio(recipe) {
            return Ok(index_video_ms(index));
        }
        let evidence = self.copied_audio_evidence(recipe, true).await?;
        let source = crate::fragment_index_cluster::open_source_fence(
            &recipe.file,
            recipe.source_object_version.as_deref(),
        )
        .await?;
        let production = recipe_pipe_args(recipe, 0.0, cfg!(unix));
        let probe = crate::m7_copy::copy_origin_probe_args(&production)
            .ok_or("the copy has no source input to measure its first picture")?;
        let program = recipe_program(recipe);
        let video = crate::m7_copy::measure_film_origin(
            &program,
            &probe,
            cfg!(unix).then_some((&source, &recipe.file)),
            &tokio::sync::OnceCell::new(),
            &self.runtime_cache,
            None,
        )
        .await?;
        let offset = recipe.file.audio_offset_ms;
        if let Some(evidence) = evidence {
            let header = evidence.header();
            let origin = copied_audio::copied_audio_origin(header, video, index, offset)?;
            let last = header
                .units
                .checked_sub(1)
                .ok_or("empty copied audio evidence")?;
            let start = evidence.start(last).map_err(|err| err.to_string())?;
            if !source.unchanged().await {
                return Err("source changed while measuring copied audio".into());
            }
            // The muxer retains a whole sample crossing the picture end.
            // A tail needs a sample whose *start* reaches the boundary.
            let rate = i128::from(header.stream.rate);
            if (i128::from(origin) + i128::from(start)) * i128::from(index.timescale)
                < i128::from(index.ticks()) * rate
            {
                return Ok(index_video_ms(index));
            }
            let end = i128::from(origin) + i128::from(header.end);
            return i64::try_from(end.max(0) * 1000 / rate)
                .map_err(|_| "copied audio end exceeds film time".into());
        }

        // Decode only the selected audio near EOF. PCM at a fixed rate
        // supplies sample durations even when the demuxer has none. Keep
        // source timestamps so the seek itself never becomes the origin.
        let reopened = source.reopen(&recipe.file).await?;
        let mut command = tokio::process::Command::new(program);
        // A longer unselected stream can move container EOF arbitrarily far
        // past the last picture. Seek relative to indexed video instead.
        let seek_ms = index_video_ms(index)
            .saturating_sub(offset)
            .saturating_sub(4000)
            .max(0);
        command.args([
            "-v",
            "error",
            "-nostdin",
            "-xerror",
            "-copyts",
            "-ss",
            &format!("{:.3}", seek_ms as f64 / 1000.0),
            "-i",
        ]);
        if cfg!(unix) {
            command.arg("/dev/fd/3");
            crate::ffmpeg::inherit_file_descriptors(&mut command, &[(reopened.handle.as_ref(), 3)]);
        } else {
            command.arg(&recipe.file.path);
        }
        let ordinal = selected_audio_index(recipe);
        command.args([
            "-map",
            &format!("0:a:{ordinal}"),
            "-ar",
            "48000",
            "-af",
            "asetnsamples=n=48000:p=0",
            "-c:a",
            "pcm_s16le",
            "-f",
            "framecrc",
            "pipe:1",
        ]);
        crate::producer_spawn::configure_ffmpeg_runtime(&mut command, &self.runtime_cache);
        let output = crate::ffmpeg::bounded_command_output_cancellable(
            command,
            crate::m7_copy::MEDIA_ORIGIN_PROBE_TIMEOUT,
            64 * 1024,
            "VOD audio end",
            None,
            crate::process_control::ChildWork::realtime("VOD audio end"),
        )
        .await?;
        if !reopened.unchanged().await {
            return Err("source changed while measuring encoded audio".into());
        }
        let report = String::from_utf8_lossy(&output.stdout);
        let Some(packet) = last_audio_packet(&report)? else {
            // A successful seek and a declared audio stream with no frames
            // in the final window means the selected audio already ended.
            return Ok(index_video_ms(index));
        };
        let end = packet
            .pts
            .checked_add(i64::try_from(packet.duration).map_err(|_| "invalid audio duration")?)
            .ok_or("audio end overflow")?;
        copied_audio::audio_film_time(end, packet.time_base, 1000, video, index, offset)
    }
}

fn last_audio_packet(report: &str) -> Result<Option<crate::m7_copy::LandingPacket>, String> {
    let base = report
        .lines()
        .find(|line| line.starts_with("#tb 0:"))
        .ok_or("missing audio time base")?;
    let Some(last) = report
        .lines()
        .rev()
        .find(|line| !line.starts_with('#') && !line.trim().is_empty())
    else {
        return Ok(None);
    };
    crate::m7_copy::first_packet_time(&format!("{base}\n{last}")).map(Some)
}

/// The per-track durations `plan_copy`'s audio tail (the c58a4307 rule) is
/// computed from — and the split matters more than either number:
///
/// - `video_ms` comes honestly from the **fragment index** (the video-only
///   pipe's own summed ticks), because the tail is `audio_ms - video_ms` and
///   a container can include many other streams. Using the container
///   number for video makes the tail identically zero on every file, so any
///   title whose audio outruns its video would emit trailing audio the plan
///   never named — an out-of-plan chunk that poisons the rendition at the end
///   of every complete watch.
/// - Audio ends on the selected track's film clock. A different soundtrack
///   or subtitles may keep the container running long after both tracks end.
pub(super) fn track_durations(
    index: &FragmentIndex,
    recipe: &Recipe,
    audio_end_ms: i64,
) -> TrackDurations {
    let video_ms = index_video_ms(index);
    if recipe.audio_excluded {
        // No audio track: the plan has no audio tail and no audio bytes.
        return TrackDurations {
            video_ms,
            audio_ms: video_ms,
            audio_bits_per_second: 0,
        };
    }
    let (audio_ms, audio_bits_per_second) = if copy_has_audio(recipe) {
        (audio_end_ms, audio_rate(recipe))
    } else {
        (video_ms, 0)
    };
    TrackDurations {
        video_ms,
        audio_ms,
        audio_bits_per_second,
    }
}

/// The playlist a rendition of this recipe is served with. Encoded output and
/// the shared video of a split copy keep theirs, so their sealed bytes match.
pub(super) fn recipe_playlist(recipe: &Recipe, plan: &SegmentPlan) -> String {
    if recipe.encoding.is_none() && !recipe.audio_excluded {
        plan.muxed_copy_playlist()
    } else {
        plan.playlist()
    }
}

/// Match the producer's selected (or first) audio map.
fn selected_audio_index(recipe: &Recipe) -> i64 {
    recipe
        .audio_delivery
        .as_ref()
        .map_or(recipe.audio_index, |audio| {
            audio.delivered_index(recipe.audio_index)
        })
        .unwrap_or(0)
}

fn copy_has_audio(recipe: &Recipe) -> bool {
    if recipe.audio_excluded {
        return false;
    }
    let index = selected_audio_index(recipe);
    recipe.audio_delivery.as_ref().is_none_or(|delivery| {
        !matches!(
            delivery.action,
            plurx_core::playback::audio::AudioAction::None
        )
    }) && recipe
        .file
        .audio_streams
        .iter()
        .any(|stream| stream.index == index)
}

/// The index's total video duration in ms — the sum of its fragment ticks on
/// its own timescale.
pub(super) fn index_video_ms(index: &FragmentIndex) -> i64 {
    ticks_to_ms(index.ticks(), index.timescale)
}

pub(super) fn ticks_to_ms(ticks: u64, timescale: u32) -> i64 {
    (ticks.saturating_mul(1000) / u64::from(timescale.max(1))) as i64
}

/// The audio rate the plan's byte headroom is computed from: what the
/// production pipe asks for (`-b:a`, mirrored from `copy_pipe_args`' branch)
/// when the audio is re-encoded, and a deliberately generous stand-in when it
/// is copied — `MediaFile` carries no per-stream audio rate, and `est_bytes`
/// feeds admission, never a refusal.
fn audio_rate(recipe: &Recipe) -> u32 {
    if let Some(rate) = recipe
        .audio_delivery
        .as_ref()
        .and_then(|audio| audio.bitrate_kbps())
    {
        return rate.saturating_mul(1000);
    }
    if recipe.aac {
        let channels = match recipe.audio_index {
            Some(index) => recipe
                .file
                .audio_streams
                .iter()
                .find(|stream| stream.index == index),
            None => recipe.file.audio_streams.first(),
        }
        .and_then(|stream| stream.channels);
        if channels == Some(6) {
            320_000
        } else {
            256_000
        }
    } else {
        640_000
    }
}

/// `segNNNNN.m4s` → its plan index; anything else — traversal included, by
/// the same digit discipline `is_safe_segment` enforces — is `None`.
pub(super) fn planned_index(name: &str) -> Option<u32> {
    let digits = name.strip_prefix("seg")?.strip_suffix(".m4s")?;
    if digits.is_empty() || digits.len() > 9 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Parent film coordinates project independently onto video and AAC clocks.
/// Integer cross-products preserve exact boundary ownership and clamp EOS.
pub(super) fn media_entry_containing_ms(plan: &SegmentPlan, position_ms: i64) -> u32 {
    let tick_product = u128::from(position_ms.max(0) as u64) * u128::from(plan.timescale);
    let after = plan
        .entries
        .partition_point(|entry| u128::from(entry.start_ticks) * 1_000 <= tick_product);
    plan.entries
        .get(after.saturating_sub(1))
        .map_or(0, |entry| entry.index)
}

/// The plan entry containing `start_seconds` — where the session's first
/// demand points, not where the plan starts. Always a VIDEO entry: a start
/// inside the audio tail positions at the last video entry instead, because
/// that is the generation that produces the tail.
pub(super) fn entry_containing(plan: &SegmentPlan, start_seconds: f64) -> u32 {
    if start_seconds <= 0.0 {
        return video_entry_at_or_before(plan, 0);
    }
    let ticks = (start_seconds * f64::from(plan.timescale.max(1))) as u64;
    let mut at = 0u32;
    for entry in &plan.entries {
        if entry.start_ticks <= ticks {
            at = entry.index;
        } else {
            break;
        }
    }
    video_entry_at_or_before(plan, at)
}

/// Apply one accepted control snapshot to the playback's speculative ledger.
/// The accepted playback anchor has already committed with the control
/// sequence. Marker attribution uses only ranges credited by `RenditionSink`
/// and still materialized at this exact instant.
pub(super) async fn apply_marker_prewarm_control(
    rendition: &Arc<Rendition>,
    session_id: &str,
    sequence: u64,
    snapshot: &crate::playback_control::PlaybackDemandSnapshot,
    destinations: &[MarkerDestination],
) -> Option<MarkerPrewarmOutcome> {
    let ledger = rendition
        .readers
        .lock()
        .await
        .get(session_id)
        .map(|reader| Arc::clone(&reader.marker_prewarm))?;
    let manifest = rendition.manifest.lock().await;
    let publications = rendition
        .publication_versions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut ledger = ledger
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    // A landing observed before its fire-and-forget beacon is a one-control
    // reorder latch, not durable skip intent. Any later accepted control
    // proves the beacon did not accompany that landing; retaining it would
    // let a natural traversal manufacture a hit on a future replay.
    ledger.awaiting_beacon = None;

    let outcome = if snapshot.render_state == crate::playback_control::RenderState::Seeking {
        ledger.enabled = false;
        ledger.deactivate();
        None
    } else {
        let landing_entry =
            entry_containing(&rendition.plan, snapshot.position_ms as f64 / 1_000.0);
        let outcome = ledger.observe_control_landing(
            snapshot.position_ms,
            landing_entry,
            &manifest,
            &publications,
        );
        ledger.update_control(sequence, snapshot, destinations);
        outcome
    };
    drop(ledger);
    drop(publications);
    drop(manifest);
    rendition.kick();
    outcome
}

/// Read only the persisted annotation index and project each exact client
/// landing time onto the immutable VOD plan. A store miss is intentionally a
/// no-op: marker probing belongs to `/decision`, and prewarm must never add a
/// detector or source read to the control path.
pub(super) async fn stored_marker_destinations(
    store: &dyn Store,
    file: &MediaFile,
    plan: &SegmentPlan,
    seconds_per_segment: f64,
) -> Vec<MarkerDestination> {
    let source = crate::chapter_markers::annotation_source_identity(file);
    let set = match store.timeline_annotation_set(file.id, &source).await {
        Ok(Some(set)) => set,
        Ok(None) => return Vec::new(),
        Err(error) => {
            tracing::warn!(
                target: "plurxd::vodserve",
                file_id = file.id,
                %error,
                "could not read timeline annotations for marker prewarm"
            );
            return Vec::new();
        }
    };
    let per = if seconds_per_segment > 0.0 {
        seconds_per_segment
    } else {
        1.0
    };
    let window_entries = ((f64::from(AHEAD_HORIZON_SECONDS) / per).ceil() as u32).max(1);
    let last_entry = plan.entries.last().map_or(0, |entry| entry.index);
    let mut destinations = set
        .annotations
        .into_iter()
        .map(|annotation| {
            let target_entry = entry_containing(plan, annotation.end_ms as f64 / 1_000.0);
            MarkerDestination {
                kind: annotation.kind,
                start_ms: annotation.start_ms,
                end_ms: annotation.end_ms,
                target_entry,
                window_end_entry: target_entry.saturating_add(window_entries).min(last_entry),
                eligible: matches!(
                    annotation.kind,
                    AnnotationKind::Intro | AnnotationKind::Credits
                ),
            }
        })
        .collect::<Vec<_>>();
    destinations.sort_by_key(|destination| (destination.start_ms, destination.end_ms));
    destinations
}

/// The last VIDEO entry at or before `at` — the only kind a generation may be
/// positioned on. Audio-tail entries carry no video boundary of their own
/// ([`crate::titlestore::Manifest::is_audio_tail`]'s "a scheduler must not
/// chase them as if they were independently seekable" — this is that caller
/// arriving): `vodgen` categorically refuses a generation started inside the
/// tail, so an unclamped spawn there would answer `producer_failed` on every
/// seek to the end of an affected film. The tail entries are produced by this
/// generation's own `finish`.
pub(super) fn video_entry_at_or_before(plan: &SegmentPlan, at: u32) -> u32 {
    // A shared soundtrack has no video prefix or muxed tail. Each AAC entry
    // is a valid restart boundary; replaying from zero on a far seek would
    // defeat its bounded window and delay the selected film interval.
    if !plan.entries.is_empty()
        && plan
            .entries
            .iter()
            .all(|entry| entry.kind == PlanEntryKind::AudioTail)
    {
        return plan.entry(at).map_or(0, |entry| entry.index);
    }
    let mut best = 0u32;
    for entry in &plan.entries {
        if entry.index > at {
            break;
        }
        if entry.kind == PlanEntryKind::Video {
            best = entry.index;
        }
    }
    best
}

pub(super) fn plan_duration_ms(plan: &SegmentPlan) -> i64 {
    (plan.duration_ticks().saturating_mul(1000) / u64::from(plan.timescale.max(1))) as i64
}

/// The current playback window, never the interval between every position
/// visited during this session. Admitted GETs have independent narrow pins,
/// including the publication-to-open race, so seeking does not need to retain
/// the entire intervening film.
pub(super) fn reader_window(reader: &Reader, seconds_per_segment: f64) -> ReaderWindow {
    let playhead = reader.frontier;
    let frontier = reader.frontier.saturating_add(1);
    let per = if seconds_per_segment > 0.0 {
        seconds_per_segment
    } else {
        1.0
    };
    // `ceil`, matching `Position::horizon_segments`, which is what bounds how
    // far the producer may run. Truncating made the protected range shorter
    // than the range the ahead-fill is allowed to reach, so a sweep under
    // pressure could evict the segment the producer was about to write again.
    let ahead = ((f64::from(AHEAD_HORIZON_SECONDS) / per).ceil() as u32).max(1);
    ReaderWindow {
        back: 2,
        playhead,
        frontier,
        ahead,
    }
}

pub(super) async fn open_ready(
    path: &Path,
    etag_stem: &str,
    delivery: &Arc<crate::meter::Meter>,
) -> io::Result<SegmentReady> {
    let cache_pin = crate::playback_cache::pin(path)?;
    let file = tokio::fs::File::open(path).await?;
    let len = file.metadata().await?.len();
    Ok(SegmentReady {
        observed_media_duration_ms: None,
        file: file.into(),
        len,
        etag: format!("{etag_stem}-{len}"),
        delivery: Arc::clone(delivery),
        retained_lease: None,
        cache_pin,
        projection_scratch: None,
    })
}

pub(super) fn plan_media_duration_ms(rendition: &Rendition, index: u32) -> Option<u32> {
    let timescale = u64::from(rendition.timescale);
    if timescale == 0 {
        return None;
    }
    let ticks = rendition.plan.entry(index)?.duration_ticks;
    let milliseconds = ticks.checked_mul(1000)?.checked_add(timescale - 1)? / timescale;
    u32::try_from(milliseconds)
        .ok()
        .filter(|duration| *duration > 0)
}

pub(super) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as i64)
        .unwrap_or(0)
}

pub(super) fn sub_saturating(counter: &AtomicU64, bytes: u64) {
    let _ = counter.try_update(Relaxed, Relaxed, |current| {
        Some(current.saturating_sub(bytes))
    });
}
