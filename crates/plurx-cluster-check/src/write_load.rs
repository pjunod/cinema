//! A back-to-back writer for the leader-shutdown load case.
//!
//! One writer per voter process inserts `(writer, seq)` rows through the
//! ordinary `Client::execute` path, so a follower's writes forward to the
//! leader exactly as a daemon's do. The case starts writers on the leader and
//! a follower, hands leadership off under them, stops them, and compares what
//! each writer saw acknowledged with the rows the cluster committed.
//!
//! A writer runs one or more lanes. Each lane has one write outstanding, so
//! more lanes keep more writes in flight on the client's one leader stream.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use hiqlite::macros::params;
use hiqlite::{Client, Row};
use tokio_util::sync::CancellationToken;

/// What one writer observed.
#[derive(Debug, Default)]
pub(crate) struct WriteLoadReport {
    pub(crate) acknowledged: u64,
    pub(crate) failed: u64,
    pub(crate) first_error: Option<String>,
    pub(crate) slowest_ms: u64,
}

struct Running {
    stop: CancellationToken,
    task: tokio::task::JoinHandle<WriteLoadReport>,
}

/// One writer per voter process.
static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

impl WriteLoadReport {
    fn merge(&mut self, lane: Self) {
        self.acknowledged += lane.acknowledged;
        self.failed += lane.failed;
        self.first_error = self.first_error.take().or(lane.first_error);
        self.slowest_ms = self.slowest_ms.max(lane.slowest_ms);
    }
}

pub(crate) async fn start(client: Client, writer: u64, lanes: u32) -> Result<()> {
    client
        .execute(
            "CREATE TABLE IF NOT EXISTS c2_handoff_load (\
               writer INTEGER NOT NULL, seq INTEGER NOT NULL, \
               PRIMARY KEY (writer, seq)) STRICT",
            params!(),
        )
        .await
        .context("create the write-load table")?;
    let stop = CancellationToken::new();
    let token = stop.clone();
    let writer = i64::try_from(writer).unwrap_or(i64::MAX);
    let task = tokio::spawn(async move {
        let mut running = tokio::task::JoinSet::new();
        for lane in 0..lanes {
            running.spawn(write_lane(
                client.clone(),
                token.clone(),
                writer,
                i64::from(lane),
                i64::from(lanes),
            ));
        }
        let mut report = WriteLoadReport::default();
        while let Some(lane) = running.join_next().await {
            report.merge(lane.expect("a write-load lane panicked"));
        }
        report
    });
    let mut running = RUNNING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if running.is_some() {
        stop.cancel();
        bail!("this voter already runs a writer");
    }
    *running = Some(Running { stop, task });
    Ok(())
}

/// Write back to back until told to stop. Lanes take every `lanes`-th sequence
/// number, so no two of them ever write the same row.
async fn write_lane(
    client: Client,
    stop: CancellationToken,
    writer: i64,
    lane: i64,
    lanes: i64,
) -> WriteLoadReport {
    let mut report = WriteLoadReport::default();
    let mut seq = lane;
    while !stop.is_cancelled() {
        let started = Instant::now();
        // Each attempt uses a fresh sequence number, so a write that
        // failed but committed shows up as a row no writer acknowledged.
        seq += lanes;
        match client
            .execute(
                "INSERT INTO c2_handoff_load (writer, seq) VALUES ($1, $2)",
                params!(writer, seq),
            )
            .await
        {
            Ok(_) => {
                report.acknowledged += 1;
                let took = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                report.slowest_ms = report.slowest_ms.max(took);
            }
            Err(error) => {
                report.failed += 1;
                report.first_error.get_or_insert_with(|| error.to_string());
                // A failed write is the finding; pacing the loop keeps a
                // leaderless stretch from flooding the report.
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
    report
}

/// One write, given as long as a store gives one. A row an earlier probe left
/// behind an ambiguous failure counts as written.
pub(crate) async fn probe(client: &Client, writer: u64, seq: i64) -> Result<()> {
    let writer = i64::try_from(writer)?;
    let write = client.execute(
        "INSERT INTO c2_handoff_load (writer, seq) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        params!(writer, seq),
    );
    tokio::time::timeout(Duration::from_secs(3), write)
        .await
        .context("the write timed out")??;
    Ok(())
}

pub(crate) async fn stop() -> Result<WriteLoadReport> {
    let running = RUNNING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
        .context("this voter runs no writer")?;
    running.stop.cancel();
    running.task.await.context("join the writer")
}

struct CountRow {
    count: i64,
}

impl From<&mut Row<'_>> for CountRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            count: row.get("count"),
        }
    }
}

pub(crate) async fn count(client: &Client, writer: u64) -> Result<u64> {
    let writer = i64::try_from(writer)?;
    let rows = client
        .query_consistent_map::<CountRow, _>(
            "SELECT COUNT(*) AS count FROM c2_handoff_load WHERE writer = $1",
            params!(writer),
        )
        .await?;
    let count = rows.first().map_or(0, |row| row.count);
    Ok(u64::try_from(count)?)
}
