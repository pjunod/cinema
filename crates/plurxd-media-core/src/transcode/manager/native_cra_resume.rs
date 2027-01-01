use std::{
    os::fd::AsRawFd as _,
    path::Path,
    sync::{Arc, LazyLock},
};

use plurx_core::fmp4::{self, track_projection::CopyTrackProjection, FragmentReader, Init, Unit};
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
/// One segment, and the enhancement layer the copy drops from it.
const MAX_OPENING_BYTES: usize = COPY_SEGMENT_MAX_BYTES / 2 * 3;
const MAX_CLOCK_BYTES: u64 = 128 * 1024;
const AUDIO_RATE: u32 = 48_000;
const AAC_LC_INITIAL_PADDING: u32 = 1024;
const EAC3_INITIAL_PADDING: u32 = 256;
const AUDIO_CLOCK_FD: i32 = 8;
// 9 is the object render's input.
const AUDIO_INPUT_CLOCK_FD: i32 = 10;

#[derive(Clone, Copy)]
enum EncodedAudioClock {
    Aac,
    Eac3 { channels: u16 },
    Flac { channels: u16 },
    Pcm { channels: u16 },
}

/// The object render a resumed opening reads its sound from.
#[derive(Clone, Copy)]
pub(super) struct ResumeObjectRender {
    pub(super) audio_index: i64,
    pub(super) start_seconds: f64,
}

impl EncodedAudioClock {
    fn frame_samples(self) -> u32 {
        match self {
            Self::Aac => 1024,
            Self::Eac3 { .. } => 1536,
            // `push_audio_delivery_args` fixes the block size.
            Self::Flac { .. } => 4096,
            // FFmpeg's raw PCM demuxer reads 4096 samples at a time.
            Self::Pcm { .. } => 4096,
        }
    }

    fn padding(self) -> u32 {
        match self {
            Self::Aac => AAC_LC_INITIAL_PADDING,
            Self::Eac3 { .. } => EAC3_INITIAL_PADDING,
            // Lossless blocks start on their first input sample.
            Self::Flac { .. } | Self::Pcm { .. } => 0,
        }
    }

    fn verify_init(self, init: &Init) -> Result<(), String> {
        match self {
            Self::Aac => CopyTrackProjection::new(init.clone()).map(|_| ()),
            Self::Eac3 { channels } => {
                CopyTrackProjection::new_with_eac3(init.clone(), channels).map(|_| ())
            }
            Self::Flac { channels } => {
                CopyTrackProjection::new_with_flac(init.clone(), channels).map(|_| ())
            }
            Self::Pcm { channels } => {
                CopyTrackProjection::new_with_pcm(init.clone(), channels).map(|_| ())
            }
        }
        .map_err(|error| error.to_string())
    }
}

