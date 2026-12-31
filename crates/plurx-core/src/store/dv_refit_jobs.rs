//! F+ curve fits for Profile 7 FEL titles (`docs/streaming/FEL-RPU-REFIT-BUILD.md`
//! §3.3–3.5): the `dv_refit` job's demand, its fenced publication, the
//! terminal outcome of each fit identity, and the curve tables copy-path
//! serving reads.
//!
//! What is replicated is only what serving and the operator need: the title
//! row, each scene's span, the served coefficients as the quantised integers
//! `apply_to_rpu` writes, why a scene keeps identity, and its held-out error
//! numbers. A title is published in one replicated write bounded by
//! [`MAX_PUBLISH_BYTES`]; the statistics the fit was solved from stay in the
//! node-local spool of the node that decoded the title.
//!
//! Each curve table is named by its curve digest. Publication makes the new
//! table current and the file's previous one superseded; a superseded table
//! stays addressable by digest for [`RETAIN_SUPERSEDED_MS`], so a session can
//! stay pinned to the table it started with on any node.
//!
//! One implementation serves both catalogues through the queue's SQL bridge,
//! and the schema is installed the same way on each: one SQLite migration
//! step, and an idempotent, shape-verified install on hiqlite.
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use super::background_jobs::{
    decode, digest, encode, identifier, JobPublishOutcome, JobToken, QueueSql,
};
use crate::error::StoreError;
use crate::transcode::{
    dv_processing::{dv_title_pairing_identity, el_pairing_refusal_message, DvTitlePairing},
    dv_refit::{QuantisedCurves, ServableCurves, FIT_VERSION},
    dv_refit_quick::outranked_by,
};

pub(crate) const SCHEMA: &str = include_str!("dv_refit_jobs.sql");
/// Version 2: publication and prune reach expired scenes from their tables
/// by key (SQLite v156).
pub(crate) const MIGRATION_V2: &str = include_str!("dv_refit_jobs_v2.sql");
pub const SQLITE_INTRODUCED_SCHEMA: i64 = 134;
/// The extension generation this binary installs.
pub(crate) const VERSION: i64 = 2;
pub(crate) const SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name GLOB 'background_dv_refit_*' AND sql IS NOT NULL ORDER BY name";
/// The marker's generation, which must match the shape's.
pub(crate) const MARKER_SQL: &str =
    "SELECT version AS count FROM background_dv_refit_schema WHERE singleton=1";
/// The objects the extension's triggers reference.
const DEPENDENCIES: &str = "CREATE TABLE files(id INTEGER PRIMARY KEY,path TEXT,size INTEGER,mtime INTEGER); \
     CREATE TABLE background_jobs(id TEXT,kind TEXT,state TEXT,dedupe_key TEXT,payload_json TEXT,last_error_code TEXT,claim_id TEXT,result_ref TEXT,owner_node_id TEXT,owner_boot_id TEXT,lease_expires_ms INTEGER,revision INTEGER,updated_at_ms INTEGER); \
     CREATE TABLE background_job_commands(id TEXT,operation TEXT,request_json TEXT,result_json TEXT); \
     CREATE TABLE background_job_waiters(job_id TEXT,state TEXT,result_ref TEXT,updated_at_ms INTEGER);";

/// Bound on one publication's request body. A hiqlite write is one Raft
/// entry, and the WAL refuses an entry above 16 MiB by restarting the node.
/// A scene costs about 1.2 KB with served coefficients, so this holds some
/// 10,000 fitted scenes; a title beyond it fails rather than splitting.
pub const MAX_PUBLISH_BYTES: usize = 12 * 1024 * 1024;
/// Bound on a title's scenes. A three-hour title at 24 fps whose scenes are
/// pooled to at least 24 frames has under 11,000.
pub const MAX_SCENES: usize = 16_384;
pub const MAX_REASON_BYTES: usize = 1024;
/// How long a superseded curve table stays addressable by its digest.
pub const RETAIN_SUPERSEDED_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// `f64` carried as the decimal text Rust writes (`{:e}`, the shortest text
/// that parses back to the same value) and parses: through a JSON request,
/// a TEXT column and back, bit for bit, whatever the JSON parser does with
/// numbers.
pub mod decimal {
    use serde::{de::Error, Deserialize, Deserializer, Serializer};

    pub fn text(v: f64) -> String {
        format!("{v:e}")
    }

    pub fn parse(text: &str) -> Option<f64> {
        (text.len() <= 64)
            .then(|| text.parse::<f64>().ok())
            .flatten()
            .filter(|v| v.is_finite())
    }

    pub fn serialize<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&text(*v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        let text = String::deserialize(d)?;
        parse(&text).ok_or_else(|| D::Error::custom("not a finite decimal"))
    }

    pub mod option {
        use serde::{de::Error, Deserialize, Deserializer, Serializer};

