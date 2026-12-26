//! Durable subject work and validated metadata decisions. SQL is shared by both stores.
use crate::library_channels::{normalize_subject_text, ChannelCandidate, LibraryChannelRecipe};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const BATCH_SIZE: usize = 8;
pub const INPUT_CHARS: usize = 12_000;
pub const CLAIM_MS: i64 = 120_000;
pub const PREVIEW_TTL_MS: i64 = 86_400_000;
pub const FINISHED_TTL_MS: i64 = 7 * PREVIEW_TTL_MS;
pub const CACHE_TTL_MS: i64 = 30 * PREVIEW_TTL_MS;

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS library_channel_subject_jobs (
 id TEXT PRIMARY KEY,
 owner_user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
 channel_id TEXT REFERENCES library_channels(id) ON DELETE CASCADE,
 channel_revision INTEGER,
 identity TEXT NOT NULL,
 state TEXT NOT NULL,
 payload TEXT NOT NULL,
 claim_id TEXT,
 claim_expires_ms INTEGER NOT NULL DEFAULT 0,
 available_ms INTEGER NOT NULL,
 updated_ms INTEGER NOT NULL,
 expires_ms INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS channel_subject_job_queue ON library_channel_subject_jobs(state, available_ms);
CREATE INDEX IF NOT EXISTS channel_subject_job_identity ON library_channel_subject_jobs(owner_user_id, identity);
CREATE TABLE IF NOT EXISTS library_channel_subject_decisions (
 owner_user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
 subject_digest TEXT NOT NULL,
 item_id INTEGER NOT NULL,
 metadata_digest TEXT NOT NULL,
 classifier_profile TEXT NOT NULL,
 payload TEXT NOT NULL,
 last_used_ms INTEGER NOT NULL,
 PRIMARY KEY(owner_user_id, subject_digest, item_id, metadata_digest, classifier_profile)
) STRICT;
CREATE INDEX IF NOT EXISTS channel_subject_decision_expiry ON library_channel_subject_decisions(last_used_ms);
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Match,
    NoMatch,
    Uncertain,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SubjectDecision {
    pub verdict: Verdict,
    pub reason: String,
    pub evidence_field: String,
    pub evidence_quote: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedDecision {
    #[serde(skip)]
    pub last_used_ms: i64,
    pub item_id: i64,
    pub metadata_digest: String,
    #[serde(flatten)]
    pub decision: SubjectDecision,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Counts {
    pub total: usize,
    pub processed: usize,
    pub matched: usize,
    pub rejected: usize,
    pub uncertain: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubjectJob {
    pub id: String,
    pub owner_user_id: i64,
    pub channel_id: Option<String>,
    pub channel_revision: Option<i64>,
    pub identity: String,
    pub recipe: LibraryChannelRecipe,
    pub seed: [u8; 32],
    pub subject_digest: String,
    pub classifier_profile: Option<String>,
    pub catalogue_digest: Option<String>,
    pub state: String,
    pub counts: Counts,
    pub error: Option<String>,
    pub result_revision: u64,
    pub created_ms: i64,
    pub published_ms: Option<i64>,
    #[serde(default)]
    pub activate_next_programme: bool,
    #[serde(default)]
    pub selection_count: usize,
}
impl SubjectJob {
    pub fn new(
        owner: i64,
        recipe: LibraryChannelRecipe,
        seed: [u8; 32],
        channel: Option<(String, i64)>,
        now: i64,
    ) -> Self {
        let identity = digest(&(owner, &recipe, seed, &channel));
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            owner_user_id: owner,
            channel_id: channel.as_ref().map(|v| v.0.clone()),
            channel_revision: channel.map(|v| v.1),
            identity,
            subject_digest: digest(&recipe.subject),
            recipe,
            seed,
            classifier_profile: None,
            catalogue_digest: None,
            state: "queued".into(),
            counts: Counts::default(),
            error: None,
            result_revision: 0,
            created_ms: now,
            published_ms: None,
            activate_next_programme: false,
            selection_count: 0,
        }
    }
}

/// Only evidence fields, never file paths or account information, reach the model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Metadata {
    pub fields: BTreeMap<String, String>,
    pub missing_overview: bool,
    pub truncated: bool,
}
impl Metadata {
    pub fn from_candidate(c: &ChannelCandidate) -> Self {
        let mut fields = BTreeMap::new();
        let mut truncated = false;
        for (name, text, limit) in [
            ("title", c.title.as_str(), 500),
            ("overview", c.overview.as_str(), 1200),
            (
                "show_title",
                c.show_title.as_deref().unwrap_or_default(),
                500,
            ),
            ("show_overview", c.show_overview.as_str(), 1200),
        ] {
            let normalized =
                normalize_subject_text(&text.split_whitespace().collect::<Vec<_>>().join(" "));
            truncated |= normalized.chars().count() > limit;
            fields.insert(name.into(), normalized.chars().take(limit).collect());
        }
        for (name, values) in [
            ("genres", &c.genres),
            ("tags", &c.tags),
            ("show_genres", &c.show_genres),
            ("show_tags", &c.show_tags),
        ] {
            let text = normalize_subject_text(&values.join(", "));
            truncated |= text.chars().count() > 500;
            fields.insert(name.into(), text.chars().take(500).collect());
        }
        fields.insert(
            "kind".into(),
            match c.kind {
                crate::library_channels::ChannelItemKind::Movie => "movie",
                _ => "episode",
            }
            .into(),
        );
        fields.insert(
            "year".into(),
            c.year.map(|v| v.to_string()).unwrap_or_default(),
        );
        if c.season_number.is_some() || c.episode_number.is_some() {
            fields.insert(
                "episode_identity".into(),
                format!(
                    "season {}, episode {}",
                    c.season_number.map(|v| v.to_string()).unwrap_or_default(),
                    c.episode_number.map(|v| v.to_string()).unwrap_or_default()
                ),
            );
        }
        Self {
            fields,
            missing_overview: c.overview.trim().is_empty(),
            truncated,
        }
    }
    pub fn from_candidate_local(c: &ChannelCandidate) -> Self {
        let mut result = Self::from_candidate(c);
        for (key, value) in [
            ("title", c.title.clone()),
            ("overview", c.overview.clone()),
            ("tags", c.tags.join(", ")),
            ("genres", c.genres.join(", ")),
            ("show_title", c.show_title.clone().unwrap_or_default()),
            ("show_overview", c.show_overview.clone()),
            ("show_tags", c.show_tags.join(", ")),
            ("show_genres", c.show_genres.join(", ")),
        ] {
            result.fields.insert(key.into(), value);
        }
        result.truncated = false;
        result
    }
    pub fn digest(c: &ChannelCandidate) -> String {
        // Hash full source metadata, including beyond the bounded prompt.
        digest(&(
            "nfc-input-v1",
            &c.title,
            &c.overview,
            &c.show_overview,
            &c.genres,
            &c.tags,
            &c.show_genres,
            &c.show_tags,
            c.year,
            c.kind,
            c.show_id,
            &c.show_title,
            c.season_number,
            c.episode_number,
        ))
    }
    pub fn validates(&self, d: &SubjectDecision) -> bool {
        !d.reason.trim().is_empty()
            && d.reason.chars().count() <= 240
            && d.evidence_quote.chars().count() <= 160
            && self.fields.contains_key(&d.evidence_field)
            && (d.evidence_quote.is_empty()
                || self.fields[&d.evidence_field].contains(&d.evidence_quote))
            && (d.verdict != Verdict::Match || !d.evidence_quote.trim().is_empty())
    }
}
pub fn digest(value: &impl Serialize) -> String {
    hex::encode(Sha256::digest(
        serde_json::to_vec(value).expect("domain values serialize"),
    ))
}

/// A value sent beside the SQL text, never inside it.
///
/// The text is the key of each connection's compiled-statement cache, and on
/// a cluster every node compiles a write inside its serial apply. A time or
/// an id written into the text makes every call a new statement: it compiles
/// again and pushes another statement out of the cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bind {
    Integer(i64),
    Text(String),
    Null,
}
impl From<i64> for Bind {
    fn from(v: i64) -> Self {
        Self::Integer(v)
    }
}
impl From<bool> for Bind {
    fn from(v: bool) -> Self {
        Self::Integer(v.into())
    }
}
impl From<&str> for Bind {
    fn from(v: &str) -> Self {
        Self::Text(v.into())
    }
}
impl From<&String> for Bind {
    fn from(v: &String) -> Self {
        Self::Text(v.clone())
    }
}
impl<T: Into<Bind>> From<Option<T>> for Bind {
    fn from(v: Option<T>) -> Self {
        v.map_or(Self::Null, Into::into)
    }
}
macro_rules! binds {
    ($($v:expr),* $(,)?) => { vec![$($crate::channel_subjects::Bind::from($v)),*] };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    pub sql: String,
    pub binds: Vec<Bind>,
}
impl Statement {
    /// Each `?` in `sql` takes the next value, left to right. They become
    /// `$1`, `$2`, ... in that order, which is how SQLite indexes them.
    fn new(sql: &str, binds: Vec<Bind>) -> Self {
        let mut statement = Self {
            sql: String::with_capacity(sql.len() + binds.len() * 2),
            binds: Vec::with_capacity(binds.len()),
        };
        statement.push(sql, binds);
        statement
    }
    /// Append SQL whose `?` continue this statement's numbering.
    fn push(&mut self, sql: &str, binds: Vec<Bind>) {
        assert_eq!(sql.matches('?').count(), binds.len(), "one value per `?`");
        for (n, part) in sql.split('?').enumerate() {
            if n > 0 {
                self.sql.push('$');
                self.sql.push_str(&(self.binds.len() + n).to_string());
            }
            self.sql.push_str(part);
        }
        self.binds.extend(binds);
    }
}
fn payload(v: &impl Serialize) -> Bind {
    Bind::Text(serde_json::to_string(v).expect("domain values serialize"))
}
fn revision_fence() -> &'static str {
    "(channel_id IS NULL OR EXISTS(SELECT 1 FROM library_channels c WHERE c.id=channel_id AND c.owner_user_id=library_channel_subject_jobs.owner_user_id AND c.definition_revision=channel_revision))"
}
#[derive(Clone)]
pub enum JobQuery {
    Profile {
        owner: i64,
        subject: String,
        now: i64,
    },
    Id {
        owner: i64,
        admin: bool,
        id: String,
        now: i64,
    },
    Identity {
        owner: i64,
        identity: String,
        now: i64,
    },
    Pending {
        now: i64,
    },
    Channel {
        owner: i64,
        id: String,
        revision: i64,
        now: i64,
    },
}
impl JobQuery {
    pub fn statement(&self) -> Statement {
        let (condition, order, binds) = match self {
            Self::Profile { owner, subject, now } => (
                "owner_user_id=? AND json_extract(payload, '$.subject_digest')=? AND json_extract(payload, '$.classifier_profile') IS NOT NULL AND expires_ms>?".to_owned(),
                "ORDER BY updated_ms DESC",
                binds![*owner, subject, *now],
            ),
            Self::Id { owner, admin, id, now } => (
                "id=? AND (owner_user_id=? OR ?) AND expires_ms>?".to_owned(),
                "",
                binds![id, *owner, *admin, *now],
            ),
            Self::Identity { owner, identity, now } => (
                "owner_user_id=? AND identity=? AND expires_ms>? AND state NOT IN ('cancelled','superseded')".to_owned(),
                "ORDER BY updated_ms DESC",
                binds![*owner, identity, *now],
            ),
            Self::Channel { owner, id, revision, now } => (
                "owner_user_id=? AND channel_id=? AND channel_revision=? AND expires_ms>? AND state NOT IN ('cancelled','superseded')".to_owned(),
                "ORDER BY updated_ms DESC",
                binds![*owner, id, *revision, *now],
            ),
            Self::Pending { now } => (
                format!("state IN ('queued','running','waiting_for_provider') AND available_ms<=? AND expires_ms>? AND claim_expires_ms<=? AND {}", revision_fence()),
                "ORDER BY channel_id IS NOT NULL, updated_ms",
                binds![*now, *now, *now],
            ),
        };
        Statement::new(
            &format!("SELECT payload, state FROM library_channel_subject_jobs WHERE {condition} {order} LIMIT 1"),
            binds,
        )
    }
}
#[derive(Clone)]
pub enum JobWrite {
    Enqueue(SubjectJob),
    Touch {
        owner: i64,
        subject: String,
        profile: String,
        keys: Vec<(i64, String)>,
        now: i64,
    },
    Supersede {
        id: String,
        now: i64,
    },
    Claim {
        id: String,
        claim: String,
        now: i64,
    },
    Renew {
        id: String,
        claim: String,
        now: i64,
    },
    Commit {
        job: SubjectJob,
        claim: String,
        decisions: Vec<CachedDecision>,
        now: i64,
        delay_ms: i64,
    },
    Cancel {
        id: String,
        owner: i64,
        admin: bool,
        now: i64,
    },
    Prune {
        now: i64,
    },
}
impl JobWrite {
    pub fn statements(&self) -> Vec<Statement> {
        let one = |sql: &str, binds| vec![Statement::new(sql, binds)];
        match self {
            Self::Touch { owner, subject, profile, keys, now } => {
                let (condition, decision) = decision_condition(*owner, subject, profile, keys);
                let mut binds = binds![*now];
                binds.extend(decision);
                binds.push((now - PREVIEW_TTL_MS).into());
                one(&format!("UPDATE library_channel_subject_decisions SET last_used_ms=? WHERE {condition} AND last_used_ms<?"), binds)
            }
            Self::Supersede { id, now } => one(
                "UPDATE library_channel_subject_jobs SET state='superseded',claim_id=NULL,claim_expires_ms=0,updated_ms=? WHERE id=? AND claim_expires_ms<=?",
                binds![*now, id, *now],
            ),
            Self::Enqueue(j) => {
                let ttl = if j.channel_id.is_some() { FINISHED_TTL_MS } else { PREVIEW_TTL_MS };
                one(
                    "INSERT INTO library_channel_subject_jobs(id,owner_user_id,channel_id,channel_revision,identity,state,payload,available_ms,updated_ms,expires_ms) \
                     SELECT ?,?,?,?,?,'queued',?,?,?,? \
                     WHERE NOT EXISTS(SELECT 1 FROM library_channel_subject_jobs WHERE owner_user_id=? AND identity=? AND expires_ms>? AND state NOT IN ('cancelled','superseded')) \
                     AND (? OR (SELECT COUNT(*) FROM library_channel_subject_jobs WHERE owner_user_id=? AND expires_ms>?)<200)",
                    binds![
                        &j.id, j.owner_user_id, j.channel_id.as_ref(), j.channel_revision, &j.identity,
                        payload(j), j.created_ms, j.created_ms, j.created_ms + ttl,
                        j.owner_user_id, &j.identity, j.created_ms,
                        j.channel_id.is_some(), j.owner_user_id, j.created_ms,
                    ],
                )
            }
            Self::Claim { id, claim, now } => one(
                &format!("UPDATE library_channel_subject_jobs SET claim_id=?,claim_expires_ms=?,state='running' WHERE id=? AND state IN ('queued','running','waiting_for_provider') AND expires_ms>? AND available_ms<=? AND claim_expires_ms<=? AND NOT EXISTS(SELECT 1 FROM library_channel_subject_jobs WHERE claim_expires_ms>?) AND {}", revision_fence()),
                binds![claim, now + CLAIM_MS, id, *now, *now, *now, *now],
            ),
            Self::Renew { id, claim, now } => one(
                &format!("UPDATE library_channel_subject_jobs SET claim_expires_ms=? WHERE id=? AND claim_id=? AND claim_expires_ms>? AND state='running' AND {}", revision_fence()),
                binds![now + CLAIM_MS, id, claim, *now],
            ),
            Self::Commit { job: j, claim, decisions, now, delay_ms } => {
                let fence = format!("id=? AND claim_id=? AND claim_expires_ms>? AND state='running' AND {}", revision_fence());
                let fenced = |mut binds: Vec<Bind>| {
                    binds.extend(binds![&j.id, claim, *now]);
                    binds
                };
                let mut statements = Vec::new();
                let insert = format!("INSERT OR IGNORE INTO library_channel_subject_decisions(owner_user_id,subject_digest,item_id,metadata_digest,classifier_profile,payload,last_used_ms) SELECT ?,?,?,?,?,?,? WHERE EXISTS(SELECT 1 FROM library_channel_subject_jobs WHERE {fence})");
                for d in decisions.iter().take(200) {
                    statements.push(Statement::new(
                        &insert,
                        fenced(binds![
                            j.owner_user_id, &j.subject_digest, d.item_id, &d.metadata_digest,
                            j.classifier_profile.as_deref().unwrap_or_default(), payload(d), *now,
                        ]),
                    ));
                }

                if j.state == "complete" && j.selection_count == 0 {
                    if let (Some(channel), Some(revision)) = (&j.channel_id, j.channel_revision) {
                        statements.push(Statement::new(
                            &format!("UPDATE library_channels SET build_state='failed',build_error_code='channel_empty',build_error_message='No eligible subject matches; any existing schedule is retained.',build_candidate_count=?,build_entry_count=0,build_last_attempt_ms=? WHERE id=? AND definition_revision=? AND EXISTS(SELECT 1 FROM library_channel_subject_jobs WHERE {fence})"),
                            fenced(binds![i64::try_from(j.counts.total).unwrap_or(i64::MAX), *now, channel, revision]),
                        ));
                    }
                }
                let expires = if j.channel_id.is_some() { now + FINISHED_TTL_MS } else { j.created_ms + PREVIEW_TTL_MS };
                statements.push(Statement::new(
                    &format!("UPDATE library_channel_subject_jobs SET payload=?,state=?,claim_id=NULL,claim_expires_ms=0,updated_ms=?,available_ms=?,expires_ms=? WHERE {fence}"),
                    fenced(binds![payload(j), &j.state, *now, now + delay_ms, expires]),
                ));
                statements
            }
            Self::Cancel { id, owner, admin, now } => one(
                "UPDATE library_channel_subject_jobs SET state='cancelled',claim_id=NULL,claim_expires_ms=0,updated_ms=?,expires_ms=MIN(expires_ms,?+60000) WHERE id=? AND channel_id IS NULL AND (owner_user_id=? OR ?)",
                binds![*now, *now, id, *owner, *admin],
            ),
            Self::Prune { now } => {
                let cutoff = now - CACHE_TTL_MS;
                // Owners are non-null on both sides. Compute the active set once.
                // Stable keys break expiry ties, and rowids address the chosen rows locally.
                vec![
                    Statement::new(
                        "DELETE FROM library_channel_subject_jobs WHERE id IN ( \
                         SELECT id FROM library_channel_subject_jobs \
                         WHERE expires_ms<=? AND claim_expires_ms<=? \
                         ORDER BY expires_ms,id LIMIT 200)",
                        binds![*now, *now],
                    ),
                    Statement::new(
                        "DELETE FROM library_channel_subject_decisions WHERE rowid IN ( \
                         SELECT d.rowid \
                         FROM library_channel_subject_decisions d WHERE d.last_used_ms<? \
                         AND d.owner_user_id NOT IN ( \
                             SELECT j.owner_user_id FROM library_channel_subject_jobs j \
                             WHERE j.state IN ('queued','running','waiting_for_provider') AND j.expires_ms>?) \
                         ORDER BY d.last_used_ms,d.owner_user_id,d.subject_digest,d.item_id,d.metadata_digest,d.classifier_profile \
                         LIMIT 200)",
                        binds![cutoff, *now],
                    ),
                ]
            }
        }
    }
}
/// Queue a job only if this channel request is the one that was applied.
/// The replicated Store needs this; the local one checks inside its transaction.
#[cfg(any(test, feature = "hiqlite-store"))]
pub(crate) fn enqueue_after_request(
    job: SubjectJob,
    user: i64,
    request: &str,
    operation_hash: &str,
    revision: i64,
) -> Statement {
    let mut statement = JobWrite::Enqueue(job)
        .statements()
        .pop()
        .expect("one enqueue statement");
    statement.push(
        " AND EXISTS(SELECT 1 FROM library_channel_requests WHERE user_id=? AND request_id=? AND operation_hash=? AND result_revision=?)",
        binds![user, request, operation_hash, revision],
    );
    statement
}
fn decision_condition(
    owner: i64,
    subject: &str,
    profile: &str,
    keys: &[(i64, String)],
) -> (String, Vec<Bind>) {
    let mut binds = binds![owner, subject, profile];
    // Repeat the last key up to a power of two. Up to 200 keys then share nine
    // texts, not one for each count.
    let keys = &keys[..keys.len().min(200)];
    let mut matches = Vec::new();
    if let Some(last) = keys.last() {
        let padded = keys.iter().chain(std::iter::repeat(last));
        for (id, metadata) in padded.take(keys.len().next_power_of_two()) {
            matches.push("(item_id=? AND metadata_digest=?)");
            binds.extend(binds![*id, metadata]);
        }
    }
    let matches = if matches.is_empty() {
        "0".to_owned()
    } else {
        matches.join(" OR ")
    };
    (
        format!("owner_user_id=? AND subject_digest=? AND classifier_profile=? AND ({matches})"),
        binds,
    )
}
pub fn decision_query(
    owner: i64,
    subject: &str,
    profile: &str,
    keys: &[(i64, String)],
) -> Statement {
    let (condition, binds) = decision_condition(owner, subject, profile, keys);
    Statement::new(
        &format!("SELECT payload,last_used_ms FROM library_channel_subject_decisions WHERE {condition} ORDER BY item_id LIMIT 200"),
        binds,
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_channels::{evaluate_recipe, evaluate_subject_recipe, subject_candidates};

    #[test]
    fn retention_prune_plans_active_owners_without_a_correlated_scan() {
        let conn = rusqlite::Connection::open_in_memory().expect("SQLite fixture");
        conn.execute_batch(
            "CREATE TABLE users(id INTEGER PRIMARY KEY);
             CREATE TABLE library_channels(id TEXT PRIMARY KEY);",
        )
        .expect("referenced fixture tables");
        conn.execute_batch(SCHEMA).expect("subject schema");
        let statements = JobWrite::Prune { now: CACHE_TTL_MS }.statements();
        let mut plan = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {}", statements[1].sql))
            .expect("plan decision prune");
        let details = plan
            .query_map(
                rusqlite::params_from_iter(statements[1].binds.iter()),
                |row| row.get::<_, String>(3),
            )
            .expect("query plan")
            .collect::<Result<Vec<_>, _>>()
            .expect("plan details");
        assert!(
            details.iter().all(|detail| !detail.contains("CORRELATED")),
            "{details:#?}"
        );
        assert!(
            details
                .iter()
                .any(|detail| detail.contains("channel_subject_decision_expiry")),
            "{details:#?}"
        );
        assert!(
            details.iter().any(|detail| detail
                .starts_with("SEARCH library_channel_subject_decisions USING INTEGER PRIMARY KEY")),
            "{details:#?}"
        );
    }

    /// The text keys each connection's compiled-statement cache. One that
    /// changes with its values compiles on every call, inside the apply.
    #[test]
    fn subject_statement_text_never_depends_on_its_values() {
        let job = |seed: i64, channel: bool, scale: i64| {
            let recipe = LibraryChannelRecipe {
                subject: Some(format!("Subject {seed}")),
                match_all_in_scope: true,
                ..Default::default()
            };
            let channel = channel.then(|| (format!("channel-{seed}"), seed));
            let mut job = SubjectJob::new(seed, recipe, [seed as u8; 32], channel, scale);
            // An empty complete channel job also fails the channel build.
            job.state = if job.channel_id.is_some() {
                "complete".into()
            } else {
                format!("state-{seed}")
            };
            job.classifier_profile = Some(format!("profile-{seed}"));
            job.counts.total = seed as usize;
            job
        };
        // Both the magnitude and the content of every value differ.
        let writes = |seed: i64, now: i64| {
            let text = |name: &str| format!("{name}-{seed}");
            let decision = CachedDecision {
                item_id: seed,
                metadata_digest: text("metadata"),
                decision: SubjectDecision {
                    verdict: Verdict::Match,
                    reason: text("reason"),
                    evidence_field: "overview".into(),
                    evidence_quote: text("quote"),
                },
                last_used_ms: now,
            };
            let commit = |channel| JobWrite::Commit {
                job: job(seed, channel, now),
                claim: text("claim"),
                decisions: vec![decision.clone(), decision.clone()],
                now,
                delay_ms: seed,
            };
            vec![
                JobWrite::Enqueue(job(seed, true, now)),
                JobWrite::Enqueue(job(seed, false, now)),
                JobWrite::Touch {
                    owner: seed,
                    subject: text("subject"),
                    profile: text("profile"),
                    keys: vec![(seed, text("a")), (seed + 1, text("b"))],
                    now,
                },
                JobWrite::Supersede {
                    id: text("id"),
                    now,
                },
                JobWrite::Claim {
                    id: text("id"),
                    claim: text("claim"),
                    now,
                },
                JobWrite::Renew {
                    id: text("id"),
                    claim: text("claim"),
                    now,
                },
                commit(true),
                commit(false),
                JobWrite::Cancel {
                    id: text("id"),
                    owner: seed,
                    admin: seed > 1,
                    now,
                },
                JobWrite::Prune { now },
            ]
        };
        let reads = |seed: i64, now: i64| {
            let text = |name: &str| format!("{name}-{seed}");
            vec![
                JobQuery::Profile {
                    owner: seed,
                    subject: text("subject"),
                    now,
                },
                JobQuery::Id {
                    owner: seed,
                    admin: seed > 1,
                    id: text("id"),
                    now,
                },
                JobQuery::Identity {
                    owner: seed,
                    identity: text("identity"),
                    now,
                },
                JobQuery::Pending { now },
                JobQuery::Channel {
                    owner: seed,
                    id: text("id"),
                    revision: seed,
                    now,
                },
            ]
        };
        let conn = rusqlite::Connection::open_in_memory().expect("SQLite fixture");
        conn.execute_batch(
            "PRAGMA foreign_keys=OFF;
             CREATE TABLE users(id INTEGER PRIMARY KEY);
             CREATE TABLE library_channels(id TEXT PRIMARY KEY,owner_user_id,definition_revision,
                 build_state,build_error_code,build_error_message,build_candidate_count,
                 build_entry_count,build_last_attempt_ms);
             CREATE TABLE library_channel_requests(user_id,request_id,operation_hash,result_revision);",
        )
        .expect("referenced fixture tables");
        conn.execute_batch(SCHEMA).expect("subject schema");
        let all = |seed, now| {
            let mut all: Vec<Statement> = writes(seed, now)
                .iter()
                .flat_map(JobWrite::statements)
                .collect();
            all.extend(reads(seed, now).iter().map(JobQuery::statement));
            all.push(decision_query(seed, "s", "p", &[(seed, "m".into())]));
            all.push(decision_query(seed, "s", "p", &[]));
            all.push(enqueue_after_request(
                job(seed, true, now),
                seed,
                &format!("request-{seed}"),
                &format!("hash-{seed}"),
                seed,
            ));
            all
        };
        let (first, second) = (all(1, CACHE_TTL_MS), all(987_654, 1_798_081_777_477));
        assert_eq!(first.len(), second.len());
        assert_eq!(first[0].sql, first[1].sql, "with and without a channel");
        for (a, b) in first.iter().zip(&second) {
            assert_eq!(a.sql, b.sql);
            assert_ne!(a.binds, b.binds, "{}", a.sql);
            let mut prepared = conn.prepare(&a.sql).expect("statement compiles");
            assert_eq!(prepared.parameter_count(), a.binds.len(), "{}", a.sql);
            for n in 1..=a.binds.len() {
                // SQLite numbers `$N` by first appearance, not by N.
                assert_eq!(prepared.parameter_name(n), Some(format!("${n}").as_str()));
            }
            let mut rows = prepared
                .query(rusqlite::params_from_iter(a.binds.iter()))
                .expect("statement binds");
            while rows.next().expect("statement runs").is_some() {}
        }
    }

    #[test]
    fn decision_keys_share_a_few_texts_and_keep_every_key() {
        let mut texts = std::collections::BTreeSet::new();
        for count in 1..=201_i64 {
            let keys: Vec<_> = (0..count).map(|id| (id, format!("m{id}"))).collect();
            let statement = decision_query(1, "subject", "profile", &keys);
            let sent: std::collections::BTreeSet<_> = statement.binds[3..]
                .chunks(2)
                .map(|pair| format!("{pair:?}"))
                .collect();
            assert_eq!(sent.len() as i64, count.min(200), "no key lost or added");
            texts.insert(statement.sql);
        }
        assert_eq!(texts.len(), 9);
    }

    #[test]
    fn appended_sql_continues_the_numbering() {
        let mut statement = Statement::new("SELECT ? WHERE ?", binds![7, "a"]);
        statement.push(" AND ?=?", binds![None::<i64>, true]);
        assert_eq!(statement.sql, "SELECT $1 WHERE $2 AND $3=$4");
        assert_eq!(
            statement.binds,
            [
                Bind::Integer(7),
                Bind::Text("a".into()),
                Bind::Null,
                Bind::Integer(1)
            ]
        );
    }

    fn candidate() -> ChannelCandidate {
        serde_json::from_value(serde_json::json!({"item_id":6336326135859793011_i64,"file_id":2,"file_size":10,"file_mtime":0,"duration_ms":60000,"library_id":1,"kind":"movie","title":"Stage special","overview":"A filmed stand-up performance before a live audience.","genres":["Comedy"],"tags":[],"year":2020,"show_id":null,"show_title":null,"season_number":null,"episode_number":null,"special":false,"explicitly_included":false})).expect("candidate")
    }
    #[test]
    fn subject_scope_and_manual_precedence_share_eligibility() {
        let c = candidate();
        let mut r = LibraryChannelRecipe {
            subject: Some("Stand-up performances".into()),
            match_all_in_scope: true,
            ..Default::default()
        };
        assert_eq!(subject_candidates(&r, [c.clone()]).expect("scope").len(), 1);
        assert!(evaluate_recipe(&r, [c.clone()])
            .expect("without inference")
            .is_empty());
        let d = SubjectDecision {
            verdict: Verdict::Match,
            reason: "Performance evidence".into(),
            evidence_field: "overview".into(),
            evidence_quote: "filmed stand-up performance".into(),
        };
        assert!(Metadata::from_candidate(&c).validates(&d));
        let decisions = BTreeMap::from([(c.item_id, d)]);
        assert_eq!(
            evaluate_subject_recipe(&r, [c.clone()], &decisions)
                .expect("match")
                .len(),
            1
        );
        r.include_item_ids.push(c.item_id);
        r.genres_any = vec!["Documentary".into()];
        assert_eq!(evaluate_recipe(&r, [c.clone()]).expect("manual").len(), 1);
        r.exclude_item_ids.push(c.item_id);
        assert!(subject_candidates(&r, [c.clone()])
            .expect("excluded")
            .is_empty());
        r.exclude_item_ids.clear();
        r.library_ids = vec![99];
        assert!(evaluate_recipe(&r, [c]).expect("scope wins").is_empty());
    }
    #[test]
    fn subject_unicode_clear_and_full_metadata_invalidation() {
        let recipe = LibraryChannelRecipe {
            subject: Some("  Cafe\u{301}  ".into()),
            ..Default::default()
        }
        .normalize()
        .expect("normalize");
        assert_eq!(recipe.subject.as_deref(), Some("Café"));
        assert!(LibraryChannelRecipe {
            subject: Some(" ".into()),
            ..Default::default()
        }
        .normalize()
        .expect("clear")
        .subject
        .is_none());
        assert!(LibraryChannelRecipe {
            subject: Some("x".repeat(501)),
            ..Default::default()
        }
        .normalize()
        .is_err());
        let mut c = candidate();
        let old = Metadata::digest(&c);
        c.show_overview = "changed inherited metadata".into();
        assert_ne!(old, Metadata::digest(&c));
        c.overview = "x".repeat(1300);
        let old = Metadata::digest(&c);
        c.overview.push('y');
        assert_ne!(old, Metadata::digest(&c));
        assert!(Metadata::from_candidate(&c).truncated);
    }
    #[test]
    fn subject_model_evidence_cannot_invent_quotes() {
        let metadata = Metadata::from_candidate(&candidate());
        assert!(
            !metadata.fields.contains_key("episode_identity"),
            "absent episode numbers cannot be admission evidence"
        );
        let mut d = SubjectDecision {
            verdict: Verdict::Match,
            reason: "A performance".into(),
            evidence_field: "overview".into(),
            evidence_quote: "invented quote".into(),
        };
        assert!(!metadata.validates(&d));
        d.evidence_quote.clear();
        assert!(!metadata.validates(&d));
        d.verdict = Verdict::Uncertain;
        assert!(metadata.validates(&d));
    }
}
