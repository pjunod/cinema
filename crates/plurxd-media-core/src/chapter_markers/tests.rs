use super::*;

#[test]
fn chapter_classification() {
    assert_eq!(classify_chapter("Intro").map(|m| m.0), Some("intro"));
    assert_eq!(classify_chapter("Opening").map(|m| m.0), Some("intro"));
    assert_eq!(classify_chapter("OP").map(|m| m.0), Some("intro"));
    assert_eq!(
        classify_chapter("Previously On").map(|m| m.0),
        Some("intro")
    );
    assert_eq!(
        classify_chapter("End Credits").map(|m| m.0),
        Some("credits")
    );
    assert_eq!(classify_chapter("Ending").map(|m| m.0), Some("credits"));
    assert_eq!(classify_chapter("ED").map(|m| m.0), Some("credits"));
    // "Opening Credits" is the intro, not the end credits.
    assert_eq!(
        classify_chapter("Opening Credits").map(|m| m.0),
        Some("intro")
    );
    // Ordinary content chapters are not markers.
    assert_eq!(classify_chapter("Chapter 1"), None);
    assert_eq!(classify_chapter("The Heist"), None);
}

/// A trailing preview is its own kind, and used to be the credits.
///
/// Both regions sit in the tail, so the old single keyword list collapsed
/// them and put a `Skip Credits` button over new footage. They want
/// opposite treatment: credits are identical every week and skipping them
/// means the viewer is done, while a preview is different each time and a
/// viewer skipping it is going on to the next episode.
#[test]
fn a_trailing_preview_is_not_the_credits() {
    for title in [
        "Next Episode Preview",
        "Preview",
        "Previews",
        "Next Time On",
        "On the Next",
        "Next Week On",
        "next episode",
    ] {
        assert_eq!(
            classify_chapter(title).map(|m| m.0),
            Some("preview"),
            "{title}"
        );
    }
    // Titles that must NOT become a preview button. "The Next One" is the
    // trap a bare `next on` substring would spring — it contains those
    // characters and is story. "Coming Up" is unscripted television's
    // act-break tease before an ad break, mid-programme by definition.
    // "Previously On" is a recap and belongs to intro, which is checked
    // first; assert that ordering rather than trusting it.
    //
    // "Until Next Time" and "Till Next Time" are the expensive ones. They
    // are ordinary tail story titles carrying the identical words as a
    // sign-off, they sit past 70% of the runtime where the position bound
    // imposes nothing, and matching them deleted the file's real Skip
    // Credits marker and offered a button that finished the episode early.
    // "Next Weekend" is why the leading match needs a word boundary.
    for title in [
        "The Next One",
        "Coming Up",
        "Trailers",
        "Until Next Time",
        "Till Next Time",
        "Next Weekend",
        "Epilogue",
    ] {
        assert_eq!(classify_chapter(title).map(|m| m.0), None, "{title}");
    }
    // The teaser spellings that announce themselves in the lead, including
    // the bare "Next On" that a substring list had to withdraw for
    // matching "The Next One".
    for title in ["Next Time", "Next On", "Next On: Better Call Saul"] {
        assert_eq!(
            classify_chapter(title).map(|m| m.0),
            Some("preview"),
            "{title}"
        );
    }
    assert_eq!(
        classify_chapter("Previously On").map(|m| m.0),
        Some("intro"),
        "a recap is not a preview"
    );
    assert_eq!(
        classify_chapter("Next Episode Preview").map(|m| m.1),
        Some("Skip Preview"),
        "the button says what the region is"
    );

    // The credits stay the credits, including the anime spellings that sit
    // right next to a preview chapter on the same disc.
    for title in ["End Credits", "Ending", "ED", "Outro", "Closing"] {
        assert_eq!(
            classify_chapter(title).map(|m| m.0),
            Some("credits"),
            "{title}"
        );
    }

    // A title naming both starts in the credits, so that is the honest
    // button — and pressing it skips the whole span either way.
    assert_eq!(
        classify_chapter("Credits & Next Episode").map(|m| m.0),
        Some("credits")
    );

    // A disc's bonus reel is not a region inside the episode. Offering to
    // seek into it is worse than offering nothing.
    assert_eq!(classify_chapter("Trailers"), None);
}

