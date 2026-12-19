//! Offline integration control. Run against the checked-in Cinema fixtures only.
//! No store, live path, routing changes or promotion to declared DV facts.
use plurx_core::{
    domain::ProbeResult,
    process::{bounded, ChildWork},
    scan::{dv_title::DvTitleStats, probe},
};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};

const FIELD: &str = "plurx_dv_packet_sample_v1";
const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// Mirror the catalog's first non-cover video selection. Do not infer the
/// layer role of another track from its position or a container codec tag.
fn selected(document: &Value) -> Option<&Value> {
    let video = document["streams"].as_array()?.iter().find(|stream| {
        stream["codec_type"] == "video"
            && stream["disposition"]["attached_pic"].as_i64().unwrap_or(0) == 0
    })?;
    if video["codec_name"] != "hevc" || video["index"].as_u64().is_none() {
        return None;
    }
    if let Some(sides) = video.get("side_data_list") {
        for side in sides.as_array()? {
            if side["side_data_type"] == "DOVI configuration record" {
                return None;
            }
        }
    }
    Some(video)
}

/// Only the result of the local bounded verifier for this exact source can
/// enter here. Never consume a sidecar supplied by a user or a stored label.
fn observation(video: &Value, verified: &Value) -> Option<Value> {
    let base = &verified["base"];
    if base["origin"] != "source" || base["basis"] != "packet_sample" {
        return None;
    }
    for key in [
        "index",
        "codec_name",
        "pix_fmt",
        "time_base",
        "color_range",
        "color_transfer",
        "color_primaries",
        "color_space",
    ] {
        if video.get(key) != base["stream"].get(key) {
            return None;
        }
    }
    let sample = &base["sample"];
    let count = sample["packets"].as_u64()?;
    let profile = sample["verified_profile"].as_u64()?;
    let profiles = sample["parsed_profiles"].as_array()?;
    if !matches!(profile, 5 | 7 | 8)
        || !(2..=16).contains(&count)
        || sample["frames"] != count
        || sample["frames_with_rpu"] != count
        || profiles.len() as u64 != count
        || !profiles.iter().all(|item| *item == profile)
    {
        return None;
    }
    Some(json!({
        "origin": "source_packet_sample",
        "stream_index": video["index"],
        "sampled_profile": profile,
        "packets": count,
    }))
}

