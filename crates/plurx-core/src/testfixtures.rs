//! Media fixtures for the tests, built by the local ffmpeg on first use.
//!
//! Two crates need the same bytes: `plurx_core::fmp4` proves the reader and
//! the merger against them, and `plurxd::copyseg` drives a whole session
//! through them. Generating them in one place means the two suites cannot
//! drift onto subtly different GOP structures and disagree about what the
//! classifier should have said.
//!
//! Compiled only for tests — `#[cfg(test)]` inside this crate, and behind the
//! `fixtures` feature that `plurxd`'s dev-dependencies turn on. It is not part
//! of the shipped library.
//!
//! Everything lands in `target/fixtures/` and is reused across runs. The
//! sources are small on purpose (12 s of 640x360): CI pays for every x265
//! encode, and none of the properties under test — GOP structure, box layout,
//! sample timing — care how big the picture is.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Closed authority records from a completed legacy private activation.
pub fn legacy_private_singleton(root: &Path) {
    use serde_json::json;
    let active = root.join("hiqlite");
    let image = active.join("state_machine/db/plurx.db");
    std::fs::create_dir_all(image.parent().expect("state machine directory"))
        .expect("legacy data directory");

    let id = "fb82a128-cd79-432e-ba37-ddc14b1abed5";
    let raft_address = "127.0.0.1:32401";
    let api_address = "127.0.0.1:32402";
    let replica = rusqlite::Connection::open(image).expect("legacy test state machine");
    replica
        .execute_batch(
            "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE cluster_nodes (
             node_id TEXT PRIMARY KEY, raft_id INTEGER NOT NULL, removed_at INTEGER,
             raft_address TEXT NOT NULL, api_address TEXT NOT NULL
         );",
        )
        .expect("legacy membership tables");
    replica
        .execute("INSERT INTO settings VALUES ('instance.id', ?1)", [id])
        .expect("legacy cluster identity");
    replica
        .execute(
            "INSERT INTO cluster_nodes VALUES (?1, 1, NULL, ?2, ?3)",
            (id, raft_address, api_address),
        )
        .expect("legacy self admission");
    drop(replica);
    let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let peer = json!({"raft_id": 1, "raft_address": raft_address, "api_address": api_address});
    let membership = json!({
        "version": 1, "cluster_id": id, "node_id": id, "raft_id": 1,
        "local": peer, "bootstrap": [peer]
    });
    let activated = json!({"cluster_id": id, "source_backup_sha256": digest});
    let marker = json!({
        "marker_version": 1, "cluster_id": id, "source_backup_sha256": digest,
        "source_schema_version": 144, "replicated_schema_version": 41,
        "imported_rows": 1, "table_hashes": [{"table": "settings", "row_count": 1, "sha256": digest}]
    });
    for (path, record) in [
        (root.join("membership.json"), membership),
        (active.join("activation.json"), marker),
        (root.join("hiqlite-activated.json"), activated),
    ] {
        std::fs::write(path, record.to_string()).expect("legacy authority record");
    }
    std::fs::write(root.join("node.id"), id).expect("legacy node identity");
    std::fs::write(root.join("plurx.db"), b"preserve the rollback source").expect("stale SQLite");
}

pub fn ffmpeg() -> String {
    std::env::var("PLURX_FFMPEG")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "ffmpeg".to_owned())
}

pub fn ffprobe() -> String {
    std::env::var("PLURX_FFPROBE")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "ffprobe".to_owned())
}

/// Fail in terms of the dependency that is missing, rather than in terms of
/// whatever a parser made of an empty file. plurxd shells out to ffmpeg at
/// runtime, so this is a thing to install, not a test to skip: skipping would
/// let CI report green on paths it never ran.
pub fn require_ffmpeg() {
    let bin = ffmpeg();
    let ok = Command::new(&bin)
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok();
    assert!(
        ok,
        "these tests need ffmpeg; running `{bin}` failed. Install it \
         (`apt-get install ffmpeg`) or point PLURX_FFMPEG at a build — plurxd \
         requires it at runtime too"
    );
}

/// Run a command, or fail with what it said rather than with its exit code.
pub fn run(cmd: &mut Command) -> Vec<u8> {
    let out = cmd.output().expect("running ffmpeg");
    assert!(
        out.status.success(),
        "{:?} failed: {}",
        cmd,
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

pub fn fixture_dir() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.pop(); // crates/
    p.pop(); // repo root
    p.push("target");
    p.push("fixtures");
    p
}

/// The GOP shape each fixture exists to have. The classifier's whole job is to
/// tell these apart, so each is spelled out rather than left to the encoder's
/// defaults.
fn x265_params(kind: &str) -> &'static str {
    match kind {
        // Every keyframe a CRA with a RASL leading picture: the disc-remux
        // shape, and the source of the bug.
        "open-gop" => {
            "keyint=42:min-keyint=42:open-gop=1:bframes=4:b-pyramid=2:\
             scenecut=0:repeat-headers=1:log-level=none"
        }
        // Every keyframe an IDR: the control.
        "closed-gop" => {
            "keyint=42:min-keyint=42:open-gop=0:bframes=4:scenecut=0:\
             repeat-headers=1:log-level=none"
        }
        // Open GOP with no B-frames, so every CRA is clean — the case a lazy
        // classifier would call dirty, and the one that gives a session real
        // clean cut points to find.
        "clean-cra" => {
            "keyint=42:min-keyint=42:open-gop=1:bframes=0:scenecut=0:\
             repeat-headers=1:log-level=none"
        }
        // One GOP of a single picture: frame 85 is forced to a keyframe
        // straight after the keyframe the cadence puts at 84 (see `source`).
        // Disc remuxes have these, and a seek that lands on one is written
        // by the audio-carrying muxer together with the GOP after it.
        "short-gop" => {
            "keyint=42:min-keyint=1:open-gop=0:bframes=0:scenecut=0:\
             repeat-headers=1:log-level=none"
        }
        // The open GOPs of a UHD remux: one picture of reorder and leading
        // pictures at every keyframe.
        "remux-gop" => {
            "keyint=42:min-keyint=42:open-gop=1:bframes=3:b-pyramid=0:\
             scenecut=0:repeat-headers=1:log-level=none"
        }
        // The same with a GOP of two pictures: frame 86 is forced to a
        // keyframe after the one at 84.
        "short-remux-gop" => {
            "keyint=42:min-keyint=1:open-gop=1:bframes=3:b-pyramid=0:\
             scenecut=0:repeat-headers=1:log-level=none"
        }
        // Different reference structure produces a second encoder-authored,
        // syntactically valid PPS for the multi-description fixture.
        "alternate-pps" => {
            "keyint=42:min-keyint=42:open-gop=0:bframes=0:ref=1:scenecut=0:\
             repeat-headers=1:log-level=none"
        }
        other => panic!("no x265 params for fixture {other}"),
    }
}

/// How long the video fixture `kind` runs. Open GOPs with leading pictures
/// give no clean cut, so a plan over `remux-gop` cuts only at its 15 s
/// ceiling and needs more than that to have a second entry.
fn source_seconds(kind: &str) -> u32 {
    match kind {
        "remux-gop" => 40,
        _ => 12,
    }
}

/// One advisory lock shared by every test binary using `target/fixtures`.
///
/// A process-local mutex did not order `cargo test`'s separate target
/// processes. The first attempted repair used a hard link as a no-replace
/// publish, but removing the temporary link after the destination became
/// visible changed the shared inode's `ctime`. A reader could fence the source
/// in that interval and then reject it as changed. Holding this lock from the
/// absence check through the final rename makes the destination visible only
/// after its metadata has reached its final state.
fn fixture_publication_lock(dir: &Path) -> File {
    std::fs::create_dir_all(dir).expect("creating target/fixtures");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(".publication.lock"))
        .expect("opening the fixture publication lock");
    lock.lock().expect("locking fixture publication");
    lock
}

/// Build and atomically publish one absent fixture while every other process
/// is excluded from the absence check.
fn publish_fixture_if_absent(destination: &Path, stem: &str, build: impl FnOnce(&Path)) -> bool {
    let dir = destination
        .parent()
        .expect("a fixture destination has a parent directory");
    let _publication = fixture_publication_lock(dir);
    if destination.exists() {
        return false;
    }
    let temporary = scratch_path(dir, stem);
    build(&temporary);
    std::fs::rename(&temporary, destination).unwrap_or_else(|error| {
        panic!("publishing {}: {error}", destination.display());
    });
    true
}

/// A scratch name no other process will also be writing.
///
/// The pid and counter keep a temporary left by a killed or panicked builder
/// from becoming the next run's output.
fn scratch_path(dir: &Path, stem: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    dir.join(format!("{stem}.{}.{n}.tmp", std::process::id()))
}

