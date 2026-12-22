//! Configured media tools shared by the probes and delivery paths.

/// ffmpeg binary, overridable via `PLURX_FFMPEG` (jellyfin-ffmpeg / pinned path).
pub fn ffmpeg_bin() -> String {
    plurx_core::process::media_tool_bin("ffmpeg", std::env::var("PLURX_FFMPEG").ok())
}

/// ffprobe binary, overridable via `PLURX_FFPROBE` (jellyfin-ffmpeg / pinned).
pub fn ffprobe_bin() -> String {
    plurx_core::process::media_tool_bin("ffprobe", std::env::var("PLURX_FFPROBE").ok())
}

/// Give libraries loaded by FFmpeg a cache owned by plurxd.
pub fn configure_ffmpeg_runtime(
    command: &mut tokio::process::Command,
    runtime_cache: &std::path::Path,
) {
    let driver_cache = runtime_cache.join("gpu-cache");
    command.env("XDG_CACHE_HOME", &driver_cache);
    // CUDA's driver JIT cache does not follow XDG_CACHE_HOME. In a service
    // with HOME=/, its default is unwritable and every process recompiles.
    command.env("CUDA_CACHE_PATH", &driver_cache);
    command.env("CUDA_CACHE_MAXSIZE", "134217728");
    command.env("MESA_SHADER_CACHE_MAX_SIZE", "128M");
    // Driver writes happen below FFmpeg's output API and cannot participate
    // in producer admission. Keep those unmanaged disk writers off; existing
    // disposable GPU artifacts remain eligible for the shared LRU.
    command.env("CUDA_CACHE_DISABLE", "1");
    command.env("MESA_SHADER_CACHE_DISABLE", "true");
    command.env("AV_LOG_FORCE_NOCOLOR", "1");
}