        pub fn serialize<S: Serializer>(v: &Option<f64>, s: S) -> Result<S::Ok, S::Error> {
            match v {
                Some(v) => s.serialize_some(&super::text(*v)),
                None => s.serialize_none(),
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
            Option::<String>::deserialize(d)?
                .map(|text| {
                    super::parse(&text).ok_or_else(|| D::Error::custom("not a finite decimal"))
                })
                .transpose()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefitVerdict {
    /// At least one scene serves fitted curves.
    Fitted,
    /// Every scene serves identity curves, for the recorded reason.
    Identity,
    /// The helper refused the title for its content (exit 3, one stderr
    /// line), or because its layers do not pair (exit 4, a reason starting
    /// `dv_el_pairing_refused: `), recorded so the title is not decoded again
    /// until its identity changes. Only a content refusal lets a disk
    /// conversion discard the enhancement layer.
    Refused,
}

/// A curve table's title row, without its scenes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefitTitle {
    pub file_id: i64,
    pub source_size: i64,
    pub source_mtime: i64,
    /// The selected video stream the helper decoded.
    pub video_index: i64,
    /// The title-scan generation it was read under. Not part of the fit's
    /// identity: a newer generation that selects the same stream of the same
    /// source only moves this ([`rebind`]).
    pub probe_revision: i64,
    /// The refit mode and the decoder ABI it ran on (`ToolSet::refit_helper_identity`).
    pub helper_identity: String,
    pub fit_version: String,
    /// Names the served curve set (FEL-RPU-REFIT-BUILD.md §3.5): sha256 over
    /// the scenes' spans and quantised coefficients.
    pub curve_digest: String,
    pub verdict: RefitVerdict,
    /// Why the title serves identity, or was refused. `None` when fitted.
    pub reason: Option<String>,
    /// 1 − served/identity pooled held-out squared error, when measurable.
    #[serde(with = "decimal::option")]
    pub gain: Option<f64>,
    pub scene_count: i64,
    pub frames: i64,
}

impl RefitTitle {
    pub fn valid(&self) -> bool {
        self.file_id > 0
            && self.source_size >= 0
            && self.source_mtime >= 0
            && (0..=255).contains(&self.video_index)
            && self.probe_revision > 0
            && digest(&self.helper_identity)
            && valid_fit_version(&self.fit_version)
            && digest(&self.curve_digest)
            && (self.verdict == RefitVerdict::Fitted) == self.reason.is_none()
            && self.reason.as_deref().is_none_or(valid_reason)
            && self.gain.is_none_or(f64::is_finite)
            && (0..=MAX_SCENES as i64).contains(&self.scene_count)
            && self.frames >= 0
            && (self.verdict != RefitVerdict::Refused || self.scene_count == 0)
    }

    /// What this record proves about the layer pairing of one source's video
    /// stream, for this node's helper. Only a pass that paired exactly the
    /// pictures the complete title scan counted (`decoded_frames`) proves the
    /// title; a content refusal says nothing about pairing.
    /// Only the current full fit counts: a quick fit decodes a sample of the
    /// title yet records every frame.
    pub fn pairing(
        &self,
        source_size: i64,
        source_mtime: i64,
        video_index: i64,
        helper_identity: &str,
        decoded_frames: Option<u64>,
    ) -> DvTitlePairing {
        if (self.source_size, self.source_mtime, self.video_index)
            != (source_size, source_mtime, video_index)
            || self.helper_identity != helper_identity
            || self.fit_version != FIT_VERSION
        {
            return DvTitlePairing::Unproven;
        }
        if self.verdict == RefitVerdict::Refused {
            return self
                .reason
                .as_deref()
                .and_then(el_pairing_refusal_message)
                .map_or(DvTitlePairing::Unproven, |reason| DvTitlePairing::Refused {
                    reason: reason.to_owned(),
                });
        }
        if self.frames <= 0 || u64::try_from(self.frames).ok() != decoded_frames {
            return DvTitlePairing::Unproven;
        }
        DvTitlePairing::Proven {
            identity: dv_title_pairing_identity(
                self.source_size,
                self.source_mtime,
                self.video_index,
                &self.helper_identity,
                self.frames,
                &self.curve_digest,
            ),
        }
    }
}

/// One scene of a curve table as stored and replicated.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefitSceneRow {
    pub first_frame: i64,
    pub frames: i64,
    pub first_pts: i64,
    /// The scene's last frame's presentation time plus its duration.
    pub end_pts: i64,
    /// `num/den` of the stream's time base, as the helper reported it.
    pub time_base: String,
    /// The served coefficients (numerators over 2^23), or `None` for
    /// identity. Only a fitted title serves any.
    pub coefficients: Option<QuantisedCurves>,
    /// Why the scene's own curves were not usable; `None` when they passed.
    pub reason: Option<String>,
    /// Held-out squared error of the identity curves, in 12-bit codes².
    #[serde(with = "decimal")]
    pub identity_error: f64,
    /// Held-out squared error of the scene's own curves, when they passed.
    #[serde(with = "decimal::option")]
    pub fitted_error: Option<f64>,
    /// 1 − fitted/identity on the held-out samples, when the curves passed.
    #[serde(with = "decimal::option")]
    pub gain: Option<f64>,
}

impl RefitSceneRow {
    pub fn valid(&self) -> bool {
        self.first_frame >= 0
            && self.frames > 0
            && self.end_pts > self.first_pts
            && valid_time_base(&self.time_base)
            && self.reason.as_deref().is_none_or(valid_reason)
            && !(self.coefficients.is_some() && self.reason.is_some())
            && self.reason.is_some() == self.fitted_error.is_none()
            && self.fitted_error.is_some() == self.gain.is_some()
            && self.identity_error.is_finite()
            && self
                .coefficients
                .as_ref()
                .is_none_or(|q| ServableCurves::from_quantised(q).is_ok())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishRefitJob {
    pub token: JobToken,
    pub title: RefitTitle,
    pub scenes: Vec<RefitSceneRow>,
    pub now_ms: i64,
}

impl PublishRefitJob {
    /// Everything about the publication that does not depend on the store:
    /// the rows agree with each other and with their digest, every served
    /// table loads back, and the whole request fits one replicated write.
    /// An error here is deterministic: the same rows fail again.
    pub fn check(&self) -> Result<(), String> {
        let title = &self.title;
        if self.now_ms < 0 || !title.valid() {
            return Err("invalid F+ title row".into());
        }
        if self.scenes.len() as i64 != title.scene_count
            || self.scenes.iter().map(|s| s.frames).sum::<i64>() != title.frames
        {
            return Err("the F+ scenes disagree with their title".into());
        }
        if let Some(scene) = self.scenes.iter().find(|s| !s.valid()) {
            return Err(format!(
                "invalid F+ scene row at frame {}",
                scene.first_frame
            ));
        }
        if title.verdict != RefitVerdict::Fitted
            && self.scenes.iter().any(|s| s.coefficients.is_some())
        {
            return Err("an identity title serves no curves".into());
        }
        for (i, pair) in self.scenes.windows(2).enumerate() {
            let (a, b) = (&pair[0], &pair[1]);
            if b.first_frame != a.first_frame + a.frames
                || b.first_pts <= a.first_pts
                || b.time_base != a.time_base
            {
                return Err(format!("F+ scenes {i} and {} are not contiguous", i + 1));
            }
        }
        if self.scenes.first().is_some_and(|s| s.first_frame != 0) {
            return Err("F+ scenes do not start at the title's first frame".into());
        }
        let recomputed =
            crate::transcode::dv_refit_title::curve_digest(self.scenes.iter().map(|s| {
                crate::transcode::dv_refit_title::DigestScene {
                    first_frame: s.first_frame as u64,
                    frames: s.frames as u64,
                    first_pts: s.first_pts,
                    end_pts: s.end_pts,
                    time_base: &s.time_base,
                    coefficients: s.coefficients.as_ref(),
                }
            }));
        if recomputed != title.curve_digest {
            return Err("the F+ curve digest does not name these rows".into());
        }
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?.len();
        if bytes > MAX_PUBLISH_BYTES {
            return Err(format!(
                "the F+ table is {bytes} bytes, over the {MAX_PUBLISH_BYTES}-byte publication bound"
            ));
        }
        Ok(())
    }
}

/// Which way one demand page walks the titles that need a fit. Neither walk
/// selects different titles: both reach every demanded title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefitWalk {
    /// By file, after this file ID: the maintenance walk.
    Files { after_file_id: i64 },
    /// Most recently played, added or replaced first, after this position.
    Recent { after: Option<RecentPosition> },
}

/// A title's place in [`RefitWalk::Recent`]: its `recent_at`, then its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecentPosition {
    pub recent_at: i64,
    pub file_id: i64,
}

impl RefitDemand {
    pub fn recent_position(&self) -> RecentPosition {
        RecentPosition {
            recent_at: self.recent_at,
            file_id: self.file_id,
        }
    }
}

/// A Profile 7 FEL title whose complete title facts are published and whose
/// current fit, or terminal outcome, is missing or was read under an older
/// title-scan generation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefitDemand {
    pub file_id: i64,
    pub source_size: i64,
    pub source_mtime: i64,
    /// The title scan's demand generation: it moves with every fresh probe,
    /// source change and scanner rebind.
    pub probe_revision: i64,
    pub probe_json: String,
    /// When the title was last played by anyone, added, or its file replaced,
    /// whichever is latest, in Unix seconds.
    pub recent_at: i64,
    /// The video stream of the file's current table for this source, helper
    /// and fit version, when there is one (its generation is older).
    pub stored_video_index: Option<i64>,
    /// Identities of this source, helper and fit version that ended
    /// terminally (failed, or cancelled), with their video streams.
    #[serde(default)]
    pub terminal: Vec<RefitTerminal>,
    /// The file's oldest queued `dv_refit` job of the asked fit version, else
    /// of any.
    pub queued: Option<RefitQueued>,
    /// Its oldest queued job of the quick method, whichever was asked for.
    #[serde(default)]
    pub queued_quick: Option<RefitQueued>,
    /// The title has a current table that the asked method never replaces. It
    /// is listed only so that its queued quick job can be cancelled.
    #[serde(default)]
    pub outranked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefitTerminal {
    pub identity: String,
    pub video_index: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefitQueued {
    pub job_id: String,
    /// Its dedupe key: the identity it fits.
    pub identity: String,
    /// The only node that may run it, when it was sent to one.
    #[serde(default)]
    pub target_node_id: Option<String>,
}

/// Moves a stored table's (and an identity's outcome's) title-scan
/// generation, when a newer generation selects the same video stream of the
/// same source: decision G, the probe revision matters only through them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RebindRefit {
    pub file_id: i64,
    pub source_size: i64,
    pub source_mtime: i64,
    pub video_index: i64,
    pub helper_identity: String,
    pub fit_version: String,
    /// The fit identity's dedupe key, for its outcome.
    pub identity: String,
    pub probe_revision: i64,
}

/// What the Developer card counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefitProgress {
    /// Profile 7 titles the FEL route has facts for, for their current source.
    pub fel_titles: i64,
    /// Of those, the ones with a current table, by verdict.
    pub fitted: i64,
    pub identity: i64,
    pub refused: i64,
    /// Titles serving a quick fit's curves while their full fit is due. They
    /// are not in the counts above.
    #[serde(default)]
    pub quick: i64,
}

/// One scene of a curve table, as copy-path serving applies it.
#[derive(Debug, Clone, PartialEq)]
pub struct RefitCurveScene {
    pub first_frame: i64,
    pub frames: i64,
    /// Scenes are keyed by their first presentation time (§3.5): a scene
    /// covers [first_ptsᵢ, first_ptsᵢ₊₁), the last one to its `end_pts`. A
    /// seek starts mid-title, so a running frame count cannot find a scene.
    pub first_pts: i64,
    pub end_pts: i64,
    pub time_base: String,
    /// The served curves, checked again as they load
    /// ([`ServableCurves::from_quantised`]), or `None` for identity. Always
    /// `None` unless the title's verdict is [`RefitVerdict::Fitted`].
    pub curves: Option<ServableCurves>,
}

/// A curve table: its title row and scenes, for the source the catalogue
/// row still describes.
#[derive(Debug, Clone, PartialEq)]
pub struct RefitCurveTable {
    pub title: RefitTitle,
    /// When the file's next table replaced this one; `None` while current.
    pub superseded_at_ms: Option<i64>,
    pub created_at_ms: i64,
    pub scenes: Vec<RefitCurveScene>,
}

fn valid_reason(reason: &str) -> bool {
    !reason.is_empty() && reason.len() <= MAX_REASON_BYTES
}

pub fn valid_fit_version(version: &str) -> bool {
    version.len() <= 64 && identifier(version)
}

/// `num/den`, both positive decimal integers that fit an `i32`, as libav
/// reports a stream time base.
pub fn valid_time_base(time_base: &str) -> bool {
    let positive = |part: &str| {
        !part.is_empty()
            && !part.starts_with('0')
            && part.bytes().all(|b| b.is_ascii_digit())
            && part.parse::<i32>().is_ok_and(|v| v > 0)
    };
    time_base
        .split_once('/')
        .is_some_and(|(num, den)| positive(num) && positive(den))
}

static PUBLISH_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"
WITH input AS (SELECT json($1) AS body), observation AS (
 SELECT body,job.id,job.state,job.result_ref,
 'dv-refit:'||json_extract(body,'$.token.claim_id')||':'||json_extract(body,'$.title.curve_digest') AS reference,
 EXISTS(SELECT 1 FROM background_job_attempts a WHERE a.job_id=job.id
  AND a.fence=job.fence AND a.fence=json_extract(body,'$.token.fence') AND a.claim_id=json_extract(body,'$.token.claim_id')
  AND a.owner_node_id=json_extract(body,'$.token.node_id') AND a.owner_boot_id=json_extract(body,'$.token.boot_id')) AS same_attempt,
 COALESCE(({owns}
  AND json_extract(job.payload_json,'$.source_size')=json_extract(body,'$.title.source_size')
  AND json_extract(job.payload_json,'$.source_mtime')=json_extract(body,'$.title.source_mtime')
  AND json_extract(job.payload_json,'$.video_index')=json_extract(body,'$.title.video_index')
  AND json_extract(job.payload_json,'$.probe_revision')=json_extract(body,'$.title.probe_revision')
  AND json_extract(job.payload_json,'$.helper_identity')=json_extract(body,'$.title.helper_identity')
  AND json_extract(job.payload_json,'$.fit_version')=json_extract(body,'$.title.fit_version')),0) AS owns
 FROM input LEFT JOIN background_jobs job ON job.id=json_extract(body,'$.token.job_id')
), verdict AS (
 SELECT *,CASE WHEN state='succeeded' AND same_attempt AND result_ref=reference THEN 'already_published'
 WHEN NOT owns THEN 'lost_ownership'
 WHEN EXISTS(SELECT 1 FROM background_dv_refit_titles t WHERE t.superseded_at_ms IS NULL
  AND t.file_id=json_extract(body,'$.title.file_id') AND t.source_size=json_extract(body,'$.title.source_size')
  AND t.source_mtime=json_extract(body,'$.title.source_mtime')
  AND t.fit_version=json_extract(body,'$.outranked_by')) THEN 'artifact_conflict'
 ELSE 'published' END AS outcome FROM observation
)
INSERT INTO background_job_dv_refit_commands(id,operation,request_json,result_json)
SELECT json_extract(body,'$.token.claim_id'),'publish_dv_refit',body,
 CASE WHEN outcome IN ('published','already_published') THEN json_object('outcome',outcome,'job_id',id,
 'result_ref',reference) ELSE json_object('outcome',outcome) END
FROM verdict RETURNING result_json
"#,
        owns = super::background_jobs::file_job_ownership_sql(
            "dv_refit",
            "body",
            "json_extract(body,'$.title.file_id')"
        )
    )
});

