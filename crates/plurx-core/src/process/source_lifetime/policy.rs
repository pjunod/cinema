//! Immutable node roots and revocable, identity-bound daemon capabilities.
//! Failures name the check, never a path, URL or bearer capability.
use super::arguments::{ArgumentProfile, ArgumentRole};
use super::descriptors::{DaemonFileRegistration, DescriptorManifest, StdioMode};
use super::SourceAccess;
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

const MAX_CAPABILITIES: usize = 4096;
#[derive(Clone, Debug, PartialEq, Eq)]
struct Roots {
    owned: Vec<PathBuf>,
    tools: Vec<PathBuf>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity {
    device: u64,
    inode: u64,
}
#[cfg(unix)]
fn identity(file: &File) -> io::Result<Identity> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    Ok(Identity {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}
#[cfg(not(unix))]
fn identity(_file: &File) -> io::Result<Identity> {
    Err(io::Error::other("reader descriptor identity requires Unix"))
}
struct Asset {
    path: PathBuf,
    file: Arc<File>,
    identity: Identity,
}
#[derive(Default)]
struct State {
    roots: Option<Roots>,
    next_id: u64,
    brokers: BTreeMap<u64, String>,
    assets: BTreeMap<u64, Asset>,
}
static STATE: LazyLock<Mutex<State>> = LazyLock::new(Default::default);

fn canonical_roots(paths: &[PathBuf]) -> io::Result<Vec<PathBuf>> {
    let mut result = Vec::with_capacity(paths.len());
    for path in paths {
        let path = path.canonicalize()?;
        if !path.is_dir() || path.parent().is_none() {
            return Err(io::Error::other(
                "reader roots must be qualified directories",
            ));
        }
        result.push(path);
    }
    result.sort();
    result.dedup();
    if result.is_empty() {
        return Err(io::Error::other("reader roots cannot be empty"));
    }
    Ok(result)
}

/// Configure once during real daemon startup, not for each AppState. Tests
/// without a configured process registry remain conservative and unverified.
pub fn set_daemon_roots(owned: &[PathBuf], tools: &[PathBuf]) -> io::Result<()> {
    let roots = Roots {
        owned: canonical_roots(owned)?,
        tools: canonical_roots(tools)?,
    };
    let mut state = STATE
        .lock()
        .map_err(|_| io::Error::other("reader policy registry poisoned"))?;
    match &state.roots {
        Some(existing) if existing == &roots => Ok(()),
        Some(_) => Err(io::Error::other(
            "reader roots already configured differently",
        )),
        None => {
            state.roots = Some(roots);
            Ok(())
        }
    }
}

/// Use the daemon's canonical working directory for a brokered child that
/// needs no inherited directories or relative inputs.
pub fn configure_brokered_cwd(command: &mut std::process::Command) {
    if let Ok(state) = STATE.lock() {
        if let Some(cwd) = state.roots.as_ref().and_then(|roots| roots.owned.first()) {
            command.current_dir(cwd);
        }
    }
}

/// Prepare only an audited no-input candidate. Unqualified tools retain the
/// caller's program resolution and working directory; setup grants no proof.
pub fn configure_no_input_probe(command: &mut std::process::Command) {
    if let Ok(state) = STATE.lock() {
        configure_no_input_probe_in(&state, command);
    }
}

fn configure_no_input_probe_in(state: &State, command: &mut std::process::Command) {
    let Some(roots) = state.roots.as_ref() else {
        return;
    };
    let program = Path::new(command.get_program());
    if !program.is_absolute() {
        return;
    }
    let Ok(program) = program.canonicalize() else {
        return;
    };
    if !contained(&program, &roots.tools) {
        return;
    }
    let Some(args) = command
        .get_args()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()
    else {
        return;
    };
    if no_input_profile(&program, &args) {
        if let Some(cwd) = roots.owned.first() {
            command.current_dir(cwd);
        }
    }
}
fn contained(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| path.starts_with(root))
}
fn next_id(state: &mut State) -> io::Result<u64> {
    state.next_id = state
        .next_id
        .checked_add(1)
        .ok_or_else(|| io::Error::other("reader capability identity exhausted"))?;
    Ok(state.next_id)
}

/// A guard owns one registration, so dropping an older guard for the same
/// URL cannot revoke a newer/live registration.
pub struct BrokerRegistration {
    id: u64,
}
impl Drop for BrokerRegistration {
    fn drop(&mut self) {
        STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .brokers
            .remove(&self.id);
    }
}
fn url(value: &str) -> Result<reqwest::Url, &'static str> {
    let url = reqwest::Url::parse(value).map_err(|_| "invalid_url")?;
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err("url_credentials_or_fragment");
    }
    Ok(url)
}
fn loopback(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}
/// Read-only exact-capability observation for lifetime wiring tests and
/// diagnostics. It never registers, extends or authorizes a capability.
pub fn is_registered_broker(value: &str) -> bool {
    let Ok(url) = url(value) else {
        return false;
    };
    STATE.lock().is_ok_and(|state| {
        state
            .brokers
            .values()
            .any(|registered| registered == url.as_str())
    })
}
pub fn register_broker(value: &str) -> io::Result<BrokerRegistration> {
    if value.len() > 4096 {
        return Err(io::Error::other("broker capability exceeds its bound"));
    }
    let url = url(value).map_err(io::Error::other)?;
    if !matches!(url.scheme(), "http" | "https") || !loopback(&url) {
        return Err(io::Error::other(
            "broker capability must be an exact loopback HTTP URL",
        ));
    }
    let mut state = STATE
        .lock()
        .map_err(|_| io::Error::other("reader policy registry poisoned"))?;
    if state.brokers.len() >= MAX_CAPABILITIES {
        return Err(io::Error::other("broker capability registry full"));
    }
    let id = next_id(&mut state)?;
    state.brokers.insert(id, url.to_string());
    Ok(BrokerRegistration { id })
}

