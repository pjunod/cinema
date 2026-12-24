use super::*;
use crate::store::dv_refit_jobs::PublishRefitJob;
use crate::transcode::dv_refit::FIT_VERSION;

fn source() -> RefitSource {
    RefitSource {
        file_id: 7,
        source_size: 100,
        source_mtime: 5,
        video_index: 0,
        probe_revision: 3,
        helper_identity: "a".repeat(64),
        fit_version: QUICK_FIT_VERSION.into(),
    }
}

/// Samples whose composition is the base layer moved by `offset` codes, with
/// ±`noise` alternating around it, and chroma passed through.
fn stats(offset: i32, noise: i32, phase: u32) -> RefitStats {
    let mut stats = RefitStats::new();
    for i in 0..4000u32 {
        let y = 64 + (i * 7 + phase) % 896;
        let u = 256 + (i * 37 + phase * 3) % 512;
        let v = 256 + (i * 91 + phase * 5) % 512;
        let sign = if i % 2 == 0 { 1 } else { -1 };
        let composed = (4 * y as i32 + offset + sign * noise).clamp(0, 4095) as u16;
        stats.add(
            [y as u16, u as u16, v as u16],
            [composed, (4 * u) as u16, (4 * v) as u16],
        );
    }
    stats
}

/// One scene of a run: its sampled pictures' offsets and its validation
/// intervals' (each interval belongs to one scene here).
#[derive(Clone)]
struct Shot {
    pictures: Vec<i32>,
    validation: Option<i32>,
}

fn shot(offset: i32) -> Shot {
    Shot {
        pictures: vec![offset],
        validation: Some(offset),
    }
}

const FRAMES: u64 = 48;

fn pts(frame: u64) -> i64 {
    125 + frame as i64 * 42
}

/// A run in the helper's contract, as its lines.
fn lines(shots: &[Shot], rpu_scene: u64) -> Vec<serde_json::Value> {
    let mut lines = Vec::new();
    let (mut sampled, mut validated) = (0u64, 0u64);
    for (index, shot) in shots.iter().enumerate() {
        let first = index as u64 * FRAMES;
        let (mut fit, mut held) = (RefitStats::new(), RefitStats::new());
        for (n, offset) in shot.pictures.iter().enumerate() {
            let picture = stats(*offset, 0, 1);
            fit.merge(&stats(*offset, 0, 0));
            held.merge(&picture);
            lines.push(serde_json::json!({"kind":"sparse_picture",
                "frame":first + n as u64 * 8,"held_out":picture}));
            sampled += 1;
        }
        if let Some(offset) = shot.validation {
            lines.push(
                serde_json::json!({"kind":"sparse_validation","interval":validated,
                "first_frame":first + 1,"pictures":7,"held_out":stats(offset, 0, 2)}),
            );
            validated += 1;
        }
        lines.push(
            serde_json::json!({"kind":"sparse_scene","first_frame":first,"frames":FRAMES,
            "first_pts":pts(first),"end_pts":pts(first + FRAMES) - 1,"time_base":"1/1000",
            "rpu_scene_frames":vec![rpu_scene; (FRAMES / rpu_scene) as usize],
            "fit":fit,"held_out":held}),
        );
    }
    let frames = shots.len() as u64 * FRAMES;
    lines.push(
        serde_json::json!({"kind":"sparse_summary","frames":frames,"scenes":shots.len(),
        "rpu_scenes":frames / rpu_scene,"median_scene_frames":rpu_scene as f64,
        "degenerate":rpu_scene < MIN_SCENE_FRAMES,"sampled":sampled,"intervals":sampled,
        "stride":1,"validated_intervals":validated,"first_pts":pts(0),
        "end_pts":pts(frames) - 1,"time_base":"1/1000"}),
    );
    lines
}

/// The helper writes `kind` first, which a JSON map would sort.
fn text(lines: &[serde_json::Value]) -> String {
    lines
        .iter()
        .map(|line| {
            let mut fields = line.as_object().expect("object").clone();
            let kind = fields.remove("kind").expect("kind");
            let rest = serde_json::to_string(&fields).expect("fields");
            format!("{{\"kind\":{kind},{}\n", &rest[1..])
        })
        .collect()
}

fn run(shots: &[Shot]) -> (RefitTitle, Vec<RefitSceneRow>) {
    fit(text(&lines(shots, FRAMES)).as_bytes(), &source()).expect("a run in the contract")
}

fn reason(title: &RefitTitle) -> &str {
    assert_eq!(title.verdict, RefitVerdict::Identity);
    title.reason.as_deref().expect("a reason")
}

