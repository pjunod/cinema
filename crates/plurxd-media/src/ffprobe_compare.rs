//! Comparison of a stored FFprobe document with a held-descriptor probe of
//! the same source, including the reporter-drift fact comparison and its
//! admission counter.
//!
//! Moved byte-for-byte from `plurxd::ffmpeg`; the daemon re-exports every item
//! at its old path.

fn normalized_probe_document(raw: &str) -> Result<serde_json::Value, String> {
    let mut value: serde_json::Value =
        serde_json::from_str(raw).map_err(|error| format!("invalid ffprobe JSON: {error}"))?;
    if let Some(document) = value.as_object_mut() {
        // Application-owned measurements are grafted after the scan. A fresh
        // probe never carries them; their presence says nothing about whether
        // the source bytes changed. They are excluded by their namespace, not
        // by a list: a list missed `plurx_dv_fel_requests_v3` (#1477), and every
        // title with a pending FEL request then failed held-source
        // verification. Keep all FFprobe-owned fields comparable.
        document.retain(|key, _| !plurx_core::scan::probe::is_application_graft(key));
    }
    if let Some(format) = value
        .get_mut("format")
        .and_then(serde_json::Value::as_object_mut)
    {
        // The scan used the library pathname; the attested probe deliberately
        // used /dev/fd/3. The spelling is not a media fact.
        format.remove("filename");
    }
    // New FFprobe releases report explicit defaults which older scans omit.
    // Canonicalize only the measured empty/zero values; non-default media
    // facts must still invalidate the stored probe.
    if let Some(format) = value.get_mut("format") {
        remove_probe_default(format, "nb_stream_groups", &serde_json::json!(0));
    }
    if let Some(streams) = value
        .get_mut("streams")
        .and_then(serde_json::Value::as_array_mut)
    {
        for stream in streams {
            remove_probe_default(stream, "initial_padding", &serde_json::json!(0));
            remove_probe_default(stream, "view_ids_available", &serde_json::json!(""));
            remove_probe_default(stream, "view_pos_available", &serde_json::json!(""));
            if let Some(disposition) = stream.get_mut("disposition") {
                remove_probe_default(disposition, "multilayer", &serde_json::json!(0));
                remove_probe_default(disposition, "non_diegetic", &serde_json::json!(0));
            }
            if let Some(side_data) = stream
                .get_mut("side_data_list")
                .and_then(serde_json::Value::as_array_mut)
            {
                for item in side_data {
                    if item
                        .get("side_data_type")
                        .and_then(serde_json::Value::as_str)
                        == Some("DOVI configuration record")
                    {
                        remove_probe_default(item, "dv_md_compression", &serde_json::json!("none"));
                    }
                }
            }
        }
    }
    Ok(value)
}

fn remove_probe_default(value: &mut serde_json::Value, key: &str, default: &serde_json::Value) {
    if let Some(fields) = value.as_object_mut() {
        if fields.get(key) == Some(default) {
            fields.remove(key);
        }
    }
}

