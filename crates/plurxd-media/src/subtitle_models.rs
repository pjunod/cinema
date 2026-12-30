//! Model artifact types and verification against durable receipts.

use plurx_core::{
    fs_secure::FileIdentity, store::background_jobs_transcription::SubtitleModelReceipt,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs::File,
    path::{Path, PathBuf},
};

/// The most a recognizer run may produce: the CPU child's file-size limit
/// for a window and the cap on a GPU child's output pipes.
pub const RECOGNIZER_CAPTION_BYTES: usize = 256 * 1024;
/// Mesa's own bound on the shader cache of one engine.
pub const SHADER_CACHE_MAX_SIZE: &str = "128M";
/// The variables naming the shader cache. The child has no other home.
pub const SHADER_CACHE_VARIABLES: [&str; 2] = ["HOME", "XDG_CACHE_HOME"];
/// What every Vulkan run sets: no NVIDIA disk cache, and no layer that loads
/// itself into every Vulkan process.
pub const VULKAN_ENVIRONMENT: [(&str, &str); 2] = [
    ("__GL_SHADER_DISK_CACHE", "0"),
    ("VK_LOADER_LAYERS_DISABLE", "~implicit~"),
];
/// The working directory of a GPU child: one in which no file can be created.
pub const GPU_CHILD_DIRECTORY: &str = if cfg!(target_os = "linux") {
    "/proc"
} else {
    "/dev"
};
/// Names by which ggml describes a Vulkan device that is only software.
const SOFTWARE_DEVICES: [&str; 4] = ["llvmpipe", "lavapipe", "swiftshader", "softpipe"];

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CatalogModel {
    pub id: String,
    pub label: String,
    pub languages: Vec<String>,
    pub download_bytes: u64,
    pub sha256: String,
    pub url: String,
    pub source: String,
    pub license: String,
}

/// Where a verified engine's recognizer runs, as its pinned variant declares.
/// Every recognizer invocation takes its device arguments and its proof of
/// that device from here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecognizerDevice {
    Cpu,
    Metal,
    Vulkan,
}

impl RecognizerDevice {
    /// The name a node publishes for this device in its worker observation.
    pub fn name(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Metal => "metal",
            Self::Vulkan => "vulkan",
        }
    }

    pub fn arguments(self) -> &'static [&'static str] {
        match self {
            Self::Cpu => &["--no-gpu"],
            Self::Metal => &[],
            // The first device ggml lists. With no GGML_VK_VISIBLE_DEVICES in
            // the child's clean environment it lists only non-CPU devices, so
            // this is never a software rasteriser such as lavapipe.
            Self::Vulkan => &["--device", "0"],
        }
    }

    /// The variables a recognizer run adds to its otherwise empty
    /// environment. `shader_cache` is the private directory a Vulkan driver
    /// may keep compiled pipelines in; without one its cache is off.
    pub fn environment(self, shader_cache: Option<&Path>) -> Vec<(String, OsString)> {
        if self != Self::Vulkan {
            return Vec::new();
        }
        let mut variables: Vec<(String, OsString)> = VULKAN_ENVIRONMENT
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).into()))
            .collect();
        match shader_cache {
            Some(directory) => {
                for name in SHADER_CACHE_VARIABLES {
                    variables.push((name.to_owned(), directory.into()));
                }
                variables.push((
                    "MESA_SHADER_CACHE_MAX_SIZE".to_owned(),
                    SHADER_CACHE_MAX_SIZE.into(),
                ));
            }
            None => variables.push(("MESA_SHADER_CACHE_DISABLE".to_owned(), "true".into())),
        }
        variables
    }

    /// Whether the captions of a run arrive on its standard output. A CPU
    /// child writes a file under the kernel's file-size limit. A GPU driver
    /// cannot start under that limit (Mesa sizes 1 GiB memory files while it
    /// creates the device), so a GPU child has none and is read from its pipe,
    /// which the daemon caps.
    pub fn captions_on_stdout(self) -> bool {
        self != Self::Cpu
    }

    /// Arguments of a run that only needs its output file. `--no-prints` also
    /// silences the backend log a GPU run is judged by.
    pub fn quiet_arguments(self) -> &'static [&'static str] {
        match self {
            Self::Cpu => &["--no-prints"],
            Self::Metal | Self::Vulkan => &[],
        }
    }

    /// Whether a run's diagnostics show that it initialised this device.
    /// whisper.cpp at the pin exits zero after computing on the CPU when it
    /// finds no GPU or cannot start it.
    pub fn initialized(self, diagnostics: &[u8]) -> bool {
        let prefix: &[u8] = match self {
            Self::Cpu => return true,
            Self::Metal => b"MTL",
            Self::Vulkan => b"Vulkan",
        };
        // The device is named after the backend and its index, e.g. MTL0.
        fn device_index<'a>(line: &'a [u8], verb: &[u8], prefix: &[u8]) -> Option<&'a [u8]> {
            line.strip_prefix(b"whisper_backend_init_gpu: ".as_slice())
                .and_then(|line| line.strip_prefix(verb))
                .and_then(|line| line.strip_prefix(prefix))
                .and_then(|line| line.strip_suffix(b" backend".as_slice()))
                .filter(|index| !index.is_empty() && index.iter().all(u8::is_ascii_digit))
        }
        let mut used = None;
        for line in diagnostics.split(|byte| *byte == b'\n') {
            if device_index(line, b"failed to initialize ", prefix).is_some() {
                return false;
            }
            used = used.or_else(|| device_index(line, b"using ", prefix));
        }
        match used {
            Some(index) if self == Self::Vulkan => vulkan_hardware(diagnostics, index),
            used => used.is_some(),
        }
    }
}

