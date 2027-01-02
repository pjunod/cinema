//! The ffmpeg binaries and what this particular build can do.
//!
//! Every delivery path shells out to the same two binaries, and two of them
//! (the progressive remux and the HLS sessions) need the same answer to the
//! same question: does this build understand the input-pacing flags? Probing
//! it in one place, once per process, is what keeps the answer consistent —
//! and keeps a stream from failing to start because one path guessed.

#[cfg(target_os = "linux")]
pub(crate) mod linux_dolby;
#[cfg(unix)]
pub(crate) mod output_pipe;

use std::sync::Arc;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use plurx_core::domain::MediaFile;
use plurx_core::transcode::{EffectiveRateControl, Encoder, OutputGrade, Pipeline};

/// Resolve a held Windows source handle to the path handed to stock ffmpeg.
/// The caller retains the handle until the child has opened the path.
#[cfg(windows)]
pub fn windows_source_path(source: &std::fs::File) -> Result<std::path::PathBuf, String> {
    plurx_core::fs_secure::std_file_path(source)
        .map_err(|error| format!("resolving held Windows source path: {error}"))
}

/// Close D2's pathname handoff as far as stock ffmpeg permits: immediately
/// before spawn, reopen without following reparse points and require the
/// complete FileIdInfo identity to match the handle retained by plurxd.
#[cfg(windows)]
pub fn verify_windows_source_path(
    source: &std::fs::File,
    path: &std::path::Path,
) -> Result<(), String> {
    let held = plurx_core::media_io::identity_in_place(source)
        .map_err(|error| format!("stating held Windows source: {error}"))?;
    let reopened = plurx_core::fs_secure::open_read_nofollow_blocking(path)
        .map_err(|error| format!("reopening Windows source without reparse traversal: {error}"))?;
    let current = plurx_core::media_io::identity_in_place(&reopened)
        .map_err(|error| format!("stating reopened Windows source: {error}"))?;
    if held != current {
        return Err("Windows source changed before ffmpeg spawn".to_owned());
    }
    Ok(())
}

pub use plurxd_media::ffmpeg_process::{bound_ffprobe_bin, DoviPixelProof, PacingCaps};
use plurxd_media::ffmpeg_process::{
    burst_probe_args, classify_burst, declares_bsf, declares_filter_option, dovi_pixel_probe_args,
    dovi_pixel_probe_graph, dovi_reshape_probe_args, fold_packet_probe_pipe,
    hardware_main10_probe_args, held_probe_outcome, hevc_main10_decode_probe_args,
    main10_probe_backoff, merged_output, parse_pacing_caps, read_bounded_with_limit,
    read_packet_probe_pipe, resolve_executable_path, BoundedCommandOutcome,
    HARDWARE_ENCODE_PROOF_RASTER,
};
pub use plurxd_media::ffmpeg_process::{
    classify_diagnostic, dovi_pixel_probe_frames, dovi_pixel_verdict, drain_diagnostics,
    encoder_executable_path, is_informational_diagnostic, killed_externally, BoundedOutput,
    CommandOutput, HeldPacketProbeError, HeldProbeError,
};
pub use plurxd_media::ffprobe_compare::{
    compare_probe_documents, note_reporter_drift_admission, reporter_drift_admissions,
    reporter_drift_prometheus,
};
pub use plurxd_media::media_tools::{ffmpeg_bin, ffprobe_bin};

/// Pass held source/sidecar capabilities into reserved child FDs. Duplicate
/// every original before assigning any target: an original may itself be
/// fd 3 or fd 5. The post-fork closure performs only descriptor syscalls.
pub(crate) fn inherit_file_descriptors(
    command: &mut tokio::process::Command,
    files: &[(&std::fs::File, i32)],
) {
    inherit_file_descriptors_with_cwd(command, files, None);
}

/// Install inherited descriptors and optionally make one directory descriptor
/// the child's working directory. Keeping both operations in this one
/// post-fork hook preserves the dup-all-before-dup2 ordering when a held file
/// happens to occupy one of the reserved target numbers.
pub(crate) fn inherit_file_descriptors_with_cwd(
    command: &mut tokio::process::Command,
    files: &[(&std::fs::File, i32)],
    cwd_target: Option<i32>,
) {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let descriptors = files
            .iter()
            .map(|(file, target)| (file.as_raw_fd(), *target))
            .collect::<Vec<_>>();
        inherit_raw_file_descriptors_with_cwd(command, &descriptors, cwd_target);
    }
    #[cfg(not(unix))]
    let _ = (command, files, cwd_target);
}

#[cfg(unix)]
pub(crate) fn inherit_raw_file_descriptors_with_cwd(
    command: &mut tokio::process::Command,
    descriptors: &[(std::os::fd::RawFd, i32)],
    cwd_target: Option<i32>,
) {
    crate::producer_spawn::Descriptors::install_legacy(command, descriptors, cwd_target);
}

/// A file-producing child with no captured stdout and one bounded stderr
/// reader. Cancellation transfers the exact child to a reap owner, never a
/// detached diagnostic reader. Used by whole-track burn extraction.
pub struct BoundedDiagnosticChild {
    source_input: Option<crate::source_input::SourceInput>,
    child: Option<tokio::process::Child>,
    child_job: Option<crate::process_control::ChildJob>,
    stdout: Option<tokio::process::ChildStdout>,
    stderr: Option<tokio::process::ChildStderr>,
    /// The spawning task's original-work keeper, if it scoped one. A drop
    /// hands the child to a detached reaper, which does not inherit task
    /// locals, so the keeper travels with it: whatever the keeper holds (an
    /// admitted CPU thread) is released only once the child is reaped, and a
    /// failed reap is reported to it. The release follows the leader's reap
    /// alone, unlike `bounded::OwnedChild`, which reports `CollectorDropped`
    /// because it may own a process group: ffmpeg here is one process with no
    /// group of its own, so the leader's reap is the whole of its work.
    keeper: Option<std::sync::Arc<dyn plurx_core::process::bounded::OriginalWorkKeeper>>,
    #[cfg(test)]
    reaped: Option<tokio::sync::oneshot::Sender<()>>,
}

impl BoundedDiagnosticChild {
    pub fn spawn(
        command: &mut tokio::process::Command,
        work: crate::process_control::ChildWork,
    ) -> std::io::Result<Self> {
        command
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let (mut child, child_job) = crate::process_control::spawn_job_owned(command, work)?;
        let stderr = child.stderr.take();
        Ok(Self {
            source_input: None,
            child: Some(child),
            child_job: Some(child_job),
            stdout: None,
            stderr,
            keeper: plurx_core::process::bounded::original_keeper(),
            #[cfg(test)]
            reaped: None,
        })
    }

    /// Spawn a child whose media output is owned by the daemon. The caller
    /// must consume it with [`Self::output_to_bounded_file`]; no subprocess
    /// ever receives a cache pathname it can grow past the enforced bound.
    pub fn spawn_piped_output(
        command: &mut tokio::process::Command,
        work: crate::process_control::ChildWork,
    ) -> std::io::Result<Self> {
        command
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let (mut child, child_job) = crate::process_control::spawn_job_owned(command, work)?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        Ok(Self {
            source_input: None,
            child: Some(child),
            child_job: Some(child_job),
            stdout,
            stderr,
            keeper: plurx_core::process::bounded::original_keeper(),
            #[cfg(test)]
            reaped: None,
        })
    }

    pub(crate) fn with_source_input(
        mut self,
        input: Option<crate::source_input::SourceInput>,
    ) -> Self {
        self.source_input = input;
        self
    }
    pub(crate) async fn output_bytes_cancellable(
        mut self,
        max: usize,
        cancelled: &tokio_util::sync::CancellationToken,
    ) -> std::io::Result<(std::process::ExitStatus, Vec<u8>, String)> {
        use tokio::io::AsyncReadExt;
        let mut stdout = self
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("extractor stdout missing"))?;
        let stderr = self
            .stderr
            .take()
            .ok_or_else(|| std::io::Error::other("extractor stderr missing"))?;
        let child = self.child.as_mut().expect("owned extraction child");
        let read = async {
            let mut kept = Vec::new();
            let mut buffer = vec![0; 8192];
            loop {
                let count = stdout.read(&mut buffer).await?;
                if count == 0 {
                    break;
                }
                let keep = count.min(max.saturating_sub(kept.len()));
                kept.extend_from_slice(&buffer[..keep]);
            }
            Ok::<_, std::io::Error>(kept)
        };
        let wait = async {
            tokio::select! {biased;
                ()=cancelled.cancelled()=>{let _=child.start_kill();child.wait().await},
                status=child.wait()=>status,
            }
        };
        let (status, bytes, diagnostics) = tokio::join!(wait, read, drain_diagnostics(stderr));
        let status = status?;
        self.child.take();
        if let Some(input) = self.source_input.take() {
            input.close_and_wait().await?;
        }
        self.child_job.take();
        Ok((status, bytes?, diagnostics))
    }
    pub async fn output(self) -> std::io::Result<(std::process::ExitStatus, String)> {
        self.output_cancellable(&plurx_core::process::bounded::cancellation().unwrap_or_default())
            .await
    }

    /// Cooperative cancellation joins the child before releasing its caller's
    /// resource permits. Dropping the entire task still retains the reap owner.
    pub async fn output_cancellable(
        mut self,
        cancelled: &tokio_util::sync::CancellationToken,
    ) -> std::io::Result<(std::process::ExitStatus, String)> {
        let stderr = self
            .stderr
            .take()
            .ok_or_else(|| std::io::Error::other("extractor stderr was not piped"))?;
        let child = self.child.as_mut().expect("owned extraction child");
        let wait = async {
            tokio::select! {
                biased;
                _ = cancelled.cancelled() => {
                    let _ = child.start_kill();
                    child.wait().await
                }
                status = child.wait() => status,
            }
        };
        let (status, diagnostics) = tokio::join!(wait, drain_diagnostics(stderr));
        let status = status?;
        self.child.take(); // Successful wait, including nonzero exit, proves reap.
        if let Some(input) = self.source_input.take() {
            input.close_and_wait().await?;
        }
        self.child_job.take();
        #[cfg(test)]
        if let Some(reaped) = self.reaped.take() {
            let _ = reaped.send(());
        }
        Ok((status, diagnostics))
    }

    /// Copy stdout into a newly-created file and stop the exact producer as
    /// soon as it attempts to exceed `max_bytes`. At most `max_bytes` reach
    /// disk; stderr is drained concurrently and the child is reaped before an
    /// error is returned.
    pub async fn output_to_bounded_file(
        self,
        path: &std::path::Path,
        max_bytes: u64,
    ) -> std::io::Result<(std::process::ExitStatus, String)> {
        self.output_to_bounded_file_cancellable(
            path,
            max_bytes,
            &plurx_core::process::bounded::cancellation().unwrap_or_default(),
        )
        .await
    }

    pub async fn output_to_bounded_file_cancellable(
        mut self,
        path: &std::path::Path,
        max_bytes: u64,
        cancelled: &tokio_util::sync::CancellationToken,
    ) -> std::io::Result<(std::process::ExitStatus, String)> {
        let mut stdout = self
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("extractor stdout was not piped"))?;
        let stderr = self
            .stderr
            .take()
            .ok_or_else(|| std::io::Error::other("extractor stderr was not piped"))?;
        let child = self.child.as_mut().expect("owned extraction child");
        let copy = async {
            let result = async {
                let mut output = tokio::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)
                    .await?;
                let mut total = 0_u64;
                // This buffer lives across awaits. Inline storage propagates
                // through extractor/timeout/select future states; their debug
                // poll frames exceeded the worker stack during window warming.
                // Keep the same bounded chunk owned by the IO future on heap.
                let mut buffer = vec![0_u8; 64 * 1024].into_boxed_slice();
                let exceeded = loop {
                    let read = tokio::select! {
                        biased;
                        _ = cancelled.cancelled() => return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "analysis cancelled")),
                        result = stdout.read(&mut buffer) => result?,
                    };
                    if read == 0 {
                        break false;
                    }
                    let remaining = max_bytes.saturating_sub(total);
                    let accepted = usize::try_from(remaining.min(read as u64)).unwrap_or(read);
                    if accepted > 0 {
                        output.write_all(&buffer[..accepted]).await?;
                        total += accepted as u64;
                    }
                    if accepted < read {
                        break true;
                    }
                };
                output.flush().await?;
                Ok::<_, std::io::Error>(exceeded)
            }
            .await;

            // A failed daemon write is just as terminal as an exceeded cap.
            // Stop the exact writer before joining its diagnostic pipe, or an
            // encoder blocked on stdout could keep this error path alive.
            if !matches!(&result, Ok(false)) {
                let _ = child.start_kill();
            }
            result
        };
        let (copy_result, diagnostics) = tokio::join!(copy, drain_diagnostics(stderr));
        let status = self
            .child
            .as_mut()
            .expect("owned extraction child")
            .wait()
            .await?;
        self.child.take();
        if let Some(input) = self.source_input.take() {
            input.close_and_wait().await?;
        }
        self.child_job.take();
        #[cfg(test)]
        if let Some(reaped) = self.reaped.take() {
            let _ = reaped.send(());
        }
        let exceeded = copy_result?;
        if exceeded {
            return Err(std::io::Error::other(format!(
                "extractor output exceeded its disk bound of {max_bytes} bytes"
            )));
        }
        Ok((status, diagnostics))
    }
}

impl Drop for BoundedDiagnosticChild {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let child_job = self.child_job.take();
        let source_input = self.source_input.take();
        let keeper = self.keeper.take();
        let _ = child.start_kill();
        #[cfg(test)]
        let reaped = self.reaped.take();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            // Off a runtime (shutdown) nothing can wait for the child: it was
            // signalled above, and the keeper is told its work outlived us.
            if let Some(keeper) = &keeper {
                keeper.retain_uncertainty(
                    plurx_core::process::bounded::OriginalWorkUncertainty::RuntimeUnavailable,
                );
            }
            if let Some(input) = source_input {
                input.cleanup_pending();
            }
            drop(child_job);
            return;
        };
        runtime.spawn(async move {
            let _child_job = child_job;
            let result = child.wait().await;
            if result.is_err() {
                if let Some(keeper) = &keeper {
                    keeper.retain_uncertainty(
                        plurx_core::process::bounded::OriginalWorkUncertainty::LeaderReapFailed,
                    );
                }
            }
            if let Some(input) = source_input {
                if result.is_ok() {
                    let _ = input.close_and_wait().await;
                } else {
                    input.cleanup_pending();
                }
            }
            if let Err(ref error) = result {
                tracing::warn!(%error, "reaping cancelled burn-track extraction failed");
            }
            #[cfg(test)]
            if result.is_ok() {
                if let Some(reaped) = reaped {
                    let _ = reaped.send(());
                }
            }
        });
    }
}

#[derive(Clone, Debug)]
pub struct EncodedExecutable {
    pub path: std::path::PathBuf,
    pub digest: String,
    object_version: String,
    linux_binding: Option<plurx_core::transcode::LinuxDolbyExecutionBinding>,
}

/// One tool path's retained attestation. Its async lock is held across the
/// currency check and the hash, so one path hashes at most once at a time
/// while other paths proceed.
type ExecutableCaptureCell = std::sync::Arc<tokio::sync::Mutex<Option<EncodedExecutable>>>;

#[derive(Default)]
struct ExecutableCaptureCache {
    /// Cells in least-recently-used order. This lock is only taken to find,
    /// add or drop a cell, never across a stat or a hash: capturing one tool
    /// must not make a viewer's start wait on another tool's hash.
    slots: std::sync::Mutex<Vec<(std::path::PathBuf, ExecutableCaptureCell)>>,
    #[cfg(test)]
    hashes: std::sync::atomic::AtomicU64,
}

impl ExecutableCaptureCache {
    fn slots(&self) -> std::sync::MutexGuard<'_, Vec<(std::path::PathBuf, ExecutableCaptureCell)>> {
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The path's cell, now the most recently used, made if absent. Nothing
    /// is evicted here: a capture that fails must not cost another tool its
    /// attestation, so the list is trimmed only once a capture has finished.
    fn cell(&self, path: &std::path::Path) -> ExecutableCaptureCell {
        let mut slots = self.slots();
        let cell = match slots.iter().position(|(slot, _)| slot == path) {
            Some(index) => slots.remove(index).1,
            None => ExecutableCaptureCell::default(),
        };
        slots.push((path.to_owned(), cell.clone()));
        cell
    }

    /// Bring the list back to its slots. The oldest cell holding no
    /// attestation goes first (a failed or abandoned capture), then the
    /// least recently used idle one, and a cell in use only when nothing else
    /// is left; a capture holding an evicted cell finishes on it and its
    /// result is simply not retained. `keep` is the caller's own cell.
    fn trim(&self, keep: Option<&ExecutableCaptureCell>) {
        let mut slots = self.slots();
        while slots.len() > EXECUTABLE_CAPTURE_SLOTS {
            let other = |cell: &ExecutableCaptureCell| {
                keep.is_none_or(|keep| !std::sync::Arc::ptr_eq(cell, keep))
            };
            let victim = slots
                .iter()
                .position(|(_, cell)| {
                    other(cell) && cell.try_lock().is_ok_and(|retained| retained.is_none())
                })
                .or_else(|| {
                    slots
                        .iter()
                        .position(|(_, cell)| other(cell) && cell.try_lock().is_ok())
                })
                .or_else(|| slots.iter().position(|(_, cell)| other(cell)));
            match victim {
                Some(index) => drop(slots.remove(index)),
                None => break,
            }
        }
    }

