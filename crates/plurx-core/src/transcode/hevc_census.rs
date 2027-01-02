//! Whether a source's in-band HEVC parameter sets agree with its sample entry.
//!
//! Every copied HEVC stream is tagged `hvc1`/`dvh1`, and the copy path has
//! always deleted the in-band VPS/SPS/PPS (NAL types 32-34) on the assumption
//! that the decoder configuration record — the source's `hvcC` — already says
//! everything those units say. For a Blu-ray remux that is true: the in-band
//! sets are byte-for-byte repeats of the record, and deleting them is what
//! fixed the 4K boundary stutter (`docs/streaming/STUTTER-4K.md`).
//!
//! It is false for a chunk-encoded streaming WEB-DL. UNABOMBER (2026) redefines
//! PPS 0 at shot boundaries — 301 transitions between four variants across the
//! film, chroma QP offsets −4/−5, −1/−2, 0/0 against an `hvcC` that says
//! −6/−8 — and repeats the current definition at every keyframe. Deleting the
//! in-band sets leaves every picture decoded against the record's stale PPS,
//! which paints pink and green blotches over the frame while the samples
//! themselves are copied unchanged
//! (`docs/streaming/HEVC-IN-BAND-PARAMETER-SETS.md`).
//!
//! So the copy path needs one fact per source revision: do the in-band sets
//! ever disagree with the record? This module owns that fact — its shape, where
//! it lives, and how it is read. It lives in the file's stored probe JSON under
//! [`PROBE_KEY`], beside the ffprobe facts that already decide the copy argv
//! (`extradata_size` for the empty-`hvcC` promotion), so every node and every
//! copy path reads the same answer from the replicated row with no new column
//! and no new index identity for the files where the answer is "they agree".
//!
//! The measurement itself — a handful of single-keyframe copies spread over
//! the film — runs in the daemon (`plurxd::hevc_census`), because it opens
//! media.
use std::ffi::OsString;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::domain::MediaFile;
use crate::fmp4::{self, FragmentReader, InBandParameterSets, SampledParameterSets, Unit};

use super::CopyVideoProbeSource;

/// The stored probe document's key for the census record.
pub const PROBE_KEY: &str = "plurx_hevc_parameter_sets";

/// Bumped when a stored verdict stops being true. A record from another
/// revision is treated as absent, so the next copy of that file measures it
/// again: every HEVC file in the library, and on a mixed-version cluster each
/// side ignores the other's records. A better reader does not need that
/// ([`READER`]).
pub const REVISION: u32 = 1;

/// Which reader an inconclusive record is about. A verdict is a fact about
/// the source and outlives the reader that reached it; "could not tell" is a
/// fact about the reader, so a newer one tries those files again.
///
/// 1: samples keep the source's own decoder configuration record. Before it
/// (absent, 0) ffmpeg wrote the 23-byte minimum record as an empty `hvcC` and
/// every run over such a source ended inconclusive.
///
/// 2: samples read little past what they ask for. Before it an index run
/// over an ordinary film spent its read ceiling on bytes its own seeks
/// discarded, and ended inconclusive.
pub const READER: u32 = 2;

/// How many index measurements an inconclusive revision gets before index
/// work accepts it as it stands: the same count the analysis queue gives any
/// charged request by default. A revision that five background runs, each
/// on its own index turn, could not read through is not going to be read by
/// a sixth; a new revision starts again from none.
pub const INDEX_ATTEMPTS: u32 = 5;

/// Where in the film the census looks, as fractions of its duration.
///
/// Spread rather than clustered: the files this exists for change their
/// parameter sets at shot boundaries all the way through, and the census only
/// has to catch one disagreement to be right. The opening keyframe is always
/// included because it is the one a short film or an unknown duration still
/// has.
const SAMPLE_FRACTIONS: [f64; 7] = [0.0, 0.1, 0.25, 0.4, 0.55, 0.7, 0.85];