struct OpeningCapture {
    output: bounded::Output,
    picture_clock: Vec<u8>,
    audio_clock: Vec<u8>,
    audio_input_clock: Vec<u8>,
}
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
        dropped_layers: &[u8],
        render: Option<ResumeObjectRender>,
        deadline: Instant,
    ) -> Result<NativeCraResume, String> {
        let (mut args, audio_recipe) = preflight_args(args)?;
        normalize_cra_decode_prefix(&mut args)?;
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
        if render.is_some() != matches!(audio_recipe, EncodedAudioClock::Pcm { .. }) {
            return Err("native CRA Resume object render and its arguments differ".into());
        }
        let runtime_cache = self.runtime_cache.clone();
        let owned_file = file.clone();
        let cleanup_permit = Arc::clone(&permit);
        let (source, capture) = wait_for_preview(deadline, Arc::clone(&permit), async move {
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
                Ok(()) => {
                    capture_opening(
                        input.source(),
                        &owned_file.path,
                        &args,
                        render,
                        &runtime_cache,
                        deadline,
                    )
                    .await
                }
                Err(error) => Err(error),
            };
            let source_read_failed = input.source().source_read_failed();
            input.close().await.map_err(|error| error.to_string())?;
            if source_read_failed {
                return Err("native CRA Resume could not read the held source".into());
            }
            let capture = captured?;
            check_preview_deadline(deadline)?;
            if !source.unchanged().await {
                return Err("native CRA Resume could not read the held source".into());
            }
            Ok((source, capture))
        })
        .await?;
        let version = source.object_version().to_owned();

        let mut reader = FragmentReader::new();
        reader.push(&capture.output.stdout);
        let Some(Unit::Init(init)) = reader.next_unit().map_err(|error| error.to_string())? else {
            return Err("native CRA Resume opening has no init".into());
        };
        let Some(Unit::Fragment(mut fragment)) =
            reader.next_unit().map_err(|error| error.to_string())?
        else {
            return Err("native CRA Resume opening has no fragment".into());
        };
        // The copy drops these before it compares its opening with this one.
        if let Some(video) = init.video().filter(|_| !dropped_layers.is_empty()) {
            fmp4::drop_dolby_vision_layers(
                &mut fragment,
                &init.tracks,
                video.id,
                video.nal_length_size,
                dropped_layers,
                true,
            )
            .map_err(|error| error.to_string())?;
        }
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
        for line in std::str::from_utf8(&capture.picture_clock)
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
        let decode_probe = tokio::time::timeout_at(deadline, self.decode_probe_identity.settled())
            .await
            .map_err(|_| PREVIEW_DEADLINE_ELAPSED.to_owned())?;
        let probe = self.probe_vod_source_with_budget(
            file,
            Arc::new(handle),
            deadline.saturating_duration_since(Instant::now()),
            true,
            decode_probe,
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
            &capture,
            audio_recipe,
            &init,
            &fragment,
            (origin, tick),
            &resume,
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

/// Keep the independent PTS during the CRA preroll. Give only the first three
/// packets an earlier decode schedule, then rejoin the original clock at
/// the fourth packet. The published producer must use exactly the
/// same recipe on both outputs as the successful private proof.
pub(super) fn normalize_cra_decode_prefix(args: &mut [String]) -> Result<(), &'static str> {
    let mut filters = args
        .windows(2)
        .enumerate()
        .filter_map(|(index, pair)| (pair[0] == "-bsf:v").then_some(index + 1));
    let (Some(media), Some(witness), None) = (filters.next(), filters.next(), filters.next())
    else {
        return Err("native CRA Resume video output filters differ");
    };
    // `null` when the copy's reader drops the enhancement layer.
    if !matches!(
        args[media].as_str(),
        "filter_units=remove_types=63" | "null"
    ) || args[witness] != "filter_units=pass_types=0-31"
    {
        return Err("native CRA Resume video output filters differ");
    }
    for index in [media, witness] {
        args[index].push_str(r",setts=pts=PTS:dts=if(lt(N\,3)\,DTS-(3-N)*DURATION\,DTS)");
    }
    Ok(())
}

