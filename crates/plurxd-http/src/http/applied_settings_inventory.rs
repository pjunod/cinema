//! The settings call-site inventory of playback-start E1b
//! (`docs/streaming/PLAYBACK-START-E1-BUILD.md` §6.3), pinned over every
//! production file of the HTTP service and daemon.
//!
//! A read *moves* to the node's applied view when its answer only chooses
//! how to serve or present a request; it *stays* a store (quorum) read when
//! it precedes a write or reservation in the same operation, sits under a
//! lock a settings save takes, decides authentication, trust, membership or
//! ownership, builds a save response, runs before the node serves, or runs in
//! a background worker (§12-6) — except a background loop's idle read of a
//! switch or tunable, which A4 (`docs/cluster/IDLE-QUORUM-POLLERS-BUILD.md`)
//! moves and `IDLE_LOOP_READS` pins one by one. The tests pin, by function: every read
//! through the view, every direct caller of a function that reads it, and
//! that no fence, ownership, worker or boot file reads it or calls one. A new
//! view read, one moved to another function, a new caller, or a renamed view
//! handle changes a pin: classify it against the rule, then update the pin
//! and say why in the PR. The caller check is one level deep; a chain through
//! two helpers is the reviewer's to follow.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Every function that reads the applied settings view, with the number of
/// reads in it. `true` marks a helper (its callers are pinned below); the
/// rest are route handlers.
const VIEW_READS: &[(&str, &str, usize, bool)] = &[
    // Polled pages and their helpers: the `settings` route group.
    ("http/developer.rs", "readiness", 1, false),
    // Source readers per node beside the leases Activity lists: display
    // only; every claim reads the limit inside its own statement.
    ("http/analysis.rs", "activity_summary", 1, true),
    ("http/developer.rs", "indexing_while_serving", 1, true),
    // Which id Plex-family clients are shown: it only presents this node.
    ("http/plex.rs", "machine_identifier", 1, true),
    // Whether a page load goes to the public address: presentation only.
    ("http/public_url.rs", "page_redirect", 1, true),
    ("http/system.rs", "configured_server_name", 1, true),
    ("http/system.rs", "features", 1, false),
    // The room Activity compares a queued output with, to say what it waits
    // for: display only; no claim or reservation takes this answer.
    ("http/system.rs", "output_room", 1, true),
    ("http/system.rs", "server_info", 1, false),
    // GET only: the PUT passes `SettingsDtoSource::Authority`.
    ("http/system.rs", "settings_dto", 1, true),
    ("http/system.rs", "system_info", 3, false),
    // Diagnostics only; `remote_placement_ready` admits, so it stays.
    ("media_pool.rs", "diagnostics", 2, true),
    // The cluster features report (`docs/cluster/CLUSTER-FEATURE-VISIBILITY.md`):
    // display only; no admission or placement decision reads it.
    ("cluster_feature_facts.rs", "feature_toggles", 1, true),
    // The playback request path: preference reads.
    ("http/chapter_thumbs.rs", "enabled", 1, true),
    ("http/scrub_previews.rs", "enabled", 1, true),
    (
        "http/internal_media.rs",
        "subtitle_cluster_source_enabled",
        1,
        true,
    ),
    ("http/preparation.rs", "status", 2, false),
    // Whether a peer may own the play the Picture row describes: display
    // only; the start's own placement reads `remote_placement_ready`.
    ("http/picture.rs", "upgrade_outlook", 1, true),
    ("http/stream.rs", "decision_for_file", 1, true),
    ("http/stream.rs", "readrate_setting", 1, true),
    // D3b: the create's one planning read, for the ingress and a remote
    // owner (`planning`, and `planning_from_authority` twice for an owner).
    ("http/hls/start_plan.rs", "confirm_unbound_remote", 1, true),
    ("http/hls/start_plan.rs", "ingress_plan", 2, true),
    ("http/hls/start_plan.rs", "owner_plan", 2, true),
    // A peer's catalog plans through `owner_plan` off the bounded Linux
    // build; on it, the bounded view read matches the sender's binding.
    ("http/hls/start_plan.rs", "peer_catalog_plan", 1, true),
    // A4 (`docs/cluster/IDLE-QUORUM-POLLERS-BUILD.md`): background loops
    // that read a switch or tunable to decide their next tick. Each is in a
    // stays file and is pinned again in `IDLE_LOOP_READS` below.
    (
        "plurxd-media-core/playback_cache.rs",
        "ceiling_setting",
        1,
        true,
    ),
    // The sharing listener and claim loops' switch between passes; every
    // step that acts on an import re-reads `sharing::enabled` from the Store.
    ("sharing.rs", "loop_enabled", 1, true),
    // The background work lanes' switches and tunables between passes; the
    // claim, the output drain and every build or publication read the Store.
    (
        "plurxd-app/job_manager.rs",
        "lane_analysis_retry_policy",
        1,
        true,
    ),
    (
        "plurxd-app/job_manager.rs",
        "lane_subtitle_source_queue_enabled",
        1,
        true,
    ),
    (
        "plurxd-app/job_manager.rs",
        "read_preparation_lanes",
        1,
        true,
    ),
    // Live TV loops: whether this node has recording, reminder, library or
    // guide work. Each pays the Store's read and acts on it when it does.
    ("http/live_tv.rs", "guide_viewed_on", 1, true),
    ("live_tv.rs", "viewed_configs", 1, true),
    ("live_tv/dvr.rs", "recordings_library_viewed_on", 1, true),
];

