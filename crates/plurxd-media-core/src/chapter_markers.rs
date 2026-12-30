//! Chapter markers: the skip regions (intro, credits, next-episode preview)
//! a file's own chapters imply, the timeline annotation identity they are
//! persisted under, and the bounded ffprobe chapter read. Nothing here needs
//! AppState: the HTTP routes (`http::stream`) and the state layer both call it.

use plurx_core::domain::MediaFile;
use serde::Serialize;
use std::path::Path;
#[cfg(any(test, feature = "test-support"))]
use std::path::PathBuf;
use std::process::Stdio;
use tokio::io::AsyncReadExt;

use crate::ffmpeg::ffprobe_bin;

/// A skippable region of the timeline (opening titles, end credits). Derived
/// from a chapter title that names it when the file has one, otherwise inferred
/// for end credits only (`chapter: false`) — from the file's final chapter
/// boundary if it lands in a plausible tail, and from the runtime if not.
#[derive(Serialize, Debug)]
pub struct Marker {
    /// "intro" | "credits".
    pub kind: String,
    /// Button label, e.g. "Skip Intro".
    pub label: String,
    pub start_ms: i64,
    pub end_ms: i64,
    /// Source-timeline coordinates retained for replicated persistence. These
    /// are intentionally not part of the compatibility wire object.
    #[serde(skip)]
    start_ticks: i64,
    #[serde(skip)]
    end_ticks: i64,
    #[serde(skip)]
    timescale: u32,
    /// True when a chapter title named this region; false for either inferred
    /// credits window, boundary-derived or duration-derived (so the UI can
    /// hedge the wording). The wire shape is fixed — three clients decode it.
    pub chapter: bool,
    /// Additive semantic metadata. Optional until every shipped client has
    /// migrated; the five fields above remain the compatibility contract.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detector_version: Option<String>,
}

/// Classify a chapter title as an intro, end-credits, or next-episode-preview
/// marker. Case-insensitive substring match against the conventions used by
/// MakeMKV, anime releases, and hand-authored chapters. Returns the marker kind
/// + button label, or `None`.
///
/// **A trailing preview is not the credits**, and it used to be: `"preview"`
/// and `"next episode"` sat in the credits keyword list, so a chapter titled
/// "Next Episode Preview" produced a `Skip Credits` button over a region that
/// is not the credits. The distinction is not cosmetic — the two regions want
/// opposite treatment. Credits are the same every week and a viewer who skips
/// them is done with the episode; a preview is new footage each time, and a
/// viewer who skips it is going *on*, not finishing. `AnnotationKind::Preview`
/// has existed since the analysis index landed with nothing to produce it; this
/// is what produces it.
/// Whether a lowercased title *opens* with `phrase` as a whole word-run.
///
/// A teaser chapter announces what is coming, so the phrase leads the title:
/// "Next Time", "Next Time On Deadwood", "Next On:". An ordinary tail story
/// chapter puts the identical words at the end, where they are a sign-off and
/// not an announcement — "Until Next Time", "Till Next Time". Plain substring
/// matching cannot tell those apart, and getting it wrong in the *tail* is the
/// expensive direction: `CREDITS_MIN_START_PCT` only rejects a match below 70%
/// of the runtime, so a false preview in the last act is unbounded by position,
/// takes the file's real Skip Credits marker with it, and on the web offers a
/// button that marks the episode watched several minutes early.
///
/// The trailing word boundary is what stops "next week" also accepting "Next
/// Weekend".
fn opens_with_phrase(title: &str, phrase: &str) -> bool {
    title
        .strip_prefix(phrase)
        .is_some_and(|rest| rest.chars().next().is_none_or(|c| !c.is_alphanumeric()))
}

