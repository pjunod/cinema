//! Exact ordinary contained graph launch/stop qualification.
use super::*;
use crate::adaptive_resources::runtime::finite_vod::{history_basis_for_trial, SoftwareVodRequest};
use std::io::Read as _;
use std::os::fd::{AsRawFd, BorrowedFd};

// These are a supported operating envelope, not the maximum of samples.
// A profile enters this envelope only through verified output and the known
// final receipt of its original ordinary, deliberately stopped owner.
// Startup bounds plurx's own work from preparation to the first verified
// segment: the time its writer is blocked waiting for the encoder's output
// (the encoder's warm-up) is not plurx startup and is excluded.
const STARTUP_BOUND: Duration = Duration::from_secs(1);
const CLEANUP_BOUND: Duration = crate::resource_policy::LOCAL_TRIAL_CLEANUP_BOUND;
const QUALIFICATION_AGE: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::adaptive_resources::runtime) struct FiniteTrialKey {
    workload: [u8; 32],
    recipe: [u8; 32],
    executable: [u8; 32],
    limit_epoch: u64,
    native_memory: u64,
    native_tasks: u32,
}

/// Capture under the original application admission lock while the exact
/// ordinary producer is the only protected owner. Other acquisitions change
/// the generation and cannot be hidden by subsequent release.
pub struct FiniteQualificationWindow {
    epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
    captured: u64,
}

impl FiniteQualificationWindow {
    pub fn capture(epoch: std::sync::Arc<std::sync::atomic::AtomicU64>) -> Self {
        let captured = epoch.load(std::sync::atomic::Ordering::Acquire);
        Self { epoch, captured }
    }

    fn unchanged(&self) -> bool {
        self.captured != u64::MAX
            && self.epoch.load(std::sync::atomic::Ordering::Acquire) == self.captured
    }
}

/// Charge the original trial from permit issuance through its first verified
/// segment. Only the original writer's observed pipe waits pause this clock.
pub(in crate::adaptive_resources::runtime) struct TrialStartupWork {
    remaining: Duration,
    phase: StartupWorkPhase,
}

enum StartupWorkPhase {
    Charging(Instant),
    WaitingForOutput(Instant),
    OutputPublished(Instant),
    Exhausted,
}

impl TrialStartupWork {
    pub(in crate::adaptive_resources::runtime) fn new(issued_at: Instant) -> Self {
        Self {
            remaining: STARTUP_BOUND,
            phase: StartupWorkPhase::Charging(issued_at),
        }
    }

    pub(in crate::adaptive_resources::runtime) fn begin_pipe_wait(&mut self, now: Instant) -> bool {
        let StartupWorkPhase::Charging(since) = self.phase else {
            return false;
        };
        self.remaining = now
            .checked_duration_since(since)
            .and_then(|elapsed| self.remaining.checked_sub(elapsed))
            .unwrap_or_default();
        self.phase = if self.remaining.is_zero() {
            StartupWorkPhase::Exhausted
        } else {
            StartupWorkPhase::WaitingForOutput(now)
        };
        true
    }

    pub(in crate::adaptive_resources::runtime) fn end_pipe_wait(&mut self, now: Instant) -> bool {
        let StartupWorkPhase::WaitingForOutput(since) = self.phase else {
            return false;
        };
        self.phase = if since <= now {
            StartupWorkPhase::Charging(now)
        } else {
            StartupWorkPhase::Exhausted
        };
        true
    }

    pub(in crate::adaptive_resources::runtime) fn first_segment_published(&mut self) -> bool {
        match self.phase {
            StartupWorkPhase::Charging(since) => {
                self.phase = StartupWorkPhase::OutputPublished(since);
                true
            }
            StartupWorkPhase::WaitingForOutput(_) => {
                // A serial writer cannot publish while its pipe read is pending.
                self.phase = StartupWorkPhase::Exhausted;
                true
            }
            StartupWorkPhase::OutputPublished(_) | StartupWorkPhase::Exhausted => false,
        }
    }