pub(super) fn register_asset(file: &File, path: &Path) -> io::Result<DaemonFileRegistration> {
    // Every child launch takes the registry lock, so the filesystem work that
    // proves this descriptor is the named file happens before it.
    let asset = held_asset(file, path)?;
    let mut state = STATE
        .lock()
        .map_err(|_| io::Error::other("reader policy registry poisoned"))?;
    register_asset_in(&mut state, asset)
}
/// Whether startup configured this process's reader roots. Diagnostic only:
/// without them every launch runs unverified and nothing is refused.
pub fn daemon_roots_configured() -> bool {
    STATE.lock().is_ok_and(|state| state.roots.is_some())
}
/// The one hard failure of an otherwise advisory registration: a descriptor
/// that is not the named file is refused whether or not roots exist.
fn held_asset(file: &File, path: &Path) -> io::Result<Asset> {
    let canonical = path.canonicalize()?;
    let held = Arc::new(file.try_clone()?);
    let actual = identity(&held)?;
    let named = File::open(&canonical)?;
    if identity(&named)? != actual {
        return Err(io::Error::other("daemon asset and held descriptor differ"));
    }
    Ok(Asset {
        path: canonical,
        file: held,
        identity: actual,
    })
}
fn register_asset_in(state: &mut State, asset: Asset) -> io::Result<DaemonFileRegistration> {
    // An unconfigured registry verifies no launch (`roots_unconfigured` is
    // never enforced), so it records no capability and the caller's work
    // continues unverified. Failing here would make the advisory verifier a gate.
    let Some(roots) = state.roots.as_ref() else {
        return Ok(DaemonFileRegistration { id: None });
    };
    if !contained(&asset.path, &roots.owned) {
        return Err(io::Error::other("daemon asset is outside qualified roots"));
    }
    if state.assets.len() >= MAX_CAPABILITIES {
        return Err(io::Error::other("daemon asset registry full"));
    }
    let id = next_id(state)?;
    state.assets.insert(id, asset);
    Ok(DaemonFileRegistration { id: Some(id) })
}
pub(super) fn unregister_asset(id: u64) {
    STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .assets
        .remove(&id);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Refusal {
    pub(super) check: &'static str,
    pub(super) enforce: bool,
}
impl Refusal {
    fn configured(check: &'static str) -> Self {
        Self {
            check,
            enforce: true,
        }
    }
    fn unavailable(check: &'static str) -> Self {
        Self {
            check,
            enforce: false,
        }
    }
}

fn asset_matches(state: &State, file: &File) -> bool {
    let Ok(held) = identity(file) else {
        return false;
    };
    state.assets.values().any(|asset| {
        asset.identity == held
            && identity(&asset.file).is_ok_and(|registered| registered == held)
            && File::open(&asset.path)
                .and_then(|named| identity(&named))
                .is_ok_and(|named| named == held)
    })
}
fn registered_path(state: &State, path: &Path) -> bool {
    let Ok(canonical) = path.canonicalize() else {
        return false;
    };
    File::open(&canonical).is_ok_and(|file| {
        state.assets.values().any(|asset| asset.path == canonical) && asset_matches(state, &file)
    })
}

#[cfg(unix)]
fn descriptor_safe(state: &State, file: &File) -> bool {
    use std::os::unix::fs::FileTypeExt;
    file.metadata()
        .is_ok_and(|metadata| metadata.file_type().is_fifo() || metadata.file_type().is_socket())
        || asset_matches(state, file)
}

fn manifest_safe(state: &State, manifest: &DescriptorManifest) -> Result<(), &'static str> {
    manifest
        .argument_profile
        .validate_descriptors(manifest.inherited(), manifest.cwd_target)
        .map_err(|_| "drm_device_identity")?;
    let _ = state; // Descriptor inspection is Unix-only; opaque stdio still refuses elsewhere.
    #[cfg(unix)]
    if manifest.inherited().iter().any(|entry| {
        manifest.argument_profile.drm_device() != Some(entry.target())
            && !descriptor_safe(state, entry.file())
    }) {
        return Err("source_descriptor");
    }
    for (_number, mode) in [
        (0, manifest.stdio.stdin),
        (1, manifest.stdio.stdout),
        (2, manifest.stdio.stderr),
    ] {
        match mode {
            StdioMode::Null | StdioMode::Piped => {}
            #[cfg(unix)]
            StdioMode::Descriptor(target)
                if target == _number
                    && manifest
                        .inherited()
                        .iter()
                        .any(|entry| entry.target() == target) => {}
            _ => return Err("unregistered_stdio"),
        }
    }
    #[cfg(unix)]
    if let Some(target) = manifest.cwd_target {
        let entry = manifest
            .inherited()
            .iter()
            .find(|entry| entry.target() == target)
            .ok_or("unregistered_cwd_descriptor")?;
        if !entry
            .file()
            .metadata()
            .is_ok_and(|metadata| metadata.is_dir())
            || !asset_matches(state, entry.file())
        {
            return Err("unregistered_cwd_descriptor");
        }
    }
    Ok(())
}

fn command_program(
    command: &std::process::Command,
    roots: &Roots,
    cwd: &Path,
) -> Result<PathBuf, &'static str> {
    let program = Path::new(command.get_program());
    if program.components().count() > 1 {
        return (if program.is_absolute() {
            program.to_owned()
        } else {
            cwd.join(program)
        })
        .canonicalize()
        .map_err(|_| "program_identity");
    }
    let explicit_path = command.get_envs().find(|(key, _)| *key == "PATH");
    let path = match explicit_path {
        Some((_, Some(path))) => path.to_owned(),
        Some((_, None)) => return Err("program_path_unavailable"),
        None => std::env::var_os("PATH").ok_or("program_path_unavailable")?,
    };
    // Search in the real order, not only trusted directories: a shadowing
    // executable must be refused rather than silently resolving another file.
    for root in std::env::split_paths(&path) {
        let candidate = (if root.is_absolute() {
            root
        } else {
            cwd.join(root)
        })
        .join(program);
        if candidate.is_file() {
            let canonical = candidate.canonicalize().map_err(|_| "program_identity")?;
            if !contained(&canonical, &roots.tools) {
                return Err("program_outside_tool_roots");
            }
            return Ok(canonical);
        }
    }
    Err("program_identity")
}

fn canonical_argument(path: &Path, cwd: &Path) -> Result<PathBuf, &'static str> {
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        cwd.join(path)
    };
    if let Ok(canonical) = path.canonicalize() {
        return Ok(canonical);
    }
    // Output patterns/files need not exist yet. Only one nonexistent final
    // component is allowed; unresolved parent chains fail closed.
    let parent = path
        .parent()
        .ok_or("path_identity")?
        .canonicalize()
        .map_err(|_| "path_identity")?;
    let name = path.file_name().ok_or("path_identity")?;
    Ok(parent.join(name))
}
fn numeric_ratio(value: &str) -> bool {
    let number = |part: &str| {
        let mut pieces = part.splitn(2, '.');
        let whole = pieces.next().unwrap_or_default();
        !whole.is_empty()
            && whole.bytes().all(|byte| byte.is_ascii_digit())
            && pieces.next().is_none_or(|fraction| {
                !fraction.is_empty() && fraction.bytes().all(|byte| byte.is_ascii_digit())
            })
    };
    value
        .split_once('/')
        .is_some_and(|(numerator, denominator)| number(numerator) && number(denominator))
}
fn fd_token(value: &str) -> Option<Result<i32, &'static str>> {
    for prefix in ["/proc/self/fd/", "/dev/fd/", "pipe:"] {
        if let Some(number) = value.strip_prefix(prefix) {
            return Some(
                number
                    .parse::<i32>()
                    .map_err(|_| "invalid_descriptor_token"),
            );
        }
    }
    None
}
fn registered_descriptor(value: i32, manifest: &DescriptorManifest) -> bool {
    if manifest.argument_profile.drm_device() == Some(value) {
        return false;
    }
    if matches!(value, 1 | 2) {
        let mode = if value == 1 {
            manifest.stdio.stdout
        } else {
            manifest.stdio.stderr
        };
        if matches!(mode, StdioMode::Null | StdioMode::Piped) {
            return true;
        }
    }
    if value == 0 && matches!(manifest.stdio.stdin, StdioMode::Null | StdioMode::Piped) {
        return true;
    }
    #[cfg(unix)]
    {
        manifest
            .inherited()
            .iter()
            .any(|entry| entry.target() == value)
    }
    #[cfg(not(unix))]
    {
        false
    }
}
fn tuner_allowed(access: SourceAccess, purpose: &str, schemes: &[&str], scheme: &str) -> bool {
    access == SourceAccess::NoSource
        && matches!(
            purpose,
            "Live TV stream"
                | "Live TV source probe"
                | "Live TV readiness probe"
                | "Live TV caption probe"
        )
        && matches!(scheme, "http" | "https" | "rtsp" | "udp" | "rtp")
        && schemes.contains(&scheme)
}

#[derive(Clone, Copy)]
struct InputContext<'a> {
    state: &'a State,
    roots: &'a Roots,
    manifest: &'a DescriptorManifest,
    access: SourceAccess,
    purpose: &'a str,
    tuner_schemes: &'a [&'a str],
}