    #[cfg(test)]
    fn hashes(&self) -> u64 {
        self.hashes.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    fn paths(&self) -> Vec<std::path::PathBuf> {
        self.slots().iter().map(|(path, _)| path.clone()).collect()
    }
}

/// Retained attestations, one per media tool path. A VOD start captures the
/// held-source reporter and then the encoder; with a single slot each capture
/// evicted the other, so every start re-hashed both binaries.
/// Eviction is least recently used: evicting by first capture threw out the
/// encoder, the tool every start uses, as soon as more tools than slots had
/// been captured, and the next start re-hashed it inside its budget.
const EXECUTABLE_CAPTURE_SLOTS: usize = 8;

// Concurrent captures of one tool share its hash; every reuse still checks the
// exact object identity that the production launch and publication fences
// require. Captures of different tools do not wait on each other.
static EXECUTABLE_CAPTURE_CACHE: std::sync::OnceLock<ExecutableCaptureCache> =
    std::sync::OnceLock::new();

impl EncodedExecutable {
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive consumers are Linux-only; preserve this requested-capacity projection and portable metadata API for other platform callers."
        )
    )]
    pub(crate) fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = self
            .path
            .capacity()
            .checked_add(self.digest.capacity())?
            .checked_add(self.object_version.capacity())?;
        if let Some(binding) = &self.linux_binding {
            bytes = bytes.checked_add(binding.requested_heap_bytes()?)?;
        }
        Some(bytes)
    }

    /// Convert cached executable metadata into a finite-VOD planning value.
    /// This does not open or attest the path; the prearmed source cell later
    /// verifies the exact held file against this identity and digest.
    #[cfg(unix)]
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "The native finite software preparation consumer is Linux-only; preserve cached identity validation as a portable Unix planning projection and its fixtures."
        )
    )]
    pub(crate) fn finite_software_plan(
        &self,
    ) -> Result<plurx_core::adaptive_resources::runtime::finite_vod::SoftwareAvcExecutable, String>
    {
        let identity =
            plurx_core::source_identity::SourceIdentity::parse_fields(&self.object_version)
                .ok_or("invalid cached executable object version")?;
        plurx_core::adaptive_resources::runtime::finite_vod::SoftwareAvcExecutable::new(
            self.path.clone(),
            identity,
            &self.digest,
        )
        .map_err(|error| error.to_string())
    }

    /// Capture only the loader path needed by the selected software binary.
    /// The finite child starts from an empty environment, so callers must add
    /// this bounded planning value explicitly instead of inheriting process
    /// state at spawn time.
    #[cfg(target_os = "linux")]
    pub(crate) fn finite_software_loader_env(&self) -> std::io::Result<Vec<(String, String)>> {
        if !self.path.is_absolute() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "selected FFmpeg path is not absolute",
            ));
        }
        finite_loader_environment(std::env::var_os("LD_LIBRARY_PATH"))
    }

    /// A selected Mac graph belongs to the implementation frozen in its plan.
    /// Ordinary plans retain their existing executable-selection behavior.
    pub(crate) fn matches_macos_plan(
        &self,
        plan: &plurx_core::transcode::ResolvedTranscode,
    ) -> bool {
        plan.captured_processing_ffmpeg_sha256()
            .is_none_or(|digest| digest == self.digest)
    }

    pub(crate) async fn capture_program(program: &str) -> Result<Self, String> {
        // PATH metadata and canonicalization can block on remote/cold storage.
        // Resolve away from runtime workers so callers can enforce their own
        // capture deadline; this read-only task owns no subprocess or media.
        let program = program.to_owned();
        let path = tokio::task::spawn_blocking(move || resolve_executable_path(&program))
            .await
            .map_err(|error| format!("executable resolution task failed: {error}"))?
            .ok_or("cannot resolve the producer executable")?;
        Self::capture_at(path).await
    }
    pub async fn capture() -> Result<Self, String> {
        Self::capture_program(&ffmpeg_bin()).await
    }

    pub(crate) async fn capture_at(path: std::path::PathBuf) -> Result<Self, String> {
        Self::capture_at_with_cache(path, EXECUTABLE_CAPTURE_CACHE.get_or_init(Default::default))
            .await
    }

    async fn capture_at_with_cache(
        path: std::path::PathBuf,
        cache: &ExecutableCaptureCache,
    ) -> Result<Self, String> {
        let cell = cache.cell(&path);
        let mut retained = cell.lock().await;
        if let Some(captured) = retained.as_ref() {
            let objects = vec![captured.attestation_object()].into();
            if engine_objects_are_current_batch(None, objects).await.0 {
                return Ok(captured.clone());
            }
        }
        let (digest, object_version) = match hash_engine_object(&path).await {
            Ok(hashed) => hashed,
            Err(error) => {
                // A missing or replaced tool cannot reuse its old attestation.
                // The empty cell stays, so callers queued on it still share
                // one hash, and is the first to go when the list is trimmed.
                *retained = None;
                drop(retained);
                cache.trim(None);
                return Err(error);
            }
        };
        let captured = Self {
            path,
            digest: hex::encode(digest),
            object_version,
            linux_binding: None,
        };
        #[cfg(test)]
        cache
            .hashes
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *retained = Some(captured.clone());
        cache.trim(Some(&cell));
        Ok(captured)
    }

    /// Validate this captured canonical launch object; do not follow the
    /// configured alias and silently substitute another executable here.
    pub(crate) async fn is_current(&self) -> bool {
        engine_objects_are_current_batch_with_linux(
            None,
            vec![self.attestation_object()].into(),
            self.linux_binding.clone(),
        )
        .await
        .0
    }

    pub(crate) fn bind_linux_plan(
        self,
        plan: &plurx_core::transcode::ResolvedTranscode,
    ) -> Result<Self, String> {
        let policy = plan.options().strict_dolby.as_ref();
        if policy.is_none_or(|policy| policy.linux_identity().is_none()) {
            return Ok(self);
        }
        let binding = policy
            .and_then(|policy| policy.linux_execution_binding())
            .cloned()
            .ok_or(
                "strict_dolby_implementation_changed: Linux plan has no retained execution binding",
            )?;
        self.bind_linux_execution(binding)
    }

    fn bind_linux_execution(
        mut self,
        binding: plurx_core::transcode::LinuxDolbyExecutionBinding,
    ) -> Result<Self, String> {
        let producer = binding
            .objects()
            .iter()
            .find(|object| {
                object.kind == plurx_core::transcode::LinuxExecutionObjectKind::ProducerExecutable
            })
            .ok_or("strict_dolby_implementation_changed: no retained producer object")?;
        if producer.path != self.path
            || producer.version.as_deref() != Some(self.object_version.as_str())
        {
            return Err("strict_dolby_implementation_changed: producer loader origin differs from the observed implementation".to_owned());
        }
        self.linux_binding = Some(binding);
        Ok(self)
    }

    /// Finite preparation retains an already-bound Linux execution object.
    /// Ordinary capture keeps its incumbent behavior; no active strict plan
    /// reopens the configured pathname to acquire a newer package implicitly.
    pub(crate) async fn capture_for_preparation(retained: &Self) -> Result<Self, String> {
        if retained.linux_binding.is_some() {
            Ok(retained.clone())
        } else {
            Self::capture().await
        }
    }

    pub(crate) fn processing_child_env(&self) -> Vec<(&str, &std::ffi::OsStr)> {
        self.linux_binding
            .iter()
            .flat_map(|binding| binding.child_env())
            .map(|(key, value)| (key.as_str(), std::ffi::OsStr::new(value)))
            .collect()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn validate_source_clock_reporter(
        &self,
        path: &std::path::Path,
        digest: &str,
    ) -> Result<Option<plurx_core::transcode::LinuxSourceClockAssociation>, String> {
        use plurx_core::transcode::LinuxExecutionObjectKind;
        let Some(binding) = self.linux_binding.as_ref() else {
            return Ok(None);
        };
        let association = binding
            .source_clock()
            .ok_or("strict_dolby_clock_provenance_missing")?;
        let matches = binding.objects().iter().any(|object| {
            object.path == path
                && match object.kind {
                    LinuxExecutionObjectKind::NativeReporterExecutable => {
                        digest == association.native_reporter_digest()
                    }
                    LinuxExecutionObjectKind::SealedParserExecutable => {
                        digest == association.sealed_parser_digest()
                    }
                    _ => false,
                }
        });
        if !matches {
            return Err("strict_dolby_clock_reporter_implementation_mismatch".to_owned());
        }
        Ok(Some(association.clone()))
    }

    /// The `(path, version)` pair this executable attests.
    ///
    /// Callers fold this into the engine's blocking batch instead of
    /// statting it inline. The check is paid before every producer launch
    /// and before every segment is published, so an inline `metadata` on a
    /// cold page cache or a network mount would block a runtime worker that
    /// is also pumping media bodies — the exact stall the batch exists to
    /// remove.
    pub fn attestation_object(&self) -> (std::path::PathBuf, String) {
        (
            self.path.clone(),
            pinned_engine_object_version(&self.object_version, &self.digest),
        )
    }
}

#[cfg(target_os = "linux")]
fn finite_loader_environment(
    value: Option<std::ffi::OsString>,
) -> std::io::Result<Vec<(String, String)>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let value = value.into_string().map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "LD_LIBRARY_PATH is not valid UTF-8",
        )
    })?;
    if value.len() > 4096 || value.contains('\0') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "LD_LIBRARY_PATH exceeds its bound",
        ));
    }
    Ok(vec![("LD_LIBRARY_PATH".to_owned(), value)])
}

/// The executable and first line it reports from `-version`.
pub async fn ffmpeg_build() -> String {
    let bin = ffmpeg_bin();
    let version = probe_ffmpeg(&["-version"])
        .await
        .ok()
        .and_then(|text| {
            text.lines()
                .find(|line| !line.trim().is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "version unavailable".to_owned());
    format!("{bin} ({version})")
}

/// Keep the private completed output linked until its held-descriptor probe
/// finishes. Some bind filesystems cannot reopen an unlinked file through
/// /proc/self/fd even while the original descriptor remains valid.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn stage_completed_probe_file(
    bytes: &[u8],
    cache: &std::path::Path,
) -> std::io::Result<tempfile::NamedTempFile> {
    use std::io::{Seek, SeekFrom, Write};
    let mut held = tempfile::NamedTempFile::new_in(cache)?;
    held.write_all(bytes)?;
    held.seek(SeekFrom::Start(0))?;
    Ok(held)
}

/// Probe the exact source capability retained by a recipe preparer. Comparing
/// this document with the scanner's document prevents a same-size,
/// same-second pathname replacement from pairing fresh bytes with stale
/// geometry, tracks, cadence, or color facts.
///
/// `work` is the caller's: a session start that is waiting on this probe
/// passes a realtime class, since the probe runs under a five-second bound
/// whose miss the viewer sees as a refusal.
#[cfg(any(test, feature = "test-support"))]
pub async fn held_source_probe_json(
    source: &std::fs::File,
    work: crate::process_control::ChildWork,
) -> Result<String, String> {
    let reporter = EncodedExecutable::capture_program(&ffprobe_bin()).await?;
    held_source_probe_json_bound(source, work, &reporter).await
}

/// The legacy held probe keeps its established bounded child owner but launches
/// the exact reporter captured before this query, rather than resolving an alias.
pub(crate) async fn held_source_probe_json_bound(
    source: &std::fs::File,
    work: crate::process_control::ChildWork,
    reporter: &EncodedExecutable,
) -> Result<String, String> {
    held_probe_json_bound(source, work, reporter, true).await
}

/// The descriptor is already materialized output, never original media.
/// Ambient original-read scopes must not charge a second source owner for it.
#[cfg(target_os = "linux")]
pub(crate) async fn held_artifact_probe_json_bound(
    source: &std::fs::File,
    work: crate::process_control::ChildWork,
    reporter: &EncodedExecutable,
) -> Result<String, String> {
    held_probe_json_bound(source, work, reporter, false).await
}

async fn held_probe_json_bound(
    source: &std::fs::File,
    work: crate::process_control::ChildWork,
    reporter: &EncodedExecutable,
    original: bool,
) -> Result<String, String> {
    if !reporter.is_current().await {
        return Err("held clock reporter changed before query".into());
    }
    let input = if original {
        crate::source_input::SourceInput::open_current_held(source, "held-bound-metadata").await?
    } else {
        None
    };
    let command = if let Some(input) = input.as_ref() {
        let mut command = tokio::process::Command::new(&reporter.path);
        command.args([
            "-v",
            "error",
            "-threads",
            "1",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            "-show_chapters",
            input.url(),
        ]);
        command
    } else {
        source_held_probe_command(source, &reporter.path)?
    };
    let output = bounded_command_output_cancellable(
        command,
        ENGINE_PROBE_TIMEOUT,
        ENGINE_PROBE_MAX_BYTES,
        "engine probe",
        None,
        work,
    )
    .await;
    if let Some(input) = input {
        input
            .close_and_wait()
            .await
            .map_err(|error| format!("joining held bound probe source: {error}"))?;
    }
    let output = output?;
    if !reporter.is_current().await {
        return Err("held clock reporter changed during query".into());
    }
    let document = String::from_utf8(output.stdout).map_err(|_| "held probe JSON is not UTF-8")?;
    // The source clock is already bound to reporter bytes above. Preserve the
    // existing document stamp solely for stored media-fact comparison.
    Ok(stamped_with_this_reporter(document).await)
}

/// Name the build that produced a just-taken probe, so a later comparison can
/// tell an unchanged source from a changed reporter. A document that cannot be
/// parsed is handed back untouched: the comparison reports the parse failure,
/// which is the honest answer, rather than a stamp over unreadable output.
async fn stamped_with_this_reporter(document: String) -> String {
    let Ok(mut parsed) = serde_json::from_str::<serde_json::Value>(&document) else {
        return document;
    };
    if let Some(filename) = parsed
        .get_mut("format")
        .and_then(|format| format.get_mut("filename"))
    {
        if let Some(value) = filename.as_str() {
            let sanitized = plurx_core::process::redact_loopback_capabilities(value);
            if sanitized != value {
                *filename = serde_json::Value::String(sanitized);
            }
        }
    }
    if let Some(reporter) = plurx_core::scan::probe::reporter_identity_of(&ffprobe_bin()).await {
        plurx_core::scan::probe::stamp_reporter(&mut parsed, reporter);
    }
    serde_json::to_string(&parsed).unwrap_or(document)
}

/// The content-index probe has its own budget. A metadata read on a slow held
/// source may legitimately take longer than an executable capability probe,
/// while its JSON is expected to remain far smaller.
pub async fn held_source_index_probe_json(
    source: &std::fs::File,
    budget: Duration,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Result<String, HeldProbeError> {
    let document = held_source_probe_json_with_limits(
        source,
        Duration::from_secs(30).min(budget),
        1024 * 1024,
        "index metadata probe",
        crate::process_control::ChildWork::background("fragment index metadata probe"),
        cancel,
    )
    .await?;
    // Stamped for the same reason the engine probe is: the two entry points
    // must not disagree about a field whose whole purpose is to be compared.
    Ok(stamped_with_this_reporter(document).await)
}

/// How far past its start an EOF packet probe's interval ends: about 31
/// years, so the read still stops at the file's natural end.
///
/// The end is spelled out because ffprobe 8.0 does not honour an open-ended
/// interval: `-read_intervals "0%"` returned no packets at all, or every
/// packet, depending on which `-show_entries` fields accompanied it, while
/// the same interval with an explicit end returned every packet each time.
const EOF_PROBE_SPAN_SECONDS: i64 = 1_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HeldPacketProbeRequest {
    pub stream_index: u32,
    /// `None` means the prefix. A value means an approximate seek followed by
    /// a read to natural EOF, spelled with an explicit end far past any file
    /// ([`EOF_PROBE_SPAN_SECONDS`]).
    pub start_seconds: Option<i64>,
    /// The prefix uses an explicit selected-packet count. EOF probes must use
    /// `None`; a capped tail is not EOF evidence.
    pub packet_limit: Option<u32>,
}

/// Read selected packet timestamps from the already-held source.
///
/// Every exit path owns, kills when necessary, and reaps the child before it
/// returns. The caller sequences requests sharing the descriptor and resets
/// its offset even after an error.
pub(crate) async fn held_source_packet_probe_json(
    source: &std::fs::File,
    request: HeldPacketProbeRequest,
    timeout: Duration,
    max_stdout_bytes: u64,
) -> Result<Vec<u8>, HeldPacketProbeError> {
    let stdout = PacketProbeStdout::Retained(max_stdout_bytes);
    held_source_packet_probe(source, request, timeout, stdout, false).await
}

/// [`held_source_packet_probe_json`] for a caller that reduces the packets as
/// they arrive. The document is not retained, so its length is no limit: a
/// read to EOF describes as many packets as the source has there.
pub(crate) async fn held_source_packet_probe_fold(
    source: &std::fs::File,
    request: HeldPacketProbeRequest,
    timeout: Duration,
    fold: plurx_core::process::bounded::StdoutFold,
) -> Result<(), HeldPacketProbeError> {
    let stdout = PacketProbeStdout::Folded(fold);
    held_source_packet_probe(source, request, timeout, stdout, false)
        .await
        .map(drop)
}

/// What a packet probe does with the document its child prints.
enum PacketProbeStdout {
    /// Return it, refusing one longer than this many bytes.
    Retained(u64),
    /// Hand it over as it arrives and return nothing.
    Folded(plurx_core::process::bounded::StdoutFold),
}

const PACKET_PROBE_STDERR_MAX_BYTES: u64 = 64 * 1_024;

/// Read packet clocks and payload identity from an independently opened held input.
pub(crate) async fn held_source_audio_packets(
    source: &std::fs::File,
    stream_index: u32,
    timeout: Duration,
    max_stdout_bytes: u64,
) -> Result<Vec<u8>, HeldPacketProbeError> {
    held_source_packet_probe(
        source,
        HeldPacketProbeRequest {
            stream_index,
            start_seconds: None,
            packet_limit: None,
        },
        timeout,
        PacketProbeStdout::Retained(max_stdout_bytes),
        true,
    )
    .await
}

/// [`held_source_audio_packets`] for a caller that can deliver another form:
/// the read ends with [`HeldPacketProbeError::Timeout`] as soon as its pace
/// shows that `expected` packets cannot arrive inside `timeout`. The child is
/// reaped and the source input joined before this returns, as on any other
/// exit.
pub(crate) async fn held_source_audio_packets_in_time(
    source: &std::fs::File,
    stream_index: u32,
    timeout: Duration,
    max_stdout_bytes: usize,
    expected: u64,
) -> Result<Vec<u8>, HeldPacketProbeError> {
    use plurx_core::process::bounded;

    let scan = std::sync::Arc::new(crate::copy_analysis::packet_scan::PacketScan::new(
        max_stdout_bytes,
    ));
    let deadline = tokio::time::Instant::now() + timeout;
    let stop = bounded::cancellation().unwrap_or_default().child_token();
    let printed = std::sync::Arc::clone(&scan);
    let mut read = Box::pin(bounded::cancellable(
        stop.clone(),
        held_source_packet_probe(
            source,
            HeldPacketProbeRequest {
                stream_index,
                start_seconds: None,
                packet_limit: None,
            },
            timeout,
            PacketProbeStdout::Folded(Box::new(move |chunk| printed.push(chunk))),
            true,
        ),
    ));
    let reason = tokio::select! {
        biased;
        read = &mut read => return read.and_then(|_| scan.finish()),
        reason = scan.stopped(expected, deadline) => reason,
    };
    stop.cancel();
    // It may have finished before it noticed.
    match read.await {
        Ok(_) => scan.finish(),
        Err(_) => Err(reason),
    }
}

/// A payload census authorizes copying the whole track, and the packets
/// before a break are still contiguous. Without a source input to record a
/// failed read, FFprobe's own report is the only sign of one.
fn whole_payload_census(stderr: &[u8]) -> Result<(), HeldPacketProbeError> {
    if stderr.trim_ascii().is_empty() {
        return Ok(());
    }
    let reason: String = String::from_utf8_lossy(stderr).chars().take(512).collect();
    Err(HeldPacketProbeError::Source(format!(
        "the packet census is incomplete: {reason}"
    )))
}

async fn held_source_packet_probe(
    source: &std::fs::File,
    request: HeldPacketProbeRequest,
    timeout: Duration,
    stdout_target: PacketProbeStdout,
    payload_hash: bool,
) -> Result<Vec<u8>, HeldPacketProbeError> {
    #[cfg(windows)]
    let (source_path, held_identity) = {
        let held_identity = plurx_core::media_io::identity_in_place(source).map_err(|error| {
            HeldPacketProbeError::Source(format!("reading held source identity: {error}"))
        })?;
        let source_path = plurx_core::fs_secure::std_file_path(source).map_err(|error| {
            HeldPacketProbeError::Source(format!("resolving held source path: {error}"))
        })?;
        let reopened =
            plurx_core::fs_secure::open_read_nofollow_blocking(&source_path).map_err(|error| {
                HeldPacketProbeError::Source(format!("reopening held source path: {error}"))
            })?;
        if plurx_core::media_io::identity_in_place(&reopened).map_err(|error| {
            HeldPacketProbeError::Source(format!("reading reopened source identity: {error}"))
        })? != held_identity
        {
            return Err(HeldPacketProbeError::Source(
                "held source path changed before packet probe launch".to_owned(),
            ));
        }
        (source_path, held_identity)
    };

    // Audio copy evidence reads the full source during foreground preparation.
    let input = if payload_hash || crate::background_jobs::source_budget().is_some() {
        crate::source_input::SourceInput::open_current_held(source, "held-packet-probe")
            .await
            .map_err(HeldPacketProbeError::Source)?
    } else {
        None
    };
    let mut command = tokio::process::Command::new(ffprobe_bin());
    #[cfg(unix)]
    if input.is_none() {
        inherit_file_descriptors(&mut command, &[(source, 3)]);
    }
    command.args([
        "-v",
        "error",
        "-print_format",
        "json",
        "-select_streams",
        &request.stream_index.to_string(),
        "-show_packets",
        "-show_entries",
        if payload_hash {
            "packet=stream_index,pts,dts,duration,size,flags,data_hash:packet_side_data=side_data_type"
        } else {
            "packet=stream_index,pts,dts,duration"
        },
    ]);
    if payload_hash {
        command.args(["-show_data_hash", "sha256"]);
    }
    let interval = match (request.start_seconds, request.packet_limit) {
        (None, Some(limit)) => Some(format!("%+#{limit}")),
        (Some(start), None) => Some(format!("{}%+{EOF_PROBE_SPAN_SECONDS}", start.max(0))),
        (None, None) => None,
        (Some(_), Some(_)) => {
            return Err(HeldPacketProbeError::Process(
                "an EOF packet probe cannot carry a packet cap".to_owned(),
            ));
        }
    };
    if let Some(interval) = interval {
        command.args(["-read_intervals", &interval]);
    }
    if let Some(input) = input.as_ref() {
        command.arg(input.url());
    } else {
        #[cfg(unix)]
        command.arg("/dev/fd/3");
        #[cfg(windows)]
        command.arg(&source_path);
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);

    if let Some(input) = input {
        let (max_stdout_bytes, fold) = match stdout_target {
            PacketProbeStdout::Retained(max) => (max, None),
            PacketProbeStdout::Folded(fold) => (PACKET_PROBE_STDERR_MAX_BYTES, Some(fold)),
        };
        let cap = usize::try_from(max_stdout_bytes.saturating_add(1))
            .map_err(|error| HeldPacketProbeError::Process(error.to_string()))?;
        let output = brokered_packet_probe(&mut command, timeout, cap, fold).await;
        // FFprobe exits successfully when its input ends early, so a failed
        // read leaves a shorter census that looks complete. The input checks
        // the source revision around every read and records any failure.
        let interrupted = input.source_read_failed();
        input.close_and_wait().await.map_err(|error| {
            HeldPacketProbeError::Source(format!("joining packet source input: {error}"))
        })?;
        let output = output.map_err(|error| {
            if error.kind() == std::io::ErrorKind::TimedOut {
                HeldPacketProbeError::Timeout
            } else {
                HeldPacketProbeError::Process(error.to_string())
            }
        })?;
        if output.stdout.len() as u64 > max_stdout_bytes {
            return Err(HeldPacketProbeError::OutputLimit);
        }
        if !output.status.success() {
            return Err(HeldPacketProbeError::exited(output.status, &output.stderr));
        }
        if interrupted {
            return Err(HeldPacketProbeError::Source(
                "the source could not be read through the packet probe".to_owned(),
            ));
        }
        return Ok(output.stdout);
    }
    let mut child = plurx_core::process::spawn_job_reaped(
        &mut command,
        crate::process_control::ChildWork::background("fragment index packet probe"),
    )
    .map_err(|error| HeldPacketProbeError::Process(format!("spawning packet probe: {error}")))?;
    let stdout = child.take_stdout().ok_or_else(|| {
        HeldPacketProbeError::Process("packet probe started without stdout".to_owned())
    })?;
    let stderr = child.take_stderr().ok_or_else(|| {
        HeldPacketProbeError::Process("packet probe started without stderr".to_owned())
    })?;
    let collect = async {
        tokio::try_join!(
            async {
                match stdout_target {
                    PacketProbeStdout::Retained(max) => read_packet_probe_pipe(stdout, max).await,
                    PacketProbeStdout::Folded(fold) => fold_packet_probe_pipe(stdout, fold)
                        .await
                        .map(|()| Vec::new()),
                }
            },
            read_packet_probe_pipe(stderr, PACKET_PROBE_STDERR_MAX_BYTES),
            async {
                child.wait().await.map_err(|error| {
                    HeldPacketProbeError::Process(format!("waiting for packet probe: {error}"))
                })
            }
        )
    };
    // Only a payload census is stopped early by its caller.
    let stopped = plurx_core::process::bounded::cancellation().filter(|_| payload_hash);
    let collected = tokio::select! {
        biased;
        collected = tokio::time::timeout(timeout, collect) => collected,
        () = async {
            match &stopped {
                Some(stopped) => stopped.cancelled().await,
                None => std::future::pending().await,
            }
        } => Ok(Err(HeldPacketProbeError::Interrupted(
            "the packet probe was stopped".to_owned(),
        ))),
    };
    let result = match collected {
        Ok(Ok((stdout, stderr, status))) if status.success() => {
            if payload_hash {
                whole_payload_census(&stderr).map(|()| stdout)
            } else {
                Ok(stdout)
            }
        }
        Ok(Ok((_stdout, stderr, status))) => Err(HeldPacketProbeError::exited(status, &stderr)),
        Ok(Err(error)) => Err(error),
        Err(_) => Err(HeldPacketProbeError::Timeout),
    };
    if result.is_err() {
        // A child still unreaped after this is left to the reaper.
        let _ = tokio::time::timeout(Duration::from_secs(1), child.kill()).await;
    }
    #[cfg(windows)]
    {
        if plurx_core::media_io::identity_in_place(source).map_err(|error| {
            HeldPacketProbeError::Source(format!("re-reading held source identity: {error}"))
        })? != held_identity
        {
            return Err(HeldPacketProbeError::Source(
                "held source changed during packet probe".to_owned(),
            ));
        }
        let current =
            plurx_core::fs_secure::open_read_nofollow_blocking(&source_path).map_err(|error| {
                HeldPacketProbeError::Source(format!(
                    "reopening packet-probed source path: {error}"
                ))
            })?;
        if plurx_core::media_io::identity_in_place(&current).map_err(|error| {
            HeldPacketProbeError::Source(format!("reading packet-probed source identity: {error}"))
        })? != held_identity
        {
            return Err(HeldPacketProbeError::Source(
                "held source path changed during packet probe".to_owned(),
            ));
        }
    }
    result
}

pub(crate) async fn brokered_packet_probe_output(
    command: &mut tokio::process::Command,
    timeout: Duration,
    cap: usize,
) -> std::io::Result<plurx_core::process::bounded::Output> {
    brokered_packet_probe(command, timeout, cap, None).await
}

/// `cap` bounds each retained pipe; with a `fold`, that is stderr alone.
async fn brokered_packet_probe(
    command: &mut tokio::process::Command,
    timeout: Duration,
    cap: usize,
    fold: Option<plurx_core::process::bounded::StdoutFold>,
) -> std::io::Result<plurx_core::process::bounded::Output> {
    let work = crate::process_control::ChildWork::background("fragment index packet probe");
    brokered_probe(command, timeout, cap, fold, work).await
}

async fn brokered_probe(
    command: &mut tokio::process::Command,
    timeout: Duration,
    cap: usize,
    fold: Option<plurx_core::process::bounded::StdoutFold>,
    work: crate::process_control::ChildWork,
) -> std::io::Result<plurx_core::process::bounded::Output> {
    use plurx_core::process::{bounded, source_lifetime};

    // Only the broker URL is an input. Avoid the daemon's ambient cwd for
    // an absolute probe while preserving relative tool resolution.
    if std::path::Path::new(command.as_std().get_program()).is_absolute() {
        source_lifetime::configure_brokered_cwd(command.as_std_mut());
    }
    let manifest = crate::producer_spawn::Descriptors::default()
        .prepare(command, crate::producer_spawn::ChildStdios::CAPTURED)?;
    source_lifetime::brokered(async {
        match fold {
            Some(fold) => {
                bounded::output_command_folding_stdout_with_descriptors(
                    command, timeout, cap, work, manifest, fold,
                )
                .await
            }
            None => {
                bounded::output_command_with_descriptors(command, timeout, cap, work, manifest)
                    .await
            }
        }
    })
    .await
}

/// Actual held-descriptor probe command for an admitted Source owner. The
/// caller retains child/job/pipe ownership; this function never spawns.
pub(crate) fn source_held_probe_command(
    source: &std::fs::File,
    executable: &std::path::Path,
) -> Result<tokio::process::Command, String> {
    let mut command = tokio::process::Command::new(executable);
    #[cfg(unix)]
    {
        inherit_file_descriptors(&mut command, &[(source, 3)]);
    }
    command.args([
        "-v",
        "error",
        "-threads",
        "1",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
        "-show_chapters",
    ]);
    #[cfg(unix)]
    command.arg("/dev/fd/3");
    #[cfg(windows)]
    {
        let path = windows_source_path(source)?;
        verify_windows_source_path(source, &path)?;
        command.arg(path);
    }
    Ok(command)
}

/// Build a burn's subtitle-only Matroska sidecar from the held source,
/// without starting unowned subtitle work: the selected track with its ASS
/// styling or bitmap display state intact, and the source's attachments, so
/// a text burn's embedded fonts travel with the track to libass. The same
/// extraction Local's burn cache runs; the Source runs it as its own child.
pub(crate) fn source_burn_sidecar_command(
    source: &std::fs::File,
    index: i64,
    max_bytes: u64,
) -> Result<tokio::process::Command, String> {
    if !(0..=4095).contains(&index) {
        return Err("Source burn track is out of bounds".into());
    }
    let mut command = tokio::process::Command::new(ffmpeg_bin());
    #[cfg(unix)]
    inherit_file_descriptors(&mut command, &[(source, 3)]);
    command.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-copyts",
        "-start_at_zero",
        "-i",
    ]);
    #[cfg(unix)]
    command.arg("/dev/fd/3");
    #[cfg(windows)]
    {
        let path = windows_source_path(source)?;
        verify_windows_source_path(source, &path)?;
        command.arg(path);
    }
    command
        .args([
            "-map",
            &format!("0:s:{index}"),
            "-map",
            "0:t?",
            "-c",
            "copy",
            "-avoid_negative_ts",
            "disabled",
            "-f",
            "matroska",
            "-fs",
        ])
        .arg((max_bytes + 1).to_string())
        .arg("pipe:1");
    Ok(command)
}

