//! Live sessions for tests, here and in the crates that serve them.

use super::*;

/// An activated session nothing feeds, in no registry.
pub(super) fn session(node_id: &str, directory: PathBuf, generation: i64) -> Arc<LiveTvSession> {
    let now = tokio::time::Instant::now();
    Arc::new(LiveTvSession {
        capability: format!(
            "ltv1.{}.{}",
            base64url_encode(node_id.as_bytes()),
            uuid::Uuid::new_v4()
        ),
        activation_token: uuid::Uuid::new_v4().to_string(),
        request: LiveTvStartRequest {
            expected_owner_node_id: node_id.into(),
            source_node_id: node_id.into(),
            user_id: 1,
            user_name: "viewer".into(),
            // `.simple()`, because that is the only spelling on the wire:
            // 32 lower-case hex, whether a client minted it or the ingress
            // did. A fixture carrying a hyphenated UUID is a fixture that
            // cannot reproduce a real start, and that is how the owner's
            // version-4 rule survived being wrong.
            request_id: uuid::Uuid::new_v4().simple().to_string(),
            channel_id: "7.1".into(),
            config_generation: generation,
            source_serving_generation: 0,
            playback: None,
            split_ingress: true,
            client: None,
        },
        channel: LiveTvChannel {
            id: "7.1".into(),
            guide_number: "7.1".into(),
            guide_name: "Test".into(),
            favorite: false,
            drm: false,
            support: LiveTvChannelSupport::Ready,
            hd: None,
            video_codec: None,
            audio_codec: None,
            source_format: None,
        },
        device_id: "fixture-device".into(),
        output: StdMutex::new(LiveTvOutput {
            container: "hls".into(),
            video: "h264".into(),
            audio: "aac".into(),
            height: 720,
        }),
        delivery: StdMutex::new(None),
        device_ipv4: None,
        owner_serving_generation: 0,
        started: now,
        directory,
        cancel: CancellationToken::new(),
        changed: tokio::sync::Notify::new(),
        startup_waiters: AtomicUsize::new(0),
        worker: StdMutex::new(None),
        split_projection: tokio::sync::Mutex::new(split::Projection::default()),
        resource_admission: Arc::new(tokio::sync::Semaphore::new(LOCAL_RESOURCE_CONCURRENCY)),
        process: tokio::sync::Mutex::new(None),
        decoder_unavailable: Arc::new(AtomicBool::new(false)),
        source_format_changed: Arc::new(AtomicBool::new(false)),
        encoder_diagnostic: Arc::new(StdMutex::new(None)),
        source_format: Arc::new(StdMutex::new(None)),
        source_format_expires_at: Arc::new(AtomicI64::new(0)),
        tuner_bytes: Arc::new(AtomicU64::new(0)),
        codec_qualification_counted: AtomicBool::new(false),
        state: StdMutex::new(LiveTvSessionState {
            phase: LiveTvSessionPhase::Active,
            startup: None,
            activated: true,
            provisional_at: Some(now),
            last_touch: now,
            last_progress: now,
            newest_listed: None,
            media_sequence: 0,
            publication: None,
            output_progress: LiveTvOutputProgress::default(),
            encoder: "software".into(),
            error: None,
            terminal_error: None,
            cleanup: None,
        }),
        signal_cache: tokio::sync::Mutex::new(None),
        transport: StdMutex::new(None),
        seat_reserved: AtomicBool::new(false),
        start_counted: AtomicBool::new(false),
        consumer: StdMutex::new(None),
    })
}

#[cfg(feature = "test-support")]
impl LiveTvManager {
    /// Register an activated session on this owner whose published window is
    /// one transport-stream segment (`segment-000001.ts`), and return its
    /// capability. Nothing feeds it: it is what a request reads, not a start.
    pub fn publish_session_for_test(&self, segment: &[u8]) -> String {
        let directory = self.scratch_root.join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&directory).expect("live session scratch");
        let name = "segment-000001.ts";
        std::fs::write(directory.join(name), segment).expect("live segment");
        let bytes = u64::try_from(segment.len()).expect("segment length");
        let session = session(&self.node_id, directory, 1);
        session
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .publication = Some(ScratchInventory {
            playlist: format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:1\n#EXTINF:1.0,\n{name}\n"
            )
            .into_bytes(),
            split: None,
            media_sequence: 1,
            listed: 1,
            listed_seconds: 1.0,
            target_duration: 1,
            init: None,
            listed_segment_bytes: vec![(1, bytes)],
            segments: HashMap::from([(1, (name.to_owned(), bytes))]),
        });
        let capability = session.capability.clone();
        self.registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sessions
            .insert(capability.clone(), session);
        capability
    }
}
