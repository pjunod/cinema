//! One bounded window of one soundtrack as 16 kHz mono PCM, for a client that
//! captions on its own hardware (`docs/features/DEVICE-CAPTIONS.md`).
//!
//! The decode keeps the clock the stored transcription keeps
//! (`subtitle_transcription`, `subtitle_translation`): source timestamps from
//! the container's start, silence for leading samples and gaps, drops for
//! overlaps, never retimed speech. Timestamps that are only rounded are not
//! gaps ([`resample_held_from`]). Sample 0 of the answer is therefore film
//! time `from_ms`, and a client can place recognized words without any other
//! fact. Nothing here touches a playback session, a cache or the store.

use std::path::Path;
use std::time::Duration;

/// Longest window one request may ask for.
pub const MAX_WINDOW_MS: i64 = 60_000;
/// The window served when the request names no length.
pub const DEFAULT_WINDOW_MS: i64 = 30_000;
const SAMPLE_RATE: i64 = 16_000;
const BYTES_PER_MS: i64 = SAMPLE_RATE * 2 / 1_000;
/// Decoded ahead of the window and trimmed away, so a codec with a long
/// frame or a late keyframe still yields sample-exact audio at `from_ms`.
const PREROLL_MS: i64 = 2_000;
/// Opening and seeking a cold network source.
const WALL_OPEN: Duration = Duration::from_secs(10);
const WAV_HEADER_BYTES: usize = 44;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioWindow {
    /// ffmpeg `0:a:{n}` ordinal, as `AudioStream::index`.
    pub audio_index: i64,
    pub from_ms: i64,
    pub duration_ms: i64,
}

/// The open allowance plus a decode no slower than four times real time.
fn wall(window: AudioWindow) -> Duration {
    WALL_OPEN + Duration::from_millis(u64::try_from(window.duration_ms / 4).unwrap_or(0))
}

fn seconds(ms: i64) -> String {
    format!("{}.{:03}", ms / 1_000, ms % 1_000)
}

/// Resample to 16 kHz from film sample `begin` on: silence before the first
/// sample and in gaps, drops for overlaps, never retimed speech. The input must
/// be in a 1/16000 time base (`asettb`); the output keeps film time.
///
/// The resampler runs with `begin` as zero. FFmpeg reads a non-zero `first_pts`
/// at the wrong rate when the input is not at 16 kHz: from 48 kHz it starts at a
/// third of the asked position and fills the rest with silence. That was
/// gigabytes per window, and with eight channels no TrueHD window past 17.5
/// minutes ever came out. Zero is zero at any rate.
pub(crate) fn resample_from(begin: i64) -> String {
    resample("PTS", begin)
}

/// [`resample_from`] for an input stamped in coarse container ticks: every
/// sample is placed by its count from the first timestamp. Following rounded
/// timestamps instead cuts a few milliseconds of speech at each early one and
/// inserts silence at each correction. Only for a caller that bounds how far the
/// timestamps leave the count, because a real gap closes up here.
pub(crate) fn resample_counted_from(begin: i64) -> String {
    resample("STARTPTS+round(N/SR/TB)", begin)
}

/// [`resample_from`] for a caller that does not check the timestamps first.
///
/// Samples are placed by their count while the timestamps stay within half a
/// frame of it, 10 ms at most: some muxers write DTS frames up to 5 ms early in
/// a millisecond clock, and following that cuts the sound a hundred times a
/// second. A lost or repeated frame moves the clock by a whole frame, so there,
/// and where a drift has added up, the count starts again from the timestamp and
/// the gap or overlap is kept. Frames too short for that get two milliseconds,
/// the rounding of one container tick at each end.
///
/// Variable 0 is the timestamp the count starts from, 1 the samples before it
/// and 2 where the count puts this frame.
fn resample_held_from(begin: i64) -> String {
    resample(
        "(st(2,ld(0)+round((N-ld(1))/SR/TB));if(gt(N,0)*lte(abs(PTS-ld(2)),max(33,min(S/SR/2,0.01)/TB)),ld(2),st(1,N);st(0,PTS)))",
        begin,
    )
}

fn resample(input_pts: &str, begin: i64) -> String {
    format!(
        "asetpts='{input_pts}-({begin})',aresample=16000:async=1:first_pts=0:min_comp=0:min_hard_comp=0:max_soft_comp=0,asetpts=PTS+({begin})"
    )
}