fn check_fragment(value: &str, cwd: &Path, context: InputContext<'_>) -> Result<(), &'static str> {
    let InputContext {
        state,
        roots,
        manifest,
        access,
        purpose,
        tuner_schemes,
    } = context;
    if value.is_empty() {
        return Ok(());
    }
    if let Some(target) = fd_token(value) {
        if !registered_descriptor(target?, manifest) {
            return Err("unregistered_descriptor_token");
        }
        return Ok(());
    }
    // Before any path check: stating a named pipe would connect to it and
    // take the instance its child is meant to open. Any argument that names
    // one anywhere is judged by the manifest alone, never as a path. A URL is
    // never statted, and its `//host/pipe/…` part is no pipe.
    if !value.contains("://") && value.split(':').any(super::named_pipe_path) {
        let pipe = value
            .get(..5)
            .filter(|scheme| scheme.eq_ignore_ascii_case("file:"))
            .map_or(value, |_| &value[5..]);
        if !manifest.pipe_outputs().iter().any(|name| name == pipe) {
            return Err("unregistered_named_pipe");
        }
        return Ok(());
    }
    if value.contains("://") {
        let parsed = url(value)?;
        if loopback(&parsed) {
            if !matches!(parsed.scheme(), "http" | "https")
                || !state
                    .brokers
                    .values()
                    .any(|registered| registered == parsed.as_str())
            {
                return Err("unregistered_broker_url");
            }
        } else if !tuner_allowed(access, purpose, tuner_schemes, parsed.scheme()) {
            return Err("non_broker_url");
        }
        return Ok(());
    }
    // file:/path and filter option separators must not disguise local inputs.
    let value = value.strip_prefix("file:").unwrap_or(value);
    for path_value in value.split(':') {
        let candidate = if Path::new(path_value).is_absolute() {
            PathBuf::from(path_value)
        } else {
            cwd.join(path_value)
        };
        // A numeric rational such as `24000/1001` is a rate or time base, not
        // a path, unless a file of that name really exists.
        let path_like = candidate.is_file()
            || (!numeric_ratio(path_value)
                && (path_value.contains('/') || Path::new(path_value).is_absolute()));
        if !path_like {
            continue;
        }
        let canonical = canonical_argument(Path::new(path_value), cwd)?;
        if !contained(&canonical, &roots.owned) && !contained(&canonical, &roots.tools) {
            return Err("path_outside_daemon_roots");
        }
        // A library may itself be configured below the data directory. Merely
        // being on the daemon's device/root cannot bless a regular input.
        if canonical.is_file() && !registered_path(state, &canonical) {
            return Err("unregistered_daemon_file");
        }
    }
    Ok(())
}

static URL_FRAGMENTS: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r#"[A-Za-z][A-Za-z0-9+.-]*://[^\s\"'|,\[\];]+"#)
        .expect("fixed URL token grammar")
});

static FILTER_INPUTS: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r#"(?:movie|amovie|subtitles|ass|filename|textfile|fontfile)\s*=\s*([^:;,]+)"#,
    )
    .expect("fixed filter input grammar")
});

fn check_argument(arg: &str, cwd: &Path, context: InputContext<'_>) -> Result<(), &'static str> {
    let InputContext {
        state, manifest, ..
    } = context;
    let unescaped = arg.replace("\\:", ":").replace("\\,", ",");
    // Preserve full direct URLs (including query '=' and encoded delimiters).
    if unescaped.split_once("://").is_some_and(|(scheme, _)| {
        !scheme.is_empty()
            && scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"+.-".contains(&byte))
    }) {
        return check_fragment(&unescaped, cwd, context);
    }
    for capture in FILTER_INPUTS.captures_iter(&unescaped) {
        let value = capture
            .get(1)
            .ok_or("filter_input")?
            .as_str()
            .trim()
            .trim_matches(['\'', '"']);
        let value = value.strip_prefix("filename=").unwrap_or(value);
        if let Some(target) = fd_token(value) {
            if !registered_descriptor(target?, manifest) {
                return Err("unregistered_descriptor_token");
            }
            continue;
        }
        let path = if Path::new(value).is_absolute() {
            PathBuf::from(value)
        } else {
            cwd.join(value)
        };
        if !registered_path(state, &path) {
            return Err("unregistered_filter_input");
        }
    }
    let mut remaining = unescaped.clone();
    let found = URL_FRAGMENTS.find_iter(&unescaped).collect::<Vec<_>>();
    for matched in &found {
        check_fragment(matched.as_str(), cwd, context)?;
    }
    for matched in found.into_iter().rev() {
        remaining.replace_range(matched.range(), " ");
    }
    for fragment in remaining.split(['=', '\'', '"', ',', ';', '[', ']', '|', ' ', '\t', '\n']) {
        if [
            "data:", "concat:", "concatf:", "subfile:", "crypto:", "cache:", "async:", "bluray:",
            "dvd:",
        ]
        .iter()
        .any(|prefix| fragment.starts_with(prefix))
        {
            return Err("unsupported_input_protocol");
        }
        check_fragment(fragment, cwd, context)?;
    }
    Ok(())
}

fn check_script(
    path: &Path,
    cwd: &Path,
    context: InputContext<'_>,
    concat: bool,
) -> Result<(), &'static str> {
    let InputContext { state, .. } = context;
    use std::io::Read;
    if !registered_path(state, path) {
        return Err("unregistered_script_input");
    }
    let mut text = String::new();
    File::open(path)
        .map_err(|_| "script_identity")?
        .take(65_537)
        .read_to_string(&mut text)
        .map_err(|_| "script_content")?;
    if text.len() > 65_536 {
        return Err("script_content_bound");
    }
    if text.contains("://") {
        return Err("script_network_input_unqualified");
    }
    let base = path.parent().ok_or("script_identity")?;
    let reference = |value: &str| -> Result<(), &'static str> {
        let value = value.trim().trim_matches(['\'', '"']);
        let target = if Path::new(value).is_absolute() {
            PathBuf::from(value)
        } else {
            base.join(value)
        };
        if !target.is_file() || !registered_path(state, &target) {
            return Err("unregistered_script_reference");
        }
        Ok(())
    };
    if concat
        || text
            .lines()
            .next()
            .is_some_and(|line| line.trim() == "ffconcat version 1.0")
    {
        for line in text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
        {
            if line == "ffconcat version 1.0" {
                continue;
            }
            if let Some(value) = line.strip_prefix("file ") {
                reference(value)?;
                continue;
            }
            if ["duration ", "inpoint ", "outpoint "].iter().any(|prefix| {
                line.strip_prefix(prefix)
                    .is_some_and(|value| value.parse::<f64>().is_ok_and(f64::is_finite))
            }) {
                continue;
            }
            // No arbitrary concat options or future directives acquire trust
            // merely because the daemon registered the script's own inode.
            return Err("unsupported_script_directive");
        }
    } else if text
        .lines()
        .next()
        .is_some_and(|line| line.trim() == "#EXTM3U")
    {
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
            if !line.starts_with('#') {
                reference(line)?;
                continue;
            }
            if let Some((_, value)) = line.split_once("URI=") {
                let value = if let Some(quoted) = value.strip_prefix('"') {
                    quoted.split('"').next().ok_or("script_content")?
                } else {
                    value.split(',').next().ok_or("script_content")?
                };
                reference(value)?;
            }
        }
    } else {
        // Filter scripts use the child's cwd; the general scanner checks all
        // path fragments. Known file-reading filter operands additionally
        // require a registered asset even for extensionless/nonexistent names.
        static INPUTS: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r#"(?:movie|amovie|subtitles|ass|filename|textfile|fontfile)\s*=\s*([^:;,]+)"#,
            )
            .expect("fixed filter input grammar")
        });
        for capture in INPUTS.captures_iter(&text) {
            let value = capture
                .get(1)
                .ok_or("script_content")?
                .as_str()
                .trim()
                .trim_matches(['\'', '"']);
            let target = if Path::new(value).is_absolute() {
                PathBuf::from(value)
            } else {
                cwd.join(value)
            };
            if !registered_path(state, &target) {
                return Err("unregistered_script_reference");
            }
        }
    }
    check_argument(&text, base, context)
}

