//! One construction path for long-lived FFmpeg producers.
//!
//! The caller still owns stdout, stderr, progress interpretation, and child
//! reaping. This module owns only the launch invariants that had drifted:
//! runtime environment, descriptor inheritance, piped stdio, kill-on-drop,
//! and Windows Job Object attachment.

#[cfg(unix)]
use plurx_core::process::source_lifetime::InheritedFd;
pub use plurx_core::process::source_lifetime::{
    ArgumentProfile, DescriptorManifest, StdioFacts, StdioMode,
};
use std::ffi::OsStr;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

mod extra_output;
pub use extra_output::{ExtraOutput, ExtraOutputReader};

#[derive(Clone, Copy)]
pub enum ChildStdio<'a> {
    Null,
    Piped,
    // The file-stdio boundary is exercised by the descriptor contract tests;
    // current production launches use Null/Piped. Keep its audit in the builder.
    #[cfg_attr(not(test), allow(dead_code))]
    File(&'a std::fs::File),
}

#[derive(Clone, Copy)]
pub struct ChildStdios<'a> {
    pub stdin: ChildStdio<'a>,
    pub stdout: ChildStdio<'a>,
    pub stderr: ChildStdio<'a>,
}
impl ChildStdios<'_> {
    pub const CAPTURED: Self = Self {
        stdin: ChildStdio::Null,
        stdout: ChildStdio::Piped,
        stderr: ChildStdio::Piped,
    };
}

/// Bind only after all command configuration, in the exact synchronous launch
/// scope. A future must call this at its actual spawn, not while being created.
pub fn with_manifest<T>(
    manifest: &Arc<DescriptorManifest>,
    command: &mut tokio::process::Command,
    launch: impl FnOnce(&mut tokio::process::Command) -> std::io::Result<T>,
) -> std::io::Result<T> {
    manifest.bind(command.as_std())?;
    plurx_core::process::source_lifetime::with_descriptors(Arc::clone(manifest), || launch(command))
}

#[cfg(any(test, feature = "test-support"))]
pub fn with_std_manifest<T>(
    manifest: &Arc<DescriptorManifest>,
    command: &mut std::process::Command,
    launch: impl FnOnce(&mut std::process::Command) -> std::io::Result<T>,
) -> std::io::Result<T> {
    manifest.bind(command)?;
    plurx_core::process::source_lifetime::with_descriptors(Arc::clone(manifest), || launch(command))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Stdout,
    Stderr,
    None,
}

#[derive(Clone, Default)]
pub struct Descriptors {
    #[cfg(unix)]
    inherited: Vec<(std::os::fd::RawFd, i32)>,
    #[cfg(unix)]
    output_is_cwd: bool,
    #[cfg(unix)]
    cwd_target: Option<i32>,
    #[cfg(windows)]
    handoffs: Vec<WindowsPathHandoff>,
    /// The named pipes of this child's [`ExtraOutput`]s.
    #[cfg(windows)]
    pipe_outputs: Vec<String>,
}

impl Descriptors {
    /// Give the child `output`: its write end at the output's descriptor on
    /// Unix, its pipe registered as the child's own on Windows.
    pub fn with_extra_output(mut self, output: &ExtraOutput) -> Self {
        #[cfg(unix)]
        self.inherited.push(output.inherited());
        #[cfg(windows)]
        self.pipe_outputs.push(output.url().to_owned());
        self
    }

    #[cfg(unix)]
    pub fn from_raw_fds(
        source: Option<std::os::fd::RawFd>,
        output: Option<std::os::fd::RawFd>,
        subtitle: Option<std::os::fd::RawFd>,
        output_is_cwd: bool,
    ) -> Self {
        let inherited = [(source, 3), (output, 4), (subtitle, 5)]
            .into_iter()
            .filter_map(|(fd, target)| fd.map(|fd| (fd, target)))
            .collect();
        Self {
            inherited,
            output_is_cwd,
            cwd_target: None,
        }
    }

    #[cfg(unix)]
    pub fn from_files(
        source: Option<&std::fs::File>,
        output: Option<&std::fs::File>,
        subtitle: Option<&std::fs::File>,
        output_is_cwd: bool,
    ) -> Self {
        use std::os::fd::AsRawFd as _;
        Self::from_raw_fds(
            source.map(std::fs::File::as_raw_fd),
            output.map(std::fs::File::as_raw_fd),
            subtitle.map(std::fs::File::as_raw_fd),
            output_is_cwd,
        )
    }

    /// One-input copy observation outputs. The caller retains these handles
    /// through spawn and concurrently drains both read ends until joined.
    #[cfg(unix)]
    pub fn with_copy_measurements(
        mut self,
        canonical: &std::fs::File,
        clock: &std::fs::File,
    ) -> Self {
        use std::os::fd::AsRawFd as _;
        self.inherited.push((canonical.as_raw_fd(), 6));
        self.inherited.push((clock.as_raw_fd(), 7));
        self
    }