fn classify_chapter(title: &str) -> Option<(&'static str, &'static str)> {
    let t = title.trim().to_lowercase();
    // Exact single-token anime conventions (OP/ED, non-credit variants).
    if matches!(t.as_str(), "op" | "ncop") {
        return Some(("intro", "Skip Intro"));
    }
    if matches!(t.as_str(), "ed" | "nced") {
        return Some(("credits", "Skip Credits"));
    }
    let intro_kw = [
        "intro",
        "opening",
        "cold open",
        "previously on",
        "recap",
        "title sequence",
        "main titles",
    ];
    let credit_kw = ["end credit", "credits", "ending", "outro", "closing"];
    // Anime discs and TV rips label the tail teaser several ways, in two
    // grammatical shapes that need different matching.
    //
    // These name the region outright wherever they appear in the title, so a
    // plain substring is right: "Next Episode Preview", "Preview", "Previews".
    let preview_kw = ["next episode", "preview"];
    // These are ordinary English that only means "a teaser follows" when it
    // *leads* the title. As a suffix the same words are a sign-off on a story
    // chapter — "Until Next Time", "Till Next Time" — and matching those was a
    // shipping defect, not a hypothetical: `CREDITS_MIN_START_PCT` rejects a
    // match below 70% of the runtime and nothing else, so a false preview in
    // the last act deleted the file's real Skip Credits marker and offered a
    // button that finished the episode minutes early. See `opens_with_phrase`.
    //
    // Leading-form matching is also what lets "next on" back in. It was
    // withdrawn for substring-matching "The Next One", which is story; as a
    // prefix it accepts "Next On" and "Next On: Better Call Saul" and rejects
    // that, so the teaser it names stops being labelled credits.
    let preview_lead = ["next time", "next week", "next on", "on the next"];
    // Two words that look like they belong are absent, for opposite reasons.
    // "Trailer" is a judgement call: on a disc rip it is usually the
    // bonus-features reel, and although the position bound would catch a
    // front-of-disc one, a *tail* extras reel on a single-title rip would slip
    // through and skip a viewer into supplements. That judgement is admittedly
    // half-kept — "Previews", the same reel's North American label, does match
    // `preview` and is left matching, because the alternative is losing the
    // spelling most next-episode teasers actually use. "Coming up" is absent
    // because unscripted television uses it for the act-break tease before an
    // ad, which is a mid-programme label the position bound cannot always
    // reject on a short episode.
    // "Opening Credits" is the front titles, not the tail — intro wins.
    let is_opening_titles = t.contains("opening") && t.contains("credits");
    if is_opening_titles || (intro_kw.iter().any(|k| t.contains(k)) && !t.contains("credit")) {
        return Some(("intro", "Skip Intro"));
    }
    // Credits win a title that names both, because such a chapter *starts* in
    // the credits: the viewer sees those first, so that is the honest button,
    // and pressing it skips the whole span either way.
    if credit_kw.iter().any(|k| t.contains(k)) {
        return Some(("credits", "Skip Credits"));
    }
    if preview_kw.iter().any(|k| t.contains(k))
        || preview_lead.iter().any(|k| opens_with_phrase(&t, k))
    {
        return Some(("preview", "Skip Preview"));
    }
    None
}

/// How long the end credits plausibly run on a file of this length.
///
/// 2.5% of runtime: ~33s on a 22-minute episode, ~68s on a 45-minute one, ~82s
/// on a 55-minute hour, and the three-minute ceiling only from feature length
/// (two hours) up. The floor catches shorts.
///
/// The predecessor was `(dur / 12).clamp(45s, 150s)`, whose ceiling bound for
/// every runtime at or above 30 minutes — a 50-minute episode and a 3-hour film
/// were handed the identical 2m30s window. TV end credits run 20–60s, so that
/// put "Skip Credits" on screen a minute and a half into the last act.
///
/// Erring late is the deliberate choice in both the proportion and the ceiling.
/// A window that opens late merely shortens a button the viewer was going to
/// press anyway; one that opens early interrupts the show, and there is no
/// content analysis here (`docs/ARCHITECTURE.md` §6) to tell us which it did.
fn plausible_credits_tail_ms(duration_ms: i64) -> i64 {
    (duration_ms / 40).clamp(20_000, 180_000)
}

/// Where a title-classified marker is allowed to sit, as a percentage of the
/// timeline. `intro_kw`/`credit_kw` are deliberately broad substrings, so a
/// mid-file chapter called "Closing Time" or "The Ending" classifies as
/// credits. Markers are sorted by start and every client takes the *first*
/// marker containing the playhead, so an unbounded spurious match does not
/// merely coexist with the real one — it replaces it. These bounds sit far
/// outside where real intros and credits fall (an anime ED lands past 80%, a
/// film's credits past 90%), so they only ever catch the pathological case.
const INTRO_MAX_START_PCT: i64 = 50;
const CREDITS_MIN_START_PCT: i64 = 70;

/// One chapter of the probed file, kept whether or not its title classified.
/// An unclassified span still carries the boundary that places the credits.
#[derive(Clone, Copy)]
struct ChapterSpan {
    start_ms: i64,
    end_ms: i64,
    start_ticks: i64,
    end_ticks: i64,
    timescale: u32,
    /// The `(kind, label)` its title named, if any.
    class: Option<(&'static str, &'static str)>,
}