/// Only a current, complete title scan may assert FEL. A legacy recipe fact
/// is neither complete-title coverage nor evidence that every RPU was FEL.
fn fel_sql() -> String {
    let field = crate::scan::dv_title::PROBE_FIELD;
    // The F+ helper reads both layers out of one stream.
    let layers = crate::scan::dv_layers::LAYERS_FIELD;
    format!(
        "f.video_codec='hevc' AND f.dv_profile=7 AND f.dv_el_present=1 AND f.dv_rpu_present=1
 AND json_valid(f.probe_json) AND instr(f.probe_json,'{layers}')=0
 AND json_extract(f.probe_json,'$.{field}.el_kind.state')='consistent'
 AND json_extract(f.probe_json,'$.{field}.el_kind.value')='fel'"
    )
}

/// When a title was last of interest: the latest play by any user, the item's
/// addition, or its file's own modification time, which moves when a file is
/// replaced. `scanned_at` moves with every reprobe, so it only bounds an mtime
/// that lies in the future. The user join keeps the watch lookup on
/// `watch_state`'s primary key.
const RECENT_SQL: &str =
    "max(i.added_at,min(f.mtime,f.scanned_at),COALESCE((SELECT max(w.updated_at)
  FROM users u CROSS JOIN watch_state w ON w.user_id=u.id AND w.item_id=f.item_id),0))";