    /// The object render's PCM pipe, read by the producer as
    /// `pipe:OBJECT_RENDER_INPUT_FD`. The caller drops its read end once the
    /// producer is spawned.
    #[cfg(unix)]
    pub fn with_object_render_input(mut self, pcm: &std::io::PipeReader) -> Self {
        use std::os::fd::AsRawFd as _;
        self.inherited.push((
            pcm.as_raw_fd(),
            plurx_core::transcode::OBJECT_RENDER_INPUT_FD,
        ));
        self
    }

    /// The HEVC source tap of a copy's range child, on descriptor 8.
    #[cfg(unix)]
    pub fn with_copy_source_tap(mut self, tap: &std::fs::File) -> Self {
        use std::os::fd::AsRawFd as _;
        self.inherited.push((tap.as_raw_fd(), 8));
        self
    }

    /// A metadata read's packet listing (ffmpeg's `pipe:7`, e.g. a `framecrc`
    /// tee slave) beside its payload on stdout. The caller retains the
    /// handle through spawn and drains the read end concurrently with
    /// stdout until both close.
    #[cfg(unix)]
    pub fn with_metadata_listing(mut self, listing: &std::fs::File) -> Self {
        use std::os::fd::AsRawFd as _;
        self.inherited.push((listing.as_raw_fd(), 7));
        self
    }

    #[cfg(target_os = "linux")]
    pub fn with_copy_picture_clock(mut self, clock: &std::fs::File) -> Self {
        use std::os::fd::AsRawFd as _;
        self.inherited.push((clock.as_raw_fd(), 7));
        self
    }

    #[cfg(unix)]
    pub fn from_mappings(mappings: &[(std::os::fd::RawFd, i32)], cwd_target: Option<i32>) -> Self {
        Self {
            inherited: mappings.to_vec(),
            output_is_cwd: false,
            cwd_target,
        }
    }

    /// Inline plans are for the decoder's custom exec hook: every descriptor
    /// is pinned before fork; inherit is allocation-free and may run there.
    #[cfg(unix)]
    pub fn prepare_inline(&self, stdio: StdioFacts) -> std::io::Result<Arc<DescriptorManifest>> {
        let inherited = self
            .inherited
            .iter()
            .map(|&(source, target)| InheritedFd::duplicate_raw(source, target))
            .collect::<std::io::Result<Vec<_>>>()?;
        DescriptorManifest::new(inherited, stdio, self.effective_cwd()).map(Arc::new)
    }

    #[cfg(unix)]
    fn effective_cwd(&self) -> Option<i32> {
        if self.output_is_cwd && cfg!(target_os = "macos") {
            return Some(4);
        }
        self.cwd_target
    }