fn ignore_optional_stream_field_omissions(
    stored: &mut serde_json::Value,
    held: &mut serde_json::Value,
) {
    const OPTIONAL_CODEC_REPORT_FIELDS: [&str; 4] =
        ["closed_captions", "film_grain", "refs", "mime_codec_string"];
    const OPTIONAL_AUDIO_REPORT_FIELDS: [&str; 5] = [
        "dmix_mode",
        "loro_cmixlev",
        "loro_surmixlev",
        "ltrt_cmixlev",
        "ltrt_surmixlev",
    ];
    // Codec name paired with the exact derived profile a newer reporter adds.
    // FFmpeg a4e5b946 (March 2023) began reading the E-AC-3 extension type A
    // flag; TrueHD gained its equivalent earlier. An old scan that never
    // reported the property proves nothing about it either way, so the
    // omission is treated as unknown rather than as a changed source.
    const ATMOS_PROFILE_OMISSIONS: [(&str, &str); 2] = [
        ("truehd", "Dolby TrueHD + Dolby Atmos"),
        ("eac3", "Dolby Digital Plus + Dolby Atmos"),
    ];
    let (Some(stored_streams), Some(held_streams)) = (
        stored
            .get_mut("streams")
            .and_then(serde_json::Value::as_array_mut),
        held.get_mut("streams")
            .and_then(serde_json::Value::as_array_mut),
    ) else {
        return;
    };
    for (stored_stream, held_stream) in stored_streams.iter_mut().zip(held_streams.iter_mut()) {
        let (Some(stored_stream), Some(held_stream)) =
            (stored_stream.as_object_mut(), held_stream.as_object_mut())
        else {
            continue;
        };
        for field in OPTIONAL_CODEC_REPORT_FIELDS {
            // ffprobe releases may omit these decoder-analysis fields even
            // when probing the same bytes. Compare a reported value whenever
            // both documents have one, but do not turn schema availability
            // into a source-replacement verdict.
            if !stored_stream.contains_key(field) || !held_stream.contains_key(field) {
                stored_stream.remove(field);
                held_stream.remove(field);
            }
        }
        // Streams are paired by position, so the pairing itself has to be
        // proved before anything is removed from it: the same explicit
        // non-negative integer index on both sides, and audio on both sides.
        // A missing, null, negative, fractional, string or moved index is not
        // a pairing, and a report that changed one must refuse.
        let matching_audio_stream = matches!(
            (
                stored_stream
                    .get("index")
                    .and_then(serde_json::Value::as_u64),
                held_stream.get("index").and_then(serde_json::Value::as_u64),
            ),
            (Some(stored_index), Some(held_index)) if stored_index == held_index
        ) && stored_stream
            .get("codec_type")
            .and_then(serde_json::Value::as_str)
            == Some("audio")
            && held_stream
                .get("codec_type")
                .and_then(serde_json::Value::as_str)
                == Some("audio");
        if matching_audio_stream {
            for field in OPTIONAL_AUDIO_REPORT_FIELDS {
                if !stored_stream.contains_key(field) || !held_stream.contains_key(field) {
                    stored_stream.remove(field);
                    held_stream.remove(field);
                }
            }
            // Newer FFprobe derives an Atmos profile name that older scans
            // omitted entirely; the bitstream did not change, only what the
            // reporter is able to say about it. Admit that exact omission and
            // nothing else: the codec must match a known pairing on both
            // sides, exactly one document must omit `profile`, and the other
            // must carry the literal name. Two reported profiles are always
            // compared, so reported-Atmos versus reported-non-Atmos still
            // refuses.
            for (codec_name, atmos_profile) in ATMOS_PROFILE_OMISSIONS {
                if stored_stream
                    .get("codec_name")
                    .and_then(serde_json::Value::as_str)
                    != Some(codec_name)
                    || held_stream
                        .get("codec_name")
                        .and_then(serde_json::Value::as_str)
                        != Some(codec_name)
                {
                    continue;
                }
                let stored_omits_profile = !stored_stream.contains_key("profile");
                let held_omits_profile = !held_stream.contains_key("profile");
                let admits_omission = (stored_omits_profile
                    && held_stream
                        .get("profile")
                        .and_then(serde_json::Value::as_str)
                        == Some(atmos_profile))
                    || (held_omits_profile
                        && stored_stream
                            .get("profile")
                            .and_then(serde_json::Value::as_str)
                            == Some(atmos_profile));
                if admits_omission {
                    stored_stream.remove("profile");
                    held_stream.remove("profile");
                }
                break;
            }
        }
    }
}

/// How two normalized probe documents disagree at one field path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeDifferenceKind {
    /// One document carries the field and the other does not.
    Missing,
    /// Both carry a scalar of the same shape with different contents.
    Value,
    /// The two values are different JSON shapes.
    Type,
    /// Two arrays at the same path have different lengths.
    Length,
}

impl ProbeDifferenceKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Value => "value",
            Self::Type => "type",
            Self::Length => "length",
        }
    }
}

/// One normalized field path and how it disagreed. Deliberately carries no
/// value, no pathname and no free-form tag text: this is a diagnosis aid, not
/// a probe dump, and it is written to a log an operator reads.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ProbeDifference {
    pub path: String,
    pub kind: ProbeDifferenceKind,
}

/// The comparison result, with a bounded explanation of a refusal.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ProbeComparison {
    pub same: bool,
    /// Admitted on the media facts rather than on the whole document, because
    /// the two documents were proved to come from different FFprobe builds.
    pub admitted_on_reporter_drift: bool,
    pub differences: Vec<ProbeDifference>,
    /// Collection stopped at the limit; more differences exist.
    pub truncated: bool,
}

