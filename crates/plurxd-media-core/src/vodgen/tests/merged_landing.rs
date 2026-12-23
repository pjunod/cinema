//! A seek that lands on a GOP shorter than the audio's lag behind it.
//!
//! The audio-carrying muxer writes nothing until its audio track has a
//! sample, so the landing GOP and the one after it reach the generation as
//! one fragment. The index, built from the video-only pipe, has a row for
//! each. `short-gop` has a one-picture GOP; the muxer's first fragment is
//! written here from the film's own fragments, because a `lavfi` source's
//! audio does not trail its seek the way a disc remux's does.

use super::*;
use plurx_core::fmp4::{regrouped_fragment, Fragment};

struct ShortGopFilm {
    film: Film,
    /// The pipe's bytes in front of its first fragment.
    init: Vec<u8>,
    tracks: Vec<plurx_core::fmp4::Track>,
    fragments: Vec<Fragment>,
    /// The index row of the one-picture GOP.
    short_row: usize,
    /// The first entry a seek landing on that GOP can serve, and its row.
    start_entry: u32,
    target_row: usize,
}

async fn short_gop_film() -> ShortGopFilm {
    let film = film_from(
        pipe("short-gop"),
        index_pipe_bytes("short-gop"),
        "short-gop",
    )
    .await;
    let mut reader = FragmentReader::new();
    reader.push(&film.feed);
    let mut init = Vec::new();
    let mut tracks = Vec::new();
    let mut fragments = Vec::new();
    while let Some(unit) = reader.next_unit().expect("parsing the pipe") {
        match unit {
            Unit::Init(muxer) => {
                init = muxer.bytes.clone();
                tracks = muxer.tracks.clone();
            }
            Unit::Fragment(fragment) => fragments.push(fragment),
            Unit::Trailer => {}
        }
    }
    let short_row = film
        .index
        .rows
        .iter()
        .position(|row| row.duration * 2 < film.index.rows[0].duration / 10)
        .expect("the fixture has a one-picture GOP");
    for row in short_row..short_row + LANDING_WINDOW + 1 {
        assert_eq!(
            fragments[row]
                .track(film.video_id)
                .expect("a video fragment")
                .byte_len(),
            film.index.rows[row].video_bytes as usize,
            "pipe fragment {row} is index row {row}"
        );
    }
    let (start_entry, target_row) = film
        .plan
        .entries
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, entry)| entry.kind == PlanEntryKind::Video)
        .find_map(|(at, entry)| {
            let row = entry_row(&film.index, entry)?;
            (row > short_row).then_some((at as u32, row))
        })
        .expect("an entry behind the one-picture GOP");
    ShortGopFilm {
        film,
        init,
        tracks,
        fragments,
        short_row,
        start_entry,
        target_row,
    }
}

impl ShortGopFilm {
    /// The pipe from the one-picture GOP on, given its first fragments.
    fn pipe_opening_with(&self, opening: &[&Fragment]) -> Vec<u8> {
        let mut feed = self.init.clone();
        for fragment in opening {
            feed.extend_from_slice(&fragment.bytes);
        }
        let resumed = fragment_boundary_cut(&self.film.feed, self.short_row + 2);
        feed.extend_from_slice(&self.film.feed[resumed..]);
        feed
    }

    /// What the waiting muxer writes: the one-picture GOP's video, which
    /// arrived before any audio, in one fragment with the next GOP.
    fn merged_pipe(&self) -> Vec<u8> {
        let video = [self.film.video_id];
        let all: Vec<u32> = self.tracks.iter().map(|track| track.id).collect();
        let merged = regrouped_fragment(
            &self.tracks,
            &[
                (&self.fragments[self.short_row], &video[..]),
                (&self.fragments[self.short_row + 1], &all[..]),
            ],
        )
        .expect("writing the merged first fragment");
        let video = merged.track(self.film.video_id).expect("video");
        assert_eq!(
            video.samples().filter(|sample| sample.is_sync()).count(),
            2,
            "the first fragment holds two GOPs"
        );
        assert!(
            video.samples().nth(1).expect("a second sample").is_sync(),
            "and the first of them is one picture"
        );
        self.pipe_opening_with(&[&merged])
    }

    /// The same media as the fragments the index describes: the GOP that
    /// arrived before any audio on its own, then the next as the pipe had it.
    fn separate_pipe(&self) -> Vec<u8> {
        let video = [self.film.video_id];
        let alone = regrouped_fragment(
            &self.tracks,
            &[(&self.fragments[self.short_row], &video[..])],
        )
        .expect("writing the one-picture fragment");
        self.pipe_opening_with(&[&alone, &self.fragments[self.short_row + 1]])
    }
}

/// The production fault: the generation's first fragment weighs two index
/// rows, so the landing found its bytes nowhere in the index and every
/// segment of the seek was a 502.
#[tokio::test]
async fn a_landing_gop_written_with_its_successor_lands_on_its_entry() {
    let short = short_gop_film().await;
    let film = &short.film;
    let full = MemSink::default();
    let outcome = run(&film.feed[..], generation(film, 0), &full, "full").await;
    assert!(matches!(outcome, Outcome::Ran { .. }), "{outcome:?}");
    let full = full.taken();

    let sink = MemSink::default();
    let outcome = run(
        &short.merged_pipe()[..],
        generation(film, short.start_entry),
        &sink,
        "merged",
    )
    .await;
    let Outcome::Ran { produced_through } = outcome else {
        panic!(
            "landing row {}, target row {}: {outcome:?}",
            short.short_row, short.target_row
        );
    };
    assert_eq!(produced_through, Some(film.plan.len() as u32 - 1));
    let writes = sink.taken();
    for (offset, (entry, _)) in writes.iter().enumerate() {
        assert_eq!(*entry, short.start_entry + offset as u32);
    }
    let entry = film.plan.entry(short.start_entry).expect("the entry");
    assert_eq!(video_tfdt(&writes[0].1, film.video_id), entry.start_ticks);
    let payload = video_payload_len(film, short.start_entry);
    assert!(payload > 0);
    assert_eq!(
        mdat_payload(&writes[0].1)[..payload],
        mdat_payload(&full[short.start_entry as usize].1)[..payload],
        "the entry carries the film's own pictures"
    );
}

/// Separating the GOPs changes nothing else. The audio arrived with the
/// second GOP and is served with it, on the muxer's clock: every entry is
/// byte for byte what the same media gives when it arrives as the separate
/// fragments an ordinary landing reads.
#[tokio::test]
async fn a_separated_landing_gop_serves_what_separate_fragments_serve() {
    let short = short_gop_film().await;
    let film = &short.film;
    let mut served = Vec::new();
    for (name, feed) in [
        ("separate", short.separate_pipe()),
        ("merged", short.merged_pipe()),
    ] {
        let sink = MemSink::default();
        let outcome = run(&feed[..], generation(film, short.start_entry), &sink, name).await;
        assert!(
            matches!(outcome, Outcome::Ran { .. }),
            "{name}: {outcome:?}"
        );
        served.push(sink.taken());
    }
    assert!(!served[0].is_empty());
    assert_eq!(served[0].len(), served[1].len());
    for (separate, merged) in served[0].iter().zip(&served[1]) {
        assert_eq!(separate.0, merged.0);
        assert!(
            separate.1 == merged.1,
            "entry {} differs between the merged and the separate pipe",
            separate.0
        );
    }
}