fn preflight_args(args: &[String]) -> Result<(Vec<String>, EncodedAudioClock), String> {
    let mut args = args.to_vec();
    let mux_end = args
        .iter()
        .position(|arg| arg == "pipe:1")
        .ok_or("native CRA Resume mux output is absent")?;
    let option = |key: &str| {
        args[..mux_end]
            .windows(2)
            .find(|pair| pair[0] == key)
            .map(|pair| pair[1].as_str())
    };
    let recipe = match option("-c:a") {
        Some("aac") => EncodedAudioClock::Aac,
        Some("eac3") => {
            let channels = option("-ac")
                .and_then(|value| value.parse().ok())
                .filter(|channels| (1..=6).contains(channels))
                .ok_or("native CRA Resume does not have a qualified E-AC-3 channel layout")?;
            EncodedAudioClock::Eac3 { channels }
        }
        Some("flac") => {
            if option("-frame_size:a") != Some("4096") {
                return Err("native CRA Resume does not have a qualified FLAC block size".into());
            }
            let channels = option("-ac")
                .and_then(|value| value.parse().ok())
                .filter(|channels| matches!(channels, 6 | 8))
                .ok_or("native CRA Resume does not have a qualified FLAC channel layout")?;
            EncodedAudioClock::Flac { channels }
        }
        Some("pcm_s24le") => {
            let channels = option("-ac")
                .and_then(|value| value.parse().ok())
                .filter(|channels| *channels == 12)
                .ok_or("native CRA Resume does not have a qualified PCM channel layout")?;
            EncodedAudioClock::Pcm { channels }
        }
        _ => return Err("native CRA Resume does not have a qualified audio encoder".into()),
    };
    if option("-ar") != Some("48000") {
        return Err("native CRA Resume does not have a qualified audio sample rate".into());
    }
    args.splice(
        mux_end..mux_end,
        [
            "-frames:v".to_owned(),
            PROBE_FRAMES.to_string(),
            "-stats_enc_pre:a:0".to_owned(),
            format!("pipe:{AUDIO_INPUT_CLOCK_FD}"),
            "-stats_enc_pre_fmt:a:0".to_owned(),
            "{n} {tb} {pts} {samp}".to_owned(),
            "-stats_enc_post:a:0".to_owned(),
            format!("pipe:{AUDIO_CLOCK_FD}"),
            "-stats_enc_post_fmt:a:0".to_owned(),
            "{n} {tb} {pts} {dts} {size}".to_owned(),
        ],
    );
    let limit = args
        .iter()
        .rposition(|arg| arg == "-frames:v")
        .ok_or("native CRA Resume witness is unbounded")?;
    args[limit + 1] = PROBE_FRAMES.to_string();
    Ok((args, recipe))
}

async fn capture_opening(
    input: &SourceInput,
    path: &Path,
    args: &[String],
    render: Option<ResumeObjectRender>,
    runtime_cache: &Path,
    deadline: Instant,
) -> Result<OpeningCapture, String> {
    // The render reads the same stretch of the source a second time.
    input.seal_read_ceiling(MAX_SOURCE_BYTES * if render.is_some() { 2 } else { 1 })?;
    let (write, read) = crate::copyrange::pipes::output_pair()?;
    let (audio_write, audio_read) = crate::copyrange::pipes::output_pair()?;
    let (audio_input_write, audio_input_read) = crate::copyrange::pipes::output_pair()?;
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
    // Dropped with this function, once the opening has ended.
    let (render_pcm, _render) = render
        .map(|render| {
            input.share_with_object_render();
            crate::object_render_stage::start(
                crate::object_render_stage::RenderSource::Url(input.url()),
                render.audio_index,
                render.start_seconds,
                0,
                runtime_cache,
            )
        })
        .transpose()?
        .unzip();
    let descriptors = Descriptors::from_mappings(
        &[
            (write.as_raw_fd(), 7),
            (audio_write.as_raw_fd(), AUDIO_CLOCK_FD),
            (audio_input_write.as_raw_fd(), AUDIO_INPUT_CLOCK_FD),
        ],
        None,
    );
    let descriptors = match &render_pcm {
        Some(pcm) => descriptors.with_object_render_input(pcm),
        None => descriptors,
    };
    let manifest = descriptors
        .prepare(&mut command, ChildStdios::CAPTURED)
        .map_err(|error| error.to_string())?;
    drop(render_pcm);
    drop(write);
    drop(audio_write);
    drop(audio_input_write);
    let timeout = deadline.saturating_duration_since(Instant::now());
    if timeout.is_zero() {
        return Err("native CRA Resume opening deadline elapsed".into());
    }
    let (output, picture_clock, audio_clock, audio_input_clock) = tokio::join!(
        async move {
            let output = source_lifetime::mediated(bounded::output_command_with_descriptors(
                &mut command,
                timeout,
                MAX_OPENING_BYTES + 1,
                ChildWork::realtime("native CRA Resume opening"),
                manifest,
            ))
            .await;
            // The command's pre-exec hook retains the parent copy of pipe 7.
            drop(command);
            output
        },
        read_clock(read, deadline),
        read_clock(audio_read, deadline),
        read_clock(audio_input_read, deadline),
    );
    let output = output.map_err(|error| error.to_string())?;
    let picture_clock = picture_clock?;
    let audio_clock = audio_clock?;
    let audio_input_clock = audio_input_clock?;
    if !output.status.success() {
        return Err("native CRA Resume opening child failed".into());
    }
    if output.stdout.len() > MAX_OPENING_BYTES
        || output.stderr.len() > MAX_CLOCK_BYTES as usize
        || picture_clock.len() as u64 > MAX_CLOCK_BYTES
        || audio_clock.len() as u64 > MAX_CLOCK_BYTES
        || audio_input_clock.len() as u64 > MAX_CLOCK_BYTES
    {
        return Err("native CRA Resume opening exceeded its bounded observation".into());
    }
    Ok(OpeningCapture {
        output,
        picture_clock,
        audio_clock,
        audio_input_clock,
    })
}

