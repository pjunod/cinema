//! AI subtitles: the per-user count of active work that bounds what one
//! non-admin may start. Admission authority itself lives in the queue SQL,
//! which reads `subtitles.ai.v1` (`who`, `translate_text`, `from_audio`).
use super::background_jobs::{decode, encode, JobPayload, QueueSql};
use super::subtitle_translation::SourceRevision;
use crate::error::StoreError;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// The settings document every AI subtitle admission predicate reads.
pub const SETTINGS_KEY: &str = "subtitles.ai.v1";
/// Integer compare-and-set generation for [`SETTINGS_KEY`].
pub const SETTINGS_GENERATION_KEY: &str = "subtitles.ai.generation.v1";

/// How long a text request may wait for its source track to be extracted
/// before it has a producer. An older one without a producer is abandoned.
pub const TEXT_PREPARATION_MS: i64 = 900_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum IntentRoute {
    Text,
    Audio,
    Download,
}

/// The node task extracting a text request's source track, and how long its
/// claim holds without renewal.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct TextPreparation {
    pub owner: String,
    pub until_ms: i64,
}

/// What an `auto` request uses if its subtitle turns out to be unusable.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct AudioFallback {
    pub track_index: i64,
    pub speech_profile_id: String,
}

/// Durable receipt reserved before submitting the selected producer.
/// A producer receives `id` as its own idempotency key. A matched track
/// has no producer and retains its original identity within the source revision.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Intent {
    pub id: String,
    pub digest: String,
    pub source: SourceRevision,
    pub route: IntentRoute,
    pub track_index: i64,
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech_profile_id: Option<String>,
    pub playback_id: Option<String>,
    pub position_ms: i64,
    pub issued_at_ms: i64,
    pub producer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_track_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_input_sha256: Option<String>,
    /// The viewer left before the text producer existed to be released.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub viewer_released: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preparation: Option<TextPreparation>,
    /// Why the text producer could not be submitted. Final until it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preparation_failed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_fallback: Option<AudioFallback>,
}

impl Intent {
    /// A text request nobody is preparing now, that still can be.
    #[must_use]
    pub fn needs_text_preparation(&self, now_ms: i64) -> bool {
        self.route == IntentRoute::Text
            && self.producer_id.is_none()
            && self.preparation_failed.is_none()
            && now_ms.saturating_sub(self.issued_at_ms) < TEXT_PREPARATION_MS
            && self
                .preparation
                .as_ref()
                .is_none_or(|preparation| preparation.until_ms <= now_ms)
    }
}

pub enum IntentAccess {
    Request {
        request_id: String,
    },
    Operation {
        id: String,
    },
    Latest {
        source: SourceRevision,
    },
    Reserve {
        request_id: String,
        intent: Box<Intent>,
    },
    /// Move a watching text viewer's playhead, which the worker translates
    /// from. Only the receipt's own playback moves it, and only until that
    /// viewer releases the work.
    MoveTextViewer {
        id: String,
        playback_id: String,
        position_ms: i64,
    },
    ReleaseTextViewer {
        id: String,
        playback_id: String,
    },
    Link {
        id: String,
        producer_id: String,
    },
    /// Claim or renew the extraction of a text request's source track. The
    /// returned receipt names whoever holds the claim.
    PrepareText {
        id: String,
        owner: String,
        until_ms: i64,
    },
    /// Record that a text request has no producer and will not get one.
    FailText {
        id: String,
        code: String,
    },
    /// Give a text request whose subtitle is unusable the audio producer that
    /// its fallback started.
    FallBackToAudio {
        id: String,
        producer_id: String,
    },
}

// A finish survives the viewer lease, while its owner's permission to run
// still follows the current settings. User zero is the library scheduler.
macro_rules! finish_owner_authorized {
    () => {
        r#"EXISTS(SELECT 1 FROM settings finish_config WHERE finish_config.key='subtitles.ai.v1'
 AND CASE WHEN json_valid(finish_config.value) THEN json_extract(finish_config.value,'$.version')=1
 AND json_type(finish_config.value,'$.from_audio')='true'
 AND ((finish.requested_by=0 AND json_type(finish_config.value,'$.ahead_of_time')='true')
   OR EXISTS(SELECT 1 FROM users finish_user WHERE finish_user.id=finish.requested_by
     AND (finish_user.is_admin=1 OR json_extract(finish_config.value,'$.who')='everyone'))) ELSE 0 END)"#
    };
}
pub(super) use finish_owner_authorized;
pub(super) const FINISH_OWNER_AUTHORIZED: &str = finish_owner_authorized!();

