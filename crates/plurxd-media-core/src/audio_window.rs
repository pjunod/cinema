//! One bounded window of one soundtrack as 16 kHz mono PCM, for a client that
//! captions on its own hardware (`docs/features/DEVICE-CAPTIONS.md`).
//!
//! The decode keeps the clock the stored transcription keeps
//! (`subtitle_transcription`, `subtitle_translation`): source timestamps from
//! the container's start, silence for leading samples and gaps, drops for
//! overlaps, never retimed speech. Sample 0 of the answer is therefore film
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

fn filter(window: AudioWindow) -> String {
    let begin = window.from_ms * (SAMPLE_RATE / 1_000);
    let end = begin + window.duration_ms * (SAMPLE_RATE / 1_000);
    format!(
        "aresample=16000:async=1:first_pts={begin}:min_comp=0:min_hard_comp=0:max_soft_comp=0,atrim=start_pts={begin}:end_pts={end},asetpts=PTS-STARTPTS"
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

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(
            after("-af").contains("first_pts=1448000:min_comp=0:min_hard_comp=0:max_soft_comp=0,")
        );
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