    /// The only ordinary daemon descriptor-install hook. Security hooks with a
    /// custom exec use prepare_inline and invoke the same prepared plan there.
    pub fn install(manifest: &Arc<DescriptorManifest>, command: &mut std::process::Command) {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let manifest = Arc::clone(manifest);
            // SAFETY: the prepared plan performs only descriptor syscalls.
            unsafe {
                command.pre_exec(move || manifest.inherit());
            }
        }
        #[cfg(not(unix))]
        let _ = (manifest, command);
    }

    pub fn prepare(
        &self,
        command: &mut tokio::process::Command,
        stdio: ChildStdios<'_>,
    ) -> std::io::Result<Arc<DescriptorManifest>> {
        self.prepare_with_profile(command, stdio, ArgumentProfile::Default)
    }

    pub fn prepare_with_profile(
        &self,
        command: &mut tokio::process::Command,
        stdio: ChildStdios<'_>,
        profile: ArgumentProfile,
    ) -> std::io::Result<Arc<DescriptorManifest>> {
        self.prepare_std_with_profile(command.as_std_mut(), stdio, profile)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn prepare_std(
        &self,
        command: &mut std::process::Command,
        stdio: ChildStdios<'_>,
    ) -> std::io::Result<Arc<DescriptorManifest>> {
        self.prepare_std_with_profile(command, stdio, ArgumentProfile::Default)
    }

    pub fn prepare_std_with_profile(
        &self,
        command: &mut std::process::Command,
        stdio: ChildStdios<'_>,
        profile: ArgumentProfile,
    ) -> std::io::Result<Arc<DescriptorManifest>> {
        #[cfg(unix)]
        let mut inherited = self
            .inherited
            .iter()
            .map(|&(source, target)| InheritedFd::duplicate_raw(source, target))
            .collect::<std::io::Result<Vec<_>>>()?;
        #[cfg(not(unix))]
        let inherited = Vec::new();
        let mut facts = StdioFacts::NULL;
        for (target, setting) in [(0, stdio.stdin), (1, stdio.stdout), (2, stdio.stderr)] {
            let (value, mode) = match setting {
                ChildStdio::Null => (Stdio::null(), StdioMode::Null),
                ChildStdio::Piped => (Stdio::piped(), StdioMode::Piped),
                #[cfg(unix)]
                ChildStdio::File(file) => {
                    inherited.push(InheritedFd::duplicate(file, target)?);
                    (Stdio::null(), StdioMode::Descriptor(target))
                }
                #[cfg(not(unix))]
                ChildStdio::File(file) => (Stdio::from(file.try_clone()?), StdioMode::Inherited),
            };
            match target {
                0 => {
                    command.stdin(value);
                    facts.stdin = mode;
                }
                1 => {
                    command.stdout(value);
                    facts.stdout = mode;
                }
                _ => {
                    command.stderr(value);
                    facts.stderr = mode;
                }
            }
        }
        #[cfg(unix)]
        let cwd = self.effective_cwd();
        #[cfg(not(unix))]
        let cwd = None;
        #[cfg(unix)]
        let pipe_outputs = Vec::new();
        #[cfg(windows)]
        let pipe_outputs = self.pipe_outputs.clone();
        let manifest = Arc::new(
            DescriptorManifest::new_with_profile(inherited, facts, cwd, profile)?
                .with_pipe_outputs(pipe_outputs)?,
        );
        Self::install(&manifest, command);
        Ok(manifest)
    }

    /// Compatibility for held-source callers: installing a descriptor does
    /// not by itself verify their declaration or manufacture output identity.
    #[cfg(unix)]
    pub fn install_legacy(
        command: &mut tokio::process::Command,
        mappings: &[(std::os::fd::RawFd, i32)],
        cwd_target: Option<i32>,
    ) {
        if mappings.is_empty() {
            return;
        }
        plurx_core::process::source_lifetime::tag_descriptor_handoff(command);
        match Self::from_mappings(mappings, cwd_target).prepare_inline(StdioFacts {
            stdin: StdioMode::Inherited,
            stdout: StdioMode::Inherited,
            stderr: StdioMode::Inherited,
        }) {
            Ok(plan) => Self::install(&plan, command.as_std_mut()),
            Err(error) => Self::reject(command.as_std_mut(), error),
        }
    }

    #[cfg(unix)]
    pub fn reject(command: &mut std::process::Command, error: std::io::Error) {
        use std::os::unix::process::CommandExt;
        let code = error.raw_os_error().unwrap_or(libc::EIO);
        // SAFETY: only a captured errno is returned in the child.
        unsafe {
            command.pre_exec(move || Err(std::io::Error::from_raw_os_error(code)));
        }
    }

    #[cfg(windows)]
    pub fn with_file(mut self, role: &'static str, file: &std::fs::File) -> Result<Self, String> {
        self.handoffs.push(WindowsPathHandoff::file(role, file)?);
        Ok(self)
    }

    #[cfg(windows)]
    pub fn with_directory(
        mut self,
        role: &'static str,
        directory: &plurx_core::fs_secure::SecureDirectory,
    ) -> Result<Self, String> {
        self.handoffs
            .push(WindowsPathHandoff::directory(role, directory)?);
        Ok(self)
    }

    #[cfg(windows)]
    fn verify(&self) -> Result<(), String> {
        self.handoffs
            .iter()
            .try_for_each(WindowsPathHandoff::verify)
    }

    #[cfg(not(windows))]
    fn verify(&self) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(windows)]
#[derive(Clone)]
struct WindowsPathHandoff {
    role: &'static str,
    path: std::path::PathBuf,
    identity: plurx_core::fs_secure::FileIdentity,
    directory: bool,
}

#[cfg(windows)]
impl WindowsPathHandoff {
    fn file(role: &'static str, file: &std::fs::File) -> Result<Self, String> {
        Ok(Self {
            role,
            path: plurx_core::fs_secure::std_file_path(file)
                .map_err(|error| format!("resolving held {role} path: {error}"))?,
            identity: plurx_core::media_io::identity_in_place(file)
                .map_err(|error| format!("reading held {role} identity: {error}"))?,
            directory: false,
        })
    }

    fn directory(
        role: &'static str,
        directory: &plurx_core::fs_secure::SecureDirectory,
    ) -> Result<Self, String> {
        Ok(Self {
            role,
            path: directory.path().to_owned(),
            identity: directory
                .identity_blocking()
                .map_err(|error| format!("reading held {role} identity: {error}"))?,
            directory: true,
        })
    }

    fn verify(&self) -> Result<(), String> {
        let current = if self.directory {
            plurx_core::fs_secure::directory_identity_nofollow_blocking(&self.path)
        } else {
            plurx_core::fs_secure::regular_file_identity_nofollow_blocking(&self.path)
        }
        .map_err(|error| format!("reopening held {} path: {error}", self.role))?;
        if current == self.identity {
            Ok(())
        } else {
            Err(format!(
                "held {} path changed before ffmpeg launch",
                self.role
            ))
        }
    }
}