/// What the census concluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Every observed in-band parameter set repeated the sample entry's, or
    /// the samples carried none. Deleting them loses nothing.
    Constant,
    /// At least one observed in-band parameter set redefines what the sample
    /// entry says or, for a type the entry does not configure, what another
    /// sample said. The decoder has to receive them.
    Varying,
    /// A run that finished without seeing all of the film (a sample failed
    /// or the budget ran out) and saw no disagreement in what it did see.
    /// Copies keep the historical decision, exactly as with no record; the
    /// record exists so that a copy start does not measure this revision
    /// again. Background index work measures it again, at most
    /// [`INDEX_ATTEMPTS`] times ([`needs_conclusive_census`]).
    Inconclusive,
}

/// The stored census record for one source revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Census {
    pub revision: u32,
    pub verdict: Verdict,
    /// The source revision measured. A record whose size or mtime no longer
    /// matches the file is stale and reads as absent.
    pub size: i64,
    pub mtime: i64,
    /// Keyframes observed, and how many of them disagreed with the record.
    pub samples: u32,
    pub differing: u32,
    /// For an inconclusive record, how many index measurements of this
    /// revision ended inconclusive. A copy start's record has none. Absent
    /// from the stored JSON when zero, so every conclusive record keeps its
    /// shape.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub index_attempts: u32,
    /// For an inconclusive record, the [`READER`] that could not conclude.
    /// Absent from the stored JSON when zero, like `index_attempts`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub reader: u32,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

impl Census {
    /// Conclude from what the sampled keyframes showed.
    ///
    /// One disagreement is conclusive whether or not every sample finished: a
    /// definition the record does not contain cannot be un-observed. Agreement
    /// is only concluded from a complete run with at least one observation,
    /// because an interrupted census that saw nothing wrong has not shown that
    /// nothing is wrong; that run is [`Verdict::Inconclusive`].
    ///
    /// `observations` are in film order: a copy fills the types its record
    /// lacks from the first fragment that has them, so a later sample is held
    /// against the first one before it that carries the same type.
    pub fn from_observations(
        source: &MediaFile,
        observations: &[SampledParameterSets],
        complete: bool,
    ) -> Census {
        let differing = observations
            .iter()
            .enumerate()
            .filter(|(at, observed)| {
                observed.against_entry == InBandParameterSets::DifferFromSampleEntry
                    || observed.redefines_unconfigured(&observations[..*at])
            })
            .count();
        let verdict = if differing > 0 {
            Verdict::Varying
        } else if complete && !observations.is_empty() {
            Verdict::Constant
        } else {
            Verdict::Inconclusive
        };
        Census {
            revision: REVISION,
            verdict,
            size: source.size,
            mtime: source.mtime,
            samples: u32::try_from(observations.len()).unwrap_or(u32::MAX),
            differing: u32::try_from(differing).unwrap_or(u32::MAX),
            index_attempts: 0,
            reader: if verdict == Verdict::Inconclusive {
                READER
            } else {
                0
            },
        }
    }

    /// This index measurement's record, given the one it is replacing: an
    /// inconclusive result counts one more index attempt at the revision.
    pub fn counted_for_index(mut self, previous: Option<&Census>) -> Census {
        if !self.is_conclusive() {
            self.index_attempts = previous
                .filter(|previous| !previous.is_conclusive())
                .map_or(0, |previous| previous.index_attempts)
                .saturating_add(1);
        }
        self
    }

    /// Whether this record decides the copy recipe rather than standing in
    /// for a measurement that has yet to see the whole film.
    pub fn is_conclusive(&self) -> bool {
        self.verdict != Verdict::Inconclusive
    }

    /// Whether this analyzer still believes the record.
    ///
    /// An older reader's verdict stands; its inconclusive record does not, so
    /// only those files are measured again, not the whole library.
    fn is_current(&self) -> bool {
        self.revision == REVISION && (self.is_conclusive() || self.reader >= READER)
    }

    /// The record as the JSON value stored under [`PROBE_KEY`].
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("a census record always serializes")
    }
}