fn integer_field(value: &serde_json::Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str()?.parse::<i64>().ok())
}

fn ticks_to_ms_checked(ticks: i64, timescale: u32) -> Option<i64> {
    if ticks < 0 || timescale == 0 {
        return None;
    }
    i64::try_from(i128::from(ticks) * 1_000 / i128::from(timescale)).ok()
}

fn ms_to_ticks_checked(milliseconds: i64, timescale: u32) -> Option<i64> {
    if milliseconds < 0 || timescale == 0 {
        return None;
    }
    i64::try_from(i128::from(milliseconds) * i128::from(timescale) / 1_000).ok()
}

fn common_timebase(left: u32, right: u32) -> Option<u32> {
    fn gcd(mut left: u32, mut right: u32) -> u32 {
        while right != 0 {
            (left, right) = (right, left % right);
        }
        left
    }

    left.checked_div(gcd(left, right))?.checked_mul(right)
}

fn chapter_span(chapter: &serde_json::Value) -> Option<ChapterSpan> {
    let exact = (|| {
        let time_base = chapter.get("time_base")?.as_str()?;
        let (numerator, denominator) = time_base.split_once('/')?;
        let numerator = numerator.parse::<i64>().ok()?;
        let denominator = denominator.parse::<u32>().ok()?;
        if numerator <= 0 || denominator == 0 {
            return None;
        }
        let start_ticks = integer_field(chapter.get("start")?)?.checked_mul(numerator)?;
        let end_ticks = integer_field(chapter.get("end")?)?.checked_mul(numerator)?;
        let start_ms = ticks_to_ms_checked(start_ticks, denominator)?;
        let end_ms = ticks_to_ms_checked(end_ticks, denominator)?;
        (end_ticks > start_ticks && end_ms > start_ms).then_some(ChapterSpan {
            start_ms,
            end_ms,
            start_ticks,
            end_ticks,
            timescale: denominator,
            class: None,
        })
    })();
    if exact.is_some() {
        return exact;
    }

    let seconds_ms = |key: &str| -> Option<i64> {
        let value = chapter.get(key)?;
        let seconds = value
            .as_f64()
            .or_else(|| value.as_str()?.parse::<f64>().ok())?;
        if !seconds.is_finite() || seconds < 0.0 {
            return None;
        }
        let milliseconds = seconds * 1_000.0;
        if !milliseconds.is_finite() || milliseconds > i64::MAX as f64 {
            return None;
        }
        Some(milliseconds as i64)
    };
    let start_ms = seconds_ms("start_time")?;
    let end_ms = seconds_ms("end_time")?;
    (end_ms > start_ms).then_some(ChapterSpan {
        start_ms,
        end_ms,
        start_ticks: start_ms,
        end_ticks: end_ms,
        timescale: 1_000,
        class: None,
    })
}

/// Turn an ffprobe `chapters` array into skippable intro/credits markers.
/// Pure, so the classification and the bounds checks are testable without a
/// file or a subprocess.
/// How far past the declared runtime a chapter's end may land and still be
/// treated as rounding rather than as broken metadata.
///
/// MKV chapter atoms and `format.duration` are computed from different places
/// and disagree by a millisecond or two routinely; five seconds also covers a
/// trailing black frame or a padded final atom.
const CHAPTER_END_SLACK_MS: i64 = 5_000;

/// Where the run of teaser chapters that *ends the file* begins, if there is
/// one.
///
/// A preview earns its kind on position and on structure, not on its title
/// alone. `CREDITS_MIN_START_PCT` rejects a keyword match below 70% of the
/// runtime and imposes nothing above it, so the last act is exactly where a
/// false positive is unbounded — and a false positive there is not a spare
/// button. It deletes the file's real Skip Credits marker (the preview bounds
/// the inferred credits, and with no chapter boundary before it there is
/// nothing to infer from) and on the web it offers a button that reports the
/// episode watched, irreversibly and pushed to Trakt, minutes early.
///
/// So the teaser has to be the last thing there is. A mid-tail match — a
/// keyword hit followed by more story — is refused however well positioned.
///
/// It is a *run* and not a single span because some rips mark the teaser and
/// its title card separately, and both halves belong to the same teaser: the
/// credits must stop at the first of them, not partway through.
///
/// Slack, not equality, on each link: the last chapter may overrun
/// `format.duration`, and consecutive chapters may leave a black-frame gap.
fn trailing_teaser_start(spans: &[ChapterSpan], timeline_ms: i64) -> Option<i64> {
    let mut reach = timeline_ms;
    let mut first = None;
    for span in spans.iter().rev() {
        let is_preview = span.class.map(|c| c.0) == Some("preview");
        let ends_the_run = span.end_ms + CHAPTER_END_SLACK_MS >= reach;
        let in_credits_window = i128::from(span.start_ms) * 100
            >= i128::from(timeline_ms) * i128::from(CREDITS_MIN_START_PCT);
        if !(is_preview && ends_the_run && in_credits_window) {
            break;
        }
        reach = span.start_ms;
        first = Some(span.start_ms);
    }
    first
}