/// A page of Profile 7 FEL titles in `walk`'s order whose complete title facts are published and that need the job or a rebind: no current
/// table and no terminal outcome for this source, helper and fit version
/// read under the current title-scan generation, and no attempt running.
/// The complete title aggregate is a precondition, not part of the identity.
/// A title with a current table of the full method needs no quick fit, and is
/// listed for one only while a quick job left over from before is queued. A job
/// queued for the asked method is reported before one of the other's.
pub(super) async fn demands<T: QueueSql>(
    store: &T,
    helper: &str,
    fit_version: &str,
    include_all: bool,
    walk: RefitWalk,
    limit: u32,
) -> Result<Vec<RefitDemand>, StoreError> {
    let (after_file_id, after_recent, position, order) = match walk {
        RefitWalk::Files { after_file_id } => (
            after_file_id,
            None,
            "ranked.file_id>json_extract($1,'$.after')",
            "ranked.file_id",
        ),
        RefitWalk::Recent { after } => (
            after.map_or(0, |at| at.file_id),
            after.map(|at| at.recent_at),
            "(json_extract($1,'$.after_recent') IS NULL
  OR (ranked.recent_at,ranked.file_id)<(json_extract($1,'$.after_recent'),json_extract($1,'$.after')))",
            "ranked.recent_at DESC,ranked.file_id DESC",
        ),
    };
    if !digest(helper)
        || !valid_fit_version(fit_version)
        || after_file_id < 0
        || limit == 0
        || limit > 128
    {
        return Err(StoreError::Task("invalid F+ demand query".into()));
    }
    let same = |t: &str| {
        format!(
            "{t}.file_id=f.id AND {t}.source_size=f.size AND {t}.source_mtime=f.mtime
  AND {t}.helper_identity=json_extract($1,'$.helper') AND {t}.fit_version=json_extract($1,'$.fit')"
        )
    };
    let quick_job = format!(
        "FROM background_jobs j
  WHERE j.kind='dv_refit' AND j.state='queued' AND json_extract(j.payload_json,'$.file_id')=+f.id
  AND json_extract(j.payload_json,'$.fit_version')='{}'",
        crate::transcode::dv_refit_quick::QUICK_FIT_VERSION
    );
    let outranked =
        "EXISTS(SELECT 1 FROM background_dv_refit_titles t WHERE t.superseded_at_ms IS NULL
  AND t.file_id=f.id AND t.source_size=f.size AND t.source_mtime=f.mtime
  AND t.fit_version=json_extract($1,'$.outranked_by'))";
    let sql = format!(
        r#"
WITH ranked AS (SELECT f.id AS file_id,{RECENT_SQL} AS recent_at
 FROM dv_title_jobs_demand d JOIN files f ON f.id=d.file_id JOIN items i ON i.id=f.item_id
 WHERE f.video_codec='hevc' AND f.dv_profile=7 AND f.dv_el_present=1)
SELECT json_object('file_id',f.id,'recent_at',ranked.recent_at,'source_size',f.size,'source_mtime',f.mtime,'probe_revision',d.revision,
 'probe_json',f.probe_json,
 'stored_video_index',(SELECT t.video_index FROM background_dv_refit_titles t
  WHERE t.superseded_at_ms IS NULL AND {title}),
 'terminal',json((SELECT json_group_array(json_object('identity',o.identity,'video_index',o.video_index))
  FROM background_dv_refit_outcomes o WHERE {outcome})),
 'queued',json((SELECT json_object('job_id',j.id,'identity',j.dedupe_key) FROM background_jobs j
  WHERE j.kind='dv_refit' AND j.state='queued' AND json_extract(j.payload_json,'$.file_id')=+f.id
  ORDER BY json_extract(j.payload_json,'$.fit_version')=json_extract($1,'$.fit') DESC,j.created_at_ms,j.id LIMIT 1)),
 'queued_quick',json((SELECT json_object('job_id',j.id,'identity',j.dedupe_key,'target_node_id',j.target_node_id) {quick_job}
  ORDER BY j.created_at_ms,j.id LIMIT 1)),
 'outranked',json(CASE WHEN {outranked} THEN 'true' ELSE 'false' END)) AS result_json
FROM ranked JOIN files f ON f.id=ranked.file_id JOIN dv_title_jobs_demand d ON d.file_id=f.id
WHERE {position} AND {fel}
 AND (json_extract($1,'$.all')=1 OR EXISTS(SELECT 1 FROM dv_conversions disk
  WHERE disk.file_id=f.id AND disk.state IN ('queued','running')))
 AND json_type(f.probe_json,'$.{complete}')='object' AND json_extract(f.probe_json,'$.{complete}.complete')=1
 AND NOT EXISTS(SELECT 1 FROM background_dv_refit_titles t WHERE t.superseded_at_ms IS NULL AND {title}
  AND t.probe_revision=d.revision)
 AND (NOT {outranked} OR EXISTS(SELECT 1 {quick_job}))
 AND NOT EXISTS(SELECT 1 FROM background_dv_refit_outcomes o WHERE {outcome} AND o.probe_revision=d.revision)
 AND NOT EXISTS(SELECT 1 FROM background_jobs j WHERE j.kind='dv_refit' AND j.state IN ('running','cancelling')
  AND json_extract(j.payload_json,'$.file_id')=+f.id)
ORDER BY {order} LIMIT json_extract($1,'$.limit')
"#,
        title = same("t"),
        outcome = same("o"),
        fel = fel_sql(),
        complete = crate::scan::dv_title::PROBE_FIELD,
    );
    let rows = store
        .queue_sql(
            sql,
            encode(&serde_json::json!({"helper":helper,"fit":fit_version,"outranked_by":outranked_by(fit_version),"all":include_all,"after":after_file_id,"after_recent":after_recent,"limit":limit}))?,
            false,
            true,
        )
        .await?;
    rows.iter().map(|row| decode(row)).collect()
}