/// The direct callers of each helper above, `(helper file, helper,
/// caller file, caller)`.
const HELPER_CALLERS: &[(&str, &str, &str, &str)] = &[
    (
        "http/plex.rs",
        "machine_identifier",
        "http/plex.rs",
        "identity",
    ),
    ("http/plex.rs", "machine_identifier", "http/plex.rs", "root"),
    (
        "http/public_url.rs",
        "page_redirect",
        "http/mod.rs",
        "root_dispatch",
    ),
    (
        "http/public_url.rs",
        "page_redirect",
        "http/web.rs",
        "fallback",
    ),
    (
        "http/analysis.rs",
        "activity_summary",
        "http/analysis.rs",
        "summary",
    ),
    (
        "http/analysis.rs",
        "activity_summary",
        "http/system.rs",
        "activity_detail",
    ),
    (
        "http/developer.rs",
        "indexing_while_serving",
        "http/developer.rs",
        "readiness",
    ),
    (
        "http/chapter_thumbs.rs",
        "enabled",
        "http/chapter_thumbs.rs",
        "refuse_when_off",
    ),
    (
        "http/chapter_thumbs.rs",
        "enabled",
        "http/developer.rs",
        "chapter_thumbnails",
    ),
    (
        "http/scrub_previews.rs",
        "enabled",
        "http/developer.rs",
        "scrub_previews",
    ),
    (
        "http/scrub_previews.rs",
        "enabled",
        "http/scrub_previews.rs",
        "best_manifest",
    ),
    (
        "http/scrub_previews.rs",
        "enabled",
        "http/scrub_previews.rs",
        "peer_file",
    ),
    (
        "http/scrub_previews.rs",
        "enabled",
        "http/scrub_previews.rs",
        "sheet_for_file",
    ),
    (
        "http/internal_media.rs",
        "subtitle_cluster_source_enabled",
        "http/internal_media.rs",
        "serve_subtitle_source",
    ),
    (
        "http/stream.rs",
        "decision_for_file",
        "http/stream.rs",
        "local_decision",
    ),
    // Picture presents the applied playback settings in a read-only response.
    (
        "http/stream.rs",
        "decision_for_file",
        "http/stream.rs",
        "picture_post",
    ),
    (
        "http/stream.rs",
        "decision_for_file",
        "http/stream.rs",
        "decision_for_source_file",
    ),
    (
        "http/picture.rs",
        "upgrade_outlook",
        "http/picture.rs",
        "picture_for_decision",
    ),
    (
        "http/stream.rs",
        "readrate_setting",
        "http/stream.rs",
        "serve_stream_mp4",
    ),
    (
        "http/system.rs",
        "configured_server_name",
        "http/system.rs",
        "server_info",
    ),
    (
        "http/system.rs",
        "configured_server_name",
        "http/system.rs",
        "server_node",
    ),
    (
        "http/system.rs",
        "settings_dto",
        "http/system.rs",
        "get_settings",
    ),
    (
        "http/system.rs",
        "output_room",
        "http/system.rs",
        "local_node_work",
    ),
    (
        "http/system.rs",
        "output_room",
        "http/system.rs",
        "output_rooms",
    ),
    (
        "http/system.rs",
        "output_room",
        "http/system.rs",
        "activity_detail",
    ),
    // With `SettingsDtoSource::Authority` (pinned below). The capacity form
    // (cb7bc7588) is its own transaction boundary and answers the same way:
    // the response is the post-commit Authority snapshot, never the view.
    (
        "http/system.rs",
        "settings_dto",
        "http/system.rs",
        "update_resource_capacity",
    ),
    (
        "http/system.rs",
        "settings_dto",
        "http/system.rs",
        "update_settings",
    ),
    (
        "media_pool.rs",
        "diagnostics",
        "http/internal_media.rs",
        "directory",
    ),
    (
        "cluster_feature_facts.rs",
        "feature_toggles",
        "cluster_feature_facts.rs",
        "local_features",
    ),
    // The background sample the Store-free cluster status route reads.
    (
        "cluster_feature_facts.rs",
        "feature_toggles",
        "cluster_feature_facts.rs",
        "sample_feature_toggles",
    ),
    (
        "http/hls/start_plan.rs",
        "confirm_unbound_remote",
        "http/hls/create.rs",
        "create_with_purpose_attempt",
    ),
    (
        "http/live_tv.rs",
        "guide_viewed_on",
        "http/live_tv.rs",
        "guide_replica_loop",
    ),
    (
        "live_tv/dvr.rs",
        "recordings_library_viewed_on",
        "live_tv/dvr.rs",
        "sweep_recordings_library",
    ),
    (
        "plurxd-media-core/playback_cache.rs",
        "ceiling_setting",
        "plurxd-media-core/playback_cache.rs",
        "read_max_gb",
    ),
    (
        "plurxd-app/job_manager.rs",
        "lane_analysis_retry_policy",
        "plurxd-app/job_manager.rs",
        "background_work_loop_with_ready",
    ),
    (
        "plurxd-app/job_manager.rs",
        "lane_subtitle_source_queue_enabled",
        "plurxd-app/subtitle_work.rs",
        "work_subtitle_queue",
    ),
    (
        "plurxd-app/job_manager.rs",
        "read_preparation_lanes",
        "plurxd-app/job_manager.rs",
        "background_work_loop_with_ready",
    ),
    // A pass waiting for the output lane looks again: the answer can only
    // end the wait, and an unreadable view keeps it waiting. After the wait
    // the claim re-reads its row from the Store.
    (
        "plurxd-app/job_manager.rs",
        "read_preparation_lanes",
        "plurxd-app/job_manager.rs",
        "output_withdrawn",
    ),
    // The scheduler's produce-cache wake opens the same lanes.
    (
        "plurxd-app/job_manager.rs",
        "read_preparation_lanes",
        "plurxd-app/job_manager.rs",
        "run_due_jobs",
    ),
    ("live_tv.rs", "viewed_configs", "live_tv/dvr.rs", "dvr_loop"),
    (
        "live_tv.rs",
        "viewed_configs",
        "live_tv/dvr.rs",
        "reminder_tick_at",
    ),
    ("sharing.rs", "loop_enabled", "sharing.rs", "claim_loop"),
    ("sharing.rs", "loop_enabled", "sharing.rs", "run"),
    (
        "http/hls/start_plan.rs",
        "ingress_plan",
        "http/hls/create.rs",
        "create_with_purpose_attempt",
    ),
    (
        "http/hls/start_plan.rs",
        "ingress_plan",
        "http/hls/create.rs",
        "prepare_startup",
    ),
    // The bounded create re-plans ordinarily after a bounded refusal.
    (
        "http/hls/start_plan.rs",
        "ingress_plan",
        "http/hls/start_plan.rs",
        "ordinary_after_bounded_refusal",
    ),
    // A peer's catalog answer plans at the sender's binding.
    // media_pool::local_quality_catalog reaches it through the
    // MediaPoolAppHooks forward in http/internal_media.rs.
    (
        "http/hls/start_plan.rs",
        "peer_catalog_plan",
        "http/internal_media.rs",
        "peer_catalog_plan",
    ),
    // D3d: a peers catalog request plans at the senders binding.
    (
        "http/hls/start_plan.rs",
        "owner_plan",
        "http/hls/start_plan.rs",
        "peer_catalog_plan",
    ),
    (
        "http/hls/start_plan.rs",
        "owner_plan",
        "http/internal_media_sessions.rs",
        "start",
    ),
];

/// The one path from a stays file to a view read, by contract (D3b §4.3):
/// a remote owner's start plans once at the ingress's binding, and every
/// fence, ownership and admission read in that file stays a Store read.
/// `(helper file, helper, caller file, caller)`.
const STAYS_CHAINS: &[(&str, &str, &str, &str)] = &[(
    "http/hls/start_plan.rs",
    "owner_plan",
    "http/internal_media_sessions.rs",
    "start",
)];

/// The view reads a stays file may hold, by function (A4,
/// `docs/cluster/IDLE-QUORUM-POLLERS-BUILD.md` §3): a background loop's
/// read of a switch or tunable that only decides what its next tick does.
/// Each loop already tolerates acting one period late, and a view answer is
/// stale by at most the proof lease plus apply lag, shorter than any of
/// their periods. Every other read in these files, and every read before a
/// write or a fence in them, stays a Store read. `(file, function)`.
const IDLE_LOOP_READS: &[(&str, &str)] = &[
    ("plurxd-media-core/playback_cache.rs", "ceiling_setting"),
    ("plurxd-app/job_manager.rs", "lane_analysis_retry_policy"),
    (
        "plurxd-app/job_manager.rs",
        "lane_subtitle_source_queue_enabled",
    ),
    ("plurxd-app/job_manager.rs", "read_preparation_lanes"),
];

/// How a helper is called: bare in its own file and `module::name(`
/// elsewhere, or as a method on a field of this name.
const METHOD_HELPERS: &[(&str, &str)] = &[("media_pool.rs", "media_pool")];

/// Files and directories that hold fences, ownership, admission, workers or
/// boot: none may read the view or call a helper that does.
const STAYS: &[&str] = &[
    "plurxd-app/backup.rs",
    "cachekeep.rs",
    "clock_offset.rs",
    "http/auth.rs",
    "http/hls/control.rs",
    "http/hls/preparation.rs",
    "http/internal_media_sessions.rs",
    "http/offline.rs",
    "http/remote.rs",
    "http/remote/",
    "http/shared_receiver_control.rs",
    "http/users.rs",
    "lib.rs",
    "plurxd/lib.rs",
    "plurxd/main.rs",
    "media_sessions.rs",
    "media_sessions/",
    "offline.rs",
    "plurxd-media-core/playback_cache.rs",
    // serving_fence.rs moved to plurxd-cluster (slice C1): that crate holds no
    // AppState; plurxd_cluster_never_reads_the_applied_settings_view guards it.
    "source_probe/",
    "state.rs",
    "plurxd-app/job_manager.rs",
    "transcode.rs",
    "transcode/",
    "transcoder_optimization.rs",
    "transcoder_optimization/",
    "vod/",
    "vodencode.rs",
    "vodserve.rs",
];