pub fn markers_from_chapters(
    chapters: &[serde_json::Value],
    duration_ms: Option<i64>,
) -> Vec<Marker> {
    // Every chapter with a sane span, classified or not. The unclassified ones
    // are not noise: the last boundary among them is the only positional
    // evidence a chaptered file offers when no title says "credits".
    let mut spans: Vec<ChapterSpan> = Vec::new();
    for ch in chapters {
        let title = ch
            .get("tags")
            .and_then(|t| t.get("title"))
            .and_then(|t| t.as_str())
            .unwrap_or("");
        if let Some(mut span) = chapter_span(ch) {
            span.class = classify_chapter(title);
            spans.push(span);
        }
    }
    spans.sort_by_key(|s| s.start_ms);

    // The runtime is the yardstick for every bound below. A file probed without
    // one still has the chapters' own extent, which is close enough to place a
    // marker as a fraction. With neither there is nothing to place and nothing
    // to guess from.
    let Some(timeline_ms) = duration_ms
        .filter(|duration_ms| *duration_ms > 0)
        .or_else(|| spans.iter().map(|s| s.end_ms).max())
    else {
        return Vec::new();
    };

    let teaser_start = trailing_teaser_start(&spans, timeline_ms);

    let mut out = Vec::new();
    for &ChapterSpan {
        start_ms,
        end_ms,
        start_ticks,
        end_ticks,
        timescale,
        class,
    } in &spans
    {
        let Some((kind, label)) = class else { continue };
        // A preview must additionally belong to the run of teaser chapters
        // that ends the file. Position alone is not enough for this kind: the
        // credits bound rejects a match below 70% and nothing above it, and a
        // false preview in the tail is the expensive failure — it takes the
        // real Skip Credits marker with it and, on the web, offers a button
        // that marks the episode watched. See `trailing_teaser_start`.
        if kind == "preview" && !matches!(teaser_start, Some(first) if start_ms >= first) {
            continue;
        }
        // Every tail kind shares the credits bound. Written as "not intro"
        // rather than "is credits" so a kind added later inherits the tail
        // rule instead of silently getting the intro one.
        let in_bounds = if kind == "intro" {
            i128::from(start_ms) * 100 <= i128::from(timeline_ms) * i128::from(INTRO_MAX_START_PCT)
        } else {
            i128::from(start_ms) * 100
                >= i128::from(timeline_ms) * i128::from(CREDITS_MIN_START_PCT)
        };
        if !in_bounds {
            continue;
        }
        // A trailing chapter whose end overruns the declared runtime by a hair
        // is an ordinary MKV/ffprobe artefact — the chapter atom and
        // `format.duration` are computed from different places — not broken
        // metadata. Dropping the marker for it costs the viewer the button
        // entirely, and silently demotes an authored credits chapter to the
        // proportional estimate below, which is a worse marker wearing an
        // "Estimated" badge. Clamp the end to the timeline instead, and drop
        // only an overrun too large to be rounding.
        let (end_ms, end_ticks) = if end_ms > timeline_ms {
            match ms_to_ticks_checked(timeline_ms, timescale) {
                Some(clamped)
                    if end_ms - timeline_ms <= CHAPTER_END_SLACK_MS && clamped > start_ticks =>
                {
                    (timeline_ms, clamped)
                }
                _ => continue,
            }
        } else {
            (end_ms, end_ticks)
        };
        out.push(Marker {
            kind: kind.to_owned(),
            label: label.to_owned(),
            start_ms,
            end_ms,
            start_ticks,
            end_ticks,
            timescale,
            chapter: true,
            provenance: None,
            confidence: None,
            generation: None,
            detector_version: None,
        });
    }

    // No chapter title said "credits" — either because the file has no chapters
    // at all, or because it has them and none is the credits. Both used to take
    // the same blind duration guess, throwing away real boundaries in the
    // chaptered case. Both are inferences, so both stay `chapter:false` and the
    // UI keeps hedging; only the chaptered one gets an exact start.
    let has_credits = out.iter().any(|m| m.kind == "credits");
    if !has_credits {
        if let Some(dur) = duration_ms.filter(|d| *d > 5 * 60_000) {
            // A labelled preview ends the credits; it does not start them.
            //
            // This is the whole reason splitting the two kinds is more than a
            // relabelling. A file whose only tail chapter is "Next Episode
            // Preview" used to satisfy `has_credits` and stop here. Now it does
            // not, and the guess below would otherwise do two wrong things at
            // once: take that preview's own boundary as the exact start of the
            // credits, and run the span to the end of the file — labelling the
            // preview as credits, which is what this change exists to stop.
            //
            // So the credits are inferred over what is left: up to where the
            // preview begins, from the last boundary before it.
            //
            // The same run the emit loop used, and deliberately the same value:
            // one rule decides both which spans become Skip Preview buttons and
            // where the credits stop, so the two can never disagree about what
            // the teaser is. Read off `spans` rather than the emitted markers —
            // a chapter whose end overruns the runtime past the clamp is
            // dropped from `out`, and forgetting it here would not merely lose
            // the Skip Preview button, it would revert `credits_end` to the end
            // of the file and offer the estimate over next week's footage,
            // which is the exact bug this change exists to stop. Only the
            // span's *start* is used, and an overrunning end says nothing about
            // that.
            let preview_start = teaser_start;
            let credits_end = preview_start.unwrap_or(dur);
            let tail = plausible_credits_tail_ms(dur);
            // A final chapter boundary that lands inside a plausible tail is
            // almost certainly where the credits begin, and it is exact where
            // the proportion is not. "Plausible" is that same tail doubled, so
            // an unusually generous credits chapter still qualifies while a
            // last *story* chapter — minutes of runtime, not seconds — does
            // not, and falls back to the estimate rather than opening the
            // button early. The 15s floor keeps a post-credits stinger from
            // becoming the button.
            let boundary = if preview_start.is_some() {
                // Walk back past the preview's own boundary to the one before
                // it: the preview's start is `credits_end`, not a candidate.
                spans
                    .iter()
                    .rev()
                    .find(|span| span.start_ms < credits_end)
                    .copied()
            } else {
                // No preview, so this is unchanged from before this slice.
                // Walking back here would be a silent behaviour change on
                // every ordinary file: a container whose chapters overrun its
                // declared duration used to fall through to the estimate, and
                // a walk-back would newly accept an earlier boundary as exact.
                spans
                    .last()
                    .copied()
                    .filter(|span| span.start_ms <= credits_end)
            }
            .filter(|span| (15_000..=tail * 2).contains(&(credits_end - span.start_ms)));
            let exact_boundary = boundary.and_then(|span| {
                let timescale = common_timebase(span.timescale, 1_000)?;
                let start_ticks = span
                    .start_ticks
                    .checked_mul(i64::from(timescale / span.timescale))?;
                let end_ticks = ms_to_ticks_checked(credits_end, timescale)?;
                (end_ticks > start_ticks).then_some((
                    span.start_ms,
                    start_ticks,
                    end_ticks,
                    timescale,
                ))
            });
            // Without a chapter boundary to anchor on, the start is a
            // proportion of runtime. That is defensible when the credits run to
            // the end of the file — the estimate is bounded by the end, and the
            // worst case is a button that opens slightly early over credits
            // that are really there.
            //
            // It is not defensible when a labelled preview bounds them. The
            // muxer named the preview and did not name the credits, so there is
            // no evidence they are the length this estimate assumes;
            // `credits_end - tail` then lands inside *story*, and an invented
            // "Skip Credits" there seeks a viewer out of the episode. Saying
            // nothing is right.
            //
            // The earlier form of this guard tested the computed start against
            // `credits_end` and could never fire: a preview clears
            // CREDITS_MIN_START_PCT of the runtime, `tail` is at most a
            // fortieth of it or 180s, and the exact branch already filters
            // `start_ms < credits_end`. Every file with a labelled preview and
            // no labelled credits got the invented marker the comment said it
            // was preventing.
            let inferred = match exact_boundary {
                Some(exact) => Some(exact),
                None if preview_start.is_none() => {
                    Some((credits_end - tail, credits_end - tail, credits_end, 1_000))
                }
                None => None,
            };
            let Some((start_ms, start_ticks, end_ticks, timescale)) = inferred else {
                out.sort_by_key(|m| m.start_ms);
                return out;
            };
            out.push(Marker {
                kind: "credits".to_owned(),
                label: "Skip Credits".to_owned(),
                start_ms,
                end_ms: credits_end,
                start_ticks,
                end_ticks,
                timescale,
                chapter: false,
                provenance: None,
                confidence: None,
                generation: None,
                detector_version: None,
            });
        }
    }

    out.sort_by_key(|m| m.start_ms);
    out
}