/// Path to a source fixture, generating it on first use.
///
/// Known kinds: `open-gop`, `closed-gop`, `clean-cra`, `alternate-pps`, `short-gop`,
/// `h264`, `vp9`.
pub fn source(kind: &str) -> PathBuf {
    require_ffmpeg();
    let dir = fixture_dir();
    let path = dir.join(format!("{kind}.mkv"));
    let stem = format!("{kind}.mkv");
    let seconds = source_seconds(kind);
    publish_fixture_if_absent(&path, &stem, |temporary| {
        let mut cmd = Command::new(ffmpeg());
        cmd.args(["-y", "-v", "error"])
            .args(["-f", "lavfi", "-i"])
            .arg(format!("testsrc2=size=640x360:rate=24:duration={seconds}"))
            .args(["-f", "lavfi", "-i"])
            .arg(format!(
                "sine=frequency=440:sample_rate=48000:duration={seconds}"
            ));
        match kind {
            "h264" => {
                cmd.args(["-c:v", "libx264", "-preset", "ultrafast"])
                    .args([
                        "-x264-params",
                        "keyint=42:min-keyint=42:open_gop=1:bframes=3",
                    ])
                    .args(["-c:a", "aac"]);
            }
            // The only codec pair the headless Chromium in this container can
            // actually decode, so the browser end-to-end has to be built on it.
            // VP9 has no leading pictures, so it cannot reproduce the discard —
            // what it proves is the serving contract.
            "vp9" => {
                cmd.args(["-c:v", "libvpx-vp9", "-b:v", "1M", "-deadline", "realtime"])
                    .args(["-cpu-used", "8", "-g", "48", "-c:a", "libopus"]);
            }
            _ => {
                cmd.args(["-c:v", "libx265", "-preset", "ultrafast"])
                    .args(["-x265-params", x265_params(kind)]);
                if kind == "short-gop" {
                    cmd.args(["-forced-idr", "1"])
                        .args(["-force_key_frames", "expr:eq(n,85)"]);
                }
                if kind == "short-remux-gop" {
                    cmd.args(["-force_key_frames", "expr:eq(n,86)"]);
                }
                cmd.args(["-c:a", "aac"]);
            }
        }
        // `-f matroska` because the temp name has no extension ffmpeg knows;
        // rename exposes it only once the encode and metadata are complete.
        cmd.args(["-pix_fmt", "yuv420p", "-ac", "2", "-shortest"])
            .args(["-f", "matroska"])
            .arg(temporary);
        run(&mut cmd);
    });
    path
}

/// The `h264` fixture remuxed with a real E-AC-3 audio track.
///
/// The derived `Dolby Digital Plus + Dolby Atmos` profile that a newer FFprobe
/// reports exists only on this codec, and the source-probe comparison
/// regression is about what two FFprobe builds say about the same bytes. An
/// edited JSON document cannot stand in for that, so the fixture carries real
/// E-AC-3 and a real ffprobe describes it.
pub fn source_with_eac3_audio() -> PathBuf {
    let src = source("h264");
    let path = fixture_dir().join("eac3.mkv");
    publish_fixture_if_absent(&path, "eac3.mkv", |temporary| {
        run(Command::new(ffmpeg())
            .args(["-y", "-v", "error", "-i"])
            .arg(&src)
            .args(["-c:v", "copy", "-c:a", "eac3"])
            .args(["-f", "matroska"])
            .arg(temporary));
    });
    path
}

/// The `closed-gop` video with a 48 kHz TrueHD track in Matroska: 40-sample
/// access units on a millisecond clock, so two units often share one tick.
pub fn source_with_truehd() -> PathBuf {
    source_with_truehd_at(48_000)
}

/// [`source_with_truehd`] at another rate of the 48 kHz family.
pub fn source_with_truehd_at(rate: u32) -> PathBuf {
    let name = match rate {
        48_000 => "truehd.mkv".to_owned(),
        _ => format!("truehd-{}k.mkv", rate / 1000),
    };
    truehd_beside("closed-gop", rate, 0, name)
}

/// 48 kHz TrueHD laid out as on a disc remux: every video keyframe has
/// leading pictures, and the audio stored after it trails its decode time by
/// an eighth of a second. Matroska keeps no decode times, so after a seek
/// ffmpeg guesses the landing keyframe's, and guesses late.
pub fn source_with_remux_truehd() -> PathBuf {
    truehd_beside("remux-gop", 48_000, 6000, "truehd-remux.mkv".to_owned())
}

/// [`source_with_remux_truehd`] with one GOP shorter than the time ffmpeg's
/// late guess takes to be caught up.
pub fn source_with_short_gop_remux_truehd() -> PathBuf {
    let name = "truehd-short-remux.mkv".to_owned();
    truehd_beside("short-remux-gop", 48_000, 6000, name)
}

/// The video fixture `video` with a TrueHD track, each unit stored `trail`
/// samples later than its time would place it. The muxer interleaves by
/// decode time and stores the presentation time, so moving only the former
/// changes the order and nothing else.
fn truehd_beside(video: &str, rate: u32, trail: u32, name: String) -> PathBuf {
    let src = source(video);
    let path = fixture_dir().join(&name);
    publish_fixture_if_absent(&path, &name, |temporary| {
        let mut command = Command::new(ffmpeg());
        command
            .args(["-y", "-v", "error", "-i"])
            .arg(&src)
            .args(["-f", "lavfi", "-i"])
            .arg(format!(
                "sine=frequency=440:sample_rate={rate}:duration={}",
                source_seconds(video)
            ))
            .args(["-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy"])
            .args(["-c:a", "truehd", "-strict", "experimental", "-ac", "2"]);
        if trail > 0 {
            command.args(["-bsf:a", &format!("setts=dts=max(0\\,DTS-{trail})")]);
        }
        run(command.args(["-shortest", "-f", "matroska"]).arg(temporary));
    });
    path
}

/// The production remux pipe with copied audio, opened the way a producer
/// generation opens it (`copy_input_seek_args`, no `-copyts`).
pub fn copied_audio_pipe(source: &Path, seconds: f64) -> Vec<u8> {
    copied_audio_pipe_with_offset(source, seconds, 0)
}

/// [`copied_audio_pipe`] with the file's A/V correction: copied audio read
/// from a second open of the source, delayed by `offset_ms` on the film.
pub fn copied_audio_pipe_with_offset(source: &Path, seconds: f64, offset_ms: i64) -> Vec<u8> {
    let mut command = Command::new(ffmpeg());
    command
        .args(["-hide_banner", "-loglevel", "error"])
        .args(crate::transcode::copy_input_seek_args(seconds))
        .arg("-i")
        .arg(source);
    let audio = if offset_ms == 0 {
        "0:a:0"
    } else {
        command
            .args(crate::transcode::copy_input_seek_args(seconds))
            .args(["-itsoffset", &format!("{:.3}", offset_ms as f64 / 1000.0)])
            .arg("-i")
            .arg(source);
        "1:a:0"
    };
    run(command
        .args(["-map_chapters", "-1", "-map", "0:v:0", "-map", audio, "-sn"])
        .args(["-c:v", "copy", "-tag:v", "hvc1"])
        .args(["-bsf:v", "filter_units=remove_types=32-34"])
        .args(["-c:a", "copy", "-strict", "experimental"])
        .args(["-avoid_negative_ts", "make_zero"])
        .args([
            "-movflags",
            "frag_keyframe+empty_moov+default_base_moof+delay_moov",
        ])
        .args(["-use_editlist", "0", "-f", "mp4", "pipe:1"]))
}

/// The closed-GOP video with a stereo 48 kHz Opus track whose frames last
/// 20, 60, 10 and then 40 ms, three seconds each: copied audio whose units
/// differ in duration.
pub fn source_with_variable_opus() -> PathBuf {
    let src = source("closed-gop");
    let dir = fixture_dir();
    let path = dir.join("variable-opus.mkv");
    publish_fixture_if_absent(&path, "variable-opus.mkv", |temporary| {
        let mut list = String::new();
        let mut parts = Vec::new();
        for frame in ["20", "60", "10", "40"] {
            let part = scratch_path(&dir, "variable-opus-part.mka");
            run(Command::new(ffmpeg())
                .args(["-y", "-v", "error", "-f", "lavfi", "-i"])
                .arg("sine=frequency=440:sample_rate=48000:duration=3")
                .args(["-c:a", "libopus", "-frame_duration", frame, "-ac", "2"])
                .args(["-f", "matroska"])
                .arg(&part));
            list.push_str(&format!("file '{}'\n", part.display()));
            parts.push(part);
        }
        let listing = scratch_path(&dir, "variable-opus.txt");
        std::fs::write(&listing, list).expect("concat list");
        run(Command::new(ffmpeg())
            .args(["-y", "-v", "error", "-i"])
            .arg(&src)
            .args(["-f", "concat", "-safe", "0", "-i"])
            .arg(&listing)
            .args(["-map", "0:v:0", "-map", "1:a:0", "-c", "copy"])
            .args(["-shortest", "-f", "matroska"])
            .arg(temporary));
        for scratch in parts.iter().chain([&listing]) {
            let _ = std::fs::remove_file(scratch);
        }
    });
    path
}

