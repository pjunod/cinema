//! Which of a source's video streams is the picture, and which one, if any,
//! carries its Dolby Vision enhancement layer as a track of its own.
//!
//! A Profile 7 title usually holds both layers in one stream. Some hold them in
//! two: a base-layer stream any HDR10 player can show, and a second one with
//! the enhancement layer and the RPUs. The second is not a picture, wherever
//! it stands in the file, so stream order alone cannot choose the picture.
//!
//! This is the one place that choice is made. Everything that names "the video
//! stream" of a probed document asks here.

use serde_json::Value;

/// The two streams of a source with separate layers, as absolute indexes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitLayers {
    pub base: u32,
    pub enhancement: u32,
}

/// The video streams that are not attached pictures, in file order.
fn pictures(document: &Value) -> impl Iterator<Item = &Value> {
    document
        .get("streams")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|stream| {
            stream.get("codec_type").and_then(Value::as_str) == Some("video")
                && !super::probe::is_attached_pic(stream)
        })
}

fn index(stream: &Value) -> Option<u32> {
    u32::try_from(stream.get("index")?.as_u64()?).ok()
}

/// Whether the stream's own record says it is an enhancement layer without a
/// base layer.
///
/// A record that also claims a base layer proves nothing: an ordinary
/// single-track title says the same, and so do some real separate tracks. Only
/// their access units tell those apart, which a stored document does not hold.
fn enhancement_only(stream: &Value) -> bool {
    stream
        .get("side_data_list")
        .and_then(Value::as_array)
        .is_some_and(|list| {
            list.iter().any(|record| {
                let field = |key: &str| record.get(key).and_then(Value::as_i64);
                field("dv_profile") == Some(7)
                    && field("el_present_flag") == Some(1)
                    && field("bl_present_flag") == Some(0)
            })
        })
}

/// The base and enhancement streams, when the document shows both without doubt:
/// one enhancement-only HEVC stream, and one other picture it can belong to.
pub fn split_layers(document: &Value) -> Option<SplitLayers> {
    let (enhancements, bases): (Vec<_>, Vec<_>) =
        pictures(document).partition(|s| enhancement_only(s));
    let ([enhancement], [base]) = (enhancements.as_slice(), bases.as_slice()) else {
        return None;
    };
    let text =
        |stream: &Value, key: &str| stream.get(key).and_then(Value::as_str).map(str::to_owned);
    let size = |stream: &Value| {
        Some((
            stream.get("width")?.as_u64()?,
            stream.get("height")?.as_u64()?,
        ))
    };
    let (picture, detail) = (size(base)?, size(enhancement)?);
    let rasters_match = picture == detail || picture == (detail.0 * 2, detail.1 * 2);
    let hevc = |stream: &Value| text(stream, "codec_name").as_deref() == Some("hevc");
    let rate = |stream: &Value| text(stream, "avg_frame_rate").filter(|rate| rate != "0/0");
    let rates_match = match (rate(base), rate(enhancement)) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    };
    (hevc(base) && hevc(enhancement) && rasters_match && rates_match).then_some(())?;
    Some(SplitLayers {
        base: index(base)?,
        enhancement: index(enhancement)?,
    })
}

/// The separate enhancement stream, numbered as the render helper takes it.
pub fn enhancement_index(document: &Value) -> Option<u8> {
    u8::try_from(split_layers(document)?.enhancement).ok()
}

/// The graft that names a source's separate layers. Its presence is the fact
/// both stores project: a copy of the picture stream alone carries no Dolby
/// Vision (`probe::file_in_band_projection`).
pub const LAYERS_FIELD: &str = "plurx_dv_layers_v1";

/// The layers of a source that every playback route can serve: the base is the
/// first video stream, which `-map 0:v:0` selects, and shows as HDR10 alone.
/// Both count time alike, so a copy can pair their samples exactly.
pub fn playable_layers(document: &Value) -> Option<SplitLayers> {
    let layers = split_layers(document)?;
    let first = document
        .get("streams")?
        .as_array()?
        .iter()
        .find(|stream| stream.get("codec_type").and_then(Value::as_str) == Some("video"))?;
    let pq = first.get("color_transfer").and_then(Value::as_str) == Some("smpte2084");
    let clock = |stream: &Value| {
        stream
            .get("time_base")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let enhancement = pictures(document).find(|s| index(s) == Some(layers.enhancement))?;
    let one_clock = match (clock(first), clock(enhancement)) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    };
    (index(first) == Some(layers.base) && pq && one_clock).then_some(layers)
}