/// The file's skippable regions, from the chapters captured at scan time.
///
/// This used to run its own `ffprobe -show_chapters` on every single `/decision`
/// — i.e. on every press of Play, against a file that is usually on a NAS, for
/// a fact that only changes when the file does. On a cold attribute cache that
/// is seconds of dead time at the front of the click-to-first-frame path.
///
/// Chapters now come from the scan probe. A file probed before that landed has
/// no `chapters` key at all (a chapterless file has an empty array, which is a
/// different and perfectly good answer), so those get the old live probe
/// exactly once and the result is written back — the next play reads it like
/// any other. A file whose probe never succeeded has no document to graft
/// onto and simply keeps probing live; it has larger problems, and the
/// reanalyze button is the fix for them.
///
/// **It is deliberately NOT bumped for the 2026-08-31 preview split**, and the
/// reason is the one thing about this constant that is easy to get wrong twice
/// — as this branch did, in both directions, before checking.
///
/// It is not a label. `annotation_source_identity` hashes it into the
/// `argv_fingerprint`, and both store backends select the set with
/// `WHERE … AND argv_fingerprint = ?`. So bumping it does not mark old sets
/// stale; it makes them **invisible**. Three consequences follow, and only the
/// first is the intended one:
///
/// 1. every automatic set re-derives on next play and is overwritten, because
///    the `ON CONFLICT … WHERE … argv_fingerprint <> ?` clause now fires;
/// 2. **every manual override is orphaned.** `set_manual_timeline_annotation`
///    keys on this same identity (`http/analysis.rs`), so a viewer's own
///    correction stops being found — silently, with the row still in the
///    table and nothing in the UI to say it was dropped;
/// 3. a queued job still carrying the old version is refused terminally as
///    `pipeline_version_unavailable` rather than producing old output on a new
///    node (`state.rs`).
///
/// Trading (2) for (1) is a bad trade. A stale automatic marker is wrong and
/// visibly wrong and one `POST /api/v1/files/{file}/analysis` fixes it; a
/// silently discarded manual correction is the viewer's own work, and they
/// have no way to tell it happened. So files analysed before this deploy keep
/// their old markers — with a trailing preview still labelled credits — until
/// re-analysed through that endpoint, which is the documented remedy and the
/// only one that respects the manual-wins invariant #700 established.
///
/// Bump it when the *identity* of the analysis genuinely changes and orphaning
/// overrides is the point. A classifier correction is not that.
pub const CHAPTER_ANNOTATION_VERSION: &str = "chapter-classifier-v1";