impl ProbeComparison {
    /// A single log-safe line: `"/streams/2/profile missing"`.
    pub fn rendered_differences(&self) -> String {
        let mut rendered = self
            .differences
            .iter()
            .map(|difference| format!("{} {}", difference.path, difference.kind.as_str()))
            .collect::<Vec<_>>()
            .join(", ");
        if self.truncated {
            if !rendered.is_empty() {
                rendered.push_str(", ");
            }
            rendered.push_str("…more");
        }
        if rendered.is_empty() {
            // Two documents that are unequal always disagree somewhere, but a
            // caller rendering this into a refusal must never be handed an
            // empty clause if that ever stops being true.
            rendered.push_str("an unnamed field");
        }
        rendered
    }
}

/// At most this many differing paths are collected before the walk stops.
const PROBE_DIFFERENCE_LIMIT: usize = 8;

/// A rendered path longer than this is truncated; no path can grow unbounded
/// from a document an external tool produced.
const PROBE_PATH_MAX_CHARS: usize = 128;

/// FFprobe schema names this server is willing to name in a log. Anything
/// else — a private container tag, a field a future release adds — is
/// collapsed to a category so a log line can never leak library text.
const KNOWN_PROBE_FIELDS: &[&str] = &[
    "attached_pic",
    "avg_frame_rate",
    "bit_rate",
    "bits_per_raw_sample",
    "bits_per_sample",
    "bl_present_flag",
    "blue_x",
    "blue_y",
    "captions",
    "channel_layout",
    "channels",
    "chapters",
    "chroma_location",
    "clean_effects",
    "closed_captions",
    "codec_long_name",
    "codec_name",
    "codec_tag",
    "codec_tag_string",
    "codec_type",
    "coded_height",
    "coded_width",
    "color_primaries",
    "color_range",
    "color_space",
    "color_transfer",
    "comment",
    "default",
    "dependent",
    "descriptions",
    "disposition",
    "display_aspect_ratio",
    "displaymatrix",
    "dmix_mode",
    "dub",
    "duration",
    "duration_ts",
    "dv_bl_signal_compatibility_id",
    "dv_level",
    "dv_md_compression",
    "dv_profile",
    "dv_version_major",
    "dv_version_minor",
    "el_present_flag",
    "end",
    "end_time",
    "extradata_size",
    "field_order",
    "film_grain",
    "filename",
    "forced",
    "format",
    "format_long_name",
    "format_name",
    "green_x",
    "green_y",
    "has_b_frames",
    "hearing_impaired",
    "height",
    "id",
    "index",
    "initial_padding",
    "is_avc",
    "karaoke",
    "level",
    "loro_cmixlev",
    "loro_surmixlev",
    "ltrt_cmixlev",
    "ltrt_surmixlev",
    "lyrics",
    "max_average",
    "max_bit_rate",
    "max_content",
    "max_luminance",
    "metadata",
    "mime_codec_string",
    "min_luminance",
    "multilayer",
    "nal_length_size",
    "nb_frames",
    "nb_programs",
    "nb_read_frames",
    "nb_read_packets",
    "nb_stream_groups",
    "nb_streams",
    "non_diegetic",
    "original",
    "pix_fmt",
    "plurx_probe_reporter",
    "probe_score",
    "profile",
    "programs",
    "r_frame_rate",
    "red_x",
    "red_y",
    "refs",
    "rotation",
    "rpu_present_flag",
    "sample_aspect_ratio",
    "sample_fmt",
    "sample_rate",
    "service_type",
    "side_data_list",
    "side_data_type",
    "size",
    "start",
    "start_pts",
    "start_time",
    "still_image",
    "stream_groups",
    "streams",
    "tags",
    "time_base",
    "timed_thumbnails",
    "view_ids_available",
    "view_pos_available",
    "visual_impaired",
    "white_point_x",
    "white_point_y",
    "width",
];

/// Render one object key for a diagnostic path. A key inside a `tags` object
/// is always collapsed, because container tags carry title text.
fn rendered_probe_field(key: &str, inside_tags: bool) -> &'static str {
    if inside_tags {
        // The language a track declares is a catalog fact rather than title
        // text, and it is the one container tag the comparison reads.
        return if key == "language" {
            "language"
        } else {
            "<field>"
        };
    }
    KNOWN_PROBE_FIELDS
        .iter()
        .copied()
        .find(|known| *known == key)
        .unwrap_or("<unknown-field>")
}