macro_rules! active_ai_work {
    ($user:literal, $now:literal, $except_audio:literal, $except_text:literal) => {
        concat!(r#"(
  (SELECT count(*) FROM subtitle_translation_operations ai_operation
    WHERE ai_operation.stopped=0 AND ai_operation.state NOT IN ('failed','stopped','complete')
      AND ai_operation.id IS NOT "#,$except_audio,r#" AND
      (EXISTS(SELECT 1 FROM subtitle_translation_demands d
        WHERE d.operation_id=ai_operation.id AND d.operation_epoch=ai_operation.operation_epoch
          AND d.user_id="#,$user,r#" AND d.released=0 AND d.expires_at_ms>"#,$now,r#")
       OR EXISTS(SELECT 1 FROM subtitle_translation_finish_demands finish
        WHERE finish.operation_id=ai_operation.id AND finish.requested_by="#,$user,r#")))
  +(SELECT count(DISTINCT j.id) FROM background_job_waiters w JOIN background_jobs j ON j.id=w.job_id
    WHERE w.request_scope='subtitle-text-user:' || "#,$user,r#"
      AND w.consumer_kind='subtitle_text_translation' AND w.state='pending' AND (w.deadline_ms IS NULL OR w.deadline_ms>"#,$now,r#")
      AND j.kind IN ('subtitle_text_translate','subtitle_text_translate_artifact')
      AND j.state IN ('queued','running','cancelling') AND j.id IS NOT "#,$except_text,r#"))"#)
    };
}
pub(super) use active_ai_work;

pub struct Viewer {
    pub operation_id: String,
    pub playback_id: String,
    pub user_id: i64,
    pub now_ms: i64,
    /// None releases only this user and playback.
    pub window: Option<(i64, f64)>,
}