/// Publish the title's whole curve table under the running attempt's token,
/// in one replicated write, and settle the job. A quick fit never replaces a
/// current table of the full method for the same source: that is refused as
/// an artifact conflict, and the job stays the attempt's to settle.
pub(super) async fn publish<T: QueueSql>(
    store: &T,
    input: PublishRefitJob,
) -> Result<JobPublishOutcome, StoreError> {
    input.token.validate()?;
    input
        .check()
        .map_err(|error| StoreError::Task(format!("invalid F+ publication: {error}")))?;
    let outranked_by = outranked_by(&input.title.fit_version);
    let mut body = serde_json::to_value(input).map_err(|e| StoreError::Task(e.to_string()))?;
    body["outranked_by"] = outranked_by.into();
    let rows = store
        .queue_sql(PUBLISH_SQL.clone(), encode(&body)?, true, true)
        .await?;
    decode(
        rows.first()
            .ok_or_else(|| StoreError::Task("no F+ publication verdict".into()))?,
    )
}

async fn command<T: QueueSql>(
    store: &T,
    operation: &str,
    body: serde_json::Value,
) -> Result<(), StoreError> {
    let mut body = body;
    body["id"] = uuid::Uuid::new_v4().to_string().into();
    body["operation"] = operation.into();
    store
        .queue_sql(
            "INSERT INTO background_job_dv_refit_commands(id,operation,request_json,result_json)
SELECT json_extract($1,'$.id'),json_extract($1,'$.operation'),json($1),'{}' RETURNING 'true' AS result_json"
                .into(),
            encode(&body)?,
            true,
            true,
        )
        .await?;
    Ok(())
}