fn filter(window: AudioWindow) -> String {
    let begin = window.from_ms * (SAMPLE_RATE / 1_000);
    let end = begin + window.duration_ms * (SAMPLE_RATE / 1_000);
    format!(
        "asettb=1/16000,{},atrim=start_pts={begin}:end_pts={end},asetpts=PTS-STARTPTS",
        resample_held_from(begin)
    )
}

/// Everything before `-i` and after it; the input is named by the caller
/// (a held descriptor on Unix, a re-verified path on Windows).
fn arguments(window: AudioWindow, input: &std::ffi::OsStr) -> Vec<std::ffi::OsString> {
    let preroll = seconds((window.from_ms - PREROLL_MS).max(0));
    let filter = filter(window);
    let length = seconds(window.duration_ms);
    let map = format!("0:a:{}", window.audio_index);
    let mut args: Vec<std::ffi::OsString> = [
        "-nostdin",
        "-hide_banner",
        "-v",
        "error",
        "-copyts",
        "-start_at_zero",
        "-protocol_whitelist",
        "file,pipe",
        "-threads",
        "1",
        "-filter_threads",
        "1",
        "-ss",
        preroll.as_str(),
        "-i",
    ]
    .iter()
    .map(Into::into)
    .collect();
    args.push(input.to_owned());
    args.extend(
        [
            "-map",
            map.as_str(),
            "-vn",
            "-sn",
            "-dn",
            "-af",
            filter.as_str(),
            "-threads",
            "1",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-c:a",
            "pcm_s16le",
            "-t",
            length.as_str(),
            "-f",
            "s16le",
            "pipe:1",
        ]
        .iter()
        .map(std::ffi::OsString::from),
    );
    args
}

/// A canonical 44-byte WAV header over `pcm`. ffmpeg cannot write the sizes
/// into a pipe, so the header is made here from the bytes actually decoded.
fn wav(pcm: &[u8]) -> Vec<u8> {
    let data = u32::try_from(pcm.len()).unwrap_or(u32::MAX - 36);
    let rate = SAMPLE_RATE as u32;
    let mut out = Vec::with_capacity(WAV_HEADER_BYTES + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

/// Decode `window` from the already-open `source` into a WAV document. The
/// window is shorter than asked where the soundtrack ends inside it.
///
/// The caller holds the CPU admission for this and awaits it; to stop early it
/// cancels the `plurx_core::process::bounded` scope, which kills and reaps.
pub async fn decode(
    decoder: &str,
    source: &std::fs::File,
    source_path: &Path,
    window: AudioWindow,
) -> Result<Vec<u8>, String> {
    let mut command = tokio::process::Command::new(decoder);
    #[cfg(unix)]
    {
        let _ = source_path;
        command.args(arguments(window, std::ffi::OsStr::new("/dev/fd/3")));
        crate::ffmpeg::inherit_file_descriptors(&mut command, &[(source, 3)]);
    }
    #[cfg(windows)]
    {
        crate::ffmpeg::verify_windows_source_path(source, source_path)?;
        command.args(arguments(window, source_path.as_os_str()));
    }
    let limit = usize::try_from(window.duration_ms * BYTES_PER_MS + 4096)
        .map_err(|_| "audio window length is out of range".to_owned())?;
    let output = plurx_core::process::bounded::output_command(
        &mut command,
        wall(window),
        limit,
        plurx_core::process::ChildWork::realtime("audio window for on-device captions"),
    )
    .await
    .map_err(|error| format!("audio window decode: {error}"))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "audio window decode {}: {}",
            output.status,
            detail.trim().chars().take(400).collect::<String>()
        ));
    }
    let mut pcm = output.stdout;
    pcm.truncate(pcm.len() & !1);
    Ok(wav(&pcm))
}

/// Eight channels in 40-sample frames, as Dolby TrueHD decodes, from 1,073 s of
/// a film on: a tone in the second half of each second, silence in the first.
/// An input for the window tests, so that they need no long file.
#[cfg(test)]
pub(crate) const LATE_SURROUND: &str = "aevalsrc=gte(mod(t\\,1)\\,0.5)*0.5*sin(880*PI*t):s=48000:d=44,aformat=sample_fmts=s32:channel_layouts=7.1,asetnsamples=40,asetpts=PTS+1073*48000";