/// Video with no B-frames (`clean-cra`) and stereo 48 kHz Opus whose codec
/// delay puts its first packet 7 ms before the first picture: copied audio
/// that starts before the film does.
pub fn source_with_leading_opus() -> PathBuf {
    let src = source("clean-cra");
    let path = fixture_dir().join("leading-opus.mkv");
    publish_fixture_if_absent(&path, "leading-opus.mkv", |temporary| {
        run(Command::new(ffmpeg())
            .args(["-y", "-v", "error", "-i"])
            .arg(&src)
            .args([
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=12",
            ])
            .args(["-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy"])
            .args(["-c:a", "libopus", "-ac", "2"])
            .args(["-shortest", "-f", "matroska"])
            .arg(temporary));
    });
    path
}

/// The source's first audio track as copied-audio evidence for `source_id`:
/// each packet's source time, size and SHA-256 prefix, in order, written as
/// production writes it.
pub fn source_audio_evidence(
    source: &Path,
    source_id: [u8; 32],
) -> std::sync::Arc<crate::fmp4::CopiedAudioEvidence> {
    use std::io::Seek;
    let stream = run(Command::new(ffprobe())
        .args(["-v", "error", "-select_streams", "a:0"])
        .args(["-show_entries", "stream=codec_name,sample_rate,time_base"])
        .args(["-of", "csv=p=0"])
        .arg(source));
    let stream = String::from_utf8(stream).expect("ffprobe text");
    let [codec, rate, time_base] = stream.trim().split(',').collect::<Vec<_>>()[..] else {
        panic!("unreadable stream {stream:?}");
    };
    let (num, den) = time_base.split_once('/').expect("time base");
    let mut writer = crate::fmp4::EvidenceWriter::new(
        tempfile::tempfile().expect("temp"),
        crate::fmp4::EvidenceStream {
            codec: crate::fmp4::CopiedAudioCodec::from_source(codec),
            rate: rate.parse().expect("rate"),
            time_base: (num.parse().expect("num"), den.parse().expect("den")),
            source: source_id,
        },
    )
    .expect("writer");
    let packets = run(Command::new(ffprobe())
        .args(["-v", "error", "-select_streams", "a:0", "-show_packets"])
        .args([
            "-show_entries",
            "packet=pts,duration,size,data_hash",
            "-show_data_hash",
            "sha256",
        ])
        .args(["-of", "csv=p=0"])
        .arg(source));
    for line in String::from_utf8(packets).expect("ffprobe text").lines() {
        // Side data, such as Opus's skip samples, follows the hash.
        let [pts, duration, size, hash, ..] = line.split(',').collect::<Vec<_>>()[..] else {
            panic!("unreadable packet {line:?}");
        };
        let record = crate::fmp4::UnitRecord::from_hex(
            size.parse().expect("size"),
            hash.trim_start_matches("SHA256:"),
        )
        .expect("record");
        writer
            .push(
                pts.parse().expect("pts"),
                duration.parse().unwrap_or(0),
                record,
            )
            .expect("push");
    }
    let mut file = writer.finish().expect("finish");
    file.rewind().expect("rewind");
    std::sync::Arc::new(
        crate::fmp4::CopiedAudioEvidence::from_file(file, &source_id).expect("evidence"),
    )
}

/// Keep the authored HDR10 video and mux a six-channel 48 kHz E-AC-3 encode.
pub fn rolling_hdr10_with_eac3() -> Vec<u8> {
    rolling_hdr10_with_sound("cl=5.1", &["-c:a", "eac3", "-b:a", "640k"])
}

/// The same video with the lossless rank's own 7.1 FLAC arguments. The decoded
/// sample format, not those arguments, decides the encoded depth.
pub fn rolling_hdr10_with_flac(sample_format: &str) -> Vec<u8> {
    rolling_hdr10_with_sound(
        &format!("cl=7.1,aformat=sample_fmts={sample_format}"),
        &[
            "-c:a",
            "flac",
            "-ac",
            "8",
            "-channel_layout:a",
            "7.1",
            "-bits_per_raw_sample:a",
            "24",
            "-frame_size:a",
            "4096",
        ],
    )
}

fn rolling_hdr10_with_sound(silence: &str, encode: &[&str]) -> Vec<u8> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/dv-runtime/rolling-hdr10-with-aac.mp4");
    run(Command::new(ffmpeg())
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-i"])
        .arg(source)
        .args(["-f", "lavfi", "-i"])
        .arg(format!("anullsrc=r=48000:{silence}"))
        .args(["-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy"])
        .args(encode)
        .args([
            "-ar",
            "48000",
            "-shortest",
            "-avoid_negative_ts",
            "make_zero",
            "-movflags",
            "frag_keyframe+empty_moov+default_base_moof+delay_moov",
            "-use_editlist",
            "0",
            "-f",
            "mp4",
            "pipe:1",
        ]))
}

/// The repository's authored PGS track (`scripts/mkpgs 1920 1080`): two
/// cues, 1–7 s and 9–15 s, on a 1920×1080 canvas.
const AUTHORED_PGS: &[u8] = include_bytes!("../../../fuzz/corpus/inspect_sup/mkpgs-1920x1080.sup");

