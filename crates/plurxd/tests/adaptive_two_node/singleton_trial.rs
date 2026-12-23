use super::hdhomerun_fixture::{private_ipv4, serve_fixture_device, GUIDE_NUMBER};
use super::*;
use std::sync::atomic::AtomicU64;
use std::time::{SystemTime, UNIX_EPOCH};

const ORDINARY_QUALIFIED: &str =
    "original finite native start and close qualified the trial envelope";
const TRIAL_ENTERED: &str = "original finite trial entered its native producer";
const PROTECTED_WAIT: &str = "protected playback registered behind the original finite trial";
const TRIAL_VERIFIED: &str =
    "original finite trial verified a sustained output window before Winner";
const TRIAL_WINNER: &str = "original finite trial published its durable Winner";
const VIEWER_PREPARATION_BUDGET: Duration = Duration::from_secs(20);

fn required_path(name: &str) -> PathBuf {
    let path = std::env::var_os(name)
        .unwrap_or_else(|| panic!("an explicit fixture path in {name} is required"));
    std::fs::canonicalize(&path)
        .unwrap_or_else(|error| panic!("resolve fixture path {name}={path:?}: {error}"))
}

fn private_noswap_tmpfs() -> PathBuf {
    let root = required_path("PLURX_TEST_FINITE_NOSWAP_TMPFS");
    let mode = std::fs::metadata(&root)
        .expect("inspect tmpfs mountpoint")
        .permissions()
        .mode();
    assert_eq!(mode & 0o077, 0, "fixture tmpfs must be private: {root:?}");
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").expect("Linux mount table");
    let mountpoint = root
        .to_str()
        .expect("UTF-8 fixture mountpoint")
        .replace('\\', "\\134")
        .replace(' ', "\\040")
        .replace('\t', "\\011")
        .replace('\n', "\\012");
    assert!(
        mountinfo.lines().any(|line| {
            let Some((mount, superblock)) = line.split_once(" - ") else {
                return false;
            };
            let options: Vec<_> = superblock.split_ascii_whitespace().collect();
            mount.split_ascii_whitespace().nth(4) == Some(mountpoint.as_str())
                && matches!(options.as_slice(), ["tmpfs", _, flags]
                    if flags.split(',').any(|flag| flag == "noswap"))
        }),
        "provide the mountpoint of a private noswap tmpfs in PLURX_TEST_FINITE_NOSWAP_TMPFS"
    );
    root
}

fn native_delegation(variable: &str) -> PathBuf {
    // These calls query capabilities only. The real daemon still has to
    // prove delegation and enter its own original contained child.
    let uid = unsafe { libc::geteuid() };
    assert_ne!(uid, 0, "run the native fixture as a non-root user");
    let abi = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<libc::c_void>(),
            0usize,
            1u32,
        )
    };
    assert!(abi >= 6, "the native fixture requires Landlock ABI 6");
    let clone3 =
        unsafe { libc::syscall(libc::SYS_clone3, std::ptr::null::<libc::c_void>(), 0usize) };
    assert!(
        clone3 == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINVAL),
        "the native fixture requires an available clone3 syscall"
    );
    let root = required_path(variable);
    let controllers = std::fs::read_to_string(root.join("cgroup.subtree_control"))
        .expect("supply an isolated, writable cgroup v2 root");
    for controller in ["memory", "pids"] {
        assert!(
            controllers
                .split_ascii_whitespace()
                .any(|value| value == controller),
            "enable {controller} in the fixture delegation"
        );
    }
    for file in ["memory.max", "pids.max"] {
        let value = std::fs::read_to_string(root.join(file))
            .unwrap_or_else(|error| panic!("read the delegated {file}: {error}"));
        assert!(
            value.trim().parse::<u64>().is_ok_and(|limit| limit > 0),
            "the fixture requires an explicit positive delegated {file}"
        );
    }
    root
}

fn native_leaves(root: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(root)
        .expect("read the isolated delegated cgroup")
        .map(|entry| entry.expect("inspect cgroup entry"))
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("plurx-"))
        .map(|entry| entry.path())
}

pub(super) fn unused_native_delegation(variable: &str) -> PathBuf {
    let root = native_delegation(variable);
    assert_eq!(
        native_leaf_count(&root),
        0,
        "fixture delegation must be unused"
    );
    root
}

fn native_leaf_count(root: &Path) -> usize {
    native_leaves(root).count()
}

fn populated(leaf: &Path) -> bool {
    std::fs::read_to_string(leaf.join("cgroup.events"))
        .is_ok_and(|events| events.lines().any(|line| line == "populated 1"))
}

struct Viewer<'a> {
    client: &'a reqwest::Client,
    base: &'a str,
    token: &'a str,
}