#[test]
fn stored_chapter_bound_ignores_unrelated_probe_metadata() {
    let raw = serde_json::json!({
        "format": {"tags": {"padding": "x".repeat(MAX_CHAPTER_PROBE_BYTES + 1)}},
        "streams": [],
        "chapters": [chapter("Intro", "0", "60")],
    })
    .to_string();
    assert!(raw.len() > MAX_CHAPTER_PROBE_BYTES);
    let chapters = bounded_stored_chapters(&raw)
        .expect("only the extracted chapter payload is bounded")
        .expect("stored chapter array");
    assert_eq!(chapters.len(), 1);

    let oversized = serde_json::json!({
        "chapters": [{"tags": {"title": "x".repeat(MAX_CHAPTER_PROBE_BYTES + 1)}}],
    })
    .to_string();
    assert_eq!(
        bounded_stored_chapters(&oversized),
        Err(ChapterProbeFailure::Failed)
    );
}

pub(crate) fn chapter(title: &str, start: &str, end: &str) -> serde_json::Value {
    serde_json::json!({ "start_time": start, "end_time": end, "tags": { "title": title } })
}

/// The preview and the credits are separate markers on the same file, and
/// neither swallows the other.
///
/// The layout an anime or TV rip actually has: story, ED, next-episode
/// teaser. Before the split both tail chapters produced `credits`, so the
/// viewer got two identical buttons and the second one lied about what it
/// was skipping.
#[test]
fn the_credits_and_the_trailing_preview_are_separate_markers() {
    let chapters = vec![
        chapter("Opening", "0.000", "90.000"),
        chapter("Episode", "90.000", "1290.000"),
        chapter("Ending", "1290.000", "1380.000"),
        chapter("Next Episode Preview", "1380.000", "1410.000"),
    ];
    let markers = markers_from_chapters(&chapters, Some(1_410_000));
    let kinds: Vec<&str> = markers.iter().map(|m| m.kind.as_str()).collect();
    assert_eq!(kinds, vec!["intro", "credits", "preview"]);

    let credits = markers
        .iter()
        .find(|m| m.kind == "credits")
        .expect("credits");
    let preview = markers
        .iter()
        .find(|m| m.kind == "preview")
        .expect("preview");
    assert_eq!(credits.start_ms, 1_290_000);
    assert_eq!(preview.start_ms, 1_380_000);
    assert!(
        credits.end_ms <= preview.start_ms,
        "the credits must not run into the preview"
    );
    assert_eq!(preview.label, "Skip Preview");
    assert!(
        preview.chapter,
        "the file said so; this is not an inference"
    );
}

/// A file whose only tail chapter is the preview does not get an invented
/// credits marker laid over it.
///
/// This is the regression the split creates, and it is worse than the bug
/// it fixes. That preview chapter used to satisfy "some chapter said
/// credits" and stop the inference. Now it does not — so the guess would
/// run, take the preview's own boundary as the exact start of the credits,
/// and stretch to the end of the file: the same mislabelling, rebuilt by a
/// different path. The inferred credits are bounded by where the preview
/// begins instead.
#[test]
fn an_inferred_credits_marker_stops_where_a_labelled_preview_begins() {
    // A 24-minute episode: the plausible credits tail is 36 s, and the
    // boundary before the preview sits 40 s ahead of it — inside the
    // window, so the exact boundary is used rather than a proportion.
    let chapters = vec![
        chapter("Cold Open", "0.000", "60.000"),
        chapter("Act One", "60.000", "600.000"),
        chapter("Act Two", "600.000", "1340.000"),
        // The unlabelled tail chapter. Its boundary is the only positional
        // evidence for where the credits start, and taking it is what
        // makes the estimate exact.
        chapter("Tag", "1340.000", "1380.000"),
        chapter("Next Episode Preview", "1380.000", "1440.000"),
    ];
    let markers = markers_from_chapters(&chapters, Some(1_440_000));
    let preview = markers
        .iter()
        .find(|m| m.kind == "preview")
        .expect("preview");
    assert_eq!(preview.start_ms, 1_380_000);

    let credits = markers
        .iter()
        .find(|m| m.kind == "credits")
        .expect("the tail before the preview is still inferred as credits");
    assert!(
        !credits.chapter,
        "no chapter said credits, so it stays a guess"
    );
    assert_eq!(
        credits.end_ms, 1_380_000,
        "the inference ends where the file's own label begins, not at the \
             end of the file — which is the whole point"
    );
    assert_eq!(
        credits.start_ms, 1_340_000,
        "and starts at the last real boundary before the preview, not at \
             the preview's own"
    );
}

