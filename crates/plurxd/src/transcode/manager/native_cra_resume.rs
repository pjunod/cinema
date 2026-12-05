use std::{
    path::Path,
    sync::{Arc, LazyLock},
};

use plurx_core::fmp4::{self, FragmentReader, Init, Unit};
use plurx_core::process::{bounded, source_lifetime, ChildWork};
use plurx_core::segplan::packet_clock::PictureClockParser;
use plurx_core::store::background_jobs_resources::ForegroundSourcePolicy;
use plurx_core::transcode::{dv_processing::DvSourceOrigin, VodFrameGrid, COPY_SEGMENT_MAX_BYTES};
use sha2::{Digest, Sha256};
use tokio::{io::AsyncReadExt, process::Command, sync::OwnedSemaphorePermit, time::Instant};

use super::{source_preparation, TranscodeManager};
use crate::copyseg::NativeCraResume;
use crate::fragment_index_cluster::{open_source_playback_fence_with_queue_deadline, SourceFence};
use crate::producer_spawn::{ChildStdios, Descriptors};
use crate::source_input::SourceInput;

// The witness must include a naturally closed first GOP. Stop both FFmpeg
// outputs after a bounded picture count; the second fragment proves that
// the first was not a short final fragment flushed by the frame limit.
const PROBE_FRAMES: usize = 128;
const MAX_SOURCE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_CLOCK_BYTES: u64 = 128 * 1024;
const AAC_RATE: u32 = 48_000;
const AAC_LC_INITIAL_PADDING: u32 = 1024;
const OBSERVE_AAC_CLOCK: &str = "asettb=expr=1/48000,ashowinfo";
const PREVIEW_DEADLINE_ELAPSED: &str = "native CRA Resume observation deadline elapsed";
// Each advisory child temporarily captures a startup fragment in memory.
// Use only idle preview slots so waiting here cannot delay an ordinary start.
static PREVIEW_SLOTS: LazyLock<Arc<tokio::sync::Semaphore>> =
    LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(2)));