const VIEW_METHODS: &[&str] = &[
    "planning",
    "planning_from_authority",
    "planning_matching",
    "setting",
    "setting_pair",
    "setting_values",
    "settings",
    "settings_snapshot",
    "switch",
];

fn is_test_path(rel: &str) -> bool {
    let stem = rel
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .trim_end_matches(".rs");
    rel.split('/').any(|part| part == "tests")
        || stem == "tests"
        || stem.ends_with("_tests")
        || stem.ends_with("_test")
        || stem.starts_with("test_")
        || rel == "http/applied_settings_inventory.rs"
        || rel == "http/applied_route_inventory.rs"
}

/// Keep the settings and route inventories over every daemon crate, as they
/// covered the whole daemon before the crate split. Existing HTTP pins keep
/// their paths relative to src. Qualify the daemon and app paths, media paths
/// that share a source-relative name with either of the original daemon's
/// parts, and every other `plurxd*` crate's paths by its crate directory.
/// The other crates are found on disk, so a newly extracted crate is covered
/// without editing this list.
pub(super) fn sources() -> Vec<(String, String)> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut sources = sources_under(&manifest.join("src"));
    let crates = manifest.parent().expect("workspace crates directory");
    let daemon = sources_under(&crates.join("plurxd/src"));
    let occupied: BTreeSet<_> = sources
        .iter()
        .chain(&daemon)
        .map(|(path, _)| path.clone())
        .collect();
    for (mut path, text) in sources_under(&manifest.join("../plurxd-media-core/src")) {
        if occupied.contains(&path) {
            path = format!("plurxd-media-core/{path}");
        }
        sources.push((path, text));
    }
    for (owner, files) in [
        ("plurxd", daemon),
        (
            "plurxd-app",
            sources_under(&manifest.join("../plurxd-app/src")),
        ),
    ] {
        sources.extend(
            files
                .into_iter()
                .map(|(path, text)| (format!("{owner}/{path}"), text)),
        );
    }
    for owner in lower_daemon_crates(crates) {
        sources.extend(
            sources_under(&crates.join(&owner).join("src"))
                .into_iter()
                .map(|(path, text)| (format!("{owner}/{path}"), text)),
        );
    }
    sources
}

/// The crates [`sources`] walks in full and qualifies by name.
const NAMED_DAEMON_CRATES: [&str; 4] = ["plurxd-http", "plurxd", "plurxd-media-core", "plurxd-app"];

/// Every other `plurxd*` workspace crate with a `src/`, sorted.
fn lower_daemon_crates(crates: &Path) -> Vec<String> {
    let mut owners: Vec<String> = std::fs::read_dir(crates)
        .expect("read the workspace crates directory")
        .map(|entry| entry.expect("a workspace crate entry").path())
        .filter(|path| path.join("src").is_dir())
        .filter_map(|path| Some(path.file_name()?.to_str()?.to_owned()))
        .filter(|name| name.starts_with("plurxd") && !NAMED_DAEMON_CRATES.contains(&name.as_str()))
        .collect();
    owners.sort();
    owners
}

/// Every production Rust file under `root`, masked by [`production`].
fn sources_under(root: &Path) -> Vec<(String, String)> {
    fn walk(path: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(path).expect("read a source directory") {
            let path = entry.expect("a source entry").path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(root, &mut files);
    files.sort();
    files
        .into_iter()
        .filter_map(|path| {
            let rel = path
                .strip_prefix(root)
                .expect("under src")
                .to_string_lossy()
                .replace('\\', "/");
            (!is_test_path(&rel)).then(|| {
                let text = std::fs::read_to_string(&path).expect("read a source file");
                (rel, production(&mask(&text)))
            })
        })
        .collect()
}

fn blank(out: &mut [u8], from: usize, to: usize) {
    let to = to.min(out.len());
    for byte in &mut out[from..to] {
        if *byte != b'\n' {
            *byte = b' ';
        }
    }
}

/// The extracted crates expose fixtures to dev-dependencies through
/// `test-support`. Only skip a disjunction if *every* alternative requires
/// tests or that feature. A platform arm alone can ship in production.
fn requires_test_support(condition: &syn::Meta) -> bool {
    match condition {
        syn::Meta::Path(path) => path.is_ident("test"),
        syn::Meta::NameValue(value) if value.path.is_ident("feature") => {
            matches!(&value.value, syn::Expr::Lit(lit)
                if matches!(&lit.lit, syn::Lit::Str(name) if name.value() == "test-support"))
        }
        syn::Meta::List(list) => {
            let Ok(parts) = list.parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            ) else {
                return false;
            };
            (list.path.is_ident("any")
                && !parts.is_empty()
                && parts.iter().all(requires_test_support))
                || (list.path.is_ident("all") && parts.iter().any(requires_test_support))
        }
        _ => false,
    }
}

/// Read the real feature name before string masking. Unrecognized forms
/// stay in the inventory. Leave every following byte at its original offset.
fn fixture_gate(src: &str) -> Option<usize> {
    let attr = src.strip_prefix("#[cfg(")?.split_once(']')?.0;
    let condition = attr.strip_suffix(')')?;
    if !condition.contains("test-support") {
        return None;
    }
    let meta = syn::parse_str::<syn::Meta>(condition).ok()?;
    requires_test_support(&meta).then_some("#[cfg(".len() + attr.len() + 1)
}

/// The source with comment and literal contents blanked, offsets kept, so
/// nothing inside a string or a comment can look like code.
pub(super) fn mask(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0;
    let ident = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    while i < bytes.len() {
        let rest = &bytes[i..];
        if rest[0] == b'#' {
            if let Some(len) = fixture_gate(&src[i..]) {
                let gate = b"#[cfg(test)]";
                blank(&mut out, i, i + len);
                out[i..i + gate.len()].copy_from_slice(gate);
                i += len;
                continue;
            }
        }
        if rest.starts_with(b"//") {
            let end = rest
                .iter()
                .position(|b| *b == b'\n')
                .map_or(bytes.len(), |e| i + e);
            blank(&mut out, i, end);
            i = end;
        } else if rest.starts_with(b"/*") {
            let end = src[i + 2..]
                .find("*/")
                .map_or(bytes.len(), |e| i + 2 + e + 2);
            blank(&mut out, i, end);
            i = end;
        } else if (rest.starts_with(b"r\"") || rest.starts_with(b"r#") || rest.starts_with(b"br"))
            && (i == 0 || !ident(bytes[i - 1]))
            && {
                let after = if rest.starts_with(b"br") {
                    &rest[2..]
                } else {
                    &rest[1..]
                };
                let hashes = after.iter().take_while(|b| **b == b'#').count();
                after.get(hashes) == Some(&b'"')
            }
        {
            let prefix = if rest.starts_with(b"br") { 2 } else { 1 };
            let hashes = rest[prefix..].iter().take_while(|b| **b == b'#').count();
            let open = i + prefix + hashes + 1;
            let close = format!("\"{}", "#".repeat(hashes));
            let end = src[open..].find(&close).map_or(bytes.len(), |e| open + e);
            blank(&mut out, open, end);
            i = end + close.len();
        } else if bytes[i] == b'"' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != b'"' {
                j += if bytes[j] == b'\\' { 2 } else { 1 };
            }
            blank(&mut out, i + 1, j);
            i = j + 1;
        } else if bytes[i] == b'\'' {
            let close = if bytes.get(i + 1) == Some(&b'\\') {
                src[i + 2..]
                    .find('\'')
                    .filter(|e| *e <= 10)
                    .map(|e| i + 2 + e)
            } else {
                src[i + 1..]
                    .chars()
                    .next()
                    .map(char::len_utf8)
                    .filter(|width| bytes.get(i + 1 + width) == Some(&b'\''))
                    .map(|width| i + 1 + width)
            };
            match close {
                Some(end) => {
                    blank(&mut out, i + 1, end);
                    i = end + 1;
                }
                None => i += 1,
            }
        } else {
            i += 1;
        }
    }
    String::from_utf8(out).expect("masking keeps ASCII and whole characters")
}