fn is_hevc(source: &MediaFile) -> bool {
    CopyVideoProbeSource::from(source).is_hevc
}

/// The stored census for exactly this source revision, if there is one.
pub fn stored(source: &MediaFile, probe_json: Option<&str>) -> Option<Census> {
    stored_for(source.into(), probe_json)
}

fn stored_for(source: CopyVideoProbeSource, probe_json: Option<&str>) -> Option<Census> {
    if !source.is_hevc {
        return None;
    }
    let raw = probe_json?;
    // Most probes carry no record; skip parsing a large document for them.
    if !raw.contains(PROBE_KEY) {
        return None;
    }
    let document: serde_json::Value = serde_json::from_str(raw).ok()?;
    let census: Census = serde_json::from_value(document.get(PROBE_KEY)?.clone()).ok()?;
    (census.is_current() && census.size == source.size && census.mtime == source.mtime)
        .then_some(census)
}

/// Whether a copy of this file should measure it before deciding its argv.
///
/// Only HEVC with a stored probe: the record is grafted onto that document,
/// and a file whose probe never succeeded has nothing to graft onto. Any
/// record for this revision answers a copy start, an inconclusive one
/// included, so a start waits on the census at most once per revision.
pub fn needs_census(source: &MediaFile, probe_json: Option<&str>) -> bool {
    is_hevc(source) && probe_json.is_some() && stored(source, probe_json).is_none()
}

/// Whether background index work should measure this file: it has no record
/// for this revision, or an inconclusive one that fewer than
/// [`INDEX_ATTEMPTS`] index runs have tried. Index identities are derived
/// from the recipe, so they wait for that; the retry is index work's own,
/// on its own turns, never a copy start's. Past the count, index work takes
/// the historical recipe, the one every copy of the revision uses.
pub fn needs_conclusive_census(source: &MediaFile, probe_json: Option<&str>) -> bool {
    is_hevc(source)
        && probe_json.is_some()
        && stored(source, probe_json)
            .is_none_or(|census| !census.is_conclusive() && census.index_attempts < INDEX_ATTEMPTS)
}

/// Whether this file's copies must keep their in-band parameter sets.
///
/// False without a current record, which is the copy path's historical
/// behaviour; the daemon measures before it reads this on every copy path.
pub fn in_band_parameter_sets_vary(source: &MediaFile, probe_json: Option<&str>) -> bool {
    in_band_parameter_sets_vary_for(source.into(), probe_json)
}

pub(super) fn in_band_parameter_sets_vary_for(
    source: CopyVideoProbeSource,
    probe_json: Option<&str>,
) -> bool {
    stored_for(source, probe_json).is_some_and(|census| census.verdict == Verdict::Varying)
}

/// Film times, in seconds, at which the census samples one keyframe each.
pub fn sample_points(duration_ms: Option<i64>) -> Vec<f64> {
    let Some(duration_ms) = duration_ms.filter(|duration| *duration > 0) else {
        return vec![0.0];
    };
    let seconds = duration_ms as f64 / 1_000.0;
    let mut points: Vec<f64> = Vec::with_capacity(SAMPLE_FRACTIONS.len());
    for fraction in SAMPLE_FRACTIONS {
        let at = (seconds * fraction * 1_000.0).floor() / 1_000.0;
        if points.last().is_none_or(|last| at > *last) {
            points.push(at);
        }
    }
    points
}