/// With no credits chapter at all, the guess still runs — bounded.
///
/// Inferring credits inside unlabelled story is the fallback's whole job
/// and predates this change; a file with no chapters gets exactly that. The
/// invariant the preview adds is narrower and it is the one asserted here:
/// the guess never runs past where the file said the preview begins, so a
/// viewer pressing an estimated "Skip Credits" can never be seeking into
/// footage they have not seen.
#[test]
fn a_preview_with_no_credits_boundary_invents_no_credits_marker() {
    // One story chapter and a preview. There is no boundary inside a
    // plausible credits tail before the preview, so there is no evidence
    // for where credits would start — and the proportional estimate would
    // put a "Skip Credits" button over the last 35 s of *story*, seeking a
    // viewer out of the episode.
    //
    // The earlier guard for this could never fire: it compared the
    // computed start against `credits_end`, and a preview clears 70% of
    // the runtime while the tail is at most a fortieth of it. Every such
    // file got the invented marker. Assert the absence, not the overlap.
    let chapters = vec![
        chapter("Episode", "0.000", "1200.000"),
        chapter("Preview", "1200.000", "1410.000"),
    ];
    let markers = markers_from_chapters(&chapters, Some(1_410_000));
    assert!(markers.iter().any(|m| m.kind == "preview"));
    assert!(
        !markers.iter().any(|m| m.kind == "credits"),
        "invented credits over story: {:?}",
        markers
            .iter()
            .filter(|m| m.kind == "credits")
            .map(|m| (m.start_ms, m.end_ms))
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_preview_with_a_real_boundary_infers_credits_up_to_it() {
    // The other half of the rule. Here the muxer did leave a boundary
    // inside a plausible tail — the story chapter ends 40 s before the
    // preview — so the credits are inferred exactly, from evidence, and
    // stop where the preview starts rather than running to the file end.
    let chapters = vec![
        chapter("Episode", "0.000", "1160.000"),
        chapter("End", "1160.000", "1200.000"),
        chapter("Preview", "1200.000", "1410.000"),
    ];
    let markers = markers_from_chapters(&chapters, Some(1_410_000));
    let preview = markers
        .iter()
        .find(|m| m.kind == "preview")
        .expect("preview");
    let credits = markers
        .iter()
        .find(|m| m.kind == "credits")
        .expect("inferred credits");
    assert!(!credits.chapter);
    assert_eq!(credits.start_ms, 1_160_000);
    assert_eq!(credits.end_ms, preview.start_ms);
    assert!(credits.start_ms < credits.end_ms);
    // Ticks and milliseconds describe the same span. Clients seek on the
    // ticks and label on the milliseconds, so a marker whose halves
    // disagree seeks somewhere other than where its button says.
    let scale = i64::from(credits.timescale);
    assert!(scale > 0);
    assert_eq!(credits.start_ticks * 1_000 / scale, credits.start_ms);
    assert_eq!(credits.end_ticks * 1_000 / scale, credits.end_ms);
}

/// A trailing chapter that overruns the runtime by a hair keeps its button.
///
/// MKV chapter atoms and `format.duration` are computed from different
/// places and disagree by a millisecond or two routinely. Dropping the
/// marker for it cost the viewer the button entirely — no Skip Preview, no
/// Skip Credits — and, on a *credits* chapter, silently demoted an authored
/// marker to the proportional estimate, so the button gained an "Estimated"
/// badge and lost auto-skip eligibility. The end is clamped to the runtime
/// instead.
#[test]
fn a_trailing_chapter_overrunning_the_runtime_by_a_hair_is_clamped() {
    let chapters = vec![
        chapter("Episode", "0.000", "1200.000"),
        // Two seconds past the declared runtime.
        chapter("Next Episode Preview", "1200.000", "1412.000"),
    ];
    let markers = markers_from_chapters(&chapters, Some(1_410_000));
    let preview = markers
        .iter()
        .find(|m| m.kind == "preview")
        .expect("the teaser still gets its button");
    assert!(preview.chapter, "and stays authored, not an estimate");
    assert_eq!(preview.end_ms, 1_410_000, "clamped to the runtime");
    assert!(preview.end_ticks > preview.start_ticks);
    assert!(
        !markers.iter().any(|m| m.kind == "credits"),
        "and no estimate is invented over it: {:?}",
        markers
            .iter()
            .filter(|m| m.kind == "credits")
            .map(|m| (m.start_ms, m.end_ms))
            .collect::<Vec<_>>()
    );
}

/// The same overrun on a credits chapter keeps it authored.
///
/// This is the half that mattered most: a 1 ms overrun used to drop the
/// real credits chapter, and the inference below then invented a
/// `chapter:false` marker in its place — a worse marker wearing an
/// "Estimated" badge, on a file that had told us exactly where the credits
/// were.
#[test]
fn an_overrunning_credits_chapter_is_not_demoted_to_an_estimate() {
    let chapters = vec![
        chapter("Episode", "0.000", "1350.000"),
        chapter("End Credits", "1350.000", "1410.001"),
    ];
    let markers = markers_from_chapters(&chapters, Some(1_410_000));
    let credits = markers
        .iter()
        .find(|m| m.kind == "credits")
        .expect("credits");
    assert!(credits.chapter, "authored, not inferred");
    assert_eq!((credits.start_ms, credits.end_ms), (1_350_000, 1_410_000));
}

/// An overrun too large to be rounding is still refused.
///
/// The clamp exists for a metadata artefact of a few milliseconds, not as a
/// blanket amnesty: a chapter claiming to end a minute past the runtime is
/// describing a different file, and clamping it would invent a span the
/// container never asserted.
#[test]
fn an_overrun_too_large_to_be_rounding_is_still_dropped() {
    let chapters = vec![
        chapter("Episode", "0.000", "1200.000"),
        chapter("Next Episode Preview", "1200.000", "1470.000"),
    ];
    let markers = markers_from_chapters(&chapters, Some(1_410_000));
    assert!(
        !markers.iter().any(|m| m.kind == "preview"),
        "60s past the runtime is broken metadata, not rounding"
    );
}

/// A keyword match in the tail still has to be the last thing there is.
///
/// `CREDITS_MIN_START_PCT` rejects a preview match below 70% of the runtime
/// and imposes nothing above it, so the last act is where a false positive
/// is unbounded — and it is not a spare button there. It bounds the
/// inferred credits, and with no chapter boundary before it in the window
/// there is nothing to infer from, so the file's real Skip Credits marker
/// disappears; on the web the false button also reports the episode
/// watched. Being the last thing in the file is the structural evidence
/// that separates a teaser from a scene title.
#[test]
fn a_tail_keyword_match_followed_by_more_story_is_not_a_preview() {
    let chapters = vec![
        chapter("Act Three", "1800.000", "2400.000"),
        // 89% in — well past the credits bound — and then the film keeps
        // going for another five minutes.
        chapter("Next Time", "2400.000", "2460.000"),
        chapter("Finale", "2460.000", "2700.000"),
    ];
    let markers = markers_from_chapters(&chapters, Some(2_700_000));
    assert!(
        !markers.iter().any(|m| m.kind == "preview"),
        "a teaser is the last thing in the file, and this is not"
    );
    let credits = markers
        .iter()
        .find(|m| m.kind == "credits")
        .expect("so the real credits marker survives");
    assert_eq!(credits.end_ms, 2_700_000);
}

/// A "preview" matched in the middle of a film cannot move the window.
///
/// `preview_kw` is substrings, so an ordinary scene title can match one
/// however carefully the list is drawn. When it does, the cost has to stay
/// a missing *preview* marker: a mid-film match that dragged `credits_end`
/// back with it would trade the real Skip Credits button at the end of the
/// film for nothing at all, which is strictly worse than the mislabelling
/// this change fixes. `CREDITS_MIN_START_PCT` is what prevents it, and it
/// is applied at the lookup as well as at the emit.
#[test]
fn a_mid_film_match_cannot_move_the_credits_window() {
    let chapters = vec![
        chapter("Opening", "0.000", "600.000"),
        // 41% in, and nowhere near the end: whatever this is, it is story.
        chapter("Next Time It Rains", "3000.000", "3200.000"),
        chapter("Finale", "6900.000", "7200.000"),
    ];
    let markers = markers_from_chapters(&chapters, Some(7_200_000));
    assert!(
        !markers.iter().any(|m| m.kind == "preview"),
        "a mid-film match is outside the credits window and is not offered"
    );
    let credits = markers
        .iter()
        .find(|m| m.kind == "credits")
        .expect("the credits are still inferred at the end of the film");
    assert_eq!(
        credits.end_ms, 7_200_000,
        "the guess still runs to the end of the file"
    );
    assert_eq!(
        credits.start_ms, 6_900_000,
        "and anchors on the last real boundary, which sits inside the \
             plausible tail"
    );
}

/// A teaser split across two chapter marks is one teaser.
///
/// Some rips mark the next-episode preview and its title card separately.
/// The credits have to stop at the first of the pair; stopping at the
/// second calls the first half of the teaser "credits", which is the same
/// mislabelling in miniature.
#[test]
fn a_teaser_split_across_two_chapters_is_bounded_at_its_first() {
    let chapters = vec![
        chapter("Episode", "0.000", "1170.000"),
        chapter("End", "1170.000", "1200.000"),
        chapter("Next Episode", "1200.000", "1300.000"),
        chapter("On The Next", "1300.000", "1410.000"),
    ];
    let markers = markers_from_chapters(&chapters, Some(1_410_000));
    let credits = markers
        .iter()
        .find(|m| m.kind == "credits")
        .expect("inferred credits");
    assert_eq!(
        credits.end_ms, 1_200_000,
        "the guess stops at the first of the two teaser chapters"
    );
    assert_eq!(credits.start_ms, 1_170_000);
}

/// A boundary closer than 15s to the end is a stinger, not the credits.
///
/// Post-credits scenes are chaptered on plenty of discs. Anchoring the
/// guess to one puts a "Skip Credits" button over ten seconds of the very
/// thing the viewer stayed for, so the boundary window has a floor as well
/// as a ceiling and the proportional estimate is used instead.
#[test]
fn a_post_credits_stinger_does_not_anchor_the_guess() {
    let chapters = vec![
        chapter("Opening", "0.000", "600.000"),
        chapter("Finale", "600.000", "7190.000"),
        chapter("Stinger", "7190.000", "7200.000"),
    ];
    let markers = markers_from_chapters(&chapters, Some(7_200_000));
    let credits = markers
        .iter()
        .find(|m| m.kind == "credits")
        .expect("credits");
    assert_eq!(
        credits.start_ms, 7_020_000,
        "the proportional estimate, not the stinger's boundary at 7190s"
    );
    assert!(!credits.chapter, "still an inference");
}

#[test]
fn chapters_overrunning_the_duration_still_fall_through_to_the_estimate() {
    // With no preview the boundary search is the pre-existing one: only
    // the final span is a candidate. Walking back would newly accept an
    // earlier boundary as exact on containers whose chapters overrun their
    // declared duration, which is common with mismatched metadata — the
    // estimate is the honest answer there, not a boundary chosen because
    // it happened to fit the window.
    // The final span starts past the declared duration, so it is not a
    // candidate. A walk-back would land on the 1370 s boundary — 30 s of
    // window, comfortably inside the filter — and call it exact. The
    // estimate is the honest answer, and asserting its exact value is what
    // distinguishes the two.
    let chapters = vec![
        chapter("Story", "0.000", "1370.000"),
        chapter("Tail", "1370.000", "1450.000"),
        chapter("Extra", "1450.000", "1500.000"),
    ];
    let markers = markers_from_chapters(&chapters, Some(1_400_000));
    let credits = markers
        .iter()
        .find(|m| m.kind == "credits")
        .expect("estimated credits");
    assert!(!credits.chapter, "the final span starts past the duration");
    assert_eq!(credits.end_ms, 1_400_000);
    // duration/40 = 35 s of tail, not the 1_370_000 boundary a walk-back
    // would have taken.
    assert_eq!(credits.start_ms, 1_400_000 - 35_000);
}

/// Markers are built from a chapters array, whatever produced it — which is
/// what lets the play path read them out of the scan probe instead of
/// running its own ffprobe against the NAS on every click.
#[test]
fn markers_come_from_a_chapters_array() {
    let chapters = vec![
        chapter("Opening", "0.000", "85.000"),
        chapter("The Heist", "85.000", "3000.000"),
        chapter("End Credits", "3000.000", "3180.000"),
    ];
    let m = markers_from_chapters(&chapters, Some(3_180_000));
    assert_eq!(m.len(), 2, "only intro and credits are markers");
    assert_eq!(m[0].kind, "intro");
    assert_eq!((m[0].start_ms, m[0].end_ms), (0, 85_000));
    assert!(m[0].chapter, "came from a real chapter");
    assert_eq!(m[1].kind, "credits");
    assert_eq!(m[1].start_ms, 3_000_000);

    // A chapterless file still offers Skip Credits, flagged as a guess —
    // and the guess is proportionate to the runtime instead of the flat
    // 2m30s tail that every file at or above 30 minutes used to get. A
    // 55-minute episode whose credits run 20–60s cannot afford to have the
    // button open a minute and a half into the last act.
    let hour = 55 * 60_000;
    let m = markers_from_chapters(&[], Some(hour));
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].kind, "credits");
    assert!(!m[0].chapter, "the duration heuristic is not a chapter");
    assert_eq!(
        m[0].end_ms, hour,
        "the estimate runs to the end of the file"
    );
    assert_eq!(
        hour - m[0].start_ms,
        82_500,
        "2.5% of a 55-minute runtime, not a flat 150s"
    );

    // Proportionate means it actually moves with the runtime: a 22-minute
    // episode and a 3-hour film do not get the same window.
    let short = markers_from_chapters(&[], Some(22 * 60_000));
    let long = markers_from_chapters(&[], Some(180 * 60_000));
    assert_eq!(22 * 60_000 - short[0].start_ms, 33_000);
    assert_eq!(
        180 * 60_000 - long[0].start_ms,
        180_000,
        "the ceiling only binds at feature length and above"
    );

    // Nothing to guess from, and nothing invented.
    assert!(markers_from_chapters(&[], None).is_empty());
    assert!(markers_from_chapters(&[], Some(60_000)).is_empty());

    // Malformed entries are skipped rather than trusted: a zero-length or
    // backwards chapter would render as an un-dismissable skip button.
    let junk = vec![
        chapter("Intro", "10.0", "10.0"),
        chapter("Intro", "90.0", "10.0"),
        serde_json::json!({ "tags": { "title": "Intro" } }),
    ];
    assert!(markers_from_chapters(&junk, None).is_empty());
}