    /// The outer option represents usable evidence. The inner option is
    /// absent only while the writer has reported a pending encoder read.
    pub(in crate::adaptive_resources::runtime) fn deadline(
        &self,
        now: Instant,
    ) -> Option<Option<Instant>> {
        match self.phase {
            StartupWorkPhase::Charging(since) | StartupWorkPhase::OutputPublished(since) => {
                let deadline = since.checked_add(self.remaining)?;
                (since <= now && now < deadline).then_some(Some(deadline))
            }
            StartupWorkPhase::WaitingForOutput(since) => (since <= now).then_some(None),
            StartupWorkPhase::Exhausted => None,
        }
    }

    pub(in crate::adaptive_resources::runtime) fn verified(&self, now: Instant) -> bool {
        matches!(self.phase, StartupWorkPhase::OutputPublished(_)) && self.deadline(now).is_some()
    }
}

#[derive(Default)]
pub(in crate::adaptive_resources::runtime) struct FiniteTimingWitness {
    key: Option<FiniteTrialKey>,
    started: Option<Instant>,
    // Writer time blocked on the producer's output before the first verified
    // segment; excluded from the startup bound.
    producer_wait: Duration,
    // An ordinary producer parked until its session publication activated
    // its driver. A trial starts without that wait and publishes only after
    // verified output, so this time is excluded from the startup bound too.
    publication_wait: Duration,
    startup_proved: bool,
    stop_requested: Option<Instant>,
    startup_scope: Option<FiniteQualificationWindow>,
    stop_scope: Option<FiniteQualificationWindow>,
}

impl FiniteTimingWitness {
    pub(in crate::adaptive_resources::runtime) fn new(key: Option<FiniteTrialKey>) -> Self {
        Self {
            key,
            ..Self::default()
        }
    }

    pub(in crate::adaptive_resources::runtime) fn set_start_scope(
        &mut self,
        scope: FiniteQualificationWindow,
    ) {
        if self.started.is_none() && !self.startup_proved {
            self.startup_scope = Some(scope);
        }
    }

    pub(in crate::adaptive_resources::runtime) fn set_stop_scope(
        &mut self,
        scope: FiniteQualificationWindow,
    ) {
        if self.stop_requested.is_none() {
            self.stop_scope = Some(scope);
        }
    }

    pub(in crate::adaptive_resources::runtime) fn outside_supported_io(&mut self) {
        self.key = None;
    }

    pub(in crate::adaptive_resources::runtime) fn start(&mut self, now: Instant) {
        if self.key.is_some() {
            self.started.get_or_insert(now);
        }
    }

    pub(in crate::adaptive_resources::runtime) fn producer_waited(&mut self, wait: Duration) {
        if self.started.is_some() {
            self.producer_wait = self.producer_wait.saturating_add(wait);
        }
    }

    pub(in crate::adaptive_resources::runtime) fn publication_waited(
        &mut self,
        parked: Instant,
        activated: Instant,
    ) {
        if let Some(started) = self.started {
            let wait = activated.saturating_duration_since(parked.max(started));
            self.publication_wait = self.publication_wait.saturating_add(wait);
        }
    }

    pub(in crate::adaptive_resources::runtime) fn verified_publish(&mut self, now: Instant) {
        if let Some(started) = self.started.take() {
            self.startup_proved = self
                .startup_scope
                .take()
                .is_some_and(|scope| scope.unchanged())
                && self.stop_requested.is_none()
                && now.checked_duration_since(started).is_some_and(|time| {
                    time.saturating_sub(self.producer_wait)
                        .saturating_sub(self.publication_wait)
                        <= STARTUP_BOUND
                });
            self.producer_wait = Duration::ZERO;
            self.publication_wait = Duration::ZERO;
        }
    }

    pub(in crate::adaptive_resources::runtime) fn stop(&mut self, now: Instant) {
        if self.startup_proved {
            self.stop_requested.get_or_insert(now);
        }
    }

    pub(in crate::adaptive_resources::runtime) fn take_stopped(
        &mut self,
    ) -> Option<FiniteStoppedProfile> {
        Some(FiniteStoppedProfile {
            key: self.key.take()?,
            stop_requested: self.stop_requested.take()?,
            scope: self.stop_scope.take()?,
        })
    }
}