/// The ffmpeg argv that copies the keyframe at or before `at_seconds` into a
/// fragmented MP4 on stdout.
///
/// No bitstream filter, deliberately: the question is what the source's own
/// samples carry. `hev1` for the same reason: it writes the source's decoder
/// configuration record as it is, where `hvc1` rewrites it and turns the
/// 23-byte minimum record into an empty box no reader accepts. `-frames:v 1`
/// bounds the read to one packet, and `V:0` (capital) skips an attached cover
/// picture the way the scan probe does.
pub fn sample_args(path: &Path, at_seconds: f64) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["-hide_banner", "-nostdin", "-v", "error"]
        .into_iter()
        .map(OsString::from)
        .collect();
    if at_seconds > 0.0 {
        args.push("-ss".into());
        args.push(format!("{at_seconds:.3}").into());
    }
    args.push("-i".into());
    args.push(path.as_os_str().to_owned());
    for arg in [
        "-map",
        "0:V:0",
        // The mp4 muxer adds a chapter text track that `-map` does not govern;
        // production copies drop it the same way.
        "-map_chapters",
        "-1",
        "-frames:v",
        "1",
        "-an",
        "-sn",
        "-dn",
        "-c:v",
        "copy",
        "-tag:v",
        "hev1",
        "-f",
        "mp4",
        "-movflags",
        "frag_keyframe+empty_moov+default_base_moof",
        "pipe:1",
    ] {
        args.push(arg.into());
    }
    args
}

