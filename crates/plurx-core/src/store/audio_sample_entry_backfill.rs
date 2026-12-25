//! One bounded page of the stored-probe audio sample-entry backfill.
//!
//! The scanner records the ISO-BMFF sample-entry label of each audio stream
//! ([`crate::domain::AudioStream::sample_entry`]) for new and changed files.
//! This walk gives an unchanged library the same fact from the probe document
//! already stored with each row: it never opens media or launches ffprobe.
//! The label decides whether a file may be played as it sits
//! (`playback::evaluate`), so waiting for a rescan would leave a mislabelled
//! track on direct play until its file happened to change.
//!
//! The daemon owns the lease and the node-local cursor; what a row receives
//! is decided here, so the page is provable on a scripted port.

use super::{keys, Store, StoredAudioStreams};
use crate::error::StoreError;

/// The three store operations one page uses. Every [`Store`] is one.
#[async_trait::async_trait]
pub trait AudioSampleEntryBackfillPort: Send + Sync {
    async fn stored_audio_streams(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<StoredAudioStreams>, StoreError>;
    async fn write_audio_streams(
        &self,
        candidate: &StoredAudioStreams,
        audio_streams: &str,
    ) -> Result<bool, StoreError>;
    async fn stamp_audio_sample_entry_backfill_done(&self) -> Result<(), StoreError>;
}

#[async_trait::async_trait]
impl<S: Store + ?Sized> AudioSampleEntryBackfillPort for S {
    async fn stored_audio_streams(
        &self,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<StoredAudioStreams>, StoreError> {
        self.files_with_stored_audio_streams(after_id, limit).await
    }

    async fn write_audio_streams(
        &self,
        candidate: &StoredAudioStreams,
        audio_streams: &str,
    ) -> Result<bool, StoreError> {
        self.set_file_audio_streams(candidate, audio_streams).await
    }

    async fn stamp_audio_sample_entry_backfill_done(&self) -> Result<(), StoreError> {
        self.put_setting(keys::JOB_AUDIO_SAMPLE_ENTRY_BACKFILL_DONE, "1")
            .await
    }
}

/// Where a pass stands: the id it resumes strictly after, and whether it has
/// met a row it could label. Stored as one setting value, `"<id>"` or
/// `"<id>:pending"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AudioSampleEntryBackfillCursor {
    pub after: i64,
    /// This pass labelled a row, lost a fenced write, or failed one. The
    /// library is then walked once more before the stamp.
    pub pending: bool,
}

impl AudioSampleEntryBackfillCursor {
    /// Read a stored value; anything unreadable starts a fresh pass.
    pub fn parse(value: &str) -> Self {
        let value = value.trim();
        let (after, pending) = match value.strip_suffix(":pending") {
            Some(after) => (after, true),
            None => (value, false),
        };
        after
            .parse::<i64>()
            .map(|after| Self { after, pending })
            .unwrap_or_default()
    }
}

impl std::fmt::Display for AudioSampleEntryBackfillCursor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.after)?;
        if self.pending {
            formatter.write_str(":pending")?;
        }
        Ok(())
    }
}

/// What one page did. `cursor` is where the next page resumes: on a write
/// failure it stops just before the failed row so the next tick retries it,
/// and at the end of a pass that found work it returns to the start.
#[derive(Debug, Default)]
pub struct AudioSampleEntryBackfillPage {
    /// Rows that gained at least one label.
    pub updated: usize,
    /// Candidates whose saved probe has no label to give. The pass steps
    /// over them; they never keep the job alive.
    pub unchanged: usize,
    /// Rows a concurrent writer changed between the read and the write.
    pub fenced: usize,
    pub cursor: AudioSampleEntryBackfillCursor,
    pub complete: bool,
    pub write_error: Option<(i64, StoreError)>,
}

