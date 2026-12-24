//! Dolby Vision evidence read from the selected video's own pictures when the
//! container declares none (Cinema Hades §5.11, E-EFC7AF4022).
//!
//! An HEVC elementary stream, or a Matroska or transport stream muxed without
//! a DOVI configuration record, can still carry an RPU on every picture. The
//! stream read cannot see it, so such a title was catalogued plain HDR10 (or
//! SDR, for Profile 5) and Dolby Vision was never preserved.
//!
//! The scan already reads the first frame of most 10-bit HEVC streams (for an
//! unsignalled transfer, luminance or HDR10+). When that frame carries RPU
//! side data and the stream has no record, this module reads a bounded packet
//! sample and promotes the stream only when every sampled picture agrees on
//! one supported profile. The verification rules are the ones documented and
//! tested offline in `tools/dv_processing/diagnostics/source_evidence`.
//!
//! What a sample proves, and what it does not:
//! - It proves the profile family (5, 7 or 8) of the sampled interval and the
//!   presence of an RPU. It does not prove a compatibility id, an enhancement
//!   layer, MEL/FEL, or title-wide consistency, so those facts stay `None`.
//! - The base layer's measured transfer is what a client without Dolby
//!   Vision decodes, so it decides the compatibility wording of the label.
//! - The observation is grafted onto the probe document under the application
//!   namespace. The FFprobe measurements stay untouched, and every reparse of
//!   the stored document derives the same facts through [`sampled_facts`].
//! - A record, even an incomplete one, always wins and suppresses sampling.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use serde_json::{json, Value};

use crate::domain::DolbyVisionFacts;
use crate::error::ProbeError;

/// The graft name. Versioned: a later rule change writes a new name rather
/// than reinterpreting documents verified under this one.
pub const PACKET_SAMPLE_FIELD: &str = "plurx_dv_packet_sample_v1";

/// The in-band-only fact as a store selects it next to a file's columns,
/// from this graft or the separate-layers one
/// ([`crate::scan::dv_layers::LAYERS_FIELD`]).
///
/// The graft is written only for a verified sample of a stream with no
/// record, so its presence is the fact; both stores project it rather than
/// keep a column, and it travels with the probe document every probe writer
/// already replicates. `CASE` rather than `AND`, because SQLite evaluates both
/// operands of an `AND` in a result column: only `CASE` keeps a listing from
/// parsing the probe documents of files that were never sampled, and keeps
/// a malformed legacy document from failing the whole read. A malformed
/// document that names the graft reads as not proven.
macro_rules! file_in_band_projection {
    () => {
        "CASE WHEN (instr(probe_json,'plurx_dv_packet_sample_v1')>0 \
                    OR instr(probe_json,'plurx_dv_layers_v1')>0) AND json_valid(probe_json) \
         THEN COALESCE(json_type(probe_json,'$.plurx_dv_packet_sample_v1')='object',0) \
              OR COALESCE(json_type(probe_json,'$.plurx_dv_layers_v1')='object',0) \
         ELSE 0 END AS dv_in_band_only"
    };
}
pub(crate) use file_in_band_projection;

/// Packets read for one sample.
const SAMPLE_PACKETS: usize = 16;
/// Fewest distinct packet positions that make a sample.
const MIN_SAMPLE_PACKETS: usize = 2;
const SAMPLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Sixteen frames of parsed RPU side data is a few tens of KiB; this is a
/// runaway guard.
const SAMPLE_MAX_BYTES: usize = 1024 * 1024;

const RPU_DATA: &str = "Dolby Vision RPU Data";
const RPU_METADATA: &str = "Dolby Vision Metadata";