impl Viewer<'_> {
    async fn announce_source(&self, file_id: i64, playback_id: &str) {
        // A real client asks /decision first. That handler is where the
        // serving node records that the source is present, which the local
        // media offer needs before Create can route to adaptive prepare.
        let decision = self
            .client
            .post(format!("{}/api/v1/files/{file_id}/decision", self.base))
            .bearer_auth(self.token)
            .json(&json!({"caps": {
                "v": 2,
                "video": [{"codec":"h264", "profiles":["baseline","main","high"],
                           "present":["sdr"], "max_height":1080, "max_width":1920}],
                "audio": ["aac"],
                "containers": ["mkv", "mp4"],
                "display": {"hdr":false, "dolby_vision":false}
            }}))
            .send()
            .await
            .expect("send playback decision");
        assert_eq!(
            decision.status(),
            StatusCode::OK,
            "{playback_id} decision: {}",
            decision.text().await.unwrap_or_default()
        );
    }

    async fn request_start(&self, file_id: i64, playback_id: &str) -> reqwest::Response {
        self.announce_source(file_id, playback_id).await;
        self.client
            .post(format!("{}/api/v1/files/{file_id}/hls/sessions", self.base))
            .bearer_auth(self.token)
            .json(&json!({"playback_id":playback_id,"height":480}))
            .send()
            .await
            .expect("send public HLS Create")
    }

    async fn start(&self, file_id: i64, playback_id: &str, node: &Daemon) -> Value {
        let deadline = tokio::time::Instant::now() + VIEWER_PREPARATION_BUDGET;
        tokio::time::timeout_at(deadline, self.announce_source(file_id, playback_id))
            .await
            .expect("decision within viewer preparation lifetime");
        let url = format!("{}/api/v1/files/{file_id}/hls/sessions", self.base);
        let request = json!({
            "playback_id": playback_id,
            "request_id": uuid::Uuid::new_v4(),
            "height": 480,
        });
        let start: Value = loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "{playback_id} exceeded its original preparation lifetime\n{}",
                node.diagnostics()
            );
            let response = self
                .client
                .post(&url)
                .bearer_auth(self.token)
                .json(&request)
                .header(
                    "x-plurx-startup-remaining-ms",
                    remaining.as_millis().to_string(),
                )
                .timeout(remaining)
                .send()
                .await
                .expect("send public HLS Create");
            let status = response.status();
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|seconds| *seconds > 0)
                .map(Duration::from_secs);
            let body = response.text().await.expect("read public Create response");
            let payload: Value = serde_json::from_str(&body).unwrap_or_else(|_| {
                panic!(
                    "{playback_id} Create returned {status}: {body}\n{}",
                    node.diagnostics()
                )
            });
            if status == StatusCode::OK {
                break payload;
            }
            let code = payload["code"].as_str();
            assert!(
                status == StatusCode::SERVICE_UNAVAILABLE
                    && matches!(code, Some("startup_timeout" | "media_owner_transition")),
                "{playback_id} Create: {body}\n{}",
                node.diagnostics()
            );
            let delay = retry_after.expect("a retryable Create must supply Retry-After");
            assert!(
                delay < deadline.saturating_duration_since(tokio::time::Instant::now()),
                "{playback_id} Create exhausted its original deadline: {body}\n{}",
                node.diagnostics()
            );
            println!(
                "Replaying original {playback_id} Create after {}",
                code.unwrap_or("unknown")
            );
            tokio::time::sleep(delay).await;
        };
        assert_eq!(
            start["height"], 480,
            "both runs must use the same AVC recipe"
        );
        start
    }

    async fn verified_progress(&self, started: &Value, node: &mut Daemon) {
        let id = started["session_id"].as_str().expect("session capability");
        let path = format!("/api/v1/hls/{id}/status");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            node.assert_running("waiting for positive original producer output");
            let status = get_json(self.client, self.base, self.token, &path).await;
            let service = &status["resource_service"];
            if service["phase"] == "producing"
                && service["unit"] == "media_milliseconds"
                && service["completed"]
                    .as_u64()
                    .is_some_and(|completed| completed > 0)
            {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "original producer never published a verified segment: {status}\n{}",
                node.diagnostics()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn play(&self, started: &Value) {
        self.play_segment(started, 0).await;
    }

    async fn play_segment(&self, started: &Value, index: usize) -> reqwest::Url {
        let playlist = started["playlist_url"].as_str().expect("playlist URL");
        let root = reqwest::Url::parse(self.base).expect("local daemon URL");
        let playlist = root.join(playlist).expect("resolve playlist URL");
        let deadline = Instant::now() + Duration::from_secs(10);
        let segment = loop {
            let response = self
                .client
                .get(playlist.clone())
                .bearer_auth(self.token)
                .send()
                .await
                .expect("fetch the public playlist")
                .error_for_status()
                .expect("the playlist was published");
            let text = response.text().await.expect("playlist body");
            assert!(
                text.starts_with("#EXTM3U"),
                "expected a media playlist: {text}"
            );
            if let Some(segment) = text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .nth(index)
            {
                break playlist.join(segment).expect("segment URL");
            }
            assert!(
                Instant::now() < deadline,
                "segment {index} was not published"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let response = self
            .client
            .get(segment.clone())
            .bearer_auth(self.token)
            .send()
            .await
            .expect("fetch a listed segment")
            .error_for_status()
            .expect("the listed segment was served");
        assert!(
            response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .is_some_and(|value| {
                    value.as_bytes().starts_with(b"video/")
                        || value.as_bytes() == b"application/mp4"
                }),
            "the listed segment must be media"
        );
        assert!(!response.bytes().await.expect("segment body").is_empty());
        segment
    }

    async fn settings(&self, desired: Value) {
        let response = self
            .client
            .put(format!("{}/api/v1/settings", self.base))
            .bearer_auth(self.token)
            .json(&desired)
            .send()
            .await
            .expect("public Settings write");
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "fixture Settings write: {}",
            response.text().await.expect("Settings response"),
        );
    }

    async fn stop(&self, started: &Value, node: &Daemon) {
        let id = started["session_id"].as_str().expect("session capability");
        let response = self
            .client
            .delete(format!("{}/api/v1/activity/sessions/{id}", self.base))
            .bearer_auth(self.token)
            .send()
            .await
            .expect("stop the original HLS route through Activity");
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "release refused: {}\n{}",
            response.text().await.expect("release response"),
            node.diagnostics()
        );
    }
}

async fn wait_original_removal(
    node: &mut Daemon,
    delegated: &Path,
    output: &Path,
    qualified: bool,
) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        node.assert_running("waiting for original finite removal");
        if native_leaf_count(delegated) == 0
            && !output.exists()
            && (!qualified || node.diagnostics().contains(ORDINARY_QUALIFIED))
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "original close or required qualification remains unverified at {delegated:?} / {output:?}\n{}",
            node.diagnostics()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires private noswap tmpfs, delegated cgroup v2, non-root clone3 and Landlock ABI6, and native FFmpeg/FFprobe"]
async fn activated_hiqlite_singleton_qualifies_and_adopts_a_real_native_vod_trial() {
    run_singleton_trial(false).await;
}

/// Uses PLURX_TEST_FINITE_NOSWAP_TMPFS, PLURX_TEST_FINITE_NATIVE_ROOT,
/// PLURX_FFMPEG and PLURX_FFPROBE just like the original singleton trial.
/// The test user also needs exclusive fixture ports 80 and 5004 on an
/// isolated private IPv4 network.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires the native trial prerequisites and an isolated private IPv4 with non-root access to ports 80 and 5004"]
async fn activated_hiqlite_singleton_closes_native_trial_before_dvr_capture_opens() {
    run_singleton_trial(true).await;
}

/// Same prerequisites as the original singleton trial. After the ordinary
/// qualification closes, a different title keeps an ordinary contained
/// producer playing while the qualified recipe's second Create admits,
/// verifies and adopts its native trial beside that incumbent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires private noswap tmpfs, delegated cgroup v2, non-root clone3 and Landlock ABI6, and native FFmpeg/FFprobe"]
async fn activated_hiqlite_singleton_adopts_a_native_vod_trial_beside_a_playing_incumbent() {
    run_singleton_trial_variant(TrialVariant::BesideIncumbent).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires native trial prerequisites and isolated IPv4 tuner fixture ports"]
async fn three_voter_dvr_intent_closes_original_native_trial_before_capture_opens() {
    run_singleton_trial_variant(TrialVariant::CrossVoterCapture).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrialVariant {
    Alone,
    Capture,
    CrossVoterCapture,
    BesideIncumbent,
}

async fn run_singleton_trial(with_capture: bool) {
    run_singleton_trial_variant(if with_capture {
        TrialVariant::Capture
    } else {
        TrialVariant::Alone
    })
    .await;
}

const TRIAL_DOMAIN: &str = "singleton-shared-media";
const DVR_TRIAL_DOMAIN: &str = "protected:dvr";
const VOTER_RECORDING_ROOT: &str = "fixture-recordings";
const STORAGE_DOMAINS: &str = "/api/v1/cluster/work/storage-domains";

struct TrialDomain {
    database: PathBuf,
}

impl TrialDomain {
    async fn configure(viewer: &Viewer<'_>, data: &Path, media: &Path) -> Self {
        let state = get_json(viewer.client, viewer.base, viewer.token, STORAGE_DOMAINS).await;
        let library = state["libraries"]
            .as_array()
            .expect("libraries with configurable storage roots")
            .iter()
            .find(|library| library["name"] == "Adaptive")
            .expect("scanned trial library");
        viewer
            .client
            .put(format!("{}{STORAGE_DOMAINS}", viewer.base))
            .bearer_auth(viewer.token)
            .json(&json!([{
                "library_id": library["id"],
                "root_path": media.to_str().expect("fixture source root"),
                "domain_id": TRIAL_DOMAIN
            }]))
            .send()
            .await
            .expect("save the explicit shared source mapping")
            .error_for_status()
            .expect("shared source mapping accepted");
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let state = get_json(viewer.client, viewer.base, viewer.token, STORAGE_DOMAINS).await;
            if state["mappings"].as_array().is_some_and(|mappings| {
                mappings
                    .iter()
                    .any(|mapping| mapping["domain_id"] == TRIAL_DOMAIN)
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "shared domain not applied: {state}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Self::at_voter(data)
    }

    fn at_voter(data: &Path) -> Self {
        Self {
            database: data.join("hiqlite/state_machine/db/plurx.db"),
        }
    }

    fn connect(&self) -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_with_flags(
            &self.database,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("read only the isolated singleton Store");
        conn.busy_timeout(Duration::from_millis(100))
            .expect("bound the fixture read");
        conn
    }

    fn original_holder(&self) -> Option<String> {
        self.holder(&format!("source_io:{TRIAL_DOMAIN}"))
    }

    fn holder(&self, domain: &str) -> Option<String> {
        use rusqlite::OptionalExtension;
        self.connect()
            .query_row(
                "SELECT attempt_id FROM adaptive_trial_domain_holds WHERE domain_key=?1",
                [domain],
                |row| row.get(0),
            )
            .optional()
            .expect("read the exact shared-domain claim")
    }

    fn exact_dvr_close_observed(&self, holder: &str) -> bool {
        self.connect()
            .query_row(
                "SELECT EXISTS(
                     SELECT 1 FROM media_resource_attempts WHERE attempt_id=?1 AND phase='closed'
                 ) AND NOT EXISTS(
                     SELECT 1 FROM adaptive_trial_domain_holds WHERE domain_key=?2
                 )",
                [holder, DVR_TRIAL_DOMAIN],
                |row| row.get(0),
            )
            .unwrap_or(false)
    }

    async fn wait_for_release(&self, holder: &str, phase: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if self.original_holder().is_none() {
                let (actual, session, publication): (String, String, Option<i64>) = self
                    .connect()
                    .query_row(
                        "SELECT a.phase, a.session_id, s.publication_ready_at_ms
                         FROM media_resource_attempts a
                         LEFT JOIN media_sessions s ON s.incarnation_id=a.route_incarnation_id
                         WHERE a.attempt_id=?1",
                        [holder],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .expect("original trial attempt after the domain was released");
                assert_eq!(actual, phase, "domain released from the wrong phase");
                if phase == "winner" {
                    assert_eq!(publication, Some(0), "domain released before publication");
                }
                return session;
            }
            assert!(
                Instant::now() < deadline,
                "original shared-domain claim still held"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

struct JoinedTrialVoter {
    daemon: Daemon,
    base: String,
    data: PathBuf,
}

async fn join_trial_voter(
    root: &Path,
    origin: &Viewer<'_>,
    name: &str,
    ffmpeg: &Path,
    ffprobe: &Path,
    recorder: bool,
) -> JoinedTrialVoter {
    let data = root.join(name);
    std::fs::create_dir(&data).expect("private voter data");
    let capture_root = data.join(VOTER_RECORDING_ROOT);
    if recorder {
        std::fs::create_dir(&capture_root).expect("recording voter's storage");
    } else {
        std::fs::write(&capture_root, "").expect("voter has no DVR storage mount");
    }
    let token = origin
        .client
        .post(format!("{}/api/v1/cluster/join-tokens", origin.base))
        .bearer_auth(origin.token)
        .json(&json!({"expires_in_seconds": 600}))
        .send()
        .await
        .expect("issue actual voter join token")
        .error_for_status()
        .expect("join token issued")
        .json::<Value>()
        .await
        .expect("join token response");
    let token = token["token"].as_str().expect("join token");
    let join_file = root.join(format!("{name}.join"));
    std::fs::write(&join_file, format!("{token}\n")).expect("write original join token");
    std::fs::set_permissions(&join_file, Permissions::from_mode(0o600))
        .expect("private join token");
    let mut ports = std::array::from_fn::<_, 3, _>(|_| ReservedPort::new());
    let [http, raft, api] = std::array::from_fn(|index| ports[index].port);
    let config = root.join(format!("{name}.toml"));
    std::fs::write(
        &config,
        node_config(http, &data, raft, api, http, Some(&join_file)),
    )
    .expect("real joined voter config");
    for port in &mut ports {
        port.release();
    }
    let mut daemon =
        Daemon::spawn_configured(&config, root.join(format!("{name}.log")), name, |command| {
            command
                .current_dir(&data)
                .env_remove("PLURX_NATIVE_CGROUP_ROOT")
                .env_remove("PLURX_NATIVE_CGROUP_LEAF_LIMITS")
                .env("PLURX_FFMPEG", ffmpeg)
                .env("PLURX_FFPROBE", ffprobe);
        });
    wait_ready(origin.client, &mut daemon, http).await;
    JoinedTrialVoter {
        daemon,
        base: format!("http://127.0.0.1:{http}"),
        data,
    }
}

async fn wait_for_trial_voters(origin: &Viewer<'_>, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let roster = get_json(
            origin.client,
            origin.base,
            origin.token,
            "/api/v1/cluster/nodes",
        )
        .await;
        if roster["nodes"].as_array().is_some_and(|nodes| {
            nodes.len() == count && nodes.iter().all(|node| node["is_voter"] == true)
        }) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "expected {count} committed voters: {roster}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn healthy_trial_leader(roster: &Value) -> Option<&str> {
    let nodes = roster["nodes"].as_array()?;
    if nodes.len() != 3
        || roster["recovery"]["quorum_available"] != true
        || !nodes
            .iter()
            .all(|node| node["is_voter"] == true && node["reachable"] == true)
    {
        return None;
    }
    let mut leaders = nodes.iter().filter(|node| node["is_leader"] == true);
    let leader = leaders.next()?;
    if leaders.next().is_some() {
        return None;
    }
    leader["node_id"].as_str()
}

async fn move_trial_leadership_off_a(origin: &Viewer<'_>, recorder: &Viewer<'_>) {
    // Once A's application is paused, B and C must be able to commit on the
    // existing leader without spending the native trial budget on election.
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut requested_election = false;
    loop {
        let a = get_json(
            origin.client,
            origin.base,
            origin.token,
            "/api/v1/cluster/nodes",
        )
        .await;
        let b = get_json(
            recorder.client,
            recorder.base,
            recorder.token,
            "/api/v1/cluster/nodes",
        )
        .await;
        if let Some(leader) =
            healthy_trial_leader(&a).filter(|leader| healthy_trial_leader(&b) == Some(*leader))
        {
            let trial_node = a["local_node_id"].as_str().expect("trial voter identity");
            if leader != trial_node {
                eprintln!("fixture proved active non-trial Raft leader {leader}");
                return;
            }
            let caught_up_follower = b["nodes"].as_array().is_some_and(|nodes| {
                nodes.iter().any(|node| {
                    node["is_leader"] == false
                        && node["apply_lag_entries"] == 0
                        && node["maintenance"] == false
                        && node["removal_pending"] == false
                })
            });
            if !requested_election && caught_up_follower {
                let response = recorder
                    .client
                    .post(format!("{}/api/v1/cluster/election", recorder.base))
                    .bearer_auth(recorder.token)
                    .send()
                    .await
                    .expect("ask real voters to hand off Raft leadership");
                assert!(
                    response.status().is_success(),
                    "fixture Raft leadership handoff: {}",
                    response.text().await.expect("election response"),
                );
                requested_election = true;
            }
        }
        assert!(
            Instant::now() < deadline,
            "fixture could not prove a reachable non-trial Raft leader: A={a}, B={b}",
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn run_singleton_trial_variant(variant: TrialVariant) {
    let cross_voter = variant == TrialVariant::CrossVoterCapture;
    static DELEGATION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _owned_fixture_slot = DELEGATION.lock().await;
    let ffmpeg = required_path("PLURX_FFMPEG");
    let ffprobe = required_path("PLURX_FFPROBE");
    let delegated = unused_native_delegation("PLURX_TEST_FINITE_NATIVE_ROOT");
    let ram = tempfile::tempdir_in(private_noswap_tmpfs()).expect("isolated tmpfs fixture");
    let root = canonical_tempdir();
    let data = root.path().join("data");
    let media = ram.path().join("media");
    let cache = match std::env::var_os("PLURX_TEST_FINITE_CACHE_DIR") {
        Some(directory) => {
            let directory = PathBuf::from(directory);
            assert!(directory.is_absolute() && directory.is_dir());
            assert!(
                std::fs::read_dir(&directory)
                    .expect("inspect the private finite cache mount")
                    .next()
                    .is_none(),
                "the fixture cache mount must start empty"
            );
            directory
        }
        None => ram.path().join("cache"),
    };
    std::fs::create_dir(&data).expect("trial voter data directory");
    if cross_voter {
        std::fs::write(data.join(VOTER_RECORDING_ROOT), "")
            .expect("trial voter has no DVR storage mount");
    }
    std::fs::create_dir(&media).expect("singleton media directory");
    drop(SqliteStore::open(&data.join("plurx.db")).expect("legacy activation source"));

    // Leave enough media to stop the original running producer after its
    // first verified segment. A 12 fps colour source keeps the test focused on
    // the supported startup envelope rather than 60 fps encode throughput.
    write_fixture(
        ffmpeg.to_str().expect("FFmpeg path"),
        &media.join("Singleton VOD Trial (2024).mkv"),
        "smptebars=size=1280x720:rate=12:duration=90",
        "sine=frequency=440:sample_rate=48000:duration=90",
        "24",
    );
    let mut ports = std::array::from_fn::<_, 3, _>(|_| ReservedPort::new());
    let [http, raft, api] = std::array::from_fn(|index| ports[index].port);
    let base = format!("http://127.0.0.1:{http}");
    let config = root.path().join("plurx.toml");
    let configuration = node_config(http, &data, raft, api, http, None).replacen(
        "[cluster]\n",
        &format!("cache_dir = \"{}\"\n[cluster]\n", toml_path(&cache)),
        1,
    );
    std::fs::write(&config, configuration).expect("real singleton daemon config");
    for port in &mut ports {
        port.release();
    }
    let mut node = Daemon::spawn_configured(
        &config,
        root.path().join("plurxd.log"),
        "native-singleton",
        |command| {
            if cross_voter {
                command.current_dir(&data);
            }
            command
                .env("PLURX_NATIVE_CGROUP_ROOT", &delegated)
                .env("PLURX_FFMPEG", &ffmpeg)
                .env("PLURX_FFPROBE", &ffprobe)
                .env(
                    "PLURX_LOG",
                    "info,plurxd::vodserve=debug,plurxd::admission=debug,plurx_core::adaptive_resources=debug",
                );
        },
    );
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(30))
        .build()
        .expect("fixture HTTP client");
    wait_ready(&client, &mut node, http).await;
    node.wait_for_boot_caption_probe().await;
    assert!(
        data.join("hiqlite/activation.json").is_file(),
        "Hiqlite must activate"
    );
    let setup = client
        .post(format!("{base}/api/v1/setup"))
        .json(&json!({"username":"owner","password":"adaptive-singleton-password"}))
        .send()
        .await
        .expect("public singleton setup")
        .error_for_status()
        .expect("setup succeeded");
    let setup: Value = setup.json().await.expect("setup token");
    let token = setup["token"].as_str().expect("owner token");
    let roster = get_json(&client, &base, token, "/api/v1/cluster/nodes").await;
    assert_eq!(roster["replication"]["backend"], "replicated");
    let members = roster["nodes"].as_array().expect("committed roster");
    assert_eq!(members.len(), 1, "exactly one member and no learners");
    assert_eq!(members[0]["node_id"], roster["local_node_id"]);
    assert_eq!(members[0]["is_voter"], true);
    let viewer = Viewer {
        client: &client,
        base: &base,
        token,
    };
    let (file_id, _) = scan_fixture(&client, &mut node, &base, token, &media, None).await;
    if cross_voter {
        // Keep ordinary local placement after the other voters join.
        viewer
            .settings(json!({"cluster_media_pool_enabled": false}))
            .await;
    }
    // Keep the incumbent performance case as the unmapped control.
    let trial_domain = if variant == TrialVariant::BesideIncumbent {
        None
    } else {
        Some(TrialDomain::configure(&viewer, &data, &media).await)
    };
    let singleton_capture = if variant == TrialVariant::Capture {
        let capture_root = root.path().join("recordings");
        std::fs::create_dir(&capture_root).expect("private singleton DVR recordings");
        Some(CaptureFixture::start(&viewer, &ffmpeg, &capture_root).await)
    } else {
        None
    };
    let renditions = cache.join("renditions");

    let ordinary = viewer.start(file_id, "ordinary-qualification", &node).await;
    viewer.verified_progress(&ordinary, &mut node).await;
    viewer.play(&ordinary).await;
    assert_eq!(
        native_leaf_count(&delegated),
        1,
        "ordinary qualification needs its original running native owner"
    );
    assert!(
        !node.diagnostics().contains(TRIAL_VERIFIED),
        "cold entry must use ordinary admission"
    );
    let output = std::fs::read_dir(&renditions)
        .expect("finite rendition root")
        .map(|entry| entry.expect("rendition entry"))
        .find(|entry| entry.file_type().expect("rendition entry type").is_dir())
        .expect("original ordinary rendition")
        .path();
    viewer.stop(&ordinary, &node).await;
    wait_original_removal(&mut node, &delegated, &output, true).await;

    // Qualify the exact mapped recipe on A before changing the topology.
    // A stays running with the same local native envelope and cache.
    let (mut recorder, mut quorum_voter, capture) = if cross_voter {
        let recorder = join_trial_voter(
            root.path(),
            &viewer,
            "native-dvr-b",
            &ffmpeg,
            &ffprobe,
            true,
        )
        .await;
        wait_for_trial_voters(&viewer, 2).await;
        let quorum = join_trial_voter(
            root.path(),
            &viewer,
            "native-quorum-c",
            &ffmpeg,
            &ffprobe,
            false,
        )
        .await;
        wait_for_trial_voters(&viewer, 3).await;
        let capture_viewer = Viewer {
            client: &client,
            base: &recorder.base,
            token,
        };
        let capture =
            CaptureFixture::start(&capture_viewer, &ffmpeg, Path::new(VOTER_RECORDING_ROOT)).await;
        move_trial_leadership_off_a(&viewer, &capture_viewer).await;
        (Some(recorder), Some(quorum), Some(capture))
    } else {
        (None, None, singleton_capture)
    };

    if let Some(capture) = capture {
        let target = NativeCaptureTarget {
            file_id,
            delegated: &delegated,
            output: &output,
            domain: trial_domain.as_ref().expect("mapped capture trial"),
        };
        capture
            .preempt_native_trial(&viewer, &mut node, recorder.as_mut(), target)
            .await;
        if let Some(quorum) = quorum_voter.as_mut() {
            quorum
                .daemon
                .assert_running("third voter sustained capture quorum");
            wait_for_trial_voters(&viewer, 3).await;
        }
        return;
    }
    if variant == TrialVariant::BesideIncumbent {
        // Prepared only after qualification closed, so its scan and probes
        // cannot disturb the measured ordinary owner. A different title has
        // a different trial key and stays on ordinary admission. It is long
        // enough that its producer outlives the trial.
        let incumbent_media = ram.path().join("incumbent-media");
        std::fs::create_dir(&incumbent_media).expect("incumbent media directory");
        write_fixture(
            ffmpeg.to_str().expect("FFmpeg path"),
            &incumbent_media.join("Singleton VOD Incumbent (2023).mkv"),
            "smptebars=size=1280x720:rate=12:duration=600",
            "sine=frequency=330:sample_rate=48000:duration=600",
            "24",
        );
        let incumbent_file =
            scan_incumbent(&client, &mut node, &base, token, &incumbent_media).await;
        trial_beside_incumbent(
            &viewer,
            &mut node,
            (file_id, incumbent_file),
            &delegated,
            &renditions,
            &ordinary,
        )
        .await;
        return;
    }

    // Same exact source and byte recipe, but a new viewer attempt. A
    // surviving retained output or a normal fallback cannot emit this
    // milestone, which is before the durable Winner may publish.
    let domain = trial_domain.as_ref().expect("mapped standalone trial");
    let (trial, holder) = tokio::join!(
        viewer.start(file_id, "qualified-native-trial", &node),
        async {
            let deadline = Instant::now() + VIEWER_PREPARATION_BUDGET;
            loop {
                if node.diagnostics().contains(TRIAL_ENTERED)
                    && native_leaves(&delegated).any(|leaf| populated(&leaf))
                {
                    break domain
                        .original_holder()
                        .expect("native trial must hold its mapped domain");
                }
                assert!(
                    Instant::now() < deadline,
                    "the mapped native trial never entered"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    );
    let session = domain.wait_for_release(&holder, "winner").await;
    assert_eq!(trial["session_id"].as_str(), Some(session.as_str()));
    assert_ne!(trial["session_id"], ordinary["session_id"]);
    assert_eq!(
        node.diagnostics().matches(TRIAL_VERIFIED).count(),
        1,
        "second Create never admitted a qualified native trial\n{}",
        node.diagnostics()
    );
    viewer.play(&trial).await;
    viewer.stop(&trial, &node).await;
    wait_original_removal(&mut node, &delegated, &output, false).await;
}

/// The shared scan helper names its library "Adaptive"; a second library
/// needs its own name. Otherwise this is the same public scan and lookup.
async fn scan_incumbent(
    client: &reqwest::Client,
    node: &mut Daemon,
    base: &str,
    token: &str,
    media: &Path,
) -> i64 {
    let library = client
        .post(format!("{base}/api/v1/libraries"))
        .bearer_auth(token)
        .json(&json!({"name":"Incumbent","kind":"movies","paths":[media.to_string_lossy()]}))
        .send()
        .await
        .expect("create incumbent library");
    assert_eq!(library.status(), StatusCode::OK);
    let library_id = library.json::<Value>().await.expect("library JSON")["id"]
        .as_i64()
        .expect("library id");
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        node.assert_running("waiting for the incumbent scan");
        let page = get_json(
            client,
            base,
            token,
            &format!("/api/v1/libraries/{library_id}/items"),
        )
        .await;
        if let Some(item_id) = page["items"]
            .as_array()
            .and_then(|items| items.first())
            .and_then(|item| item["id"].as_i64())
        {
            let detail = get_json(client, base, token, &format!("/api/v1/items/{item_id}")).await;
            if let Some(file_id) = detail["files"]
                .as_array()
                .and_then(|files| files.first())
                .and_then(|file| file["id"].as_i64())
            {
                return file_id;
            }
        }
        assert!(
            Instant::now() < deadline,
            "incumbent scan never published a file\n{}",
            node.diagnostics()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn rendition_output_paths(root: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(root)
        .expect("read the isolated rendition root")
        .map(|entry| entry.expect("rendition entry"))
        // The daemon owns this cache index for its whole lifetime.
        .filter(|entry| entry.file_name() != ".retained" && entry.path().is_dir())
        .map(|entry| entry.path())
        .collect()
}

async fn trial_beside_incumbent(
    viewer: &Viewer<'_>,
    node: &mut Daemon,
    (file_id, incumbent_file): (i64, i64),
    delegated: &Path,
    renditions: &Path,
    ordinary: &Value,
) {
    let incumbent = viewer
        .start(incumbent_file, "playing-incumbent", node)
        .await;
    viewer.verified_progress(&incumbent, node).await;
    let first = viewer.play_segment(&incumbent, 0).await;
    let incumbent_outputs = rendition_output_paths(renditions);
    let [incumbent_output] = incumbent_outputs.as_slice() else {
        panic!("the incumbent must own exactly one rendition directory: {incumbent_outputs:?}");
    };
    let incumbent_leaf = native_leaves(delegated)
        .find(|leaf| populated(leaf))
        .expect("the incumbent runs in its own original native leaf");
    assert_eq!(native_leaf_count(delegated), 1);
    assert!(
        !node.diagnostics().contains(TRIAL_VERIFIED),
        "an unqualified title must use ordinary admission"
    );

    // The incumbent is not stopped. The qualified recipe's second Create
    // must admit its trial beside it, not wait for or replace it.
    let limits = std::env::var("PLURX_NATIVE_CGROUP_LEAF_LIMITS")
        .expect("the overlap fixture requires explicit producer leaf limits");
    let (memory, tasks) = limits
        .split_once(',')
        .expect("configured native leaf limits");
    let producer_limits = |leaf: &Path| {
        [("memory.max", memory), ("pids.max", tasks)]
            .into_iter()
            .all(|(control, expected)| {
                std::fs::read_to_string(leaf.join(control))
                    .is_ok_and(|actual| actual.trim() == expected)
            })
    };
    assert!(producer_limits(&incumbent_leaf));
    let (trial, (trial_leaf, during)) = tokio::join!(
        viewer.start(file_id, "trial-beside-incumbent", node),
        async {
            let deadline = Instant::now() + VIEWER_PREPARATION_BUDGET;
            loop {
                if let Some(leaf) = native_leaves(delegated).find(|leaf| {
                    leaf != &incumbent_leaf && populated(leaf) && producer_limits(leaf)
                }) {
                    assert!(
                        populated(&incumbent_leaf),
                        "both original producers must be live"
                    );
                    break (leaf, viewer.play_segment(&incumbent, 1).await);
                }
                assert!(
                    Instant::now() < deadline,
                    "the trial never populated a separate leaf beside the incumbent\n{}",
                    node.diagnostics()
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    );
    assert!(
        first != during,
        "the incumbent must advance during trial Create"
    );
    assert_ne!(trial["session_id"], ordinary["session_id"]);
    assert_ne!(trial["session_id"], incumbent["session_id"]);
    let diagnostics = node.diagnostics();
    assert!(
        diagnostics.contains(TRIAL_ENTERED),
        "second Create never entered a native trial\n{diagnostics}"
    );
    assert_eq!(
        diagnostics.matches(TRIAL_VERIFIED).count(),
        1,
        "second Create never verified a native trial beside the incumbent\n{diagnostics}"
    );
    let mut winners = diagnostics
        .lines()
        .filter(|line| line.contains(TRIAL_WINNER));
    let session = trial["session_id"].as_str().expect("trial session id");
    assert!(
        winners
            .next()
            .is_some_and(|winner| winner.contains(session))
            && winners.next().is_none(),
        "the returned trial session must be the one durable Winner\n{diagnostics}"
    );
    assert!(
        populated(&incumbent_leaf),
        "the incumbent producer must still be running beside the trial\n{diagnostics}"
    );
    assert!(
        populated(&trial_leaf),
        "the verified trial must retain its original leaf"
    );
    assert!(producer_limits(&incumbent_leaf) && producer_limits(&trial_leaf));
    let original_outputs = rendition_output_paths(renditions);
    let trial_output = original_outputs
        .iter()
        .find(|output| *output != incumbent_output)
        .expect("the adopted trial has its own rendition directory");
    assert_eq!(original_outputs.len(), 2);
    assert!(original_outputs.contains(incumbent_output));
    viewer.play(&trial).await;
    // Both viewers are still served after adoption.
    let after = viewer.play_segment(&incumbent, 2).await;
    assert!(
        during != after,
        "the incumbent must keep advancing after adoption"
    );
    viewer.stop(&trial, node).await;
    viewer.stop(&incumbent, node).await;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let leaves = native_leaf_count(delegated);
        let remaining_outputs = rendition_output_paths(renditions);
        if leaves == 0 && remaining_outputs.is_empty() {
            break;
        }
        node.assert_running("waiting for both original native closes");
        assert!(
            Instant::now() < deadline,
            "original trial {trial_output:?} or incumbent {incumbent_output:?} cleanup remains unverified. Native leaves {leaves}, output directories {remaining_outputs:?}\n{}",
            node.diagnostics()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

struct TrialPaths {
    leaf: PathBuf,
    output: PathBuf,
    exact_close: Option<(TrialDomain, String)>,
}

struct NativeCaptureTarget<'a> {
    file_id: i64,
    delegated: &'a Path,
    output: &'a Path,
    domain: &'a TrialDomain,
}

struct PausedTrialDaemon<'a> {
    original: &'a Daemon,
    pid: libc::pid_t,
}

impl<'a> PausedTrialDaemon<'a> {
    async fn pause(original: &'a Daemon) -> Self {
        let pid = libc::pid_t::try_from(original.child.id()).expect("owned trial daemon PID");
        // Signal only the harness-owned daemon, leaving its native child
        // running and its original continuous deadlines in force.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
        let paused = Self { original, pid };
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let status = std::fs::read_to_string(format!("/proc/{pid}/status"))
                .expect("inspect owned daemon stop");
            if status.lines().any(|line| line.starts_with("State:\tT")) {
                eprintln!("paused only trial daemon {pid} until voter B commits DVR intent");
                return paused;
            }
            assert!(Instant::now() < deadline, "daemon never stopped: {status}");
            tokio::task::yield_now().await;
        }
    }
}

impl Drop for PausedTrialDaemon<'_> {
    fn drop(&mut self) {
        let result = unsafe { libc::kill(self.pid, libc::SIGCONT) };
        if result == 0 {
            eprintln!("resumed original trial daemon {}", self.pid);
        } else if !std::thread::panicking() {
            panic!(
                "could not resume original trial daemon: {}",
                self.original.diagnostics()
            );
        }
    }
}

struct CaptureFixture {
    channel_id: String,
    original: Arc<Mutex<Option<TrialPaths>>>,
    opens: Arc<AtomicU64>,
    closed_tuner_processes: Arc<AtomicU64>,
    early_open: Arc<AtomicBool>,
}

impl CaptureFixture {
    async fn start(viewer: &Viewer<'_>, ffmpeg: &Path, root: &Path) -> Self {
        let address = private_ipv4();
        let original = Arc::new(Mutex::new(None::<TrialPaths>));
        let opens = Arc::new(AtomicU64::new(0));
        let early_open = Arc::new(AtomicBool::new(false));
        let observe_open = {
            let original = Arc::clone(&original);
            let early_open = Arc::clone(&early_open);
            Arc::new(move || {
                let original = original.lock().expect("current original paths");
                // This is the actual tuner GET. Require positive absence of
                // both original paths, including after a failed filesystem read.
                if original.as_ref().is_none_or(|paths| {
                    !matches!(paths.leaf.try_exists(), Ok(false))
                        || !matches!(paths.output.try_exists(), Ok(false))
                        || paths.exact_close.as_ref().is_some_and(|(domain, holder)| {
                            !domain.exact_dvr_close_observed(holder)
                        })
                }) {
                    early_open.store(true, Ordering::Release);
                }
            })
        };
        let closed_tuner_processes = serve_fixture_device(
            address.clone(),
            ffmpeg.to_owned(),
            Arc::clone(&opens),
            Some(observe_open),
        )
        .await;
        let current = get_json(viewer.client, viewer.base, viewer.token, "/api/v1/settings").await;
        viewer
            .settings(json!({
                "live_tv_config_generation": current["live_tv_config_generation"],
                "live_tv_device_ipv4": address,
                "live_tv_enabled": true
            }))
            .await;
        viewer
            .settings(json!({
                "dvr_enabled": false,
                "dvr_root": root,
                "dvr_free_floor_gb": 0,
                "dvr_pad_end_s": 0
            }))
            .await;
        // Keep DVR off until the original trial is observably active. Its
        // enabled scheduler holds the protected admission lane even when
        // there are no due rows. Discovery and lineup only are safe now.
        let lineup = get_json(
            viewer.client,
            viewer.base,
            viewer.token,
            "/api/v1/live-tv/channels",
        )
        .await;
        let channel_id = lineup["channels"]
            .as_array()
            .expect("channels")
            .iter()
            .find(|row| row["guide_number"] == GUIDE_NUMBER)
            .expect("fixture tuner channel")["id"]
            .as_str()
            .expect("fixture channel id")
            .to_owned();
        assert_eq!(
            opens.load(Ordering::Acquire),
            0,
            "lineup is not a tuner open"
        );
        Self {
            channel_id,
            original,
            opens,
            closed_tuner_processes,
            early_open,
        }
    }

    async fn preempt_native_trial(
        self,
        viewer: &Viewer<'_>,
        node: &mut Daemon,
        mut recorder: Option<&mut JoinedTrialVoter>,
        target: NativeCaptureTarget<'_>,
    ) {
        let NativeCaptureTarget {
            file_id,
            delegated,
            output,
            domain,
        } = target;
        let capture_base = recorder
            .as_ref()
            .map_or_else(|| viewer.base.to_owned(), |voter| voter.base.clone());
        let capture_viewer = Viewer {
            client: viewer.client,
            base: &capture_base,
            token: viewer.token,
        };
        let capture_voter = if let Some(voter) = recorder.as_ref() {
            let roster = get_json(
                capture_viewer.client,
                capture_viewer.base,
                capture_viewer.token,
                "/api/v1/cluster/nodes",
            )
            .await;
            let id = roster["local_node_id"]
                .as_str()
                .expect("recording voter identity");
            Some((id.to_owned(), TrialDomain::at_voter(&voter.data)))
        } else {
            None
        };
        let request = viewer.request_start(file_id, "dvr-preempts-trial");
        tokio::pin!(request);
        let capture_intent = async {
            let deadline = Instant::now() + Duration::from_secs(8);
            let leaf = loop {
                let entered = node.diagnostics().contains(TRIAL_ENTERED);
                if let Some(leaf) = native_leaves(delegated).find(|leaf| entered && populated(leaf))
                {
                    break leaf;
                }
                assert!(
                    Instant::now() < deadline,
                    "no active original native trial\n{}",
                    node.diagnostics()
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            let holder = domain
                .original_holder()
                .expect("active trial must hold its mapped domain");
            assert!(
                output.is_dir(),
                "the new trial must own the same rendition key"
            );
            let paused = if capture_voter.is_some() {
                Some(PausedTrialDaemon::pause(node).await)
            } else {
                None
            };
            let exact_close = capture_voter.as_ref().map(|(_, recorder_domain)| {
                assert_eq!(
                    domain.holder(DVR_TRIAL_DOMAIN).as_deref(),
                    Some(holder.as_str()),
                    "the active native producer must own the global DVR slot",
                );
                (
                    TrialDomain {
                        database: recorder_domain.database.clone(),
                    },
                    holder.clone(),
                )
            });
            *self.original.lock().expect("record the original paths") = Some(TrialPaths {
                leaf: leaf.clone(),
                output: output.to_owned(),
                exact_close,
            });
            assert_eq!(self.opens.load(Ordering::Acquire), 0);
            // A real replicated write completes while the exact original
            // cgroup is still populated. No capture intent exists yet.
            if paused.is_none() {
                viewer.settings(json!({"dvr_pad_end_s": 3})).await;
                assert!(
                    populated(&leaf),
                    "the Settings write must finish while the trial is active"
                );
            }
            let capture_intent = async {
                capture_viewer.settings(json!({"dvr_enabled": true})).await;
                let now = i64::try_from(
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .expect("wall clock")
                        .as_secs(),
                )
                .expect("unix seconds");
                let response = capture_viewer
                    .client
                    .post(format!("{}/api/v1/dvr/recordings", capture_viewer.base))
                    .bearer_auth(capture_viewer.token)
                    .json(&json!({
                        "channel_id": self.channel_id,
                        "capture_start": now,
                        "capture_end": now + 180,
                        "title": "Native trial protected capture fixture"
                    }))
                    .send()
                    .await
                    .expect("schedule actual protected manual capture");
                let status = response.status();
                let recording: Value = response.json().await.expect("recording response");
                assert_eq!(
                    status,
                    StatusCode::CREATED,
                    "{recording}\n{}",
                    node.diagnostics()
                );
                recording
            };
            let recording = if let Some((_, observer)) = &capture_voter {
                let recording = tokio::time::timeout(Duration::from_secs(6), capture_intent)
                    .await
                    .expect("remaining voters committed manual intent while A was paused");
                assert!(
                    populated(&leaf) && output.is_dir(),
                    "B must commit while A owns physical work"
                );
                assert_eq!(
                    observer.holder(DVR_TRIAL_DOMAIN).as_deref(),
                    Some(holder.as_str())
                );
                assert_eq!(
                    self.opens.load(Ordering::Acquire),
                    0,
                    "capture blocked under exact hold"
                );
                recording
            } else {
                capture_intent.await
            };
            drop(paused);
            (leaf, recording, holder)
        };
        let (response, (leaf, recording, holder)) = tokio::join!(&mut request, capture_intent);
        assert_eq!(
            response.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "the preempted Create did not refuse: {}\n{}",
            response.text().await.expect("Create refusal"),
            node.diagnostics()
        );
        let diagnostics = node.diagnostics();
        assert!(
            capture_voter.is_some() || diagnostics.contains(PROTECTED_WAIT),
            "protected demand did not meet the original trial\n{diagnostics}"
        );
        assert!(
            !diagnostics.contains(TRIAL_VERIFIED),
            "the preempted trial reached Winner evidence\n{diagnostics}"
        );
        wait_original_removal(node, delegated, output, false).await;
        assert!(!leaf.try_exists().expect("observe original cgroup removal"));
        domain.wait_for_release(&holder, "closed").await;

        let id = recording["id"].as_str().expect("original recording id");
        let route = format!("/api/v1/dvr/recordings/{id}");
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(voter) = recorder.as_deref_mut() {
                voter
                    .daemon
                    .assert_running("waiting for voter B's physical recording");
            } else {
                node.assert_running("waiting for the original DVR scheduler capture");
            }
            let row = get_json(
                capture_viewer.client,
                capture_viewer.base,
                capture_viewer.token,
                &route,
            )
            .await;
            if row["state"] == "recording" && row["bytes"].as_i64().is_some_and(|bytes| bytes > 0) {
                if let Some((owner, _)) = &capture_voter {
                    assert_eq!(row["tuner_owner_node_id"].as_str(), Some(owner.as_str()));
                }
                break;
            }
            assert!(
                Instant::now() < deadline,
                "no positive bytes from the recording's real sink: {row}\n{}",
                node.diagnostics()
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert_eq!(
            self.opens.load(Ordering::Acquire),
            1,
            "one physical tuner request"
        );
        assert!(
            !self.early_open.load(Ordering::Acquire),
            "tuner opened before exact original cgroup removal"
        );

        let response = capture_viewer
            .client
            .delete(format!("{}{route}", capture_viewer.base))
            .bearer_auth(capture_viewer.token)
            .send()
            .await
            .expect("request original DVR stop");
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let row = get_json(
                capture_viewer.client,
                capture_viewer.base,
                capture_viewer.token,
                &route,
            )
            .await;
            if matches!(row["state"].as_str(), Some("done" | "partial" | "failed"))
                && (capture_voter.is_none()
                    || self.closed_tuner_processes.load(Ordering::Acquire) == 1)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "capture did not settle: {row}\n{}",
                node.diagnostics()
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}