/// A broadcast-shaped MPEG-TS with one DVB image subtitle track.
///
/// 640×360 black MPEG-2 video for three seconds, and the authored PGS cues
/// re-encoded bitmap-to-bitmap as `dvb_subtitle` and delayed by one second,
/// so the first cue appears about one second into the picture and every
/// frame before it has no subtitle. The subtitle canvas (1920×1080) is larger
/// than the picture, as a DVB track's often is on a downscaled delivery, so a
/// graph that forgot to scale the subtitle plane would draw nothing at all.
pub fn dvb_subtitle_source() -> PathBuf {
    require_ffmpeg();
    let dir = fixture_dir();
    let path = dir.join("dvb-subtitle.ts");
    publish_fixture_if_absent(&path, "dvb-subtitle.ts", |temporary| {
        let pgs = scratch_path(&dir, "dvb-subtitle-input.sup");
        std::fs::write(&pgs, AUTHORED_PGS).expect("writing the PGS input");
        let mut cmd = Command::new(ffmpeg());
        cmd.args(["-y", "-v", "error"])
            .args(["-f", "lavfi", "-i", "color=c=black:s=640x360:r=25:d=3"])
            .args(["-itsoffset", "1", "-f", "sup", "-i"])
            .arg(&pgs)
            .args(["-map", "0:v", "-map", "1:s"])
            .args(["-c:v", "mpeg2video", "-q:v", "31", "-c:s", "dvbsub"])
            .args(["-metadata:s:s:0", "language=deu", "-f", "mpegts"])
            .arg(temporary);
        let out = cmd.output().expect("running ffmpeg");
        let _ = std::fs::remove_file(&pgs);
        assert!(
            out.status.success(),
            "{cmd:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    });
    path
}

/// The production pipe command — the same arguments `copy_pipe_args` builds —
/// run against a fixture, cached beside the source.
pub fn pipe(kind: &str) -> Vec<u8> {
    let src = source(kind);
    let out = pipe_path(kind);
    let stem = out
        .file_name()
        .expect("the pipe cache path always names a file")
        .to_string_lossy()
        .into_owned();
    let mut generated = None;
    publish_fixture_if_absent(&out, &stem, |temporary| {
        let mut cmd = Command::new(ffmpeg());
        cmd.args(["-hide_banner", "-loglevel", "error"])
            .arg("-i")
            .arg(&src)
            .args(["-map", "0:v:0", "-map", "0:a:0?", "-sn", "-c:v", "copy"]);
        match kind {
            "h264" | "vp9" => {}
            _ => {
                cmd.args(["-tag:v", "hvc1"])
                    .args(["-bsf:v", "filter_units=remove_types=32-34"]);
            }
        }
        // VP9 in fMP4 needs Opus alongside it; everything else re-encodes to AAC
        // exactly as a copy session does when the client cannot take the source.
        if kind == "vp9" {
            cmd.args(["-c:a", "copy"]);
        } else {
            cmd.args(["-c:a", "aac", "-b:a", "256k"]);
        }
        cmd.args(["-avoid_negative_ts", "make_zero"])
            .args([
                "-movflags",
                "frag_keyframe+empty_moov+default_base_moof+delay_moov",
            ])
            .args(["-use_editlist", "0"])
            .args(["-f", "mp4", "pipe:1"]);
        let bytes = run(&mut cmd);
        std::fs::write(temporary, &bytes).expect("caching the pipe output");
        generated = Some(bytes);
    });
    generated.unwrap_or_else(|| std::fs::read(&out).expect("reading the cached pipe output"))
}

/// The canonical pipe's shape: the same copy with the video track alone, as
/// a verified copy's index twin and the index pass read it.
pub fn video_only_pipe(kind: &str) -> Vec<u8> {
    let src = source(kind);
    let mut cmd = Command::new(ffmpeg());
    cmd.args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(&src)
        .args(["-map_chapters", "-1", "-map", "0:v:0", "-an", "-sn"])
        .args(["-c:v", "copy"]);
    if kind != "h264" {
        cmd.args(["-tag:v", "hvc1"])
            .args(["-bsf:v", "filter_units=remove_types=32-34"]);
    }
    cmd.args(["-avoid_negative_ts", "make_zero"])
        .args([
            "-movflags",
            "frag_keyframe+empty_moov+default_base_moof+delay_moov",
        ])
        .args(["-use_editlist", "0", "-f", "mp4", "pipe:1"]);
    run(&mut cmd)
}

/// `whole` as a verified copy holds its canonical twin: framed from its
/// `moof` and `mdat` with the slice data dropped, the `mdat` arriving
/// `chunk` bytes at a time.
pub fn trimmed(
    init: &crate::fmp4::Init,
    whole: &crate::fmp4::Fragment,
    chunk: usize,
) -> crate::fmp4::TrimmedFragment {
    let payload = whole.mdat_payload.start;
    let moof = u32::from_be_bytes(whole.bytes[..4].try_into().expect("a moof size")) as usize;
    let mut trimmer = crate::fmp4::FragmentTrimmer::begin(
        whole.bytes[..moof].to_vec(),
        &whole.bytes[moof..payload],
        init,
    )
    .expect("a fragment the reader framed begins");
    for bytes in whole.bytes[payload..].chunks(chunk) {
        trimmer.push(bytes);
    }
    trimmer.finish().expect("a fragment the reader framed ends")
}

/// The first video sample of `source` as a fragment of `count` copies of it
/// whose `trun` takes every sample size from the `tfhd`: the compact shape a
/// muxer writes for a run of equal-sized samples, a single one included.
/// Built as bytes, so a rewrite that changes a size has real boxes to grow.
pub fn tfhd_sized_fragment(
    init: &crate::fmp4::Init,
    source: &crate::fmp4::Fragment,
    count: u32,
) -> crate::fmp4::Fragment {
    use crate::fmp4::{FragmentReader, Unit};
    let video = init.video().expect("a video track").id;
    let run = &source.track(video).expect("a video traf").runs[0];
    let sample = run.samples[0];
    let bytes = &source.bytes[run.data_offset..run.data_offset + sample.size as usize];
    let mut compact = Vec::new();
    compact.extend_from_slice(&64u32.to_be_bytes());
    compact.extend_from_slice(b"moof");
    compact.extend_from_slice(&56u32.to_be_bytes());
    compact.extend_from_slice(b"traf");
    compact.extend_from_slice(&28u32.to_be_bytes());
    compact.extend_from_slice(b"tfhd");
    compact.extend_from_slice(&0x0002_0038u32.to_be_bytes());
    compact.extend_from_slice(&video.to_be_bytes());
    compact.extend_from_slice(&sample.duration.to_be_bytes());
    compact.extend_from_slice(&sample.size.to_be_bytes());
    compact.extend_from_slice(&sample.flags.to_be_bytes());
    compact.extend_from_slice(&20u32.to_be_bytes());
    compact.extend_from_slice(b"trun");
    compact.extend_from_slice(&0x0000_0001u32.to_be_bytes());
    compact.extend_from_slice(&count.to_be_bytes());
    compact.extend_from_slice(&72u32.to_be_bytes()); // moof (64) + mdat header (8)
    compact.extend_from_slice(&(sample.size * count + 8).to_be_bytes());
    compact.extend_from_slice(b"mdat");
    for _ in 0..count {
        compact.extend_from_slice(bytes);
    }
    let mut reader = FragmentReader::new();
    reader.push(&init.bytes);
    assert!(matches!(reader.next_unit(), Ok(Some(Unit::Init(_)))));
    reader.push(&compact);
    let Ok(Some(Unit::Fragment(fragment))) = reader.next_unit() else {
        panic!("the tfhd-sized fragment did not parse");
    };
    assert!(
        fragment
            .track(video)
            .expect("a video traf")
            .samples()
            .all(|sample| sample.size_at.is_none()),
        "the fixture carries an explicit sample size"
    );
    fragment
}

/// The production pipe with a second, decoder-valid HEVC sample description
/// in its video `stsd`. The media fragments are unchanged; only the init is
/// expanded, matching the legal container shape seen in production.
pub fn pipe_with_duplicate_hevc_sample_entry(kind: &str) -> Vec<u8> {
    let feed = pipe(kind);
    let mut reader = crate::fmp4::FragmentReader::new();
    reader.push(&feed);
    let Some(crate::fmp4::Unit::Init(mut init)) = reader.next_unit().expect("parsing fixture")
    else {
        panic!("the pipe fixture must open with an initialization segment");
    };
    let original_init_len = init.bytes.len();
    crate::fmp4::duplicate_hevc_sample_entry_for_fixture(&mut init);
    let mut expanded = init.bytes;
    expanded.extend_from_slice(&feed[original_init_len..]);
    expanded
}

/// The production-shaped pipe with two complete, nonidentical HEVC decoder
/// descriptions. The second entry has a distinct PPS while fragments retain
/// their original default sample-description index.
pub fn pipe_with_distinct_hevc_sample_entries(kind: &str) -> Vec<u8> {
    let feed = pipe(kind);
    let donor_feed = pipe("alternate-pps");
    let mut reader = crate::fmp4::FragmentReader::new();
    reader.push(&feed);
    let Some(crate::fmp4::Unit::Init(mut init)) = reader.next_unit().expect("parsing fixture")
    else {
        panic!("the pipe fixture must open with an initialization segment");
    };
    let original_init_len = init.bytes.len();
    crate::fmp4::duplicate_hevc_sample_entry_for_fixture(&mut init);
    let mut donor_reader = crate::fmp4::FragmentReader::new();
    donor_reader.push(&donor_feed);
    let Some(crate::fmp4::Unit::Init(donor_init)) =
        donor_reader.next_unit().expect("parsing donor fixture")
    else {
        panic!("the donor pipe fixture must open with an initialization segment");
    };
    crate::fmp4::replace_second_hevc_configuration_for_fixture(&mut init, &donor_init);
    let mut expanded = init.bytes;
    expanded.extend_from_slice(&feed[original_init_len..]);
    expanded
}

/// Add a second, byte-identical AVC sample description to a parsed init.
pub fn duplicate_avc_sample_entry(init: &mut crate::fmp4::Init) {
    crate::fmp4::duplicate_avc_sample_entry_for_fixture(init);
}

/// Give the second AVC description a distinct RFC 6381 triplet.
pub fn replace_second_avc_triplet(
    init: &mut crate::fmp4::Init,
    profile: u8,
    compatibility: u8,
    level: u8,
) {
    crate::fmp4::replace_second_avc_triplet_for_fixture(init, profile, compatibility, level);
}

/// Replace every AVC sample-entry fourcc while preserving its avcC.
pub fn replace_avc_sample_entry(init: &mut crate::fmp4::Init, sample_entry: [u8; 4]) {
    crate::fmp4::replace_avc_sample_entry_for_fixture(init, sample_entry);
}

/// Where [`pipe`] caches its output, for tests that hand the path to ffprobe.
/// An SMPTE ST 2094-40 (HDR10+) T.35 message with one processing window,
/// written field by field from the standard's syntax. `tag` is stored in the
/// first maxscl component and in average_maxrgb, so a decoder that parses
/// the message reports which picture it came from (`tag/100000`).
pub fn st2094_40(tag: u32) -> Vec<u8> {
    let fields: [(u32, u32); 21] = [
        (0xB5, 8),    // itu_t_t35_country_code
        (0x003C, 16), // itu_t_t35_terminal_provider_code
        (0x0001, 16), // itu_t_t35_terminal_provider_oriented_code
        (4, 8),       // application_identifier
        (1, 8),       // application_version
        (1, 2),       // num_windows
        (1000, 27),   // targeted_system_display_maximum_luminance
        (0, 1),       // targeted_system_display_actual_peak_luminance_flag
        (tag, 17),    // maxscl[0]
        (50_000, 17), // maxscl[1]
        (40_000, 17), // maxscl[2]
        (tag, 17),    // average_maxrgb
        (2, 4),       // num_distribution_maxrgb_percentiles
        (1, 7),       // distribution_maxrgb_percentages[0]
        (100, 17),    // distribution_maxrgb_percentiles[0]
        (99, 7),      // distribution_maxrgb_percentages[1]
        (90_000, 17), // distribution_maxrgb_percentiles[1]
        (0, 10),      // fraction_bright_pixels
        (0, 1),       // mastering_display_actual_peak_luminance_flag
        (0, 1),       // tone_mapping_flag
        (0, 1),       // color_saturation_mapping_flag
    ];
    let mut out = Vec::new();
    let mut used = 0u32;
    for (value, width) in fields {
        for bit in (0..width).rev() {
            if used.is_multiple_of(8) {
                out.push(0);
            }
            let last = out.last_mut().expect("a byte was pushed");
            *last |= (((value >> bit) & 1) as u8) << (7 - used % 8);
            used += 1;
        }
    }
    out
}

/// The `open-gop` pipe (B-frame HEVC with AAC) with an HDR10+ message on
/// every picture: [`st2094_40`] tagged with the picture's presentation time
/// in track ticks, modulo 100 000. A fragmented MP4 file, cached.
pub fn hdr10plus_source() -> PathBuf {
    use crate::fmp4::{FragmentReader, Unit};
    let out = fixture_dir().join("hdr10plus-open-gop.pipe.mp4");
    let stream = pipe("open-gop");
    publish_fixture_if_absent(&out, "hdr10plus-open-gop", |temporary| {
        let mut reader = FragmentReader::new();
        reader.push(&stream);
        let mut init = None;
        let mut bytes = Vec::new();
        while let Some(unit) = reader.next_unit().expect("the pipe fixture parses") {
            match unit {
                Unit::Init(parsed) => {
                    bytes.extend_from_slice(&parsed.bytes);
                    init = Some(parsed);
                }
                Unit::Fragment(mut fragment) => {
                    let init = init.as_ref().expect("init precedes fragments");
                    crate::fmp4::write_st2094_40_fragment(&mut fragment, init, |time| {
                        let tag =
                            u32::try_from(time.presentation()).expect("a short fixture") % 100_000;
                        Ok(Some(std::sync::Arc::from(st2094_40(tag))))
                    })
                    .expect("HDR10+ fits every fixture picture");
                    bytes.extend_from_slice(&fragment.bytes);
                }
                Unit::Trailer => {}
            }
        }
        std::fs::write(temporary, bytes).expect("writing the HDR10+ fixture");
    });
    out
}

pub fn pipe_path(kind: &str) -> PathBuf {
    // Keep the cache key tied to the authored timeline. Older fixture files
    // contain movie edit lists and therefore expose different first-frame
    // timestamps even though their decoded pictures are identical.
    fixture_dir().join(format!("{kind}.edit-free.pipe.mp4"))
}

/// The `open-gop` source with chapters attached.
///
/// Every disc remux has chapters and no `lavfi` fixture does, which is exactly
/// how a chapter track reached production unnoticed: ffmpeg's mp4 muxer turns
/// chapters into a QuickTime `text` track plus a `chpl` box, so the segmenter's
/// pipe carried a third track its predecessor never did, and Safari refused the
/// stream. Anything comparing the two muxers has to be asked on a source that
/// has them.
pub fn source_with_chapters() -> PathBuf {
    let src = source("open-gop");
    let dir = fixture_dir();
    let path = dir.join("chaptered.mkv");
    publish_fixture_if_absent(&path, "chaptered.mkv", |temporary| {
        let meta = dir.join("chapters.ffmeta");
        // Built line by line rather than as one continued literal: ffmetadata
        // rejects a section header with leading whitespace, and Rust's `\`
        // continuation keeps the source indentation inside the string.
        let mut chapters = String::from(";FFMETADATA1\n");
        for (i, (start, end)) in [(0, 4000), (4000, 8000), (8000, 12_000)]
            .into_iter()
            .enumerate()
        {
            chapters.push_str("[CHAPTER]\n");
            chapters.push_str("TIMEBASE=1/1000\n");
            chapters.push_str(&format!("START={start}\n"));
            chapters.push_str(&format!("END={end}\n"));
            chapters.push_str(&format!("title=Chapter {}\n", i + 1));
        }
        std::fs::write(&meta, chapters).expect("writing the chapter metadata");
        run(Command::new(ffmpeg())
            .args(["-y", "-v", "error", "-i"])
            .arg(&src)
            .arg("-i")
            .arg(&meta)
            .args(["-map_metadata", "1", "-map", "0", "-c", "copy"])
            .args(["-f", "matroska"])
            .arg(temporary));
    });
    path
}

/// One real Profile 7 RPU, captured 2026-08-30 from
/// `Night Tide (2022) Remux-2160p.mkv` on lab4 through
/// `-c:v copy -bsf:v hevc_mp4toannexb,filter_units=remove_types=63`.
///
/// A real one rather than a synthetic one because the question the conversion
/// answers is whether a library's idea of a Profile 7 RPU matches what a disc
/// remux actually carries.
///
/// It lives in a file rather than a literal because a hand-wrapped copy has
/// now lost bytes twice — once in `dvconvert`'s own tests and once again when
/// it was transcribed into a second module. Both times the length assertion
/// below caught it and the failure read as "invalid mapping_idc", which is a
/// long way from "you dropped three bytes".
const REAL_P7_RPU: &str = include_str!("../../../tests/playback/dv-p7-rpu.hex");

/// That RPU as a bare NAL unit — no start code, no length prefix.
pub fn p7_rpu() -> Vec<u8> {
    let hex = REAL_P7_RPU.trim();
    assert_eq!(
        hex.len(),
        734,
        "the fixture lost bytes on its way into the test"
    );
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex"))
        .collect()
}

/// The same fMP4 stream with a real Profile 7 RPU appended to every video
/// sample.
///
/// No fixture encoder produces Dolby Vision — x265 in the CI image has no
/// `--dolby-vision-rpu` and the corpus is 640x360 lavfi — so a stream the
/// conversion can actually run on has to be built. Appending a real RPU to
/// each sample of a real pipe's output is the closest honest approximation:
/// the framing, the `trun` shapes and the sample sizes are ffmpeg's, and the
/// bytes the converter rewrites are a disc's.
///
/// It uses [`crate::fmp4::rewrite_video_samples`] to do the injecting, which
/// is also what the conversion uses. That is deliberate and it is not
/// circular: what these fixtures test is that the conversion is *wired* — that
/// it runs, that its refusals refuse — and every consumer reads the result
/// back through the ordinary [`crate::fmp4::FragmentReader`], which would not
/// parse a fragment this had corrupted. The rewrite's own correctness is
/// proved directly in `fmp4`'s tests, against bytes it did not build.
pub fn with_dolby_vision_rpus(stream: &[u8]) -> Vec<u8> {
    use crate::fmp4::{FragmentReader, Init, Unit};

    let rpu = p7_rpu();
    let mut reader = FragmentReader::new();
    reader.push(stream);
    let mut out: Vec<u8> = Vec::with_capacity(stream.len() * 2);
    let mut init: Option<Init> = None;
    loop {
        match reader.next_unit().expect("parsing the fixture stream") {
            Some(Unit::Init(parsed)) => {
                out.extend_from_slice(&parsed.bytes);
                init = Some(parsed);
            }
            Some(Unit::Fragment(mut fragment)) => {
                let init = init.as_ref().expect("an init before any fragment");
                let video = init.video().expect("a video track");
                let width = usize::from(video.nal_length_size);
                assert!(matches!(width, 1 | 2 | 4), "an hvcC length width");
                crate::fmp4::rewrite_video_samples(
                    &mut fragment,
                    &init.tracks,
                    video.id,
                    |sample| {
                        let mut next = Vec::with_capacity(sample.len() + width + rpu.len());
                        next.extend_from_slice(sample);
                        next.extend_from_slice(&(rpu.len() as u64).to_be_bytes()[8 - width..]);
                        next.extend_from_slice(&rpu);
                        Ok(next)
                    },
                )
                .expect("injecting the RPUs");
                out.extend_from_slice(&fragment.bytes);
            }
            // Handled after the loop: `Unit::Trailer` carries no bytes, and
            // the trailer has to survive because a generation's end is only
            // trustworthy when ffmpeg's `mfra` says so.
            Some(Unit::Trailer) => {}
            None => break,
        }
    }
    if let Some(at) = trailer_at(stream) {
        // Verbatim, stale offsets and all. `tfra` indexes `moof` positions
        // this rewrite has moved — and so does production: ffmpeg writes the
        // trailer and plurx rewrites the fragments behind it. Nothing reads
        // the entries (the trailer is recognised so it is never mistaken for
        // payload, and never published), so a fixture that "fixed" them would
        // be less like the stream a session actually carries, not more.
        out.extend_from_slice(&stream[at..]);
    }
    out
}

/// The same stream with the RPU in one fragment made unreadable.
///
/// The NAL header is left alone so the unit is still routed as an RPU and has
/// to be *refused*, not skipped. `at_fragment` is zero-based and counts
/// fragments, so a caller can put the damage past the landing window — which
/// is the case that matters: the landing matcher only reads the first few
/// fragments, so a refusal after it is the last thing standing between a
/// Profile 7 RPU and a client holding a Profile 8.1 playlist.
pub fn with_one_unconvertible_rpu(stream: &[u8], at_fragment: usize) -> Vec<u8> {
    use crate::fmp4::{FragmentReader, Init, Unit};

    let rpu = p7_rpu();
    let mut reader = FragmentReader::new();
    reader.push(stream);
    let mut out: Vec<u8> = Vec::with_capacity(stream.len());
    let mut init: Option<Init> = None;
    let mut index = 0usize;
    let mut broke = false;
    loop {
        match reader.next_unit().expect("parsing the fixture stream") {
            Some(Unit::Init(parsed)) => {
                out.extend_from_slice(&parsed.bytes);
                init = Some(parsed);
            }
            Some(Unit::Fragment(mut fragment)) => {
                if index == at_fragment {
                    let init = init.as_ref().expect("an init before any fragment");
                    let video = init.video().expect("a video track").id;
                    let track = fragment.track(video).expect("a video track").clone();
                    let mut end = None;
                    for run in &track.runs {
                        let mut at = run.data_offset;
                        for sample in &run.samples {
                            at += sample.size as usize;
                            end = Some(at);
                        }
                    }
                    let end = end.expect("a sample");
                    assert_eq!(
                        &fragment.bytes[end - rpu.len()..end],
                        &rpu[..],
                        "this stream was not built by `with_dolby_vision_rpus`"
                    );
                    fragment.bytes[end - rpu.len() + 2..end].fill(0xff);
                    broke = true;
                }
                out.extend_from_slice(&fragment.bytes);
                index += 1;
            }
            Some(Unit::Trailer) => {}
            None => break,
        }
    }
    assert!(broke, "the stream has no fragment {at_fragment}");
    if let Some(at) = trailer_at(stream) {
        out.extend_from_slice(&stream[at..]);
    }
    out
}

/// Where the `mfra` trailer starts, by a top-level box walk.
fn trailer_at(stream: &[u8]) -> Option<usize> {
    let mut at = 0usize;
    while at + 8 <= stream.len() {
        let size = u32::from_be_bytes(stream[at..at + 4].try_into().ok()?) as usize;
        assert!(
            size >= 8,
            "a 64-bit box size is not something these fixtures emit"
        );
        if &stream[at + 4..at + 8] == b"mfra" {
            return Some(at);
        }
        at = at.checked_add(size)?;
    }
    None
}

/// A stripped rolling copy of `source(kind)` from `start_seconds`, made by the
/// production picture-clock recipe (`copy_pipe_args_with_picture_clock`) with
/// its audio muxed beside it, and FFmpeg's record of every picture it copied.
pub fn rolling_copy_with_picture_clock(
    kind: &str,
    start_seconds: f64,
) -> (
    Vec<u8>,
    Vec<crate::segplan::packet_clock::SourcePictureObservation>,
) {
    use crate::segplan::packet_clock::PictureClockParser;
    use crate::transcode::{copy_pipe_args_with_picture_clock, CopyVideoOptions, Pacing};

    require_ffmpeg();
    let file = hevc_media_file(source(kind));
    let clock_path = fixture_dir().join(format!(
        "rolling-picture-clock-{kind}-{}-{:?}.framehash",
        std::process::id(),
        std::thread::current().id()
    ));
    let mut args = copy_pipe_args_with_picture_clock(
        &file,
        start_seconds,
        Some(1),
        false,
        Pacing::unpaced(),
        CopyVideoOptions::new(false, false),
        None,
        "pipe:7",
        std::num::NonZeroUsize::new(100_000).expect("nonzero"),
    )
    .expect("picture clock args");
    *args.last_mut().expect("clock output") = clock_path.to_string_lossy().into_owned();
    let stream = run(Command::new(ffmpeg()).args(&args));
    let framehash = std::fs::read_to_string(&clock_path).expect("framehash");
    std::fs::remove_file(&clock_path).ok();
    let mut parser = PictureClockParser::default();
    let observed = framehash
        .lines()
        .filter_map(|line| parser.push_line(line).expect("framehash row"))
        .collect();
    (stream, observed)
}

/// An 8-bit 640x360 HEVC Matroska title with one AAC track, as the source
/// fixtures are, at `path`.
pub fn hevc_media_file(path: PathBuf) -> crate::domain::MediaFile {
    crate::domain::MediaFile {
        audio_equivalence: Vec::new(),
        downloaded_subtitles: Vec::new(),
        id: 1,
        item_id: 1,
        path,
        size: 1,
        mtime: 1,
        duration_ms: Some(12_000),
        container: Some("mkv".into()),
        video_codec: Some("hevc".into()),
        video_codec_tag: None,
        field_order: None,
        video_profile: Some("Main".into()),
        width: Some(640),
        height: Some(360),
        bit_depth: Some(8),
        hdr: None,
        hdr_format: None,
        max_cll: None,
        max_fall: None,
        mastering_max_luminance: None,
        luminance_source: None,
        hdr10plus_authored: None,
        bitrate: None,
        audio_streams: vec![crate::domain::AudioStream {
            index: 1,
            codec: "aac".into(),
            channels: Some(1),
            ..Default::default()
        }],
        subtitle_streams: vec![],
        scanned_at: 1,
        audio_offset_ms: 0,
        probed: true,
        dolby_vision: crate::domain::DolbyVisionFacts::default(),
    }
}

/// The HDR10+ fixture re-encoded to HEVC on the HDR10 passthrough grade by
/// the production rolling fMP4 recipe from `start_seconds`, with an `fps`
/// filter put in front of its video graph when `fps` is given.
pub fn rolling_hdr10plus_reencode(start_seconds: f64, fps: Option<(u32, u32)>) -> Vec<u8> {
    use crate::transcode::{Encoder, Pipeline, TranscodeOptions, VideoCodec};
    let mut file = hevc_media_file(hdr10plus_source());
    file.audio_streams.clear();
    file.container = Some("mp4".into());
    file.hdr = Some("hdr10".into());
    file.hdr_format = Some("HDR10+".into());
    let options = TranscodeOptions {
        output_codec: Some(VideoCodec::Hevc),
        target_height: 360,
        start_seconds,
        pipeline: Pipeline::Hdr10Passthrough,
        ..Default::default()
    };
    let mut args = crate::transcode::fixture_rolling_fmp4_args(&file, Encoder::Software, &options);
    if let Some((num, den)) = fps {
        let graph = args
            .iter()
            .position(|arg| arg == "-vf")
            .map(|at| at + 1)
            .expect("a video graph");
        args[graph] = format!("fps={num}/{den},{}", args[graph]);
    }
    run(Command::new(ffmpeg()).args(&args))
}

/// The format start time FFprobe reports for `path`, in seconds.
pub fn format_start_seconds(path: &Path) -> f64 {
    let probe = run(Command::new(ffprobe())
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=start_time",
            "-of",
            "csv=p=0",
        ])
        .arg(path));
    String::from_utf8_lossy(&probe)
        .trim()
        .parse()
        .unwrap_or(0.0)
}

/// `stream` (fragmented MP4) with a SYNTHETIC CM4+ RPU appended to every
/// video sample: the authored Profile 8.1 RPU of
/// `tests/fixtures/dv-runtime/frame-000.nal`, given stand-in L15, L18,
/// extended L11 and level-200 blocks whose payloads carry the sample's
/// decode index (`dv_ext_blocks::synthetic`). For routes that need more
/// fragments and keyframes than the 64x64 vectors have — seeks and segment
/// boundaries. Deterministic, so an index pipe and a feed rewritten
/// separately still agree sample for sample. Not Dolby Vision 2.
pub fn with_synthetic_cm4plus_rpus(stream: &[u8]) -> Vec<u8> {
    use crate::fmp4::{FragmentReader, Init, Unit};
    use crate::transcode::dv_ext_blocks::synthetic;

    let base = include_bytes!("../tests/fixtures/dv-runtime/frame-000.nal");
    let mut reader = FragmentReader::new();
    reader.push(stream);
    let mut out: Vec<u8> = Vec::with_capacity(stream.len() * 2);
    let mut init: Option<Init> = None;
    let mut frame: u32 = 0;
    while let Some(unit) = reader.next_unit().expect("parsing the fixture stream") {
        match unit {
            Unit::Init(parsed) => {
                out.extend_from_slice(&parsed.bytes);
                init = Some(parsed);
            }
            Unit::Fragment(mut fragment) => {
                let init = init.as_ref().expect("an init before any fragment");
                let video = init.video().expect("a video track");
                let width = usize::from(video.nal_length_size);
                assert!(matches!(width, 1 | 2 | 4), "an hvcC length width");
                crate::fmp4::rewrite_video_samples(
                    &mut fragment,
                    &init.tracks,
                    video.id,
                    |sample| {
                        let rpu = synthetic::inject_nal(base, frame).expect("a CM v4.0 RPU");
                        frame += 1;
                        let mut next = Vec::with_capacity(sample.len() + width + rpu.len());
                        next.extend_from_slice(sample);
                        next.extend_from_slice(&(rpu.len() as u64).to_be_bytes()[8 - width..]);
                        next.extend_from_slice(&rpu);
                        Ok(next)
                    },
                )
                .expect("injecting the RPUs");
                out.extend_from_slice(&fragment.bytes);
            }
            Unit::Trailer => {}
        }
    }
    if let Some(at) = trailer_at(stream) {
        out.extend_from_slice(&stream[at..]);
    }
    out
}

/// A SYNTHETIC CM4+ Dolby Vision vector (`tests/fixtures/dv-synthetic`):
/// `p81` (Profile 8.1) or `p7-fel` (Profile 7 FEL), every RPU carrying
/// stand-in L15, L18, extended L11 and level-200 blocks with invented
/// payloads. Not Dolby Vision 2; see that directory's README.
pub fn synthetic_dv_vector(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/dv-synthetic")
        .join(format!("SYNTHETIC-cm4plus-{name}.mp4"));
    std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "{}: {e}; run scripts/generate-dv-synthetic-vectors",
            path.display()
        )
    })
}