pub(super) async fn rebind<T: QueueSql>(store: &T, input: RebindRefit) -> Result<(), StoreError> {
    if input.file_id <= 0
        || !(0..=255).contains(&input.video_index)
        || input.probe_revision <= 0
        || !digest(&input.helper_identity)
        || !valid_fit_version(&input.fit_version)
        || input.identity.is_empty()
        || input.identity.len() > 128
    {
        return Err(StoreError::Task("invalid F+ rebind".into()));
    }
    command(
        store,
        "rebind_dv_refit",
        serde_json::to_value(input).map_err(|e| StoreError::Task(e.to_string()))?,
    )
    .await
}

/// Drops curve tables superseded more than [`RETAIN_SUPERSEDED_MS`] before
/// `now_ms`, and outcomes of sources the catalogue no longer has.
pub(super) async fn prune<T: QueueSql>(store: &T, now_ms: i64) -> Result<(), StoreError> {
    if now_ms < 0 {
        return Err(StoreError::Task("invalid F+ prune".into()));
    }
    command(
        store,
        "prune_dv_refit",
        serde_json::json!({"now_ms": now_ms}),
    )
    .await
}

pub(super) async fn progress<T: QueueSql>(store: &T) -> Result<RefitProgress, StoreError> {
    let sql = format!(
        r#"
SELECT json_object('fel_titles',count(*),
 'fitted',COALESCE(sum(t.verdict='fitted' AND t.fit_version<>'{quick}'),0),
 'identity',COALESCE(sum(t.verdict='identity' AND t.fit_version<>'{quick}'),0),
 'refused',COALESCE(sum(t.verdict='refused'),0),
 'quick',COALESCE(sum(t.verdict='fitted' AND t.fit_version='{quick}'),0)) AS result_json
FROM files f LEFT JOIN background_dv_refit_titles t ON t.file_id=f.id AND t.superseded_at_ms IS NULL
 AND t.source_size=f.size AND t.source_mtime=f.mtime
WHERE {fel} AND json_type($1)='object'
"#,
        fel = fel_sql(),
        quick = crate::transcode::dv_refit_quick::QUICK_FIT_VERSION,
    );
    let rows = store.queue_sql(sql, "{}".into(), false, false).await?;
    rows.first()
        .map(|row| decode(row))
        .transpose()
        .map(Option::unwrap_or_default)
}