#[test]
fn a_title_the_sample_describes_serves_curves_under_its_own_version() {
    let mut shots = vec![shot(12); 44];
    shots.push(Shot {
        pictures: Vec::new(),
        validation: Some(12),
    });
    let (title, rows) = run(&shots);
    assert_eq!(title.verdict, RefitVerdict::Fitted, "{:?}", title.reason);
    assert_eq!(title.fit_version, QUICK_FIT_VERSION);
    assert_eq!((title.scene_count, title.frames), (45, 45 * 48));
    // The scene without a sample keeps identity, and its error counts.
    assert!(title.gain.is_some_and(|gain| gain > 0.9 && gain < 0.99));
    assert!(rows[..44].iter().all(|row| row.coefficients.is_some()));
    assert!(rows[44].coefficients.is_none() && rows[44].reason.is_some());
    assert_eq!(run(&shots).0.curve_digest, title.curve_digest, "stable");
    PublishRefitJob {
        token: serde_json::from_value(serde_json::json!({
            "job_id":uuid::Uuid::new_v4().to_string(),"node_id":"n",
            "boot_id":uuid::Uuid::new_v4().to_string(),
            "claim_id":uuid::Uuid::new_v4().to_string(),
            "fence":1,"revision":1,"lease_expires_ms":1}))
        .expect("token"),
        title,
        scenes: rows,
        now_ms: 1,
    }
    .check()
    .expect("one valid publication");
}

/// A picture's duration may run into the next scene's first picture.
#[test]
fn pictures_belong_to_scenes_by_frame_not_by_time() {
    let mut lines = lines(&vec![shot(12); 45], FRAMES);
    for line in &mut lines {
        if line["kind"] != "sparse_picture" && line["kind"] != "sparse_validation" {
            let end = line["end_pts"].as_i64().expect("end");
            line["end_pts"] = (end + 3).into();
        }
    }
    let (title, rows) = fit(text(&lines).as_bytes(), &source()).expect("in the contract");
    assert_eq!(title.verdict, RefitVerdict::Fitted, "{:?}", title.reason);
    assert!(rows.iter().all(|row| row.coefficients.is_some()));
}

#[test]
fn a_scene_with_more_pictures_than_may_be_held_keeps_identity() {
    let picture = |frame| Picture {
        _kind: String::new(),
        frame,
        held_out: RefitStats::new(),
    };
    let mut title = Title::default();
    let held = MAX_HELD as u64;
    title
        .validation(Validation {
            _kind: String::new(),
            interval: 0,
            first_frame: 1,
            pictures: 1,
            held_out: stats(12, 0, 2),
        })
        .expect("rising");
    // The next scene's first pictures come before this scene's line, and
    // are let go of with it.
    for frame in 0..=held {
        title.picture(picture(frame)).expect("rising");
        assert!(title.pictures.len() <= MAX_HELD);
    }
    title.picture(picture(held + 1)).expect("rising");
    assert_eq!(title.sampled, held + 2);
    let scene = |first_frame: u64, offset| Scene {
        _kind: String::new(),
        first_frame,
        frames: held - 10,
        first_pts: first_frame as i64,
        end_pts: (first_frame + held - 10) as i64,
        time_base: "1/1000".into(),
        rpu_scene_frames: vec![held - 10],
        fit: stats(offset, 0, 0),
        held_out: stats(offset, 0, 1),
    };
    title.scene(scene(0, 12)).expect("in the contract");
    title.scene(scene(held - 10, 12)).expect("in the contract");
    for row in &title.rows {
        let why = row.reason.as_deref().expect("reason");
        assert!(row.coefficients.is_none() && why.contains("sampled pictures"));
    }
    assert!(title.pictures.is_empty());
    // Those scenes serve identity, so their validation error counts as its.
    let error = title.intervals[&0];
    assert!(error.identity > 0.0 && error.served == error.identity);
}

#[test]
fn every_sampled_picture_must_agree_with_its_scenes_curves() {
    let mut shots = vec![shot(12); 45];
    // Pooled, the scene still gains; its last picture alone loses.
    shots[3].pictures = vec![12, 12, 12, 12, 0];
    let (title, rows) = run(&shots);
    assert_eq!(title.verdict, RefitVerdict::Fitted, "{:?}", title.reason);
    assert!(rows[3].coefficients.is_none());
    let why = rows[3].reason.as_deref().expect("reason");
    assert!(why.contains("one sampled picture"), "{why}");
}

#[test]
fn one_validated_scene_worse_than_identity_declines_the_title() {
    let mut shots = vec![shot(12); 60];
    shots[9].validation = Some(-12);
    let (title, rows) = run(&shots);
    assert!(reason(&title).contains("1 of 60 validated scenes do worse"));
    assert!(rows.iter().all(|row| row.coefficients.is_none()));
    assert!(rows[9]
        .reason
        .as_deref()
        .is_some_and(|why| why.contains("validation pictures")));
}