pub(in crate::adaptive_resources::runtime) struct FiniteStoppedProfile {
    key: FiniteTrialKey,
    stop_requested: Instant,
    scope: FiniteQualificationWindow,
}

#[derive(Clone, Copy)]
pub(in crate::adaptive_resources::runtime) struct QualifiedFiniteTrial {
    key: FiniteTrialKey,
    verified_at: Instant,
}

impl NodeResourceRuntime {
    /// Only original owners that verify memory-backed source and output
    /// descriptors can qualify this recipe. Matching the key does not prove
    /// current I/O backing, which the next original owner checks again.
    pub(in crate::adaptive_resources::runtime) fn finite_trial_key(
        &self,
        request: &SoftwareVodRequest,
    ) -> Option<FiniteTrialKey> {
        let native = request.native_plan.as_ref()?;
        self.rendition_root.as_ref()?;
        if request.sources.is_empty() {
            return None;
        }
        let (workload, recipe) = history_basis_for_trial(request)?;
        Some(FiniteTrialKey {
            workload,
            recipe,
            executable: request.command.executable().sha256(),
            limit_epoch: request.demand.limit_epoch,
            native_memory: native.limits.memory_bytes(),
            native_tasks: native.limits.tasks(),
        })
    }

    pub(in crate::adaptive_resources::runtime) fn qualify_finalized_finite_stop(
        &self,
        stopped: FiniteStoppedProfile,
        now: Instant,
    ) {
        let Ok(mut policy) = self.finite_policy.lock() else {
            return;
        };
        let index = policy
            .qualifications
            .iter()
            .position(|entry| entry.is_some_and(|entry| entry.key == stopped.key));
        let qualified = stopped.scope.unchanged()
            && now
                .checked_duration_since(stopped.stop_requested)
                .is_some_and(|elapsed| elapsed <= CLEANUP_BOUND);
        if !qualified {
            if let Some(index) = index {
                policy.qualifications[index] = None;
            }
            return;
        }
        let index = index.or_else(|| {
            policy.qualifications.iter().position(|entry| {
                entry.is_none_or(|entry| {
                    now.saturating_duration_since(entry.verified_at) > QUALIFICATION_AGE
                })
            })
        });
        if let Some(index) = index {
            policy.qualifications[index] = Some(QualifiedFiniteTrial {
                key: stopped.key,
                verified_at: now,
            });
            tracing::debug!(
                target: "plurx_core::adaptive_resources",
                "original finite native start and close qualified the trial envelope"
            );
        }
    }

    pub(in crate::adaptive_resources::runtime) fn qualified_trial_bounds(
        &self,
        key: FiniteTrialKey,
        now: Instant,
    ) -> Option<(Duration, Duration)> {
        self.finite_policy
            .lock()
            .ok()?
            .qualifications
            .iter()
            .flatten()
            .any(|entry| {
                entry.key == key
                    && now
                        .checked_duration_since(entry.verified_at)
                        .is_some_and(|elapsed| elapsed <= QUALIFICATION_AGE)
            })
            .then_some((STARTUP_BOUND, CLEANUP_BOUND))
    }
}

pub(in crate::adaptive_resources::runtime) fn local_memory_filesystem(
    fd: BorrowedFd<'_>,
    mount: &crate::resource_custody::codec_v2::NativeValue<u64>,
) -> bool {
    let crate::resource_custody::codec_v2::NativeValue::Known { value: mount } = mount else {
        return false;
    };
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the borrowed descriptor remains open and fstatfs initializes the output on success.
    let tmpfs = unsafe {
        libc::fstatfs(fd.as_raw_fd(), stat.as_mut_ptr()) == 0
            && stat.assume_init().f_type == libc::TMPFS_MAGIC
    };
    if !tmpfs {
        return false;
    }
    // The kernel makes noswap immutable for a tmpfs instance. A default
    // tmpfs can still share a block device through swap, even though the
    // child leaf itself has swap disabled. Keep this evidence in the
    // original blocking operation and refuse unavailable/truncated rows.
    let Ok(mut file) = std::fs::File::open("/proc/self/mountinfo") else {
        return false;
    };
    let mut data = [0u8; 32 * 1024];
    let mut read = 0;
    while read < data.len() {
        match file.read(&mut data[read..]) {
            Ok(0) => break,
            Ok(count) => read += count,
            Err(_) => return false,
        }
    }
    data[..read]
        .split_inclusive(|byte| *byte == b'\n')
        .any(|row| tmpfs_mount_disables_swap(row, *mount))
}