#[test]
fn marker_wire_keeps_its_five_fields_and_adds_optional_annotation_evidence() {
    let derived = markers_from_chapters(&[chapter("Opening", "0", "90")], Some(600_000));
    let legacy = serde_json::to_value(&derived[0]).expect("serialize derived marker");
    let fields = legacy
        .as_object()
        .expect("marker object")
        .keys()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        fields,
        ["chapter", "end_ms", "kind", "label", "start_ms"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    );

    let set = annotation_set_from_markers(
        plurx_core::segplan::SourceIdentity::new(10, 20, "timeline-v1"),
        &derived,
    );
    let persisted = serde_json::to_value(&markers_from_annotation_set(set)[0])
        .expect("serialize persisted marker");
    for field in ["kind", "label", "start_ms", "end_ms", "chapter"] {
        assert_eq!(
            persisted[field], legacy[field],
            "compatibility field {field}"
        );
    }
    assert_eq!(persisted["provenance"], "authored");
    assert_eq!(persisted["confidence"], 1_000);
    assert!(persisted["generation"].is_string());
    assert_eq!(persisted["detector_version"], CHAPTER_ANNOTATION_VERSION);

    let mut manual_set = annotation_set_from_markers(
        plurx_core::segplan::SourceIdentity::new(10, 20, "timeline-v1"),
        &derived,
    );
    manual_set.annotations[0].provenance = plurx_core::segplan::AnnotationProvenance::Manual;
    manual_set.annotations[0].manual_override_revision = Some(1);
    let manual = serde_json::to_value(&markers_from_annotation_set(manual_set)[0])
        .expect("serialize manual marker");
    assert_eq!(manual["provenance"], "manual");
    assert_eq!(
        manual["chapter"], true,
        "legacy clients see manual as exact"
    );
}