/// The next test-only attribute at or after `from`: `#[cfg(test)]`, or a
/// `#[cfg(all(test, ...))]` conjunction, which is just as test-only. (An
/// `any(test, ...)` can be production unless normalized by [`mask`].)
/// Returns where the
/// attribute starts and where its item starts.
fn next_test_attribute(masked: &str, from: usize) -> Option<(usize, usize)> {
    let plain = masked[from..]
        .find("#[cfg(test)]")
        .map(|offset| from + offset);
    let conjunction = masked[from..]
        .find("#[cfg(all(test,")
        .map(|offset| from + offset);
    let start = match (plain, conjunction) {
        (Some(plain), Some(conjunction)) => plain.min(conjunction),
        (found, None) | (None, found) => found?,
    };
    if Some(start) == plain {
        return Some((start, start + "#[cfg(test)]".len()));
    }
    // The attribute closes at the `]` that balances its opening `#[`.
    let mut depth = 0_usize;
    for (index, byte) in masked.bytes().enumerate().skip(start + "#[".len()) {
        match byte {
            b'[' => depth += 1,
            b']' if depth == 0 => return Some((start, index + 1)),
            b']' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// A masked source with every test-only item blanked (see
/// [`next_test_attribute`]).
///
/// An item ends at its `;`, its braced body, or — for a struct field or a
/// struct-literal entry — at the `,` or closing `}` that ends it; separators
/// inside parentheses, brackets or generic arguments (a signature's
/// arguments, `HashMap<K, V>`) do not count.
pub(super) fn production(masked: &str) -> String {
    let mut out = masked.as_bytes().to_vec();
    let mut at = 0;
    while let Some((start, item)) = next_test_attribute(masked, at) {
        let bytes = masked.as_bytes();
        let mut nesting = 0_usize;
        let mut angle = 0_usize;
        let mut end = masked.len();
        let mut index = item;
        while index < bytes.len() {
            match bytes[index] {
                b'(' | b'[' => nesting += 1,
                b')' | b']' => nesting = nesting.saturating_sub(1),
                // Generic arguments (`Result<(), E>`), not `->` or `=>`.
                b'<' => angle += 1,
                b'>' if index > 0 && !matches!(bytes[index - 1], b'-' | b'=') => {
                    angle = angle.saturating_sub(1);
                }
                b';' if nesting == 0 => {
                    end = index + 1;
                    break;
                }
                b',' if nesting == 0 && angle == 0 => {
                    end = index + 1;
                    break;
                }
                // The enclosing struct or literal closes: the field ended.
                b'}' if nesting == 0 => {
                    end = index;
                    break;
                }
                b'{' if nesting == 0 => {
                    let mut depth = 0_usize;
                    for (close, byte) in masked.bytes().enumerate().skip(index) {
                        match byte {
                            b'{' => depth += 1,
                            b'}' => {
                                depth -= 1;
                                if depth == 0 {
                                    end = close + 1;
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                    break;
                }
                _ => {}
            }
            index += 1;
        }
        blank(&mut out, start, end);
        at = end.max(item);
    }
    String::from_utf8(out).expect("blanking keeps ASCII")
}

pub(super) fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The identifier ending just before `pos` (whitespace skipped).
pub(super) fn ident_before(text: &str, pos: usize) -> &str {
    let bytes = text.as_bytes();
    let mut end = pos;
    while end > 0 && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && is_ident(bytes[start - 1]) {
        start -= 1;
    }
    &text[start..end]
}

/// The function a position sits in: the last `fn name` before it.
pub(super) fn enclosing(text: &str, pos: usize) -> String {
    let bytes = text.as_bytes();
    let mut search = pos;
    while let Some(found) = text[..search].rfind("fn ") {
        if found == 0 || !is_ident(bytes[found - 1]) {
            let name: String = text[found + 3..]
                .trim_start()
                .bytes()
                .take_while(|b| is_ident(*b))
                .map(char::from)
                .collect();
            if !name.is_empty() {
                return name;
            }
        }
        search = found;
    }
    String::new()
}

/// `(position, method)` of every `.method(` call in `text`, with the
/// receiver identifier.
pub(super) fn method_calls<'a>(text: &'a str, names: &[&'a str]) -> Vec<(usize, &'a str, &'a str)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    for (dot, _) in text.match_indices('.') {
        let rest = text[dot + 1..].trim_start();
        let name_start = text.len() - rest.len();
        let name_len = rest.bytes().take_while(|b| is_ident(*b)).count();
        let name = &text[name_start..name_start + name_len];
        if !names.contains(&name) || !rest[name_len..].trim_start().starts_with('(') {
            continue;
        }
        if dot > 0 && bytes[dot - 1] == b'.' {
            continue;
        }
        out.push((dot, name, ident_before(text, dot)));
    }
    out
}

/// Direct reads of the view: `applied.<method>(`. Every handle is named
/// `applied` (pinned below), so the receiver sees them all.
fn view_reads(sources: &[(String, String)]) -> BTreeMap<(String, String), usize> {
    let mut reads = BTreeMap::new();
    for (path, text) in sources {
        for (dot, _, receiver) in method_calls(text, VIEW_METHODS) {
            if receiver == "applied" {
                *reads
                    .entry((path.clone(), enclosing(text, dot)))
                    .or_default() += 1;
            }
        }
    }
    reads
}

fn module_of(path: &str) -> &str {
    let file = path
        .rsplit('/')
        .next()
        .unwrap_or(path)
        .trim_end_matches(".rs");
    if file == "mod" {
        path.rsplit('/').nth(1).unwrap_or(file)
    } else {
        file
    }
}

/// The direct callers of `helper` (defined in `file`).
fn callers(sources: &[(String, String)], file: &str, helper: &str) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    let method = METHOD_HELPERS
        .iter()
        .find(|(defining, _)| *defining == file)
        .map(|(_, receiver)| *receiver);
    for (path, text) in sources {
        let bytes = text.as_bytes();
        if let Some(receiver) = method {
            for (dot, _, before) in method_calls(text, &[helper]) {
                if before == receiver {
                    out.insert((path.clone(), enclosing(text, dot)));
                }
            }
            continue;
        }
        for (pos, _) in text.match_indices(helper) {
            let end = pos + helper.len();
            if (pos > 0 && is_ident(bytes[pos - 1])) || !text[end..].trim_start().starts_with('(') {
                continue;
            }
            let before = text[..pos].trim_end();
            if before.ends_with("fn") || before.ends_with('.') {
                continue;
            }
            let qualified = before.strip_suffix("::").map(|q| ident_before(q, q.len()));
            let counts = match qualified {
                Some(module) => module == module_of(file),
                None => path == file,
            };
            let caller = enclosing(text, pos);
            if counts && !(path == file && caller == helper) {
                out.insert((path.clone(), caller));
            }
        }
    }
    out
}

fn in_stays(path: &str) -> bool {
    STAYS
        .iter()
        .any(|stay| path == *stay || (stay.ends_with('/') && path.starts_with(stay)))
}

#[test]
fn every_settings_view_read_and_its_callers_are_pinned_by_function() {
    let sources = sources();
    let reads = view_reads(&sources);
    let pinned: BTreeMap<(String, String), usize> = VIEW_READS
        .iter()
        .map(|(file, function, count, _)| (((*file).to_owned(), (*function).to_owned()), *count))
        .collect();
    let mut found_callers = BTreeSet::new();
    for (file, function, _, helper) in VIEW_READS {
        if *helper {
            for (path, caller) in callers(&sources, file, function) {
                found_callers.insert(((*file).to_owned(), (*function).to_owned(), path, caller));
            }
        }
    }
    let pinned_callers: BTreeSet<(String, String, String, String)> = HELPER_CALLERS
        .iter()
        .map(|(a, b, c, d)| ((*a).into(), (*b).into(), (*c).into(), (*d).into()))
        .collect();
    let render_reads: String = reads
        .iter()
        .map(|((file, function), count)| format!("    (\"{file}\", \"{function}\", {count}, ?),\n"))
        .collect();
    let render_callers: String = found_callers
        .iter()
        .map(|(a, b, c, d)| format!("    (\"{a}\", \"{b}\", \"{c}\", \"{d}\"),\n"))
        .collect();
    assert!(
        reads == pinned && found_callers == pinned_callers,
        "the settings view inventory moved (contract §6.3); found:\nVIEW_READS\n{render_reads}\
         HELPER_CALLERS\n{render_callers}"
    );
    for (path, function) in reads.keys() {
        let idle_loop = IDLE_LOOP_READS
            .iter()
            .any(|(file, name)| (*file, *name) == (path.as_str(), function.as_str()));
        assert!(
            !in_stays(path) || idle_loop,
            "{path}::{function} reads the view in a stays file"
        );
    }
    // Every idle-loop exception is a live view read, and names a stays file
    // (anything else belongs in `VIEW_READS` alone).
    for (file, function) in IDLE_LOOP_READS {
        assert!(in_stays(file), "{file}::{function} is not in a stays file");
        assert!(
            reads.contains_key(&((*file).to_owned(), (*function).to_owned())),
            "stale idle-loop read {file}::{function}"
        );
    }
    for (file, helper, path, caller) in &found_callers {
        let pinned = STAYS_CHAINS.iter().any(|(a, b, c, d)| {
            (*a, *b, *c, *d)
                == (
                    file.as_str(),
                    helper.as_str(),
                    path.as_str(),
                    caller.as_str(),
                )
        });
        // An idle-loop helper's callers sit in its own stays file; they are
        // pinned one by one in `HELPER_CALLERS` above.
        let idle_loop = IDLE_LOOP_READS
            .iter()
            .any(|(defining, name)| (*defining, *name) == (file.as_str(), helper.as_str()));
        assert!(
            !in_stays(path) || pinned || idle_loop,
            "{path}::{caller} reaches the view through {helper} from a stays file"
        );
    }
    // Every pinned exception is live, and the helper it names is not itself
    // in a stays file.
    for (file, helper, path, caller) in STAYS_CHAINS {
        assert!(!in_stays(file), "{file}::{helper} sits in a stays file");
        assert!(
            found_callers.contains(&(
                (*file).to_owned(),
                (*helper).to_owned(),
                (*path).to_owned(),
                (*caller).to_owned()
            )),
            "stale stays chain {path}::{caller} -> {helper}"
        );
    }
}

/// The helpers that take the create's plan (D3b, contract §4.2).
/// Passing `None` for the plan reads the Store.
const PLANNED_HELPERS: &[&str] = &[
    "cluster_playlist_is_typeless",
    "create_cluster_session",
    "create_cluster_session_for_receiver",
    "create_cluster_session_with_priority",
    "create_session_inner",
    "open_vod_planner_source",
    "prepare_vod_encoding_noting",
    "prepare_vod_encoding_with_source",
    "prepare_vod_encoding_with_source_scoped",
    "refuse_unadmittable_encoding",
    "remote_placement_ready",
    "resolve_held_movie_plan_with_fonts",
    "resolve_movie_plan_with_processing_exclusion",
    "resolve_vod_execution_plan",
    "resolve_vod_movie_plan_with_fonts",
    "restore_candidate_context_with_deadline",
    "restore_catalog_context_planned",
    "rolling_start_inputs",
    "software_budget_planned",
    "start_copy_with_audio_offset",
    "start_live_recovery_session",
    "start_with_audio_offset",
    "try_vod_session",
    "validate_candidate_planning_binding",
    "validate_hevc_copy_transport",
    "vod_planner_options",
    "vod_preparation_snapshot_planned",
    "vod_settings_planned",
];

/// Where a plan comes from: the ingress create and the remote owner's start,
/// the two functions that read one (§4.2, pinned by `HELPER_CALLERS`).
const PLAN_ORIGINS: &[(&str, &str)] = &[
    ("http/hls/create.rs", "create_with_purpose_attempt"),
    ("http/internal_media_sessions.rs", "start"),
];

/// The caller chains of §6.1, by call: `(file, caller, helper, plan
/// argument)` for every production call of a planned helper. `None` is a
/// caller that is not a create (takeover, resurrection, a prepared
/// successor, a processed upgrade, a Source preparation, the Live TV
/// worker choice, a compatibility wrapper); anything else forwards the
/// caller's own `plan` or, in a plan origin, hands it over.
#[rustfmt::skip]
const PLAN_CALLS: &[(&str, &str, &str, &str)] = &[
    ("http/hls/create.rs", "create_with_purpose_attempt", "cluster_playlist_is_typeless", "start_plan.as_deref()"),
    ("http/hls/create.rs", "create_with_purpose_attempt", "create_cluster_session", "worker_plan.as_deref()"),
    ("http/hls/create.rs", "create_with_purpose_attempt", "remote_placement_ready", "start_plan.as_deref()"),
    ("http/hls/create.rs", "create_with_purpose_attempt", "validate_hevc_copy_transport", "start_plan.as_deref()"),
    ("http/hls/create.rs", "preview_for_compatibility", "validate_hevc_copy_transport", "None"),
    ("http/hls/preparation.rs", "plan_preparation_with_candidate", "validate_hevc_copy_transport", "None"),
    ("http/internal_media_sessions.rs", "start", "create_cluster_session_for_receiver", "plan.as_ref()"),
    ("http/internal_media_sessions.rs", "start", "remote_placement_ready", "plan.as_ref().ok().and_then(Option::as_ref)"),
    ("http/internal_media_sessions.rs", "start", "restore_candidate_context_with_deadline", "plan.as_ref()"),
    ("media_pool.rs", "live_tv_worker", "remote_placement_ready", "None"),
    ("media_sessions.rs", "attempt_takeover", "restore_candidate_context_with_deadline", "None"),
    // A processed upgrade's adoption (0c3eecc92) revalidates the planning
    // binding its root was prepared under; it is not a create and has no plan
    // of its own, like `processed_planning_authority` below.
    ("transcode/adaptive_attempts/processed.rs", "validate_adopt", "validate_candidate_planning_binding", "None"),
    ("transcode/manager/candidates.rs", "restore_candidate_context_with_deadline", "restore_catalog_context_planned", "plan"),
    ("transcode/manager/candidates.rs", "restore_catalog_context", "restore_catalog_context_planned", "None"),
    ("transcode/manager/create.rs", "create_cluster_prepared_session", "create_cluster_session_with_priority", "None"),
    ("transcode/manager/create.rs", "create_cluster_session", "create_cluster_session_with_priority", "plan"),
    ("transcode/manager/create.rs", "create_cluster_session_for_receiver", "create_cluster_session_with_priority", "plan"),
    ("transcode/manager/create.rs", "create_cluster_session_with_priority", "create_session_inner", "plan"),
    ("transcode/manager/create.rs", "create_cluster_takeover_session_under_guard", "create_session_inner", "None"),
    ("transcode/manager/create.rs", "create_session_inner", "start_live_recovery_session", "plan"),
    ("transcode/manager/create.rs", "create_session_inner", "try_vod_session", "plan"),
    ("transcode/manager/create.rs", "create_session_inner", "validate_candidate_planning_binding", "plan"),
    ("transcode/manager/create.rs", "create_session_inner", "vod_settings_planned", "plan"),
    ("transcode/manager/create.rs", "prepare_processed_upgrade_with_source", "prepare_vod_encoding_with_source", "None"),
    ("transcode/manager/create.rs", "prepare_source_vod_encoding", "prepare_vod_encoding_with_source", "None"),
    ("transcode/manager/create.rs", "prepare_source_vod_encoding", "refuse_unadmittable_encoding", "None"),
    // The split copy's soundtrack is prepared independently of the video
    // start plan. Fresh and resurrected sessions both use this child planner.
    ("transcode/manager/create.rs", "prepare_vod_split_soundtracks", "prepare_vod_encoding_with_source", "None"),
    ("transcode/manager/create.rs", "prepare_vod_encoding_noting", "prepare_vod_encoding_with_source", "plan"),
    ("transcode/manager/create.rs", "prepare_vod_encoding_noting", "refuse_unadmittable_encoding", "plan"),
    ("transcode/manager/create.rs", "prepare_vod_encoding_with_preference", "prepare_vod_encoding_noting", "None"),
    ("transcode/manager/create.rs", "prepare_vod_encoding_with_source", "prepare_vod_encoding_with_source_scoped", "plan"),
    ("transcode/manager/create.rs", "prepare_vod_encoding_with_source_scoped", "open_vod_planner_source", "plan"),
    ("transcode/manager/create.rs", "prepare_vod_encoding_with_source_scoped", "resolve_vod_execution_plan", "plan"),
    ("transcode/manager/create.rs", "prepare_vod_encoding_with_source_scoped", "vod_planner_options", "plan"),
    ("transcode/manager/create.rs", "prepare_vod_encoding_with_source_scoped", "vod_preparation_snapshot_planned", "plan"),
    ("transcode/manager/create.rs", "processed_planning_authority", "validate_candidate_planning_binding", "None"),
    ("transcode/manager/create.rs", "refuse_unadmittable_encoding", "software_budget_planned", "plan"),
    ("transcode/manager/create.rs", "resolve_vod_execution_plan", "resolve_vod_movie_plan_with_fonts", "plan"),
    ("transcode/manager/create.rs", "resurrect_vod_from_recipe_before", "restore_candidate_context_with_deadline", "None"),
    ("transcode/manager/create.rs", "start_live_recovery_session", "start_copy_with_audio_offset", "plan"),
    ("transcode/manager/create.rs", "start_live_recovery_session", "start_with_audio_offset", "plan"),
    ("transcode/manager/create.rs", "try_vod_session", "prepare_vod_encoding_noting", "plan"),
    ("transcode/manager/create.rs", "vod_planner_options", "software_budget_planned", "plan"),
    ("transcode/manager/create.rs", "vod_settings", "vod_settings_planned", "None"),
    ("transcode/manager/plan.rs", "resolve_held_movie_plan", "resolve_held_movie_plan_with_fonts", "None"),
    ("transcode/manager/plan.rs", "resolve_held_movie_plan_with_fonts", "resolve_movie_plan_with_processing_exclusion", "plan"),
    ("transcode/manager/plan.rs", "resolve_movie_processing_retry", "resolve_movie_plan_with_processing_exclusion", "None"),
    ("transcode/manager/plan.rs", "resolve_restricted_movie_plan", "resolve_movie_plan_with_processing_exclusion", "None"),
    ("transcode/manager/plan.rs", "resolve_vod_movie_plan", "resolve_vod_movie_plan_with_fonts", "None"),
    ("transcode/manager/plan.rs", "resolve_vod_movie_plan_with_fonts", "resolve_held_movie_plan_with_fonts", "plan"),
    ("transcode/manager/start.rs", "start_copy_with_audio_offset", "rolling_start_inputs", "plan"),
    ("transcode/manager/start.rs", "start_with_audio_offset", "rolling_start_inputs", "plan"),
];

/// The argument list (including parentheses) in masked source.
fn argument_list(text: &str, open: usize) -> &str {
    let mut depth = 0;
    for (index, byte) in text.bytes().enumerate().skip(open) {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return &text[open..=index];
                }
            }
            _ => {}
        }
    }
    panic!("unterminated argument list");
}

/// The byte length of a definition's generic parameter list (`<'a, T: Fn() -> U>`)
/// at the start of `rest`, or 0 when it has none.
fn generic_parameters(rest: &str) -> usize {
    let bytes = rest.as_bytes();
    if bytes.first() != Some(&b'<') {
        return 0;
    }
    let mut depth = 0;
    for (index, byte) in bytes.iter().enumerate() {
        match byte {
            b'<' => depth += 1,
            b'>' if index > 0 && bytes[index - 1] == b'-' => {}
            b'>' => {
                depth -= 1;
                if depth == 0 {
                    return index + 1;
                }
            }
            _ => {}
        }
    }
    panic!("unterminated generic parameter list");
}

fn require_fixed_plan_slot(attributes: &[syn::Attribute]) -> syn::Result<()> {
    for attribute in attributes {
        if attribute.path().is_ident("cfg") || attribute.path().is_ident("cfg_attr") {
            return Err(syn::Error::new_spanned(
                attribute,
                "conditional parameters and arguments must follow the plan slot",
            ));
        }
    }
    Ok(())
}

#[derive(Debug)]
struct PlanParameter {
    position: usize,
    has_receiver: bool,
}

impl PlanParameter {
    fn argument_position(&self, call_prefix: &str) -> usize {
        // Dot calls carry the receiver outside the argument list.
        self.position - usize::from(self.has_receiver && call_prefix.ends_with('.'))
    }
}

fn plan_parameter(helper: &str, arguments: &str) -> syn::Result<PlanParameter> {
    let signature: syn::Signature = syn::parse_str(&format!("fn {helper}{arguments}"))?;
    let mut has_receiver = false;
    for (position, parameter) in signature.inputs.iter().enumerate() {
        match parameter {
            syn::FnArg::Receiver(receiver) => {
                require_fixed_plan_slot(&receiver.attrs)?;
                has_receiver = true;
            }
            syn::FnArg::Typed(parameter) => {
                require_fixed_plan_slot(&parameter.attrs)?;
                if matches!(&*parameter.pat, syn::Pat::Ident(binding) if binding.ident == "plan") {
                    return Ok(PlanParameter {
                        position,
                        has_receiver,
                    });
                }
            }
        }
    }
    Err(syn::Error::new_spanned(
        signature.ident,
        "planned helper has no plan parameter",
    ))
}

fn plan_argument(arguments: &str, parameter: usize) -> syn::Result<Option<String>> {
    use syn::parse::{ParseStream, Parser};

    let parse_arguments = |input: ParseStream<'_>| {
        let list;
        syn::parenthesized!(list in input);
        let mut plan = None;
        let mut index = 0;
        // Match source positions only through an unconditional plan slot.
        // Parsing expressions keeps commas in generics and closures out of the count.
        while !list.is_empty() {
            if index <= parameter {
                require_fixed_plan_slot(&list.fork().call(syn::Attribute::parse_outer)?)?;
            }
            let mut cursor = list.cursor();
            list.parse::<syn::Expr>()?;
            if index == parameter {
                let end = list.cursor();
                let mut tokens = proc_macro2::TokenStream::new();
                while cursor != end {
                    let (token, next) = cursor.token_tree().expect("plan argument token");
                    tokens.extend([token]);
                    cursor = next;
                }
                plan = Some(tokens.to_string().split_whitespace().collect());
            }
            index += 1;
            if !list.is_empty() {
                list.parse::<syn::Token![,]>()?;
            }
        }
        Ok(plan)
    };
    parse_arguments.parse_str(arguments)
}

#[test]
fn every_plan_argument_is_pinned_by_call() {
    let sources = sources();
    let mut parameters = BTreeMap::new();
    let mut calls = Vec::new();
    for (path, text) in &sources {
        let bytes = text.as_bytes();
        for helper in PLANNED_HELPERS {
            for (pos, _) in text.match_indices(helper) {
                let end = pos + helper.len();
                if (pos > 0 && is_ident(bytes[pos - 1]))
                    || bytes.get(end).is_some_and(|byte| is_ident(*byte))
                {
                    continue;
                }
                let prefix = text[..pos].trim_end();
                // A definition may declare generics (`fn stage<'a>(`) before
                // its parameters; a call names the helper bare.
                let end = if prefix.ends_with("fn") {
                    end + generic_parameters(&text[end..])
                } else {
                    end
                };
                let rest = &text[end..];
                if !rest.trim_start().starts_with('(') {
                    continue;
                }
                let open = end + (rest.len() - rest.trim_start().len());
                let arguments = argument_list(text, open);
                if prefix.ends_with("fn") {
                    let parameter = plan_parameter(helper, arguments)
                        .unwrap_or_else(|error| panic!("{path}::{helper}: {error}"));
                    assert!(
                        parameters.insert(*helper, parameter).is_none(),
                        "multiple definitions of planned helper {helper}"
                    );
                } else {
                    calls.push((path, enclosing(text, pos), *helper, prefix, arguments));
                }
            }
        }
    }
    let mut found = BTreeSet::new();
    for (path, caller, helper, prefix, arguments) in calls {
        let parameter = parameters[helper].argument_position(prefix);
        let argument = plan_argument(arguments, parameter)
            .unwrap_or_else(|error| panic!("{path}::{caller} calls {helper}: {error}"))
            .unwrap_or_else(|| panic!("{path}::{caller} calls {helper} without a plan argument"));
        found.insert((path.clone(), caller, helper.to_owned(), argument));
    }
    let pinned: BTreeSet<(String, String, String, String)> = PLAN_CALLS
        .iter()
        .map(|(a, b, c, d)| ((*a).into(), (*b).into(), (*c).into(), (*d).into()))
        .collect();
    let render: String = found
        .iter()
        .map(|(a, b, c, d)| format!("    (\"{a}\", \"{b}\", \"{c}\", \"{d}\"),\n"))
        .collect();
    assert!(
        found == pinned,
        "the plan's caller chains moved (contract §6.1); found:\nPLAN_CALLS\n{render}"
    );
    for (path, caller, helper, argument) in &found {
        let origin = PLAN_ORIGINS
            .iter()
            .any(|(file, function)| file == path && function == caller);
        assert!(
            argument == "None" || argument.starts_with("plan") || origin,
            "{path}::{caller} hands {helper} a plan it did not receive: {argument}"
        );
        if argument != "None" && !argument.starts_with("plan") {
            assert!(origin, "{path}::{caller}: {argument}");
        }
    }
}

#[test]
fn a_generic_definition_still_declares_its_plan_slot() {
    assert_eq!(generic_parameters("(&self)"), 0);
    let rest = "<'a, F: Fn() -> u8>(&'a self, plan: Option<&'a StartPlan>)";
    let skipped = generic_parameters(rest);
    assert_eq!(&rest[skipped..], "(&'a self, plan: Option<&'a StartPlan>)");
}

#[test]
fn the_plan_slot_survives_cfg_gated_arguments() {
    let parameter = plan_parameter(
        "start",
        r#"(&self, hint: Option<Result<u8, u8>>, plan: Option<&StartPlan>,
             #[cfg(target_os = "linux")] prepared: Option<Start>)"#,
    )
    .expect("fixed plan slot")
    .argument_position("manager.");
    let correct = r#"(hint(), plan, #[cfg(target_os = "linux")] None)"#;
    let wrong = r#"(hint(), None, #[cfg(target_os = "linux")] plan)"#;
    assert_eq!(
        plan_argument(correct, parameter)
            .expect("correct call")
            .as_deref(),
        Some("plan")
    );
    assert_eq!(
        plan_argument(wrong, parameter)
            .expect("wrong plan")
            .as_deref(),
        Some("None")
    );
    assert_eq!(
        plan_argument("(hint(),)", parameter).expect("short call"),
        None
    );
}

/// The `plurxd*` crates the workspace manifest lists as members, read
/// independently of the on-disk discovery so a narrowed discovery fails.
fn workspace_daemon_members() -> Vec<String> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let manifest: toml::Table = std::fs::read_to_string(&manifest)
        .expect("read the workspace manifest")
        .parse()
        .expect("the workspace manifest parses");
    let mut members: Vec<String> = manifest["workspace"]["members"]
        .as_array()
        .expect("workspace members")
        .iter()
        .filter_map(|member| member.as_str()?.strip_prefix("crates/"))
        .filter(|name| name.starts_with("plurxd"))
        .map(str::to_owned)
        .collect();
    members.sort();
    members
}