/// Installed tools are trusted operator artifacts. These are the only argv
/// shapes audited to terminate without opening media; tool-root membership
/// alone grants no authority to an arbitrary executable or option grammar.
fn no_input_profile(program: &Path, args: &[&str]) -> bool {
    if program.file_name().is_some_and(|value| value == "true") {
        return args.is_empty();
    }
    let args = args.strip_prefix(&["-hide_banner"]).unwrap_or(args);
    match program.file_name().and_then(|value| value.to_str()) {
        Some("ffprobe") => args == ["-version"],
        Some("ffmpeg") => match args {
            [option] => [
                "-version",
                "-filters",
                "-encoders",
                "-decoders",
                "-hwaccels",
                "-bsfs",
            ]
            .contains(option),
            ["-h", topic] => topic.strip_prefix("filter=").is_some_and(|name| {
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|value| value.is_ascii_alphanumeric() || value == b'_')
            }),
            _ => false,
        },
        _ => false,
    }
}

fn verify_state(
    state: &State,
    command: &std::process::Command,
    access: SourceAccess,
    manifest: Option<&DescriptorManifest>,
    purpose: &str,
    tuner_schemes: &[&str],
) -> Result<(), Refusal> {
    if access == SourceAccess::Unknown {
        return Err(Refusal::unavailable("undeclared"));
    }
    let roots = state
        .roots
        .as_ref()
        .ok_or_else(|| Refusal::unavailable("roots_unconfigured"))?;
    let manifest = manifest.ok_or_else(|| Refusal::configured("missing_descriptor_manifest"))?;
    if !manifest.matches(command) {
        return Err(Refusal::configured("descriptor_manifest_command_mismatch"));
    }
    if super::has_descriptor_handoff(command) {
        return Err(Refusal::configured("legacy_descriptor_handoff"));
    }
    manifest_safe(state, manifest).map_err(Refusal::configured)?;
    let context = InputContext {
        state,
        roots,
        manifest,
        access,
        purpose,
        tuner_schemes,
    };
    let cwd = if let Some(target) = manifest.cwd_target {
        #[cfg(unix)]
        {
            let entry = manifest
                .inherited()
                .iter()
                .find(|entry| entry.target() == target)
                .ok_or_else(|| Refusal::configured("unregistered_cwd_descriptor"))?;
            state
                .assets
                .values()
                .find(|asset| identity(entry.file()).is_ok_and(|held| held == asset.identity))
                .map(|asset| asset.path.clone())
                .ok_or_else(|| Refusal::configured("unregistered_cwd_descriptor"))?
        }
        #[cfg(not(unix))]
        {
            let _ = target;
            return Err(Refusal::unavailable("unsupported_descriptor_platform"));
        }
    } else {
        command
            .get_current_dir()
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
            .canonicalize()
            .map_err(|_| Refusal::configured("cwd_identity"))?
    };
    let program = command_program(command, roots, &cwd).map_err(Refusal::configured)?;
    if !contained(&program, &roots.tools) {
        return Err(Refusal::configured("program_outside_tool_roots"));
    }
    let args = command
        .get_args()
        .map(|arg| {
            arg.to_str()
                .ok_or_else(|| Refusal::configured("non_utf8_argument"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    // The final launcher replaces the environment of an approved probe. An
    // absolute executable keeps that isolation from changing PATH resolution.
    // Relative/custom launches still run, counted as unverified.
    if !Path::new(command.get_program()).is_absolute() {
        return Err(Refusal::unavailable("probe_program_not_absolute"));
    }
    if access == SourceAccess::MetadataOnly {
        if manifest.argument_profile != ArgumentProfile::Default {
            return Err(Refusal::unavailable(
                "argument_profile_confinement_unqualified",
            ));
        }
        if program.file_name().is_none_or(|name| name != "find")
            || args.len() != 8
            || args[0] != "-H"
            || !args[1].ends_with("/.")
            || args[2..] != ["-mindepth", "1", "-maxdepth", "1", "-print", "-quit"]
            || !manifest.inherited().is_empty()
            || manifest.stdio.stdin != StdioMode::Null
            || !matches!(manifest.stdio.stdout, StdioMode::Null | StdioMode::Piped)
            || !matches!(manifest.stdio.stderr, StdioMode::Null | StdioMode::Piped)
        {
            return Err(Refusal::configured("metadata_find_shape"));
        }
        return Ok(());
    }
    if !contained(&cwd, &roots.owned) {
        return Err(Refusal::configured("cwd_outside_daemon_roots"));
    }
    let roles = manifest
        .argument_profile
        .argument_roles(&args)
        .map_err(Refusal::configured)?;
    let probe = program.file_name().is_some_and(|name| name == "ffprobe");
    let mut media_input = manifest.stdio.stdin != StdioMode::Null;
    let mut source_next = false;
    let mut script_next = false;
    let mut format_next = false;
    // FFmpeg's `fd:` input reads the descriptor named by the preceding
    // per-input `-fd N` option (stdin when absent), keeping it seekable.
    let mut fd_next = false;
    let mut fd_option: Option<&str> = None;
    let mut concat = false;
    let mut lavfi = false;
    for (index, arg) in args.iter().enumerate() {
        let role = roles.get(index).copied().unwrap_or(ArgumentRole::Ordinary);
        let output_boundary = role == ArgumentRole::FfmpegOutput && !probe;
        let path_operand = matches!(role, ArgumentRole::Ordinary | ArgumentRole::FfmpegOutput);
        if fd_next {
            fd_option = Some(*arg);
            fd_next = false;
        }
        if format_next {
            concat = *arg == "concat";
            lavfi = *arg == "lavfi";
            format_next = false;
        }
        let input_path = if Path::new(arg).is_absolute() {
            PathBuf::from(arg)
        } else {
            cwd.join(arg)
        };
        // `exists` would open a named pipe; `check_fragment` judges one.
        let input = source_next
            || script_next
            || (probe
                && !arg.starts_with('-')
                && !super::named_pipe_path(arg)
                && input_path.exists());
        if input {
            if !path_operand {
                return Err(Refusal::configured("argument_profile_input_role"));
            }
            media_input = true;
            let list = script_next
                || concat
                || matches!(
                    Path::new(arg).extension().and_then(|value| value.to_str()),
                    Some("ffconcat" | "m3u8" | "txt")
                );
            if list && arg.contains("://") {
                check_argument(arg, &cwd, context).map_err(Refusal::configured)?;
                return Err(Refusal::unavailable("broker_confinement_unqualified"));
            }
            if source_next && *arg == "fd:" {
                let target = fd_option
                    .map_or(Ok(0), |value| {
                        value.parse::<i32>().map_err(|_| "invalid_descriptor_token")
                    })
                    .map_err(Refusal::configured)?;
                if !registered_descriptor(target, manifest) {
                    return Err(Refusal::configured("unregistered_descriptor_token"));
                }
            } else if list {
                check_script(&input_path, &cwd, context, concat).map_err(Refusal::configured)?;
            } else if !arg.contains("://")
                && fd_token(arg).is_none()
                && !(lavfi && source_next)
                && !registered_path(state, &input_path)
            {
                return Err(Refusal::configured("unregistered_file_input"));
            }
            source_next = false;
            script_next = false;
            fd_option = None;
        }
        if FILTER_INPUTS.is_match(arg) {
            media_input = true;
        }
        if output_boundary {
            // FFmpeg collects options per file, so a completed output consumes
            // its own -fd and cannot affect a later fd: input.
            fd_option = None;
        }
        if path_operand {
            check_argument(arg, &cwd, context).map_err(Refusal::configured)?;
        }
        if matches!(*arg, "-filter_script" | "-filter_complex_script") {
            script_next = true;
        }
        if *arg == "-i" {
            source_next = true;
        }
        if *arg == "-f" {
            format_next = true;
        }
        if *arg == "-fd" {
            fd_next = true;
        }
    }
    if source_next || script_next || format_next || fd_next {
        return Err(Refusal::configured("missing_option_value"));
    }
    // A live URL proves current ownership, not what a demuxer can open after
    // reading its bytes. Auto-probed lists, external tracks and redirects need
    // an artifact-bound positive input profile; none is qualified yet. This
    // refusal only counts the launch as unverified; it is not an enable gate.
    if access == SourceAccess::Brokered {
        return Err(Refusal::unavailable("broker_confinement_unqualified"));
    }
    if args.iter().any(|arg| arg.contains("://")) {
        return Err(Refusal::unavailable(
            "network_input_confinement_unqualified",
        ));
    }
    if media_input {
        return Err(Refusal::unavailable("asset_input_confinement_unqualified"));
    }
    if manifest.argument_profile != ArgumentProfile::Default {
        return Err(Refusal::unavailable(
            "argument_profile_confinement_unqualified",
        ));
    }
    if !no_input_profile(&program, &args) {
        return Err(Refusal::configured("no_input_profile"));
    }
    Ok(())
}

pub(super) fn verify(
    command: &std::process::Command,
    access: SourceAccess,
    manifest: Option<&DescriptorManifest>,
    purpose: &str,
    tuner_schemes: &[&str],
) -> Result<(), Refusal> {
    let state = STATE
        .lock()
        .map_err(|_| Refusal::unavailable("policy_registry_poisoned"))?;
    verify_state(&state, command, access, manifest, purpose, tuner_schemes)
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::descriptors::{InheritedFd, StdioFacts};
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    struct Fixture {
        _root: tempfile::TempDir,
        state: State,
        data: PathBuf,
        media: PathBuf,
        tools: PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let root = crate::test_tempdir().expect("fixture");
            let data = root.path().join("data");
            let media = root.path().join("media");
            let tools = root.path().join("tools");
            for path in [&data, &media, &tools] {
                std::fs::create_dir(path).expect("directory");
            }
            for tool in ["ffmpeg", "ffprobe", "find"] {
                let path = tools.join(tool);
                std::fs::write(&path, b"fixture").expect("tool");
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
                    .expect("mode");
            }
            let state = State {
                roots: Some(Roots {
                    owned: vec![data.canonicalize().expect("data")],
                    tools: vec![tools.canonicalize().expect("tools")],
                }),
                ..State::default()
            };
            Self {
                _root: root,
                state,
                data,
                media,
                tools,
            }
        }
        fn command(&self, tool: &str, args: &[&str]) -> std::process::Command {
            let mut command = std::process::Command::new(self.tools.join(tool));
            command.current_dir(&self.data).args(args);
            command
        }
        fn manifest(
            &self,
            command: &std::process::Command,
            entries: Vec<InheritedFd>,
        ) -> DescriptorManifest {
            let manifest =
                DescriptorManifest::new(entries, StdioFacts::CAPTURED, None).expect("manifest");
            manifest.bind(command).expect("binding");
            manifest
        }
        fn verify(
            &self,
            command: &std::process::Command,
            access: SourceAccess,
        ) -> Result<(), Refusal> {
            let manifest = self.manifest(command, vec![]);
            verify_state(
                &self.state,
                command,
                access,
                Some(&manifest),
                "policy fixture",
                &[],
            )
        }
        fn asset(&mut self, path: &Path) {
            let file = Arc::new(File::open(path).expect("asset"));
            let id = identity(&file).expect("identity");
            self.state.assets.insert(
                self.state.assets.len() as u64,
                Asset {
                    path: path.canonicalize().expect("canonical"),
                    file,
                    identity: id,
                },
            );
        }
    }
    #[test]
    fn no_source_launch_with_daemon_paths_and_a_real_pipe_verifies() {
        use std::os::fd::OwnedFd;
        let mut fixture = Fixture::new();
        let asset = fixture.data.join("generated.wav");
        std::fs::write(&asset, b"generated").expect("asset");
        fixture.asset(&asset);
        let (socket, _other) = std::os::unix::net::UnixStream::pair().expect("pipe-like socket");
        let owned: OwnedFd = socket.into();
        let file = File::from(owned);
        let mut command = fixture.command("ffmpeg", &["-version"]);
        command.stdin(std::process::Stdio::null());
        let manifest = fixture.manifest(
            &command,
            vec![
                InheritedFd::duplicate(&file, 6).expect("pipe descriptor"),
                InheritedFd::duplicate(&File::open(&asset).expect("auxiliary"), 7)
                    .expect("registered auxiliary descriptor"),
            ],
        );
        assert_eq!(
            verify_state(
                &fixture.state,
                &command,
                SourceAccess::NoSource,
                Some(&manifest),
                "policy fixture",
                &[]
            ),
            Ok(())
        );
    }
    #[test]
    fn unqualified_probe_setup_preserves_command_resolution_and_cwd() {
        let fixture = Fixture::new();
        let custom = fixture.tools.join("custom-ffmpeg");
        std::fs::write(&custom, b"custom tool").expect("custom tool");
        for (program, args) in [
            (PathBuf::from("bin/ffmpeg"), vec!["-version"]),
            (custom, vec!["-version"]),
            (fixture.tools.join("ffmpeg"), vec!["-version", "movie"]),
            (fixture.media.join("ffmpeg"), vec!["-version"]),
        ] {
            let mut command = std::process::Command::new(&program);
            command.args(args).current_dir(&fixture.media);
            configure_no_input_probe_in(&fixture.state, &mut command);
            assert_eq!(command.get_program(), program.as_os_str());
            assert_eq!(command.get_current_dir(), Some(fixture.media.as_path()));
        }
        let mut qualified = fixture.command("ffmpeg", &["-version"]);
        qualified.current_dir(&fixture.media);
        configure_no_input_probe_in(&fixture.state, &mut qualified);
        assert_eq!(qualified.get_current_dir(), Some(fixture.data.as_path()));
    }

    #[test]
    fn trusted_tool_roots_do_not_approve_computed_reads_or_extra_probe_options() {
        let fixture = Fixture::new();
        let awk = fixture.tools.join("awk");
        std::fs::write(&awk, b"trusted installed non-profile tool").expect("awk fixture");
        let command = fixture.command(
            "awk",
            &[r#"BEGIN { p=sprintf("%c",47) "library"; getline x < p }"#],
        );
        assert_eq!(
            fixture
                .verify(&command, SourceAccess::NoSource)
                .expect_err("arbitrary trusted-root tool must stay unverified")
                .check,
            "no_input_profile"
        );
        for args in [
            vec!["-version", "movie"],
            vec!["-version", "-report"],
            vec!["-h", "filter=movie;amovie"],
            vec!["-filters", "-cpuflags", "all"],
        ] {
            assert!(fixture
                .verify(&fixture.command("ffmpeg", &args), SourceAccess::NoSource)
                .is_err());
        }
        for args in [
            vec!["-hide_banner", "-decoders"],
            vec!["-h", "filter=scale_cuda"],
        ] {
            assert_eq!(
                fixture.verify(&fixture.command("ffmpeg", &args), SourceAccess::NoSource),
                Ok(())
            );
        }
    }

    /// A named-pipe output is judged by the manifest alone: listed, it is the
    /// child's own output; unlisted, or named inside another argument, it is
    /// refused by the pipe rule rather than by a path check, which on Windows
    /// would open the pipe and take its instance.
    #[test]
    fn a_named_pipe_output_is_the_childs_only_when_its_manifest_lists_it() {
        let mut fixture = Fixture::new();
        let media = fixture.data.join("clip.mp4");
        std::fs::write(&media, b"source").expect("media");
        fixture.asset(&media);
        let file = File::open(&media).expect("source");
        let pipe = r"\\.\pipe\plurx-output-1-0123456789abcdef";
        let verify = |output: &str, listed: Vec<String>| {
            let command = fixture.command(
                "ffmpeg",
                &["-y", "-fd", "6", "-i", "fd:", "-f", "mp4", output],
            );
            let manifest = DescriptorManifest::new(
                vec![InheritedFd::duplicate(&file, 6).expect("source descriptor")],
                StdioFacts::CAPTURED,
                None,
            )
            .expect("manifest")
            .with_pipe_outputs(listed)
            .expect("pipe outputs");
            manifest.bind(&command).expect("binding");
            verify_state(
                &fixture.state,
                &command,
                SourceAccess::NoSource,
                Some(&manifest),
                "policy fixture",
                &[],
            )
            .map_err(|refusal| (refusal.check, refusal.enforce))
        };
        let accepted = Err(("asset_input_confinement_unqualified", false));
        assert_eq!(verify(pipe, vec![pipe.to_owned()]), accepted);
        assert_eq!(
            verify(&format!("file:{pipe}"), vec![pipe.to_owned()]),
            accepted
        );
        assert_eq!(
            verify(&format!("FILE:{pipe}"), vec![pipe.to_owned()]),
            accepted
        );
        let refused = Err(("unregistered_named_pipe", true));
        assert_eq!(verify(pipe, vec![]), refused);
        assert_eq!(verify(&format!("x:{pipe}"), vec![pipe.to_owned()]), refused);
        assert_eq!(verify("//./PIPE/other", vec![pipe.to_owned()]), refused);
        // A URL whose host-and-path reads like a pipe is still a URL.
        assert_ne!(
            verify("https://cdn.example/pipe/live.m3u8", vec![]),
            refused
        );
        assert!(
            DescriptorManifest::new(Vec::new(), StdioFacts::CAPTURED, None)
                .expect("manifest")
                .with_pipe_outputs(vec![fixture.data.display().to_string()])
                .is_err()
        );
    }

    #[test]
    fn named_pipe_paths_are_recognised_by_name_alone() {
        for pipe in [
            r"\\.\pipe\a",
            r"\\?\pipe\a",
            r"\\host\PIPE\a\b",
            "//./pipe/a",
        ] {
            assert!(super::super::named_pipe_path(pipe), "{pipe}");
        }
        for other in [
            r"\\.\pipe\",
            r"\\.\pipes\a",
            r"C:\pipe\a",
            "/pipe/a",
            "pipe:4",
            r"\\server\share\a",
        ] {
            assert!(!super::super::named_pipe_path(other), "{other}");
        }
    }

    #[test]
    fn brokered_declaration_with_a_media_path_is_unknown() {
        let fixture = Fixture::new();
        let media = fixture.media.join("movie.mkv");
        std::fs::write(&media, b"source").expect("media");
        let command = fixture.command("ffmpeg", &["-i", media.to_str().expect("path")]);
        assert!(fixture.verify(&command, SourceAccess::Brokered).is_err());
    }
    #[test]
    fn an_fd_protocol_input_is_checked_against_the_descriptor_named_by_its_fd_option() {
        let mut fixture = Fixture::new();
        let media = fixture.data.join("clip.mp4");
        std::fs::write(&media, b"source").expect("media");
        fixture.asset(&media);
        let file = File::open(&media).expect("source");
        let verify = |args: &[&str], target: i32| {
            let command = fixture.command("ffmpeg", args);
            let manifest = fixture.manifest(
                &command,
                vec![InheritedFd::duplicate(&file, target).expect("source descriptor")],
            );
            verify_state(
                &fixture.state,
                &command,
                SourceAccess::NoSource,
                Some(&manifest),
                "policy fixture",
                &[],
            )
            .map_err(|refusal| (refusal.check, refusal.enforce))
        };
        // A registered input passes every input check and then meets the
        // advisory (non-enforcing) parser-confinement verdict.
        let accepted = Err(("asset_input_confinement_unqualified", false));
        let args = ["-fd", "6", "-i", "fd:", "-f", "null", "pipe:1"];
        assert_eq!(verify(&args, 6), accepted);
        assert_eq!(
            verify(&args, 7),
            Err(("unregistered_descriptor_token", true))
        );
        assert_eq!(
            verify(&["-fd", "x", "-i", "fd:", "-f", "null", "pipe:1"], 6),
            Err(("invalid_descriptor_token", true))
        );
        // The option belongs to one input: a second `fd:` falls back to stdin.
        assert_eq!(
            verify(
                &["-fd", "6", "-i", "fd:", "-i", "fd:", "-f", "null", "pipe:1"],
                6
            ),
            accepted
        );
        assert_eq!(
            verify(&["-i", "fd:", "-f", "null", "pipe:1", "-fd"], 6),
            Err(("missing_option_value", true))
        );
    }

    #[test]
    fn ffmpeg_fd_output_option_ends_at_the_output_operand() {
        let mut fixture = Fixture::new();
        let media = fixture.data.join("source.mp4");
        std::fs::write(&media, b"source").expect("write fixture source");
        fixture.asset(&media);
        let command = fixture.command("ffmpeg", &["-fd", "7", "-f", "null", "pipe:1", "-i", "fd:"]);
        let source = File::open(&media).expect("open fixture source");
        let mut manifest = fixture.manifest(
            &command,
            vec![InheritedFd::duplicate(&source, 6).expect("source descriptor")],
        );
        manifest.argument_profile = ArgumentProfile::Ffmpeg { drm_device: None };
        let refusal = verify_state(
            &fixture.state,
            &command,
            SourceAccess::NoSource,
            Some(&manifest),
            "policy fixture",
            &[],
        )
        .expect_err("FFmpeg source input has advisory confinement");
        assert_eq!(refusal.check, "asset_input_confinement_unqualified");
        assert!(!refusal.enforce);
    }
    #[test]
    fn m7_np1_child_argv_passes_the_input_checks() {
        // The argv shapes built in plurxd's m7_candidate/production.rs
        // (`baseline` and the trace-header proof), with Eclipse's frozen
        // recipe values. Each must reach the advisory confinement verdict.
        let mut fixture = Fixture::new();
        let media = fixture.data.join("composed.yuv");
        std::fs::write(&media, b"planes").expect("media");
        fixture.asset(&media);
        let file = File::open(&media).expect("source");
        let x265 = "hdr10=1:hdr10-opt=0:aq-mode=2:repeat-headers=1:open-gop=0:bframes=0:level-idc=5.1:high-tier=1:hrd=1:chromaloc=2:scenecut=0:pools=none:frame-threads=1:wpp=0:master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):cbqpoffs=-9:crqpoffs=-9:qg-size=32";
        let baseline = [
            "-nostdin", "-loglevel", "verbose", "-filter_threads", "1", "-threads", "1",
            "-f", "rawvideo", "-pixel_format", "yuv420p10le", "-video_size", "3840x2160",
            "-framerate", "24000/1001", "-fd", "6", "-i", "fd:", "-map", "0:v:0", "-an",
            "-sn", "-vf",
            "setparams=range=tv:color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc,format=yuv420p10le,settb=expr=1/24000,setpts=N*1001",
            "-c:v", "libx265", "-preset", "slow", "-profile:v", "main10", "-x265-params", x265,
            "-b:v", "85068k", "-maxrate", "125000k", "-bufsize", "136000k", "-bf", "0",
            "-flags", "+cgop", "-g", "48", "-keyint_min", "48", "-sc_threshold", "0",
            "-color_primaries", "bt2020", "-color_trc", "smpte2084", "-colorspace",
            "bt2020nc", "-color_range", "tv", "-threads:v", "1", "-force_key_frames",
            "expr:eq(mod(n,48),0)", "-fps_mode", "passthrough", "-enc_time_base", "1:24000",
            "-frames:v", "48", "-movflags",
            "+empty_moov+default_base_moof+frag_keyframe+frag_discont",
            "-video_track_timescale", "24000", "-tag:v", "hvc1", "-f", "mp4", "pipe:1",
        ];
        let trace = [
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "verbose",
            "-xerror",
            "-fd",
            "6",
            "-i",
            "fd:",
            "-map",
            "0:v:0",
            "-c:v",
            "copy",
            "-bsf:v",
            "trace_headers",
            "-f",
            "null",
            "pipe:1",
        ];
        for args in [&baseline[..], &trace[..]] {
            let command = fixture.command("ffmpeg", args);
            let manifest = fixture.manifest(
                &command,
                vec![InheritedFd::duplicate(&file, 6).expect("source descriptor")],
            );
            let refusal = verify_state(
                &fixture.state,
                &command,
                SourceAccess::NoSource,
                Some(&manifest),
                "policy fixture",
                &[],
            )
            .expect_err("registered media reaches the advisory confinement verdict");
            assert_eq!(
                (refusal.check, refusal.enforce),
                ("asset_input_confinement_unqualified", false)
            );
        }
        // A real file named like a ratio is still a path and must be registered.
        std::fs::create_dir(fixture.data.join("24000")).expect("ratio dir");
        std::fs::write(fixture.data.join("24000/1001"), b"x").expect("ratio file");
        let command = fixture.command("ffmpeg", &["-framerate", "24000/1001"]);
        assert_eq!(
            fixture
                .verify(&command, SourceAccess::NoSource)
                .expect_err("unregistered")
                .check,
            "unregistered_daemon_file"
        );
        assert!(numeric_ratio("1/24000") && numeric_ratio("29.97/1"));
        assert!(!numeric_ratio("a/b") && !numeric_ratio("1/") && !numeric_ratio("/1"));
    }
    #[test]
    fn data_root_does_not_register_a_media_file_as_an_asset() {
        let fixture = Fixture::new();
        let media = fixture.data.join("movie.mkv");
        std::fs::write(&media, b"source").expect("media");
        let command = fixture.command("ffmpeg", &["-i", media.to_str().expect("path")]);
        assert!(fixture.verify(&command, SourceAccess::NoSource).is_err());
        let file = File::open(&media).expect("source");
        let command = fixture.command("ffmpeg", &["-i", "/dev/fd/3"]);
        let manifest = fixture.manifest(
            &command,
            vec![InheritedFd::duplicate(&file, 3).expect("source descriptor")],
        );
        assert_eq!(
            verify_state(
                &fixture.state,
                &command,
                SourceAccess::NoSource,
                Some(&manifest),
                "policy fixture",
                &[]
            )
            .expect_err("not an asset")
            .check,
            "source_descriptor"
        );
    }
    #[test]
    fn a_registered_asset_does_not_approve_a_replaced_path_or_regular_stdin() {
        let mut fixture = Fixture::new();
        let path = fixture.data.join("generated.wav");
        std::fs::write(&path, b"generated").expect("asset");
        fixture.asset(&path);
        let held = File::open(&path).expect("held asset");
        let command = fixture.command("ffmpeg", &["-i", path.to_str().expect("path")]);
        let refusal = fixture
            .verify(&command, SourceAccess::NoSource)
            .expect_err("registered media bytes are not a parser confinement profile");
        assert_eq!(refusal.check, "asset_input_confinement_unqualified");
        assert!(!refusal.enforce);
        std::fs::rename(&path, fixture.data.join("retired.wav")).expect("retire asset");
        std::fs::write(&path, b"different source").expect("replacement");
        let manifest = fixture.manifest(
            &command,
            vec![InheritedFd::duplicate(&held, 3).expect("held old inode")],
        );
        assert!(verify_state(
            &fixture.state,
            &command,
            SourceAccess::NoSource,
            Some(&manifest),
            "policy fixture",
            &[]
        )
        .is_err());
        let source = File::open(&path).expect("new raw file");
        let command = fixture.command("ffmpeg", &["-version"]);
        let manifest = DescriptorManifest::new(
            vec![InheritedFd::duplicate(&source, 0).expect("stdin")],
            StdioFacts {
                stdin: StdioMode::Descriptor(0),
                ..StdioFacts::CAPTURED
            },
            None,
        )
        .expect("manifest");
        manifest.bind(&command).expect("bind");
        assert_eq!(
            verify_state(
                &fixture.state,
                &command,
                SourceAccess::NoSource,
                Some(&manifest),
                "policy fixture",
                &[]
            )
            .expect_err("regular stdin is source")
            .check,
            "source_descriptor"
        );
    }
    #[test]
    fn cwd_relative_path_and_symlink_alias_are_unknown() {
        let fixture = Fixture::new();
        let source = fixture.media.join("movie.mkv");
        std::fs::write(&source, b"source").expect("source");
        let mut command = fixture.command("ffmpeg", &["-i", "movie.mkv"]);
        command.current_dir(&fixture.media);
        assert!(fixture.verify(&command, SourceAccess::NoSource).is_err());
        let alias = fixture.data.join("alias.mkv");
        std::os::unix::fs::symlink(&source, &alias).expect("alias");
        let command = fixture.command("ffmpeg", &["-i", alias.to_str().expect("alias path")]);
        assert!(fixture.verify(&command, SourceAccess::NoSource).is_err());
    }
    #[test]
    fn directories_unregistered_lists_and_embedded_media_paths_are_unknown() {
        let fixture = Fixture::new();
        let list = fixture.data.join("list.ffconcat");
        std::fs::write(&list, "ffconcat version 1.0\nfile /media/movie.mkv\n").expect("list");
        for args in [
            vec!["-i", fixture.media.to_str().expect("path")],
            vec!["-f", "concat", "-i", list.to_str().expect("path")],
            vec!["-vf", "subtitles=filename=/media/movie.vtt"],
            vec!["-vf", "movie=/media/movie.mkv"],
        ] {
            assert!(fixture
                .verify(&fixture.command("ffmpeg", &args), SourceAccess::NoSource)
                .is_err());
        }
    }
    #[test]
    fn unregistered_stdio_and_a_different_or_mutated_command_are_unknown() {
        let fixture = Fixture::new();
        let mut command = fixture.command("ffmpeg", &["-version"]);
        let manifest = fixture.manifest(&command, vec![]);
        command.arg("-i").arg("movie.mkv");
        assert_eq!(
            verify_state(
                &fixture.state,
                &command,
                SourceAccess::NoSource,
                Some(&manifest),
                "policy fixture",
                &[]
            )
            .expect_err("command changed")
            .check,
            "descriptor_manifest_command_mismatch"
        );
        let other = fixture.command("ffmpeg", &["-version"]);
        assert!(verify_state(
            &fixture.state,
            &other,
            SourceAccess::NoSource,
            Some(&manifest),
            "policy fixture",
            &[]
        )
        .is_err());
        let manifest = DescriptorManifest::new(
            vec![],
            StdioFacts {
                stdin: StdioMode::Inherited,
                ..StdioFacts::CAPTURED
            },
            None,
        )
        .expect("manifest");
        manifest.bind(&other).expect("binding");
        assert_eq!(
            verify_state(
                &fixture.state,
                &other,
                SourceAccess::NoSource,
                Some(&manifest),
                "policy fixture",
                &[]
            )
            .expect_err("opaque stdin")
            .check,
            "unregistered_stdio"
        );
    }
    #[test]
    fn legacy_descriptor_tag_cannot_be_whitewashed_by_an_empty_manifest() {
        let fixture = Fixture::new();
        let mut command = fixture.command("ffmpeg", &["-version"]);
        command.env(super::super::DESCRIPTOR_HANDOFF, "1");
        assert_eq!(
            fixture
                .verify(&command, SourceAccess::NoSource)
                .expect_err("tagged extra hook")
                .check,
            "legacy_descriptor_handoff"
        );
    }
    #[test]
    fn exact_metadata_find_shape_verifies_without_reading_a_source() {
        let fixture = Fixture::new();
        let root = fixture.media.join(".");
        let mut command = fixture.command(
            "find",
            &[
                "-H",
                root.to_str().expect("path"),
                "-mindepth",
                "1",
                "-maxdepth",
                "1",
                "-print",
                "-quit",
            ],
        );
        command.current_dir(&fixture.media);
        let manifest = fixture.manifest(&command, vec![]);
        assert_eq!(
            verify_state(
                &fixture.state,
                &command,
                SourceAccess::MetadataOnly,
                Some(&manifest),
                "library root reachability probe",
                &[]
            ),
            Ok(())
        );
        command.arg("-delete");
        let manifest = fixture.manifest(&command, vec![]);
        assert!(verify_state(
            &fixture.state,
            &command,
            SourceAccess::MetadataOnly,
            Some(&manifest),
            "library root reachability probe",
            &[]
        )
        .is_err());
    }
    #[test]
    fn live_broker_url_alone_does_not_prove_content_confinement_and_dead_url_is_refused() {
        let mut fixture = Fixture::new();
        let value = "http://127.0.0.1:12345/nonce/media?x=1&y=2";
        fixture.state.brokers.insert(1, value.into());
        for value in [value, "http://127.0.0.1:12345/nonce/playlist.m3u8"] {
            if value.ends_with("m3u8") {
                fixture.state.brokers.insert(2, value.into());
            }
            let command = fixture.command("ffmpeg", &["-i", value]);
            let refusal = fixture
                .verify(&command, SourceAccess::Brokered)
                .expect_err("URL is not confinement");
            assert_eq!(refusal.check, "broker_confinement_unqualified");
            assert!(
                !refusal.enforce,
                "qualification absence is not a playback gate"
            );
        }
        fixture.state.brokers.clear();
        let command = fixture.command("ffmpeg", &["-i", value]);
        assert_eq!(
            fixture
                .verify(&command, SourceAccess::Brokered)
                .expect_err("dead capability")
                .check,
            "unregistered_broker_url"
        );
    }
    #[test]
    fn absent_roots_record_no_daemon_file_and_do_not_fail_its_owner() {
        let fixture = Fixture::new();
        let path = fixture.data.join("evidence.log");
        let file = File::create(&path).expect("daemon file");
        let mut absent = State::default();
        let held = || held_asset(&file, &path).expect("the descriptor is the named file");
        let unrecorded = register_asset_in(&mut absent, held())
            .expect("an unconfigured registry leaves the work unverified, not failed");
        assert!(unrecorded.id.is_none() && absent.assets.is_empty());
        let other = File::open(fixture.tools.join("ffmpeg")).expect("another file");
        assert!(
            held_asset(&other, &path).is_err(),
            "a descriptor that is not the named file is refused before any registry"
        );
        let mut configured = fixture.state;
        let recorded = register_asset_in(&mut configured, held()).expect("owned file");
        assert!(recorded.id.is_some() && asset_matches(&configured, &file));
        std::mem::forget(recorded); // its identity belongs to this local state
        let outside = fixture.media.join("movie.mkv");
        let media = File::create(&outside).expect("media file");
        let outside = held_asset(&media, &outside).expect("media identity");
        assert!(register_asset_in(&mut configured, outside).is_err());
    }
    #[test]
    fn absent_roots_are_conservative_without_a_debug_assertion() {
        let fixture = Fixture::new();
        let command = fixture.command("ffmpeg", &["-version"]);
        let manifest = fixture.manifest(&command, vec![]);
        let refusal = verify_state(
            &State::default(),
            &command,
            SourceAccess::NoSource,
            Some(&manifest),
            "policy fixture",
            &[],
        )
        .expect_err("not initialized");
        assert_eq!(refusal.check, "roots_unconfigured");
        assert!(!refusal.enforce);
    }
    #[test]
    fn broker_registration_guards_revoke_only_their_own_exact_capability() {
        let value = format!(
            "http://127.0.0.1:12345/{}/media?x=1&y=2",
            uuid::Uuid::new_v4()
        );
        let first = register_broker(&value).expect("first");
        let second = register_broker(&value).expect("second");
        assert!(is_registered_broker(&value));
        assert!(!is_registered_broker(&format!("{value}&z=3")));
        drop(first);
        assert!(is_registered_broker(&value));
        drop(second);
        assert!(!is_registered_broker(&value));
    }
    #[test]
    fn typed_rates_preserve_capability_checks_and_never_approve_confinement() {
        let mut fixture = Fixture::new();
        let broker = "http://127.0.0.1:12345/source";
        fixture.state.brokers.insert(1, broker.into());
        let check = |fixture: &Fixture, command: &std::process::Command, access| {
            let manifest = DescriptorManifest::new_with_profile(
                vec![],
                StdioFacts::CAPTURED,
                None,
                ArgumentProfile::Ffmpeg { drm_device: None },
            )
            .expect("typed manifest");
            manifest.bind(command).expect("final binding");
            verify_state(
                &fixture.state,
                command,
                access,
                Some(&manifest),
                "typed protocol fixture",
                &[],
            )
            .expect_err("syntax profile is not confinement proof")
        };
        let command = fixture.command(
            "ffmpeg",
            &["-hide_banner", "-r", "24000/1001", "-i", broker],
        );
        let refusal = check(&fixture, &command, SourceAccess::Brokered);
        assert_eq!(refusal.check, "broker_confinement_unqualified");
        assert!(!refusal.enforce);
        fixture.state.brokers.clear();
        assert_eq!(
            check(&fixture, &command, SourceAccess::Brokered).check,
            "unregistered_broker_url"
        );
        let input = fixture.command("ffmpeg", &["-r", "24000/1001", "-i", "0/1"]);
        assert_eq!(
            check(&fixture, &input, SourceAccess::Brokered).check,
            "unregistered_file_input"
        );
        let probe = fixture.command("ffmpeg", &["-version"]);
        let refusal = check(&fixture, &probe, SourceAccess::NoSource);
        assert_eq!(refusal.check, "argument_profile_confinement_unqualified");
        assert!(!refusal.enforce);
    }

    #[test]
    fn typed_renderer_checks_bound_descriptors_brokers_and_command_mutation() {
        let mut fixture = Fixture::new();
        let data = fixture.data.clone();
        fixture.asset(&data);
        let directory = File::open(&data).expect("directory");
        let (socket, _other) = std::os::unix::net::UnixStream::pair().expect("pipe-like output");
        let output = File::from(std::os::fd::OwnedFd::from(socket));
        let broker = "http://127.0.0.1:12345/source";
        fixture.state.brokers.insert(1, broker.into());
        let args = [
            broker,
            "/proc/self/fd/4",
            "0",
            "3",
            "1920",
            "1080",
            "0",
            "0",
            "0",
            "bt2020-pq-master-clip",
            "/proc/self/fd/5",
            "0/1",
            "1/1",
            "512",
            "fel",
            "1920",
            "1080",
            "pq-bilinear-rgb48-v1",
            "--held-source-origin",
            "0/1",
        ];
        let mut command = fixture.command("ffmpeg", &args);
        let manifest = DescriptorManifest::new_with_profile(
            vec![
                InheritedFd::duplicate(&directory, 4).expect("directory pin"),
                InheritedFd::duplicate(&output, 5).expect("output pin"),
            ],
            StdioFacts::CAPTURED,
            None,
            ArgumentProfile::FelRendererWindowV1,
        )
        .expect("typed manifest");
        manifest.bind(&command).expect("final binding");
        let refusal = verify_state(
            &fixture.state,
            &command,
            SourceAccess::Brokered,
            Some(&manifest),
            "typed renderer fixture",
            &[],
        )
        .expect_err("no confinement approval");
        assert_eq!(refusal.check, "broker_confinement_unqualified");
        assert!(!refusal.enforce);
        command.env("LD_PRELOAD", "unregistered.so");
        assert_eq!(
            verify_state(
                &fixture.state,
                &command,
                SourceAccess::Brokered,
                Some(&manifest),
                "typed renderer fixture",
                &[]
            )
            .expect_err("command changed")
            .check,
            "descriptor_manifest_command_mismatch"
        );
    }
}