/// A window of [`LATE_SURROUND`] from a whole second on is in place.
#[cfg(test)]
pub(crate) fn assert_late_surround(pcm: &[u8], seconds: usize) {
    assert_eq!(pcm.len(), seconds * 32_000);
    for (second, half) in pcm.chunks(16_000).enumerate() {
        let peak = |bytes: &[u8]| {
            bytes
                .chunks_exact(2)
                .map(|sample| i16::from_le_bytes([sample[0], sample[1]]).unsigned_abs())
                .max()
                .expect("samples")
        };
        // Clear of the resampler's ringing at each edge.
        let middle = peak(&half[200..half.len() - 200]);
        if second % 2 == 0 {
            assert!(middle < 20, "half second {second} is silent: {middle}");
        } else {
            assert!(middle > 200, "half second {second} is heard: {middle}");
        }
    }
}

/// Where a 440 Hz tone at 16 kHz is broken, as sample positions. Each sample of
/// a pure tone follows from the two before it, so any cut or inserted silence
/// stands out.
#[cfg(test)]
pub(crate) fn tone_breaks(sound: &[f64]) -> Vec<usize> {
    let turn = 2.0 * (2.0 * std::f64::consts::PI * 440.0 / 16_000.0).cos();
    sound
        .windows(3)
        .enumerate()
        .filter(|(_, three)| (three[0] + three[2] - turn * three[1]).abs() > 16.0)
        .map(|(at, _)| at)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`tone_window`] in 512-sample frames whose timestamps step 10 ms and are
    /// corrected every eighth frame, as some films carry DTS. `late` is added to
    /// the milliseconds of packet `N`.
    async fn grouped_tone_window(late: &str) -> Vec<f64> {
        let stamps = format!("floor(floor(N/8)*4096/48)+10*mod(N\\,8)+{late}");
        tone_window(512, &stamps).await
    }

    /// Ten seconds of a tone in `frame`-sample frames, in a Matroska file with
    /// packet `N` stamped `stamps` milliseconds. Returns the window from 2 s to
    /// 8 s, in samples.
    async fn tone_window(frame: u32, stamps: &str) -> Vec<f64> {
        let root = tempfile::tempdir().expect("fixture directory");
        let path = root.path().join("grouped.mkv");
        let tone = format!("aevalsrc=0.5*sin(880*PI*t):s=48000:d=10,asetnsamples={frame}");
        let stamps = format!("setts=ts='round(({stamps})/1000/TB)'");
        let mut command = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin());
        command
            .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i"])
            .arg(&tone)
            .args(["-c:a", "pcm_s16le", "-bsf:a", &stamps])
            .arg(&path);
        let made = plurx_core::process::bounded::output_command(
            &mut command,
            Duration::from_secs(60),
            4096,
            plurx_core::process::ChildWork::background("grouped timestamp fixture"),
        )
        .await
        .expect("the fixture is written");
        assert!(
            made.status.success(),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
        let source = std::fs::File::open(&path).expect("source");
        let window = AudioWindow {
            audio_index: 0,
            from_ms: 2_000,
            duration_ms: 6_000,
        };
        let document = decode(&crate::ffmpeg::ffmpeg_bin(), &source, &path, window)
            .await
            .expect("window");
        let sound: Vec<f64> = document[WAV_HEADER_BYTES..]
            .chunks_exact(2)
            .map(|sample| f64::from(i16::from_le_bytes([sample[0], sample[1]])))
            .collect();
        assert_eq!(sound.len(), 96_000);
        assert!(sound.iter().any(|sample| *sample > 8_000.0), "it is heard");
        sound
    }

    #[tokio::test]
    async fn a_window_with_grouped_timestamps_is_heard_without_cuts() {
        let breaks = tone_breaks(&grouped_tone_window("0").await);
        assert_eq!(breaks, Vec::<usize>::new(), "the tone is cut");
    }

    /// Sound missing for 250 ms from packet 376 (4.0107 s) on stays missing, and
    /// what follows is heard at its own time.
    #[tokio::test]
    async fn a_window_keeps_a_real_gap_between_grouped_timestamps() {
        let sound = grouped_tone_window("250*gte(N\\,376)").await;
        let gap = 32_170..36_170;
        // After a gap the resampler settles by a few samples one frame (171) on,
        // whatever the timestamps; each edge also rings.
        let (near, clear) = (240, 200);
        assert!(
            sound[gap.start + clear..gap.end - clear]
                .iter()
                .all(|sample| sample.abs() < 20.0),
            "the gap is silent"
        );
        let breaks = tone_breaks(&sound);
        assert!(!breaks.is_empty());
        for at in breaks {
            assert!(
                at.abs_diff(gap.start) < near || at.abs_diff(gap.end) < near,
                "the tone is cut at {at}"
            );
        }
    }

    /// A jump shorter than a frame but longer than half of one is not rounding.
    #[tokio::test]
    async fn a_window_keeps_a_jump_of_more_than_half_a_frame() {
        let breaks = tone_breaks(&grouped_tone_window("8*gte(N\\,376)").await);
        assert!(!breaks.is_empty(), "the jump is kept");
        for at in breaks {
            assert!(at.abs_diff(32_170) < 400, "the tone is cut at {at}");
        }
    }

    /// Dolby TrueHD's 40-sample frames are shorter than the clock's own tick, so
    /// half a frame is less than the rounding.
    #[tokio::test]
    async fn a_window_of_very_short_frames_is_heard_without_cuts() {
        let sound = tone_window(40, "floor(N*40/48+1.3*mod(N*7\\,11)/11)").await;
        assert_eq!(tone_breaks(&sound), Vec::<usize>::new(), "the tone is cut");
    }

    /// A clock that runs 0.2% fast is followed, not counted past, and without a
    /// cut at every frame.
    #[tokio::test]
    async fn a_window_follows_a_clock_that_drifts() {
        let breaks = tone_breaks(&grouped_tone_window("0.002*N*512/48").await);
        // Six seconds hold 12 ms of drift, so the count is corrected at least
        // once. Each correction leaves two or three separate clicks; a cut at
        // every frame leaves hundreds.
        let clicks = breaks.windows(2).filter(|two| two[1] - two[0] > 40).count();
        assert!(!breaks.is_empty(), "the drift is followed");
        assert!(clicks < 12, "the tone is cut {clicks} times");
    }

    #[tokio::test]
    async fn a_late_eight_channel_window_is_heard_where_it_was_asked_for() {
        let window = AudioWindow {
            audio_index: 0,
            from_ms: 1_075_000,
            duration_ms: 30_000,
        };
        let mut command = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin());
        command
            .args(["-nostdin", "-v", "error", "-copyts", "-threads", "1"])
            .args(["-filter_threads", "1", "-f", "lavfi", "-i", LATE_SURROUND])
            .args(["-af", &filter(window), "-ac", "1", "-ar", "16000"])
            .args(["-c:a", "pcm_s16le", "-t", "30", "-f", "s16le", "pipe:1"]);
        let output = plurx_core::process::bounded::output_command(
            &mut command,
            Duration::from_secs(60),
            1_000_000,
            plurx_core::process::ChildWork::background("late window fixture"),
        )
        .await
        .expect("the window ends");
        assert!(output.status.success());
        assert_late_surround(&output.stdout, 30);
    }

    const WINDOW: AudioWindow = AudioWindow {
        audio_index: 1,
        from_ms: 90_500,
        duration_ms: 30_000,
    };

    #[test]
    fn the_window_trims_on_the_film_clock_after_a_preroll() {
        let args = arguments(WINDOW, std::ffi::OsStr::new("/dev/fd/3"));
        let args: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
        let after = |flag: &str| {
            let at = args.iter().position(|arg| arg == flag).expect(flag);
            args[at + 1].to_string()
        };
        assert_eq!(after("-ss"), "88.500");
        assert_eq!(after("-map"), "0:a:1");
        assert_eq!(after("-t"), "30.000");
        assert!(after("-af").contains("-(1448000)',aresample=16000:async=1:first_pts=0:"));
        assert!(after("-af").contains("atrim=start_pts=1448000:end_pts=1928000,"));
        let start = arguments(
            AudioWindow {
                from_ms: 500,
                ..WINDOW
            },
            std::ffi::OsStr::new("x"),
        );
        let at = start.iter().position(|arg| arg == "-ss").expect("-ss");
        assert_eq!(start[at + 1], "0.000");
    }

    #[test]
    fn the_wall_is_sized_to_the_window() {
        let longest = wall(AudioWindow {
            duration_ms: MAX_WINDOW_MS,
            ..WINDOW
        });
        assert_eq!(longest, Duration::from_secs(25));
        assert!(wall(WINDOW) < longest);
    }

    #[test]
    fn the_header_states_the_bytes_that_follow() {
        let document = wav(&[1, 2, 3, 4]);
        assert_eq!(document.len(), 48);
        assert_eq!(&document[..4], b"RIFF");
        assert_eq!(&document[4..8], &40u32.to_le_bytes());
        assert_eq!(&document[24..28], &16_000u32.to_le_bytes());
        assert_eq!(&document[40..44], &4u32.to_le_bytes());
        assert_eq!(&document[44..], &[1, 2, 3, 4]);
    }
}
