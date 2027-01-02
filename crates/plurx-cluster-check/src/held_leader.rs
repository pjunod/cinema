//! Leadership while a voter's own storage refuses committed entries.
//!
//! Real voter processes write until their database reaches a page limit, so
//! SQLite answers a genuine `SQLITE_FULL`. Each case then asks who leads and
//! when a write is accepted again.

use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

use super::{
    leader_sample, start_heartbeating_cluster, ClusterProcesses, Request, Response,
    BACKGROUND_SQL_CLASSES,
};

/// From the first refused attempt to the first write another voter accepts:
/// the 5 s hold, then a triggered election. With more voters the others' 4 s
/// leader lease can refuse that election, and they elect on their own timers.
const THREE_VOTER_BOUND: Duration = Duration::from_secs(10);
const FIVE_VOTER_BOUND: Duration = Duration::from_secs(20);
/// Thousands of entries, one SQLite transaction each, on a busy test disk.
const RECOVERY_BOUND: Duration = Duration::from_secs(90);
const NO_LIMIT: u32 = 1_000_000;
/// Longer than the 30 s after which a held node's own rows call every peer
/// unreachable.
const LONG_HOLD: Duration = Duration::from_secs(35);
/// How much longer a held voter waits before it campaigns.
const ELECTION_DELAY: Duration = Duration::from_secs(16);
/// That delay plus a lease, an election timeout
/// and the pre-vote round behind them, and time to refuse and retry.
const LAST_RESORT_BOUND: Duration = Duration::from_secs(40);
const POLL: Duration = Duration::from_millis(100);

/// The cases mostly wait on timers, so two lists run side by side.
const CASES: [&[&str]; 2] = [
    &["three", "next-candidate", "last-resort"],
    &["five", "long-hold", "snapshot"],
];

/// `one` case, or all of them.
pub(crate) async fn run(one: Option<&str>) -> Result<()> {
    match one {
        None => {
            tokio::try_join!(run_cases(CASES[0]), run_cases(CASES[1]))?;
        }
        Some(one) if CASES.concat().contains(&one) => run_cases(&[one]).await?,
        Some(other) => bail!("unknown held-leader case {other}"),
    }
    Ok(())
}

async fn run_cases(cases: &[&str]) -> Result<()> {
    for case in cases {
        println!("cluster-check: held leader: {case}");
        match *case {
            "three" => moves_and_catches_up(3, THREE_VOTER_BOUND).await,
            "five" => moves_and_catches_up(5, FIVE_VOTER_BOUND).await,
            "next-candidate" => the_next_candidate_is_asked().await,
            "long-hold" => a_long_hold_ends_with_the_first_healthy_voter().await,
            "last-resort" => a_held_voter_still_leads_when_no_other_can().await,
            _ => a_held_voter_recovers_after_the_leader_compacts_past_it().await,
        }
        .with_context(|| format!("held leader case {case}"))?;
    }
    Ok(())
}

/// Start a cluster whose leader writes back to back.
async fn start(voters: u64) -> Result<(ClusterProcesses, tempfile::TempDir, u64)> {
    let (mut cluster, root, leader) = start_heartbeating_cluster("held leader", voters).await?;
    let request = Request::StartWriteLoad {
        writer: leader,
        lanes: 16,
    };
    cluster.request(leader, request).await?.require_ok()?;
    Ok((cluster, root, leader))
}

async fn limit(cluster: &mut ClusterProcesses, node: u64, pages: u32) -> Result<()> {
    let request = Request::LimitDatabasePages { pages };
    cluster.request(node, request).await?.require_ok()
}

async fn held_for(cluster: &mut ClusterProcesses, node: u64) -> Result<Option<Duration>> {
    match cluster.request(node, Request::HeldEntry).await? {
        Response::HeldEntry { index, held_ms } => Ok(index.map(|_| Duration::from_millis(held_ms))),
        other => bail!("voter {node} held entry: {other:?}"),
    }
}