/// Whether the stream read declared Dolby Vision at all: a configuration
/// record of any completeness, or a Dolby Vision sample-entry tag. A tagged
/// stream is signalled to every client whether or not its record survived,
/// so it is never "in-band only" and its own declaration decides it.
fn declares_record(stream: &Value) -> bool {
    let tagged = stream
        .get("codec_tag_string")
        .and_then(Value::as_str)
        .is_some_and(|tag| matches!(tag, "dvh1" | "dvhe" | "dav1" | "dvav"));
    tagged
        || stream
            .get("side_data_list")
            .and_then(Value::as_array)
            .is_some_and(|list| {
                list.iter().any(|side| {
                    side.get("side_data_type")
                        .and_then(Value::as_str)
                        .is_some_and(|kind| kind.contains("DOVI") || kind.contains("Dolby Vision"))
                })
            })
}

/// Whether the stream alone admits a sample: HEVC with no record.
pub(super) fn may_sample(stream: &Value) -> bool {
    stream.get("codec_name").and_then(Value::as_str) == Some("hevc") && !declares_record(stream)
}

/// Whether to read a sample: the selected video is HEVC, has no record, and
/// its first decoded frame carried RPU side data.
pub(super) fn sample_wanted(stream: &Value, first_frame: &Value) -> bool {
    may_sample(stream)
        && first_frame
            .get("frames")
            .and_then(Value::as_array)
            .and_then(|frames| frames.first())
            .and_then(|frame| frame.get("side_data_list"))
            .and_then(Value::as_array)
            .is_some_and(|list| {
                list.iter().any(|side| {
                    side.get("side_data_type").and_then(Value::as_str) == Some(RPU_DATA)
                })
            })
}

/// Read the bounded packet sample of the selected video.
///
/// `-err_detect crccheck+explode` and the empty-stderr rule refuse a sample
/// whose decoder reported anything, including a CRC failure that still exits
/// zero with JSON for the remaining pictures.
pub(super) async fn read_sample(
    bin: String,
    path: &Path,
    threads: Option<usize>,
    purpose: &'static str,
) -> Result<Value, ProbeError> {
    let mut command = tokio::process::Command::new(bin);
    command.args([
        OsString::from("-threads"),
        OsString::from(threads.unwrap_or(0).to_string()),
        OsString::from("-v"),
        OsString::from("error"),
        OsString::from("-err_detect"),
        OsString::from("crccheck+explode"),
        // The diagnostic's discovery bounds: a sample read never decodes a
        // picture larger than 8K and never scans past 8 MiB to find streams.
        OsString::from("-max_pixels"),
        OsString::from("33554432"),
        OsString::from("-probesize"),
        OsString::from("8388608"),
        OsString::from("-analyzeduration"),
        OsString::from("3000000"),
        OsString::from("-print_format"),
        OsString::from("json"),
        OsString::from("-select_streams"),
        OsString::from("V:0"),
        OsString::from("-read_intervals"),
        OsString::from(format!("%+#{SAMPLE_PACKETS}")),
        OsString::from("-show_entries"),
        OsString::from(
            "packet=pos,flags:frame=pkt_pos,pix_fmt,color_transfer,color_range:\
             frame_side_data=side_data_type,rpu_type,rpu_format,vdr_rpu_profile,\
             vdr_rpu_level,coef_data_type,coef_log2_denom,el_bit_depth,\
             bl_video_full_range_flag,bl_bit_depth,vdr_bit_depth,\
             el_spatial_resampling_filter_flag,disable_residual_flag",
        ),
        path.as_os_str().to_owned(),
    ]);
    let output = crate::process::bounded::output_command_captured(
        &mut command,
        SAMPLE_TIMEOUT,
        SAMPLE_MAX_BYTES,
        crate::process::ChildWork::background(purpose),
    )
    .await
    .map_err(|error| super::frame_read_io_failure(path, &error))?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err(super::frame_read_exit_failure(
            path,
            output.status.code(),
            &output.stderr,
        ));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|error| ProbeError::Parse(format!("ffprobe packet sample json: {error}")))
}