#[test]
fn authored_chapter_persistence_keeps_ffprobe_ticks_authoritative() {
    let chapters = [serde_json::json!({
        "start": "1",
        "end": "2",
        "time_base": "1/24",
        "start_time": "0.041667",
        "end_time": "0.083333",
        "tags": { "title": "Opening" }
    })];
    let markers = markers_from_chapters(&chapters, Some(1_000));
    assert_eq!(markers.len(), 1);
    assert_eq!((markers[0].start_ms, markers[0].end_ms), (41, 83));

    let set = annotation_set_from_markers(
        plurx_core::segplan::SourceIdentity::new(10, 20, "timeline-v1"),
        &markers,
    );
    let annotation = &set.annotations[0];
    assert_eq!(
        (
            annotation.start_ticks,
            annotation.end_ticks,
            annotation.timescale,
        ),
        (1, 2, 24)
    );
    assert_eq!((annotation.start_ms, annotation.end_ms), (41, 83));

    let inferred = markers_from_chapters(
        &[
            chapters[0].clone(),
            serde_json::json!({
                "start": "13800",
                "end": "14400",
                "time_base": "1/24",
                "start_time": "575.0",
                "end_time": "600.0",
                "tags": { "title": "Finale" }
            }),
        ],
        Some(600_001),
    );
    let inferred_set = annotation_set_from_markers(
        plurx_core::segplan::SourceIdentity::new(10, 20, "timeline-v1"),
        &inferred,
    )
    .validate_and_normalize(600_001)
    .expect("non-frame-aligned duration remains tick-consistent");
    let credits = inferred_set
        .annotations
        .iter()
        .find(|annotation| annotation.kind == plurx_core::segplan::AnnotationKind::Credits)
        .expect("inferred credits");
    assert_eq!(credits.timescale, 3_000);
    assert_eq!(credits.end_ms, 600_001);
}