pub struct SpawnOptions<'a> {
    pub runtime_cache: &'a Path,
    pub progress: Progress,
    pub descriptors: Descriptors,
    pub env: &'a [(&'a str, &'a OsStr)],
    /// Who is waiting on this producer: a viewer's session, or nobody (the
    /// pre-transcode pass). Sets the child's priority class.
    pub work: crate::process_control::ChildWork,
}

pub struct Spawned {
    pub child: tokio::process::Child,
    pub child_job: crate::process_control::ChildJob,
    pub stdout: tokio::process::ChildStdout,
    pub stderr: tokio::process::ChildStderr,
}

/// A cache part may retain daemon-only reader lifetime proof only when both
/// original input and output use the existing loopback brokers. The caller
/// has already rewritten the source argv and selected the upload URL; a raw
/// subtitle (including an embedded-subtitle filter without a subtitle FD) or
/// any unknown descriptor keeps the conservative handoff path.
pub fn brokered_cache_part<T>(
    input_url: Option<&str>,
    output_url: Option<&str>,
    subtitle_burn: bool,
    descriptors: Descriptors,
    spawn: impl FnOnce(Descriptors) -> T,
) -> T {
    #[cfg(unix)]
    {
        let loopback = |raw: &str| {
            reqwest::Url::parse(raw).ok().is_some_and(|url| {
                url.scheme() == "http"
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url
                        .host_str()
                        .and_then(|host| host.parse::<std::net::IpAddr>().ok())
                        .is_some_and(|host| host.is_loopback())
            })
        };
        if !subtitle_burn
            && input_url.is_some_and(loopback)
            && output_url.is_some_and(loopback)
            && descriptors
                .inherited
                .iter()
                .all(|(_, target)| matches!(*target, 3 | 4))
        {
            // Neither capability is used after its argv was brokered. In
            // particular, do not hand the original source FD to an HTTP child.
            return plurx_core::process::source_lifetime::mediated_spawn(|| {
                spawn(Descriptors::default())
            });
        }
    }
    #[cfg(not(unix))]
    let _ = (input_url, output_url, subtitle_burn);
    spawn(descriptors)
}

pub fn spawn(
    program: &Path,
    args: &[String],
    options: SpawnOptions<'_>,
) -> Result<Spawned, String> {
    let (mut command, manifest) = producer_command(program, args, &options)?;
    let (mut child, child_job) = with_manifest(&manifest, &mut command, |command| {
        crate::process_control::spawn_job_owned(command, options.work)
    })
    .map_err(|error| format!("spawning job-owned producer: {error}"))?;
    let stdout = child.stdout.take().ok_or_else(|| {
        let _ = child.start_kill();
        "producer started without a stdout pipe".to_owned()
    })?;
    let stderr = child.stderr.take().ok_or_else(|| {
        let _ = child.start_kill();
        "producer started without a stderr pipe".to_owned()
    })?;
    Ok(Spawned {
        child,
        child_job,
        stdout,
        stderr,
    })
}

/// Actual graph-owned launch; no raw child or pipe ownership is exported.
/// The reservation enters core custody BEFORE the launcher can run.
#[cfg(unix)]
pub struct CustodiedSpawned {
    pub graph: plurx_core::adaptive_resources::physical_graph::OwnedPhysicalGraph,
    pub root: plurx_core::adaptive_resources::physical_graph::GraphRoot,
}

#[cfg(unix)]
pub async fn spawn_custodied(
    program: &Path,
    args: &[String],
    options: SpawnOptions<'_>,
    reservation: plurx_core::adaptive_resources::ResourceReservation,
) -> Result<CustodiedSpawned, String> {
    let mut graph = reservation
        .into_physical_graph()
        .map_err(|error| format!("transferring producer reservation: {error:?}"))?;
    let (mut command, manifest) = producer_command(program, args, &options)?;
    manifest
        .bind(command.as_std())
        .map_err(|error| format!("binding custodied producer descriptors: {error}"))?;
    let root = plurx_core::process::source_lifetime::with_async_descriptors(
        manifest,
        graph.spawn_root(&mut command, options.work),
    )
    .await
    .map_err(|error| format!("spawning custodied producer: {error}"))?;
    Ok(CustodiedSpawned { graph, root })
}

fn producer_command(
    program: &Path,
    args: &[String],
    options: &SpawnOptions<'_>,
) -> Result<(tokio::process::Command, Arc<DescriptorManifest>), String> {
    let mut command = tokio::process::Command::new(program);
    command.args(producer_args(options.progress, args));
    #[cfg(target_os = "linux")]
    command.process_group(0);
    configure_ffmpeg_runtime(&mut command, options.runtime_cache);
    for (key, value) in options.env {
        command.env(key, value);
    }
    options.descriptors.verify()?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let manifest = options
        .descriptors
        .prepare(&mut command, ChildStdios::CAPTURED)
        .map_err(|error| format!("preparing producer descriptors: {error}"))?;
    Ok((command, manifest))
}