/// Stand-in for the future native scanner read. Reuse the diagnostic's
/// verifier without introducing Python as a runtime dependency of Cinema.
async fn sample(path: &Path, index: u64) -> Option<Value> {
    let mut command = tokio::process::Command::new("python3");
    command
        .args(["-I", "-B"])
        .arg(Path::new(ROOT).join("../../tools/dv_processing/diagnostics/source_evidence/probe.py"))
        .arg(path)
        .arg("--base")
        .arg(index.to_string());
    let output = bounded::output_command_captured(
        &mut command,
        Duration::from_secs(45),
        256 * 1024,
        ChildWork::background("offline DV catalog control"),
    )
    .await
    .ok()?;
    if !output.status.success() || !output.stderr.is_empty() {
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}

/// The probe document travels with its existing source revision. Keep
/// scanner conclusions and every raw measurement intact, including unknown
/// fields. A real publisher must retain its existing held-source fence.
async fn project(result: &mut ProbeResult, path: &Path) -> Option<()> {
    let mut document: Value = serde_json::from_str(result.raw_json.as_deref()?).ok()?;
    if !result.dolby_vision.is_empty()
        || document.get(FIELD).is_some()
        || document["format"]["filename"].as_str()? != path.to_str()?
    {
        return None;
    }
    let video = selected(&document)?;
    let reporter = probe::reporter_identity_of("ffprobe").await?;
    if probe::reporter_of(&document) != Some(reporter) {
        return None;
    }
    let verified = sample(path, video["index"].as_u64()?).await?;
    document[FIELD] = observation(video, &verified)?;
    result.raw_json = Some(serde_json::to_string(&document).ok()?);
    Some(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    assert!(probe::is_application_graft(FIELD));
    let root = Path::new(ROOT).join("tests/fixtures/dv-synthetic");
    for (name, family) in [("p7-fel", 7), ("p81", 8)] {
        for extension in ["hevc", "mp4"] {
            let file = format!("SYNTHETIC-cm4plus-{name}.{extension}");
            let path = root.join(&file);
            let original = std::fs::read(&path)?;
            let mut result = probe::probe_single_threaded(&path).await?;
            let before: Value = serde_json::from_str(
                result
                    .raw_json
                    .as_deref()
                    .ok_or("catalog probe has no raw JSON")?,
            )?;
            let fields = serde_json::to_value(&result)?;
            let other = path.with_extension("other");
            assert!(project(&mut result, &other).await.is_none());
            let added = project(&mut result, &path).await.is_some();
            assert_eq!(std::fs::read(&path)?, original);
            let mut after: Value = serde_json::from_str(
                result
                    .raw_json
                    .as_deref()
                    .ok_or("catalog probe has no raw JSON")?,
            )?;
            if extension == "hevc" {
                assert!(added);
                assert_eq!(after[FIELD]["sampled_profile"], family);
                assert_eq!(after[FIELD]["stream_index"], 0);
                assert!(probe::parse_probe_json(&after).dolby_vision.is_empty());
                assert!(DvTitleStats::from_probe_value(&after).is_none());
                assert!(project(&mut result, &path).await.is_none());
                after
                    .as_object_mut()
                    .ok_or("projected probe must be a JSON object")?
                    .remove(FIELD);
            } else {
                assert!(!added);
                assert_eq!(result.dolby_vision.profile, Some(family));
            }
            assert_eq!(before, after);
            let mut readback = serde_json::to_value(&result)?;
            readback["raw_json"] = fields["raw_json"].clone();
            assert_eq!(fields, readback);
            println!("{file}: sampled={added}, declared={:?}, original measurements and routing fields intact",
                     result.dolby_vision.profile);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cannot_bypass_selected_stream_or_incomplete_declaration() {
        let mut doc = json!({"streams": [
            {"codec_type":"video","index":0,"disposition":{"attached_pic":1}},
            {"codec_type":"video","index":2,"codec_name":"hevc"},
            {"codec_type":"video","index":3,"codec_name":"hevc"}]});
        assert_eq!(
            selected(&doc).expect("first non-cover HEVC stream")["index"],
            2
        );
        doc["streams"][1]["side_data_list"] =
            json!([{"side_data_type":"DOVI configuration record"}]);
        assert!(selected(&doc).is_none());
        doc["streams"][1]["side_data_list"] = json!([]);
        doc["streams"][1]["codec_name"] = json!("av1");
        assert!(selected(&doc).is_none());
    }

    #[test]
    fn reject_reconstruction_wrong_stream_and_unverified_sample() {
        let video = json!({"codec_name":"hevc","index":2,"color_transfer":"smpte2084"});
        let mut report = json!({"base":{"stream":video,"origin":"source","basis":"packet_sample",
            "sample":{"packets":2,"frames":2,"frames_with_rpu":2,"parsed_profiles":[7,7],
                      "verified_profile":7}}});
        assert_eq!(
            observation(&video, &report).expect("consistent Profile 7 sample")["sampled_profile"],
            7
        );
        for (key, value) in [
            ("/base/origin", json!("rebuilt_from_measured_hdr10")),
            ("/base/basis", json!("unverified")),
            ("/base/stream/index", json!(3)),
            ("/base/stream/color_transfer", json!("arib-std-b67")),
            ("/base/sample/parsed_profiles/1", json!(8)),
            ("/base/sample/verified_profile", Value::Null),
            ("/base/sample/frames_with_rpu", json!(1)),
            ("/base/sample/packets", json!(17)),
        ] {
            let field = report.pointer_mut(key).expect("fixture field exists");
            let old = field.take();
            *field = value;
            assert!(observation(&video, &report).is_none(), "{key}");
            *report.pointer_mut(key).expect("fixture field exists") = old;
        }
    }
}