/// The profile family one decoded picture's parsed RPU header describes,
/// checked against the picture itself, never against a codec tag.
///
/// The header distinctions follow the vendored `dolby_vision` crate's
/// `RpuDataHeader` profile rules; only fixed-point coefficients with an
/// explicit denominator are accepted.
fn picture_profile(frame: &Value) -> Option<i64> {
    let sides = frame.get("side_data_list")?.as_array()?;
    let of_kind = |kind: &str| {
        sides
            .iter()
            .filter(|side| side.get("side_data_type").and_then(Value::as_str) == Some(kind))
            .collect::<Vec<_>>()
    };
    let (raw, parsed) = (of_kind(RPU_DATA), of_kind(RPU_METADATA));
    if raw.len() != 1 || parsed.len() != 1 {
        return None;
    }
    let header = parsed[0];
    let int = |key: &str| header.get(key).and_then(Value::as_i64);
    let text = |key: &str| frame.get(key).and_then(Value::as_str);
    let denominator = int("coef_log2_denom")?;
    if text("pix_fmt") != Some("yuv420p10le")
        || int("rpu_type") != Some(2)
        || int("rpu_format") != Some(18)
        || int("bl_bit_depth") != Some(10)
        || int("vdr_rpu_level") != Some(0)
        || int("el_bit_depth") != Some(10)
        || int("vdr_bit_depth") != Some(12)
        || int("coef_data_type") != Some(0)
        || !(0..=23).contains(&denominator)
    {
        return None;
    }
    let syntax = (
        int("vdr_rpu_profile")?,
        int("bl_video_full_range_flag")?,
        int("el_spatial_resampling_filter_flag")?,
        int("disable_residual_flag")?,
    );
    let range = text("color_range");
    let transfer = text("color_transfer");
    match syntax {
        (0, 1, 0, 1) if range == Some("pc") => Some(5),
        (1, 0, 1, 0) if range == Some("tv") && transfer == Some("smpte2084") => Some(7),
        (1, 0, 0, 1)
            if range == Some("tv")
                && matches!(transfer, Some("smpte2084" | "arib-std-b67" | "bt709")) =>
        {
            Some(8)
        }
        _ => None,
    }
}

/// Verify a sample and build the graft, or `None` when it proves nothing.
///
/// A verified sample has at least two distinct packet positions, exactly one
/// decoded picture per position (decode reordering allowed), no corrupt or
/// discarded packet, one unanimous supported profile, and stream and picture
/// colour fields that agree.
pub(super) fn verify(stream: &Value, sample: &Value) -> Option<Value> {
    let rows = sample.get("packets_and_frames")?.as_array()?;
    let kind = |row: &&Value| row.get("type").and_then(Value::as_str).map(str::to_owned);
    let packets: Vec<&Value> = rows
        .iter()
        .filter(|row| kind(row).as_deref() == Some("packet"))
        .collect();
    let frames: Vec<&Value> = rows
        .iter()
        .filter(|row| kind(row).as_deref() == Some("frame"))
        .collect();
    if packets.len() > SAMPLE_PACKETS || frames.len() > SAMPLE_PACKETS {
        return None;
    }
    let position = |row: &Value, key: &str| -> Option<i64> {
        row.get(key)?
            .as_str()?
            .parse::<i64>()
            .ok()
            .filter(|pos| *pos >= 0)
    };
    let mut positions = Vec::with_capacity(packets.len());
    for packet in &packets {
        let flags = packet.get("flags")?.as_str()?;
        if flags.contains('C') || flags.contains('D') {
            return None;
        }
        positions.push(position(packet, "pos")?);
    }
    let mut shown = Vec::with_capacity(frames.len());
    for frame in &frames {
        shown.push(position(frame, "pkt_pos")?);
    }
    positions.sort_unstable();
    shown.sort_unstable();
    let distinct = positions.windows(2).all(|pair| pair[0] != pair[1]);
    if positions.len() < MIN_SAMPLE_PACKETS || !distinct || positions != shown {
        return None;
    }
    for field in ["pix_fmt", "color_transfer", "color_range"] {
        let mut seen = std::iter::once(stream)
            .chain(frames.iter().copied())
            .filter_map(|item| item.get(field).and_then(Value::as_str))
            .filter(|value| !matches!(*value, "unknown" | "unspecified"));
        if let Some(first) = seen.next() {
            if seen.any(|value| value != first) {
                return None;
            }
        }
    }
    let profile = picture_profile(frames[0])?;
    if frames[1..]
        .iter()
        .any(|frame| picture_profile(frame) != Some(profile))
    {
        return None;
    }
    Some(json!({
        "origin": "source_packet_sample",
        "stream_index": stream.get("index")?.as_i64()?,
        "sampled_profile": profile,
        "packets": positions.len(),
        // FFprobe omits an unspecified transfer, the usual case for a
        // Profile 5 base; record that rather than refuse the sample.
        "base_transfer": frames[0]
            .get("color_transfer")
            .and_then(Value::as_str)
            .unwrap_or("unspecified"),
    }))
}