fn producer_args(progress: Progress, args: &[String]) -> Vec<String> {
    let mut full = Vec::with_capacity(args.len() + usize::from(progress != Progress::None) * 2);
    match progress {
        Progress::Stdout => full.extend(["-progress".to_owned(), "pipe:1".to_owned()]),
        Progress::Stderr => full.extend(["-progress".to_owned(), "pipe:2".to_owned()]),
        Progress::None => {}
    }
    full.extend_from_slice(args);
    full
}

pub use crate::media_tools::configure_ffmpeg_runtime;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Seek as _, Write as _};
    use tokio::io::AsyncReadExt as _;

    fn child(mode: &str) -> Vec<String> {
        vec![
            "--exact".to_owned(),
            "producer_spawn::tests::child_main".to_owned(),
            "--nocapture".to_owned(),
            format!("--ignored={mode}"),
        ]
    }

    /// The object render's PCM, the copy measurement outputs and a range
    /// child's HEVC source tap each own a descriptor, so one producer can carry
    /// all of them: the descriptor plan refuses duplicate targets.
    #[cfg(unix)]
    #[test]
    fn the_object_render_input_has_its_own_descriptor() {
        let file = || tempfile::tempfile().expect("temporary file");
        let (canonical, clock, tap) = (file(), file(), file());
        let (pcm, _pcm_write) = std::io::pipe().expect("render pipe");
        let descriptors = Descriptors::from_files(None, None, None, false)
            .with_copy_measurements(&canonical, &clock)
            .with_copy_source_tap(&tap)
            .with_object_render_input(&pcm);
        let mut targets: Vec<i32> = descriptors.inherited.iter().map(|&(_, t)| t).collect();
        targets.sort_unstable();
        assert_eq!(
            targets,
            [6, 7, 8, plurx_core::transcode::OBJECT_RENDER_INPUT_FD]
        );
        descriptors
            .prepare_inline(StdioFacts {
                stdin: StdioMode::Inherited,
                stdout: StdioMode::Inherited,
                stderr: StdioMode::Inherited,
            })
            .expect("one producer carries every copy and render descriptor");
    }

    #[test]
    fn child_main() {
        match std::env::var("PLURX_PRODUCER_CHILD_MODE").as_deref() {
            Ok("environment") => {
                let cache = std::env::var("XDG_CACHE_HOME").expect("runtime cache");
                assert_eq!(std::env::var("CUDA_CACHE_PATH").expect("CUDA cache"), cache);
                let no_color = std::env::var("AV_LOG_FORCE_NOCOLOR").expect("no color");
                let caller = std::env::var("PLURX_CALLER_ENV").expect("caller env");
                println!("environment={cache}|{no_color}|{caller}");
            }
            #[cfg(unix)]
            Ok("custom-descriptors") => {
                let mut input = String::new();
                std::io::stdin()
                    .read_to_string(&mut input)
                    .expect("file stdin");
                let mut held = String::new();
                std::fs::File::open("/dev/fd/198")
                    .expect("fd 198")
                    .read_to_string(&mut held)
                    .expect("held bytes");
                let relative = std::fs::read_to_string("relative-marker").expect("descriptor cwd");
                eprintln!("file-stdio-diagnostic");
                println!("custom={input}|{held}|{relative}");
            }
            #[cfg(unix)]
            Ok("descriptors") => {
                let mut values = Vec::new();
                for target in 3..=5 {
                    let mut value = String::new();
                    std::fs::File::open(format!("/dev/fd/{target}"))
                        .expect("inherited descriptor")
                        .read_to_string(&mut value)
                        .expect("descriptor contents");
                    values.push(value);
                }
                assert!(
                    std::fs::File::open("/dev/fd/6").is_err(),
                    "the descriptor setup leaked a non-reserved child fd"
                );
                println!("descriptors={};fd6=closed", values.join("|"));
            }
            Ok("pipes") => {
                std::io::stdout()
                    .write_all(b"stdout-owned")
                    .expect("stdout");
                std::io::stderr()
                    .write_all(b"stderr-owned")
                    .expect("stderr");
            }
            Ok("hold") => {
                println!("pid={}", std::process::id());
                std::io::stdout().flush().expect("flush child pid");
                std::thread::sleep(std::time::Duration::from_secs(300));
            }
            Ok("extra-output") => {
                // The URL is the last argument, where the launch policy saw it.
                let url = std::env::args().next_back().expect("extra output url");
                // As FFmpeg opens it, creating it if absent: `pipe:N` is
                // descriptor N, anything else a file path. No truncate:
                // std emulates it on Windows with calls a pipe refuses.
                let path = match url.strip_prefix("pipe:") {
                    Some(fd) => format!("/dev/fd/{fd}"),
                    None => url,
                };
                let mut output = std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(path)
                    .expect("open the extra output");
                output.write_all(EXTRA_OUTPUT_BYTES).expect("extra output");
            }
            #[cfg(unix)]
            Ok("low-fd-harness") => run_low_fd_harness(),
            _ => {}
        }
    }

    async fn output(mut spawned: Spawned) -> (String, String) {
        let mut stdout = String::new();
        let mut stderr = String::new();
        spawned
            .stdout
            .read_to_string(&mut stdout)
            .await
            .expect("stdout");
        spawned
            .stderr
            .read_to_string(&mut stderr)
            .await
            .expect("stderr");
        assert!(spawned.child.wait().await.expect("wait").success());
        (stdout, stderr)
    }

    fn holding_spawn() -> Spawned {
        let cache = tempfile::tempdir().expect("runtime cache");
        let mut args = child("hold");
        args.pop();
        let spawned = spawn(
            &std::env::current_exe().expect("test executable"),
            &args,
            SpawnOptions {
                runtime_cache: cache.path(),
                progress: Progress::None,
                descriptors: Descriptors::default(),
                env: &[("PLURX_PRODUCER_CHILD_MODE", OsStr::new("hold"))],
                work: crate::process_control::ChildWork::background("producer test"),
            },
        )
        .expect("spawn holding child");
        // The environment is copied into the child during spawn; the fixture
        // does not need the directory after that point.
        drop(cache);
        spawned
    }

    async fn child_pid(stdout: &mut tokio::process::ChildStdout) -> u32 {
        use tokio::io::AsyncBufReadExt as _;

        let mut lines = tokio::io::BufReader::new(stdout).lines();
        while let Some(line) = lines.next_line().await.expect("read child pid") {
            if let Some(pid) = line.trim().strip_prefix("pid=") {
                return pid.parse().expect("numeric child pid");
            }
        }
        panic!("child exited before reporting its pid")
    }

    #[cfg(unix)]
    fn process_exists(pid: u32) -> bool {
        let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
        result == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }

    #[cfg(windows)]
    fn process_exists(pid: u32) -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        };

        let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if process.is_null() {
            return false;
        }
        let wait = unsafe { WaitForSingleObject(process, 0) };
        unsafe { CloseHandle(process) };
        wait == WAIT_TIMEOUT
    }

    async fn wait_until_reaped(pid: u32) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while process_exists(pid) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("spawned child was killed and reaped");
    }

    #[tokio::test]
    async fn every_spawn_carries_the_runtime_environment_and_caller_env() {
        let cache = tempfile::tempdir().expect("runtime cache");
        let caller = OsStr::new("present");
        let mut args = child("environment");
        args.pop();
        let mut spawned = spawn(
            &std::env::current_exe().expect("test executable"),
            &args,
            SpawnOptions {
                runtime_cache: cache.path(),
                progress: Progress::None,
                descriptors: Descriptors::default(),
                env: &[
                    ("PLURX_PRODUCER_CHILD_MODE", OsStr::new("environment")),
                    ("PLURX_CALLER_ENV", caller),
                ],
                work: crate::process_control::ChildWork::background("producer test"),
            },
        )
        .expect("spawn child");
        let mut stdout = String::new();
        spawned
            .stdout
            .read_to_string(&mut stdout)
            .await
            .expect("stdout");
        assert!(spawned.child.wait().await.expect("wait").success());
        assert!(stdout.contains(&format!(
            "environment={}|1|present",
            cache.path().join("gpu-cache").display()
        )));
    }

    #[test]
    fn progress_flag_leads_argv_per_option() {
        let tail = vec!["-hide_banner".to_owned(), "input.mkv".to_owned()];
        assert_eq!(
            producer_args(Progress::Stdout, &tail),
            ["-progress", "pipe:1", "-hide_banner", "input.mkv"].map(str::to_owned)
        );
        assert_eq!(
            producer_args(Progress::Stderr, &tail),
            ["-progress", "pipe:2", "-hide_banner", "input.mkv"].map(str::to_owned)
        );
        assert_eq!(producer_args(Progress::None, &tail), tail);
    }

    #[tokio::test]
    async fn both_pipes_are_returned_and_owned_by_the_caller() {
        let cache = tempfile::tempdir().expect("runtime cache");
        let mut args = child("pipes");
        args.pop();
        let spawned = spawn(
            &std::env::current_exe().expect("test executable"),
            &args,
            SpawnOptions {
                runtime_cache: cache.path(),
                progress: Progress::None,
                descriptors: Descriptors::default(),
                env: &[("PLURX_PRODUCER_CHILD_MODE", OsStr::new("pipes"))],
                work: crate::process_control::ChildWork::background("producer test"),
            },
        )
        .expect("spawn child");
        let (stdout, stderr) = output(spawned).await;
        assert!(stdout.contains("stdout-owned"));
        assert!(stderr.contains("stderr-owned"));
    }

    const EXTRA_OUTPUT_BYTES: &[u8] = b"extra-output-bytes";

    /// The child of `mode`, given `output` by [`Descriptors::with_extra_output`]
    /// and its URL as its last argument, so the launch policy judges it as it
    /// judges FFmpeg's (libtest takes it as a filter that matches nothing).
    fn extra_output_spawn(mode: &str, output: &ExtraOutput) -> Spawned {
        let cache = tempfile::tempdir().expect("runtime cache");
        let mut args = child(mode);
        args.pop();
        args.push(output.url().to_owned());
        spawn(
            &std::env::current_exe().expect("test executable"),
            &args,
            SpawnOptions {
                runtime_cache: cache.path(),
                progress: Progress::None,
                descriptors: Descriptors::default().with_extra_output(output),
                env: &[("PLURX_PRODUCER_CHILD_MODE", OsStr::new(mode))],
                work: crate::process_control::ChildWork::background("producer test"),
            },
        )
        .expect("spawn child")
    }

    /// The child writes its extra output and exits; the reader gets every
    /// byte and then EOF, with no copy of the write end left in the parent.
    #[tokio::test]
    async fn an_extra_output_carries_the_childs_bytes_to_its_eof() {
        let output = ExtraOutput::create(6).expect("extra output");
        if cfg!(unix) {
            assert_eq!(output.url(), "pipe:6");
        } else {
            assert!(
                plurx_core::process::source_lifetime::named_pipe_path(output.url()),
                "{}",
                output.url()
            );
        }
        let mut spawned = extra_output_spawn("extra-output", &output);
        let mut reader = output
            .into_reader(&spawned.child)
            .expect("extra output reader");
        let mut bytes = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            reader.read_to_end(&mut bytes),
        )
        .await
        .expect("the reader ends with the child")
        .expect("read the extra output");
        assert_eq!(bytes, EXTRA_OUTPUT_BYTES);
        assert!(spawned.child.wait().await.expect("wait").success());
    }

    /// A child that exits without opening its extra output ends the read
    /// instead of leaving it waiting: EOF on Unix, where the child's copy of
    /// the write end closes; an error on Windows, where nobody connected.
    #[tokio::test]
    async fn a_child_that_never_opens_its_extra_output_ends_the_read() {
        let output = ExtraOutput::create(6).expect("extra output");
        let mut spawned = extra_output_spawn("pipes", &output);
        let mut reader = output
            .into_reader(&spawned.child)
            .expect("extra output reader");
        let mut bytes = Vec::new();
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            reader.read_to_end(&mut bytes),
        )
        .await
        .expect("the read ends when the child exits");
        if cfg!(unix) {
            assert_eq!(read.expect("EOF"), 0);
        } else {
            assert_eq!(
                read.expect_err("nobody opened the pipe").kind(),
                std::io::ErrorKind::UnexpectedEof
            );
        }
        assert!(spawned.child.wait().await.expect("wait").success());
    }

    /// The pipe takes one client, and the reader accepts it only from the
    /// child it was made for: another local process that opens it first is
    /// refused, and the child cannot have it.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_named_pipe_opened_by_another_process_is_refused() {
        let output = ExtraOutput::create(6).expect("extra output");
        let mut intruder = std::fs::OpenOptions::new()
            .write(true)
            .open(output.url())
            .expect("connect before the child");
        intruder
            .write_all(b"not the child")
            .expect("intruder write");
        let mut spawned = holding_spawn();
        let pid = child_pid(&mut spawned.stdout).await;
        let mut reader = output
            .into_reader(&spawned.child)
            .expect("extra output reader");
        let mut bytes = Vec::new();
        let refused = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            reader.read_to_end(&mut bytes),
        )
        .await
        .expect("the refusal is prompt")
        .expect_err("another process's connection is refused");
        assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(bytes.is_empty());
        drop(spawned);
        wait_until_reaped(pid).await;
    }

    #[tokio::test]
    async fn dropping_a_live_spawned_child_kills_and_reaps_it() {
        let mut spawned = holding_spawn();
        let pid = child_pid(&mut spawned.stdout).await;
        assert!(process_exists(pid), "fixture child is live before drop");
        drop(spawned);
        wait_until_reaped(pid).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn descriptors_land_on_three_four_five() {
        let cache = tempfile::tempdir().expect("runtime cache");
        let mut files = Vec::new();
        for value in ["source", "output", "subtitle"] {
            let mut file = tempfile::tempfile().expect("descriptor file");
            file.write_all(value.as_bytes()).expect("fixture contents");
            file.rewind().expect("rewind fixture");
            files.push(file);
        }
        let mut args = child("descriptors");
        args.pop();
        let spawned = spawn(
            &std::env::current_exe().expect("test executable"),
            &args,
            SpawnOptions {
                runtime_cache: cache.path(),
                progress: Progress::None,
                descriptors: Descriptors::from_files(
                    files.first(),
                    files.get(1),
                    files.get(2),
                    false,
                ),
                env: &[("PLURX_PRODUCER_CHILD_MODE", OsStr::new("descriptors"))],
                work: crate::process_control::ChildWork::background("producer test"),
            },
        )
        .expect("spawn child");
        let (stdout, _) = output(spawned).await;
        assert!(stdout.contains("descriptors=source|output|subtitle;fd6=closed"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn arbitrary_target_cwd_and_file_stdio_reach_the_exact_child() {
        use std::os::fd::AsRawFd;
        let directory = tempfile::tempdir().expect("child directory");
        std::fs::write(directory.path().join("relative-marker"), "cwd-bound").expect("cwd marker");
        let cwd = std::fs::File::open(directory.path()).expect("held cwd");
        let mut source = tempfile::tempfile().expect("held source");
        source.write_all(b"fd-198").expect("source bytes");
        source.rewind().expect("rewind source");
        let mut input = tempfile::tempfile().expect("input file");
        input.write_all(b"file-stdin").expect("input bytes");
        input.rewind().expect("rewind input");
        let mut diagnostics = tempfile::tempfile().expect("diagnostics file");
        let mut command =
            tokio::process::Command::new(std::env::current_exe().expect("test executable"));
        let mut args = child("custom-descriptors");
        args.pop();
        command
            .args(args)
            .env("PLURX_PRODUCER_CHILD_MODE", "custom-descriptors");
        let descriptors =
            Descriptors::from_mappings(&[(source.as_raw_fd(), 198), (cwd.as_raw_fd(), 4)], Some(4));
        let manifest = descriptors
            .prepare(
                &mut command,
                ChildStdios {
                    stdin: ChildStdio::File(&input),
                    stdout: ChildStdio::Piped,
                    stderr: ChildStdio::File(&diagnostics),
                },
            )
            .expect("pinned descriptors and stdio");
        let (child, _job) = with_manifest(&manifest, &mut command, |command| {
            crate::process_control::spawn_job_owned(
                command,
                crate::process_control::ChildWork::background("descriptor builder test"),
            )
        })
        .expect("job-owned child");
        let output = child.wait_with_output().await.expect("joined child");
        assert!(output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("custom=file-stdin|fd-198|cwd-bound")
        );
        diagnostics.rewind().expect("rewind diagnostics");
        let mut log = String::new();
        diagnostics.read_to_string(&mut log).expect("file stderr");
        assert!(log.contains("file-stdio-diagnostic"));
        assert!(
            Descriptors::from_mappings(
                &[(source.as_raw_fd(), 198), (input.as_raw_fd(), 198)],
                None
            )
            .prepare_inline(StdioFacts::CAPTURED)
            .is_err(),
            "two different capabilities cannot target the same child descriptor"
        );
    }

    #[cfg(unix)]
    fn run_low_fd_harness() {
        use std::os::fd::{AsRawFd as _, FromRawFd as _};

        let mut original = tempfile::tempfile().expect("source descriptor");
        original.write_all(b"source").expect("source contents");
        original.rewind().expect("rewind source");
        let source = if original.as_raw_fd() == 4 {
            original
        } else {
            assert_eq!(unsafe { libc::dup2(original.as_raw_fd(), 4) }, 4);
            unsafe { std::fs::File::from_raw_fd(4) }
        };
        assert_eq!(
            source.as_raw_fd(),
            4,
            "fixture source must collide with output target"
        );

        let mut output_file = tempfile::tempfile().expect("output descriptor");
        output_file.write_all(b"output").expect("output contents");
        output_file.rewind().expect("rewind output");
        let mut subtitle = tempfile::tempfile().expect("subtitle descriptor");
        subtitle.write_all(b"subtitle").expect("subtitle contents");
        subtitle.rewind().expect("rewind subtitle");

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("low-fd runtime");
        let (stdout, _) = runtime.block_on(async {
            let cache = tempfile::tempdir().expect("runtime cache");
            let mut args = child("descriptors");
            args.pop();
            let spawned = spawn(
                &std::env::current_exe().expect("test executable"),
                &args,
                SpawnOptions {
                    runtime_cache: cache.path(),
                    progress: Progress::None,
                    descriptors: Descriptors::from_files(
                        Some(&source),
                        Some(&output_file),
                        Some(&subtitle),
                        false,
                    ),
                    env: &[("PLURX_PRODUCER_CHILD_MODE", OsStr::new("descriptors"))],
                    work: crate::process_control::ChildWork::background("producer test"),
                },
            )
            .expect("spawn low-fd child");
            output(spawned).await
        });
        assert!(stdout.contains("descriptors=source|output|subtitle;fd6=closed"));
        println!("low-fd-harness=ok");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn descriptor_dup_survives_an_unlucky_low_fd() {
        let mut args = child("low-fd-harness");
        args.pop();
        let result =
            tokio::process::Command::new(std::env::current_exe().expect("test executable"))
                .args(args)
                .env("PLURX_PRODUCER_CHILD_MODE", "low-fd-harness")
                .kill_on_drop(true)
                .output()
                .await
                .expect("run isolated low-fd harness");
        assert!(
            result.status.success(),
            "low-fd harness failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("low-fd-harness=ok"));
    }
}