#[test]
fn a_title_too_short_to_validate_or_without_marked_cuts_waits_for_its_full_fit() {
    let (title, _) = run(&vec![shot(12); MIN_VALIDATED_INTERVALS - 1]);
    assert!(reason(&title).contains("validation intervals"));
    let short = text(&lines(&vec![shot(12); 45], 4));
    let (title, _) = fit(short.as_bytes(), &source()).expect("contract");
    assert!(reason(&title).contains("does not mark cuts"));
    let (title, _) = run(&vec![shot(0); 45]);
    assert_eq!(title.verdict, RefitVerdict::Identity);
}

fn intervals(errors: impl IntoIterator<Item = (f64, f64)>) -> Vec<IntervalError> {
    errors
        .into_iter()
        .map(|(identity, served)| IntervalError { identity, served })
        .collect()
}

#[test]
fn the_gains_lower_bound_reflects_how_the_intervals_disagree() {
    let (gain, bound) = gain_bound(&intervals([(100.0, 90.0); 50])).expect("bound");
    assert!((gain - 0.1).abs() < 1e-12 && (bound - 0.1).abs() < 1e-9);
    // The same 10% gain, from intervals that gain 60% or lose 40%.
    let mixed = intervals((0..50).map(|i| (100.0, if i % 2 == 0 { 40.0 } else { 140.0 })));
    let (gain, bound) = gain_bound(&mixed).expect("bound");
    assert!((gain - 0.1).abs() < 1e-12);
    // Equal weights reduce the jackknife to the standard error of the mean.
    let error = (0.25f64 / 49.0).sqrt();
    assert!((bound - (0.1 - LOWER_BOUND_Z * error)).abs() < 1e-9);
    assert!(bound < MIN_TITLE_GAIN);
    // A few intervals holding nearly all the error say little of the title.
    let few = intervals((0..60).map(|i| if i < 5 { (1e6, 1e5) } else { (1.0, 0.5) }));
    assert!(gain_bound(&few).is_err_and(|why| why.contains("weigh like 5")));
    assert!(gain_bound(&intervals([(0.0, 0.0); 50])).is_err());
}

#[test]
fn more_than_one_failed_scene_in_fifty_declines_the_title() {
    let (_, rows) = run(&[shot(12)]);
    let summary: Summary =
        serde_json::from_value(lines(&[shot(12)], FRAMES).pop().expect("summary"))
            .expect("summary");
    let title = |validated_scenes| Title {
        rows: rows
            .iter()
            .cloned()
            .map(|mut row| {
                row.coefficients = Some(quantised(&RefitCurves::identity()).expect("identity"));
                row
            })
            .collect(),
        intervals: (0..50)
            .map(|i| {
                let error = IntervalError {
                    identity: 100.0,
                    served: 50.0,
                };
                (i, error)
            })
            .collect(),
        validated_scenes,
        failed_scenes: 1,
        ..Title::default()
    };
    assert_eq!(title(50).verdict(&summary).1, Ok(()));
    assert!(title(49).verdict(&summary).1.is_err());
}

#[test]
fn output_outside_the_contract_is_refused() {
    let good = lines(&vec![shot(12); 3], FRAMES);
    let refused = |lines: &[serde_json::Value]| fit(text(lines).as_bytes(), &source()).is_err();
    assert!(!refused(&good));
    assert!(refused(&good[..good.len() - 1]), "no summary");
    let mut lines = good.clone();
    lines.push(good.last().expect("summary").clone());
    assert!(refused(&lines), "a line after the summary");
    let mut lines = good.clone();
    lines.remove(0);
    assert!(refused(&lines), "a scene without one of its pictures");
    let mut lines = good.clone();
    lines.swap(0, 3);
    assert!(refused(&lines), "a picture outside its scene");
    let edited = |line: usize, field: &str, value: serde_json::Value| {
        let mut lines = good.clone();
        lines[line][field] = value;
        refused(&lines)
    };
    let last = good.len() - 1;
    for field in ["sampled", "validated_intervals", "frames", "scenes"] {
        assert!(edited(last, field, 9.into()), "{field}");
    }
    assert!(edited(last, "extra", 1.into()), "an unknown field");
    assert!(edited(2, "end_pts", 0.into()), "scene bounds");
    assert!(edited(0, "kind", "refit_scene".into()), "a dense line");
}

#[test]
fn a_refused_pass_is_an_identity_table_and_only_the_full_method_outranks() {
    let title = declined(&source(), "no BL/EL pair");
    assert!(reason(&title).contains("no BL/EL pair"));
    assert_eq!((title.scene_count, title.gain), (0, None));
    assert_eq!(outranked_by(QUICK_FIT_VERSION), Some(FIT_VERSION));
    assert_eq!(outranked_by(FIT_VERSION), None);
}