/// The inventories cover every daemon crate, as they covered the whole daemon
/// before the crate split, and the lower crates stay independent of the
/// daemon's applied view.
#[test]
fn every_lower_daemon_crate_is_inventoried_and_never_reads_the_applied_settings_view() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace crates directory");
    let lower = lower_daemon_crates(crates);
    // The expectation comes from the workspace manifest, not from
    // `lower_daemon_crates`, so a filter added to the discovery fails here.
    let expected: Vec<String> = workspace_daemon_members()
        .into_iter()
        .filter(|name| !NAMED_DAEMON_CRATES.contains(&name.as_str()))
        .collect();
    assert_eq!(
        lower, expected,
        "every other workspace daemon crate is walked"
    );
    for owner in [
        "plurxd-admission",
        "plurxd-base",
        "plurxd-catalog-http",
        "plurxd-cluster",
        "plurxd-media",
        "plurxd-playback",
        "plurxd-telemetry",
        "plurxd-version",
    ] {
        assert!(
            lower.iter().any(|name| name == owner),
            "{owner} is a lower daemon crate"
        );
    }
    let sources = sources();
    for (owner, sentinel) in [
        ("plurxd-cluster", "serving_fence.rs"),
        ("plurxd-playback", "playback_control.rs"),
        ("plurxd-admission", "admission.rs"),
        ("plurxd-catalog-http", "lib.rs"),
        ("plurxd-media", "decoder_health.rs"),
        ("plurxd-telemetry", "telemetry.rs"),
        ("plurxd-base", "lib.rs"),
        ("plurxd-version", "lib.rs"),
    ] {
        let path = format!("{owner}/{sentinel}");
        assert!(
            sources.iter().any(|(found, _)| *found == path),
            "the inventory walk must see {path}"
        );
    }
    let lower_sources: Vec<_> = sources
        .into_iter()
        .filter(|(path, _)| {
            lower
                .iter()
                .any(|owner| path.starts_with(&format!("{owner}/")))
        })
        .collect();
    for owner in &lower {
        assert!(
            lower_sources
                .iter()
                .any(|(path, _)| path.starts_with(&format!("{owner}/"))),
            "the inventory walk must see production files of {owner}"
        );
    }
    let reads = view_reads(&lower_sources);
    assert!(
        reads.is_empty(),
        "a lower daemon crate reads the applied settings view: {reads:?}"
    );
}

