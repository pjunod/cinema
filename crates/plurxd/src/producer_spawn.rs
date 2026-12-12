//! One construction path for long-lived FFmpeg producers.
//!
//! The builder lives in `plurxd-media`; this path keeps daemon callers intact.
//! The reap test below stays here because it drives the daemon's producer slot.

pub(crate) use plurxd_media::producer_spawn::*;

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::io::Write as _;

    fn child(mode: &str) -> Vec<String> {
        vec![
            "--exact".to_owned(),
            "producer_spawn::tests::child_main".to_owned(),
            "--nocapture".to_owned(),
            format!("--ignored={mode}"),
        ]
    }

    #[test]
    fn child_main() {
        if let Ok("hold") = std::env::var("PLURX_PRODUCER_CHILD_MODE").as_deref() {
            println!("pid={}", std::process::id());
            std::io::stdout().flush().expect("flush child pid");
            std::thread::sleep(std::time::Duration::from_secs(300));
        }
    }

    fn holding_spawn() -> Spawned {
        let cache = tempfile::tempdir().expect("runtime cache");
        let mut args = child("hold");
        args.pop();
        let spawned = spawn(
            &std::env::current_exe().expect("test executable"),
            &args,
            SpawnOptions {
                runtime_cache: cache.path(),
                progress: Progress::None,
                descriptors: Descriptors::default(),
                env: &[("PLURX_PRODUCER_CHILD_MODE", OsStr::new("hold"))],
                work: crate::process_control::ChildWork::background("producer test"),
            },
        )
        .expect("spawn holding child");
        // The environment is copied into the child during spawn; the fixture
        // does not need the directory after that point.
        drop(cache);
        spawned
    }

    async fn child_pid(stdout: &mut tokio::process::ChildStdout) -> u32 {
        use tokio::io::AsyncBufReadExt as _;

        let mut lines = tokio::io::BufReader::new(stdout).lines();
        while let Some(line) = lines.next_line().await.expect("read child pid") {
            if let Some(pid) = line.trim().strip_prefix("pid=") {
                return pid.parse().expect("numeric child pid");
            }
        }
        panic!("child exited before reporting its pid")
    }

    #[cfg(unix)]
    fn process_exists(pid: u32) -> bool {
        let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
        result == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }

    #[cfg(windows)]
    fn process_exists(pid: u32) -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        };

        let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if process.is_null() {
            return false;
        }
        let wait = unsafe { WaitForSingleObject(process, 0) };
        unsafe { CloseHandle(process) };
        wait == WAIT_TIMEOUT
    }

    async fn wait_until_reaped(pid: u32) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while process_exists(pid) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("spawned child was killed and reaped");
    }

    #[tokio::test]
    async fn job_owned_spawn_follows_the_vod_slot_through_confirmed_reap() {
        let mut spawned = holding_spawn();
        let pid = child_pid(&mut spawned.stdout).await;
        let Spawned {
            child,
            child_job,
            stdout,
            stderr,
        } = spawned;
        drop((stdout, stderr));

        let slot = crate::prodrun::ProducerSlot::new();
        slot.attach_job_owned(child, child_job, 0, None).await;
        slot.perform(
            crate::prodexec::Step::Terminate {
                why: crate::prodexec::Termination::Idle,
            },
            || {},
        )
        .await
        .expect("terminate and reap the shared-builder child");
        wait_until_reaped(pid).await;
    }
}