/// The length of the field path at the start of `text`, when `text` starts with
/// a difference as [`ProbeComparison::rendered_differences`] writes it: a path
/// of the comparison's own field names and list positions, then its kind. A
/// caller that withholds pathnames can let it through.
pub fn leading_rendered_probe_path(text: &str) -> Option<usize> {
    let (path, rest) = text.split_once(' ')?;
    let known = path.strip_prefix('/')?.split('/').all(|segment| {
        matches!(segment, "<field>" | "<unknown-field>" | "language")
            || KNOWN_PROBE_FIELDS.contains(&segment)
            || (!segment.is_empty() && segment.bytes().all(|byte| byte.is_ascii_digit()))
    });
    let kind = rest
        .split(|c: char| !c.is_ascii_alphabetic())
        .next()
        .unwrap_or_default();
    let explained = [
        ProbeDifferenceKind::Missing,
        ProbeDifferenceKind::Value,
        ProbeDifferenceKind::Type,
        ProbeDifferenceKind::Length,
    ]
    .iter()
    .any(|known| known.as_str() == kind);
    (known && explained).then_some(path.len())
}

fn rendered_probe_path(segments: &[String]) -> String {
    let mut path = String::new();
    for segment in segments {
        path.push('/');
        path.push_str(segment);
    }
    if path.chars().count() > PROBE_PATH_MAX_CHARS {
        path = path.chars().take(PROBE_PATH_MAX_CHARS).collect();
    }
    if path.is_empty() {
        path.push('/');
    }
    path
}

/// Walk two normalized documents and record where they disagree, stopping at
/// `PROBE_DIFFERENCE_LIMIT`. The inputs are the same normalized copies the
/// admission decision used, so a diagnosis can never contradict the verdict.
fn collect_probe_differences(
    stored: &serde_json::Value,
    held: &serde_json::Value,
    segments: &mut Vec<String>,
    inside_tags: bool,
    differences: &mut Vec<ProbeDifference>,
    truncated: &mut bool,
) {
    if differences.len() >= PROBE_DIFFERENCE_LIMIT {
        *truncated = true;
        return;
    }
    match (stored, held) {
        (serde_json::Value::Object(stored_fields), serde_json::Value::Object(held_fields)) => {
            let mut keys: Vec<&String> = stored_fields.keys().collect();
            for key in held_fields.keys() {
                if !stored_fields.contains_key(key) {
                    keys.push(key);
                }
            }
            for key in keys {
                if differences.len() >= PROBE_DIFFERENCE_LIMIT {
                    *truncated = true;
                    return;
                }
                segments.push(rendered_probe_field(key, inside_tags).to_string());
                match (stored_fields.get(key), held_fields.get(key)) {
                    (Some(stored_value), Some(held_value)) => collect_probe_differences(
                        stored_value,
                        held_value,
                        segments,
                        inside_tags || key == "tags",
                        differences,
                        truncated,
                    ),
                    _ => differences.push(ProbeDifference {
                        path: rendered_probe_path(segments),
                        kind: ProbeDifferenceKind::Missing,
                    }),
                }
                segments.pop();
            }
        }
        (serde_json::Value::Array(stored_items), serde_json::Value::Array(held_items)) => {
            if stored_items.len() != held_items.len() {
                differences.push(ProbeDifference {
                    path: rendered_probe_path(segments),
                    kind: ProbeDifferenceKind::Length,
                });
                return;
            }
            for (at, (stored_item, held_item)) in
                stored_items.iter().zip(held_items.iter()).enumerate()
            {
                if differences.len() >= PROBE_DIFFERENCE_LIMIT {
                    *truncated = true;
                    return;
                }
                segments.push(at.to_string());
                collect_probe_differences(
                    stored_item,
                    held_item,
                    segments,
                    inside_tags,
                    differences,
                    truncated,
                );
                segments.pop();
            }
        }
        _ if stored == held => {}
        _ => differences.push(ProbeDifference {
            path: rendered_probe_path(segments),
            kind: if std::mem::discriminant(stored) == std::mem::discriminant(held) {
                ProbeDifferenceKind::Value
            } else {
                ProbeDifferenceKind::Type
            },
        }),
    }
}