/// When `node`'s present hold began.
async fn await_hold(cluster: &mut ClusterProcesses, node: u64) -> Result<Instant> {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(30) {
        // Past the first retries: a checkpoint can end a very short hold.
        if let Some(held) = held_for(cluster, node).await? {
            if held > Duration::from_secs(1) {
                return Ok(Instant::now() - held);
            }
        }
        tokio::time::sleep(POLL).await;
    }
    bail!("voter {node} never met a full database")
}

/// Hold the followers first: the writes that fill them go through the leader.
/// Returns when the last hold began.
async fn hold_every_voter(cluster: &mut ClusterProcesses, leader: u64) -> Result<Instant> {
    for node in (1..=3).filter(|id| *id != leader) {
        limit(cluster, node, 1).await?;
        await_hold(cluster, node).await?;
    }
    limit(cluster, leader, 1).await?;
    await_hold(cluster, leader).await
}

/// The leader `observer` names, once it is one of `allowed`.
async fn await_leader(
    cluster: &mut ClusterProcesses,
    observer: u64,
    allowed: &[u64],
    until: Instant,
) -> Result<u64> {
    loop {
        let sample = leader_sample(cluster.node_mut(observer)?, until).await?;
        if let Some(leader) = sample.leader.filter(|leader| allowed.contains(leader)) {
            return Ok(leader);
        }
        if Instant::now() >= until {
            bail!("no leader among {allowed:?}: voter {observer} sees {sample:?}");
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Write through `node` until a write is accepted.
async fn await_write(cluster: &mut ClusterProcesses, node: u64, until: Instant) -> Result<()> {
    for seq in 0.. {
        let request = Request::ProbeWrite {
            writer: 100 + node,
            seq,
        };
        if let Response::Ok = cluster.request(node, request).await? {
            return Ok(());
        }
        if Instant::now() >= until {
            break;
        }
        tokio::time::sleep(POLL).await;
    }
    bail!("voter {node} accepted no write in time")
}

async fn applied(cluster: &mut ClusterProcesses, node: u64) -> Result<Option<u64>> {
    match cluster.request(node, Request::Metrics).await? {
        Response::Metrics { applied_index, .. } => Ok(applied_index),
        other => bail!("voter {node} metrics: {other:?}"),
    }
}

/// `node` applies what `leader` had applied when this began.
async fn await_caught_up(
    cluster: &mut ClusterProcesses,
    node: u64,
    leader: u64,
) -> Result<Duration> {
    let started = Instant::now();
    let target = applied(cluster, leader).await?;
    while applied(cluster, node).await? < target {
        if started.elapsed() > RECOVERY_BOUND {
            bail!("voter {node} did not catch up to {target:?}");
        }
        tokio::time::sleep(POLL).await;
    }
    Ok(started.elapsed())
}

async fn moves_and_catches_up(voters: u64, bound: Duration) -> Result<()> {
    let (mut cluster, _root, leader) = start(voters).await?;
    let others = (1..=voters).filter(|id| *id != leader).collect::<Vec<_>>();
    limit(&mut cluster, leader, 1).await?;
    let since = await_hold(&mut cluster, leader).await?;

    let successor = await_leader(&mut cluster, others[0], &others, since + bound).await?;
    let led = since.elapsed();
    let writer = others
        .iter()
        .copied()
        .find(|id| *id != successor)
        .unwrap_or(successor);
    await_write(&mut cluster, writer, since + bound).await?;
    let wrote = since.elapsed();
    if wrote > bound {
        bail!("the first write took {wrote:?}, over the {bound:?} bound");
    }

    // The old leader can pass that write on, so the voter that sent it may not
    // have heard from the new one yet. Its view counts from when it has.
    let until = Instant::now() + Duration::from_secs(5);
    await_leader(&mut cluster, writer, &[successor], until).await?;

    // It stays off the held node, and the others keep writing.
    let quiet = Instant::now();
    while quiet.elapsed() < Duration::from_secs(10) {
        let sample = leader_sample(cluster.node_mut(writer)?, quiet).await?;
        if sample.leader != Some(successor) {
            bail!("leadership moved again while {leader} was held: {sample:?}");
        }
        await_write(
            &mut cluster,
            writer,
            Instant::now() + Duration::from_secs(5),
        )
        .await?;
    }
    if held_for(&mut cluster, leader).await?.is_none() {
        bail!("voter {leader} was not held to the end, so the case proved nothing");
    }

    limit(&mut cluster, leader, NO_LIMIT).await?;
    let caught_up = await_caught_up(&mut cluster, leader, successor).await?;
    // The writes this node had accepted were committed. They get their real
    // answer now, and every acknowledged row exists.
    let (acknowledged, failed, first_error) =
        match cluster.request(leader, Request::StopWriteLoad).await? {
            Response::WriteLoad {
                acknowledged,
                failed,
                first_error,
                ..
            } => (acknowledged, failed, first_error),
            other => bail!("writer report: {other:?}"),
        };
    let count = Request::CountWriteLoad { writer: leader };
    let committed = match cluster.request(successor, count).await? {
        Response::Count { count } => count,
        other => bail!("committed rows: {other:?}"),
    };
    println!(
        "cluster-check: held leader voters={voters} leader={leader} successor={successor} \
         led_ms={} wrote_ms={} caught_up_ms={} acknowledged={acknowledged} failed={failed} \
         first_error={first_error:?} committed={committed}",
        led.as_millis(),
        wrote.as_millis(),
        caught_up.as_millis(),
    );
    if acknowledged == 0 || committed < acknowledged || committed > acknowledged + failed {
        bail!("{acknowledged} rows acknowledged and {failed} failed, but {committed} committed");
    }
    cluster.shutdown_all().await
}

async fn the_next_candidate_is_asked() -> Result<()> {
    let (mut cluster, _root, leader) = start(3).await?;
    let mut others = (1..=3).filter(|id| *id != leader);
    // Candidates are asked in order, so the first one is the held one.
    let (Some(first), Some(second)) = (others.next(), others.next()) else {
        bail!("two other voters");
    };
    limit(&mut cluster, first, 1).await?;
    limit(&mut cluster, leader, 1).await?;
    await_hold(&mut cluster, first).await?;
    let since = await_hold(&mut cluster, leader).await?;
    let until = since + THREE_VOTER_BOUND;
    let successor = await_leader(&mut cluster, second, &[first, second], until).await?;
    if successor != second {
        bail!("held voter {first} took leadership from held voter {leader}");
    }
    await_write(&mut cluster, second, until).await?;
    println!(
        "cluster-check: held leader={leader} passed held {first} to {second} wrote_ms={}",
        since.elapsed().as_millis()
    );
    cluster.shutdown_all().await
}

async fn a_long_hold_ends_with_the_first_healthy_voter() -> Result<()> {
    let (mut cluster, _root, leader) = start(3).await?;
    let since = hold_every_voter(&mut cluster, leader).await?;
    tokio::time::sleep(LONG_HOLD.saturating_sub(since.elapsed())).await;
    // Leadership may have circled, but it has had nowhere better to go.
    let holder = leader_sample(cluster.node_mut(leader)?, since)
        .await?
        .leader;
    let healthy = (1..=3).find(|id| Some(*id) != holder).unwrap_or(leader);
    limit(&mut cluster, healthy, NO_LIMIT).await?;
    let freed = Instant::now();
    let until = freed + FIVE_VOTER_BOUND;
    await_leader(&mut cluster, healthy, &[healthy], until).await?;
    await_write(&mut cluster, healthy, until).await?;
    println!(
        "cluster-check: held leader={holder:?} after {:?} moved to {healthy} wrote_ms={}",
        freed.duration_since(since),
        freed.elapsed().as_millis()
    );
    cluster.shutdown_all().await
}

async fn a_held_voter_still_leads_when_no_other_can() -> Result<()> {
    let (mut cluster, _root, leader) = start(3).await?;
    hold_every_voter(&mut cluster, leader).await?;
    let leader = leader_sample(cluster.node_mut(1)?, Instant::now())
        .await?
        .leader
        .unwrap_or(1);
    cluster.kill(leader).await?;
    let killed = Instant::now();
    let others = (1..=3).filter(|id| *id != leader).collect::<Vec<_>>();
    let until = killed + LAST_RESORT_BOUND;
    let successor = await_leader(&mut cluster, others[0], &others, until).await?;
    if killed.elapsed() < ELECTION_DELAY {
        bail!("held voter {successor} campaigned without waiting for a healthy one");
    }
    println!(
        "cluster-check: held voter {successor} leads {} ms after the leader died",
        killed.elapsed().as_millis()
    );
    cluster.kill_all().await;
    Ok(())
}

/// The index in a field the voter's own Raft metrics print as `name:value`,
/// where the value is an index or a log id ending in one.
async fn raft_index(cluster: &mut ClusterProcesses, node: u64, name: &str) -> Result<u64> {
    let Response::RaftDebug { summary } = cluster.request(node, Request::RaftDebug).await? else {
        bail!("voter {node} gave no Raft metrics");
    };
    let value = summary
        .split_once(&format!(" {name}:"))
        .and_then(|(_, rest)| rest.split(',').next())
        .with_context(|| format!("no {name} in {summary}"))?;
    if value == "None" {
        return Ok(0);
    }
    let index = value.rsplit('-').next().unwrap_or(value);
    index
        .parse()
        .with_context(|| format!("{name} in {summary}"))
}

/// The leader compacts past everything a held voter has. The voter still
/// applies its own log when its disk has space, then takes the snapshot.
async fn a_held_voter_recovers_after_the_leader_compacts_past_it() -> Result<()> {
    let (mut cluster, _root, leader) = start(3).await?;
    let held = (1..=3).find(|id| *id != leader).unwrap_or(leader);
    limit(&mut cluster, held, 1).await?;
    await_hold(&mut cluster, held).await?;
    let Response::WriteLoad { .. } = cluster.request(leader, Request::StopWriteLoad).await? else {
        bail!("the write load did not stop");
    };
    let refused = applied(&mut cluster, held).await?.unwrap_or_default();
    let partition = |partitioned| Request::SetRaftPartitioned { partitioned };
    cluster.request(held, partition(true)).await?.require_ok()?;
    let waiting = raft_index(&mut cluster, held, "last_log").await?;
    let request = Request::ForceCompaction {
        phase: "held-snapshot".to_owned(),
        background: BACKGROUND_SQL_CLASSES
            .iter()
            .map(|class| class.label.to_owned())
            .collect(),
    };
    cluster.request(leader, request).await?.require_ok()?;
    cluster
        .request(held, partition(false))
        .await?
        .require_ok()?;

    let purged = raft_index(&mut cluster, leader, "purged").await?;
    if purged <= waiting || waiting <= refused + 1 {
        bail!("not past it: applied {refused}, log to {waiting}, leader purged to {purged}");
    }
    // Long enough for the leader to offer its snapshot more than once.
    tokio::time::sleep(Duration::from_secs(5)).await;
    if applied(&mut cluster, held).await? != Some(refused) {
        bail!("voter {held} passed the entry its storage refuses");
    }
    limit(&mut cluster, held, NO_LIMIT).await?;
    let caught_up = await_caught_up(&mut cluster, held, leader).await?;
    let installed = raft_index(&mut cluster, held, "snapshot").await?;
    if installed <= waiting {
        bail!("voter {held} caught up without a snapshot: {installed} is not past {waiting}");
    }
    println!(
        "cluster-check: held voter {held} applied {}..={waiting}, then snapshot {installed}, \
         caught_up_ms={}",
        refused + 1,
        caught_up.as_millis()
    );
    cluster.shutdown_all().await
}