pub fn annotation_source_identity(file: &MediaFile) -> plurx_core::segplan::SourceIdentity {
    plurx_core::segplan::SourceIdentity::new(
        u64::try_from(file.size).unwrap_or_default(),
        file.mtime,
        plurx_core::segplan::argv_fingerprint(&[
            "timeline-annotations".to_owned(),
            CHAPTER_ANNOTATION_VERSION.to_owned(),
        ]),
    )
}

pub fn annotation_set_from_markers(
    source_identity: plurx_core::segplan::SourceIdentity,
    markers: &[Marker],
) -> plurx_core::segplan::TimelineAnnotationSet {
    use plurx_core::segplan::{
        AnnotationKind, AnnotationProvenance, TimelineAnnotation, TimelineAnnotationSet,
    };

    TimelineAnnotationSet {
        source_identity,
        generation_id: uuid::Uuid::new_v4().to_string(),
        version: 1,
        annotations: markers
            .iter()
            .filter_map(|marker| {
                let kind = match marker.kind.as_str() {
                    "intro" => AnnotationKind::Intro,
                    "recap" => AnnotationKind::Recap,
                    "credits" => AnnotationKind::Credits,
                    "preview" => AnnotationKind::Preview,
                    _ => return None,
                };
                let provenance = if marker.chapter {
                    AnnotationProvenance::Authored
                } else {
                    AnnotationProvenance::Estimated
                };
                Some(TimelineAnnotation {
                    kind,
                    start_ticks: marker.start_ticks,
                    end_ticks: marker.end_ticks,
                    timescale: marker.timescale,
                    start_ms: marker.start_ms,
                    end_ms: marker.end_ms,
                    provenance,
                    confidence_millis: if marker.chapter { 1_000 } else { 250 },
                    detector_version: CHAPTER_ANNOTATION_VERSION.to_owned(),
                    manual_override_revision: None,
                })
            })
            .collect(),
    }
}

