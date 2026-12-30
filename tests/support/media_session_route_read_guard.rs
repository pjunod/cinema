/// Every session-keyed route read names the site that made it so the
/// route-read metric accounts for the call, including after physical moves.
#[test]
fn every_session_keyed_route_read_names_its_site() {
    use std::path::{Path, PathBuf};

    fn walk(directory: &Path, files: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(directory).expect("source directory") {
            let path = entry.expect("source entry").path();
            if path.is_dir() {
                walk(&path, files);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                files.push(path);
            }
        }
    }

    let daemon = Path::new(env!("CARGO_MANIFEST_DIR"));
    let upper = daemon.join("src");
    let lower = daemon.join("../plurxd-media-core/src");
    let owner = if ROUTE_GUARD_RELOCATED {
        &lower
    } else {
        &upper
    }
    .join("media_sessions.rs");
    let mut roots = vec![upper];
    if ROUTE_GUARD_RELOCATED {
        roots.push(lower);
    }
    let mut direct = Vec::new();
    for root in roots {
        let mut files = Vec::new();
        walk(&root, &mut files);
        for path in files {
            let relative = path
                .strip_prefix(&root)
                .expect("under src")
                .to_string_lossy()
                .replace('\\', "/");
            let file = relative.rsplit('/').next().unwrap_or_default();
            if relative.contains("/tests/")
                || relative.starts_with("tests/")
                || file == "tests.rs"
                || file.ends_with("_tests.rs")
                || relative.contains("fixture")
            {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("read source");
            let production = source
                .split("\n#[cfg(test)]\nmod tests")
                .next()
                .unwrap_or_default();
            for (line, text) in production.lines().enumerate() {
                if text.contains(".media_session_route(") {
                    direct.push((path.clone(), line + 1));
                }
            }
        }
    }
    assert_eq!(direct.len(), 1, "uncounted route reads: {direct:?}");
    assert_eq!(direct[0].0, owner, "unexpected route read: {direct:?}");
    let source = std::fs::read_to_string(owner).expect("media sessions implementation");
    let helper = source
        .split_once("async fn read_media_session_route")
        .expect("the counted read")
        .1
        .split_once("\n}\n")
        .expect("end of the counted read")
        .0;
    assert!(helper.contains("ROUTE_READS[site.index()][0].fetch_add(1, Ordering::Relaxed);"));
    assert!(helper.contains("store.media_session_route(session_id).await"));
}