#[test]
fn qualified_calls_include_the_explicit_receiver_in_the_plan_position() {
    let parameter = plan_parameter(
        "start",
        "(&self, req: Request, file: File, hwaccel: Hardware, hint: Option<Hint>,
          plan: Option<&StartPlan>)",
    )
    .expect("planned method");
    let dot = "(req, file, hwaccel, None, Some(&start_plan))";
    let qualified = "(self, req, file, hwaccel, None, Some(&start_plan))";
    for (prefix, arguments) in [("self.", dot), ("Self::", qualified)] {
        assert_eq!(
            plan_argument(arguments, parameter.argument_position(prefix))
                .expect("planned call")
                .as_deref(),
            Some("Some(&start_plan)")
        );
    }
}

#[test]
fn cfg_cannot_shift_or_remove_the_plan_slot() {
    let signature = r#"(#[cfg(target_os = "linux")] hint: Option<Hint>,
        plan: Option<&StartPlan>, #[cfg(not(target_os = "linux"))] other: Option<Other>)"#;
    let call = r#"(#[cfg(not(target_os = "linux"))] None, plan,
        #[cfg(target_os = "linux")] None)"#;
    let error = "conditional parameters and arguments must follow the plan slot";
    assert_eq!(
        plan_parameter("start", signature)
            .expect_err("cfg shifts the formal plan slot")
            .to_string(),
        error
    );
    assert_eq!(
        plan_argument(call, 1)
            .expect_err("the call uses the opposite guard before plan")
            .to_string(),
        error
    );
    assert_eq!(
        plan_parameter(
            "start",
            "(#[cfg_attr(linux, cfg(extra))] plan: Option<&StartPlan>)"
        )
        .expect_err("cfg_attr can remove the formal plan slot")
        .to_string(),
        error
    );
    assert_eq!(
        plan_argument("(#[cfg_attr(linux, cfg(extra))] plan)", 0)
            .expect_err("cfg_attr can remove the actual plan argument")
            .to_string(),
        error
    );
}

