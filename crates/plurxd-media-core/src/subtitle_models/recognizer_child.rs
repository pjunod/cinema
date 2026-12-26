//! What one recognizer child may write, by the device its engine runs on.
//!
//! The CPU engine writes its captions to a file under `RLIMIT_FSIZE`. A GPU
//! engine cannot: its driver needs far larger memory files than any caption
//! limit. Its captions come back on the capped output pipe instead, it starts
//! in a directory nothing can be created in, it leaves no core file, and the
//! one writable path it is given is the driver's size-capped shader cache.

use super::artifacts::{Engine, RecognizerDevice, GPU_CHILD_DIRECTORY};
use std::path::{Path, PathBuf};

/// Under the daemon's runtime cache, one directory per engine digest.
pub(crate) const SHADER_CACHE: &str = "subtitle-shader-cache";

/// The private shader cache of a Vulkan engine on this node. A directory of
/// an engine that is no longer packaged is removed here. `None` runs the
/// engine with its driver cache off.
pub(crate) async fn shader_cache(runtime_cache_dir: &Path, engine: &Engine) -> Option<PathBuf> {
    if engine.device != RecognizerDevice::Vulkan {
        return None;
    }
    let root = std::path::absolute(runtime_cache_dir)
        .ok()?
        .join(SHADER_CACHE);
    match prepare(&root, &engine.binary_sha256).await {
        Ok(directory) => Some(directory),
        Err(error) => {
            tracing::debug!(%error, "running the speech engine without a shader cache");
            None
        }
    }
}

async fn prepare(root: &Path, digest: &str) -> std::io::Result<PathBuf> {
    let directory = root.join(digest);
    let mut builder = tokio::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(&directory).await?;
    let parent = plurx_core::fs_secure::SecureDirectory::open(root).await?;
    // Refuses a link put in the directory's place.
    parent.open_child_directory(digest).await?;
    let mut entries = tokio::fs::read_dir(root).await?;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|name| *name != digest) else {
            continue;
        };
        if entry.file_type().await?.is_dir() {
            crate::subtitle_source::PlaybackDirectoryRemoval::bind(&parent, name)
                .await?
                .remove()
                .await?;
        }
    }
    // The runtime cache reclaims least recently modified first.
    #[cfg(unix)]
    {
        let held = directory.clone();
        crate::subtitle_models::admitted_work::spawn_blocking(move || {
            std::fs::File::open(held)?.set_modified(std::time::SystemTime::now())
        })
        .await
        .map_err(std::io::Error::other)??;
    }
    Ok(directory)
}

/// Where the child is told to put its captions.
pub(crate) fn output_file(device: RecognizerDevice, output_base: &Path) -> &Path {
    if device.captions_on_stdout() {
        Path::new("-")
    } else {
        output_base
    }
}

/// The DRM render nodes under `directory`: what a Mesa driver opens read-write
/// to reach the GPU. A host without the directory has none.
#[cfg(any(target_os = "linux", test))]
fn render_nodes(directory: &Path) -> std::io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut nodes = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with("renderD"))
        {
            nodes.push(entry.path());
        }
    }
    nodes.sort();
    Ok(nodes)
}

/// The filesystem writes of a Vulkan child: its shader cache, the render
/// nodes, and `/dev/null`. Anonymous memory files and inherited pipes are not
/// filesystem paths and need no grant.
#[cfg(target_os = "linux")]
fn confine_vulkan_child(
    command: &mut tokio::process::Command,
    class: plurx_core::process::ChildClass,
    shader_cache: Option<&Path>,
) -> std::io::Result<()> {
    // Registered here with the launcher's class, ahead of the restriction,
    // because afterwards the child cannot open its own oom_score_adj for
    // writing. The launcher registers the same values again; that open is
    // refused with EACCES and skipped without a report.
    plurx_core::process::priority::apply(command, class);
    let nodes = render_nodes(Path::new("/dev/dri"))?;
    let mut files = vec![Path::new("/dev/null")];
    files.extend(nodes.iter().map(PathBuf::as_path));
    let directories: Vec<&Path> = shader_cache.into_iter().collect();
    plurx_core::process::confine_writes(command.as_std_mut(), &directories, &files)
}