async fn held_source_probe_json_with_limits(
    source: &std::fs::File,
    timeout: Duration,
    max_bytes: u64,
    label: &'static str,
    work: crate::process_control::ChildWork,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Result<String, HeldProbeError> {
    if let Some(budget) = crate::background_jobs::source_budget() {
        let input = crate::source_input::SourceInput::open_background_held(
            crate::fragment_index_cluster::SourceFence::clone_current_held(source)?,
            "application/octet-stream",
            budget,
        )
        .await?;
        let mut command = tokio::process::Command::new(ffprobe_bin());
        command.args([
            "-v",
            "error",
            "-threads",
            "1",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            "-show_chapters",
            input.url(),
        ]);
        let output =
            brokered_metadata_probe_output(command, timeout, max_bytes, label, cancel, work).await;
        // FFprobe can report success on an early EOF. A partial document
        // must not turn a lost source read into a permanent media decision.
        let interrupted = input.source_read_failed();
        let joined = input.close_and_wait().await;
        let output = output?;
        joined.map_err(|error| format!("joining held probe source input: {error}"))?;
        if interrupted {
            return Err(HeldProbeError::Interrupted(
                "source read interrupted during index metadata probe".to_owned(),
            ));
        }
        return String::from_utf8(output.stdout)
            .map_err(|error| format!("ffprobe returned non-UTF-8 JSON: {error}").into());
    }

    #[cfg(windows)]
    {
        let held_identity = plurx_core::media_io::identity_in_place(source)
            .map_err(|error| format!("reading held source identity: {error}"))?;
        let source_path = plurx_core::fs_secure::std_file_path(source)
            .map_err(|error| format!("resolving held source path: {error}"))?;
        let reopened = plurx_core::fs_secure::open_read_nofollow_blocking(&source_path)
            .map_err(|error| format!("reopening held source path: {error}"))?;
        if plurx_core::media_io::identity_in_place(&reopened)
            .map_err(|error| format!("reading reopened source identity: {error}"))?
            != held_identity
        {
            return Err("held source path changed before FFprobe launch"
                .to_owned()
                .into());
        }
        let mut command = tokio::process::Command::new(ffprobe_bin());
        command.args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            "-show_chapters",
        ]);
        command.arg(&source_path);
        let output =
            metadata_probe_output(command, timeout, max_bytes, label, cancel, work).await?;
        if plurx_core::media_io::identity_in_place(source)
            .map_err(|error| format!("re-reading held source identity: {error}"))?
            != held_identity
        {
            return Err("held source changed during FFprobe".to_owned().into());
        }
        let current = plurx_core::fs_secure::open_read_nofollow_blocking(&source_path)
            .map_err(|error| format!("reopening probed source path: {error}"))?;
        if plurx_core::media_io::identity_in_place(&current)
            .map_err(|error| format!("reading probed source identity: {error}"))?
            != held_identity
        {
            return Err("held source path changed during FFprobe".to_owned().into());
        }
        return String::from_utf8(output.stdout)
            .map_err(|error| format!("ffprobe returned non-UTF-8 JSON: {error}").into());
    }
    #[cfg(unix)]
    {
        let mut command = tokio::process::Command::new(ffprobe_bin());
        inherit_file_descriptors(&mut command, &[(source, 3)]);
        command.args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            "-show_chapters",
            "/dev/fd/3",
        ]);
        let output =
            metadata_probe_output(command, timeout, max_bytes, label, cancel, work).await?;
        String::from_utf8(output.stdout)
            .map_err(|error| format!("ffprobe returned non-UTF-8 JSON: {error}").into())
    }
}

/// A background index read shares the packet probe's source owner. Its child
/// must stop with the reader, and only a verified, credited hold suspends
/// the probe deadline. The bounded runner also reaps on cancellation.
async fn brokered_metadata_probe_output(
    mut command: tokio::process::Command,
    timeout: Duration,
    max_bytes: u64,
    label: &'static str,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    work: crate::process_control::ChildWork,
) -> Result<BoundedOutput, HeldProbeError> {
    let cap = usize::try_from(max_bytes.saturating_add(1))
        .map_err(|error| HeldProbeError::Failed(error.to_string()))?;
    let probe = brokered_probe(&mut command, timeout, cap, None, work);
    let result = match cancel {
        Some(token) => plurx_core::process::bounded::cancellable(token.clone(), probe).await,
        None => probe.await,
    };
    let output = result.map_err(|error| match error.kind() {
        std::io::ErrorKind::TimedOut => HeldProbeError::Timeout(format!(
            "{label} timed out after {} seconds",
            timeout.as_secs()
        )),
        std::io::ErrorKind::Interrupted => {
            HeldProbeError::Interrupted(format!("{label} cancelled"))
        }
        _ => HeldProbeError::Failed(format!("{label}: {error}")),
    })?;
    // The runner drains both pipes, retaining one extra byte to distinguish
    // exact-fit output from a truncated document. Never accept a prefix.
    let bytes = if output.stdout.len() as u64 > max_bytes || output.stderr.len() as u64 > max_bytes
    {
        Err(format!(
            "{label} exceeded its output bound of {max_bytes} bytes"
        ))
    } else {
        Ok(BoundedOutput {
            stdout: output.stdout,
            stderr: plurx_core::process::redact_loopback_capabilities(&String::from_utf8_lossy(
                &output.stderr,
            ))
            .into_bytes(),
        })
    };
    held_probe_outcome(
        label,
        BoundedCommandOutcome {
            status: output.status,
            output: bytes,
        },
    )
}

/// [`bounded_command_output_cancellable`] for the metadata probe, keeping
/// the exit status long enough to tell a refusal from an external kill.
async fn metadata_probe_output(
    command: tokio::process::Command,
    timeout: Duration,
    max_bytes: u64,
    label: &'static str,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    work: crate::process_control::ChildWork,
) -> Result<BoundedOutput, HeldProbeError> {
    let outcome =
        bounded_command_capture_cancellable(command, timeout, max_bytes, label, cancel, work)
            .await?;
    held_probe_outcome(label, outcome)
}

/// [`metadata_probe_output`] for an FFmpeg child that reads its source through
/// inherited descriptors, as [`bounded_ffmpeg_output_descriptors_cancellable`]
/// runs it.
pub(crate) async fn held_ffmpeg_probe_output(
    command: tokio::process::Command,
    timeout: Duration,
    max_bytes: u64,
    label: &'static str,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    work: crate::process_control::ChildWork,
    descriptors: crate::producer_spawn::Descriptors,
) -> Result<BoundedOutput, HeldProbeError> {
    let outcome = bounded_command_capture_descriptors_cancellable(
        command,
        timeout,
        max_bytes,
        label,
        cancel,
        work,
        Some((
            descriptors,
            crate::producer_spawn::ArgumentProfile::Ffmpeg { drm_device: None },
        )),
    )
    .await?;
    held_probe_outcome(label, outcome)
}

static PACING: tokio::sync::OnceCell<PacingCaps> = tokio::sync::OnceCell::const_new();
static DOVI_RPU: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();
static DOVI_RESHAPE: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();
/// One probe result per hardware encoder pairing for the Dolby Vision reshape.
/// Keyed by `Encoder::name()`; a pairing is attempted only after it is proved
/// here, which is the same discipline every other renderer gets.
static DOVI_RESHAPE_HW: std::sync::OnceLock<
    tokio::sync::Mutex<std::collections::HashMap<&'static str, bool>>,
> = std::sync::OnceLock::new();
static DOVI_PASSTHROUGH: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();
static DOVI_PASSTHROUGH_QSV: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();
static HDR10_PASSTHROUGH: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();
static HDR10_PASSTHROUGH_QSV: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();
/// A device proof whose success is kept for the process and whose failure is
/// not: a failure may be a device still settling or a machine too busy to
/// answer in time, so the probe runs again on the next need after a backoff
/// ([`main10_probe_backoff`]).
struct DeviceProof {
    state: std::sync::Mutex<DeviceProofState>,
    /// One probe at a time.
    probe: tokio::sync::Mutex<()>,
}

/// Proved, or failed `failures` times and next tried at `retry_at`.
struct DeviceProofState {
    proved: bool,
    failures: u32,
    retry_at: Option<std::time::Instant>,
}

impl DeviceProof {
    const fn new() -> Self {
        Self {
            state: std::sync::Mutex::new(DeviceProofState {
                proved: false,
                failures: 0,
                retry_at: None,
            }),
            probe: tokio::sync::Mutex::const_new(()),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, DeviceProofState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The answer without a probe, or `None` when a probe is due.
    fn settled(&self) -> Option<bool> {
        let state = self.state();
        let waiting = state
            .retry_at
            .is_some_and(|at| std::time::Instant::now() < at);
        (state.proved || waiting).then_some(state.proved)
    }

    /// Whether a caller would run the probe now.
    #[cfg(target_os = "linux")]
    fn due(&self) -> bool {
        self.settled().is_none() && self.probe.try_lock().is_ok()
    }

    /// The proof, running `probe` when one is due. A caller that finds one
    /// running waits for its answer, or with `wait` false answers `false`.
    async fn prove<F: std::future::Future<Output = bool>>(
        &self,
        wait: bool,
        probe: impl FnOnce() -> F,
    ) -> bool {
        if let Some(answer) = self.settled() {
            return answer;
        }
        let _probe = if wait {
            self.probe.lock().await
        } else {
            let Ok(running) = self.probe.try_lock() else {
                return false;
            };
            running
        };
        if let Some(answer) = self.settled() {
            return answer;
        }
        let proved = probe().await;
        let mut state = self.state();
        if proved {
            state.proved = true;
            state.retry_at = None;
        } else {
            state.failures = state.failures.saturating_add(1);
            state.retry_at = Some(std::time::Instant::now() + main10_probe_backoff(state.failures));
        }
        proved
    }
}

/// One proof per rate-control policy the encoder may run under.
static HDR10_PASSTHROUGH_VAAPI: [DeviceProof; 2] = [const { DeviceProof::new() }; 2];
static HEVC_MAIN10_VAAPI_DECODE: DeviceProof = DeviceProof::new();
/// A two-picture 256x144 HEVC Main10 clip (x265, `-bitexact`), so the probe
/// needs no encoder of its own.
const HEVC_MAIN10_PROBE_CLIP: &[u8] = include_bytes!("ffmpeg/hevc-main10-probe.mkv");
/// Decoding two small pictures takes well under a second on a working device.
const HEVC_MAIN10_PROBE_DEADLINE: Duration = Duration::from_secs(5);
static FRAGMENT_INDEX_ENGINE: tokio::sync::OnceCell<FragmentIndexEngine> =
    tokio::sync::OnceCell::const_new();
static ENCODED_PROCESS_IDENTITY: std::sync::OnceLock<String> = std::sync::OnceLock::new();

const ENGINE_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
// Fontconfig walks the complete active rules and font-file closure. On a
// saturated transcoding or CI host that bounded inventory can legitimately
// take longer than the lightweight executable capability probes above.
const FONT_ENGINE_PROBE_TIMEOUT: Duration = Duration::from_secs(30);
/// Runaway guard for what a probe subprocess may hand back, not a correctness
/// gate: exceeding it turns a real answer into "this build has no features",
/// so it has to sit far above anything a healthy ffmpeg can legitimately say.
///
/// It was 1 MiB, which `ffmpeg -h full` outgrew years ago — measured stdout is
/// 1,005,926 bytes on 4.4.2 and 1,165,847 bytes on 6.1.1, and 8.x lists more
/// still. Every build from 6.1 on therefore failed the pacing probe and was
/// classified as having no `-readrate`, so remux streams ran unpaced and HLS
/// fell back to realtime pacing — silently, because a bounded read is
/// indistinguishable from a missing binary at the call site.
const ENGINE_PROBE_MAX_BYTES: u64 = 16 * 1024 * 1024;
const ENGINE_OBJECT_MAX_BYTES: u64 = 512 * 1024 * 1024;

// Reuse the process histogram's established latency bounds. Attestation has
// both sub-millisecond warm-cache stats and bounded 30-second probes; +Inf
// retains the latter without inventing a second bucket vocabulary.
const ENGINE_ATTESTATION_BUCKETS_MS: [u64; 7] = [100, 250, 500, 1_000, 2_500, 5_000, 10_000];
const ENGINE_ATTESTATION_MEDIA: usize = 0;
const ENGINE_ATTESTATION_FONT: usize = 1;
const ENGINE_ATTESTATION_SPAWN: usize = 0;
const ENGINE_ATTESTATION_STAT: usize = 1;
static ENGINE_ATTESTATION_BUCKETS: [[[std::sync::atomic::AtomicU64; 8]; 2]; 2] = [const {
    [const { [const { std::sync::atomic::AtomicU64::new(0) }; ENGINE_ATTESTATION_BUCKETS_MS.len() + 1] };
        2]
}; 2];
static ENGINE_ATTESTATION_MICROS: [[std::sync::atomic::AtomicU64; 2]; 2] =
    [const { [const { std::sync::atomic::AtomicU64::new(0) }; 2] }; 2];

#[derive(Clone, Copy)]
enum EngineAttestationKind {
    Media,
    Font,
}

impl EngineAttestationKind {
    fn index(self) -> usize {
        match self {
            Self::Media => ENGINE_ATTESTATION_MEDIA,
            Self::Font => ENGINE_ATTESTATION_FONT,
        }
    }

    #[cfg(test)]
    fn label(self) -> &'static str {
        match self {
            Self::Media => "media",
            Self::Font => "font",
        }
    }
}

#[derive(Clone, Copy)]
enum EngineAttestationPhase {
    Spawn,
    Stat,
}

impl EngineAttestationPhase {
    fn index(self) -> usize {
        match self {
            Self::Spawn => ENGINE_ATTESTATION_SPAWN,
            Self::Stat => ENGINE_ATTESTATION_STAT,
        }
    }

