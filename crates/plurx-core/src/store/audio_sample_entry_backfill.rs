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

/// What one page did. `cursor` is the highest id this page may be resumed
/// strictly after: on a write failure it stops just before the failed row so
/// the next tick retries it.
#[derive(Debug, Default)]
pub struct AudioSampleEntryBackfillPage {
    /// Rows that gained at least one label.
    pub updated: usize,
    /// Rows whose document has no label to give, or that already carry it.
    pub unchanged: usize,
    /// Rows a concurrent writer changed between the read and the write.
    pub fenced: usize,
    pub cursor: i64,
    pub complete: bool,
    pub write_error: Option<(i64, StoreError)>,
}

/// Walk at most `limit` probed rows strictly after `cursor`.
///
/// An empty page stamps [`keys::JOB_AUDIO_SAMPLE_ENTRY_BACKFILL_DONE`].
pub async fn audio_sample_entry_backfill_page<S: AudioSampleEntryBackfillPort + ?Sized>(
    store: &S,
    cursor: i64,
    limit: i64,
) -> Result<AudioSampleEntryBackfillPage, StoreError> {
    let pending = store.stored_audio_streams(cursor, limit).await?;
    if pending.is_empty() {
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
        page.cursor = page.cursor.max(candidate.id);
        let Some(labelled) = crate::scan::probe::audio_streams_with_stored_sample_entries(
            &candidate.probe_json,
            &candidate.audio_streams,
        ) else {
            page.unchanged += 1;
            continue;
        };
        match store.write_audio_streams(&candidate, &labelled).await {
            Ok(true) => page.updated += 1,
            Ok(false) => page.fenced += 1,
            Err(error) => {
                page.cursor = page.cursor.min(candidate.id.saturating_sub(1));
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
        let page = audio_sample_entry_backfill_page(&port, 0, 256)
            .await
            .expect("page");
        assert_eq!((page.updated, page.unchanged, page.fenced), (1, 2, 0));
        assert_eq!(page.cursor, 9);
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

    #[tokio::test]
    async fn a_row_that_already_carries_its_label_is_not_rewritten() {
        let labelled = r#"[{"index":0,"codec":"eac3","channels":8,"sample_rate":48000,
            "language":"eng","title":null,"default":true,"sample_entry":"ac-3"}]"#;
        let port = Scripted::new(&[(5, MISLABELLED_PROBE, labelled)], vec![]);
        let page = audio_sample_entry_backfill_page(&port, 0, 256)
            .await
            .expect("page");
        assert_eq!((page.updated, page.unchanged), (0, 1));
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
        let page = audio_sample_entry_backfill_page(&port, 0, 256)
            .await
            .expect("page");
        assert_eq!((page.updated, page.fenced), (0, 1));
        // Resumed strictly after 4, the next tick retries row 5 first.
        assert_eq!(page.cursor, 4);
        assert_eq!(page.write_error.as_ref().map(|(id, _)| *id), Some(5));
        assert_eq!(port.written().len(), 2, "row 9 is not attempted");
    }

    #[tokio::test]
    async fn an_empty_page_stamps_the_pass_and_keeps_the_cursor() {
        let port = Scripted::new(&[(3, MISLABELLED_PROBE, MISLABELLED_AUDIO)], vec![]);
        let page = audio_sample_entry_backfill_page(&port, 3, 256)
            .await
            .expect("page");
        assert!(page.complete);
        assert_eq!(page.cursor, 3);
        assert!(*port.stamped.lock().expect("scripted port lock"));
        assert!(port.written().is_empty());
    }
}