async fn read_clock(read: tokio::net::UnixStream, deadline: Instant) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    tokio::time::timeout_at(
        deadline,
        read.take(MAX_CLOCK_BYTES + 1).read_to_end(&mut bytes),
    )
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    Ok(bytes)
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
    capture: &OpeningCapture,
    recipe: EncodedAudioClock,
    init: &Init,
    fragment: &fmp4::Fragment,
    source_clock: (DvSourceOrigin, (u32, u32)),
    resume: &fmp4::video_splice::VerifiedCraResume,
    requested_us: u64,
) -> Result<(), String> {
    recipe.verify_init(init)?;
    let audio = init
        .tracks
        .iter()
        .find(|track| track.kind == fmp4::TrackKind::Audio && track.timescale == AUDIO_RATE)
        .and_then(|track| fragment.track(track.id))
        .ok_or("native CRA Resume has no qualified audio clock")?;
    if let EncodedAudioClock::Pcm { channels } = recipe {
        verify_pcm_extents(audio, channels)?;
    }
    let audio_input_clock = std::str::from_utf8(&capture.audio_input_clock)
        .map_err(|_| "native CRA Resume audio input clock is malformed")?;
    let (origin, source_tick) = source_clock;
    let (origin_num, origin_den) = origin.exact();
    // Matroska reports a whole demux tick; rescaling adds at most one audio tick.
    let source_tick_us = (u64::from(source_tick.0) * 1_000_000).div_ceil(u64::from(source_tick.1));
    let tolerance_us = i128::from(source_tick_us) + 21;
    // Reframing decoded input for a fixed-size encoder can inherit rounding
    // at both packet edges. Keep that allowance out of the A/V origin check.
    let packet_tolerance_us = i128::from(source_tick_us) * 2 + 21;
    let packet_tolerance_ticks = (packet_tolerance_us * i128::from(AUDIO_RATE) / 1_000_000) as u32;
    let media_origin_us = resume.binding.media_origin_us;
    let media_positions = [
        i128::from(requested_us) - i128::from(media_origin_us),
        i128::from(resume.media_position_us),
    ]
    .map(|position| position * i128::from(AUDIO_RATE));
    let scale = i128::from(AUDIO_RATE) * i128::from(origin_den);
    let target = i128::from(requested_us) * scale
        + i128::from(origin_num) * i128::from(AUDIO_RATE) * 1_000_000;
    let first_input = audio_input_covering(
        audio_input_clock,
        target,
        i128::from(origin_den),
        packet_tolerance_us,
    )?;
    let packets = std::str::from_utf8(&capture.audio_clock)
        .map_err(|_| "native CRA Resume encoded audio clock is malformed")?;
    let offset = encoded_audio_offset(
        packets,
        audio,
        first_input - i128::from(recipe.padding()),
        recipe.frame_samples(),
        packet_tolerance_ticks,
        media_positions,
    )?;
    let audio_origin = (offset * i128::from(origin_den)
        - i128::from(origin_num) * i128::from(AUDIO_RATE))
        * 1_000_000;
    if audio_origin.abs_diff(i128::from(media_origin_us) * scale) > (tolerance_us * scale) as u128 {
        return Err("native CRA Resume audio and video film origins differ".into());
    }
    Ok(())
}

