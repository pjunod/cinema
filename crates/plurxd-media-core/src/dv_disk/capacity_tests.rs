//! One conversion tool's admission, against the real manager's pools.
#![cfg(unix)]

use std::path::PathBuf;

use plurx_core::fs_secure::SecureDirectory;
use plurxd_cluster::serving_fence::ServingFence;

use super::super::tests::{test_capacity, tool_run};
use super::super::{run_tool, ToolRun};
use super::*;
#[cfg(target_os = "linux")]
use crate::admission::Priority;
use crate::transcode::TranscodeManager;

const BUDGET: usize = 4;
/// Only a hang guard; nothing here is timed against it.
const HANG: Duration = Duration::from_secs(60);

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(HANG, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting until {what}"));
}

/// A tool that, like FFmpeg, refuses an existing output. It records each start
/// and writes until it is released, so no test races its natural end.
struct SlowTool {
    root: tempfile::TempDir,
    directory: SecureDirectory,
    program: String,
    output: PathBuf,
}

impl SlowTool {
    async fn new() -> Self {
        let root = crate::test_tempdir().expect("tool root");
        let program = root.path().join("slow-tool");
        crate::write_test_executable(
            &program,
            "#!/bin/sh\necho $$ >> \"$2\"\n[ ! -e \"$1\" ] || { echo exists >&2; exit 9; }\n\
             i=0\nuntil [ -e \"$3\" ]; do echo $i >> \"$1\"; i=$((i+1)); sleep 0.05; done\n\
             echo finished\n",
            0o700,
        );
        Self {
            directory: SecureDirectory::open(root.path()).await.expect("directory"),
            program: program.to_str().expect("UTF-8 tool").to_owned(),
            output: root.path().join("output"),
            root,
        }
    }

    /// Let the tool finish.
    fn release(&self) {
        std::fs::write(self.root.path().join("release"), b"").expect("release the tool");
    }

    /// Release it once it has started `count` times and writes.
    async fn release_after_start(&self, count: usize) {
        until("the tool runs again", || {
            self.starts().len() == count && self.lines() > 0
        })
        .await;
        self.release();
    }

    fn starts(&self) -> Vec<i32> {
        std::fs::read_to_string(self.root.path().join("starts"))
            .unwrap_or_default()
            .lines()
            .map(|pid| pid.parse().expect("pid"))
            .collect()
    }

    fn lines(&self) -> usize {
        std::fs::read_to_string(&self.output)
            .unwrap_or_default()
            .lines()
            .count()
    }

    async fn run(
        &self,
        capacity: &TranscodeManager,
        loss: &CancellationToken,
    ) -> Result<String, ConversionError> {
        let args = [
            self.output.clone().into_os_string(),
            self.root.path().join("starts").into_os_string(),
            self.root.path().join("release").into_os_string(),
        ];
        let run = ToolRun {
            threads: 3,
            output: Some((&self.directory, &self.output)),
            ..tool_run(&self.program, &args)
        };
        run_tool(capacity, &run, loss).await
    }

    fn assert_complete(&self) {
        assert!(self.lines() > 0);
        let expected: String = (0..self.lines()).map(|line| format!("{line}\n")).collect();
        assert_eq!(
            std::fs::read_to_string(&self.output).expect("tool output"),
            expected,
            "one uninterrupted output, nothing left of an earlier run"
        );
    }
}

fn deadline_ms() -> u64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock");
    (now + HANG).as_millis().try_into().expect("deadline fits")
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the pid exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[tokio::test]
async fn a_tool_is_charged_while_it_runs_and_only_then() {
    let capacity = test_capacity(BUDGET).await;
    let tool = SlowTool::new().await;
    let loss = CancellationToken::new();
    let observe = async {
        until("the tool writes", || tool.lines() > 0).await;
        let charged = capacity.test_software_threads_in_use();
        tool.release();
        charged
    };
    let (result, charged) = tokio::join!(tool.run(&capacity, &loss), observe);
    assert_eq!(result.expect("tool finishes").trim(), "finished");
    assert_eq!(charged, 3);
    assert_eq!(capacity.test_software_threads_in_use(), 0);
    tool.assert_complete();
}