pub fn markers_from_annotation_set(set: plurx_core::segplan::TimelineAnnotationSet) -> Vec<Marker> {
    use plurx_core::segplan::AnnotationProvenance;

    let generation = set.generation_id;
    set.annotations
        .into_iter()
        .map(|annotation| Marker {
            kind: annotation.kind.as_str().to_owned(),
            label: annotation.kind.label().to_owned(),
            start_ms: annotation.start_ms,
            end_ms: annotation.end_ms,
            start_ticks: annotation.start_ticks,
            end_ticks: annotation.end_ticks,
            timescale: annotation.timescale,
            // `chapter` is the compatibility exactness bit for clients that
            // predate provenance. A manual correction is just as exact as an
            // authored chapter and must not be mislabeled as an estimate.
            chapter: matches!(
                annotation.provenance,
                AnnotationProvenance::Authored | AnnotationProvenance::Manual
            ),
            provenance: Some(annotation.provenance.as_str().to_owned()),
            confidence: Some(annotation.confidence_millis),
            generation: Some(generation.clone()),
            detector_version: Some(annotation.detector_version),
        })
        .collect()
}

#[cfg(any(test, feature = "test-support"))]
struct ChapterProbeFixture {
    pause: std::sync::Arc<tokio::sync::Barrier>,
    timeout: Option<std::time::Duration>,
}

#[cfg(any(test, feature = "test-support"))]
fn chapter_probe_fixtures(
) -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, ChapterProbeFixture>> {
    static FIXTURES: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<PathBuf, ChapterProbeFixture>>,
    > = std::sync::OnceLock::new();
    FIXTURES.get_or_init(Default::default)
}

/// Pause one background chapter probe by its unique fixture path.
#[cfg(any(test, feature = "test-support"))]
pub fn pause_next_chapter_probe_for_test(
    path: &Path,
    timeout: Option<std::time::Duration>,
) -> std::sync::Arc<tokio::sync::Barrier> {
    let pause = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    chapter_probe_fixtures()
        .lock()
        .expect("chapter probe fixture registry")
        .insert(
            path.to_owned(),
            ChapterProbeFixture {
                pause: std::sync::Arc::clone(&pause),
                timeout,
            },
        );
    pause
}

/// Base sets at this version are published only after a successful chapter
/// read. The source identity stays unchanged so that manual edits still apply.
pub const CHAPTER_EVIDENCE_VERSION: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChapterProbeFailure {
    Failed,
    Timeout,
    Cancelled,
}

const MAX_CHAPTER_PROBE_BYTES: usize = 256 * 1_024;
const MAX_PROBED_CHAPTERS: usize = 256;

#[cfg(test)]
pub(crate) fn bounded_stored_chapters(
    raw: &str,
) -> Result<Option<Vec<serde_json::Value>>, ChapterProbeFailure> {
    let probe: serde_json::Value =
        serde_json::from_str(raw).map_err(|_| ChapterProbeFailure::Failed)?;
    let Some(chapters) = probe.get("chapters").and_then(|value| value.as_array()) else {
        return Ok(None);
    };
    if chapters.len() > MAX_PROBED_CHAPTERS
        || serde_json::to_vec(chapters)
            .map_err(|_| ChapterProbeFailure::Failed)?
            .len()
            > MAX_CHAPTER_PROBE_BYTES
    {
        return Err(ChapterProbeFailure::Failed);
    }
    Ok(Some(chapters.clone()))
}

pub fn bounded_chapter_array(raw: &str) -> Result<Vec<serde_json::Value>, ChapterProbeFailure> {
    if raw.len() > MAX_CHAPTER_PROBE_BYTES {
        return Err(ChapterProbeFailure::Failed);
    }
    let chapters: Vec<serde_json::Value> =
        serde_json::from_str(raw).map_err(|_| ChapterProbeFailure::Failed)?;
    if chapters.len() > MAX_PROBED_CHAPTERS {
        return Err(ChapterProbeFailure::Failed);
    }
    Ok(chapters)
}