/// The Dolby Vision facts a stored document's packet sample establishes for
/// its selected video, and the compatibility wording its base layer earns.
///
/// `None` unless the graft names this stream, the stream still has no
/// record, and the graft is internally sound. A record added since always
/// wins, and a graft for another stream is ignored.
pub(crate) fn sampled_facts(
    document: &Value,
    stream: &Value,
) -> Option<(DolbyVisionFacts, Option<&'static str>)> {
    if declares_record(stream) || stream.get("codec_name").and_then(Value::as_str) != Some("hevc") {
        return None;
    }
    let graft = document.get(PACKET_SAMPLE_FIELD)?;
    if graft.get("origin").and_then(Value::as_str) != Some("source_packet_sample")
        || graft.get("stream_index").and_then(Value::as_i64)
            != stream.get("index").and_then(Value::as_i64)
        || !graft
            .get("packets")
            .and_then(Value::as_u64)
            .is_some_and(|count| {
                (MIN_SAMPLE_PACKETS as u64..=SAMPLE_PACKETS as u64).contains(&count)
            })
    {
        return None;
    }
    let profile = graft.get("sampled_profile").and_then(Value::as_i64)?;
    let transfer = graft
        .get("base_transfer")
        .and_then(Value::as_str)
        .unwrap_or("unspecified");
    let compatibility = match (profile, transfer) {
        (5, _) => None,
        (7, "smpte2084") | (8, "smpte2084") => Some(" (HDR10-compatible)"),
        (8, "arib-std-b67") => Some(" (HLG-compatible)"),
        // A Profile 8.2 SDR base has no route here that would not grade it
        // as an unrenderable Dolby Vision source, while its copy is plain
        // SDR; leave it to the stream verdict rather than promote it.
        _ => return None,
    };
    Some((
        DolbyVisionFacts {
            profile: Some(profile),
            rpu_present: Some(true),
            in_band_only: true,
            ..DolbyVisionFacts::default()
        },
        compatibility,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(
        pos: i64,
        profile_syntax: (i64, i64, i64, i64),
        range: &str,
        transfer: &str,
    ) -> Value {
        let (vdr_rpu_profile, full, resampling, disable_residual) = profile_syntax;
        json!({"type": "frame", "pkt_pos": pos.to_string(), "pix_fmt": "yuv420p10le",
            "color_range": range, "color_transfer": transfer,
            "side_data_list": [
                {"side_data_type": RPU_DATA},
                {"side_data_type": RPU_METADATA, "rpu_type": 2, "rpu_format": 18,
                 "vdr_rpu_profile": vdr_rpu_profile, "vdr_rpu_level": 0, "coef_data_type": 0,
                 "coef_log2_denom": 23, "bl_video_full_range_flag": full, "bl_bit_depth": 10,
                 "el_bit_depth": 10, "vdr_bit_depth": 12,
                 "el_spatial_resampling_filter_flag": resampling,
                 "disable_residual_flag": disable_residual}]})
    }

    fn sample(frames: Vec<Value>) -> Value {
        let mut rows = Vec::new();
        for frame in frames {
            rows.push(json!({"type": "packet", "pos": frame["pkt_pos"], "flags": "K__"}));
            rows.push(frame);
        }
        json!({"packets_and_frames": rows})
    }

    fn stream() -> Value {
        json!({"index": 0, "codec_name": "hevc", "pix_fmt": "yuv420p10le",
               "color_range": "tv", "color_transfer": "smpte2084"})
    }

    const P8: (i64, i64, i64, i64) = (1, 0, 0, 1);
    const P7: (i64, i64, i64, i64) = (1, 0, 1, 0);

    #[test]
    fn a_unanimous_sample_verifies_its_profile_family_only() {
        let graft = verify(
            &stream(),
            &sample(vec![
                picture(0, P8, "tv", "smpte2084"),
                picture(4096, P8, "tv", "smpte2084"),
            ]),
        )
        .expect("two agreeing Profile 8 pictures");
        assert_eq!(graft["sampled_profile"], 8);
        assert_eq!(graft["packets"], 2);
        let document = json!({PACKET_SAMPLE_FIELD: graft});
        let (facts, compatibility) = sampled_facts(&document, &stream()).expect("facts");
        assert_eq!(facts.profile, Some(8));
        assert_eq!(facts.rpu_present, Some(true));
        // A sample proves neither a compatibility id nor an enhancement layer.
        assert_eq!(facts.bl_compat_id, None);
        assert_eq!(facts.el_present, None);
        assert_eq!(compatibility, Some(" (HDR10-compatible)"));
    }

    #[test]
    fn contradictory_corrupt_or_thin_samples_prove_nothing() {
        let good = || {
            vec![
                picture(0, P8, "tv", "smpte2084"),
                picture(4096, P8, "tv", "smpte2084"),
            ]
        };
        assert!(verify(&stream(), &sample(vec![picture(0, P8, "tv", "smpte2084")])).is_none());
        assert!(verify(
            &stream(),
            &sample(vec![
                picture(0, P8, "tv", "smpte2084"),
                picture(4096, P7, "tv", "smpte2084"),
            ])
        )
        .is_none());
        let mut corrupt = sample(good());
        corrupt["packets_and_frames"][2]["flags"] = json!("KC_");
        assert!(verify(&stream(), &corrupt).is_none());
        let mut missing_picture = sample(good());
        missing_picture["packets_and_frames"]
            .as_array_mut()
            .expect("rows")
            .remove(3);
        assert!(verify(&stream(), &missing_picture).is_none());
        let mut level = sample(good());
        level["packets_and_frames"][1]["side_data_list"][1]["vdr_rpu_level"] = json!(1);
        assert!(verify(&stream(), &level).is_none());
        let mut hlg_stream = stream();
        hlg_stream["color_transfer"] = json!("arib-std-b67");
        assert!(verify(&hlg_stream, &sample(good())).is_none());
        let mut raw_only = sample(good());
        raw_only["packets_and_frames"][1]["side_data_list"]
            .as_array_mut()
            .expect("rows")
            .remove(1);
        assert!(verify(&stream(), &raw_only).is_none());
    }

    #[test]
    fn profile_five_needs_full_range_and_earns_no_compatibility() {
        let mut p5_stream = stream();
        p5_stream["color_range"] = json!("pc");
        p5_stream
            .as_object_mut()
            .expect("stream")
            .remove("color_transfer");
        // FFprobe 9.1 omits an unspecified transfer from the frame too.
        let unspecified = |pos| {
            let mut frame = picture(pos, (0, 1, 0, 1), "pc", "");
            frame
                .as_object_mut()
                .expect("frame")
                .remove("color_transfer");
            frame
        };
        let graft =
            verify(&p5_stream, &sample(vec![unspecified(0), unspecified(10)])).expect("Profile 5");
        assert_eq!(graft["base_transfer"], "unspecified");
        assert_eq!(graft["sampled_profile"], 5);
        let (facts, compatibility) =
            sampled_facts(&json!({PACKET_SAMPLE_FIELD: graft}), &p5_stream).expect("facts");
        assert_eq!(facts.profile, Some(5));
        assert_eq!(compatibility, None);
    }

    #[test]
    fn a_record_or_another_stream_overrides_the_graft() {
        let graft = verify(
            &stream(),
            &sample(vec![
                picture(0, P8, "tv", "smpte2084"),
                picture(4096, P8, "tv", "smpte2084"),
            ]),
        )
        .expect("verified sample");
        let document = json!({PACKET_SAMPLE_FIELD: graft});
        let mut declared = stream();
        declared["side_data_list"] = json!([{"side_data_type": "DOVI configuration record"}]);
        assert!(sampled_facts(&document, &declared).is_none());
        let mut other = stream();
        other["index"] = json!(1);
        assert!(sampled_facts(&document, &other).is_none());
        let mut forged = document.clone();
        forged[PACKET_SAMPLE_FIELD]["packets"] = json!(17);
        assert!(sampled_facts(&forged, &stream()).is_none());
    }

    /// Whether this FFprobe parses the RPU header on decoded frames. Without
    /// it no sample can verify and the scan must keep its stream verdict.
    async fn reporter_parses_rpu_headers(path: &Path) -> bool {
        let Ok(sample) = read_sample(
            super::super::ffprobe_bin(),
            path,
            Some(1),
            "test packet sample",
        )
        .await
        else {
            return false;
        };
        sample["packets_and_frames"].as_array().is_some_and(|rows| {
            rows.iter().any(|row| {
                row["side_data_list"].as_array().is_some_and(|list| {
                    list.iter().any(|side| {
                        side["side_data_type"] == RPU_METADATA
                            && side.get("vdr_rpu_profile").is_some()
                    })
                })
            })
        })
    }

    #[tokio::test]
    async fn record_less_synthetic_fixtures_are_promoted_from_their_own_pictures() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/dv-synthetic");
        for (name, family) in [("p7-fel", 7), ("p81", 8)] {
            let elementary = root.join(format!("SYNTHETIC-cm4plus-{name}.hevc"));
            let result = super::super::probe_single_threaded(&elementary)
                .await
                .expect("fixture probes");
            let document: Value =
                serde_json::from_str(result.raw_json.as_deref().expect("raw json"))
                    .expect("probe json");
            if !reporter_parses_rpu_headers(&elementary).await {
                assert!(
                    result.dolby_vision.is_empty(),
                    "{name}: unverifiable must stay unpromoted"
                );
                assert!(document.get(PACKET_SAMPLE_FIELD).is_none());
                continue;
            }
            assert_eq!(result.dolby_vision.profile, Some(family), "{name}");
            assert_eq!(result.dolby_vision.rpu_present, Some(true));
            assert_eq!(result.dolby_vision.bl_compat_id, None);
            assert_eq!(result.dolby_vision.el_present, None);
            assert_eq!(result.hdr.as_deref(), Some("dolby_vision"));
            assert_eq!(
                result.hdr_format,
                Some(format!(
                    "Dolby Vision · Profile {family} (HDR10-compatible)"
                ))
            );
            // The FFprobe measurements stay as reported; the graft is beside them.
            let stream = super::super::first_playable_video(&document).expect("selected video");
            assert!(!declares_record(stream));
            assert_eq!(stream["color_transfer"], "smpte2084");
            assert_eq!(document[PACKET_SAMPLE_FIELD]["sampled_profile"], family);
            // A reparse of the stored document reaches the same verdict.
            let reparsed = super::super::parse_probe_json(&document);
            assert_eq!(reparsed.dolby_vision, result.dolby_vision);
            assert_eq!(reparsed.hdr_format, result.hdr_format);

            // The declared MP4 is never sampled: its record decides.
            let declared = super::super::probe_single_threaded(
                &root.join(format!("SYNTHETIC-cm4plus-{name}.mp4")),
            )
            .await
            .expect("fixture probes");
            assert_eq!(declared.dolby_vision.profile, Some(family));
            let declared: Value =
                serde_json::from_str(declared.raw_json.as_deref().expect("raw json"))
                    .expect("probe json");
            assert!(declared.get(PACKET_SAMPLE_FIELD).is_none());
        }
    }

    #[test]
    fn the_store_projection_names_the_graft() {
        assert!(file_in_band_projection!().contains(PACKET_SAMPLE_FIELD));
        let conn = rusqlite::Connection::open_in_memory().expect("in-memory sqlite");
        let read = |probe: Option<&str>| -> i64 {
            conn.query_row(
                concat!(
                    "SELECT ",
                    file_in_band_projection!(),
                    " FROM (SELECT ?1 AS probe_json)"
                ),
                [probe],
                |row| row.get::<_, Option<i64>>(0),
            )
            .expect("projection query")
            .unwrap_or(0)
        };
        assert_eq!(read(None), 0);
        assert_eq!(read(Some("{}")), 0);
        assert_eq!(
            read(Some(
                r#"{"plurx_dv_packet_sample_v1":{"sampled_profile":8}}"#
            )),
            1
        );
        assert_eq!(read(Some(r#"{"note":"plurx_dv_packet_sample_v1"}"#)), 0);
        // Legacy rows can hold unparseable probe documents; the read must not fail.
        assert_eq!(read(Some("{not json")), 0);
        assert_eq!(read(Some(r#"{"plurx_dv_packet_sample_v1":{"#)), 0);
    }

    #[test]
    fn only_a_record_less_hevc_frame_with_an_rpu_asks_for_a_sample() {
        let frame = json!({"frames": [{"side_data_list": [{"side_data_type": RPU_DATA}]}]});
        assert!(sample_wanted(&stream(), &frame));
        let mut declared = stream();
        declared["side_data_list"] = json!([{"side_data_type": "DOVI configuration record"}]);
        assert!(!sample_wanted(&declared, &frame));
        let mut av1 = stream();
        av1["codec_name"] = json!("av1");
        assert!(!sample_wanted(&av1, &frame));
        // A Dolby Vision sample-entry tag is a declaration even without a
        // record: such a stream is never in-band only.
        let mut tagged = stream();
        tagged["codec_tag_string"] = json!("dvh1");
        assert!(!sample_wanted(&tagged, &frame));
        let graft = verify(
            &stream(),
            &sample(vec![
                picture(0, P8, "tv", "smpte2084"),
                picture(4096, P8, "tv", "smpte2084"),
            ]),
        )
        .expect("verified sample");
        assert!(sampled_facts(&json!({ PACKET_SAMPLE_FIELD: graft }), &tagged).is_none());
        assert!(!sample_wanted(
            &stream(),
            &json!({"frames": [{"side_data_list": []}]})
        ));
    }

    /// The catalogue backfill (E-5738724726) samples exactly the rows a v3
    /// scan would: record-less HEVC whose first frame the scanner reads, and
    /// never one already sampled or already Dolby Vision. A promotion writes
    /// the same label and facts a reparse of the grafted document derives.
    #[test]
    fn the_backfill_samples_and_promotes_only_what_a_scan_would() {
        use super::super::{
            parse_probe_json, promote_from_packet_sample,
            stored_document_may_carry_in_band_dolby_vision as eligible, PacketSampleRead,
        };
        let video = |extra: Value| {
            let mut stream = stream();
            stream["codec_type"] = json!("video");
            for (key, value) in extra.as_object().expect("fields") {
                stream[key] = value.clone();
            }
            json!({"streams": [stream], "format": {"filename": "a.mkv"}})
        };
        let hdr10 = video(json!({}));
        let hlg = video(json!({"color_transfer": "arib-std-b67"}));
        assert!(eligible(&hdr10.to_string()));
        assert!(eligible(&hlg.to_string()));
        // A record or a Dolby Vision tag already decides the stream.
        let recorded =
            video(json!({"side_data_list": [{"side_data_type": "DOVI configuration record"}]}));
        assert!(!eligible(&recorded.to_string()));
        assert!(!eligible(
            &video(json!({"codec_tag_string": "dvh1"})).to_string()
        ));
        // Not HEVC, or a signalled SDR stream the scanner never frame-reads.
        assert!(!eligible(&video(json!({"codec_name": "av1"})).to_string()));
        assert!(!eligible(
            &video(json!({"color_transfer": "bt709", "pix_fmt": "yuv420p"})).to_string()
        ));
        assert!(!eligible("not json"));

        let graft = verify(
            &stream(),
            &sample(vec![
                picture(0, P8, "tv", "smpte2084"),
                picture(4096, P8, "tv", "smpte2084"),
            ]),
        )
        .expect("verified sample");
        let read = |graft: Value| PacketSampleRead {
            frame: json!({"frames": [{"side_data_list": [{"side_data_type": RPU_DATA}]}]}),
            graft: Some(graft),
        };
        let promotion = promote_from_packet_sample(&hdr10.to_string(), &read(graft.clone()))
            .expect("promotion");
        assert_eq!(
            promotion.hdr_format,
            "Dolby Vision · Profile 8 (HDR10-compatible)"
        );
        assert_eq!(promotion.dolby_vision.profile, Some(8));
        assert_eq!(promotion.dolby_vision.rpu_present, Some(true));
        assert!(promotion.dolby_vision.in_band_only);
        // The stored document with the graft reparses to the same facts.
        let mut grafted = hdr10.clone();
        grafted[PACKET_SAMPLE_FIELD] = serde_json::from_str(&promotion.graft).expect("graft");
        let reparsed = parse_probe_json(&grafted);
        assert_eq!(reparsed.hdr.as_deref(), Some("dolby_vision"));
        assert_eq!(
            reparsed.hdr_format.as_deref(),
            Some(promotion.hdr_format.as_str())
        );
        assert_eq!(reparsed.dolby_vision, promotion.dolby_vision);
        // Sampled once: the grafted document is never a candidate again.
        assert!(!eligible(&grafted.to_string()));
        assert!(promote_from_packet_sample(&grafted.to_string(), &read(graft.clone())).is_none());
        // No graft, or a sample that earns no promotion, stores nothing.
        let unsampled = PacketSampleRead {
            graft: None,
            ..read(graft.clone())
        };
        assert!(promote_from_packet_sample(&hdr10.to_string(), &unsampled).is_none());
        let mut sdr_base = graft.clone();
        sdr_base["base_transfer"] = json!("bt709");
        assert!(promote_from_packet_sample(&hdr10.to_string(), &read(sdr_base)).is_none());
        assert!(promote_from_packet_sample(&recorded.to_string(), &read(graft.clone())).is_none());

        // A stream that left its transfer to the bitstream gets what a scan's
        // frame sequence writes first: the frame's luminance, then the label.
        let unsignalled = video(json!({"color_transfer": "unknown"}));
        assert!(eligible(&unsignalled.to_string()));
        let frame = PacketSampleRead {
            frame: json!({"frames": [{
                "color_transfer": "smpte2084", "color_primaries": "bt2020",
                "side_data_list": [
                    {"side_data_type": RPU_DATA},
                    {"side_data_type": "Content light level metadata",
                     "max_content": 1000, "max_average": 400}
                ]
            }]}),
            graft: Some(graft),
        };
        let promotion =
            promote_from_packet_sample(&unsignalled.to_string(), &frame).expect("promotion");
        assert_eq!(
            promotion.hdr_format,
            "Dolby Vision · Profile 8 (HDR10-compatible)"
        );
        assert_eq!(
            (promotion.max_cll, promotion.max_fall),
            (Some(1000), Some(400))
        );
        assert_eq!(promotion.luminance_source.as_deref(), Some("frame"));
    }
}