#[test]
fn malformed_or_extreme_chapter_times_are_rejected_without_arithmetic_wrap() {
    let chapters = [
        chapter("Opening", "-9000000000000000", "1"),
        chapter("Opening", "9000000000000000", "9100000000000000"),
        serde_json::json!({
            "start": i64::MAX.to_string(),
            "end": i64::MAX.to_string(),
            "time_base": "2/1",
            "tags": { "title": "Opening" }
        }),
    ];
    assert!(markers_from_chapters(&chapters, Some(60_000)).is_empty());
    let maximum_duration = markers_from_chapters(&[], Some(i64::MAX));
    assert_eq!(maximum_duration.len(), 1);
    assert!(maximum_duration[0].start_ms < maximum_duration[0].end_ms);
}

/// A chaptered file whose chapter titles never say "credits" still carries
/// positional evidence, and the final boundary is better evidence than a
/// proportion of the runtime. It is still an inference — no title confirmed
/// it — so it stays `chapter:false` and the UI keeps hedging; what changes
/// is that the start is exact.
#[test]
fn a_chaptered_file_without_a_credits_title_uses_its_last_boundary() {
    let hour = 3_300_000; // 55 minutes
    let m = markers_from_chapters(
        &[
            chapter("Opening", "0.000", "90.000"),
            chapter("Act One", "90.000", "1600.000"),
            chapter("Act Two", "1600.000", "3200.000"),
            chapter("Chapter 5", "3200.000", "3300.000"),
        ],
        Some(hour),
    );
    assert_eq!(m.len(), 2, "the intro chapter and one credits inference");
    assert_eq!(m[0].kind, "intro");
    assert!(m[0].chapter);
    assert_eq!(m[1].kind, "credits");
    assert_eq!(
        m[1].start_ms, 3_200_000,
        "the real final boundary, not dur minus a guessed tail"
    );
    assert_eq!(m[1].end_ms, hour);
    assert!(
        !m[1].chapter,
        "no title said credits, so the UI still hedges"
    );

    // A final boundary that is nowhere near the tail is a story chapter,
    // not the credits. Fall back to the proportional estimate rather than
    // opening the button 28 minutes early.
    let m = markers_from_chapters(
        &[
            chapter("Opening", "0.000", "90.000"),
            chapter("Act One", "90.000", "1600.000"),
            chapter("Finale", "1600.000", "3300.000"),
        ],
        Some(hour),
    );
    assert_eq!(m.len(), 2);
    assert_eq!(m[1].kind, "credits");
    assert_eq!(m[1].start_ms, hour - 82_500, "the deliberate fallback");
    assert!(!m[1].chapter);
}