/// [`playable_layers`]' enhancement track, from a stored probe.
pub fn playable_enhancement_track(probe_json: &str) -> Option<u8> {
    // Most stored documents have one video stream and no such record.
    if !probe_json.contains("bl_present_flag") {
        return None;
    }
    let document = serde_json::from_str(probe_json).ok()?;
    u8::try_from(playable_layers(&document)?.enhancement).ok()
}

/// The stream whose access units carry the RPUs: the separate enhancement
/// track, or the picture itself.
pub fn rpu_stream(document: &Value) -> Option<&Value> {
    match split_layers(document) {
        Some(layers) => pictures(document).find(|stream| index(stream) == Some(layers.enhancement)),
        None => picture_stream(document),
    }
}

/// The stream a viewer watches: the first picture, passing over a separate
/// enhancement layer that the file puts before its base.
pub fn picture_stream(document: &Value) -> Option<&Value> {
    let first = pictures(document).next()?;
    match split_layers(document) {
        Some(layers) => pictures(document).find(|stream| index(stream) == Some(layers.base)),
        None => Some(first),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base(index: u32) -> Value {
        json!({"index": index, "codec_type": "video", "codec_name": "hevc", "width": 3840,
               "height": 2160, "avg_frame_rate": "24000/1001", "color_transfer": "smpte2084"})
    }

    fn enhancement(index: u32) -> Value {
        json!({"index": index, "codec_type": "video", "codec_name": "hevc", "width": 1920,
               "height": 1080, "avg_frame_rate": "24000/1001", "color_transfer": "smpte2084",
               "side_data_list": [{"side_data_type": "DOVI configuration record",
                   "dv_profile": 7, "dv_level": 6, "rpu_present_flag": 1, "el_present_flag": 1,
                   "bl_present_flag": 0, "dv_bl_signal_compatibility_id": 6}]})
    }

    fn document(streams: &[Value]) -> Value {
        json!({ "streams": streams })
    }

    fn picture(streams: &[Value]) -> Option<u32> {
        index(picture_stream(&document(streams))?)
    }

    #[test]
    fn the_base_is_the_picture_in_either_order() {
        for streams in [[base(0), enhancement(1)], [enhancement(0), base(1)]] {
            let layers = split_layers(&document(&streams)).expect("split layers");
            assert_eq!(index(&streams[layers.base as usize]), picture(&streams));
            assert_eq!(streams[layers.base as usize]["width"], 3840);
            assert_eq!(streams[layers.enhancement as usize]["width"], 1920);
        }
    }

    #[test]
    fn attached_pictures_and_other_streams_do_not_disturb_the_pair() {
        let cover = json!({"index": 0, "codec_type": "video", "codec_name": "mjpeg",
                           "width": 600, "height": 900, "disposition": {"attached_pic": 1}});
        let audio = json!({"index": 1, "codec_type": "audio", "codec_name": "eac3"});
        let streams = [cover, audio, enhancement(2), base(3)];
        assert_eq!(
            split_layers(&document(&streams)),
            Some(SplitLayers {
                base: 3,
                enhancement: 2
            })
        );
        assert_eq!(picture(&streams), Some(3));
    }

    #[test]
    fn an_unproven_pair_keeps_the_first_picture() {
        let with = |mut stream: Value, key: &str, value: Value| {
            stream[key] = value;
            stream
        };
        let claims_base = {
            let mut stream = enhancement(0);
            stream["side_data_list"][0]["bl_present_flag"] = json!(1);
            stream
        };
        for (why, streams) in [
            ("the record also claims a base", vec![claims_base, base(1)]),
            ("no base", vec![enhancement(0)]),
            (
                "two candidate bases",
                vec![enhancement(0), base(1), base(2)],
            ),
            (
                "two enhancements",
                vec![enhancement(0), enhancement(1), base(2)],
            ),
            (
                "another codec",
                vec![enhancement(0), with(base(1), "codec_name", json!("h264"))],
            ),
            (
                "another size",
                vec![enhancement(0), with(base(1), "width", json!(2560))],
            ),
            (
                "another rate",
                vec![
                    enhancement(0),
                    with(base(1), "avg_frame_rate", json!("25/1")),
                ],
            ),
        ] {
            assert_eq!(split_layers(&document(&streams)), None, "{why}");
            assert_eq!(picture(&streams), Some(0), "{why}");
        }
        assert_eq!(picture(&[]), None);
    }
}