/// A PCM sample lasts exactly as long as the sound in it. One the muxer
/// stretched back to its zero does not, and a player cannot render the gap.
fn verify_pcm_extents(audio: &fmp4::TrackFragment, channels: u16) -> Result<(), String> {
    let frame = u64::from(channels) * 3;
    if audio
        .samples()
        .any(|sample| u64::from(sample.duration) * frame != u64::from(sample.size))
    {
        return Err("native CRA Resume object render was stretched".into());
    }
    Ok(())
}

fn encoded_audio_offset(
    clock: &str,
    audio: &fmp4::TrackFragment,
    expected_first_pts: i128,
    frame_samples: u32,
    packet_tolerance: u32,
    media_positions: [i128; 2],
) -> Result<i128, String> {
    let invalid = "native CRA Resume encoded audio and mux sample clocks differ";
    let mut records = clock.lines();
    let mut media_dts = i128::from(audio.base_decode_time);
    let mut steady = None;
    let mut previous = None;
    let mut covered = [false; 2];
    for (index, sample) in audio.samples().enumerate() {
        let record = records.next().ok_or(invalid)?;
        let mut fields = record.split_ascii_whitespace();
        let ordinal = fields.next().and_then(|field| field.parse::<usize>().ok());
        let tick = fields.next();
        let pts = fields.next().and_then(|field| field.parse::<i64>().ok());
        let dts = fields.next().and_then(|field| field.parse::<i64>().ok());
        let size = fields.next().and_then(|field| field.parse::<u32>().ok());
        let dts = i128::from(dts.ok_or(invalid)?);
        if ordinal != Some(index)
            || tick != Some("1/48000")
            || pts.map(i128::from) != Some(dts)
            || size != Some(sample.size)
            || fields.next().is_some()
            || sample.duration == 0
            || sample.size == 0
            || sample.cto != 0
            || previous.is_some_and(|previous| dts <= previous)
        {
            return Err(invalid.into());
        }
        if index == 0 {
            if dts != expected_first_pts {
                return Err("native CRA Resume encoded audio priming differs".into());
            }
        } else {
            // The MOV writer can zero the first DTS by stretching its sample.
            // Use the subsequent samples, whose on-wire durations must match
            // the independent same-child timestamps within one audio tick.
            let offset = dts - media_dts;
            if (*steady.get_or_insert(offset)).abs_diff(offset) > 1
                || sample.duration.abs_diff(frame_samples) > packet_tolerance
            {
                return Err(invalid.into());
            }
            // A declared MP4 duration can bridge a timestamp gap or exceed
            // the final decoded access unit. Require coverage by real samples.
            let end = media_dts + i128::from(sample.duration.min(frame_samples));
            for (covered, position) in covered.iter_mut().zip(media_positions) {
                *covered |= (media_dts * 1_000_000..end * 1_000_000).contains(&position);
            }
        }
        previous = Some(dts);
        media_dts += i128::from(sample.duration);
    }
    if !covered.into_iter().all(|covered| covered) {
        return Err("encoded audio does not cover the native CRA Resume".into());
    }
    steady.ok_or_else(|| invalid.into())
}