    #[cfg(test)]
    fn label(self) -> &'static str {
        match self {
            Self::Spawn => "spawn",
            Self::Stat => "stat",
        }
    }
}

/// What one logical attestation owes the histogram.
///
/// An attestation is several internal blocking batches — the captured media
/// objects, the captured font objects, the font re-enumeration's own stat
/// loop, and the enumerated closure — and each series must be charged once
/// for the whole check, not once per batch. Observing per batch made
/// `plurx_engine_attestation_seconds_count{kind="font",phase="stat"}` read
/// three times the number of checks on a text-burn recipe, so `_sum/_count`
/// was not the mean cost of a check and a before/after comparison across a
/// milestone that collapses those batches compared different units.
///
/// Time is summed per `(kind, phase)`; the series is chosen by what was
/// actually statted, never by the recipe's kind. A burn recipe stats the
/// media dependency closure too, and that cost belongs under `media`.
#[derive(Default)]
struct EngineAttestationCharges {
    entries: Vec<EngineAttestationCharge>,
}

struct EngineAttestationCharge {
    kind: EngineAttestationKind,
    phase: EngineAttestationPhase,
    elapsed: Duration,
    /// How many internal blocking batches were folded into this one
    /// observation. Three, for the font stats of a text-burn check.
    batches: usize,
}

impl EngineAttestationCharges {
    /// Fold one internal batch into its series. Every batch is charged
    /// through here, so the flushed observation count is the number of
    /// attestations rather than the number of batches.
    fn add(
        &mut self,
        kind: EngineAttestationKind,
        phase: EngineAttestationPhase,
        elapsed: Duration,
    ) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| {
            entry.kind.index() == kind.index() && entry.phase.index() == phase.index()
        }) {
            entry.elapsed = entry.elapsed.saturating_add(elapsed);
            entry.batches += 1;
            return;
        }
        self.entries.push(EngineAttestationCharge {
            kind,
            phase,
            elapsed,
            batches: 1,
        });
    }

    fn flush(&self) {
        for entry in &self.entries {
            observe_engine_attestation(entry.kind, entry.phase, entry.elapsed);
        }
    }

    /// The series this attestation charged and how many batches each folded,
    /// sorted, so a test can pin both the label chosen for a batch and the
    /// fact that the series is observed once however many batches it ran.
    #[cfg(test)]
    fn charged(&self) -> Vec<(&'static str, &'static str, usize)> {
        let mut charged: Vec<(&'static str, &'static str, usize)> = self
            .entries
            .iter()
            .map(|entry| (entry.kind.label(), entry.phase.label(), entry.batches))
            .collect();
        charged.sort_unstable();
        charged
    }
}

fn observe_engine_attestation(
    kind: EngineAttestationKind,
    phase: EngineAttestationPhase,
    elapsed: Duration,
) {
    use std::sync::atomic::Ordering;

    let kind = kind.index();
    let phase = phase.index();
    let elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    let bucket = ENGINE_ATTESTATION_BUCKETS_MS
        .iter()
        .position(|bound| elapsed_ms <= *bound)
        .unwrap_or(ENGINE_ATTESTATION_BUCKETS_MS.len());
    ENGINE_ATTESTATION_BUCKETS[kind][phase][bucket].fetch_add(1, Ordering::Relaxed);
    ENGINE_ATTESTATION_MICROS[kind][phase].fetch_add(
        u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX),
        Ordering::Relaxed,
    );
}

pub fn engine_attestation_prometheus() -> String {
    use std::sync::atomic::Ordering;

    let mut out = String::from(
        "# HELP plurx_engine_attestation_seconds Time spent probing and statting immutable media-engine inputs.\n\
         # TYPE plurx_engine_attestation_seconds histogram\n",
    );
    for (kind_index, kind) in ["media", "font"].iter().enumerate() {
        for (phase_index, phase) in ["spawn", "stat"].iter().enumerate() {
            let mut cumulative = 0_u64;
            for (bucket_index, bound_ms) in ENGINE_ATTESTATION_BUCKETS_MS.iter().enumerate() {
                cumulative = cumulative.saturating_add(
                    ENGINE_ATTESTATION_BUCKETS[kind_index][phase_index][bucket_index]
                        .load(Ordering::Relaxed),
                );
                out.push_str(&format!(
                    "plurx_engine_attestation_seconds_bucket{{kind=\"{kind}\",phase=\"{phase}\",le=\"{}\"}} {cumulative}\n",
                    *bound_ms as f64 / 1_000.0
                ));
            }
            cumulative = cumulative.saturating_add(
                ENGINE_ATTESTATION_BUCKETS[kind_index][phase_index]
                    [ENGINE_ATTESTATION_BUCKETS_MS.len()]
                .load(Ordering::Relaxed),
            );
            let sum = ENGINE_ATTESTATION_MICROS[kind_index][phase_index].load(Ordering::Relaxed)
                as f64
                / 1_000_000.0;
            out.push_str(&format!(
                "plurx_engine_attestation_seconds_bucket{{kind=\"{kind}\",phase=\"{phase}\",le=\"+Inf\"}} {cumulative}\n\
                 plurx_engine_attestation_seconds_sum{{kind=\"{kind}\",phase=\"{phase}\"}} {sum}\n\
                 plurx_engine_attestation_seconds_count{{kind=\"{kind}\",phase=\"{phase}\"}} {cumulative}\n"
            ));
        }
    }
    out
}

#[derive(Clone)]
struct FragmentIndexEngine {
    digest: String,
    objects: Arc<[(std::path::PathBuf, String)]>,
    usable: bool,
}

/// The complete process-local renderer identity retained by an encoded VOD
/// recipe. The random process component deliberately prevents durable cache
/// reuse across nodes or daemon restarts: hardware/driver behavior cannot be
/// proven byte-identical merely because the selected encoder has the same
/// name. Within one daemon, every loaded dependency and (for text burn) every
/// object of the recipe's frozen Fontconfig environment is still rechecked
/// before spawning and publication.
#[cfg(target_os = "macos")]
async fn clock_package_bytes(
    path: std::path::PathBuf,
) -> Result<(Vec<u8>, EncodedExecutable), String> {
    let metadata = tokio::fs::symlink_metadata(&path)
        .await
        .map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.len() > 1024 * 1024 {
        return Err("clock provenance is not a bounded regular file".into());
    }
    let object = EncodedExecutable::capture_at(path.clone()).await?;
    let bytes = tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
        let mut bytes = Vec::new();
        file.take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        if bytes.len() > 1024 * 1024 {
            return Err("clock provenance exceeds its bound".to_owned());
        }
        Ok(bytes)
    })
    .await
    .map_err(|error| error.to_string())??;
    if hex::encode(Sha256::digest(&bytes)) != object.digest || !object.is_current().await {
        return Err("clock package provenance changed during capture".into());
    }
    Ok((bytes, object))
}

#[cfg(target_os = "macos")]
async fn clock_package_document(
    path: std::path::PathBuf,
) -> Result<(serde_json::Value, EncodedExecutable), String> {
    let (bytes, object) = clock_package_bytes(path).await?;
    let document =
        serde_json::from_slice(&bytes).map_err(|_| "clock package provenance malformed")?;
    Ok((document, object))
}

#[derive(Debug, Clone)]
pub struct EncodedEngine {
    pub digest: String,
    process_identity: String,
    /// Same-boot, attested software identity. Legacy encoded keys retain the
    /// process-scoped `digest`; only the fixed finite software profile uses it.
    stable_software_digest: Option<String>,
    /// The encoder dependency closure. Statted under `kind="media"`.
    objects: Arc<[(std::path::PathBuf, String)]>,
    /// The frozen Fontconfig environment a text burn renders under, kept
    /// apart from `objects` so its cost is charged under `kind="font"`.
    /// Empty for every recipe that does not burn text.
    font_objects: Arc<[(std::path::PathBuf, String)]>,
    /// The environment itself: the producer reads only its copies and links,
    /// and the last recipe holding it removes it.
    font_env: Option<Arc<crate::fontenv::FontEnvironment>>,
}

impl EncodedEngine {
    /// Translate the admitted planning collector's immutable observations into
    /// the existing finite recipe identity. This performs no native I/O: core
    /// retains the original collection/closure authority, and the finite
    /// producer revalidates these exact objects under its own admission.
    #[cfg(target_os = "linux")]
    pub(crate) fn from_fixed_planning_attestation(
        attestation: &plurx_core::adaptive_resources::runtime::planning_probe::FixedPlanningEngineAttestation,
    ) -> Result<(EncodedExecutable, Self, String), String> {
        let producer = attestation.producer();
        let reporter = attestation.reporter();
        let executable = EncodedExecutable {
            path: producer.path().to_owned(),
            digest: producer.sha256().to_owned(),
            object_version: engine_object_version_from_identity(producer.source_identity()),
            linux_binding: None,
        };
        // Validate the pure planning representation too. These constructors
        // cannot open a pathname or turn metadata into a custody receipt.
        executable.finite_software_plan()?;
        let reporter = EncodedExecutable {
            path: reporter.path().to_owned(),
            digest: reporter.sha256().to_owned(),
            object_version: engine_object_version_from_identity(reporter.source_identity()),
            linux_binding: None,
        };
        reporter.finite_software_plan()?;
        let process = encoded_process_identity();
        let mut digest = Sha256::new();
        digest.update(b"plurx/encoded-vod/engine-v1\0");
        digest.update(attestation.media_digest().as_bytes());
        digest.update(process.as_bytes());
        let stable_software_digest = attestation.boot_id().map(|boot| {
            let mut hash = Sha256::new();
            hash.update(b"plurx/finite-software/engine/same-boot-v1\0");
            hash.update(boot.as_bytes());
            hash.update(attestation.media_digest().as_bytes());
            hex::encode(hash.finalize())
        });
        let mut engine = Self {
            digest: hex::encode(digest.finalize()),
            process_identity: process.to_owned(),
            stable_software_digest,
            objects: attestation.dependencies().to_vec().into(),
            font_objects: Arc::from([]),
            font_env: None,
        };
        // Match bind_clock_reporter's identity domains without repeating its
        // native stat. The admitted collector already checked this reporter;
        // the same reporter observation joins the finite engine's own fence.
        let mut digest = Sha256::new();
        digest.update(b"plurx/held-source-clock-reporter/v1\0");
        digest.update(engine.digest.as_bytes());
        digest.update(reporter.digest.as_bytes());
        engine.digest = hex::encode(digest.finalize());
        engine.extend_stable_software_digest(
            b"plurx/finite-software/clock-reporter/v1\0",
            &[&reporter.digest],
        );
        let mut objects = engine.objects.to_vec();
        objects.push(reporter.attestation_object());
        engine.objects = objects.into();
        Ok((executable, engine, attestation.build_line().to_owned()))
    }
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive consumers are Linux-only; preserve this requested-capacity projection and portable metadata API for other platform callers."
        )
    )]
    pub(crate) fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = self
            .digest
            .capacity()
            .checked_add(self.process_identity.capacity())?
            .checked_add(
                self.stable_software_digest
                    .as_ref()
                    .map_or(0, String::capacity),
            )?
            .checked_add(
                self.objects
                    .len()
                    .checked_mul(std::mem::size_of::<(std::path::PathBuf, String)>())?,
            )?
            .checked_add(
                self.font_objects
                    .len()
                    .checked_mul(std::mem::size_of::<(std::path::PathBuf, String)>())?,
            )?;
        for (path, version) in self.objects.iter().chain(self.font_objects.iter()) {
            bytes = bytes
                .checked_add(path.capacity())?
                .checked_add(version.capacity())?;
        }
        if let Some(environment) = &self.font_env {
            bytes = bytes
                .checked_add(std::mem::size_of::<crate::fontenv::FontEnvironment>())?
                .checked_add(environment.requested_heap_bytes()?)?;
        }
        Some(bytes)
    }

    /// Own a bounded copy of the attested dependency/reporter versions for
    /// core's fixed finite command. This carries drift facts, not proof of
    /// native custody or child closure.
    #[cfg(unix)]
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite software preparation enters only on Linux; preserve the original attested dependency snapshot projection without opening or replacing native objects."
        )
    )]
    pub(crate) fn finite_software_snapshot(
        &self,
        executable: &EncodedExecutable,
    ) -> Result<plurx_core::adaptive_resources::runtime::finite_vod::FiniteEngineSnapshot, String>
    {
        // The engine fence pins `version|sha256:digest` so an unsettled object
        // is rehashed before reuse. Core's finite snapshot remains the
        // metadata-only drift fence and accepts only the bare object version.
        let mut objects = Vec::new();
        objects
            .try_reserve_exact(self.objects.len())
            .map_err(|_| "reserving finite engine snapshot failed".to_owned())?;
        objects.extend(self.objects.iter().map(|(path, version)| {
            (
                path.clone(),
                engine_object_metadata_version(version).to_owned(),
            )
        }));
        plurx_core::adaptive_resources::runtime::finite_vod::FiniteEngineSnapshot::from_captured(
            &objects,
            executable.linux_binding.clone(),
        )
        .map_err(|error| error.to_string())
    }

    /// A deployed Mac parser and producer share the validated package's demux
    /// source/quilt. Legacy pairs retain their exact reporter identity without
    /// claiming a matched-source package. This adds objects to the existing
    /// production/publication fence, not a separate package registry.
    pub(crate) async fn bind_clock_pair(
        &mut self,
        reporter: &EncodedExecutable,
        producer: &EncodedExecutable,
    ) -> Result<(), String> {
        self.bind_clock_reporter(reporter).await?;
        #[cfg(target_os = "macos")]
        {
            let root = producer
                .path
                .parent()
                .ok_or("clock producer package parent missing")?;
            let native_path = root.join("provenance/manifest.json");
            let parser_path = root.join("provenance/source-parser/manifest.json");
            if !native_path.exists() && !parser_path.exists() {
                return Ok(()); // exact legacy reporter, no matched-source claim
            }
            // An official baseline with no sealed companion remains a legacy
            // reporter tuple; a present module cannot downgrade if its manifest
            // is removed.
            if native_path.exists()
                && !parser_path.exists()
                && !root.join("plurx-source-parser.wasm").exists()
            {
                return Ok(());
            }
            let (native, native_object) = clock_package_document(native_path).await?;
            let (parser, parser_object) = clock_package_document(parser_path).await?;
            const SOURCE: &str = "f8fefe98e57cb02b884bc67b843712071b7c652822b86786fd64da7e015e4078";
            const COMMIT: &str = "7250de8375a4959ac1c25c139ce9789fdac199fb";
            for document in [&native, &parser] {
                if document["source_sha256"].as_str() != Some(SOURCE)
                    || document["source_commit"].as_str() != Some(COMMIT)
                {
                    return Err("clock parser and producer source provenance differ".into());
                }
            }
            let quilt = parser["source_patch_sha256"]
                .as_object()
                .ok_or("clock parser quilt provenance missing")?;
            if quilt.len() != 106
                || quilt.iter().any(|(name, digest)| {
                    native["source_recipe_sha256"][format!("debian/patches/{name}")] != *digest
                })
            {
                return Err("clock parser and producer quilt provenance differ".into());
            }
            let native_probe = EncodedExecutable::capture_at(root.join("ffprobe")).await?;
            let module =
                EncodedExecutable::capture_at(root.join("plurx-source-parser.wasm")).await?;
            if native["binaries"]["ffmpeg"]["sha256"].as_str() != Some(producer.digest.as_str())
                || native["binaries"]["ffprobe"]["sha256"].as_str()
                    != Some(native_probe.digest.as_str())
                || parser["module_sha256"].as_str() != Some(module.digest.as_str())
                || native["source_parser"]["sha256"].as_str() != Some(module.digest.as_str())
                || (reporter.digest != native_probe.digest && reporter.digest != module.digest)
            {
                return Err(
                    "clock reporter/producer images differ from their matched package".into(),
                );
            }
            // Local additions may alter decoding/rendering, never the demux
            // origin semantics this package association authorizes.
            if let Some(patches) = native["compiled_source"]["local_patches"].as_object() {
                for (name, expected) in patches {
                    let relative = std::path::Path::new(name);
                    if relative.components().count() != 1 {
                        return Err("clock package local patch name is unsafe".into());
                    }
                    let (patch, object) =
                        clock_package_bytes(root.join("provenance/local-patches").join(relative))
                            .await?;
                    if expected.as_str() != Some(object.digest.as_str()) {
                        return Err("clock package local patch bytes differ".into());
                    }
                    // The native muxer carries DV configuration bits through stream
                    // copy. Only this exact metadata change is clock-neutral relative
                    // to the sealed parser. Do not allow general libavformat edits.
                    if name == "0007-preserve-dovi-feature-flags.patch" {
                        if object.digest
                            != "b643510a8299acc450c459170193e19e3ff7eebeb4fcb88be6f419a6ba980ceb"
                        {
                            return Err("unrecognized Dolby Vision configuration patch".into());
                        }
                        self.bind_clock_reporter(&object).await?;
                        continue;
                    }
                    let text =
                        std::str::from_utf8(&patch).map_err(|_| "clock patch is not text")?;
                    if text
                        .lines()
                        .filter_map(|line| line.strip_prefix("+++ "))
                        .any(|path| {
                            path != "/dev/null"
                                && !path.strip_prefix("b/").is_some_and(|path| {
                                    path.starts_with("libavcodec/")
                                        || path.starts_with("libavfilter/")
                                        || path.starts_with("libavutil/")
                                        || path == "configure"
                                })
                        })
                    {
                        return Err(
                            "clock local patch changes the parser/producer timing contract".into(),
                        );
                    }
                    self.bind_clock_reporter(&object).await?;
                }
            }
            for object in [&native_object, &parser_object, &native_probe, &module] {
                self.bind_clock_reporter(object).await?;
            }
        }
        #[cfg(target_os = "linux")]
        if let Some(association) =
            producer.validate_source_clock_reporter(&reporter.path, &reporter.digest)?
        {
            if !producer.is_current().await {
                return Err("held Linux source-clock package changed".into());
            }
            let mut hash = Sha256::new();
            hash.update(b"plurx/held-source-clock-linux-package/v1\0");
            hash.update(self.digest.as_bytes());
            hash.update(association.capsule_digest().as_bytes());
            hash.update(association.source_digest().as_bytes());
            hash.update(reporter.digest.as_bytes());
            self.digest = hex::encode(hash.finalize());
            self.extend_stable_software_digest(
                b"plurx/finite-software/linux-clock-package/v1\0",
                &[
                    association.capsule_digest(),
                    association.source_digest(),
                    &reporter.digest,
                ],
            );
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let _ = producer; // exact reporter; no matched-source package claim
        Ok(())
    }

    /// The held timing witness names its actual reporter, not the stored scan.
    /// Reuse the media object fence for both native and sealed parser images.
    pub(crate) async fn bind_clock_reporter(
        &mut self,
        reporter: &EncodedExecutable,
    ) -> Result<(), String> {
        if !reporter.is_current().await {
            return Err("held source clock reporter changed".into());
        }
        let mut hash = Sha256::new();
        hash.update(b"plurx/held-source-clock-reporter/v1\0");
        hash.update(self.digest.as_bytes());
        hash.update(reporter.digest.as_bytes());
        self.digest = hex::encode(hash.finalize());
        self.extend_stable_software_digest(
            b"plurx/finite-software/clock-reporter/v1\0",
            &[&reporter.digest],
        );
        let mut objects = self.objects.to_vec();
        objects.push(reporter.attestation_object());
        self.objects = objects.into();
        Ok(())
    }

    /// `text_burn` is the runtime cache a text burn's frozen Fontconfig
    /// environment is built under, or `None` for a recipe that burns no text.
    pub async fn capture(text_burn: Option<&std::path::Path>) -> Result<Self, String> {
        Self::capture_from(text_burn, None).await
    }

    /// `source_config` replaces the daemon's Fontconfig configuration for the
    /// live enumeration only; tests use it to stand up a known closure.
    pub(crate) async fn capture_from(
        text_burn: Option<&std::path::Path>,
        source_config: Option<&std::path::Path>,
    ) -> Result<Self, String> {
        let media = FRAGMENT_INDEX_ENGINE
            .get_or_init(fragment_index_engine_inner)
            .await;
        Self::capture_with_media(text_burn, source_config, media, None).await
    }

    /// The Source's capture: every child — the encoder's own version and
    /// dependency queries and, for a text burn, the Fontconfig enumeration
    /// and the frozen environment's proofs — runs as this Source operation's
    /// owned work, under its permit, deadline and cancellation. The frozen
    /// environment itself is the reference-counted directory the engine
    /// holds, so the last recipe holding it (the Source rendition, released
    /// at settlement) removes it.
    pub(crate) async fn capture_source(
        execution: &dyn CommandOutput,
        text_burn: Option<&std::path::Path>,
    ) -> Result<(Self, String), String> {
        // A Source cancellation/refusal cannot poison Local's cached snapshot.
        let (media, build) = fragment_index_engine_with_source(Some(execution)).await;
        Ok((
            Self::capture_with_media(text_burn, None, &media, Some(execution)).await?,
            build,
        ))
    }

    async fn capture_with_media(
        text_burn: Option<&std::path::Path>,
        source_config: Option<&std::path::Path>,
        media: &FragmentIndexEngine,
        execution: Option<&dyn CommandOutput>,
    ) -> Result<Self, String> {
        let mut charges = EngineAttestationCharges::default();
        if !media.usable {
            return Err("the encoder dependency closure could not be attested".to_owned());
        }
        let (media_current, media_elapsed) =
            engine_objects_are_current_batch(None, Arc::clone(&media.objects)).await;
        charges.add(
            EngineAttestationKind::Media,
            EngineAttestationPhase::Stat,
            media_elapsed,
        );
        if !media_current {
            charges.flush();
            return Err("the encoder dependency closure could not be attested".to_owned());
        }
        let process = encoded_process_identity();
        let mut digest = Sha256::new();
        digest.update(b"plurx/encoded-vod/engine-v1\0");
        digest.update(media.digest.as_bytes());
        digest.update(process.as_bytes());
        #[cfg(target_os = "linux")]
        let mut stable_software = finite_software_boot_id().map(|boot_id| {
            let mut hash = Sha256::new();
            hash.update(b"plurx/finite-software/engine/same-boot-v1\0");
            hash.update(boot_id.as_bytes());
            hash.update(media.digest.as_bytes());
            hash
        });
        #[cfg(not(target_os = "linux"))]
        let mut stable_software: Option<Sha256> = None;
        let mut objects = media.objects.to_vec();
        let mut font_objects: Vec<(std::path::PathBuf, String)> = Vec::new();
        let mut font_env = None;
        if let Some(root) = text_burn {
            // Fontconfig's closure is live configuration, unlike the process's
            // loaded media libraries. Probe it for every recipe capture so a
            // newly installed font or rule cannot reuse the old URI identity,
            // then freeze what it found so the producer can see nothing else.
            let enumeration = match font_render_engine_inner(
                source_config,
                execution,
                root,
                &mut charges,
            )
            .await
            {
                Ok(enumeration) => enumeration,
                Err(error) => {
                    charges.flush();
                    return Err(error);
                }
            };
            let fonts = &enumeration.engine;
            let (changed, elapsed) = changed_engine_object(Arc::clone(&fonts.objects)).await;
            charges.add(
                EngineAttestationKind::Font,
                EngineAttestationPhase::Stat,
                elapsed,
            );
            if let Some(changed) = changed {
                charges.flush();
                return Err(font_attestation_refused(&changed));
            }
            let versions: std::collections::HashMap<_, _> = fonts.objects.iter().cloned().collect();
            let (frozen, cost) = crate::fontenv::freeze(
                root,
                crate::fontenv::FontSources {
                    digest: &fonts.digest,
                    rules: &enumeration.rules,
                    fonts: &enumeration.fonts,
                    versions: &versions,
                    listing: &enumeration.listing,
                    search_path: enumeration.search_path.as_deref(),
                },
                execution,
            )
            .await;
            charges.add(
                EngineAttestationKind::Font,
                EngineAttestationPhase::Spawn,
                cost.spawn,
            );
            charges.add(
                EngineAttestationKind::Font,
                EngineAttestationPhase::Stat,
                cost.stat,
            );
            let frozen = match frozen {
                Ok(frozen) => frozen,
                Err(error) => {
                    charges.flush();
                    return Err(format!(
                        "the text burn's Fontconfig environment could not be frozen: {error}"
                    ));
                }
            };
            digest.update(frozen.digest().as_bytes());
            if let Some(stable) = stable_software.as_mut() {
                stable.update(frozen.digest().as_bytes());
            }
            font_objects = frozen.objects().to_vec();
            font_env = Some(frozen);
        }
        charges.flush();
        objects.sort_by(|left, right| left.0.cmp(&right.0));
        objects.dedup_by(|left, right| left.0 == right.0 && left.1 == right.1);
        font_objects.sort_by(|left, right| left.0.cmp(&right.0));
        font_objects.dedup_by(|left, right| left.0 == right.0 && left.1 == right.1);
        Ok(Self {
            digest: hex::encode(digest.finalize()),
            process_identity: process.to_owned(),
            stable_software_digest: stable_software.map(|hash| hex::encode(hash.finalize())),
            objects: objects.into(),
            font_objects: font_objects.into(),
            font_env,
        })
    }

    /// Re-attest every input which can change the bytes emitted under this
    /// recipe. A text burn is not re-enumerated: its producer reads only the
    /// frozen environment, so a font or rule installed since capture cannot
    /// reach it, and a replaced, removed or edited object of the environment
    /// changes a captured version.
    #[cfg(test)]
    pub async fn is_current(&self) -> bool {
        self.is_current_charged(None).await.0
    }

    /// Attest the recipe's encoder executable in the same blocking batch as
    /// the dependency closure it belongs to.
    ///
    /// The executable used to be statted inline by the caller, ahead of this
    /// batch and short-circuiting it, which left one synchronous
    /// `std::fs::metadata` on a runtime worker on every producer launch and
    /// every segment materialisation — for non-burn renditions as well as
    /// burn ones. Folding the pair in costs one `PathBuf`/`String` clone per
    /// check and leaves the whole attestation as one blocking task. The
    /// answer is unchanged: the batch compares versions with `all`, which
    /// short-circuits on the executable exactly as the caller's `||` did.
    pub async fn is_current_with_executable(&self, executable: &EncodedExecutable) -> bool {
        let object = Some(executable.attestation_object());
        if executable.linux_binding.is_none() {
            return self.is_current_charged(object).await.0;
        }
        self.is_current_charged_with_linux(object, executable.linux_binding.clone())
            .await
            .0
    }

    /// The answer plus what it charged the histogram. Tests read the charges
    /// directly so the series a check attributes its cost to can be pinned
    /// without racing other tests on the process-wide counters.
    async fn is_current_charged(
        &self,
        executable: Option<(std::path::PathBuf, String)>,
    ) -> (bool, EngineAttestationCharges) {
        self.is_current_charged_with_linux(executable, None).await
    }

    async fn is_current_charged_with_linux(
        &self,
        executable: Option<(std::path::PathBuf, String)>,
        linux_binding: Option<plurx_core::transcode::LinuxDolbyExecutionBinding>,
    ) -> (bool, EngineAttestationCharges) {
        let mut charges = EngineAttestationCharges::default();
        let (media_current, media_elapsed) = engine_objects_are_current_batch_with_linux(
            executable,
            Arc::clone(&self.objects),
            linux_binding,
        )
        .await;
        charges.add(
            EngineAttestationKind::Media,
            EngineAttestationPhase::Stat,
            media_elapsed,
        );
        if !media_current {
            charges.flush();
            return (false, charges);
        }
        if self.font_env.is_none() {
            charges.flush();
            return (true, charges);
        }

        // One stat batch and no child: the frozen environment cannot gain
        // inputs, so there is nothing for `fc-list` to find.
        let (fonts_current, fonts_elapsed) =
            engine_objects_are_current_batch(None, Arc::clone(&self.font_objects)).await;
        charges.add(
            EngineAttestationKind::Font,
            EngineAttestationPhase::Stat,
            fonts_elapsed,
        );
        charges.flush();
        (fonts_current, charges)
    }

    /// What a producer running this recipe adds to its environment: a text
    /// burn names its frozen Fontconfig sysroot and root configuration, so
    /// libass resolves fonts from the captured environment and nothing
    /// else. Child-local, like `configure_ffmpeg_runtime`'s cache; the
    /// daemon's own environment and every other child are untouched.
    pub(crate) fn child_env(&self) -> Vec<(&'static str, &std::ffi::OsStr)> {
        self.font_env
            .iter()
            .flat_map(|environment| environment.child_env())
            .collect()
    }

    pub(crate) fn font_digest(&self) -> Option<&str> {
        self.font_env
            .as_ref()
            .map(|environment| environment.digest())
    }

    #[cfg(test)]
    pub(crate) fn font_environment(&self) -> Option<&Arc<crate::fontenv::FontEnvironment>> {
        self.font_env.as_ref()
    }

    #[cfg(test)]
    pub(crate) async fn is_current_charged_for_test(
        &self,
    ) -> (bool, Vec<(&'static str, &'static str, usize)>) {
        let (current, charges) = self.is_current_charged(None).await;
        (current, charges.charged())
    }

    pub fn process_identity(&self) -> &str {
        &self.process_identity
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn stable_software_digest(&self) -> Option<&str> {
        self.stable_software_digest.as_deref()
    }

    fn extend_stable_software_digest(&mut self, domain: &[u8], values: &[&str]) {
        if let Some(previous) = self.stable_software_digest.as_mut() {
            let mut hash = Sha256::new();
            hash.update(domain);
            hash.update(previous.as_bytes());
            for value in values {
                hash.update((value.len() as u64).to_le_bytes());
                hash.update(value.as_bytes());
            }
            *previous = hex::encode(hash.finalize());
        }
    }

    #[cfg(test)]
    pub(crate) async fn capture_test_objects(
        paths: &[std::path::PathBuf],
        process: &str,
    ) -> Result<Self, String> {
        let mut digest = Sha256::new();
        digest.update(b"plurx/encoded-vod/test-engine\0");
        digest.update(process.as_bytes());
        #[cfg(target_os = "linux")]
        let mut stable_software = finite_software_boot_id().map(|boot_id| {
            let mut hash = Sha256::new();
            hash.update(b"plurx/finite-software/test-engine/same-boot-v1\0");
            hash.update(boot_id.as_bytes());
            hash
        });
        #[cfg(not(target_os = "linux"))]
        let mut stable_software: Option<Sha256> = None;
        let mut objects = Vec::new();
        for path in paths {
            let (object_digest, version) = hash_engine_object(path).await?;
            digest.update(&object_digest);
            if let Some(stable) = stable_software.as_mut() {
                stable.update(&object_digest);
            }
            objects.push((
                path.clone(),
                pinned_engine_object_version(&version, &hex::encode(&object_digest)),
            ));
        }
        Ok(Self {
            digest: hex::encode(digest.finalize()),
            process_identity: process.to_owned(),
            stable_software_digest: stable_software.map(|hash| hex::encode(hash.finalize())),
            objects: objects.into(),
            font_objects: Vec::new().into(),
            font_env: None,
        })
    }
}

/// A process generation is intentionally part of every encoded rendition key.
/// VOD serving also persists this value beside encoded media so startup can
/// distinguish obsolete generations from copy renditions without guessing
/// from directory names.
pub(crate) fn encoded_process_identity() -> &'static str {
    ENCODED_PROCESS_IDENTITY
        .get_or_init(|| uuid::Uuid::new_v4().to_string())
        .as_str()
}