/// Compare a stored scan against a held-source probe and, on a refusal, say
/// which normalized fields disagreed. Admission is unchanged: `same` is the
/// same verdict `probes_describe_same_input` has always returned.
pub fn compare_probe_documents(stored: &str, held: &str) -> Result<ProbeComparison, String> {
    let (stored, held) = normalized_probe_pair(stored, held)?;
    if stored == held {
        return Ok(ProbeComparison {
            same: true,
            admitted_on_reporter_drift: false,
            differences: Vec::new(),
            truncated: false,
        });
    }
    // Two documents from the same FFprobe build describe the same bytes the
    // same way, so everything that moved between them is a fact about the
    // source and the whole document is the right comparison. Different builds
    // do not: they add derived labels, drop container tags, and estimate
    // durations and bitrates to different precision over a file nothing
    // touched. A *proved* difference in reporter — and nothing weaker — buys
    // the narrower comparison, which is the same reasoning each of the
    // field-by-field exceptions above was making one field at a time.
    let reporters_differ = match (
        plurx_core::scan::probe::reporter_of(&stored),
        plurx_core::scan::probe::reporter_of(&held),
    ) {
        (Some(stored), Some(held)) => stored != held,
        // A scan kept from before this server stamped its documents, read by a
        // probe that could name itself. That is a different build by
        // construction: the stamp ships with the build that writes it.
        (None, Some(_)) => true,
        // The held probe could not name itself, so there is no proof of
        // anything. Absence of proof must not be read as proof, or one failed
        // `ffprobe -version` would narrow the gate for a whole library whose
        // documents came from the build running right now.
        _ => false,
    };
    if reporters_differ && stream_lists_are_pairable(&stored, &held) {
        let (stored_facts, held_facts) = source_fact_pair(&stored, &held);
        if stored_facts == held_facts {
            return Ok(ProbeComparison {
                same: true,
                admitted_on_reporter_drift: true,
                differences: Vec::new(),
                truncated: false,
            });
        }
        return Ok(probe_document_differences(&stored_facts, &held_facts));
    }
    Ok(probe_document_differences(&stored, &held))
}

/// Where two documents the comparison refused disagree. The inputs are the
/// same copies the verdict used, so a diagnosis cannot contradict it.
fn probe_document_differences(
    stored: &serde_json::Value,
    held: &serde_json::Value,
) -> ProbeComparison {
    let mut differences = Vec::new();
    let mut truncated = false;
    collect_probe_differences(
        stored,
        held,
        &mut Vec::new(),
        false,
        &mut differences,
        &mut truncated,
    );
    ProbeComparison {
        same: false,
        admitted_on_reporter_drift: false,
        differences,
        truncated,
    }
}

fn normalized_probe_pair(
    stored: &str,
    held: &str,
) -> Result<(serde_json::Value, serde_json::Value), String> {
    let mut stored = normalized_probe_document(stored)?;
    let mut held = normalized_probe_document(held)?;
    // Before the scanner requested -show_chapters, omission meant unmeasured,
    // not an empty chapter list. Compare chapter arrays when both probes
    // measured them, including empty-to-populated changes. A malformed value
    // is never treated as an optional report.
    if stored.get("chapters").is_none() && held.get("chapters").is_some_and(|v| v.is_array()) {
        if let Some(fields) = held.as_object_mut() {
            fields.remove("chapters");
        }
    } else if held.get("chapters").is_none() && stored.get("chapters").is_some_and(|v| v.is_array())
    {
        if let Some(fields) = stored.as_object_mut() {
            fields.remove("chapters");
        }
    }
    ignore_optional_stream_field_omissions(&mut stored, &mut held);
    Ok((stored, held))
}

/// Container facts a stored scan asserts about a source.
const FACT_FORMAT_FIELDS: &[&str] = &["duration", "format_name", "nb_streams", "size"];