/// Read one sample's output and say how its in-band parameter sets compare
/// with the sample entry it was muxed under.
pub fn observe(output: &[u8]) -> Result<SampledParameterSets, String> {
    let mut reader = FragmentReader::new();
    reader.push(output);
    let mut init = None;
    loop {
        match reader.next_unit() {
            Ok(Some(Unit::Init(parsed))) => init = Some(parsed),
            Ok(Some(Unit::Fragment(fragment))) => {
                let Some(init) = init.as_ref() else {
                    return Err("a fragment arrived before the moov".into());
                };
                let Some(video) = init.video() else {
                    return Err("the sample's moov declares no video track".into());
                };
                // Only the fragment carrying the keyframe says anything; a run
                // of some other track is not an observation of "absent".
                if fragment
                    .track(video.id)
                    .is_none_or(|track| track.sample_count() == 0)
                {
                    continue;
                }
                return fmp4::sampled_parameter_sets(init, &fragment)
                    .map_err(|error| error.to_string());
            }
            Ok(Some(Unit::Trailer)) => {}
            Ok(None) => break,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err(if init.is_some() {
        "the sample carried no video fragment".into()
    } else {
        "the sample carried no moov".into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hevc() -> MediaFile {
        MediaFile {
            audio_equivalence: Vec::new(),
            downloaded_subtitles: Vec::new(),
            id: 4190,
            item_id: 1,
            path: std::path::PathBuf::from("/m/film.mkv"),
            size: 10_558_879_147,
            mtime: 1_790_348_718,
            duration_ms: Some(6_006_016),
            container: Some("mkv".into()),
            video_codec: Some("hevc".into()),
            video_codec_tag: None,
            field_order: None,
            video_profile: Some("Main 10".into()),
            width: Some(3840),
            height: Some(2160),
            bit_depth: Some(10),
            hdr: None,
            hdr_format: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            hdr10plus_authored: None,
            bitrate: None,
            audio_streams: vec![],
            subtitle_streams: vec![],
            scanned_at: 0,
            audio_offset_ms: 0,
            probed: true,
            dolby_vision: Default::default(),
        }
    }

    fn seen<const N: usize>(observed: [InBandParameterSets; N]) -> Vec<SampledParameterSets> {
        observed.into_iter().map(Into::into).collect()
    }

    /// A sample whose entry configures nothing and which carries these PPS.
    fn unconfigured(pps: &[&[u8]]) -> SampledParameterSets {
        SampledParameterSets {
            against_entry: InBandParameterSets::Absent,
            unconfigured: pps.iter().map(|nal| nal.to_vec()).collect(),
        }
    }

    /// A source with the 23-byte minimum record has nothing in its sample
    /// entry to disagree with, so its samples are held against each other.
    #[test]
    fn sets_the_record_does_not_configure_are_compared_across_the_film() {
        let file = hevc();
        let (first, second): (&[u8], &[u8]) = (&[0x44, 1, 0xc1], &[0x44, 1, 0xc2]);
        let same = [unconfigured(&[first]), unconfigured(&[first])];
        assert_eq!(
            Census::from_observations(&file, &same, true).verdict,
            Verdict::Constant
        );
        assert_eq!(
            Census::from_observations(&file, &same, false).verdict,
            Verdict::Inconclusive
        );
        // Whichever definition comes first, and even in a partial run.
        for pair in [[first, second], [second, first]] {
            let changed = pair.map(|pps| unconfigured(&[pps]));
            let census = Census::from_observations(&file, &changed, false);
            assert_eq!(census.verdict, Verdict::Varying);
            assert_eq!((census.samples, census.differing), (2, 1));
        }
        // A sample that carries none says nothing against the others.
        let bare = [InBandParameterSets::Absent.into(), unconfigured(&[first])];
        assert_eq!(
            Census::from_observations(&file, &bare, true).verdict,
            Verdict::Constant
        );
        // Each type has its own first carrier: the opening sample has no PPS,
        // and the change is between the two after it.
        let sps: &[u8] = &[0x42, 1, 0xa1];
        let late = [
            unconfigured(&[sps]),
            unconfigured(&[sps, first]),
            unconfigured(&[sps, second]),
        ];
        assert_eq!(
            Census::from_observations(&file, &late, true).verdict,
            Verdict::Varying
        );
        // The first carrier is what a copy promotes: a later sample may
        // repeat part of it, but not add to it.
        let fewer = [unconfigured(&[first, second]), unconfigured(&[first])];
        assert_eq!(
            Census::from_observations(&file, &fewer, true).verdict,
            Verdict::Constant
        );
        let more = [unconfigured(&[first]), unconfigured(&[first, second])];
        assert_eq!(
            Census::from_observations(&file, &more, true).verdict,
            Verdict::Varying
        );
    }

    /// The earlier reader could not read some sources at all. Those are
    /// measured again with a fresh attempt count; a verdict it reached
    /// stands, so the library is not swept.
    #[test]
    fn an_older_readers_verdict_stands_and_its_inconclusive_record_does_not() {
        let file = hevc();
        let mut record = Census::from_observations(&file, &[], false);
        assert_eq!(
            stored(&file, Some(&probe_with(&record))),
            Some(record.clone())
        );
        record.reader = 0;
        assert!(!record.to_json().contains("reader"));
        record.index_attempts = INDEX_ATTEMPTS;
        let probe = probe_with(&record);
        assert_eq!(stored(&file, Some(&probe)), None);
        assert!(needs_census(&file, Some(&probe)));
        assert!(needs_conclusive_census(&file, Some(&probe)));
        for verdict in [Verdict::Constant, Verdict::Varying] {
            record.verdict = verdict;
            record.index_attempts = 0;
            let probe = probe_with(&record);
            assert!(!needs_census(&file, Some(&probe)));
            assert!(!needs_conclusive_census(&file, Some(&probe)));
            assert_eq!(
                in_band_parameter_sets_vary(&file, Some(&probe)),
                verdict == Verdict::Varying
            );
        }
    }

    fn probe_with(census: &Census) -> String {
        format!(
            r#"{{"streams":[{{"codec_type":"video","codec_name":"hevc"}}],"{PROBE_KEY}":{}}}"#,
            census.to_json()
        )
    }

    #[test]
    fn one_disagreement_is_conclusive_but_agreement_needs_a_complete_run() {
        use InBandParameterSets::*;
        let file = hevc();
        let varying = Census::from_observations(
            &file,
            &seen([MatchSampleEntry, DifferFromSampleEntry]),
            false,
        );
        assert_eq!(
            varying.verdict,
            Verdict::Varying,
            "a disagreement is conclusive even from an interrupted run"
        );
        assert_eq!((varying.samples, varying.differing), (2, 1));

        let constant = Census::from_observations(&file, &seen([MatchSampleEntry, Absent]), true);
        assert_eq!(
            constant.verdict,
            Verdict::Constant,
            "a complete run that agreed"
        );

        assert_eq!(
            Census::from_observations(&file, &seen([MatchSampleEntry]), false).verdict,
            Verdict::Inconclusive,
            "an interrupted run that saw nothing wrong has not shown nothing is wrong"
        );
        assert_eq!(
            Census::from_observations(&file, &[], true).verdict,
            Verdict::Inconclusive
        );
    }

    /// An inconclusive record answers a copy start for its revision, decides
    /// nothing about the recipe, and leaves background index work to measure
    /// again; a replaced file is measured afresh by both.
    #[test]
    fn an_inconclusive_record_answers_starts_but_not_the_index() {
        let file = hevc();
        let census =
            Census::from_observations(&file, &seen([InBandParameterSets::MatchSampleEntry]), false);
        let probe = probe_with(&census);
        assert_eq!(stored(&file, Some(&probe)), Some(census.clone()));
        assert!(!needs_census(&file, Some(&probe)));
        assert!(needs_conclusive_census(&file, Some(&probe)));
        assert!(!in_band_parameter_sets_vary(&file, Some(&probe)));

        let mut replaced = file.clone();
        replaced.size += 1;
        assert!(needs_census(&replaced, Some(&probe)));
        assert!(needs_conclusive_census(&replaced, Some(&probe)));

        // Index runs count themselves against the revision and stop at the
        // bound; a conclusive run clears the count.
        let mut record = census.clone();
        for attempt in 1..=INDEX_ATTEMPTS {
            assert!(needs_conclusive_census(&file, Some(&probe_with(&record))));
            record = census.clone().counted_for_index(Some(&record));
            assert_eq!(record.index_attempts, attempt);
        }
        assert!(!needs_conclusive_census(&file, Some(&probe_with(&record))));
        let conclusive = Census::from_observations(
            &file,
            &seen([InBandParameterSets::DifferFromSampleEntry]),
            true,
        )
        .counted_for_index(Some(&record));
        assert_eq!(conclusive.index_attempts, 0);
        assert!(!conclusive.to_json().contains("index_attempts"));
        assert!(!conclusive.to_json().contains("reader"));
    }

    /// A Linux rolling start plans from a probe it has just taken, which has
    /// no census in it. The catalog's record still reaches the copy.
    #[test]
    fn a_copy_planned_from_a_fresh_probe_keeps_the_recorded_verdict() {
        use super::super::CopyVideoOptions;
        let file = hevc();
        let fresh = r#"{"streams":[{"codec_type":"video","codec_name":"hevc"}]}"#;
        let record =
            |observed| probe_with(&Census::from_observations(&file, &seen([observed]), true));
        let varying = record(InBandParameterSets::DifferFromSampleEntry);
        let constant = record(InBandParameterSets::MatchSampleEntry);
        let options = CopyVideoOptions::from_probe(&file, Some(fresh), true, false)
            .with_parameter_set_retention(true);
        assert!(!options.hevc_parameter_sets_vary());

        let recorded = options.with_rolling_census(&file, Some(&varying));
        assert!(recorded.hevc_parameter_sets_vary());
        assert_eq!(options.with_rolling_census(&file, Some(&constant)), options);
        assert_eq!(options.with_rolling_census(&file, None), options);

        // With no record for this revision the start does not wait for one, so
        // the copy is written as if the film varied.
        let mut replaced = file.clone();
        replaced.mtime += 1;
        assert!(options
            .with_rolling_census(&replaced, Some(&constant))
            .hevc_parameter_sets_vary());
        assert!(options
            .with_rolling_census(&file, Some(fresh))
            .hevc_parameter_sets_vary());

        // A run that could not tell keeps the historical decision.
        let inconclusive = probe_with(&Census::from_observations(&file, &[], false));
        assert_eq!(
            options.with_rolling_census(&file, Some(&inconclusive)),
            options
        );
    }

    #[test]
    fn a_record_counts_only_for_the_revision_it_measured() {
        let file = hevc();
        let census = Census::from_observations(
            &file,
            &seen([InBandParameterSets::DifferFromSampleEntry]),
            true,
        );
        let probe = probe_with(&census);
        assert!(in_band_parameter_sets_vary(&file, Some(&probe)));
        assert!(!needs_census(&file, Some(&probe)));

        // A replaced file keeps its row but not its answer.
        let mut replaced = file.clone();
        replaced.mtime += 1;
        assert!(!in_band_parameter_sets_vary(&replaced, Some(&probe)));
        assert!(needs_census(&replaced, Some(&probe)));

        // A record from another analyzer revision is absent, not believed.
        let mut old = census.clone();
        old.revision = REVISION + 1;
        let probe = probe_with(&old);
        assert!(!in_band_parameter_sets_vary(&file, Some(&probe)));
        assert!(needs_census(&file, Some(&probe)));

        // Not HEVC, or no probe to graft onto: nothing to measure.
        let mut h264 = file.clone();
        h264.video_codec = Some("h264".into());
        assert!(!needs_census(&h264, Some("{}")));
        assert!(!needs_census(&file, None));
        assert!(needs_census(&file, Some("{}")));
    }

    #[test]
    fn sample_points_spread_over_the_film_and_fall_back_to_the_opening() {
        assert_eq!(sample_points(None), vec![0.0]);
        assert_eq!(sample_points(Some(0)), vec![0.0]);
        let points = sample_points(Some(6_006_016));
        assert_eq!(points.len(), SAMPLE_FRACTIONS.len());
        assert_eq!(points[0], 0.0);
        assert!(
            points.windows(2).all(|pair| pair[0] < pair[1]),
            "{points:?}"
        );
        assert!(*points.last().expect("points") < 6_006.016);
        // A film too short to separate the fractions does not sample one
        // keyframe twice.
        let short = sample_points(Some(3));
        assert!(short.windows(2).all(|pair| pair[0] < pair[1]), "{short:?}");
    }

    #[test]
    fn retention_moves_every_copy_identity_and_never_reaches_ffmpeg() {
        // The Profile 5 and empty-hvcC branches emit no 32-34 filter, so the
        // bitstream filter alone cannot tell a retaining copy from one whose
        // segmenter still strips. The marker must move the fingerprint on
        // every branch and be gone from what ffmpeg runs.
        use crate::transcode::{copy_video_args, strip_plurx_markers, CopyVideoOptions};
        for hdr in [None, Some("dolby_vision")] {
            for preserve in [false, true] {
                for promote in [false, true] {
                    let mut file = hevc();
                    file.hdr = hdr.map(str::to_owned);
                    let base =
                        CopyVideoOptions::new(true, preserve).with_parameter_set_promotion(promote);
                    let retaining = base.with_parameter_set_retention(true);
                    let before = copy_video_args(&file, base);
                    let after = copy_video_args(&file, retaining);
                    assert_ne!(
                        crate::segplan::argv_fingerprint(&before),
                        crate::segplan::argv_fingerprint(&after),
                        "{hdr:?} preserve={preserve} promote={promote}"
                    );
                    assert!(!strip_plurx_markers(&after)
                        .iter()
                        .any(|arg| arg.starts_with("--plurx-")));
                }
            }
        }
    }

    #[test]
    fn the_sample_argv_copies_one_unfiltered_keyframe() {
        let args: Vec<String> = sample_args(Path::new("/m/film.mkv"), 600.0)
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let joined = args.join(" ");
        assert!(joined.contains("-ss 600.000 -i /m/film.mkv"), "{joined}");
        assert!(
            joined.contains("-map 0:V:0 -map_chapters -1 -frames:v 1"),
            "{joined}"
        );
        assert!(!joined.contains("-bsf"), "{joined}");
        assert!(joined.contains("-tag:v hev1"), "{joined}");
        assert!(!sample_args(Path::new("/m/film.mkv"), 0.0)
            .iter()
            .any(|arg| arg == "-ss"));
    }
}