/// The finite software profile may reuse an attested engine only within this
/// kernel boot. Missing or malformed boot identity leaves its stable identity
/// unavailable; legacy process-scoped encoded work is unaffected.
#[cfg(target_os = "linux")]
fn finite_software_boot_id() -> Option<uuid::Uuid> {
    let text = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    (text.len() <= 64)
        .then(|| uuid::Uuid::parse_str(text.trim()).ok())
        .flatten()
}

/// Digest the executable bytes and its complete self/dependency reports once
/// per daemon. Fragment indexes compare copied sample sizes, so two nominally
/// equal ffmpeg versions are not interchangeable unless the actual engine is.
pub async fn fragment_index_engine_digest() -> String {
    FRAGMENT_INDEX_ENGINE
        .get_or_init(fragment_index_engine_inner)
        .await
        .digest
        .clone()
}

/// Fail closed if the configured executable or any loaded dependency has
/// changed since the daemon established the cache-key digest. Callers check
/// both before spawning and before publication, so an in-place engine upgrade
/// cannot emit bytes under the retired identity; restart establishes a new
/// digest and keyspace.
pub async fn fragment_index_engine_is_current() -> bool {
    let engine = FRAGMENT_INDEX_ENGINE
        .get_or_init(fragment_index_engine_inner)
        .await;
    fragment_index_engine_snapshot_is_current(engine).await
}

async fn fragment_index_engine_snapshot_is_current(engine: &FragmentIndexEngine) -> bool {
    if !engine.usable {
        return false;
    }
    let (current, elapsed) =
        engine_objects_are_current_batch(None, Arc::clone(&engine.objects)).await;
    observe_engine_attestation(
        EngineAttestationKind::Media,
        EngineAttestationPhase::Stat,
        elapsed,
    );
    current
}

fn pinned_engine_object_version(version: &str, digest: &str) -> String {
    format!("{version}|sha256:{digest}")
}

/// The metadata identity of an engine object, with any pinned digest removed.
fn engine_object_metadata_version(expected: &str) -> &str {
    expected
        .split_once("|sha256:")
        .map_or(expected, |(version, _)| version)
}

#[cfg(unix)]
fn engine_metadata_has_settled(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(seconds), Ok(nanoseconds)) = (
        u64::try_from(metadata.ctime()),
        u32::try_from(metadata.ctime_nsec()),
    ) else {
        return false;
    };
    if nanoseconds >= 1_000_000_000 {
        return false;
    }
    std::time::SystemTime::UNIX_EPOCH
        .checked_add(Duration::new(seconds, nanoseconds))
        .and_then(|stamp| std::time::SystemTime::now().duration_since(stamp).ok())
        .is_some_and(|age| age >= Duration::from_secs(2))
}

#[cfg(not(unix))]
fn engine_metadata_has_settled(_: &std::fs::Metadata) -> bool {
    true
}

fn engine_object_is_current(path: &std::path::Path, expected: &str) -> bool {
    let (version, digest) = expected
        .split_once("|sha256:")
        .map_or((expected, None), |(version, digest)| {
            (version, Some(digest))
        });
    if engine_path_version(path).ok().as_deref() != Some(version) {
        return false;
    }
    let Some(expected_digest) = digest else {
        return true;
    };
    if let Some(cached) = cached_engine_digest(path, version) {
        return hex::encode(cached) == expected_digest;
    }
    // Timestamp updates can be coalesced for a newly written object. Until
    // a hash was taken outside that window, publication checks its pinned
    // bytes as well as metadata. Installed, settled binaries keep the cheap
    // metadata-only path.
    let verify = || -> Option<bool> {
        use std::io::Read;
        let mut file = std::fs::File::open(path).ok()?;
        let before = file.metadata().ok()?;
        let settled_before_read = engine_metadata_has_settled(&before);
        if before.len() > ENGINE_OBJECT_MAX_BYTES {
            return Some(false);
        }
        let mut hash = Sha256::new();
        let mut buffer = [0_u8; 256 * 1024];
        let mut count = 0_u64;
        loop {
            let read = file.read(&mut buffer).ok()?;
            if read == 0 {
                break;
            }
            count += read as u64;
            if count > ENGINE_OBJECT_MAX_BYTES {
                return Some(false);
            }
            hash.update(&buffer[..read]);
        }
        let after = file.metadata().ok()?;
        if engine_path_version(path).ok().as_deref() != Some(version) {
            return Some(false);
        }
        #[cfg(unix)]
        if engine_object_version(&after).ok().as_deref() != Some(version) {
            return Some(false);
        }
        let actual = hash.finalize().to_vec();
        if hex::encode(&actual) != expected_digest {
            return Some(false);
        }
        remember_engine_digest(path, version, &actual, settled_before_read);
        Some(true)
    };
    verify().unwrap_or(false)
}

fn engine_objects_are_current(objects: &[(std::path::PathBuf, String)]) -> bool {
    objects
        .iter()
        .all(|(path, expected)| engine_object_is_current(path, expected))
}

/// [`engine_objects_are_current`] for a caller that must say what changed:
/// the first object that is no longer the captured one, with the reason.
async fn changed_engine_object(
    objects: Arc<[(std::path::PathBuf, String)]>,
) -> (Option<String>, Duration) {
    let started = Instant::now();
    let changed = tokio::task::spawn_blocking(move || {
        objects
            .iter()
            .find(|(path, expected)| !engine_object_is_current(path, expected))
            .map(|(path, _)| match engine_path_version(path) {
                Ok(_) => format!("{} changed while it was being attested", path.display()),
                Err(error) => error,
            })
    })
    .await
    .unwrap_or_else(|error| Some(format!("font object recheck task failed: {error}")));
    (changed, started.elapsed())
}

/// Every refusal of a text burn's live font closure names the step that
/// failed and why, so the log can tell a tool that never ran from a file that
/// changed. The caller refuses the burn; unattested fonts are never used.
fn font_attestation_refused(cause: &str) -> String {
    format!("Fontconfig rules and resolved font files could not be attested: {cause}")
}

/// Run the same fail-closed identity comparison away from runtime workers.
/// A cold or remote dependency can make `metadata` block, and this check is
/// paid before every encoded segment is published.
///
/// `extra` is an object that is not part of the captured list — today the
/// recipe's encoder executable — checked first and inside the same blocking
/// task, so no caller has to stat it on a runtime worker. It reports its
/// elapsed time rather than observing, because one attestation is several of
/// these batches and the histogram is charged once for the whole check.
pub(crate) async fn engine_objects_are_current_batch(
    extra: Option<(std::path::PathBuf, String)>,
    objects: Arc<[(std::path::PathBuf, String)]>,
) -> (bool, Duration) {
    engine_objects_are_current_batch_with_linux(extra, objects, None).await
}

async fn engine_objects_are_current_batch_with_linux(
    extra: Option<(std::path::PathBuf, String)>,
    objects: Arc<[(std::path::PathBuf, String)]>,
    linux_binding: Option<plurx_core::transcode::LinuxDolbyExecutionBinding>,
) -> (bool, Duration) {
    let started = Instant::now();
    let current = tokio::task::spawn_blocking(move || {
        if let Some((path, expected)) = extra {
            if !engine_object_is_current(&path, &expected) {
                return false;
            }
        }
        engine_objects_are_current(&objects)
            && linux_binding.as_ref().is_none_or(|binding| {
                binding
                    .objects()
                    .iter()
                    .all(linux_execution_object_is_current)
            })
    })
    .await
    .unwrap_or(false);
    (current, started.elapsed())
}

fn linux_execution_object_is_current(object: &plurx_core::transcode::LinuxExecutionObject) -> bool {
    object.is_current()
}