/// Per-stream facts the catalog derives from, the recipe reads, or the
/// delivery decision acts on: geometry, cadence, codec identity, the byte
/// layout of the parameter sets, color, and the audio shape.
///
/// This list is a whitelist on purpose, but it is not a judgement about what
/// "matters" — it is the set of fields two FFprobe builds were measured
/// agreeing about over unchanged bytes. Anything left out is left out because
/// it drifts with the reporter (`start_time`, `start_pts`, `bit_rate`,
/// `initial_padding`, `ts_id`, `refs`, `film_grain`, `closed_captions`,
/// `mime_codec_string`, the downmix levels), and every field named here is
/// compared strictly, including when only one document reports it.
const FACT_STREAM_FIELDS: &[&str] = &[
    "avg_frame_rate",
    "bits_per_raw_sample",
    "bits_per_sample",
    "channel_layout",
    "channels",
    "chroma_location",
    "codec_name",
    "codec_tag_string",
    "codec_type",
    "coded_height",
    "coded_width",
    "color_primaries",
    "color_range",
    "color_space",
    "color_transfer",
    "display_aspect_ratio",
    // The HEVC sample-entry decision and the copy path's parameter-set
    // promotion are read out of the STORED document (`plurx_core::transcode::
    // hevc_parameter_set_promotion_required`), so the byte layout of the
    // extradata is a fact about this source, not about who described it.
    "extradata_size",
    "field_order",
    "has_b_frames",
    "height",
    "index",
    "is_avc",
    "level",
    "nal_length_size",
    "pix_fmt",
    "profile",
    "r_frame_rate",
    "sample_aspect_ratio",
    "sample_fmt",
    "sample_rate",
    "time_base",
    "width",
];

/// The dispositions the product reads.
const FACT_DISPOSITION_FIELDS: &[&str] = &[
    "attached_pic",
    "default",
    "forced",
    "hearing_impaired",
    "visual_impaired",
];

/// Container tags are title text, with one exception: the language a track
/// declares is a catalog fact and is compared.
const FACT_TAG_FIELDS: &[&str] = &["language"];

const FACT_CHAPTER_FIELDS: &[&str] = &["end", "end_time", "start", "start_time", "time_base"];

/// FFprobe builds disagree about a container duration by tens of milliseconds
/// over the same bytes — measured at 2511.520 against 2511.477 seconds on one
/// production file. The tolerance is relative so it cannot swallow a quarter
/// of a four-second clip, floored so it survives that drift on a short one and
/// capped so it never grows into a real edit on a long one.
const FACT_DURATION_DRIFT_FRACTION: f64 = 1e-4;

const FACT_DURATION_TOLERANCE_MIN_SECONDS: f64 = 0.05;

const FACT_DURATION_TOLERANCE_MAX_SECONDS: f64 = 1.0;

fn kept_fields(source: Option<&serde_json::Value>, fields: &[&str]) -> serde_json::Value {
    let mut kept = serde_json::Map::new();
    if let Some(present) = source.and_then(serde_json::Value::as_object) {
        for field in fields {
            if let Some(value) = present.get(*field) {
                kept.insert((*field).to_owned(), value.clone());
            }
        }
    }
    serde_json::Value::Object(kept)
}

fn probe_duration_seconds(value: Option<&serde_json::Value>) -> Option<f64> {
    let seconds = match value {
        Some(serde_json::Value::String(text)) => text.parse::<f64>().ok(),
        Some(serde_json::Value::Number(number)) => number.as_f64(),
        _ => None,
    }?;
    seconds.is_finite().then_some(seconds)
}

/// One stream, reduced to the facts above.
///
/// `side_data_list` is carried whole and keyed by type rather than filtered to
/// a known set: a record this projection did not recognize is still a record
/// that changed, and dropping it would admit an HDR10+ source replaced by an
/// HDR10 one. Keying by type also means a reporter that emits the records in a
/// different order does not pair a mastering-display record against a Dolby
/// Vision one.
fn stream_facts(stream: &serde_json::Value) -> serde_json::Value {
    let mut facts = kept_fields(Some(stream), FACT_STREAM_FIELDS);
    let object = facts.as_object_mut().expect("kept fields build an object");
    object.insert(
        "disposition".to_owned(),
        kept_fields(stream.get("disposition"), FACT_DISPOSITION_FIELDS),
    );
    object.insert(
        "tags".to_owned(),
        kept_fields(stream.get("tags"), FACT_TAG_FIELDS),
    );
    let mut side_data = serde_json::Map::new();
    for record in stream
        .get("side_data_list")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let kind = record
            .get("side_data_type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("<unnamed>")
            .to_owned();
        side_data
            .entry(kind)
            .or_insert_with(|| serde_json::Value::Array(Vec::new()))
            .as_array_mut()
            .expect("entry is an array")
            .push(record.clone());
    }
    object.insert(
        "side_data_list".to_owned(),
        serde_json::Value::Object(side_data),
    );
    serde_json::Value::Object(object.clone())
}