/// What a delivery route may do to an RPU's extension blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKeeping {
    /// The RPU travels untouched: every block, typed or not, identical and
    /// in the same order.
    Every,
    /// The RPU is rewritten (Profile 8.1 conversion, F+ refit): the blocks
    /// plurx has no reading for are kept byte for byte and in their order;
    /// the typed ones are the rewrite's to change.
    Unread,
}

/// Every delivered frame's extension blocks against its source frame, block
/// by block. `delivered` and `source` are fragmented MP4 (init then
/// fragments); delivered times are read in the source's video timescale.
/// Frames pair in presentation order: the delivered frames must be
/// consecutive source frames, each once and in order. The run starts at the
/// source frame at the first delivered time plus `offset` (in that
/// timescale), or with `None` (a seek or a remux that restarts the clock) at
/// the source frame whose blocks the first delivered frame carries. The
/// synthetic vectors number every frame in their unread blocks, so equal
/// blocks name the frame. Panics naming the route, frame and block that
/// differ.
/// Returns how many delivered frames were compared, which must be every
/// delivered frame.
pub fn assert_dv_blocks_kept(
    route: &str,
    source: &[u8],
    delivered: &[u8],
    offset: Option<i128>,
    keeping: BlockKeeping,
) -> usize {
    use crate::transcode::dv_ext_blocks::{fmp4_frame_blocks, ExtBlock};
    let source = fmp4_frame_blocks(source).expect("source blocks read");
    let mut delivered = fmp4_frame_blocks(delivered)
        .unwrap_or_else(|e| panic!("{route}: delivered RPUs unreadable: {e}"));
    assert!(!delivered.is_empty(), "{route}: no video frames delivered");
    // A remux may write another video timescale: compare in the source's.
    let scale = source.first().map_or(1, |f| i128::from(f.timescale));
    for frame in &mut delivered {
        let ticks = frame.presentation * scale;
        let own = i128::from(frame.timescale.max(1));
        assert_eq!(
            ticks % own,
            0,
            "{route}: delivered time {} in 1/{own} s is no source tick (1/{scale} s)",
            frame.presentation
        );
        frame.presentation = ticks / own;
        frame.timescale = u32::try_from(scale).expect("timescale");
    }
    let kept = |blocks: &[ExtBlock]| -> Vec<ExtBlock> {
        match keeping {
            BlockKeeping::Every => blocks.to_vec(),
            BlockKeeping::Unread => blocks.iter().filter(|b| !b.typed).cloned().collect(),
        }
    };
    // Pair frames by presentation order: the delivered frames must be a run
    // of consecutive source frames, each once and in order. Times place the
    // run, not each frame: ffmpeg clamps a first frame's negative composition
    // offset to zero, so one frame of a remux may sit off its source's time.
    let mut source = source;
    source.sort_by_key(|f| f.presentation);
    delivered.sort_by_key(|f| f.presentation);
    if let Some(pair) = delivered
        .windows(2)
        .find(|pair| pair[0].presentation == pair[1].presentation)
    {
        panic!("{route}: two delivered frames at {}", pair[0].presentation);
    }
    let first = &delivered[0];
    let start = match offset {
        Some(offset) => source
            .iter()
            .position(|f| f.presentation == first.presentation + offset)
            .unwrap_or_else(|| {
                panic!(
                    "{route}: the first delivered frame, at {}, has no source frame",
                    first.presentation + offset
                )
            }),
        None => source
            .iter()
            .position(|f| kept(&f.blocks) == kept(&first.blocks))
            .unwrap_or_else(|| {
                panic!("{route}: the first delivered frame matches no source frame")
            }),
    };
    assert!(
        start + delivered.len() <= source.len(),
        "{route}: {} delivered frames from source frame {start}, the source has {}",
        delivered.len(),
        source.len()
    );
    for (n, (frame, from)) in delivered.iter().zip(&source[start..]).enumerate() {
        let at = from.presentation;
        let want = kept(&from.blocks);
        assert!(
            want.iter().any(|b| !b.typed),
            "{route}: source frame at {at} carries no unread block, so it proves nothing"
        );
        let got = kept(&frame.blocks);
        if got != want {
            let levels = |b: &[ExtBlock]| b.iter().map(|b| b.level).collect::<Vec<_>>();
            panic!(
                "{route}: frame {n} (delivered at {}) is not source frame {} at {at}: levels {:?} for {:?}\n  got  {got:?}\n  want {want:?}",
                frame.presentation,
                start + n,
                levels(&got),
                levels(&want)
            );
        }
    }
    delivered.len()
}