async fn fragment_index_engine_inner() -> FragmentIndexEngine {
    fragment_index_engine_with_source(None).await.0
}
async fn fragment_index_engine_with_source(
    execution: Option<&dyn CommandOutput>,
) -> (FragmentIndexEngine, String) {
    let probe_started = Instant::now();
    let bin = ffmpeg_bin();
    let resolved = resolve_executable_path(&bin);
    let mut digest = Sha256::new();
    digest.update(b"plurx/fragment-index/engine\0");
    let mut usable = true;
    let mut objects = Vec::new();

    let version_output = {
        let mut command = tokio::process::Command::new(&bin);
        command.arg("-version");
        match execution {
            Some(execution) => execution.output(command, 1024 * 1024).await,
            None => bounded_command_output(command).await,
        }
    };
    let build = version_output
        .as_ref()
        .ok()
        .and_then(|output| std::str::from_utf8(&output.stdout).ok())
        .and_then(|text| text.lines().find(|line| !line.trim().is_empty()))
        .map_or_else(
            || format!("{bin} (version unavailable)"),
            |line| format!("{bin} ({line})"),
        );
    match version_output {
        Ok(output) => {
            digest.update((output.stdout.len() as u64).to_be_bytes());
            digest.update(output.stdout);
            digest.update((output.stderr.len() as u64).to_be_bytes());
            digest.update(output.stderr);
        }
        Err(error) => {
            usable = false;
            digest.update(error.as_bytes());
        }
    }

    #[cfg(target_os = "linux")]
    let dependency_probe = resolved.as_ref().map(|path| ("ldd", path));
    #[cfg(target_os = "macos")]
    let dependency_probe = resolved.as_ref().map(|path| ("otool", path));
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let dependency_probe: Option<(&str, &std::path::PathBuf)> = None;
    let mut dependency_paths = Vec::new();
    if let Some((tool, path)) = dependency_probe {
        let mut command = tokio::process::Command::new(tool);
        #[cfg(target_os = "macos")]
        command.arg("-L");
        command.arg(path);
        let output = match execution {
            Some(execution) => execution.output(command, 1024 * 1024).await,
            None => bounded_command_output(command).await,
        };
        match output {
            Ok(output) => {
                let stdout = normalized_dependency_report(&output.stdout);
                match dependency_paths_from_report(&stdout) {
                    Ok(paths) => dependency_paths = paths,
                    Err(error) => {
                        usable = false;
                        digest.update(error.as_bytes());
                    }
                }
            }
            Err(error) => {
                usable = false;
                digest.update(error.as_bytes());
            }
        }
    } else {
        usable = false;
    }
    observe_engine_attestation(
        EngineAttestationKind::Media,
        EngineAttestationPhase::Spawn,
        probe_started.elapsed(),
    );

    if let Some(path) = resolved {
        dependency_paths.push(path);
    } else {
        usable = false;
    }
    dependency_paths.sort();
    dependency_paths.dedup();
    let mut object_digests = Vec::new();
    for path in dependency_paths {
        match hash_engine_object(&path).await {
            Ok((object_digest, version)) => {
                objects.push((
                    path,
                    pinned_engine_object_version(&version, &hex::encode(&object_digest)),
                ));
                object_digests.push(object_digest);
            }
            Err(error) => {
                #[cfg(target_os = "macos")]
                if dyld_shared_cache_path(&path) {
                    // Current macOS stores system dylibs in the dyld shared
                    // cache rather than at the install names printed by
                    // `otool`. Those bytes cannot be opened individually;
                    // the install name and reported dylib version are already
                    // in the normalized dependency report, while the encoded
                    // identity is additionally process-local so an OS update
                    // can never resurrect this key after restart.
                    digest.update(b"dyld-shared-cache\0");
                    digest.update(path.as_os_str().as_encoded_bytes());
                    continue;
                }
                #[cfg(not(target_os = "macos"))]
                let _ = &path;
                usable = false;
                digest.update(error.as_bytes());
            }
        }
    }
    object_digests.sort();
    for object_digest in object_digests {
        digest.update((object_digest.len() as u64).to_be_bytes());
        digest.update(object_digest);
    }
    (
        FragmentIndexEngine {
            digest: hex::encode(digest.finalize()),
            objects: objects.into(),
            usable,
        },
        build,
    )
}

/// What a Fontconfig enumeration found.
struct FontEnumeration {
    search_path: Option<std::ffi::OsString>,
    engine: FragmentIndexEngine,
    /// Every loaded configuration file, in the order `fc-conflist` reports
    /// it: the order each *finished* loading, root last. That is not the
    /// order its rules apply (see `fontenv`), so the freeze only compares it.
    rules: Vec<std::path::PathBuf>,
    /// Every font file `fc-list` named, sorted and unique.
    fonts: Vec<std::path::PathBuf>,
    /// The raw `fc-list` answer, one line per face.
    listing: String,
}

/// A Fontconfig tool run under the font probe budget, answering its stdout.
pub(crate) async fn font_probe_output(
    command: tokio::process::Command,
    execution: Option<&dyn CommandOutput>,
) -> Result<Vec<u8>, String> {
    match execution {
        // A Source capture's Fontconfig child is that Source operation's own
        // owned work, never an unowned capability probe.
        Some(execution) => execution
            .output(command, ENGINE_PROBE_MAX_BYTES as usize)
            .await
            .map(|output| output.stdout),
        None => bounded_command_output_with_timeout(command, FONT_ENGINE_PROBE_TIMEOUT)
            .await
            .map(|output| output.stdout),
    }
}

/// Charges its two costs apart, and whether or not it succeeds: the
/// `fc-list`/`fc-conflist` children and the stat loop over what they named.
async fn font_render_engine_inner(
    source_config: Option<&std::path::Path>,
    execution: Option<&dyn CommandOutput>,
    runtime_cache: &std::path::Path,
    charges: &mut EngineAttestationCharges,
) -> Result<FontEnumeration, String> {
    let probe_started = Instant::now();
    let mut digest = Sha256::new();
    digest.update(b"plurx/font-render/engine-v1\0");
    let mut paths = Vec::new();
    let mut rules: Vec<std::path::PathBuf> = Vec::new();

    let live = crate::fontenv::live_config(source_config)?;
    let list_bin = crate::fontenv::tool_bin("fc-list");
    let conflist_bin = crate::fontenv::tool_bin("fc-conflist");
    let mut font_list = tokio::process::Command::new(&list_bin);
    font_list.arg(crate::fontenv::FONT_LISTING_FORMAT);
    let mut configuration = tokio::process::Command::new(&conflist_bin);
    live.apply(&mut font_list);
    live.apply(&mut configuration);
    if cfg!(target_os = "macos") {
        crate::producer_spawn::configure_ffmpeg_runtime(&mut font_list, runtime_cache);
        crate::producer_spawn::configure_ffmpeg_runtime(&mut configuration, runtime_cache);
        // The exact bundled query implementations are part of the same font
        // authority as the rule and face bytes, not an incidental PATH tool.
        for bin in [&list_bin, &conflist_bin] {
            if std::path::Path::new(bin).is_absolute() {
                paths.push(std::path::PathBuf::from(bin));
            }
        }
    }
    let mut charge_spawn = || {
        charges.add(
            EngineAttestationKind::Font,
            EngineAttestationPhase::Spawn,
            probe_started.elapsed(),
        );
    };
    let stdout = font_probe_output(font_list, execution)
        .await
        .map_err(|error| {
            charge_spawn();
            font_attestation_refused(&format!("fc-list: {error}"))
        })?;
    digest.update((stdout.len() as u64).to_be_bytes());
    digest.update(&stdout);
    let listing = String::from_utf8_lossy(&stdout).into_owned();
    let mut fonts: Vec<std::path::PathBuf> = listing
        .lines()
        .filter_map(|line| line.split('\t').next())
        .filter(|path| path.starts_with('/'))
        .map(std::path::PathBuf::from)
        .collect();
    fonts.sort();
    fonts.dedup();
    paths.extend(fonts.iter().cloned());

    let configured = font_probe_output(configuration, execution).await;
    charge_spawn();
    let stdout =
        configured.map_err(|error| font_attestation_refused(&format!("fc-conflist: {error}")))?;
    // fc-conflist also reports available but inactive rules. Those files are
    // not consumed by this authority and may appear when a build prefix or
    // system inventory changes. Bind only the ordered active rows; their paths
    // and versions remain attested below.
    hash_active_font_configuration(&mut digest, &stdout);
    for rule in String::from_utf8_lossy(&stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("+ "))
        .filter_map(|line| line.split_once(": ").map(|(path, _)| path))
        .filter(|path| path.starts_with('/'))
        .map(std::path::PathBuf::from)
    {
        if !rules.contains(&rule) {
            rules.push(rule);
        }
    }
    paths.extend(rules.iter().cloned());

    paths.sort();
    paths.dedup();
    if paths.is_empty() {
        return Err(font_attestation_refused("no font inputs discovered"));
    }
    let (versions, stat_elapsed) = font_object_versions(paths).await;
    charges.add(
        EngineAttestationKind::Font,
        EngineAttestationPhase::Stat,
        stat_elapsed,
    );
    let objects = versions.objects;
    let mut object_digests = versions.object_digests;
    if let Some(error) = versions.errors.first() {
        return Err(font_attestation_refused(error));
    }
    object_digests.sort();
    for object_digest in object_digests {
        digest.update((object_digest.len() as u64).to_be_bytes());
        digest.update(object_digest);
    }
    Ok(FontEnumeration {
        search_path: live.search,
        engine: FragmentIndexEngine {
            digest: hex::encode(digest.finalize()),
            objects: objects.into(),
            usable: true,
        },
        rules,
        fonts,
        listing,
    })
}

fn hash_active_font_configuration(digest: &mut Sha256, stdout: &[u8]) {
    digest.update(b"plurx/font-render/active-configuration-v1\0");
    for line in stdout.split(|byte| *byte == b'\n') {
        if line.starts_with(b"+ ") {
            digest.update((line.len() as u64).to_be_bytes());
            digest.update(line);
        }
    }
}

struct FontObjectVersions {
    objects: Vec<(std::path::PathBuf, String)>,
    object_digests: Vec<Vec<u8>>,
    errors: Vec<String>,
}

async fn font_object_versions(paths: Vec<std::path::PathBuf>) -> (FontObjectVersions, Duration) {
    font_object_versions_observed(paths, || {}).await
}

/// Reports its elapsed time rather than observing it: it is one batch inside
/// a larger attestation, and the histogram is charged per attestation.
async fn font_object_versions_observed<F>(
    paths: Vec<std::path::PathBuf>,
    observe_task: F,
) -> (FontObjectVersions, Duration)
where
    F: FnOnce() + Send + 'static,
{
    let started = Instant::now();
    let result = tokio::task::spawn_blocking(move || {
        observe_task();
        let mut objects = Vec::new();
        let mut object_digests = Vec::new();
        let mut errors = Vec::new();
        for path in paths {
            match engine_path_version(&path) {
                Ok(version) => {
                    let mut identity = Sha256::new();
                    identity.update(path.as_os_str().as_encoded_bytes());
                    identity.update(version.as_bytes());
                    object_digests.push(identity.finalize().to_vec());
                    objects.push((path, version));
                }
                Err(error) => errors.push(error),
            }
        }
        FontObjectVersions {
            objects,
            object_digests,
            errors,
        }
    })
    .await
    .unwrap_or_else(|error| FontObjectVersions {
        objects: Vec::new(),
        object_digests: Vec::new(),
        errors: vec![format!("font object stat task failed: {error}")],
    });
    (result, started.elapsed())
}

/// Every engine probe is a capability probe nobody is waiting on.
const ENGINE_PROBE: crate::process_control::ChildWork =
    crate::process_control::ChildWork::background("engine capability probe");

async fn bounded_command_output(command: tokio::process::Command) -> Result<BoundedOutput, String> {
    bounded_command_output_with_timeout(command, ENGINE_PROBE_TIMEOUT).await
}

async fn bounded_command_output_with_timeout(
    command: tokio::process::Command,
    timeout: Duration,
) -> Result<BoundedOutput, String> {
    bounded_command_output_with_limits(
        command,
        timeout,
        ENGINE_PROBE_MAX_BYTES,
        "engine probe",
        ENGINE_PROBE,
    )
    .await
}

async fn bounded_command_output_with_limits(
    command: tokio::process::Command,
    timeout: Duration,
    max_bytes: u64,
    label: &'static str,
    work: crate::process_control::ChildWork,
) -> Result<BoundedOutput, String> {
    bounded_command_output_cancellable(command, timeout, max_bytes, label, None, work).await
}

pub async fn bounded_command_output_cancellable(
    command: tokio::process::Command,
    timeout: Duration,
    max_bytes: u64,
    label: &'static str,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    work: crate::process_control::ChildWork,
) -> Result<BoundedOutput, String> {
    let outcome =
        bounded_command_capture_cancellable(command, timeout, max_bytes, label, cancel, work)
            .await?;
    if !outcome.status.success() {
        return Err(format!("{label} exited {}", outcome.status));
    }
    outcome.output
}

/// FFmpeg probe with explicit source descriptors and audited argument roles.
/// Legacy inheritance hooks cannot be combined with this API; the profile
/// preserves input checks and never qualifies source confinement.
///
/// An error is a child that never ran to an exit (it could not start, it
/// overran `timeout`, or it was cancelled); a child that exited, however it
/// exited, is the outcome, so the caller can tell what the input said apart
/// from what stopped the read.
pub(crate) async fn bounded_ffmpeg_output_descriptors_cancellable(
    command: tokio::process::Command,
    timeout: Duration,
    max_bytes: u64,
    label: &'static str,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    work: crate::process_control::ChildWork,
    descriptors: crate::producer_spawn::Descriptors,
) -> Result<BoundedCommandOutcome, String> {
    bounded_command_capture_descriptors_cancellable(
        command,
        timeout,
        max_bytes,
        label,
        cancel,
        work,
        Some((
            descriptors,
            crate::producer_spawn::ArgumentProfile::Ffmpeg { drm_device: None },
        )),
    )
    .await
}

pub(crate) async fn bounded_command_capture_cancellable(
    command: tokio::process::Command,
    timeout: Duration,
    max_bytes: u64,
    label: &'static str,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    work: crate::process_control::ChildWork,
) -> Result<BoundedCommandOutcome, String> {
    bounded_command_capture_descriptors_cancellable(
        command, timeout, max_bytes, label, cancel, work, None,
    )
    .await
}

async fn bounded_command_capture_descriptors_cancellable(
    command: tokio::process::Command,
    timeout: Duration,
    max_bytes: u64,
    label: &'static str,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    work: crate::process_control::ChildWork,
    descriptors: Option<(
        crate::producer_spawn::Descriptors,
        crate::producer_spawn::ArgumentProfile,
    )>,
) -> Result<BoundedCommandOutcome, String> {
    capture(
        command,
        Deadline::Total(timeout),
        max_bytes,
        label,
        cancel,
        work,
        descriptors,
    )
    .await
    .map_err(CaptureStop::into_message)
}

/// When a bounded child is given up on.
#[derive(Debug, Clone, Copy)]
enum Deadline {
    /// After this long, however it is doing.
    Total(Duration),
    /// After `stall` with no output, or after `ceiling` in all. A read of a
    /// slow source that keeps delivering is let finish; one that delivers
    /// nothing is stopped soon.
    Progress { stall: Duration, ceiling: Duration },
}

/// Why a bounded child was stopped before it exited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CaptureStop {
    /// It stopped delivering output, or overran its time: what a source on
    /// saturated storage looks like.
    Starved(String),
    /// It could not start, was cancelled, or its output could not be kept.
    Failed(String),
}

impl CaptureStop {
    pub(crate) fn into_message(self) -> String {
        match self {
            Self::Starved(why) | Self::Failed(why) => why,
        }
    }
}

/// [`bounded_command_output_cancellable`] with a progress deadline: the child
/// is stopped after `stall` with no output on stdout or stderr, or after
/// `ceiling` in all, and a stop says which kind it was.
pub(crate) async fn bounded_command_output_progressing(
    command: tokio::process::Command,
    stall: Duration,
    ceiling: Duration,
    max_bytes: u64,
    label: &'static str,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    work: crate::process_control::ChildWork,
) -> Result<BoundedOutput, CaptureStop> {
    let outcome = capture(
        command,
        Deadline::Progress { stall, ceiling },
        max_bytes,
        label,
        cancel,
        work,
        None,
    )
    .await?;
    if !outcome.status.success() {
        return Err(CaptureStop::Failed(format!(
            "{label} exited {}",
            outcome.status
        )));
    }
    outcome.output.map_err(CaptureStop::Failed)
}

async fn capture(
    mut command: tokio::process::Command,
    deadline: Deadline,
    max_bytes: u64,
    label: &'static str,
    cancel: Option<&tokio_util::sync::CancellationToken>,
    work: crate::process_control::ChildWork,
    descriptors: Option<(
        crate::producer_spawn::Descriptors,
        crate::producer_spawn::ArgumentProfile,
    )>,
) -> Result<BoundedCommandOutcome, CaptureStop> {
    if cancel.is_some_and(|token| token.is_cancelled()) {
        return Err(CaptureStop::Failed(format!("{label} cancelled")));
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    // A legacy tagged hook may install additional original descriptors; an
    // empty plan must never hide it. Untagged bounded helpers own only stdio.
    let legacy = plurx_core::process::source_lifetime::has_descriptor_handoff(command.as_std());
    if legacy && descriptors.is_some() {
        return Err(CaptureStop::Failed(
            "explicit probe descriptors cannot hide a legacy handoff".into(),
        ));
    }
    let manifest = if legacy {
        None
    } else {
        Some({
            let (descriptors, profile) = descriptors.unwrap_or_default();
            descriptors
                .prepare_with_profile(
                    &mut command,
                    crate::producer_spawn::ChildStdios::CAPTURED,
                    profile,
                )
                .map_err(|error| CaptureStop::Failed(error.to_string()))?
        })
    };
    let mut child = match &manifest {
        Some(manifest) => crate::producer_spawn::with_manifest(manifest, &mut command, |command| {
            plurx_core::process::spawn_job_reaped(command, work)
        }),
        None => plurx_core::process::spawn_job_reaped(&mut command, work),
    }
    .map_err(|error| CaptureStop::Failed(error.to_string()))?;
    drop((command, manifest));
    let stdout = child
        .take_stdout()
        .ok_or_else(|| CaptureStop::Failed(format!("{label} has no stdout")))?;
    let stderr = child
        .take_stderr()
        .ok_or_else(|| CaptureStop::Failed(format!("{label} has no stderr")))?;
    // Bytes the child has written on either pipe: its progress.
    let delivered = std::sync::atomic::AtomicU64::new(0);
    let stopped = {
        let collect = async {
            let (stdout, stderr, status) = tokio::join!(
                read_bounded_counting(stdout, max_bytes, label, &delivered),
                read_bounded_counting(stderr, max_bytes, label, &delivered),
                child.wait()
            );
            let status = status.map_err(|e| CaptureStop::Failed(e.to_string()))?;
            Ok(BoundedCommandOutcome {
                status,
                output: stdout.and_then(|stdout| {
                    stderr.map(|stderr| BoundedOutput {
                        stdout,
                        stderr: plurx_core::process::redact_loopback_capabilities(
                            &String::from_utf8_lossy(&stderr),
                        )
                        .into_bytes(),
                    })
                }),
            })
        };
        tokio::pin!(collect);
        tokio::select! {
            result = &mut collect => return result,
            stop = overrun(deadline, &delivered, label) => stop,
            () = async { match cancel { Some(token) => token.cancelled().await, None => std::future::pending().await } } => CaptureStop::Failed(format!("{label} cancelled")),
        }
    };
    // Keep the caller's admission alive until the child is reaped.
    child.kill().await.map_err(|error| {
        CaptureStop::Failed(format!(
            "{}; waiting for child: {error}",
            stopped.clone().into_message()
        ))
    })?;
    Err(stopped)
}

#[cfg_attr(not(test), allow(dead_code))]
async fn read_bounded(input: impl AsyncRead + Unpin) -> Result<Vec<u8>, String> {
    read_bounded_with_limit(input, ENGINE_PROBE_MAX_BYTES, "engine probe").await
}

/// Resolves when `deadline` is overrun: at once for a total deadline's
/// time, or when nothing was delivered for the stall time (checked four
/// times a stall, so a stop comes within 1.25 stalls of the last byte).
async fn overrun(
    deadline: Deadline,
    delivered: &std::sync::atomic::AtomicU64,
    label: &'static str,
) -> CaptureStop {
    match deadline {
        Deadline::Total(timeout) => {
            tokio::time::sleep(timeout).await;
            CaptureStop::Starved(format!(
                "{label} timed out after {} seconds",
                timeout.as_secs()
            ))
        }
        Deadline::Progress { stall, ceiling } => {
            match quiet_while_running(stall, Some(ceiling), delivered).await {
                Quiet::Stalled => CaptureStop::Starved(format!(
                    "{label} stalled: no output for {} seconds",
                    stall.as_secs()
                )),
                Quiet::Ceiling => CaptureStop::Starved(format!(
                    "{label} overran its ceiling of {} seconds",
                    ceiling.as_secs()
                )),
            }
        }
    }
}

/// How a running read ran out of time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Quiet {
    /// Nothing was delivered for the stall time.
    Stalled,
    /// It ran for its whole ceiling.
    Ceiling,
}

/// Resolves when a read has run `stall` with nothing added to `delivered`,
/// or `ceiling` in all, counting only time it was let run.
///
/// A source scan's owner pauses it when playback or pacing needs the disk
/// (`source_probe::run_source_admitted_probe`): its child is stopped, or its
/// input holds back reads, so it delivers nothing. That silence is the
/// owner's doing, not the disk's, and must not read as a starved disk. Only
/// a stretch between two looks at the owner, in which it neither asked for
/// a pause nor paused and resumed, counts. Outside an owner's scope every
/// stretch counts.
pub(crate) async fn quiet_while_running(
    stall: Duration,
    ceiling: Option<Duration>,
    delivered: &std::sync::atomic::AtomicU64,
) -> Quiet {
    let mut clock = RunningClock::new();
    let tick = stall / 4;
    let mut seen = delivered.load(std::sync::atomic::Ordering::Relaxed);
    let mut quiet_from = clock.advance();
    loop {
        tokio::time::sleep(tick).await;
        let running = clock.advance();
        let now = delivered.load(std::sync::atomic::Ordering::Relaxed);
        if now != seen {
            seen = now;
            quiet_from = running;
        } else if running.saturating_sub(quiet_from) >= stall {
            return Quiet::Stalled;
        }
        if ceiling.is_some_and(|ceiling| running >= ceiling) {
            return Quiet::Ceiling;
        }
    }
}