impl TranscodeManager {
    pub(super) async fn probe_native_cra_resume(
        &self,
        file: &plurx_core::domain::MediaFile,
        video_index: u32,
        requested_us: u64,
        args: &[String],
        deadline: Instant,
    ) -> Result<NativeCraResume, String> {
        let args = preflight_args(args)?;
        let permit = Arc::new(
            Arc::clone(&PREVIEW_SLOTS)
                .try_acquire_owned()
                .map_err(|_| "native CRA Resume preview slots are busy")?,
        );
        let request = self
            .foreground_source_request(
                file,
                "native-cra-resume-probe",
                uuid::Uuid::new_v4(),
                ForegroundSourcePolicy::RollingOrTransfer,
            )
            .ok_or("native CRA Resume has no foreground source owner")?;
        let owned_file = file.clone();
        let cleanup_permit = Arc::clone(&permit);
        let (source, output, clock) = wait_for_preview(deadline, Arc::clone(&permit), async move {
            let source =
                open_source_playback_fence_with_queue_deadline(&owned_file, None, Some(deadline))
                    .await
                    .map_err(String::from)?;
            check_preview_deadline(deadline)?;
            let held = SourceFence::clone_held(&source.handle, source.object_version())?;
            check_preview_deadline(deadline)?;
            let input = PreviewInput {
                source: Some(
                    SourceInput::open_foreground_held(request, held, "native-cra-resume").await?,
                ),
                permit: cleanup_permit,
            };
            let captured = match check_preview_deadline(deadline) {
                Ok(()) => capture_opening(input.source(), &owned_file.path, &args, deadline).await,
                Err(error) => Err(error),
            };
            let source_read_failed = input.source().source_read_failed();
            input.close().await.map_err(|error| error.to_string())?;
            if source_read_failed {
                return Err("native CRA Resume could not read the held source".into());
            }
            let (output, clock) = captured?;
            check_preview_deadline(deadline)?;
            if !source.unchanged().await {
                return Err("native CRA Resume could not read the held source".into());
            }
            Ok((source, output, clock))
        })
        .await?;
        let version = source.object_version().to_owned();

        let mut reader = FragmentReader::new();
        reader.push(&output.stdout);
        let Some(Unit::Init(init)) = reader.next_unit().map_err(|error| error.to_string())? else {
            return Err("native CRA Resume opening has no init".into());
        };
        let Some(Unit::Fragment(fragment)) =
            reader.next_unit().map_err(|error| error.to_string())?
        else {
            return Err("native CRA Resume opening has no fragment".into());
        };
        if fmp4::classify(&fragment, &init) != fmp4::CutClass::Dirty {
            return Err("native CRA Resume opening does not need an open-GOP proof".into());
        }
        if !matches!(
            reader.next_unit().map_err(|error| error.to_string())?,
            Some(Unit::Fragment(_))
        ) {
            return Err("native CRA Resume opening did not reach the next natural fragment".into());
        }
        let count = init
            .video()
            .and_then(|video| fragment.track(video.id))
            .map(|track| track.sample_count())
            .filter(|count| (2..PROBE_FRAMES).contains(count))
            .ok_or("native CRA Resume first GOP exceeded the observation bound")?;
        let mut parser = PictureClockParser::default();
        let mut pictures = Vec::with_capacity(count);
        for line in std::str::from_utf8(&clock)
            .map_err(|error| error.to_string())?
            .lines()
        {
            if let Some(record) = parser
                .push_line(line)
                .map_err(|error| format!("native CRA Resume video clock is invalid: {error:?}"))?
            {
                pictures.push(record);
                if pictures.len() == count {
                    break;
                }
            }
        }

        check_preview_deadline(deadline)?;
        let handle = source
            .handle
            .try_clone()
            .map_err(|error| error.to_string())?;
        let probe = self.probe_vod_source_with_budget(
            file,
            Arc::new(handle),
            deadline.saturating_duration_since(Instant::now()),
            true,
        );
        let probe = wait_for_preview(deadline, Arc::clone(&permit), async move {
            let probe = probe
                .await?
                .ok_or("native CRA Resume has no held source probe")?;
            check_preview_deadline(deadline)?;
            if !source.unchanged().await {
                return Err("native CRA Resume source changed after the held source probe".into());
            }
            Ok(probe)
        })
        .await?;
        let (origin, grid, tick) = held_video_clock(&probe.document, video_index)?;
        let (witness, resume) = fmp4::video_splice::qualify_native_cra_resume(
            &fragment,
            &init,
            &pictures,
            origin,
            grid,
            video_index,
            requested_us,
        )
        .map_err(|error| error.to_string())?;
        if witness.source_tick() != tick {
            return Err("native CRA Resume video and held source clocks differ".into());
        }
        verify_audio_anchor(
            &output.stderr,
            &init,
            &fragment,
            origin,
            tick,
            resume.binding.media_origin_us,
            requested_us,
        )?;
        let proof = NativeCraResume {
            source_version: version,
            video_index,
            media_origin_us: resume.binding.media_origin_us,
            init_digest: Sha256::digest(&init.bytes).into(),
            fragment_digest: Sha256::digest(&fragment.bytes).into(),
            pictures,
        };
        check_preview_deadline(deadline)?;
        Ok(proof)
    }
}

struct PreviewInput {
    source: Option<SourceInput>,
    permit: Arc<OwnedSemaphorePermit>,
}

impl PreviewInput {
    fn source(&self) -> &SourceInput {
        self.source.as_ref().expect("preview source is open")
    }

    async fn close(mut self) -> std::io::Result<()> {
        self.source
            .take()
            .expect("preview source is open")
            .close_and_wait()
            .await
    }
}

impl Drop for PreviewInput {
    fn drop(&mut self) {
        if let (Some(source), Ok(runtime)) =
            (self.source.take(), tokio::runtime::Handle::try_current())
        {
            let permit = Arc::clone(&self.permit);
            runtime.spawn(async move {
                let _permit = permit;
                if let Err(error) = source.close_and_wait().await {
                    tracing::warn!(
                        target: "plurxd::transcode",
                        %error,
                        "timed-out native CRA Resume input is still settling"
                    );
                }
            });
        }
    }
}

fn check_preview_deadline(deadline: Instant) -> Result<(), String> {
    if Instant::now() >= deadline {
        return Err(PREVIEW_DEADLINE_ELAPSED.into());
    }
    Ok(())
}