/// Close what a GPU child could otherwise write without a file-size limit. On
/// Linux the Vulkan child's writes are confined by the kernel; where that
/// cannot be done the command must not run. `class` is the one the command
/// will be launched with.
pub(crate) fn seal_gpu_child(
    command: &mut tokio::process::Command,
    device: RecognizerDevice,
    class: plurx_core::process::ChildClass,
    shader_cache: Option<&Path>,
) -> std::io::Result<()> {
    command.current_dir(GPU_CHILD_DIRECTORY);
    // SAFETY: the hook calls setrlimit with a live stack value; it neither
    // allocates nor touches descriptors.
    #[cfg(unix)]
    unsafe {
        command.pre_exec(|| {
            let none = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::setrlimit(libc::RLIMIT_CORE, &none) == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }
    #[cfg(target_os = "linux")]
    match device {
        RecognizerDevice::Vulkan => confine_vulkan_child(command, class, shader_cache)
            .inspect_err(|error| tracing::warn!(%error, "cannot confine the GPU speech child"))?,
        // The CPU child has its file-size limit instead, and there is no
        // Metal on Linux.
        RecognizerDevice::Cpu | RecognizerDevice::Metal => {}
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (device, class, shader_cache);
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::subtitle_models::artifacts::{
        RECOGNIZER_CAPTION_BYTES, SHADER_CACHE_MAX_SIZE, SHADER_CACHE_VARIABLES, VULKAN_ENVIRONMENT,
    };

    fn engine(device: RecognizerDevice, sha: &str) -> Engine {
        let file = || std::fs::File::open("/dev/null").expect("handle");
        let identity = plurx_core::fs_secure::local_file_identity(&file()).expect("identity");
        Engine {
            device,
            handle: file(),
            path: PathBuf::new(),
            binary_sha256: sha.into(),
            adapter_contract: "contract".into(),
            platform: "test".into(),
            identity,
            self_test_handle: file(),
            self_test_identity: identity,
            self_test_sha256: "fixture".into(),
        }
    }

    #[tokio::test]
    async fn the_shader_cache_is_private_and_holds_only_the_packaged_engine() {
        use std::os::unix::fs::PermissionsExt;
        let runtime = crate::test_tempdir().expect("runtime cache");
        let root = runtime.path().join(SHADER_CACHE);
        let old = shader_cache(runtime.path(), &engine(RecognizerDevice::Vulkan, "old"))
            .await
            .expect("first engine");
        std::fs::write(old.join("entry"), b"pipeline").expect("cached");
        let new = shader_cache(runtime.path(), &engine(RecognizerDevice::Vulkan, "new"))
            .await
            .expect("upgraded engine");
        assert_eq!(new, root.join("new"));
        assert!(!old.exists(), "the replaced engine's cache is removed");
        assert_eq!(
            std::fs::metadata(&new).expect("cache").permissions().mode() & 0o777,
            0o700
        );
        for device in [RecognizerDevice::Cpu, RecognizerDevice::Metal] {
            assert_eq!(
                shader_cache(runtime.path(), &engine(device, "other")).await,
                None
            );
        }
        assert!(new.exists());
    }

    #[tokio::test]
    async fn a_sealed_child_starts_where_it_can_create_nothing() {
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args([
            "-c",
            // Not `:`, a special built-in: a POSIX shell such as dash exits
            // when a redirection on one fails.
            "pwd -P; ulimit -c; true 2>/dev/null >created || echo refused",
        ]);
        seal_gpu_child(
            &mut command,
            RecognizerDevice::Metal,
            plurx_core::process::ChildClass::Background,
            None,
        )
        .expect("sealed");
        let output = command.output().await.expect("child");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!("{GPU_CHILD_DIRECTORY}\n0\nrefused\n")
        );
    }

    #[test]
    fn only_render_nodes_are_granted_from_the_dri_directory() {
        let dri = crate::test_tempdir().expect("dri");
        for name in ["card0", "renderD129", "renderD128", "by-path"] {
            std::fs::write(dri.path().join(name), b"").expect("node");
        }
        assert_eq!(
            render_nodes(dri.path()).expect("nodes"),
            [dri.path().join("renderD128"), dri.path().join("renderD129")]
        );
        assert_eq!(
            render_nodes(&dri.path().join("missing")).expect("no GPU"),
            Vec::<PathBuf>::new()
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[ignore = "requires Landlock ABI3; run explicitly with --ignored"]
    async fn a_sealed_vulkan_child_writes_its_shader_cache_and_nothing_else() {
        let root = crate::test_tempdir().expect("root");
        let cache = root.path().join("cache");
        std::fs::create_dir(&cache).expect("cache");
        let outside = root.path().join("outside");
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args([
            "-c",
            "echo a > \"$C/pipeline\" && echo cached\n\
             true 2>/dev/null > \"$O\" || echo refused\n\
             /bin/cat /proc/self/oom_score_adj",
        ]);
        let work = plurx_core::process::ChildWork::background("sealed child test");
        seal_gpu_child(
            &mut command,
            RecognizerDevice::Vulkan,
            work.class,
            Some(&cache),
        )
        .expect("sealed");
        let output = plurx_core::process::bounded::output_command_bundle_env(
            &mut command,
            std::time::Duration::from_secs(30),
            4096,
            work,
            &[
                ("C".into(), cache.into()),
                ("O".into(), outside.clone().into()),
            ],
        )
        .await
        .expect("child");
        let report = String::from_utf8_lossy(&output.stdout);
        let lines: Vec<&str> = report.lines().collect();
        assert_eq!(lines[..2], ["cached", "refused"]);
        // The priority the launcher would have applied still was.
        assert!(lines[2].parse::<i32>().expect("score") >= 800, "{report}");
        assert!(!outside.exists());
    }

    /// The packaging self-test runs engines with the daemon's limits and
    /// environment, without the write allow-list; its copy of that part of the
    /// child contract is this text.
    #[test]
    fn the_packaging_self_test_uses_the_daemons_child_contract() {
        let script = include_str!("../../../../scripts/subtitle-engine-self-test");
        assert_eq!(
            RECOGNIZER_CAPTION_BYTES,
            plurx_core::store::MAX_DOWNLOADED_SUBTITLE_BYTES
        );
        let variables: String = VULKAN_ENVIRONMENT
            .iter()
            .map(|(name, value)| format!("    \"{name}\": \"{value}\",\n"))
            .collect();
        let cache: Vec<String> = SHADER_CACHE_VARIABLES
            .iter()
            .map(|name| format!("\"{name}\""))
            .collect();
        let directory = "\"/proc\" if sys.platform.startswith(\"linux\") else \"/dev\"";
        let contract = format!(
            "CAPTION_BYTES = {RECOGNIZER_CAPTION_BYTES}\n\
             SHADER_CACHE_MAX_SIZE = \"{SHADER_CACHE_MAX_SIZE}\"\n\
             SHADER_CACHE_VARIABLES = [{}]\n\
             VULKAN_ENVIRONMENT = {{\n{variables}}}\n\
             GPU_CHILD_DIRECTORY = {directory}\n",
            cache.join(", ")
        );
        assert!(script.contains(&contract), "expected:\n{contract}");
    }
}