/// The time a read in a source owner's scope has been let run: wall time
/// less every stretch the owner spent asking for, or in, a pause.
struct RunningClock {
    owner: Option<plurx_core::process::bounded::SourcePauseController>,
    at: tokio::time::Instant,
    revision: u64,
    running: bool,
    total: Duration,
}

impl RunningClock {
    fn new() -> Self {
        let owner = plurx_core::process::bounded::source_pause_controller();
        let (revision, running) = Self::look(owner.as_ref());
        Self {
            owner,
            at: tokio::time::Instant::now(),
            revision,
            running,
            total: Duration::ZERO,
        }
    }

    fn look(owner: Option<&plurx_core::process::bounded::SourcePauseController>) -> (u64, bool) {
        owner.map_or((0, true), |owner| {
            let seen = owner.observation();
            (
                seen.revision,
                seen.phase == plurx_core::process::bounded::SourcePausePhase::Running,
            )
        })
    }

    /// Count the stretch since the last look if the owner let the read run
    /// throughout it: running at both ends, with no pause asked in between
    /// (each request is a new revision). Returns the running total.
    fn advance(&mut self) -> Duration {
        let at = tokio::time::Instant::now();
        let (revision, running) = Self::look(self.owner.as_ref());
        if self.running && running && revision == self.revision {
            self.total = self.total.saturating_add(at.duration_since(self.at));
        }
        (self.at, self.revision, self.running) = (at, revision, running);
        self.total
    }
}

/// [`read_bounded_with_limit`], adding every byte read to `delivered`.
///
/// Reads straight into the output's spare capacity. A read buffer held
/// across the `.await` would live in this future, and so in every bounded
/// command's future and its callers': a 64 KiB array here overflowed an
/// 8 MiB worker stack in debug builds.
async fn read_bounded_counting(
    input: impl AsyncRead + Unpin,
    max_bytes: u64,
    label: &'static str,
    delivered: &std::sync::atomic::AtomicU64,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let mut input = input.take(max_bytes + 1);
    loop {
        bytes.reserve(8 * 1024);
        let read = input
            .read_buf(&mut bytes)
            .await
            .map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        delivered.fetch_add(read as u64, std::sync::atomic::Ordering::Relaxed);
    }
    if bytes.len() as u64 > max_bytes {
        // Name the bound. The last time this fired it read as "could not probe
        // ffmpeg", which sent three people looking for a missing binary.
        return Err(format!(
            "{label} exceeded its output bound of {max_bytes} bytes"
        ));
    }
    Ok(bytes)
}

/// Digests of engine objects keyed by path and the cheap object version
/// (`engine_object_version`: device, inode, size, mtime and ctime). The same
/// version identity already decides whether a hash raced a replacement, so a
/// settled version can reuse the hash. A newly changed file is rehashed until
/// timestamp coalescing can no longer hide an immediate write. The key set is the
/// resolved encoder and its loaded dependencies, so it stays small.
/// Digest per engine object path, tagged with the object version it was taken at.
type EngineObjectDigests =
    std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, (String, Vec<u8>, bool)>>;
static ENGINE_OBJECT_DIGESTS: std::sync::LazyLock<EngineObjectDigests> =
    std::sync::LazyLock::new(Default::default);

fn cached_engine_digest(path: &std::path::Path, version: &str) -> Option<Vec<u8>> {
    ENGINE_OBJECT_DIGESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(path)
        .filter(|(cached, _, settled)| *settled && cached == version)
        .map(|(_, digest, _)| digest.clone())
}

fn remember_engine_digest(path: &std::path::Path, version: &str, digest: &[u8], settled: bool) {
    ENGINE_OBJECT_DIGESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(
            path.to_owned(),
            (version.to_owned(), digest.to_vec(), settled),
        );
}

/// SHA-256 of one engine object plus its object version. Only the first
/// capture of an object version reads the bytes; every start path captures
/// the executable several times, and hashing a ~100 MB binary each time cost
/// seconds of disk read per playback start.
async fn hash_engine_object(path: &std::path::Path) -> Result<(Vec<u8>, String), String> {
    #[cfg(unix)]
    let metadata = tokio::fs::metadata(path)
        .await
        .map_err(|error| format!("stat {}: {error}", path.display()))?;
    #[cfg(windows)]
    let source = {
        let source_path = path.to_owned();
        tokio::task::spawn_blocking(move || {
            plurx_core::fs_secure::open_read_nofollow_blocking(&source_path)
        })
        .await
        .map_err(|error| format!("engine open task failed: {error}"))?
        .map_err(|error| format!("open {}: {error}", path.display()))?
    };
    #[cfg(windows)]
    let metadata = source
        .metadata()
        .map_err(|error| format!("stat {}: {error}", path.display()))?;
    if metadata.len() > ENGINE_OBJECT_MAX_BYTES {
        return Err(format!(
            "engine object {} exceeds size bound",
            path.display()
        ));
    }
    #[cfg(unix)]
    let version = engine_object_version(&metadata)?;
    #[cfg(windows)]
    let version = windows_engine_object_version(&source)?;
    let settled_before_read = engine_metadata_has_settled(&metadata);
    if let Some(digest) = cached_engine_digest(path, &version) {
        return Ok((digest, version));
    }
    #[cfg(unix)]
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|error| format!("open {}: {error}", path.display()))?;
    #[cfg(windows)]
    let mut file = tokio::fs::File::from_std(
        source
            .try_clone()
            .map_err(|error| format!("clone engine object {}: {error}", path.display()))?,
    );
    let mut object = Sha256::new();
    let mut buffer = vec![0_u8; 256 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .await
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        object.update(&buffer[..read]);
    }
    #[cfg(unix)]
    let after = file
        .metadata()
        .await
        .map_err(|error| format!("re-stat {}: {error}", path.display()))?;
    #[cfg(unix)]
    let after_version = engine_object_version(&after)?;
    #[cfg(windows)]
    let after_version = windows_engine_object_version(&source)?;
    if after_version != version {
        return Err(format!(
            "engine object {} changed while hashing",
            path.display()
        ));
    }
    let digest = object.finalize().to_vec();
    remember_engine_digest(path, &version, &digest, settled_before_read);
    Ok((digest, version))
}

pub(crate) fn engine_path_version(path: &std::path::Path) -> Result<String, String> {
    #[cfg(unix)]
    {
        let metadata =
            std::fs::metadata(path).map_err(|error| format!("stat {}: {error}", path.display()))?;
        engine_object_version(&metadata)
    }
    #[cfg(windows)]
    {
        let file = plurx_core::fs_secure::open_read_nofollow_blocking(path)
            .map_err(|error| format!("open {}: {error}", path.display()))?;
        windows_engine_object_version(&file)
    }
}

#[cfg(unix)]
fn engine_object_version_from_identity(
    identity: plurx_core::source_identity::SourceIdentity,
) -> String {
    // The finite engine cache predates the source namespace's `s1:` prefix.
    // Project the SAME observed stat identity into its existing seven-field
    // namespace; this performs no reopen, attestation or native settlement.
    format!(
        "{}:{}:{}:{}:{}:{}:{}",
        identity.dev,
        identity.ino,
        identity.size,
        identity.mtime,
        identity.mtime_nsec,
        identity.ctime,
        identity.ctime_nsec
    )
}

#[cfg(unix)]
fn engine_object_version(metadata: &std::fs::Metadata) -> Result<String, String> {
    Ok(engine_object_version_from_identity(
        plurx_core::source_identity::SourceIdentity::from_metadata(metadata),
    ))
}

#[cfg(windows)]
fn windows_engine_object_version(file: &std::fs::File) -> Result<String, String> {
    let identity =
        plurx_core::fs_secure::local_file_identity(file).map_err(|error| error.to_string())?;
    Ok(format!(
        "{}:{}:{}:{}:{}:{}",
        identity.device,
        identity.inode,
        identity.inode_high,
        identity.size,
        identity.changed_seconds,
        identity.changed_nanoseconds
    ))
}

#[cfg(target_os = "linux")]
fn dependency_paths_from_report(report: &[u8]) -> Result<Vec<std::path::PathBuf>, String> {
    let mut paths = Vec::new();
    for line in String::from_utf8_lossy(report).lines() {
        if line.contains("=> not found") {
            return Err(format!("unresolved ffmpeg dependency: {}", line.trim()));
        }
        let trimmed = line.trim();
        let candidate = trimmed
            .split_once("=>")
            .map(|(_, rest)| rest.trim())
            .unwrap_or(trimmed)
            .split_whitespace()
            .next()
            .unwrap_or_default();
        if candidate.starts_with('/') {
            paths.push(
                std::fs::canonicalize(candidate)
                    .map_err(|error| format!("resolve dependency {candidate}: {error}"))?,
            );
        }
    }
    Ok(paths)
}