async fn wait_for_preview<T: Send + 'static>(
    deadline: Instant,
    permit: Arc<OwnedSemaphorePermit>,
    work: impl std::future::Future<Output = Result<T, String>> + Send + 'static,
) -> Result<T, String> {
    check_preview_deadline(deadline)?;
    let keeper = bounded::original_keeper();
    // The waiter may choose muxed while this exact preview settles any
    // admitted source operation, child, and pipes under the same permit.
    let owner = tokio::spawn(async move {
        let _permit = permit;
        check_preview_deadline(deadline)?;
        match keeper {
            Some(keeper) => bounded::with_original_work_keeper(keeper, work).await,
            None => work.await,
        }
    });
    let result = tokio::time::timeout_at(deadline, owner)
        .await
        .map_err(|_| PREVIEW_DEADLINE_ELAPSED.to_owned())?
        .map_err(|error| error.to_string())?;
    check_preview_deadline(deadline)?;
    result
}

fn preflight_args(args: &[String]) -> Result<Vec<String>, String> {
    let mut args = args.to_vec();
    let mux_end = args
        .iter()
        .position(|arg| arg == "pipe:1")
        .ok_or("native CRA Resume mux output is absent")?;
    if !args[..mux_end]
        .windows(2)
        .any(|pair| pair[0] == "-c:a" && pair[1] == "aac")
    {
        return Err("native CRA Resume does not have the qualified AAC encoder".into());
    }
    if let Some(filter) = args[..mux_end].iter().position(|arg| arg == "-af") {
        let chain = args
            .get_mut(filter + 1)
            .ok_or("native CRA Resume audio filter is absent")?;
        chain.push(',');
        chain.push_str(OBSERVE_AAC_CLOCK);
    } else {
        args.splice(
            mux_end..mux_end,
            ["-af".to_owned(), OBSERVE_AAC_CLOCK.to_owned()],
        );
    }
    let mux_end = args
        .iter()
        .position(|arg| arg == "pipe:1")
        .expect("mux output index");
    args.splice(
        mux_end..mux_end,
        ["-frames:v".to_owned(), PROBE_FRAMES.to_string()],
    );
    let limit = args
        .iter()
        .rposition(|arg| arg == "-frames:v")
        .ok_or("native CRA Resume witness is unbounded")?;
    args[limit + 1] = PROBE_FRAMES.to_string();
    let log = args
        .iter()
        .position(|arg| arg == "-loglevel")
        .ok_or("native CRA Resume log level is absent")?;
    args[log + 1] = "info".to_owned();
    args.insert(log, "-nostats".to_owned());
    Ok(args)
}

async fn capture_opening(
    input: &SourceInput,
    path: &Path,
    args: &[String],
    deadline: Instant,
) -> Result<(bounded::Output, Vec<u8>), String> {
    input.seal_read_ceiling(MAX_SOURCE_BYTES)?;
    let (write, read) = crate::copyrange::pipes::output_pair()?;
    let mut command = Command::new(crate::ffmpeg::ffmpeg_bin());
    command.args(crate::source_input::source_args(
        args,
        path,
        &[3],
        Some(input.url()),
    ));
    if Path::new(command.as_std().get_program()).is_absolute() {
        source_lifetime::configure_brokered_cwd(command.as_std_mut());
    }
    let manifest = Descriptors::default()
        .with_copy_picture_clock(&write)
        .prepare(&mut command, ChildStdios::CAPTURED)
        .map_err(|error| error.to_string())?;
    drop(write);
    let timeout = deadline.saturating_duration_since(Instant::now());
    if timeout.is_zero() {
        return Err("native CRA Resume opening deadline elapsed".into());
    }
    let (output, witness) = tokio::join!(
        async move {
            let output = source_lifetime::mediated(bounded::output_command_with_descriptors(
                &mut command,
                timeout,
                COPY_SEGMENT_MAX_BYTES + 1,
                ChildWork::realtime("native CRA Resume opening"),
                manifest,
            ))
            .await;
            // The command's pre-exec hook retains the parent copy of pipe 7.
            drop(command);
            output
        },
        async move {
            let mut bytes = Vec::new();
            tokio::time::timeout_at(
                deadline,
                read.take(MAX_CLOCK_BYTES + 1).read_to_end(&mut bytes),
            )
            .await
            .map_err(std::io::Error::other)??;
            Ok::<_, std::io::Error>(bytes)
        },
    );
    let output = output.map_err(|error| error.to_string())?;
    let witness = witness.map_err(|error| error.to_string())?;
    if !output.status.success()
        || output.stdout.len() > COPY_SEGMENT_MAX_BYTES
        || output.stderr.len() > MAX_CLOCK_BYTES as usize
        || witness.len() as u64 > MAX_CLOCK_BYTES
    {
        return Err("native CRA Resume opening exceeded its bounded observation".into());
    }
    Ok((output, witness))
}