pub(super) async fn viewer<T: QueueSql>(store: &T, viewer: Viewer) -> Result<bool, StoreError> {
    let invalid = || StoreError::Task("invalid AI subtitle viewer".into());
    if viewer.user_id <= 0
        || viewer.now_ms < 0
        || viewer.now_ms.checked_add(15_000).is_none()
        || uuid::Uuid::parse_str(&viewer.operation_id).is_err()
        || uuid::Uuid::parse_str(&viewer.playback_id).is_err()
        || viewer.window.is_some_and(|(position, rate)| {
            !(0..=14_400_000).contains(&position) || !rate.is_finite() || rate <= 0.0 || rate > 4.0
        })
    {
        return Err(invalid());
    }
    let (position, rate) = viewer.window.unwrap_or((0, 1.0));
    let body = encode(&json!({
        "operation":viewer.operation_id, "playback":viewer.playback_id,
        "user":viewer.user_id, "now":viewer.now_ms,"position":position,"rate":rate,
        "id":uuid::Uuid::new_v4().to_string(),"continuity":uuid::Uuid::new_v4().to_string(),
    }))?;
    let sql = if viewer.window.is_some() {
        concat!(
            r#"INSERT INTO subtitle_translation_demands(id,operation_id,operation_epoch,user_id,playback_id,generation,position_ms,playback_rate,paused,expires_at_ms,created_at_ms,updated_at_ms,continuity_id)
 SELECT json_extract($1,'$.id'),op.id,op.operation_epoch,user.id,json_extract($1,'$.playback'),1,
   min(op.duration_ms,json_extract($1,'$.position')),json_extract($1,'$.rate'),0,
   json_extract($1,'$.now')+15000,json_extract($1,'$.now'),json_extract($1,'$.now'),json_extract($1,'$.continuity')
 FROM subtitle_translation_operations op JOIN users user ON user.id=json_extract($1,'$.user')
 JOIN files f ON f.id=op.file_id AND f.size=json_extract(op.source_json,'$.source_size') AND f.mtime=json_extract(op.source_json,'$.source_mtime')
 JOIN settings config ON config.key='subtitles.ai.v1'
 WHERE op.id=json_extract($1,'$.operation') AND op.stopped=0 AND op.state NOT IN ('failed','complete') AND f.probe_json IS NOT NULL
  AND CASE WHEN json_valid(config.value) THEN json_extract(config.value,'$.version')=1
    AND json_type(config.value,'$.from_audio')='true'
    AND (user.is_admin=1 OR json_extract(config.value,'$.who')='everyone') ELSE 0 END
  AND (EXISTS(SELECT 1 FROM subtitle_translation_demands d WHERE d.operation_id=op.id AND d.operation_epoch=op.operation_epoch
       AND d.user_id=user.id AND d.playback_id=json_extract($1,'$.playback') AND d.released=0 AND d.expires_at_ms>json_extract($1,'$.now'))
   OR ((user.is_admin=1 OR "#,
            active_ai_work!("user.id", "json_extract($1,'$.now')", "op.id", "NULL"),
            r#"<2) AND (SELECT count(*) FROM subtitle_translation_demands d WHERE d.released=0 AND d.expires_at_ms>json_extract($1,'$.now'))<16
    AND (SELECT count(*) FROM subtitle_translation_demands d WHERE d.user_id=user.id AND d.released=0 AND d.expires_at_ms>json_extract($1,'$.now'))<4
    AND (SELECT count(*) FROM subtitle_translation_demands d WHERE d.operation_id=op.id AND d.released=0 AND d.expires_at_ms>json_extract($1,'$.now'))<4))
 ON CONFLICT(operation_id,operation_epoch,user_id,playback_id) DO UPDATE SET
  generation=generation+1,position_ms=excluded.position_ms,playback_rate=excluded.playback_rate,
  paused=0,expires_at_ms=excluded.expires_at_ms,updated_at_ms=excluded.updated_at_ms,released=0,
  continuity_id=CASE WHEN released=1 OR expires_at_ms<=excluded.updated_at_ms OR continuity_id IS NULL
    OR excluded.position_ms<position_ms-2000
    OR excluded.position_ms>position_ms+max(3000,(excluded.updated_at_ms-updated_at_ms)*playback_rate+1500)
    THEN excluded.continuity_id ELSE continuity_id END
 WHERE generation<9223372036854775807
 RETURNING 'true' AS result_json"#
        )
    } else {
        r#"UPDATE subtitle_translation_demands SET released=1,generation=generation+1,updated_at_ms=json_extract($1,'$.now')
 WHERE operation_id=json_extract($1,'$.operation') AND user_id=json_extract($1,'$.user')
 AND playback_id=json_extract($1,'$.playback') AND released=0 AND generation<9223372036854775807
 RETURNING 'true' AS result_json"#
    };
    Ok(!store
        .queue_sql(sql.into(), body, true, true)
        .await?
        .is_empty())
}

pub(super) async fn excluded_from_schedule<T: QueueSql>(
    store: &T,
    source: SourceRevision,
) -> Result<bool, StoreError> {
    source.validate()?;
    let rows = store
        .queue_sql(
            "SELECT 'true' AS result_json FROM subtitle_translation_schedule_exclusions
         WHERE file_id=json_extract($1,'$.file_id') AND source_size=json_extract($1,'$.source_size')
         AND source_mtime=json_extract($1,'$.source_mtime')"
                .into(),
            encode(&source)?,
            false,
            false,
        )
        .await?;
    Ok(!rows.is_empty())
}

pub(super) async fn delete_track<T: QueueSql>(
    store: &T,
    source: SourceRevision,
    track_id: &str,
) -> Result<(), StoreError> {
    source.validate()?;
    if !super::subtitle_translation::valid_digest(track_id) {
        return Err(StoreError::Task(
            "invalid AI subtitle track identity".into(),
        ));
    }
    let body = encode(&json!({"source":source,"track":track_id}))?;
    store.queue_transaction(vec![
        (r#"INSERT INTO subtitle_translation_schedule_exclusions(file_id,source_size,source_mtime)
 SELECT f.id,f.size,f.mtime FROM files f
 WHERE f.id=json_extract($1,'$.source.file_id') AND f.size=json_extract($1,'$.source.source_size')
 AND f.mtime=json_extract($1,'$.source.source_mtime')
 AND (EXISTS(SELECT 1 FROM json_each(f.downloaded_subtitles) row
    WHERE json_extract(row.value,'$.transcription.artifact_key')=json_extract($1,'$.track')
    OR json_extract(row.value,'$.text_translation.artifact_key')=json_extract($1,'$.track'))
  OR EXISTS(SELECT 1 FROM subtitle_translation_stored_tracks stored WHERE stored.file_id=f.id AND stored.source_size=f.size
    AND stored.source_mtime=f.mtime AND stored.asset_id=json_extract($1,'$.track')))
 ON CONFLICT(file_id) DO UPDATE SET source_size=excluded.source_size,source_mtime=excluded.source_mtime"#.into(),body.clone()),
        (r#"UPDATE files SET downloaded_subtitles=(SELECT json_group_array(json(caption)) FROM (
  SELECT value AS caption FROM json_each(files.downloaded_subtitles)
  WHERE json_extract(value,'$.transcription.artifact_key') IS NOT json_extract($1,'$.track')
    AND json_extract(value,'$.text_translation.artifact_key') IS NOT json_extract($1,'$.track')
  ORDER BY CAST(key AS INTEGER)
 ))
 WHERE id=json_extract($1,'$.source.file_id') AND size=json_extract($1,'$.source.source_size')
 AND mtime=json_extract($1,'$.source.source_mtime')"#.into(), body.clone()),
        (r#"UPDATE subtitle_translation_operations
 SET state='stopped',stopped=1,reason='track_deleted',retryable=0,view_revision=view_revision+1
 WHERE state='complete' AND asset_id=json_extract($1,'$.track')
 AND file_id=json_extract($1,'$.source.file_id')
 AND source_json=json(json_extract($1,'$.source'))
 AND view_revision<9223372036854775806
 AND EXISTS(SELECT 1 FROM files WHERE id=file_id AND size=json_extract($1,'$.source.source_size')
    AND mtime=json_extract($1,'$.source.source_mtime'))"#.into(), body.clone()),
        (r#"DELETE FROM subtitle_translation_stored_tracks WHERE asset_id=json_extract($1,'$.track')
 AND file_id=json_extract($1,'$.source.file_id') AND source_size=json_extract($1,'$.source.source_size')
 AND source_mtime=json_extract($1,'$.source.source_mtime')
 AND EXISTS(SELECT 1 FROM files WHERE id=file_id AND size=source_size AND mtime=source_mtime)"#.into(), body),
    ]).await?;
    Ok(())
}

const INTENT_RECEIPT: &str = "json_extract(outcome_json,'$.kind')='ai_subtitle_intent'";
const READ: &str = "SELECT json_extract(outcome_json,'$.intent') AS result_json
 FROM subtitle_translation_requests
 WHERE user_id=json_extract($1,'$.user_id') AND expires_at_ms>json_extract($1,'$.now_ms')";

pub(super) async fn intent<T: QueueSql>(
    store: &T,
    user_id: i64,
    now_ms: i64,
    access: IntentAccess,
) -> Result<Option<Intent>, StoreError> {
    let invalid = || StoreError::Task("invalid AI subtitle intent".into());
    if user_id <= 0 || now_ms < 0 || now_ms.checked_add(604_800_000).is_none() {
        return Err(invalid());
    }
    let uuid = |value: &str| uuid::Uuid::parse_str(value).is_ok();
    let mut body = json!({"user_id":user_id,"now_ms":now_ms});
    let condition = match access {
        IntentAccess::Latest { source } => {
            source.validate()?;
            body["source"] = json!(source);
            body["text_since_ms"] = (now_ms - TEXT_PREPARATION_MS).into();
            "json_extract(outcome_json,'$.intent.source')=json(json_extract($1,'$.source'))
             AND (json_type(outcome_json,'$.intent.producer_id')='text'
               OR json_extract(outcome_json,'$.intent.route')='download'
               OR (json_extract(outcome_json,'$.intent.route')='text'
                 AND json_type(outcome_json,'$.intent.preparation_failed') IS NULL
                 AND json_extract(outcome_json,'$.intent.issued_at_ms')>json_extract($1,'$.text_since_ms')))
             ORDER BY created_at_ms DESC,request_id DESC LIMIT 1"
        }
        IntentAccess::Operation { id } if uuid(&id) => {
            body["id"] = id.into();
            "json_extract(outcome_json,'$.intent.id')=json_extract($1,'$.id')"
        }
        IntentAccess::Request { request_id } if uuid(&request_id) => {
            body["request_id"] = request_id.into();
            "request_id=json_extract($1,'$.request_id')"
        }
        IntentAccess::Reserve { request_id, intent }
            if uuid(&request_id)
                && uuid(&intent.id)
                && super::subtitle_translation::valid_digest(&intent.digest)
                && intent.issued_at_ms == now_ms
                && intent.producer_id.is_none()
                && !intent.viewer_released
                && intent.preparation.is_none()
                && intent.preparation_failed.is_none()
                && intent.audio_fallback.as_ref().is_none_or(|fallback| {
                    intent.route == IntentRoute::Text
                        && (0..=255).contains(&fallback.track_index)
                        && super::subtitle_translation::valid_digest(&fallback.speech_profile_id)
                })
                && intent.track_index >= 0
                && match intent.route {
                    IntentRoute::Audio => intent.track_index <= 255,
                    IntentRoute::Text => intent.track_index <= 1023,
                    IntentRoute::Download => true,
                }
                && intent.stored_track_id.as_ref().is_none_or(|id| {
                    intent.route == IntentRoute::Download && !id.is_empty() && id.len() <= 128
                })
                && intent.text_input_sha256.as_deref().is_none_or(|digest| {
                    intent.route == IntentRoute::Text
                        && super::subtitle_translation::valid_digest(digest)
                })
                && (0..=14_400_000).contains(&intent.position_ms)
                && intent
                    .language
                    .as_ref()
                    .is_none_or(|language| language.len() <= 16)
                && intent.playback_id.as_deref().is_none_or(uuid)
                && intent
                    .speech_profile_id
                    .as_deref()
                    .is_none_or(super::subtitle_translation::valid_digest) =>
        {
            intent.source.validate()?;
            body["request_id"] = request_id.into();
            body["intent"] = json!(intent);
            store.queue_sql(
                r#"INSERT INTO subtitle_translation_requests(user_id,request_id,body_digest,outcome_json,created_at_ms,expires_at_ms)
 SELECT json_extract($1,'$.user_id'),json_extract($1,'$.request_id'),json_extract($1,'$.intent.digest'),
   json_object('kind','ai_subtitle_intent','intent',json(json_extract($1,'$.intent'))),
   json_extract($1,'$.now_ms'),json_extract($1,'$.now_ms')+604800000
 WHERE EXISTS(SELECT 1 FROM files WHERE id=json_extract($1,'$.intent.source.file_id')
    AND size=json_extract($1,'$.intent.source.source_size') AND mtime=json_extract($1,'$.intent.source.source_mtime'))
   AND EXISTS(SELECT 1 FROM users WHERE id=json_extract($1,'$.user_id'))
   AND (SELECT count(*) FROM subtitle_translation_requests)<16352
   AND (SELECT count(*) FROM subtitle_translation_requests WHERE user_id=json_extract($1,'$.user_id'))<1016
   AND (SELECT COALESCE(sum(length(CAST(outcome_json AS BLOB))),0) FROM subtitle_translation_requests)+2048<8323072
   AND (SELECT COALESCE(sum(length(CAST(outcome_json AS BLOB))),0) FROM subtitle_translation_requests WHERE user_id=json_extract($1,'$.user_id'))+2048<507904
 ON CONFLICT(user_id,request_id) DO NOTHING"#.into(),
                encode(&body)?, true, false,
            ).await?;
            "request_id=json_extract($1,'$.request_id')"
        }
        IntentAccess::MoveTextViewer {
            id,
            playback_id,
            position_ms,
        } if uuid(&id) && uuid(&playback_id) && (0..=14_400_000).contains(&position_ms) => {
            body["id"] = id.into();
            body["playback"] = playback_id.into();
            body["position_ms"] = position_ms.into();
            store.queue_sql(format!(
                "UPDATE subtitle_translation_requests
                 SET outcome_json=json_set(outcome_json,'$.intent.position_ms',json_extract($1,'$.position_ms'))
                 WHERE {INTENT_RECEIPT} AND user_id=json_extract($1,'$.user_id')
                 AND expires_at_ms>json_extract($1,'$.now_ms')
                 AND json_extract(outcome_json,'$.intent.id')=json_extract($1,'$.id')
                 AND json_extract(outcome_json,'$.intent.route')='text'
                 AND json_extract(outcome_json,'$.intent.position_ms')<>json_extract($1,'$.position_ms')
                 AND COALESCE(json_extract(outcome_json,'$.intent.playback_id'),json_extract($1,'$.id'))=json_extract($1,'$.playback')
                 AND json_extract(outcome_json,'$.intent.viewer_released') IS NOT 1
                 AND (json_extract(outcome_json,'$.intent.producer_id') IS NULL
                   OR EXISTS(SELECT 1 FROM background_job_waiters w
                   WHERE w.request_scope='subtitle-text-user:' || json_extract($1,'$.user_id')
                     AND w.request_id=json_extract($1,'$.id')
                     AND w.job_id=json_extract(outcome_json,'$.intent.producer_id')
                     AND w.consumer_kind='subtitle_text_translation' AND w.state='pending'))"
            ), encode(&body)?, true, false).await?;
            "json_extract(outcome_json,'$.intent.id')=json_extract($1,'$.id')"
        }
        IntentAccess::ReleaseTextViewer { id, playback_id } if uuid(&id) && uuid(&playback_id) => {
            body["id"] = id.into();
            body["playback"] = playback_id.into();
            // Before the producer exists there is no waiter to hand over; the
            // receipt remembers the release for whoever links the producer.
            store.queue_sql(format!(
                "UPDATE subtitle_translation_requests
                 SET outcome_json=json_set(outcome_json,'$.intent.viewer_released',json('true'))
                 WHERE {INTENT_RECEIPT} AND user_id=json_extract($1,'$.user_id')
                 AND json_extract(outcome_json,'$.intent.id')=json_extract($1,'$.id')
                 AND json_extract(outcome_json,'$.intent.route')='text'
                 AND json_extract(outcome_json,'$.intent.producer_id') IS NULL
                 AND COALESCE(json_extract(outcome_json,'$.intent.playback_id'),json_extract($1,'$.id'))=json_extract($1,'$.playback')"
            ), encode(&body)?, true, false).await?;
            // Keep the pending worker interest, its original owner and deadline. The
            // same receipt still replays the producer, but no longer holds a viewer slot.
            store.queue_sql(format!(
                "UPDATE background_job_waiters AS w SET consumer_kind='subtitle_text_finish',
                   updated_at_ms=json_extract($1,'$.now_ms')
                 WHERE w.request_scope='subtitle-text-user:' || json_extract($1,'$.user_id')
                   AND w.request_id=json_extract($1,'$.id')
                   AND w.consumer_kind='subtitle_text_translation' AND w.state='pending'
                   AND EXISTS(SELECT 1 FROM subtitle_translation_requests
                     WHERE {INTENT_RECEIPT} AND user_id=json_extract($1,'$.user_id')
                     AND expires_at_ms>json_extract($1,'$.now_ms')
                     AND json_extract(outcome_json,'$.intent.route')='text'
                     AND json_extract(outcome_json,'$.intent.id')=w.request_id
                     AND json_extract(outcome_json,'$.intent.producer_id')=w.job_id
                     AND COALESCE(json_extract(outcome_json,'$.intent.playback_id'),w.request_id)=json_extract($1,'$.playback'))"
            ), encode(&body)?, true, false).await?;
            "json_extract(outcome_json,'$.intent.id')=json_extract($1,'$.id')"
        }
        IntentAccess::Link { id, producer_id } if uuid(&id) && uuid(&producer_id) => {
            body["id"] = id.into();
            body["producer_id"] = producer_id.into();
            store.queue_sql(format!(
                "UPDATE subtitle_translation_requests
                 SET outcome_json=json_set(outcome_json,'$.intent.producer_id',json_extract($1,'$.producer_id'))
                 WHERE {INTENT_RECEIPT} AND user_id=json_extract($1,'$.user_id')
                 AND json_extract(outcome_json,'$.intent.id')=json_extract($1,'$.id')
                 AND json_extract(outcome_json,'$.intent.route') IN ('audio','text')
                 AND json_extract(outcome_json,'$.intent.producer_id') IS NULL"
            ), encode(&body)?, true, false).await?;
            "json_extract(outcome_json,'$.intent.id')=json_extract($1,'$.id') AND json_extract(outcome_json,'$.intent.producer_id')=json_extract($1,'$.producer_id')"
        }
        IntentAccess::PrepareText {
            id,
            owner,
            until_ms,
        } if uuid(&id) && uuid(&owner) && until_ms > now_ms => {
            body["id"] = id.into();
            body["preparation"] = json!(TextPreparation { owner, until_ms });
            store.queue_sql(format!(
                "UPDATE subtitle_translation_requests
                 SET outcome_json=json_set(outcome_json,'$.intent.preparation',json(json_extract($1,'$.preparation')))
                 WHERE {INTENT_RECEIPT} AND user_id=json_extract($1,'$.user_id')
                 AND json_extract(outcome_json,'$.intent.id')=json_extract($1,'$.id')
                 AND json_extract(outcome_json,'$.intent.route')='text'
                 AND json_extract(outcome_json,'$.intent.producer_id') IS NULL
                 AND json_type(outcome_json,'$.intent.preparation_failed') IS NULL
                 AND (json_type(outcome_json,'$.intent.preparation') IS NULL
                   OR json_extract(outcome_json,'$.intent.preparation.until_ms')<=json_extract($1,'$.now_ms')
                   OR json_extract(outcome_json,'$.intent.preparation.owner')=json_extract($1,'$.preparation.owner'))"
            ), encode(&body)?, true, false).await?;
            "json_extract(outcome_json,'$.intent.id')=json_extract($1,'$.id')"
        }
        IntentAccess::FailText { id, code }
            if uuid(&id) && !code.is_empty() && code.len() <= 64 =>
        {
            body["id"] = id.into();
            body["code"] = code.into();
            store.queue_sql(format!(
                "UPDATE subtitle_translation_requests
                 SET outcome_json=json_set(outcome_json,'$.intent.preparation_failed',json_extract($1,'$.code'))
                 WHERE {INTENT_RECEIPT} AND user_id=json_extract($1,'$.user_id')
                 AND json_extract(outcome_json,'$.intent.id')=json_extract($1,'$.id')
                 AND json_extract(outcome_json,'$.intent.route')='text'
                 AND json_extract(outcome_json,'$.intent.producer_id') IS NULL"
            ), encode(&body)?, true, false).await?;
            "json_extract(outcome_json,'$.intent.id')=json_extract($1,'$.id')"
        }
        IntentAccess::FallBackToAudio { id, producer_id } if uuid(&id) && uuid(&producer_id) => {
            body["id"] = id.into();
            body["producer_id"] = producer_id.into();
            store.queue_sql(format!(
                "UPDATE subtitle_translation_requests
                 SET outcome_json=json_set(json_remove(outcome_json,'$.intent.preparation','$.intent.text_input_sha256','$.intent.preparation_failed'),
                   '$.intent.route','audio','$.intent.language',NULL,
                   '$.intent.track_index',json_extract(outcome_json,'$.intent.audio_fallback.track_index'),
                   '$.intent.speech_profile_id',json_extract(outcome_json,'$.intent.audio_fallback.speech_profile_id'),
                   '$.intent.producer_id',json_extract($1,'$.producer_id'))
                 WHERE {INTENT_RECEIPT} AND user_id=json_extract($1,'$.user_id')
                 AND json_extract(outcome_json,'$.intent.id')=json_extract($1,'$.id')
                 AND json_extract(outcome_json,'$.intent.route')='text'
                 AND json_type(outcome_json,'$.intent.audio_fallback')='object'
                 AND json_extract(outcome_json,'$.intent.producer_id') IS NULL"
            ), encode(&body)?, true, false).await?;
            "json_extract(outcome_json,'$.intent.id')=json_extract($1,'$.id') AND json_extract(outcome_json,'$.intent.producer_id')=json_extract($1,'$.producer_id')"
        }
        _ => return Err(invalid()),
    };
    let rows = store
        .queue_sql(
            format!("{READ} AND {INTENT_RECEIPT} AND {condition}"),
            encode(&body)?,
            false,
            true,
        )
        .await?;
    rows.first().map(|row| decode(row)).transpose()
}

pub enum JoiningWork<'a> {
    Audio(&'a str),
    Text(&'a JobPayload),
}

/// Non-terminal AI work this user is waiting on, text requests still being
/// prepared included. Exclude only the producer that the proposed start would
/// actually join.
pub(super) async fn active_work<T: QueueSql>(
    store: &T,
    user_id: i64,
    joining: Option<JoiningWork<'_>>,
    now_ms: i64,
) -> Result<i64, StoreError> {
    let invalid = || StoreError::Task("invalid AI subtitle work query".into());
    if user_id <= 0 || now_ms < 0 {
        return Err(invalid());
    }
    let mut body = json!({"user_id":user_id,"now_ms":now_ms,
        "text_since_ms":now_ms - TEXT_PREPARATION_MS});
    let text_job = match joining {
        Some(JoiningWork::Audio(id)) if id.len() <= 128 => {
            body["audio"] = id.into();
            "NULL"
        }
        Some(JoiningWork::Text(payload @ JobPayload::SubtitleTextTranslateArtifact { .. })) => {
            payload.validate()?;
            body["payload"] = json!(payload);
            body["key"] = format!(
                "subtitle-text:{}",
                super::subtitle_translation::digest(payload)?
            )
            .into();
            concat!("COALESCE(", super::background_jobs::text_join_job!(),
                ",(SELECT id FROM background_jobs WHERE dedupe_key=json_extract(body,'$.key')
                 AND state IN ('queued','running') AND payload_json=json_extract(body,'$.payload') LIMIT 1))")
        }
        None => "NULL",
        _ => return Err(invalid()),
    };
    let count = active_ai_work!(
        "json_extract(body,'$.user_id')",
        "json_extract(body,'$.now_ms')",
        "json_extract(body,'$.audio')",
        "text_job"
    );
    let rows = store
        .queue_sql(
            format!(
                "WITH request(body) AS (VALUES($1)), candidate AS MATERIALIZED
                 (SELECT body,{text_job} AS text_job FROM request)
                 SELECT json_object('count',{count}
                  +(SELECT count(*) FROM subtitle_translation_requests
                    WHERE {INTENT_RECEIPT} AND user_id=json_extract(body,'$.user_id')
                    AND expires_at_ms>json_extract(body,'$.now_ms')
                    AND json_extract(outcome_json,'$.intent.route')='text'
                    AND json_extract(outcome_json,'$.intent.producer_id') IS NULL
                    AND json_type(outcome_json,'$.intent.preparation_failed') IS NULL
                    AND json_extract(outcome_json,'$.intent.viewer_released') IS NOT 1
                    AND json_extract(outcome_json,'$.intent.issued_at_ms')>json_extract(body,'$.text_since_ms'))) AS result_json FROM candidate"
            ),
            encode(&body)?,
            false,
            true,
        )
        .await?;
    let value: serde_json::Value = rows
        .first()
        .map(|row| decode(row))
        .transpose()?
        .ok_or_else(|| StoreError::Task("AI subtitle work count missing".into()))?;
    value["count"]
        .as_i64()
        .ok_or_else(|| StoreError::Task("AI subtitle work count invalid".into()))
}