#[tokio::test]
async fn a_charge_above_the_node_budget_is_clamped_to_it() {
    let capacity = test_capacity(2).await;
    let permit = capacity.try_admit_threads(3).await.expect("clamped");
    assert_eq!(capacity.test_software_threads_in_use(), 2);
    drop(permit);
}

/// The permit goes back only once the whole group is verified stopped, a live
/// start then fits, and the same process finishes the same output.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_viewer_gets_a_stopped_tools_cpu_and_the_tool_then_continues() {
    let capacity = test_capacity(BUDGET).await;
    let admissions = capacity.admissions();
    let tool = SlowTool::new().await;
    let loss = CancellationToken::new();
    let viewer = async {
        until("the tool writes", || tool.lines() > 0).await;
        assert!(
            admissions
                .try_admit_software(BUDGET, 1, Priority::Live)
                .is_none(),
            "a running tool keeps a live start waiting"
        );
        let waiting = capacity.test_mark_live_waiting();
        until("the tool is parked", || admissions.software_in_use() == 0).await;
        let pid = tool.starts()[0];
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("tool is resident");
        let state = stat.rsplit_once(") ").expect("stat").1.chars().next();
        assert_eq!(state, Some('T'), "parked means stopped");
        let live = admissions
            .try_admit_software(BUDGET, BUDGET, Priority::Live)
            .expect("the whole budget is the viewer's");
        drop(waiting);
        let written = tool.lines();
        tokio::time::sleep(PRODUCER_POLL * 3).await;
        assert_eq!(tool.lines(), written, "stopped for as long as they play");
        drop(live);
        until("the tool writes on", || tool.lines() > written).await;
        tool.release();
    };
    let (result, ()) = tokio::join!(tool.run(&capacity, &loss), viewer);
    result.expect("the resumed tool finishes");
    assert_eq!(tool.starts().len(), 1, "it was never started over");
    assert_eq!(admissions.software_in_use(), 0);
    tool.assert_complete();
}

/// Without a verified stop the tool is ended, and starts over on an empty
/// output.
#[cfg(not(target_os = "linux"))]
#[tokio::test]
async fn a_viewer_ends_a_tool_that_cannot_be_parked() {
    let capacity = test_capacity(BUDGET).await;
    let admissions = capacity.admissions();
    let tool = SlowTool::new().await;
    let loss = CancellationToken::new();
    let viewer = async {
        until("the tool writes", || tool.lines() > 0).await;
        let waiting = capacity.test_mark_live_waiting();
        until("the CPU is free", || admissions.software_in_use() == 0).await;
        assert!(!alive(tool.starts()[0]), "released only once reaped");
        tokio::time::sleep(PRODUCER_POLL * 3).await;
        assert_eq!(tool.starts().len(), 1, "not restarted under a viewer");
        drop(waiting);
        tool.release_after_start(2).await;
    };
    let (result, ()) = tokio::join!(tool.run(&capacity, &loss), viewer);
    result.expect("the second run finishes");
    assert_eq!(tool.starts().len(), 2);
    tool.assert_complete();
}

/// A redeploy waits for every restart admission. A conversion must not make it
/// wait for hours, parked or not.
#[tokio::test]
async fn a_planned_outage_ends_the_tool_and_drains() {
    let fence = ServingFence::local();
    let capacity = test_capacity(BUDGET)
        .await
        .with_serving_authority(fence.authority());
    let tool = SlowTool::new().await;
    let loss = CancellationToken::new();
    let outage = async {
        until("the tool writes", || tool.lines() > 0).await;
        let token = fence
            .begin_maintenance_preparation_until(deadline_ms())
            .await
            .expect("outage begins");
        assert!(
            fence
                .wait_for_restart_admissions_until(token, &CancellationToken::new())
                .await,
            "the running tool gave its restart admission back"
        );
        assert!(!alive(tool.starts()[0]), "drained only once reaped");
        fence.cancel_planned_outage_preparation(token, 0).await;
        tool.release_after_start(2).await;
    };
    let (result, ()) = tokio::join!(tool.run(&capacity, &loss), outage);
    result.expect("the tool runs again after the outage is cancelled");
    assert_eq!(tool.starts().len(), 2);
    tool.assert_complete();
}