/// The media facts one probe document asserts, as this product models them.
fn source_facts(document: &serde_json::Value) -> serde_json::Value {
    let mut facts = serde_json::Map::new();
    facts.insert(
        "format".to_owned(),
        kept_fields(document.get("format"), FACT_FORMAT_FIELDS),
    );
    if let Some(streams) = document
        .get("streams")
        .and_then(serde_json::Value::as_array)
    {
        facts.insert(
            "streams".to_owned(),
            serde_json::Value::Array(streams.iter().map(stream_facts).collect()),
        );
    }
    if let Some(chapters) = document
        .get("chapters")
        .and_then(serde_json::Value::as_array)
    {
        facts.insert(
            "chapters".to_owned(),
            serde_json::Value::Array(
                chapters
                    .iter()
                    .map(|chapter| kept_fields(Some(chapter), FACT_CHAPTER_FIELDS))
                    .collect(),
            ),
        );
    }
    serde_json::Value::Object(facts)
}

/// Held sources this process admitted on their media facts rather than on the
/// whole stored document. Work this server does on weaker evidence than it
/// prefers is work an operator must be able to see without a shell.
static REPORTER_DRIFT_ADMISSIONS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub fn note_reporter_drift_admission() {
    REPORTER_DRIFT_ADMISSIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub fn reporter_drift_admissions() -> u64 {
    REPORTER_DRIFT_ADMISSIONS.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn reporter_drift_prometheus() -> String {
    format!(
        "# HELP plurx_probe_reporter_drift_admissions_total Held sources admitted on their media facts because their stored scan came from a different FFprobe build.\n\
         # TYPE plurx_probe_reporter_drift_admissions_total counter\n\
         plurx_probe_reporter_drift_admissions_total {}\n",
        reporter_drift_admissions()
    )
}

/// Whether the two stream lists can be compared position by position at all.
/// The fact comparison pairs by position, so the pairing itself has to be
/// proved first: the same count, and the same explicit non-negative integer
/// index at every position. Without that proof there is no weaker verdict to
/// fall back to and the whole-document comparison stands.
fn stream_lists_are_pairable(stored: &serde_json::Value, held: &serde_json::Value) -> bool {
    let (Some(stored), Some(held)) = (
        stored.get("streams").and_then(serde_json::Value::as_array),
        held.get("streams").and_then(serde_json::Value::as_array),
    ) else {
        return false;
    };
    if stored.len() != held.len() {
        return false;
    }
    stored.iter().zip(held.iter()).all(|(stored, held)| {
        matches!(
            (
                stored.get("index").and_then(serde_json::Value::as_u64),
                held.get("index").and_then(serde_json::Value::as_u64),
            ),
            (Some(stored), Some(held)) if stored == held
        )
    })
}

/// Both documents' facts, with the one measured tolerance applied.
///
/// Every field named in the projection is otherwise compared strictly,
/// including its absence: these are facts about the source, and a reporter
/// that did not mention one is not evidence that the source lost it. Only
/// fields the projection never names are ignored, and each of those is there
/// because two builds were measured disagreeing about it over unchanged bytes.
fn source_fact_pair(
    stored: &serde_json::Value,
    held: &serde_json::Value,
) -> (serde_json::Value, serde_json::Value) {
    let mut stored = source_facts(stored);
    let mut held = source_facts(held);
    if let (Some(stored_seconds), Some(held_seconds)) = (
        probe_duration_seconds(stored.pointer("/format/duration")),
        probe_duration_seconds(held.pointer("/format/duration")),
    ) {
        let tolerance = (stored_seconds.abs() * FACT_DURATION_DRIFT_FRACTION).clamp(
            FACT_DURATION_TOLERANCE_MIN_SECONDS,
            FACT_DURATION_TOLERANCE_MAX_SECONDS,
        );
        if (stored_seconds - held_seconds).abs() <= tolerance {
            let canonical = serde_json::json!(format!("{stored_seconds:.3}"));
            if let Some(duration) = stored.pointer_mut("/format/duration") {
                *duration = canonical.clone();
            }
            if let Some(duration) = held.pointer_mut("/format/duration") {
                *duration = canonical;
            }
        }
    }
    (stored, held)
}

#[cfg(test)]
mod tests;