/// An MP4 whose one audio track is stored under an `ac-3` sample entry with
/// a `dac3` record for AC-3 5.1 at 640 kbit/s, while every sample carries an
/// AC-3 core syncframe (`bsid` 6) followed by an E-AC-3 dependent-substream
/// frame (`strmtyp` 1, `bsid` 16) that adds the Lrs/Rrs pair: the shape a
/// Blu-ray Dolby Digital Plus 7.1 track has when a muxer labels it by its
/// core. `samples` access units of 1536 frames at 48 kHz.
///
/// Built from the two frame headers alone, so no media is stored or
/// generated: the payloads are zero. The frame sizes and the header fields
/// are the ones measured on such a title (2560-byte core, `acmod` 7 with LFE;
/// dependent frame with `chanmap` Lrs/Rrs). Each dependent frame ends in its
/// valid CRC, which is what makes FFmpeg identify the stream as E-AC-3, as it
/// does for the real one; the zero payload cannot be decoded and is only ever
/// copied.
pub fn ac3_labelled_eac3_mp4(samples: u32) -> Vec<u8> {
    const SAMPLE_RATE: u32 = 48_000;
    const FRAMES_PER_UNIT: u32 = 1536;
    const CORE_BYTES: usize = 2560;
    const DEPENDENT_BYTES: usize = 512;

    struct Bits(Vec<u8>, usize);
    impl Bits {
        fn put(&mut self, width: usize, value: u32) {
            for bit in (0..width).rev() {
                if self.1.is_multiple_of(8) {
                    self.0.push(0);
                }
                if value >> bit & 1 == 1 {
                    *self.0.last_mut().expect("a byte was pushed") |= 0x80 >> (self.1 % 8);
                }
                self.1 += 1;
            }
        }
    }
    // ETSI TS 102 366 4.3 (AC-3 syncinfo and bsi) and E.1.2 (E-AC-3 bsi).
    let core = {
        let mut bits = Bits(Vec::new(), 0);
        for (width, value) in [
            (16, 0x0B77), // syncword
            (16, 0),      // crc1, never checked on a copy
            (2, 0),       // fscod: 48 kHz
            (6, 36),      // frmsizecod: 640 kbit/s, 1280 words
            (5, 6),       // bsid
            (3, 0),       // bsmod
            (3, 7),       // acmod: 3/2
            (2, 0),       // cmixlev
            (2, 0),       // surmixlev
            (1, 1),       // lfeon
        ] {
            bits.put(width, value);
        }
        bits.0.resize(CORE_BYTES, 0);
        bits.0
    };
    let dependent = {
        let mut bits = Bits(Vec::new(), 0);
        for (width, value) in [
            (16, 0x0B77),                           // syncword
            (2, 1),                                 // strmtyp: dependent
            (3, 0),                                 // substreamid
            (11, (DEPENDENT_BYTES / 2 - 1) as u32), // frmsiz
            (2, 0),                                 // fscod: 48 kHz
            (2, 3),                                 // numblkscod: six blocks
            (3, 2),                                 // acmod: 2/0
            (1, 0),                                 // lfeon
            (5, 16),                                // bsid
            (5, 31),                                // dialnorm
            (1, 0),                                 // compre
            (1, 1),                                 // chanmape
            (16, 0x0200),                           // chanmap: Lrs/Rrs pair
            (1, 0),                                 // mixmdate
            (1, 0),                                 // infomdate
            (1, 0),                                 // addbsie
        ] {
            bits.put(width, value);
        }
        bits.0.resize(DEPENDENT_BYTES, 0);
        // crc2: CRC-16 (x^16 + x^15 + x^2 + 1) over everything after the
        // syncword leaves a zero remainder.
        let mut crc = 0u16;
        for byte in &bits.0[2..DEPENDENT_BYTES - 2] {
            crc ^= u16::from(*byte) << 8;
            for _ in 0..8 {
                crc = if crc & 0x8000 == 0 {
                    crc << 1
                } else {
                    (crc << 1) ^ 0x8005
                };
            }
        }
        bits.0[DEPENDENT_BYTES - 2..].copy_from_slice(&crc.to_be_bytes());
        bits.0
    };
    let unit_bytes = (CORE_BYTES + DEPENDENT_BYTES) as u32;

    fn atom(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
        let size = 8 + parts.iter().map(|part| part.len()).sum::<usize>();
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(&(size as u32).to_be_bytes());
        out.extend_from_slice(kind);
        for part in parts {
            out.extend_from_slice(part);
        }
        out
    }
    fn words(values: &[u32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_be_bytes())
            .collect()
    }
    const IDENTITY: [u32; 9] = [0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000];
    let media_duration = samples * FRAMES_PER_UNIT;
    let movie_duration = (u64::from(media_duration) * 1000 / u64::from(SAMPLE_RATE)) as u32;

    let ftyp = atom(b"ftyp", &[b"isom", &words(&[0x200]), b"isomiso2mp41"]);
    // fscod 0, bsid 6, bsmod 0 | acmod 7, lfeon, bit_rate_code 18 (640 kbit/s).
    let dac3 = atom(b"dac3", &[&[0x0C, 0x3E, 0x40]]);
    let entry = atom(
        b"ac-3",
        &[
            &[0; 6],
            &1u16.to_be_bytes(), // data reference index
            &[0; 8],
            &2u16.to_be_bytes(), // channelcount: meaningless for AC-3
            &16u16.to_be_bytes(),
            &[0; 4],
            &(SAMPLE_RATE << 16).to_be_bytes(),
            &dac3,
        ],
    );
    let mut sizes = words(&[0, 0, samples]);
    sizes.extend(words(&vec![unit_bytes; samples as usize]));
    let stbl = atom(
        b"stbl",
        &[
            &atom(b"stsd", &[&words(&[0, 1]), &entry]),
            &atom(b"stts", &[&words(&[0, 1, samples, FRAMES_PER_UNIT])]),
            &atom(b"stsc", &[&words(&[0, 1, 1, samples, 1])]),
            &atom(b"stsz", &[&sizes]),
            &atom(b"stco", &[&words(&[0, 1, ftyp.len() as u32 + 8])]),
        ],
    );
    let dinf = atom(
        b"dinf",
        &[&atom(
            b"dref",
            &[&words(&[0, 1]), &atom(b"url ", &[&words(&[1])])],
        )],
    );
    let minf = atom(b"minf", &[&atom(b"smhd", &[&words(&[0, 0])]), &dinf, &stbl]);
    let mdia = atom(
        b"mdia",
        &[
            &atom(
                b"mdhd",
                &[
                    &words(&[0, 0, 0, SAMPLE_RATE, media_duration]),
                    &[0x55, 0xC4, 0, 0],
                ],
            ),
            &atom(b"hdlr", &[&words(&[0, 0]), b"soun", &[0; 12], b"snd\0"]),
            &minf,
        ],
    );
    let tkhd = atom(
        b"tkhd",
        &[
            &words(&[7, 0, 0, 1, 0, movie_duration, 0, 0]),
            &[0, 0, 0, 0, 1, 0, 0, 0], // layer, group, volume 1.0
            &words(&IDENTITY),
            &[0; 8],
        ],
    );
    let mvhd = atom(
        b"mvhd",
        &[
            &words(&[0, 0, 0, 1000, movie_duration, 0x1_0000]),
            &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            &words(&IDENTITY),
            &[0; 24],
            &words(&[2]),
        ],
    );
    let moov = atom(b"moov", &[&mvhd, &atom(b"trak", &[&tkhd, &mdia])]);

    let mut file = ftyp;
    file.extend_from_slice(&(8 + samples * unit_bytes).to_be_bytes());
    file.extend_from_slice(b"mdat");
    for _ in 0..samples {
        file.extend_from_slice(&core);
        file.extend_from_slice(&dependent);
    }
    file.extend(moov);
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Publishing a fixture that is already there must leave a reader holding
    /// it completely undisturbed — including its platform file identity.
    ///
    /// This is the whole of the defect that turned four `vodserve` resurrection
    /// tests red in CI on a tree that was green here. `SourceFence::unchanged`
    /// compares an object version built from the platform's stable identity,
    /// size, and change time. A replacement changes that identity even though
    /// the open handle keeps reading the same bytes, so the assertion below uses
    /// the production identity API rather than assuming Unix metadata fields.
    ///
    /// A second publisher enters through the same locked absence check as the
    /// first, so it cannot replace or relink the inode a reader already holds.
    #[test]
    fn republishing_a_fixture_leaves_a_held_reader_undisturbed() {
        let dir = fixture_dir().join(
            scratch_path(Path::new(""), "publish-race")
                .file_name()
                .expect("a name"),
        );
        std::fs::create_dir_all(&dir).expect("a directory of our own");
        let published = dir.join("fixture.mkv");
        std::fs::write(&published, b"the bytes a reader already holds").expect("first publish");

        // The reader: an open handle plus the object version recorded from it,
        // exactly as a fence records one before a producer starts.
        let held = std::fs::File::open(&published).expect("holding the fixture open");
        let before = crate::fs_secure::local_file_identity(&held).expect("held identity before");

        // The second publisher, arriving after the first one finished.
        let built = publish_fixture_if_absent(&published, "fixture.mkv", |temporary| {
            std::fs::write(temporary, b"bytes a second encode produced").expect("second encode");
        });
        assert!(
            !built,
            "an existing fixture wins without another publication"
        );

        let after = crate::fs_secure::local_file_identity(&held).expect("held identity after");
        assert_eq!(
            before, after,
            "publishing must not alter the object identity a reader is holding"
        );
        assert_eq!(
            std::fs::read(&published).expect("reading the published fixture"),
            b"the bytes a reader already holds",
            "the fixture that was already published is the one that stays"
        );
        std::fs::remove_dir_all(&dir).expect("cleaning up");
    }

    #[test]
    fn publication_lock_excludes_an_independent_file_handle() {
        let dir = fixture_dir().join(
            scratch_path(Path::new(""), "publication-lock")
                .file_name()
                .expect("a name"),
        );
        let first = fixture_publication_lock(&dir);
        let second = OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.join(".publication.lock"))
            .expect("opening the lock through another handle");
        assert!(
            second.try_lock().is_err(),
            "another process handle must not pass the publication boundary"
        );
        drop(first);
        second
            .lock()
            .expect("the next publisher proceeds after the owner exits");
        drop(second);
        std::fs::remove_dir_all(&dir).expect("cleaning up");
    }
}