#[cfg(target_os = "macos")]
fn dependency_paths_from_report(report: &[u8]) -> Result<Vec<std::path::PathBuf>, String> {
    String::from_utf8_lossy(report)
        .lines()
        .skip(1)
        .map(|line| {
            let candidate = line.split_whitespace().next().unwrap_or_default();
            if !candidate.starts_with('/') {
                return Err(format!("unresolved ffmpeg dependency: {candidate}"));
            }
            let path = std::path::PathBuf::from(candidate);
            if dyld_shared_cache_path(&path) {
                Ok(path)
            } else {
                std::fs::canonicalize(candidate)
                    .map_err(|error| format!("resolve dependency {candidate}: {error}"))
            }
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn dyld_shared_cache_path(path: &std::path::Path) -> bool {
    path.starts_with("/System/Library/") || path.starts_with("/usr/lib/")
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn dependency_paths_from_report(_report: &[u8]) -> Result<Vec<std::path::PathBuf>, String> {
    Err("dependency attestation is unavailable on this platform".to_owned())
}

/// Linux ldd appends ASLR load addresses to otherwise stable dependency
/// identities. They differ per invocation and would make equal nodes compute
/// different cache keys, so retain the complete report except those runtime
/// addresses. macOS otool output passes through unchanged.
fn normalized_dependency_report(report: &[u8]) -> Vec<u8> {
    String::from_utf8_lossy(report)
        .lines()
        .map(|line| {
            line.rsplit_once(" (0x")
                .filter(|(_, suffix)| suffix.ends_with(')'))
                .map_or(line, |(identity, _)| identity)
        })
        .collect::<Vec<_>>()
        .join("\n")
        .into_bytes()
}

/// Ask this ffmpeg one question and hand back what it said.
///
/// The thin shell around the subprocess: everything that *decides* anything
/// from the answer is a pure function below, so a missing binary and a build
/// without a feature are classified by tested code rather than by the spawn.
pub(crate) async fn probe_ffmpeg(args: &[&str]) -> Result<String, String> {
    let mut command = tokio::process::Command::new(ffmpeg_bin());
    command.args(args);
    match bounded_command_output(command).await {
        Ok(out) => Ok(merged_output(&out.stdout, &out.stderr)),
        Err(error) => Err(error),
    }
}

/// Classify a `-bsfs` listing, including the case where it never arrived.
///
/// A build that could not be asked is treated exactly like one that answered
/// "no": the remux path must not attempt a filter it has no evidence for.
fn dovi_from_probe(probe: Result<String, String>) -> bool {
    let found = match &probe {
        Ok(list) => declares_bsf(list, "dovi_rpu"),
        Err(e) => {
            tracing::warn!(error = %e, "could not probe ffmpeg for bitstream filters");
            false
        }
    };
    if found {
        tracing::info!(
            "ffmpeg has dovi_rpu: Dolby Vision sources remux to their HDR10 base \
             for browsers that cannot decode DV"
        );
    } else {
        tracing::warn!(
            "this ffmpeg has no dovi_rpu bitstream filter (added in 7.1), so a Dolby \
             Vision configuration cannot be removed from a remux — browsers that \
             don't decode DV (Chrome does not; Safari does) will be given a \
             re-encode instead of the source video. Upgrade ffmpeg to 7.1+ to \
             stream those files untouched"
        );
    }
    found
}

/// Can this ffmpeg strip a Dolby Vision configuration (`dovi_rpu`, added in
/// 7.1)?
///
/// **Asked of the binary, not of its version string.** The version heuristic
/// it replaces was a proxy for the capability, and a proxy is exactly what
/// nobody can check from the outside: a Dolby Vision film that played at
/// 1080p in Chrome and untouched in Safari could not be explained without
/// someone shelling into the server, because the one fact that decided it —
/// "does this build have dovi_rpu" — was inferred rather than observed. It is
/// observed now, once, at startup (PERF-PLAN §9: mechanism claims get
/// verified against a live probe).
pub async fn has_dovi_rpu() -> bool {
    *DOVI_RPU
        .get_or_init(|| async { dovi_from_probe(probe_ffmpeg(&["-hide_banner", "-bsfs"]).await) })
        .await
}

/// Can the software-decode/tonemapx route used for non-backward-compatible
/// Dolby Vision start on this build, with the software encoder?
///
/// The option declaration is necessary but not sufficient: the SIMD filter
/// and libx264 must also work together.
/// Probe one synthetic frame through the production graph. The real Profile 5
/// validation remains responsible for proving that RPU side data changes the
/// pixels; this boot probe gates whether the renderer can be attempted at all.
///
/// See [`has_dovi_reshape_with`] for the hardware-encode pairings. Software
/// decode is not negotiable on any of them — the HEVC decoder is what attaches
/// the RPU side data `apply_dovi=1` consumes, and an inherited hardware decode
/// drops it silently — but the *encoder* only has to accept filtered frames,
/// which is what the upload suffix is for.
pub async fn has_dovi_reshape() -> bool {
    *DOVI_RESHAPE
        .get_or_init(|| async {
            let help = probe_ffmpeg(&["-hide_banner", "-h", "filter=tonemapx"]).await;
            let declared = help
                .as_ref()
                .is_ok_and(|text| declares_filter_option(text, "apply_dovi"));
            if !declared {
                tracing::warn!(
                    "ffmpeg tonemapx has no apply_dovi option; non-compatible Dolby Vision transcodes will be refused"
                );
                return false;
            }
            let passed = probe_dovi_reshape_graph(Encoder::Software).await;
            if passed {
                tracing::info!("ffmpeg proved the Dolby Vision tonemapx renderer");
            } else {
                tracing::warn!(
                    "ffmpeg could not run the Dolby Vision tonemapx renderer; non-compatible Dolby Vision transcodes will be refused"
                );
            }
            passed
        })
        .await
}

/// The boot capability probe of one Dolby Vision reshape graph (software or
/// one hardware encoder). It runs only from the boot measurement, never from
/// a session start.
pub(crate) const DOVI_RESHAPE_CAPABILITY_PROBE: crate::process_control::ChildWork =
    crate::process_control::ChildWork::background("Dolby Vision reshape capability probe");

async fn probe_dovi_reshape_graph(encoder: Encoder) -> bool {
    let mut command = tokio::process::Command::new(ffmpeg_bin());
    command
        .args(dovi_reshape_probe_args(encoder))
        .kill_on_drop(true);
    tokio::time::timeout(
        Duration::from_secs(20),
        crate::process_control::status_job_owned(&mut command, DOVI_RESHAPE_CAPABILITY_PROBE),
    )
    .await
    .is_ok_and(|result| result.is_ok_and(|status| status.success()))
}

/// Can the Dolby Vision reshape run with this encoder on this build?
///
/// Why this exists: the reshape was pinned to software *encode* as well as
/// software decode, and only the decode half was ever load-bearing. The RPU
/// side data `apply_dovi=1` consumes is attached by the software HEVC decoder
/// and does not survive an inherited hardware decode — that constraint is
/// real and unchanged. The encoder merely has to accept the filter's output,
/// which is what `hwupload` is for. Pinning it to libx264 capped every
/// non-DV-capable client at the software Auto rung (720p) for a 4K Dolby
/// Vision source, even on a node with a perfectly good hardware encoder that
/// was doing nothing.
///
/// Nothing is assumed: each pairing is probed once, exactly like the software
/// route, and an unproved pairing falls back to software rather than failing a
/// session in front of a viewer. Every pairing this node's encoders offer is
/// probed at boot ([`measure_dovi_reshape_hardware`]); a session reads that
/// boot record and never starts this probe itself.
pub async fn has_dovi_reshape_with(encoder: plurx_core::transcode::Encoder) -> bool {
    if encoder == Encoder::Software {
        return has_dovi_reshape().await;
    }
    // The filter chain is the same one the software route already proved; if
    // that failed, no upload target can rescue it.
    if !has_dovi_reshape().await {
        return false;
    }
    let key = encoder.label();
    let cell =
        DOVI_RESHAPE_HW.get_or_init(|| tokio::sync::Mutex::new(std::collections::HashMap::new()));
    let mut memo = cell.lock().await;
    if let Some(known) = memo.get(key) {
        return *known;
    }
    let passed = probe_dovi_reshape_graph(encoder).await;
    if passed {
        tracing::info!(
            encoder = key,
            "ffmpeg proved the Dolby Vision reshape with a hardware encoder"
        );
    } else {
        tracing::info!(
            encoder = key,
            "the Dolby Vision reshape cannot use this hardware encoder on this build; \
             falling back to the software route"
        );
    }
    memo.insert(key, passed);
    passed
}

/// The hardware encoders this node's Dolby Vision reshape is proved with:
/// every hardware encoder `encoders` detected, each probed once. Measured at
/// boot beside the software pairing (`dovi_reshape`), so no session start
/// ever spawns a capability probe.
pub async fn measure_dovi_reshape_hardware(
    encoders: &plurx_core::transcode::EncoderCaps,
) -> Vec<Encoder> {
    let mut proved = Vec::new();
    for (available, encoder) in [
        (encoders.nvenc, Encoder::Nvenc),
        (encoders.qsv, Encoder::Qsv),
        (encoders.vaapi, Encoder::Vaapi),
        (encoders.videotoolbox, Encoder::VideoToolbox),
    ] {
        if available && has_dovi_reshape_with(encoder).await {
            proved.push(encoder);
        }
    }
    proved
}

/// The message `tonemapx` prints when its HDR passthrough mode is asked for
/// and the input is not Dolby Vision. It is not a failure of the build.
const PASSTHROUGH_NEEDS_DOVI: &str = "passthrough only works for Dolby Vision inputs";

/// Can the HDR10 rung — Profile 5 decode → `tonemapx` HDR passthrough →
/// libx265 Main10 — start on this build?
///
/// **This is deliberately not [`has_dovi_reshape`] with the transfer swapped,
/// and the difference is the whole probe.** Two things make the obvious
/// version wrong:
///
/// 1. **The output format has to move with the transfer.** `tonemapx` with
///    `transfer=smpte2084` and an 8-bit output format does not return an
///    error — it hits `Assertion 0 failed at libavfilter/vf_tonemapx.c:1475`
///    and calls `abort()` (SIGABRT, exit 134, measured). A boot probe that
///    kept `format=yuv420p` would kill the daemon's own capability check.
///    The graph therefore comes from `Pipeline::DoviPassthrough`, whose
///    transfer and pixel format are one `OutputGrade` and cannot be
///    separated.
/// 2. **No synthetic source has an RPU.** Passthrough is Dolby-Vision-input
///    only, so the filter is entitled to refuse a `lavfi` frame with
///    [`PASSTHROUGH_NEEDS_DOVI`]. That refusal says the *input* was wrong,
///    not that the build cannot do this, so it counts as a pass — the
///    per-source proof (`dovi_reshape_changes_pixels`) is what establishes a
///    real RPU, and it runs against the actual file.
///
/// What this probe does establish: the filter takes these options, the graph
/// builds at 10-bit without aborting, and `libx265` exists in this build and
/// accepts the production `-x265-params`. A death by signal is reported as a
/// failure and logged loudly, because that is finding (1) happening for real.
pub async fn has_dovi_passthrough() -> bool {
    *DOVI_PASSTHROUGH
        .get_or_init(|| async {
            let help = probe_ffmpeg(&["-hide_banner", "-h", "filter=tonemapx"]).await;
            if !help
                .as_ref()
                .is_ok_and(|text| declares_filter_option(text, "apply_dovi"))
            {
                tracing::warn!(
                    "ffmpeg tonemapx has no apply_dovi option; the Dolby Vision HDR10 rung will be refused"
                );
                return false;
            }
            let Some(filter) = Pipeline::DoviPassthrough.filters(Some(64), 64, Some("dolby_vision"))
            else {
                return false;
            };
            let mut command = tokio::process::Command::new(ffmpeg_bin());
            command
                .kill_on_drop(true)
                .args(["-hide_banner", "-loglevel", "error"])
                .args(["-f", "lavfi", "-i", "color=size=64x64:rate=1:color=black"])
                .args(["-frames:v", "1", "-vf"])
                .arg(&filter)
                .args(["-c:v", "libx265"])
                .args(["-x265-params", "hdr10=1:repeat-headers=1"])
                .args(["-f", "null", "-"]);
            let output = tokio::time::timeout(
                Duration::from_secs(20),
                crate::process_control::output_job_owned(&mut command, crate::process_control::ChildWork::background("Dolby Vision passthrough capability probe")),
            )
            .await;
            let Ok(Ok(output)) = output else {
                tracing::warn!(
                    "ffmpeg could not run the Dolby Vision HDR10 passthrough renderer; the HDR10 rung will be refused"
                );
                return false;
            };
            let stderr = String::from_utf8_lossy(&output.stderr);
            if output.status.success() {
                tracing::info!("ffmpeg proved the Dolby Vision HDR10 passthrough renderer");
                return true;
            }
            // `code()` is None only when a signal killed the process. That is
            // the abort() case, and it must never read as a soft refusal.
            if output.status.code().is_some() && stderr.contains(PASSTHROUGH_NEEDS_DOVI) {
                tracing::info!(
                    "ffmpeg proved the Dolby Vision HDR10 passthrough renderer (it declined the \
                     synthetic non-Dolby input, which is the documented behaviour)"
                );
                return true;
            }
            tracing::warn!(
                status = ?output.status,
                "ffmpeg could not run the Dolby Vision HDR10 passthrough renderer; the HDR10 rung \
                 will be refused: {}",
                stderr.trim()
            );
            false
        })
        .await
}

/// Can this build re-encode an ordinary HDR source without tone-mapping it —
/// a 10-bit scale straight into HEVC Main10 PQ?
///
/// The other passthrough rung, and the one that matters to almost every HDR
/// title: HDR10, HDR10+, and the HDR10 base of a stripped Dolby Vision file.
/// Until M4 every one of those tone-mapped to SDR whenever anything forced a
/// re-encode — a height cap, a bitrate cap, burned subtitles, the quality menu
/// (PLAYBACK-CAPS-V2-PLAN §2, edge E3).
///
/// **Simpler than [`has_dovi_passthrough`], and the simplicity is the point.**
/// That probe has to accept a documented refusal as a pass, because no
/// synthetic frame carries a Dolby RPU and the filter is entitled to decline
/// one. This graph reads no metadata at all — it scales and names a pixel
/// format — so a `lavfi` frame exercises the whole thing and a clean exit is a
/// real proof rather than an inference. The encode half is the same libx265
/// Main10 with the same PQ/BT.2020 flags, taken from the same
/// [`OutputGrade`], so a pass here is a pass for the bytes a session will
/// actually emit.
pub async fn has_hdr10_passthrough() -> bool {
    *HDR10_PASSTHROUGH
        .get_or_init(|| async {
            let Some(filter) = Pipeline::Hdr10Passthrough.filters(Some(64), 64, Some("hdr10"))
            else {
                return false;
            };
            let mut command = tokio::process::Command::new(ffmpeg_bin());
            command
                .kill_on_drop(true)
                .args(["-hide_banner", "-loglevel", "error"])
                .args(["-f", "lavfi", "-i", "color=size=64x64:rate=1:color=black"])
                .args(["-frames:v", "1", "-vf"])
                .arg(&filter)
                .args(Encoder::Software.encode_args_for(
                    OutputGrade::Hdr10,
                    20_000,
                    EffectiveRateControl::Vbr,
                    false,
                    None,
                ))
                .args(["-f", "null", "-"]);
            let output = tokio::time::timeout(
                Duration::from_secs(20),
                crate::process_control::output_job_owned(
                    &mut command,
                    crate::process_control::ChildWork::background(
                        "HDR10 passthrough capability probe",
                    ),
                ),
            )
            .await;
            let Ok(Ok(output)) = output else {
                tracing::warn!(
                    "ffmpeg could not run the HDR10 passthrough encode; every HDR transcode on \
                     this node will tone-map to SDR"
                );
                return false;
            };
            if output.status.success() {
                tracing::info!("ffmpeg proved the HDR10 passthrough encode");
                return true;
            }
            tracing::warn!(
                status = ?output.status,
                "ffmpeg could not run the HDR10 passthrough encode; every HDR transcode on this \
                 node will tone-map to SDR: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
            false
        })
        .await
}

/// Can this node run the plain HDR10 rung's QSV half — P010 upload into
/// `hevc_qsv` Main10 with the PQ/BT.2020 flags?
///
/// A separate probe from [`has_dovi_passthrough_with`] even though the graph
/// is the same shape, because that one short-circuits on `tonemapx` declaring
/// `apply_dovi` — a jellyfin filter this route neither uses nor needs. Reusing
/// it would take the 4K HDR10 rung away from every QSV node running stock
/// ffmpeg, with nothing in the log naming a Dolby Vision filter as the reason.
pub async fn has_hdr10_passthrough_qsv() -> bool {
    if !has_hdr10_passthrough().await {
        return false;
    }
    *HDR10_PASSTHROUGH_QSV
        .get_or_init(|| async {
            let Some(args) = hardware_main10_probe_args(Encoder::Qsv) else {
                return false;
            };
            let mut command = tokio::process::Command::new(ffmpeg_bin());
            command.kill_on_drop(true).args(args);
            let passed = tokio::time::timeout(
                Duration::from_secs(20),
                crate::process_control::status_job_owned(
                    &mut command,
                    crate::process_control::ChildWork::background(
                        "HDR10 QSV passthrough capability probe",
                    ),
                ),
            )
            .await
            .is_ok_and(|result| result.is_ok_and(|status| status.success()));
            if passed {
                tracing::info!("ffmpeg proved the QSV Main10 encode for a plain HDR source");
            } else {
                tracing::warn!(
                    "ffmpeg could not run the QSV Main10 encode for a plain HDR source; the 4K \
                     HDR10 rung will be refused on this node"
                );
            }
            passed
        })
        .await
}

/// Whether [`has_hdr10_passthrough_vaapi`] would run its probe now: not
/// proved, not backing off, and no probe already running.
#[cfg(target_os = "linux")]
pub(crate) fn hdr10_passthrough_vaapi_due(
    policy: Option<plurx_core::transcode::VaapiHdrPolicy>,
) -> bool {
    HDR10_PASSTHROUGH_VAAPI[usize::from(policy.is_some())].due()
}

/// Plain PQ/BT.2020 scale and P010 upload into the VAAPI Main10 encoder.
/// This proof does not advertise Dolby RPU processing or 4K throughput.
///
/// Kept once it succeeds and tried again after a failure ([`DeviceProof`]):
/// this node's HDR10 encodes and FEL measurements both need it, and one probe
/// that failed at a busy startup used to refuse them until the next restart.
pub async fn has_hdr10_passthrough_vaapi(
    policy: Option<plurx_core::transcode::VaapiHdrPolicy>,
) -> bool {
    HDR10_PASSTHROUGH_VAAPI[usize::from(policy.is_some())]
        .prove(true, || async {
            let encoder = Encoder::Vaapi;
            let (width, height) = HARDWARE_ENCODE_PROOF_RASTER;
            let Some(filter) = Pipeline::Hdr10Passthrough.filters(
                Some(i64::from(width)),
                i64::from(height),
                Some("hdr10"),
            ) else {
                return false;
            };
            let Some(upload) = encoder.filter_suffix_for(OutputGrade::Hdr10) else {
                return false;
            };
            let mut command = tokio::process::Command::new(ffmpeg_bin());
            command
                .kill_on_drop(true)
                .args(["-hide_banner", "-loglevel", "error", "-filter_threads", "1"])
                .args(encoder.init_args())
                .args(["-f", "lavfi", "-i"])
                .arg(format!("color=size={width}x{height}:rate=24:color=black"))
                .args(["-frames:v", "24", "-vf"])
                .arg(format!("{filter},{upload}"))
                .args(encoder.encode_args_for(
                    OutputGrade::Hdr10,
                    20_000,
                    EffectiveRateControl::Vbr,
                    false,
                    None,
                ))
                .args(policy.into_iter().flat_map(|policy| policy.flags()))
                .args(["-bf", "0", "-f", "null", "-"]);
            let outcome = tokio::time::timeout(
                Duration::from_secs(20),
                crate::process_control::status_job_owned(
                    &mut command,
                    crate::process_control::ChildWork::background(
                        "HDR10 VAAPI passthrough capability probe",
                    ),
                ),
            )
            .await;
            let passed = matches!(&outcome, Ok(Ok(status)) if status.success());
            if !passed {
                tracing::warn!(
                    ?outcome,
                    "ffmpeg could not run the VA-API Main10 encode; HDR10 output and FEL \
                     measurement on it wait for a later probe"
                );
            }
            passed
        })
        .await
}

/// Does the VA-API render device decode HEVC Main10 into GPU surfaces?
///
/// The Dolby Vision renderer decodes its layers there when it can, and that
/// decides the CPU it is debited (`dv_segment::RendererDecode`). The startup
/// decoder inventory cannot answer it: it decodes an 8-bit clip and reads a
/// `Reinit context` line FFmpeg's HEVC decoder never prints. Here a shipped
/// Main10 clip is decoded with `-hwaccel_output_format vaapi` into a
/// `scale_vaapi` render, which accepts only VA-API surfaces: a decoder that
/// fell back to software hands it system-memory frames and the graph fails,
/// so success means the GPU decoded it. The pictures stay on the GPU, as they do in the
/// renderer, which maps its VA-API surfaces into Vulkan and never copies them
/// to system memory (see [`hevc_main10_decode_probe_args`]).
///
/// A success is kept for the process. A failure is not: it may be a device
/// still settling at boot, so the probe runs again on the next need after a
/// backoff (30 s, doubling, at most an hour). Until proved, the answer is
/// `false` and the renderer is debited its software shape. Warmed off the
/// boot path at startup; the completed DV window stays the authority.
pub async fn has_hevc_main10_vaapi_decode() -> bool {
    HEVC_MAIN10_VAAPI_DECODE
        .prove(false, probe_hevc_main10_vaapi_decode)
        .await
}

/// The shipped clip as a held file the decoder inherits. On Linux, the only
/// platform with VA-API, it lives in memory: the shipped unit's system
/// temporary directory is read-only, and a 16 KiB clip needs no directory.
async fn hevc_main10_probe_clip() -> std::io::Result<std::fs::File> {
    use tokio::io::{AsyncSeekExt, AsyncWriteExt};
    let mut clip = plurx_core::fs_secure::anonymous_memory_file()?;
    clip.write_all(HEVC_MAIN10_PROBE_CLIP).await?;
    // `write_all` returns before the write lands; `flush` reports its failure.
    clip.flush().await?;
    clip.rewind().await?;
    Ok(clip.into_std().await)
}

async fn probe_hevc_main10_vaapi_decode() -> bool {
    let device = plurx_core::transcode::vaapi_device();
    if !std::path::Path::new(&device).exists() {
        return false;
    }
    let clip = match hevc_main10_probe_clip().await {
        Ok(clip) => clip,
        Err(error) => {
            tracing::warn!(%error, "the HEVC Main10 VA-API decode probe has no clip");
            return false;
        }
    };
    let mut decode = tokio::process::Command::new(ffmpeg_bin());
    decode
        .args(hevc_main10_decode_probe_args(
            &device,
            std::path::Path::new("/dev/fd/3"),
        ))
        .kill_on_drop(true);
    inherit_file_descriptors(&mut decode, &[(&clip, 3)]);
    tokio::time::timeout(
        HEVC_MAIN10_PROBE_DEADLINE,
        crate::process_control::status_job_owned(
            &mut decode,
            crate::process_control::ChildWork::background("HEVC Main10 VA-API decode probe"),
        ),
    )
    .await
    .is_ok_and(|result| result.is_ok_and(|status| status.success()))
}

/// Can this node accept the software Dolby renderer's 10-bit frames and run
/// the measured QSV Main10 encode graph?
///
/// The synthetic frame cannot carry a Dolby RPU, so the passthrough filter's
/// documented refusal is proved separately by [`has_dovi_passthrough`]. This
/// probe establishes the other half that refusal cannot reach: QSV device
/// init, P010 conversion/upload, Main10 encode, bounded VBR and PQ/BT.2020
/// output flags. A real source's RPU mutation is still proved per file.
pub async fn has_dovi_passthrough_with(encoder: Encoder) -> bool {
    if encoder == Encoder::Software {
        return has_dovi_passthrough().await;
    }
    if encoder != Encoder::Qsv || !has_dovi_passthrough().await {
        return false;
    }
    *DOVI_PASSTHROUGH_QSV
        .get_or_init(|| async {
            let Some(args) = hardware_main10_probe_args(encoder) else {
                return false;
            };
            let mut command = tokio::process::Command::new(ffmpeg_bin());
            command.kill_on_drop(true).args(args);
            let passed = tokio::time::timeout(
                Duration::from_secs(20),
                crate::process_control::status_job_owned(&mut command, crate::process_control::ChildWork::background("Dolby Vision passthrough capability probe")),
            )
                .await
                .is_ok_and(|result| result.is_ok_and(|status| status.success()));
            if passed {
                tracing::info!(
                    encoder = encoder.label(),
                    "ffmpeg proved the Dolby Vision HDR10 renderer's hardware encode half"
                );
            } else {
                tracing::warn!(
                    encoder = encoder.label(),
                    "ffmpeg could not run the Dolby Vision HDR10 hardware encode graph; using the measured software rung"
                );
            }
            passed
        })
        .await
}

/// One run of the per-source Dolby Vision pixel proof, reading the Source's
/// held descriptor as fd 3, for the Source to run as its own child under its
/// copy permit, file fence, deadline and cancellation. No path is reopened.
pub(crate) fn source_dovi_pixel_probe_command(
    source: &std::fs::File,
    file: &MediaFile,
    apply: bool,
) -> Result<tokio::process::Command, String> {
    let (seek, filter) = dovi_pixel_probe_graph(file, apply)?;
    let mut command = tokio::process::Command::new(ffmpeg_bin());
    #[cfg(unix)]
    {
        inherit_file_descriptors(&mut command, &[(source, 3)]);
        dovi_pixel_probe_args(&mut command, &seek, "/dev/fd/3", filter);
    }
    #[cfg(windows)]
    {
        let path = windows_source_path(source)?;
        verify_windows_source_path(source, &path)?;
        dovi_pixel_probe_args(&mut command, &seek, &path.to_string_lossy(), filter);
    }
    Ok(command)
}

async fn dovi_probe_output(
    file: &MediaFile,
    apply: bool,
    class: crate::process_control::ChildClass,
    source: &std::fs::File,
) -> Result<Vec<String>, String> {
    let (seek, filter) = dovi_pixel_probe_graph(file, apply)?;
    let input = crate::source_input::SourceInput::open_current_held(source, "dovi-pixel-probe")
        .await?
        .ok_or("Dolby Vision pixel probe has no original source read owner")?;
    let mut command = tokio::process::Command::new(ffmpeg_bin());
    dovi_pixel_probe_args(&mut command, &seek, input.url(), filter);
    let child = BoundedDiagnosticChild::spawn_piped_output(
        &mut command,
        crate::process_control::ChildWork::new(class, "Dolby Vision pixel probe"),
    )
    .map_err(|error| format!("starting Dolby Vision pixel probe: {error}"))?
    .with_source_input(Some(input));
    let cancelled = plurx_core::process::bounded::cancellation()
        .unwrap_or_default()
        .child_token();
    let output = child.output_bytes_cancellable(1024 * 1024, &cancelled);
    tokio::pin!(output);
    let (status, stdout, stderr) = tokio::select! {
        result = &mut output => result.map_err(|error| error.to_string())?,
        () = tokio::time::sleep(Duration::from_secs(30)) => {
            cancelled.cancel();
            // Expiry is not physical settlement: join the exact child and
            // every mediated read before returning the probe outcome.
            let _ = output.await;
            return Err("Dolby Vision pixel probe timed out".into());
        }
    };
    if !status.success() {
        return Err(format!(
            "Dolby Vision pixel probe exited {}: {}",
            status,
            stderr.trim()
        ));
    }
    dovi_pixel_probe_frames(&stdout)
}

/// Prove, on the requested Profile 5 source, that the decoder exports RPU side
/// data through the production graph and that tonemapx changes pixels when
/// Dolby Vision application is enabled. A mere option probe cannot make that
/// claim because a frame with no DOVI metadata makes the option a no-op.
///
/// `class` is the caller's: a session start waiting on the proof passes
/// realtime, a background pass background.
pub async fn dovi_reshape_changes_pixels(
    file: &MediaFile,
    class: crate::process_control::ChildClass,
) -> DoviPixelProof {
    let source = match crate::fragment_index_cluster::open_source_fence(file, None).await {
        Ok(source) => source,
        Err(reason) => return DoviPixelProof::Inconclusive(reason),
    };
    let enabled = dovi_probe_output(file, true, class, &source.handle).await;
    let disabled = dovi_probe_output(file, false, class, &source.handle).await;
    let proof = dovi_pixel_verdict(enabled, disabled);
    match &proof {
        DoviPixelProof::Proved => {}
        DoviPixelProof::Refuted => {
            tracing::warn!(file = %file.path.display(), "Dolby Vision RPU mutation did not change sampled pixels");
        }
        DoviPixelProof::Inconclusive(reason) => {
            tracing::warn!(file = %file.path.display(), %reason, "could not prove Dolby Vision RPU pixel reshaping; not recording a verdict");
        }
    }
    proof
}

/// Classify a `-h full` listing, including the case where it never arrived.
fn pacing_from_probe(probe: Result<String, String>) -> PacingCaps {
    let caps = match &probe {
        Ok(help) => parse_pacing_caps(help),
        Err(e) => {
            tracing::warn!(error = %e, "could not probe ffmpeg for pacing support");
            PacingCaps::default()
        }
    };
    if !caps.readrate {
        tracing::warn!(
            "this ffmpeg has no -readrate; remux streams will run unpaced and can \
             saturate a client's link, and HLS sessions fall back to realtime pacing \
             (which cannot build a playback buffer). ffmpeg 6.1+ is recommended."
        );
    } else if !caps.initial_burst {
        // WARN, not info, since the publish gate raised the stakes: a
        // copy session's first playlist waits for COPY_PUBLISH_GATE_SECS
        // of media, and without a burst that cushion is produced at the
        // flat paced rate instead of at I/O speed — at the default 2x,
        // that alone is ~6+ seconds of every time-to-first-frame, and
        // it is invisible unless something names it.
        tracing::warn!(
            "this ffmpeg has -readrate but not -readrate_initial_burst (needs 6.1+; \
             jellyfin-ffmpeg7 has it): sessions are paced flat from the first byte, \
             so the copy path's publish gate fills at the paced rate instead of at \
             I/O speed and every play starts seconds slower than it needs to"
        );
    }
    caps
}

pub async fn pacing_caps() -> PacingCaps {
    *PACING
        .get_or_init(|| async {
            let help = probe_ffmpeg(&["-hide_banner", "-h", "full"]).await;
            let mut caps = pacing_from_probe(help);
            // Some builds (notably ffmpeg 8.0.1) declare the option but
            // silently ignore it. Check behaviourally when the declaration
            // looks promising.
            if caps.initial_burst {
                let measured = classify_burst(caps, probe_burst().await);
                if caps.initial_burst && !measured.initial_burst {
                    let ffmpeg_build = ffmpeg_build().await;
                    tracing::warn!(
                        "this ffmpeg build ({ffmpeg_build}) declares -readrate_initial_burst but does not honour it: \
                         sessions are paced flat from the first byte, so the copy path's publish gate \
                         fills at the paced rate instead of at I/O speed and every play starts seconds \
                         slower than it needs to"
                    );
                }
                caps = measured;
            }
            caps
        })
        .await
}

async fn probe_burst() -> Result<Duration, String> {
    let args = burst_probe_args();
    let start = std::time::Instant::now();
    let mut command = tokio::process::Command::new(ffmpeg_bin());
    command.args(args);
    match crate::process_control::output_job_owned(
        &mut command,
        crate::process_control::ChildWork::background("ffmpeg read-rate burst probe"),
    )
    .await
    {
        Ok(out) if out.status.success() => Ok(start.elapsed()),
        Ok(out) => Err(format!("exited with {}", out.status)),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests;