/// Every applied-view handle is spelled `applied`, so the receiver check
/// above sees every read.
#[test]
fn every_applied_view_handle_is_named_applied() {
    for (path, text) in sources() {
        for line in text.lines() {
            let Some(at) = line.find("AppliedView") else {
                continue;
            };
            let after = &line[at + "AppliedView".len()..];
            if after.bytes().next().is_some_and(is_ident) {
                continue; // AppliedViewMetrics, AppliedViewObservation
            }
            let before = line[..at]
                .trim_end_matches("plurx_core::store::")
                .trim_end()
                .trim_end_matches('&')
                .trim_end();
            if let Some(binding) = before.strip_suffix(':') {
                let name = ident_before(binding, binding.len());
                assert_eq!(
                    name, "applied",
                    "{path}: an AppliedView named `{name}`: {line}"
                );
            }
            if let Some(rest) = line.trim_start().strip_prefix("let ") {
                let name: String = rest
                    .trim_start_matches("mut ")
                    .bytes()
                    .take_while(|b| is_ident(*b))
                    .map(char::from)
                    .collect();
                assert_eq!(
                    name, "applied",
                    "{path}: an AppliedView bound as `{name}`: {line}"
                );
            }
        }
    }
}

/// The reads that stay quorum reads by the contract, where they are.
#[test]
fn the_save_response_fences_and_admission_stay_quorum_reads() {
    let sources: BTreeMap<String, String> = sources().into_iter().collect();
    let body = |path: &str, function: &str| -> String {
        let text = &sources[path];
        let start = text
            .find(&format!("fn {function}("))
            .unwrap_or_else(|| panic!("{path}::{function}"));
        let brace = start + text[start..].find('{').expect("a body");
        let mut depth = 0_usize;
        for (index, byte) in text.bytes().enumerate().skip(brace) {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return text[start..=index]
                            .chars()
                            .filter(|c| !c.is_whitespace())
                            .collect();
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced {path}::{function}")
    };
    // GET reads the view; the PUT response is the one Authority snapshot.
    let get = body("http/system.rs", "get_settings");
    assert!(get.contains("settings_dto(&state,SettingsDtoSource::View)"));
    let update = body("http/system.rs", "update_settings");
    assert_eq!(
        update
            .matches("settings_dto(&state,SettingsDtoSource::Authority)")
            .count(),
        1
    );
    // The fourth (cb7bc7588) is the legacy capacity patch: a numeric
    // transcode limit in the general form is folded against the current
    // Authority settings before its own write.
    assert_eq!(
        update.matches("state.store.settings_snapshot()").count(),
        4,
        "the save handler's four pre-mutation snapshots"
    );
    let capacity = body("http/system.rs", "update_resource_capacity");
    assert_eq!(
        capacity
            .matches("settings_dto(&state,SettingsDtoSource::Authority)")
            .count(),
        1,
        "the capacity form answers with the one Authority snapshot"
    );
    assert!(!capacity.contains("SettingsDtoSource::View"));
    let dto = body("http/system.rs", "settings_dto");
    assert!(dto.contains(
        "SettingsDtoSource::Authority=>Arc::new(state.store.settings_snapshot().await?)"
    ));
    // Remote placement admits a forwarded start before it allocates.
    let placement = body("media_pool.rs", "remote_placement_ready");
    assert!(placement
        .contains("state.store.get_setting(plurx_core::store::keys::CLUSTER_MEDIA_POOL_ENABLED)"));
    // `PREPARED_QUALITY_HANDOFF` under the transition lock a save takes.
    for (path, count) in [
        ("http/hls/preparation.rs", 2),
        ("http/shared_receiver_control.rs", 1),
    ] {
        let compact: String = sources[path]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        assert_eq!(
            compact
                .matches(".get_setting(plurx_core::store::keys::PREPARED_QUALITY_HANDOFF)")
                .count(),
            count,
            "{path}"
        );
    }
    // Takeover's live-recovery switch is an ownership step.
    let recovery = body("transcode/manager/create.rs", "live_hls_recovery_enabled");
    assert!(recovery.contains(".store.get_setting(plurx_core::store::keys::VOD_LIVE_RECOVERY)"));
}

#[test]
fn the_census_masks_literals_and_skips_test_items() {
    let fixture_cases = r#"
        #[cfg(any(test, feature = "test-support"))]
        fn route() { self.raw_route_before(); }
        #[cfg(any(
            test,
            all(unix, feature = "test-support", feature = "cluster-integration-tests")
        ))]
        fn create_session() { self.create_session_inner(None); }
        #[cfg(any(target_os = "linux", test, feature = "test-support"))]
        fn production_route() { self.raw_route_before(); }
        #[cfg(any(test, feature = "cluster-integration-tests"))]
        fn cluster_route() { self.raw_route_before(); }
        #[cfg(not(feature = "test-support"))]
        fn normal_route() { self.raw_route_before(); }
    "#;
    let visible = production(&mask(fixture_cases));
    assert!(!visible.contains("fn route("));
    assert!(!visible.contains("fn create_session("));
    assert!(visible.contains("fn production_route("));
    assert!(visible.contains("fn cluster_route("));
    assert!(visible.contains("fn normal_route("));

    let source = "fn a() { state.applied.setting(k); s.applied.settings_snapshot(); }\n\
                  fn b() { let x = \"applied.setting(\"; // applied.setting(\n }\n\
                  #[cfg(test)]\nmod tests {\n    fn t() { state.applied.setting(k); { } }\n}\n\
                  #[cfg(test)]\nfn helper() { state.applied.setting(k); }\n\
                  fn c() { store.settings_snapshot(); x.settings(); view.switch(k, true); }\n\
                  fn d() { state\n    .applied\n    .switch(k, true); }\n\
                  struct S {\n    #[cfg(test)]\n    injected: Arc<Mutex<Vec<u8>>>,\n    kept: u8,\n}\n\
                  #[cfg(test)]\nfn g(a: u8, b: u8) -> Result<(), HashMap<u8, u8>> { state.applied.setting(k); }\n\
                  impl S {\n    fn e() { state.applied.setting(k); }\n}\n\
                  fn f() { S {\n        #[cfg(test)]\n        injected: Default::default()\n    }; state.applied.setting(k); }\n\
                  #[cfg(all(test, target_os = \"linux\"))]\nimpl S {\n    fn h() { state.applied.setting(k); }\n}\n\
                  #[cfg(any(test, feature = \"fixtures\"))]\nfn i() { state.applied.setting(k); }\n";
    let text = production(&mask(source));
    let reads = view_reads(&[("x.rs".to_owned(), text)]);
    let expected: BTreeMap<(String, String), usize> = [
        (("x.rs".to_owned(), "a".to_owned()), 2),
        (("x.rs".to_owned(), "d".to_owned()), 1),
        // A `#[cfg(test)]` struct field or literal entry blanks only itself.
        (("x.rs".to_owned(), "e".to_owned()), 1),
        (("x.rs".to_owned(), "f".to_owned()), 1),
        // The fixtures feature can still ship without test-support.
        (("x.rs".to_owned(), "i".to_owned()), 1),
    ]
    .into_iter()
    .collect();
    assert_eq!(reads, expected);
}