/// The file's current curve table, for the source its row still describes.
pub(super) async fn curves<T: QueueSql>(
    store: &T,
    file_id: i64,
) -> Result<Option<RefitCurveTable>, StoreError> {
    if file_id <= 0 {
        return Err(StoreError::Task("invalid F+ curve lookup".into()));
    }
    table(store, file_id, None).await
}

/// The current table's title row alone, for the source the file still
/// describes: what a start reads without loading thousands of scenes. Read
/// from this node's replica, because it only describes the title.
pub(super) async fn title<T: QueueSql>(
    store: &T,
    file_id: i64,
) -> Result<Option<RefitTitle>, StoreError> {
    if file_id <= 0 {
        return Err(StoreError::Task("invalid F+ title lookup".into()));
    }
    let rows = store
        .queue_sql(
            r#"
SELECT json_object('file_id',t.file_id,'source_size',t.source_size,'source_mtime',t.source_mtime,
 'video_index',t.video_index,'probe_revision',t.probe_revision,'helper_identity',t.helper_identity,
 'fit_version',t.fit_version,'curve_digest',t.curve_digest,'verdict',t.verdict,'reason',t.reason,
 'gain',t.gain,'scene_count',t.scene_count,'frames',t.frames) AS result_json
FROM background_dv_refit_titles t JOIN files f ON f.id=t.file_id AND f.size=t.source_size AND f.mtime=t.source_mtime
WHERE t.file_id=json_extract($1,'$.file_id') AND t.superseded_at_ms IS NULL
"#
            .into(),
            encode(&serde_json::json!({"file_id": file_id}))?,
            false,
            false,
        )
        .await?;
    rows.first().map(|row| decode(row)).transpose()
}

/// One of the file's curve tables by digest, current or superseded within
/// [`RETAIN_SUPERSEDED_MS`], for the source its row still describes.
pub(super) async fn curves_by_digest<T: QueueSql>(
    store: &T,
    file_id: i64,
    curve_digest: &str,
) -> Result<Option<RefitCurveTable>, StoreError> {
    if file_id <= 0 || !digest(curve_digest) {
        return Err(StoreError::Task("invalid F+ curve lookup".into()));
    }
    table(store, file_id, Some(curve_digest)).await
}