fn audio_input_covering(
    clock: &str,
    target: i128,
    origin_den: i128,
    tolerance_us: i128,
) -> Result<i128, String> {
    let invalid = "native CRA Resume audio uses an unproved input clock";
    let mut first = None;
    let mut previous = None::<(i128, i128)>;
    for (index, record) in clock.lines().enumerate() {
        let mut fields = record.split_ascii_whitespace();
        let ordinal = fields.next().and_then(|field| field.parse::<usize>().ok());
        let tick = fields.next();
        let pts = fields.next().and_then(|field| field.parse::<i64>().ok());
        let count = fields.next().and_then(|field| field.parse::<u32>().ok());
        if ordinal != Some(index) || tick != Some("1/48000") || fields.next().is_some() {
            return Err(invalid.into());
        }
        let pts = i128::from(pts.ok_or(invalid)?);
        let count = count.filter(|count| *count != 0).ok_or(invalid)?;
        let first = *first.get_or_insert(pts);
        let end = pts + i128::from(count);
        if previous.is_some_and(|(previous_pts, previous_end)| {
            pts <= previous_pts
                || pts.abs_diff(previous_end) * 1_000_000
                    > (tolerance_us * i128::from(AUDIO_RATE)) as u128
        }) {
            return Err("native CRA Resume audio input has a timestamp discontinuity".into());
        }
        previous = Some((pts, end));
        if end * 1_000_000 * origin_den > target && pts * 1_000_000 * origin_den <= target {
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
    fn normalize_cra_prefix_uses_the_same_recipe_on_both_video_outputs() {
        let mut args = [
            "-bsf:v",
            "filter_units=remove_types=63",
            "-c:a",
            "eac3",
            "pipe:1",
            "-bsf:v",
            "filter_units=pass_types=0-31",
            "pipe:7",
        ]
        .map(str::to_owned);
        let before = args.clone();
        normalize_cra_decode_prefix(&mut args).expect("the copy media and picture witness filters");
        let correction = args[1]
            .strip_prefix(&before[1])
            .expect("intact media filter")
            .to_owned();
        assert!(correction.starts_with(",setts=pts=PTS:"));
        assert_eq!(args[6].strip_prefix(&before[6]), Some(correction.as_str()));
        assert_eq!(&args[2..6], &before[2..6]);
        assert_eq!(args[7], before[7]);
        let normalized = args.clone();
        assert!(normalize_cra_decode_prefix(&mut args).is_err());
        assert_eq!(args, normalized);

        // The copy whose reader drops the enhancement layer filters nothing.
        let mut args = before;
        args[1] = "null".to_owned();
        normalize_cra_decode_prefix(&mut args).expect("an unfiltered copy");
        assert_eq!(args[1].strip_prefix("null"), Some(correction.as_str()));
    }

    #[test]
    fn flac_resume_is_proved_only_for_the_fixed_block_encode() {
        let args = |channels: &str, block: &str| {
            [
                "-map",
                "0:v:0",
                "-c:v",
                "copy",
                "-c:a",
                "flac",
                "-ac",
                channels,
                "-frame_size:a",
                block,
                "-ar",
                "48000",
                "pipe:1",
                "-frames:v",
                "1",
                "pipe:7",
            ]
            .map(str::to_owned)
        };
        for channels in [6_u16, 8] {
            let (_, clock) =
                preflight_args(&args(&channels.to_string(), "4096")).expect("lossless encode");
            assert_eq!((clock.frame_samples(), clock.padding()), (4096, 0));
            assert!(matches!(clock, EncodedAudioClock::Flac { channels: c } if c == channels));
        }
        assert!(preflight_args(&args("2", "4096")).is_err());
        assert!(preflight_args(&args("8", "40")).is_err());
    }

    #[test]
    fn the_object_render_is_proved_only_when_no_sample_is_stretched() {
        let args = |channels: &str| {
            [
                "-c:a",
                "pcm_s24le",
                "-ac",
                channels,
                "-ar",
                "48000",
                "pipe:1",
                "-frames:v",
                "1",
                "pipe:7",
            ]
            .map(str::to_owned)
        };
        let (_, clock) = preflight_args(&args("12")).expect("object render");
        assert!(matches!(clock, EncodedAudioClock::Pcm { channels: 12 }));
        assert_eq!((clock.frame_samples(), clock.padding()), (4096, 0));
        assert!(preflight_args(&args("8")).is_err());

        let track = |first: u32| fmp4::TrackFragment {
            track_id: 2,
            base_decode_time: 0,
            runs: vec![fmp4::Run {
                version: 0,
                composition_offsets_present: false,
                data_offset: 0,
                data_offset_at: None,
                samples: [first, 4096]
                    .into_iter()
                    .map(|duration| fmp4::Sample {
                        duration,
                        size: 4096 * 36,
                        size_at: None,
                        flags: 0,
                        cto: 0,
                    })
                    .collect(),
            }],
        };
        assert!(verify_pcm_extents(&track(4096), 12).is_ok());
        assert!(verify_pcm_extents(&track(4096 + 3_984), 12).is_err());
    }

    #[test]
    fn encoded_audio_clock_uses_the_first_steady_sample_after_mux_stretch() {
        for (padding, frame_samples, durations, times) in [
            (
                1024,
                1024,
                [6048, 1016, 1008],
                [25670672, 25671696, 25672712],
            ),
            (
                256,
                1536,
                [7304, 1520, 1520],
                [25671440, 25672952, 25674472],
            ),
            (0, 4096, [10128, 4080, 4096], [25671696, 25675776, 25679856]),
        ] {
            let mut track = fmp4::TrackFragment {
                track_id: 2,
                base_decode_time: 0,
                runs: vec![fmp4::Run {
                    version: 0,
                    composition_offsets_present: false,
                    data_offset: 0,
                    data_offset_at: None,
                    samples: durations
                        .into_iter()
                        .map(|duration| fmp4::Sample {
                            duration,
                            size: 400,
                            size_at: None,
                            flags: 0,
                            cto: 0,
                        })
                        .collect(),
                }],
            };
            let observed = times
                .iter()
                .enumerate()
                .map(|(n, pts)| format!("{n} 1/48000 {pts} {pts} 400\n"))
                .collect::<String>();
            let expected = 25_671_696 - padding;
            let verify = |clock: &str, track: &fmp4::TrackFragment, first, point| {
                encoded_audio_offset(clock, track, first, frame_samples, 96, [point; 2])
            };
            let point = i128::from(durations[0] + 200) * 1_000_000;
            assert_eq!(verify(&observed, &track, expected, point), Ok(25_665_648));
            assert!(verify(&observed, &track, expected + 2, point).is_err());
            assert!(verify(
                observed.lines().next().expect("first"),
                &track,
                expected,
                point
            )
            .is_err());
            let final_start = durations[0] + durations[1];
            track.runs[0].samples[2].duration = frame_samples + 96;
            // The written last sample can outlast the actual decoded access unit.
            let after_last = i128::from(final_start + frame_samples + 1) * 1_000_000;
            assert!(verify(&observed, &track, expected, after_last).is_err());
            // A matching jump in the producer and mux would otherwise retain the offset.
            track.runs[0].samples[2].duration = durations[2];
            track.runs[0].samples[1].duration += 200;
            let shifted = observed.replace(&times[2].to_string(), &(times[2] + 200).to_string());
            assert!(verify(&shifted, &track, expected, point).is_err());
        }
    }

    #[test]
    fn audio_input_checks_neighboring_boundaries_and_requires_actual_coverage() {
        let observed = (0..12)
            .map(|n| format!("{n} 1/48000 {} 512\n", n * 504))
            .collect::<String>();
        assert_eq!(
            audio_input_covering(&observed, 5000 * 1_000_000, 1, 1021),
            Ok(0)
        );
        let gap = "\
0 1/48000 0 512\n\
1 1/48000 580 512\n";
        assert!(audio_input_covering(gap, 520 * 1_000_000, 1, 1021).is_err());
    }

    #[test]
    fn selected_aac_witness_covers_resume_with_no_input_clock_gap() {
        let observed = "\
0 1/48000 81936 4096\n\
1 1/48000 86032 4096\n\
2 1/48000 90120 4096\n";
        let requested = 1_950_000i128 * i128::from(AUDIO_RATE);
        assert_eq!(
            audio_input_covering(observed, requested, 1, 1021),
            Ok(81_936)
        );
        let shifted = observed.replace("90120", "90520");
        assert_eq!(
            audio_input_covering(&shifted, requested, 1, 1021),
            Err("native CRA Resume audio input has a timestamp discontinuity".into())
        );
        assert!(audio_input_covering(
            observed,
            requested + 2_000_000 * i128::from(AUDIO_RATE),
            1,
            1021
        )
        .is_err());
    }
}