fn held_video_clock(
    document: &str,
    video_index: u32,
) -> Result<(DvSourceOrigin, VodFrameGrid, (u32, u32)), String> {
    let value: serde_json::Value =
        serde_json::from_str(document).map_err(|error| error.to_string())?;
    let clock = crate::source_probe::fel_qualification::Clock::from_document(&value)?;
    if u32::from(clock.video_index) != video_index {
        return Err("native CRA Resume selected a different held video stream".into());
    }
    let stream = value
        .get("streams")
        .and_then(serde_json::Value::as_array)
        .and_then(|streams| {
            streams.iter().find(|stream| {
                stream.get("index").and_then(serde_json::Value::as_u64)
                    == Some(u64::from(video_index))
            })
        })
        .ok_or("native CRA Resume held source has no selected video stream")?;
    let tick = stream
        .get("time_base")
        .and_then(serde_json::Value::as_str)
        .and_then(|ratio| ratio.split_once('/'))
        .and_then(|(num, den)| Some((num.parse().ok()?, den.parse().ok()?)))
        .ok_or("native CRA Resume held source has no video tick")?;
    let origin = source_preparation::held_dv_source_origin(
        stream,
        tick,
        source_preparation::held_source_clock(document)?,
    )?;
    let grid = VodFrameGrid::new(clock.rate.0, clock.rate.1)
        .ok_or("native CRA Resume held source has no picture grid")?;
    Ok((origin, grid, tick))
}

fn verify_audio_anchor(
    diagnostics: &[u8],
    init: &Init,
    fragment: &fmp4::Fragment,
    origin: DvSourceOrigin,
    source_tick: (u32, u32),
    media_origin_us: i64,
    requested_us: u64,
) -> Result<(), String> {
    let audio = init
        .tracks
        .iter()
        .find(|track| track.kind == fmp4::TrackKind::Audio && track.timescale == AAC_RATE)
        .and_then(|track| fragment.track(track.id))
        .ok_or("native CRA Resume does not carry the qualified AAC clock")?;
    if !audio
        .samples()
        .take(2)
        .all(|sample| sample.duration == AAC_LC_INITIAL_PADDING && sample.cto == 0)
    {
        return Err("native CRA Resume AAC opening has irregular priming geometry".into());
    }
    let diagnostics = std::str::from_utf8(diagnostics)
        .map_err(|_| "native CRA Resume audio diagnostics are malformed")?;
    let (origin_num, origin_den) = origin.exact();
    // Matroska reports a whole demux tick; AAC adds at most one integral
    // output sample tick when that origin is rescaled to its clock.
    let source_tick_us = (u64::from(source_tick.0) * 1_000_000).div_ceil(u64::from(source_tick.1));
    let tolerance_us = i128::from(source_tick_us) + 21;
    let scale = i128::from(AAC_RATE) * i128::from(origin_den);
    let target = i128::from(requested_us) * scale
        + i128::from(origin_num) * i128::from(AAC_RATE) * 1_000_000;
    let first_pts =
        audio_input_covering(diagnostics, target, i128::from(origin_den), tolerance_us)?;
    let audio_origin =
        (first_pts - i128::from(AAC_LC_INITIAL_PADDING) - i128::from(audio.base_decode_time))
            * 1_000_000
            * i128::from(origin_den)
            - i128::from(origin_num) * i128::from(AAC_RATE) * 1_000_000;
    if audio_origin.abs_diff(i128::from(media_origin_us) * scale) > (tolerance_us * scale) as u128 {
        return Err("native CRA Resume audio and video film origins differ".into());
    }
    Ok(())
}