/// Scenes are in presentation order and carry curves only when the title
/// serves them. Read with the authority's consistency: a follower's local
/// copy may still hold a table publication has already superseded.
async fn table<T: QueueSql>(
    store: &T,
    file_id: i64,
    curve_digest: Option<&str>,
) -> Result<Option<RefitCurveTable>, StoreError> {
    let rows = store
        .queue_sql(
            r#"
SELECT json_object('title',json_object('file_id',t.file_id,'source_size',t.source_size,
  'source_mtime',t.source_mtime,'video_index',t.video_index,'probe_revision',t.probe_revision,
  'helper_identity',t.helper_identity,'fit_version',t.fit_version,'curve_digest',t.curve_digest,
  'verdict',t.verdict,'reason',t.reason,'gain',t.gain,'scene_count',t.scene_count,'frames',t.frames),
 'superseded_at_ms',t.superseded_at_ms,'created_at_ms',t.created_at_ms,
 'scene',CASE WHEN s.scene_index IS NULL THEN NULL ELSE json_object('index',s.scene_index,
  'first_frame',s.first_frame,'frames',s.frames,'first_pts',s.first_pts,'end_pts',s.end_pts,'time_base',s.time_base,
  'coefficients',CASE WHEN t.verdict='fitted' AND s.coefficients IS NOT NULL THEN json(s.coefficients) END) END) AS result_json
FROM background_dv_refit_titles t JOIN files f ON f.id=t.file_id AND f.size=t.source_size AND f.mtime=t.source_mtime
LEFT JOIN background_dv_refit_scenes s ON s.file_id=t.file_id AND s.curve_digest=t.curve_digest
WHERE t.file_id=json_extract($1,'$.file_id')
 AND CASE WHEN json_extract($1,'$.digest') IS NULL THEN t.superseded_at_ms IS NULL
  ELSE t.curve_digest=json_extract($1,'$.digest') END
ORDER BY s.scene_index
"#
            .into(),
            encode(&serde_json::json!({"file_id": file_id, "digest": curve_digest}))?,
            false,
            true,
        )
        .await?;
    #[derive(Deserialize)]
    struct Scene {
        index: i64,
        first_frame: i64,
        frames: i64,
        first_pts: i64,
        end_pts: i64,
        time_base: String,
        coefficients: Option<QuantisedCurves>,
    }
    #[derive(Deserialize)]
    struct Row {
        title: RefitTitle,
        superseded_at_ms: Option<i64>,
        created_at_ms: i64,
        scene: Option<Scene>,
    }
    let mut table: Option<RefitCurveTable> = None;
    for row in rows {
        let row: Row = decode(&row)?;
        let table = table.get_or_insert_with(|| RefitCurveTable {
            title: row.title.clone(),
            superseded_at_ms: row.superseded_at_ms,
            created_at_ms: row.created_at_ms,
            scenes: Vec::new(),
        });
        if let Some(scene) = row.scene {
            if scene.index != table.scenes.len() as i64 {
                return Err(StoreError::Task("F+ scene table is not contiguous".into()));
            }
            let curves = scene
                .coefficients
                .as_ref()
                .map(ServableCurves::from_quantised)
                .transpose()
                .map_err(|e| StoreError::Task(format!("stored F+ curves: {e}")))?;
            table.scenes.push(RefitCurveScene {
                first_frame: scene.first_frame,
                frames: scene.frames,
                first_pts: scene.first_pts,
                end_pts: scene.end_pts,
                time_base: scene.time_base,
                curves,
            });
        }
    }
    if let Some(table) = &table {
        if table.scenes.len() as i64 != table.title.scene_count {
            return Err(StoreError::Task("F+ scene table is incomplete".into()));
        }
    }
    Ok(table)
}

/// The statements that bring a catalogue at `version` to [`VERSION`].
#[cfg(feature = "hiqlite-store")]
pub(crate) fn migration_statements(version: Option<i64>) -> Vec<String> {
    let migrations: &[&str] = match version {
        None => &[SCHEMA, MIGRATION_V2],
        Some(1) => &[MIGRATION_V2],
        _ => unreachable!("validated F+ curve schema version"),
    };
    migrations
        .iter()
        .flat_map(|migration| migration.split("-- next statement"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn rows(conn: &rusqlite::Connection) -> Result<Vec<(String, String)>, StoreError> {
    let mut query = conn.prepare(SHAPE_SQL)?;
    let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}

fn shape_of(migrations: &[&str]) -> Vec<(String, String)> {
    let conn = rusqlite::Connection::open_in_memory().expect("F+ schema fixture");
    conn.execute_batch(DEPENDENCIES)
        .expect("F+ schema dependencies");
    for migration in migrations {
        conn.execute_batch(migration).expect("F+ schema");
    }
    rows(&conn).expect("F+ schema shape")
}

static SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| shape_of(&[SCHEMA, MIGRATION_V2]));
static V1_SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| shape_of(&[SCHEMA]));

/// `None` when nothing of the extension exists, `Some(n)` when the exact
/// shape of generation `n` does; anything in between is refused rather than
/// repaired.
pub(crate) fn version(shape: &[(String, String)]) -> Result<Option<i64>, StoreError> {
    let canonical = |rows: &[(String, String)]| {
        rows.iter()
            .map(|(name, sql)| {
                (
                    name.clone(),
                    sql.split_whitespace().collect::<Vec<_>>().join(" "),
                )
            })
            .collect::<Vec<_>>()
    };
    if shape.is_empty() {
        Ok(None)
    } else if canonical(shape) == canonical(&SHAPE) {
        Ok(Some(VERSION))
    } else if canonical(shape) == canonical(&V1_SHAPE) {
        Ok(Some(1))
    } else {
        Err(StoreError::Migration(
            "F+ curve schema is partial or incompatible".into(),
        ))
    }
}

pub(crate) fn verify_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    if version(&rows(conn)?)? != Some(VERSION) {
        return Err(StoreError::Migration("F+ curve schema missing".into()));
    }
    let marker: i64 = conn.query_row(MARKER_SQL, [], |row| row.get(0))?;
    if marker != VERSION {
        return Err(StoreError::Migration(
            "F+ curve schema marker missing".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "dv_refit_jobs_tests.rs"]
mod tests;