#[tokio::test]
async fn a_tool_that_keeps_being_ended_defers_instead_of_failing() {
    let capacity = test_capacity(BUDGET).await;
    let tool = SlowTool::new().await;
    let loss = CancellationToken::new();
    let upgrades = async {
        for run in 1..=MAX_TOOL_RESTARTS + 1 {
            until("the tool starts", || {
                tool.starts().len() == run && tool.lines() > 0
            })
            .await;
            let pause = capacity.pause_background_for_upgrade();
            let pid = tool.starts()[run - 1];
            until("the tool ends", || !alive(pid)).await;
            drop(pause);
        }
    };
    let (result, ()) = tokio::join!(tool.run(&capacity, &loss), upgrades);
    assert!(
        matches!(result, Err(ConversionError::Deferred(_))),
        "{result:?}"
    );
    assert_eq!(capacity.test_software_threads_in_use(), 0);
}

#[tokio::test]
async fn lease_loss_ends_the_wait_for_capacity() {
    let capacity = test_capacity(BUDGET).await;
    let _viewer = capacity.test_mark_live_waiting();
    let tool = SlowTool::new().await;
    let loss = CancellationToken::new();
    let lose = async {
        tokio::time::sleep(PRODUCER_POLL).await;
        loss.cancel();
    };
    let (result, ()) = tokio::join!(tool.run(&capacity, &loss), lose);
    let error = result.expect_err("cancelled").to_string();
    assert!(error.contains("conversion lease loss"), "{error}");
    assert!(tool.starts().is_empty(), "nothing ran under a viewer");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn lease_loss_kills_a_parked_tool() {
    let capacity = test_capacity(BUDGET).await;
    let tool = SlowTool::new().await;
    let loss = CancellationToken::new();
    let lose = async {
        until("the tool writes", || tool.lines() > 0).await;
        let _viewer = capacity.test_mark_live_waiting();
        until("the tool is parked", || {
            capacity.test_software_threads_in_use() == 0
        })
        .await;
        loss.cancel();
    };
    let (result, ()) = tokio::join!(tool.run(&capacity, &loss), lose);
    result.expect_err("cancelled");
    let pid = tool.starts()[0];
    until("the stopped tool is reaped", || !alive(pid)).await;
}

#[tokio::test]
async fn an_uncertain_exit_keeps_its_cpu_charged() {
    let capacity = test_capacity(BUDGET).await;
    let admission = admit_tool(&capacity, "tool", 3, &CancellationToken::new())
        .await
        .expect("admitted");
    admission.retain_uncertainty(OriginalWorkUncertainty::LeaderReapFailed);
    assert!(!admission.park(), "an unproved exit cannot return its CPU");
    drop(admission);
    assert_eq!(capacity.test_software_threads_in_use(), 3);
}

/// Before publication a probe waits out an upgrade. A publication that moved
/// the source never waits, because its probe's failure rolls it back.
#[tokio::test]
async fn an_upgrade_holds_a_verification_probe_but_not_a_publication_probe() {
    let capacity = test_capacity(BUDGET).await;
    let loss = CancellationToken::new();
    let viewer = capacity.test_mark_live_waiting();
    assert!(
        try_admit_probe(&capacity).await.is_some(),
        "a viewer does not hold a probe"
    );
    drop(viewer);
    let pause = capacity.pause_background_for_upgrade();
    assert!(try_admit_probe(&capacity).await.is_none());
    let release = async {
        tokio::time::sleep(PRODUCER_POLL * 2).await;
        drop(pause);
        std::time::Instant::now()
    };
    let verification = async {
        let admitted = admit_probe(&capacity, "replacement", &loss).await;
        (admitted.map(drop), std::time::Instant::now())
    };
    let ((admitted, at), released) = tokio::join!(verification, release);
    admitted.expect("admitted after the upgrade");
    assert!(at >= released);
    assert_eq!(capacity.test_software_threads_in_use(), 0);
}