/// `credit_kw` and `intro_kw` match broad substrings anywhere in a title, so
/// classification alone will happily call a mid-episode chapter the credits.
/// Clients take the *first* marker containing the playhead, so an unbounded
/// match does not sit harmlessly beside the real one — it becomes the
/// button. Position vetoes the title.
#[test]
fn a_marker_in_the_wrong_half_of_the_runtime_is_rejected() {
    let hour = 3_300_000; // 55 minutes

    // "Closing Time" and "The Ending" are ordinary scene titles that trip
    // the credits substrings halfway through the episode.
    let m = markers_from_chapters(
        &[
            chapter("Opening", "0.000", "90.000"),
            chapter("Closing Time", "1650.000", "1800.000"),
            chapter("The Ending", "1800.000", "3300.000"),
        ],
        Some(hour),
    );
    assert!(
        !m.iter()
            .any(|k| k.kind == "credits" && k.start_ms * 100 < hour * 70),
        "no Skip Credits button before the last 30% of the runtime: {m:?}"
    );
    assert_eq!(m.len(), 2, "the intro, and one credits inference: {m:?}");
    assert_eq!(m[0].kind, "intro");
    assert_eq!(m[1].kind, "credits");
    assert_eq!(
        m[1].start_ms,
        hour - 82_500,
        "the rejected titles do not suppress the fallback either"
    );

    // The mirror case: a "Recap" chapter at the very end is not an intro.
    let m = markers_from_chapters(
        &[
            chapter("Opening", "0.000", "90.000"),
            chapter("Act One", "90.000", "3200.000"),
            chapter("Recap", "3200.000", "3300.000"),
        ],
        Some(hour),
    );
    assert!(
        !m.iter().any(|k| k.kind == "intro" && k.start_ms * 2 > hour),
        "no Skip Intro button past the halfway mark: {m:?}"
    );
    assert_eq!(m.len(), 2);
    assert_eq!((m[0].kind.as_str(), m[0].start_ms), ("intro", 0));
    assert_eq!((m[1].kind.as_str(), m[1].start_ms), ("credits", 3_200_000));
}