pub async fn probe_chapters_until(
    source: &std::fs::File,
    cancel: &tokio_util::sync::CancellationToken,
    timeout: std::time::Duration,
) -> Result<Vec<serde_json::Value>, ChapterProbeFailure> {
    probe_chapters(
        source,
        cancel,
        timeout,
        #[cfg(any(test, feature = "test-support"))]
        None,
    )
    .await
}

#[cfg(any(test, feature = "test-support"))]
pub async fn probe_chapters_with_fixture_until(
    path: &Path,
    source: &std::fs::File,
    cancel: &tokio_util::sync::CancellationToken,
    timeout: std::time::Duration,
) -> Result<Vec<serde_json::Value>, ChapterProbeFailure> {
    let fixture = chapter_probe_fixtures()
        .lock()
        .expect("chapter probe fixture registry")
        .remove(path);
    probe_chapters(source, cancel, timeout, fixture).await
}

async fn probe_chapters(
    source: &std::fs::File,
    cancel: &tokio_util::sync::CancellationToken,
    timeout: std::time::Duration,
    #[cfg(any(test, feature = "test-support"))] fixture: Option<ChapterProbeFixture>,
) -> Result<Vec<serde_json::Value>, ChapterProbeFailure> {
    #[cfg(any(test, feature = "test-support"))]
    let timeout = fixture
        .as_ref()
        .and_then(|fixture| fixture.timeout)
        .unwrap_or(timeout);
    let deadline = tokio::time::Instant::now() + timeout;
    #[cfg(any(test, feature = "test-support"))]
    if let Some(fixture) = fixture {
        tokio::select! {
            () = async {
                fixture.pause.wait().await;
                fixture.pause.wait().await;
            } => {},
            () = cancel.cancelled() => return Err(ChapterProbeFailure::Cancelled),
            () = tokio::time::sleep_until(deadline) => return Err(ChapterProbeFailure::Timeout),
        }
    }

    #[cfg(windows)]
    let input =
        crate::ffmpeg::windows_source_path(source).map_err(|_| ChapterProbeFailure::Failed)?;
    #[cfg(unix)]
    let input = Path::new("/dev/fd/3");
    let mut command = tokio::process::Command::new(ffprobe_bin());
    #[cfg(unix)]
    crate::ffmpeg::inherit_file_descriptors(&mut command, &[(source, 3)]);
    command
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_chapters",
            "-i",
        ])
        .arg(input.as_os_str())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    crate::ffmpeg::verify_windows_source_path(source, &input)
        .map_err(|_| ChapterProbeFailure::Failed)?;
    let (mut child, _child_job) = crate::process_control::spawn_job_owned(
        &mut command,
        crate::process_control::ChildWork::realtime("chapter list probe"),
    )
    .map_err(|_| ChapterProbeFailure::Failed)?;
    let stdout = child.stdout.take().ok_or(ChapterProbeFailure::Failed)?;
    let mut bytes = Vec::new();
    let read_result = tokio::select! {
        read = async {
            stdout.take((MAX_CHAPTER_PROBE_BYTES + 1) as u64)
                .read_to_end(&mut bytes).await.map_err(|_| ChapterProbeFailure::Failed)?;
            if bytes.len() > MAX_CHAPTER_PROBE_BYTES {
                return Err(ChapterProbeFailure::Failed);
            }
            let status = child.wait().await.map_err(|_| ChapterProbeFailure::Failed)?;
            if !status.success() {
                return Err(ChapterProbeFailure::Failed);
            }
            Ok(())
        } => read,
        () = cancel.cancelled() => Err(ChapterProbeFailure::Cancelled),
        () = tokio::time::sleep_until(deadline) => Err(ChapterProbeFailure::Timeout),
    };
    if let Err(failure) = read_result {
        let _ = child.kill().await;
        let _ = child.wait().await;
        return Err(failure);
    }
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| ChapterProbeFailure::Failed)?;
    let chapters = value
        .get("chapters")
        .and_then(|chapters| chapters.as_array())
        .cloned()
        .ok_or(ChapterProbeFailure::Failed)?;
    if chapters.len() > MAX_PROBED_CHAPTERS {
        return Err(ChapterProbeFailure::Failed);
    }
    Ok(chapters)
}

#[cfg(test)]
pub(crate) mod tests;