fn tmpfs_mount_disables_swap(row: &[u8], mount: u64) -> bool {
    if !row.ends_with(b"\n") {
        return false;
    }
    let Ok(row) = std::str::from_utf8(row) else {
        return false;
    };
    let Some((prefix, suffix)) = row.split_once(" - ") else {
        return false;
    };
    if prefix
        .split_ascii_whitespace()
        .next()
        .and_then(|id| id.parse().ok())
        != Some(mount)
    {
        return false;
    }
    let mut fields = suffix.split_ascii_whitespace();
    fields.next() == Some("tmpfs")
        && fields
            .nth(1)
            .is_some_and(|options| options.split(',').any(|option| option == "noswap"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    };

    #[test]
    fn tmpfs_scope_requires_complete_same_mount_explicit_noswap() {
        let scope = b"32 20 0:101 / /dir rw,nosuid - tmpfs tmpfs rw,mode=700,noswap\n";
        assert!(tmpfs_mount_disables_swap(scope, 32));
        assert!(!tmpfs_mount_disables_swap(scope, 31));
        assert!(!tmpfs_mount_disables_swap(&scope[..scope.len() - 1], 32));
        assert!(!tmpfs_mount_disables_swap(
            b"32 20 0:101 / /noswap rw,noswap - tmpfs tmpfs rw,mode=700\n",
            32,
        ));
    }

    #[test]
    fn startup_bound_excludes_only_the_writer_wait_for_producer_output() {
        let epoch = Arc::new(AtomicU64::new(1));
        let key = FiniteTrialKey {
            workload: [1; 32],
            recipe: [2; 32],
            executable: [3; 32],
            limit_epoch: 1,
            native_memory: 64 * 1024 * 1024,
            native_tasks: 4,
        };
        let start = Instant::now();
        let proved = |wait: Duration, published: Duration| {
            let mut witness = FiniteTimingWitness::new(Some(key));
            witness.set_start_scope(FiniteQualificationWindow::capture(Arc::clone(&epoch)));
            // A wait reported before the start is not part of this startup.
            witness.producer_waited(Duration::from_secs(5));
            witness.start(start);
            witness.producer_waited(wait);
            witness.verified_publish(start + published);
            witness.set_stop_scope(FiniteQualificationWindow::capture(Arc::clone(&epoch)));
            witness.stop(start + published + Duration::from_millis(10));
            witness.take_stopped().is_some()
        };
        // 1.6 s with 0.6 s of encoder warm-up is 1.0 s of plurx startup.
        assert!(proved(
            Duration::from_millis(600),
            Duration::from_millis(1600)
        ));
        assert!(!proved(
            Duration::from_millis(500),
            Duration::from_millis(1600)
        ));
        assert!(!proved(Duration::ZERO, Duration::from_millis(1001)));
    }

    #[test]
    fn startup_bound_excludes_only_the_publication_wait_after_its_start() {
        let epoch = Arc::new(AtomicU64::new(1));
        let key = FiniteTrialKey {
            workload: [1; 32],
            recipe: [2; 32],
            executable: [3; 32],
            limit_epoch: 1,
            native_memory: 64 * 1024 * 1024,
            native_tasks: 4,
        };
        let start = Instant::now() + Duration::from_secs(1);
        let ms = Duration::from_millis;
        let proved = |parked: Instant, activated: Instant, published: Duration| {
            let mut witness = FiniteTimingWitness::new(Some(key));
            witness.set_start_scope(FiniteQualificationWindow::capture(Arc::clone(&epoch)));
            witness.start(start);
            witness.publication_waited(parked, activated);
            witness.verified_publish(start + published);
            witness.set_stop_scope(FiniteQualificationWindow::capture(Arc::clone(&epoch)));
            witness.stop(start + published + ms(10));
            witness.take_stopped().is_some()
        };
        // 1.6 s with 0.6 s parked for publication is 1.0 s of startup.
        assert!(proved(start, start + ms(600), ms(1600)));
        assert!(!proved(start, start + ms(500), ms(1600)));
        // Parking that began before the start only counts from the start.
        assert!(!proved(start - ms(400), start + ms(200), ms(1600)));
        assert!(proved(start - ms(400), start + ms(600), ms(1600)));
    }

    #[test]
    fn intervening_acquisition_invalidates_exact_start_or_stop_window() {
        let epoch = Arc::new(AtomicU64::new(1));
        let key = FiniteTrialKey {
            workload: [1; 32],
            recipe: [2; 32],
            executable: [3; 32],
            limit_epoch: 1,
            native_memory: 64 * 1024 * 1024,
            native_tasks: 4,
        };
        let start = Instant::now();
        let mut stopped = FiniteTimingWitness::new(Some(key));
        stopped.set_start_scope(FiniteQualificationWindow::capture(Arc::clone(&epoch)));
        stopped.start(start);
        epoch.fetch_add(1, Ordering::Release);
        stopped.verified_publish(start + Duration::from_millis(10));
        stopped.set_stop_scope(FiniteQualificationWindow::capture(Arc::clone(&epoch)));
        stopped.stop(start + Duration::from_millis(20));
        assert!(stopped.take_stopped().is_none());

        let mut stopped = FiniteTimingWitness::new(Some(key));
        stopped.set_start_scope(FiniteQualificationWindow::capture(Arc::clone(&epoch)));
        stopped.start(start);
        stopped.verified_publish(start + Duration::from_millis(10));
        stopped.set_stop_scope(FiniteQualificationWindow::capture(Arc::clone(&epoch)));
        stopped.stop(start + Duration::from_millis(20));
        let proof = stopped
            .take_stopped()
            .expect("same candidate start and stop");
        epoch.fetch_add(1, Ordering::Release);
        assert!(
            !proof.scope.unchanged(),
            "a new owner invalidates qualification through final closure"
        );
    }
}

#[cfg(test)]
mod trial_startup_work_tests {
    use super::*;

    #[test]
    fn trial_charges_work_through_verification_excluding_only_observed_pipe_waits() {
        let issued = Instant::now();
        let at = |ms| issued + Duration::from_millis(ms);
        let mut work = TrialStartupWork::new(issued);
        assert_eq!(work.deadline(at(200)), Some(Some(at(1000))));
        assert!(work.begin_pipe_wait(at(600)));
        assert_eq!(work.deadline(at(1200)), Some(None));
        assert!(!work.verified(at(1200)));
        assert!(work.end_pipe_wait(at(1300)));
        assert_eq!(work.deadline(at(1400)), Some(Some(at(1700))));
        assert!(work.first_segment_published());
        assert!(!work.begin_pipe_wait(at(1510)));
        assert!(work.verified(at(1699)));
        assert!(!work.verified(at(1700)));
    }

    #[test]
    fn an_expired_startup_cannot_be_revived_by_a_late_pipe_wait() {
        let issued = Instant::now();
        let mut work = TrialStartupWork::new(issued);
        let expired = issued + STARTUP_BOUND;
        assert_eq!(work.deadline(expired), None);
        assert!(work.begin_pipe_wait(expired));
        assert!(!work.end_pipe_wait(expired + Duration::from_millis(10)));
        assert!(!work.first_segment_published());
        assert!(!work.verified(expired));
    }

    #[test]
    fn publication_during_a_pending_read_loses_the_startup_evidence() {
        let issued = Instant::now();
        let mut work = TrialStartupWork::new(issued);
        assert!(work.begin_pipe_wait(issued));
        assert!(work.first_segment_published());
        assert_eq!(work.deadline(issued), None);
        assert!(!work.verified(issued));
    }
}