fn audio_input_covering(
    diagnostics: &str,
    target: i128,
    origin_den: i128,
    tolerance_us: i128,
) -> Result<i128, String> {
    let packets = diagnostics
        .lines()
        .filter(|line| line.starts_with("[Parsed_ashowinfo_") && line.contains(" n:"));
    let mut first = None;
    let mut samples = 0i128;
    for (index, record) in packets.enumerate() {
        let field = |key| {
            record
                .split_ascii_whitespace()
                .find_map(|field| field.strip_prefix(key))
        };
        let ordinal = field("n:").and_then(|value| value.parse::<usize>().ok());
        let rate = field("rate:").and_then(|value| value.parse::<u32>().ok());
        if ordinal != Some(index) || rate != Some(AAC_RATE) {
            return Err("native CRA Resume audio uses an unproved input clock".into());
        }
        let pts = i128::from(
            field("pts:")
                .and_then(|value| value.parse::<i64>().ok())
                .ok_or("native CRA Resume audio input has no timestamp")?,
        );
        let count = field("nb_samples:")
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|count| *count != 0)
            .ok_or("native CRA Resume audio input has no samples")?;
        let first = *first.get_or_insert(pts);
        if pts.abs_diff(first + samples) * 1_000_000 > (tolerance_us * i128::from(AAC_RATE)) as u128
        {
            return Err("native CRA Resume audio input has a timestamp discontinuity".into());
        }
        samples += i128::from(count);
        if (pts + i128::from(count)) * 1_000_000 * origin_den > target
            && first * 1_000_000 * origin_den <= target
        {
            return Ok(first);
        }
    }
    Err("selected audio input does not cover the native CRA Resume".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn timed_out_previews_keep_their_slots_until_source_work_settles() {
        use std::time::Duration;

        let slots = Arc::new(tokio::sync::Semaphore::new(2));
        let first = Arc::new(
            Arc::clone(&slots)
                .try_acquire_owned()
                .expect("reserve the registration slot"),
        );
        let second = Arc::new(
            Arc::clone(&slots)
                .try_acquire_owned()
                .expect("reserve the revalidation slot"),
        );
        let pending = |permit| {
            let (complete, blocked) = tokio::sync::oneshot::channel::<()>();
            let (started, entered) = tokio::sync::oneshot::channel();
            let future = wait_for_preview(
                Instant::now() + Duration::from_millis(10),
                permit,
                async move {
                    started.send(()).expect("the observation must run");
                    blocked.await.expect("fixture must settle the work");
                    Ok(())
                },
            );
            (entered, complete, future)
        };
        let (mut registration_started, registration_done, registration_wait) = pending(first);
        let (mut revalidation_started, revalidation_done, revalidation_wait) = pending(second);
        let (registration_result, revalidation_result) =
            tokio::join!(registration_wait, revalidation_wait);
        registration_started
            .try_recv()
            .expect("registration entered");
        revalidation_started
            .try_recv()
            .expect("revalidation entered");
        for result in [registration_result, revalidation_result] {
            assert_eq!(result.err().as_deref(), Some(PREVIEW_DEADLINE_ELAPSED));
        }
        assert!(Arc::clone(&slots).try_acquire_owned().is_err());
        registration_done
            .send(())
            .expect("registration still owned");
        revalidation_done
            .send(())
            .expect("revalidation still owned");
        let _reusable = tokio::time::timeout(Duration::from_secs(1), slots.acquire_many_owned(2))
            .await
            .expect("both completed operations release their slots")
            .expect("the preview semaphore remains open");
    }

    #[test]
    fn selected_aac_witness_covers_resume_with_no_input_clock_gap() {
        let observed = "\
[Parsed_ashowinfo_1 @ 0x0] n:0 pts:81936 pts_time:1.707 rate:48000 nb_samples:4096\n\
[Parsed_ashowinfo_1 @ 0x0] n:1 pts:86032 pts_time:1.792333 rate:48000 nb_samples:4096\n\
[Parsed_ashowinfo_1 @ 0x0] n:2 pts:90120 pts_time:1.8775 rate:48000 nb_samples:4096\n";
        let requested = 1_950_000i128 * i128::from(AAC_RATE);
        assert_eq!(
            audio_input_covering(observed, requested, 1, 1021),
            Ok(81_936)
        );
        let shifted = observed.replace("pts:90120", "pts:90520");
        assert_eq!(
            audio_input_covering(&shifted, requested, 1, 1021),
            Err("native CRA Resume audio input has a timestamp discontinuity".into())
        );
        assert!(audio_input_covering(
            observed,
            requested + 2_000_000 * i128::from(AAC_RATE),
            1,
            1021
        )
        .is_err());
    }
}