/// Whether ggml described Vulkan device `index` as hardware. A software
/// rasteriser that is forced visible initialises like any other device, so
/// only its description tells.
fn vulkan_hardware(diagnostics: &[u8], index: &[u8]) -> bool {
    let described = [b"ggml_vulkan: ".as_slice(), index, b" = "].concat();
    let mut hardware = false;
    for line in diagnostics.split(|byte| *byte == b'\n') {
        if line.starts_with(b"ggml_vulkan: Warning: Device type is CPU") {
            return false;
        }
        let Some(description) = line.strip_prefix(described.as_slice()) else {
            continue;
        };
        let description = String::from_utf8_lossy(description).to_ascii_lowercase();
        let name = description.split(" | ").next().unwrap_or_default();
        if SOFTWARE_DEVICES.iter().any(|device| name.contains(device)) {
            return false;
        }
        hardware = true;
    }
    hardware
}

pub struct Engine {
    pub device: RecognizerDevice,
    pub handle: File,
    pub path: PathBuf,
    pub binary_sha256: String,
    pub adapter_contract: String,
    pub platform: String,
    pub identity: FileIdentity,
    pub self_test_handle: File,
    pub self_test_identity: FileIdentity,
    pub self_test_sha256: String,
}

/// The executables of one verified package that this node can run: the
/// portable CPU engine (the AVX2 build where the host has it) and at most one
/// GPU engine. Carrying a GPU engine is no proof that this node can use it.
pub struct Engines {
    pub cpu: Engine,
    pub accelerated: Option<Engine>,
    /// Why the package's GPU engine is not one this node can run.
    pub accelerated_unavailable: Option<String>,
}

pub fn identity_key(identity: FileIdentity) -> String {
    #[cfg(windows)]
    let high = identity.inode_high;
    #[cfg(not(windows))]
    let high = 0_u64;
    format!(
        "v1:{}:{}:{high}:{}:{}:{}",
        identity.device,
        identity.inode,
        identity.size,
        identity.changed_seconds,
        identity.changed_nanoseconds
    )
}

pub struct ManagedModel {
    pub handle: File,
    pub path: PathBuf,
    pub sha256: String,
    pub identity: FileIdentity,
}

/// What a model receipt binds of the packaged engine.
#[derive(Clone, Copy, Debug)]
pub struct EngineIdentity<'a> {
    pub adapter_contract: &'a str,
    pub binary_sha256: &'a str,
    pub identity: FileIdentity,
}
impl<'a> EngineIdentity<'a> {
    pub fn of(engine: &'a Engine) -> Self {
        Self {
            adapter_contract: &engine.adapter_contract,
            binary_sha256: &engine.binary_sha256,
            identity: engine.identity,
        }
    }
}

/// The one verification record for a model: the receipt published by its
/// last successful model operation on this node, in this boot, against this
/// packaged engine and these exact model bytes. Whole-file transcription
/// and both progressive speech profiles accept it; nothing else qualifies a
/// speech model.
pub fn current_receipt<'r>(
    receipts: &'r [SubtitleModelReceipt],
    node_id: &str,
    boot_id: &str,
    spec: &CatalogModel,
    engine: &EngineIdentity<'_>,
    model: FileIdentity,
) -> Option<&'r SubtitleModelReceipt> {
    receipts.iter().find(|receipt| {
        receipt.node_id == node_id
            && receipt.boot_id == boot_id
            && receipt.model_id == spec.id
            && receipt.model_sha256 == spec.sha256
            && receipt.adapter_contract == engine.adapter_contract
            && receipt.engine_sha256 == engine.binary_sha256
            && receipt.model_file_identity == identity_key(model)
            && receipt.engine_file_identity == identity_key(engine.identity)
    })
}

/// Which self-test qualifies a model. A multilingual model runs the German
/// clip translated to English, which exercises the decoder, the language
/// path and the translate task, so its receipt also covers transcription.
/// An English-only model keeps the packaged English clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelfTest {
    English,
    GermanToEnglish,
}
pub fn self_test_for(spec: &CatalogModel) -> SelfTest {
    if spec.languages.len() > 1 {
        SelfTest::GermanToEnglish
    } else {
        SelfTest::English
    }
}