/// Walk at most `limit` candidate rows strictly after `cursor.after`.
///
/// The store lists only rows that still lack the label (ISO-BMFF, no
/// `sample_entry` in the stored audio document), so a labelled row leaves
/// the list and a row that lost its label to a fenced write, or to a rescan
/// by a node that predates the field, is found again by the next pass. Some
/// candidates can never be labelled, because their saved probe carries no
/// usable tag; a pass steps over those by id. The pass that reaches the end
/// having met nothing it could label stamps
/// [`keys::JOB_AUDIO_SAMPLE_ENTRY_BACKFILL_DONE`]; any other pass starts
/// over, which costs one listing of the unlabellable rows.
pub async fn audio_sample_entry_backfill_page<S: AudioSampleEntryBackfillPort + ?Sized>(
    store: &S,
    cursor: AudioSampleEntryBackfillCursor,
    limit: i64,
) -> Result<AudioSampleEntryBackfillPage, StoreError> {
    let pending = store.stored_audio_streams(cursor.after, limit).await?;
    if pending.is_empty() {
        if cursor.pending {
            return Ok(AudioSampleEntryBackfillPage::default());
        }
        store.stamp_audio_sample_entry_backfill_done().await?;
        return Ok(AudioSampleEntryBackfillPage {
            cursor,
            complete: true,
            ..AudioSampleEntryBackfillPage::default()
        });
    }
    let mut page = AudioSampleEntryBackfillPage {
        cursor,
        ..AudioSampleEntryBackfillPage::default()
    };
    for candidate in pending {
        page.cursor.after = page.cursor.after.max(candidate.id);
        let Some(labelled) = crate::scan::probe::audio_streams_with_stored_sample_entries(
            &candidate.probe_json,
            &candidate.audio_streams,
        ) else {
            page.unchanged += 1;
            continue;
        };
        page.cursor.pending = true;
        match store.write_audio_streams(&candidate, &labelled).await {
            Ok(true) => page.updated += 1,
            Ok(false) => page.fenced += 1,
            Err(error) => {
                page.cursor.after = page.cursor.after.min(candidate.id.saturating_sub(1));
                page.write_error = Some((candidate.id, error));
                break;
            }
        }
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::AudioStream;
    use std::sync::Mutex;

    const START: AudioSampleEntryBackfillCursor = AudioSampleEntryBackfillCursor {
        after: 0,
        pending: false,
    };
    const fn at(after: i64, pending: bool) -> AudioSampleEntryBackfillCursor {
        AudioSampleEntryBackfillCursor { after, pending }
    }

    /// Scripted port: the rows a page lists, and what each write answers.
    struct Scripted {
        rows: Vec<StoredAudioStreams>,
        answers: Mutex<Vec<Result<bool, StoreError>>>,
        writes: Mutex<Vec<(i64, String)>>,
        stamped: Mutex<bool>,
    }

    impl Scripted {
        fn new(rows: &[(i64, &str, &str)], answers: Vec<Result<bool, StoreError>>) -> Self {
            Self {
                rows: rows
                    .iter()
                    .map(|(id, probe, audio)| StoredAudioStreams {
                        id: *id,
                        path: format!("/media/{id}.mp4"),
                        size: 1,
                        mtime: 1,
                        probe_json: (*probe).to_owned(),
                        audio_streams: (*audio).to_owned(),
                    })
                    .collect(),
                answers: Mutex::new(answers.into_iter().rev().collect()),
                writes: Mutex::new(Vec::new()),
                stamped: Mutex::new(false),
            }
        }

        fn written(&self) -> Vec<(i64, Vec<AudioStream>)> {
            self.writes
                .lock()
                .expect("scripted port lock")
                .iter()
                .map(|(id, json)| (*id, serde_json::from_str(json).expect("audio document")))
                .collect()
        }
    }

    #[async_trait::async_trait]
    impl AudioSampleEntryBackfillPort for Scripted {
        async fn stored_audio_streams(
            &self,
            after_id: i64,
            limit: i64,
        ) -> Result<Vec<StoredAudioStreams>, StoreError> {
            Ok(self
                .rows
                .iter()
                .filter(|row| row.id > after_id)
                .take(usize::try_from(limit).unwrap_or(0))
                .cloned()
                .collect())
        }

        async fn write_audio_streams(
            &self,
            candidate: &StoredAudioStreams,
            audio_streams: &str,
        ) -> Result<bool, StoreError> {
            self.writes
                .lock()
                .expect("scripted port lock")
                .push((candidate.id, audio_streams.to_owned()));
            self.answers
                .lock()
                .expect("scripted port lock")
                .pop()
                .expect("scripted answer")
        }

        async fn stamp_audio_sample_entry_backfill_done(&self) -> Result<(), StoreError> {
            *self.stamped.lock().expect("scripted port lock") = true;
            Ok(())
        }
    }

    /// The reference fault as its row was stored before the label was kept.
    const MISLABELLED_PROBE: &str = r#"{"format":{"format_name":"mov,mp4,m4a,3gp,3g2,mj2"},
        "streams":[{"codec_type":"video","codec_name":"hevc","codec_tag_string":"hev1"},
                   {"codec_type":"audio","codec_name":"eac3","channels":8,
                    "sample_rate":"48000","codec_tag_string":"ac-3",
                    "disposition":{"default":1},"tags":{"language":"eng"}}]}"#;
    const MISLABELLED_AUDIO: &str = r#"[{"index":0,"codec":"eac3","channels":8,
        "sample_rate":48000,"language":"eng","title":null,"default":true}]"#;
    const MKV_PROBE: &str = r#"{"format":{"format_name":"matroska,webm"},
        "streams":[{"codec_type":"audio","codec_name":"eac3","channels":8,
                    "codec_tag_string":"[0][0][0][0]"}]}"#;
    const MKV_AUDIO: &str = r#"[{"index":0,"codec":"eac3","channels":8,"language":null,
        "title":null,"default":false}]"#;

    #[tokio::test]
    async fn a_stored_probe_labels_its_row_and_other_containers_are_left_alone() {
        let port = Scripted::new(
            &[
                (3, MKV_PROBE, MKV_AUDIO),
                (5, MISLABELLED_PROBE, MISLABELLED_AUDIO),
                (9, "not json", MISLABELLED_AUDIO),
            ],
            vec![Ok(true)],
        );
        let page = audio_sample_entry_backfill_page(&port, START, 256)
            .await
            .expect("page");
        assert_eq!((page.updated, page.unchanged, page.fenced), (1, 2, 0));
        assert_eq!(page.cursor, at(9, true));
        assert!(!page.complete);
        let written = port.written();
        let [(5, streams)] = written.as_slice() else {
            panic!("only the ISO-BMFF row is written: {written:?}");
        };
        let [stream] = streams.as_slice() else {
            panic!("one stream: {streams:?}");
        };
        // Every stored fact survives; only the label is new.
        assert_eq!(stream.sample_entry.as_deref(), Some("ac-3"));
        assert_eq!(
            (stream.codec.as_str(), stream.channels, stream.sample_rate),
            ("eac3", Some(8), Some(48_000))
        );
        assert_eq!(stream.language.as_deref(), Some("eng"));
        assert!(stream.default);
        assert!(stream.sample_entry_contradiction().is_some());
        assert!(!*port.stamped.lock().expect("scripted port lock"));
    }

    /// A row the listing should not have offered (its label is already
    /// there) is stepped over and does not keep the pass alive.
    #[tokio::test]
    async fn a_row_that_already_carries_its_label_is_not_rewritten() {
        let labelled = r#"[{"index":0,"codec":"eac3","channels":8,"sample_rate":48000,
            "language":"eng","title":null,"default":true,"sample_entry":"ac-3"}]"#;
        let port = Scripted::new(&[(5, MISLABELLED_PROBE, labelled)], vec![]);
        let page = audio_sample_entry_backfill_page(&port, START, 256)
            .await
            .expect("page");
        assert_eq!((page.updated, page.unchanged), (0, 1));
        assert_eq!(page.cursor, at(5, false));
        assert!(port.written().is_empty());
    }

    #[tokio::test]
    async fn a_fenced_write_is_counted_and_a_failed_one_stops_the_cursor_before_it() {
        let rows = [
            (3, MISLABELLED_PROBE, MISLABELLED_AUDIO),
            (5, MISLABELLED_PROBE, MISLABELLED_AUDIO),
            (9, MISLABELLED_PROBE, MISLABELLED_AUDIO),
        ];
        let port = Scripted::new(
            &rows,
            vec![Ok(false), Err(StoreError::Database("disk".to_owned()))],
        );
        let page = audio_sample_entry_backfill_page(&port, START, 256)
            .await
            .expect("page");
        assert_eq!((page.updated, page.fenced), (0, 1));
        // Resumed strictly after 4, the next tick retries row 5 first; the
        // fenced row 3 is behind the cursor and is what the next pass is for.
        assert_eq!(page.cursor, at(4, true));
        assert_eq!(page.write_error.as_ref().map(|(id, _)| *id), Some(5));
        assert_eq!(port.written().len(), 2, "row 9 is not attempted");
    }

    /// The end of a pass that met work starts another instead of stamping:
    /// a fenced row, or one an older node rewrote unlabelled behind the
    /// cursor, is still a candidate and is found again from the start.
    #[tokio::test]
    async fn a_pass_that_found_work_starts_over_and_only_a_clean_pass_stamps() {
        let port = Scripted::new(
            &[(3, MISLABELLED_PROBE, MISLABELLED_AUDIO)],
            vec![Ok(false)],
        );
        let first = audio_sample_entry_backfill_page(&port, START, 256)
            .await
            .expect("page");
        assert_eq!((first.fenced, first.cursor), (1, at(3, true)));

        let end = audio_sample_entry_backfill_page(&port, first.cursor, 256)
            .await
            .expect("end of the first pass");
        assert!(!end.complete);
        assert_eq!(end.cursor, START);
        assert!(!*port.stamped.lock().expect("scripted port lock"));

        // Candidates no saved probe can label do not keep the job alive.
        let unlabellable = Scripted::new(
            &[(3, MKV_PROBE, MKV_AUDIO), (9, "not json", MKV_AUDIO)],
            vec![],
        );
        let walked = audio_sample_entry_backfill_page(&unlabellable, START, 256)
            .await
            .expect("page");
        assert_eq!((walked.unchanged, walked.cursor), (2, at(9, false)));
        let done = audio_sample_entry_backfill_page(&unlabellable, walked.cursor, 256)
            .await
            .expect("end of a clean pass");
        assert!(done.complete);
        assert_eq!(done.cursor, at(9, false));
        assert!(*unlabellable.stamped.lock().expect("scripted port lock"));
        assert!(unlabellable.written().is_empty());
    }

    #[test]
    fn the_cursor_round_trips_and_an_unreadable_value_starts_a_fresh_pass() {
        for cursor in [START, at(41, false), at(41, true)] {
            assert_eq!(
                AudioSampleEntryBackfillCursor::parse(&cursor.to_string()),
                cursor
            );
        }
        assert_eq!(at(41, true).to_string(), "41:pending");
        // The value an earlier build of this pass stored.
        assert_eq!(AudioSampleEntryBackfillCursor::parse(" 7 "), at(7, false));
        assert_eq!(AudioSampleEntryBackfillCursor::parse("x:pending"), START);
    }
}