/// Check the installed model against a previously accepted receipt.
/// Playback readiness also requires the current boot and engine in [`current_receipt`].
pub fn accepted_model_identity(
    node_id: &str,
    spec: &CatalogModel,
    identity: FileIdentity,
    receipt: Option<&SubtitleModelReceipt>,
) -> bool {
    receipt.is_some_and(|receipt| {
        receipt.node_id == node_id
            && receipt.model_id == spec.id
            && receipt.model_sha256 == spec.sha256
            && receipt.model_file_identity == identity_key(identity)
    })
}

#[cfg(test)]
mod recognizer_device_tests {
    use super::RecognizerDevice::{Cpu, Metal, Vulkan};
    use std::path::Path;

    // Byte-exact stderr of `small` runs on 2026-12-22: i7-8850H with Intel UHD
    // 630 and a GTX 1050 Ti (no driver in the image), repository image built
    // from 76dcf85ae4.
    macro_rules! capture {
        ($name:literal) => {
            include_bytes!(concat!(
                "../../../tests/fixtures/subtitle-engine/",
                $name,
                ".stderr"
            ))
            .as_slice()
        };
    }
    const UHD_630: &[u8] = capture!("vulkan-uhd630");

    #[test]
    fn a_vulkan_run_is_proved_only_by_a_hardware_device() {
        assert_eq!(Vulkan.name(), "vulkan");
        assert_eq!(Vulkan.arguments(), ["--device", "0"]);
        assert!(Vulkan.quiet_arguments().is_empty());
        assert!(Vulkan.initialized(UHD_630));
        assert!(Vulkan.initialized(capture!("vulkan-uhd630-warm-30s")));
        for (case, log) in [
            ("no device", capture!("vulkan-no-device")),
            ("no render group", capture!("vulkan-no-render-group")),
            ("lavapipe ignored by ggml", capture!("vulkan-lavapipe-only")),
            (
                "lavapipe forced visible",
                capture!("vulkan-lavapipe-forced"),
            ),
            (
                "NVIDIA node without a driver",
                capture!("vulkan-nvidia-node"),
            ),
            ("window file limit", capture!("vulkan-file-limit-window")),
            (
                "whole-file file limit",
                capture!("vulkan-file-limit-whole-file"),
            ),
            ("a CPU engine", capture!("cpu-avx2")),
        ] {
            assert!(!Vulkan.initialized(log), "{case}");
        }
        // No captured run reported this; the line is the pin's.
        let failed = [
            UHD_630,
            b"whisper_backend_init_gpu: failed to initialize Vulkan0 backend\n",
        ]
        .concat();
        assert!(!Vulkan.initialized(&failed));
    }

    #[test]
    fn only_a_vulkan_child_gets_variables_and_a_shader_cache() {
        let value = |variables: &[(String, std::ffi::OsString)], name: &str| {
            variables
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        };
        let cache = Path::new("/cache/engine");
        assert!(Cpu.environment(Some(cache)).is_empty());
        assert!(Metal.environment(Some(cache)).is_empty());
        let cached = Vulkan.environment(Some(cache));
        for name in ["HOME", "XDG_CACHE_HOME"] {
            assert_eq!(value(&cached, name), Some(cache.into()), "{name}");
        }
        assert_eq!(
            value(&cached, "MESA_SHADER_CACHE_MAX_SIZE"),
            Some("128M".into())
        );
        assert_eq!(value(&cached, "MESA_SHADER_CACHE_DISABLE"), None);
        let uncached = Vulkan.environment(None);
        assert_eq!(
            value(&uncached, "MESA_SHADER_CACHE_DISABLE"),
            Some("true".into())
        );
        assert_eq!(value(&uncached, "HOME"), None);
        for variables in [cached, uncached] {
            assert_eq!(
                value(&variables, "VK_LOADER_LAYERS_DISABLE"),
                Some("~implicit~".into())
            );
        }
        assert!(!Cpu.captions_on_stdout());
        assert!(Metal.captions_on_stdout() && Vulkan.captions_on_stdout());
    }

    #[test]
    fn only_the_declared_backend_counts_as_initialized() {
        assert_eq!(Cpu.arguments(), ["--no-gpu"]);
        assert!(Metal.arguments().is_empty() && Metal.quiet_arguments().is_empty());
        assert!(Cpu.initialized(b""));
        assert!(!Metal.initialized(UHD_630));
        // Byte-exact stderr of `small` runs on an M5 Max, 2026-12-22, head
        // ae1cfab1e0. In the second the CPU-only VAD context reports no GPU
        // after the recognizer's line. The third ran with no Metal device
        // (its local paths shortened).
        assert!(Metal.initialized(capture!("metal-m5max")));
        assert!(Metal.initialized(capture!("metal-m5max-vad")));
        assert!(!Metal.initialized(capture!("metal-no-device")));
        // No captured run produced these.
        for log in [
            "",
            "whisper_backend_init_gpu: using BLAS backend\n",
            "whisper_backend_init_gpu: using MTL backend\n",
            "whisper_backend_init_gpu: using MTL0 backend\n\
             whisper_backend_init_gpu: failed to initialize MTL0 backend\n",
        ] {
            assert!(!Metal.initialized(log.as_bytes()), "{log:?}");
        }
    }
}
