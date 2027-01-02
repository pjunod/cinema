//! Concrete native factory support and pure finite package projections.
//! Projection creates no native resource, reservation, task or global owner.
use super::finalization_support::{FinalizationSupportLease, SupportPayloadRef};
use super::*;
use crate::adaptive_resources::finalization_support::FinalizationSupportProfile;
use crate::process::contained_launch::{
    FiniteNativeAllowance, FiniteNativeCommand, FiniteNativeProfile,
};
use crate::process::containment::{NativeDomainIdentity, NativeDomainLimits, NativeDomainRoot};
use crate::process::fixed_planning_engine::package::FixedEnginePackage;

/// One daemon-process owner. The detached original reaper can outlive any
/// request or Tokio executor. Keep its original support lease charged for
/// the same process lifetime, even if this runtime is subsequently replaced.
static NATIVE_FACTORY: tokio::sync::Mutex<Option<NativeFactoryOwner>> =
    tokio::sync::Mutex::const_new(None);

struct NativeFactoryOwner {
    ledger: u64,
    lease: FinalizationSupportLease,
    original: Option<NativeFactoryRef>,
}

pub(super) struct NativeFactoryPayload {
    root: std::io::Result<NativeDomainRoot>,
    path: PathBuf,
    reaper_ready: bool,
}
impl NativeFactoryPayload {
    pub(super) fn open(
        path: &std::path::Path,
        identity: NativeDomainIdentity,
        limits: NativeDomainLimits,
        require_clean_parent: bool,
    ) -> Self {
        let root = NativeDomainRoot::open_finite(path, identity, limits, require_clean_parent);
        let reaper_ready =
            root.is_ok() && crate::process::contained_launch::prepare_reaper().is_ok();
        Self {
            root,
            path: path.to_owned(),
            reaper_ready,
        }
    }
}

#[derive(Clone)]
pub(crate) struct NativeFactoryRef(SupportPayloadRef<NativeFactoryPayload>);
impl NativeFactoryRef {
    pub(crate) fn root(&self) -> std::io::Result<&NativeDomainRoot> {
        let root = self
            .0
            .root
            .as_ref()
            .map_err(|error| std::io::Error::from(error.kind()))?;
        if !self.0.reaper_ready {
            return Err(std::io::Error::other("original native reaper unavailable"));
        }
        Ok(root)
    }
    pub(crate) fn verify_finite_limits(&self) -> std::io::Result<()> {
        self.root()?.verify_finite_limits(&self.0.path)
    }
}

fn factory_support_profile(
    path: &std::path::Path,
) -> Result<FinalizationSupportProfile, AdmissionRefusal> {
    let (factory_bytes, handles, factory_records) = NativeDomainRoot::factory_projection();
    let (reaper_bytes, reaper_records) = crate::process::contained_launch::reaper_projection()
        .ok_or(AdmissionRefusal::ArithmeticOverflow)?;
    let bytes = super::finalization_support::native_factory_support_storage_bytes()
        .and_then(|bytes| bytes.checked_add(factory_bytes))
        .and_then(|bytes| bytes.checked_add(path.as_os_str().len()))
        .and_then(|bytes| bytes.checked_add(reaper_bytes))
        .and_then(|bytes| u64::try_from(bytes).ok())
        .ok_or(AdmissionRefusal::ArithmeticOverflow)?;
    FinalizationSupportProfile::native_factory(
        ResourceVector {
            peak_memory_bytes: bytes,
            handles,
            ..ResourceVector::default()
        },
        factory_records
            .checked_add(reaper_records)
            .ok_or(AdmissionRefusal::ArithmeticOverflow)?,
        // Original native reaper thread.
        1,
    )
}

pub(super) struct FiniteNativeRoot {
    path: PathBuf,
    identity: NativeDomainIdentity,
    limits: NativeDomainLimits,
    leaf_limits: Option<NativeDomainLimits>,
    engine_package: Option<Arc<FixedEnginePackage>>,
}

impl FiniteNativeRoot {
    fn producer_limits(&self) -> NativeDomainLimits {
        self.leaf_limits.unwrap_or(self.limits)
    }
}

/// Opaque immutable request selection. Original runtime and captured package
/// must still match at preparation; it grants no native entry or close proof.
pub struct FiniteNativePlan {
    ledger: u64,
    snapshot: Arc<finite_vod::FiniteEngineSnapshot>,
    executable: [u8; 32],
    pub(crate) allowance: FiniteNativeAllowance,
    pub(crate) limits: NativeDomainLimits,
}

impl NodeResourceRuntime {
    /// Startup discovery only: no factory, domain, reservation or reaper is
    /// created. The empty leaves of earlier daemons are removed. An override
    /// names an existing delegated OS location.
    pub fn configure_finite_native_root(
        &mut self,
        override_path: Option<PathBuf>,
        leaf_limits: Option<NativeDomainLimits>,
    ) -> std::io::Result<()> {
        use std::io::Read;
        fn bounded_text(path: &std::path::Path) -> Option<String> {
            let file = std::fs::File::open(path).ok()?;
            let mut bytes = Vec::new();
            file.take(4097).read_to_end(&mut bytes).ok()?;
            if bytes.len() > 4096 {
                return None;
            }
            String::from_utf8(bytes).ok()
        }
        self.native_root = None;
        self.native_root_refusal = None;
        if leaf_limits.is_some() && override_path.is_none() {
            return Err(std::io::Error::other(
                "native leaf limits require an explicit delegated parent",
            ));
        }
        let candidate = override_path.or_else(|| {
            let membership = bounded_text(std::path::Path::new("/proc/thread-self/cgroup"))?;
            let relative = membership
                .lines()
                .find_map(|line| line.strip_prefix("0::"))?;
            if !relative.starts_with('/') || relative.contains("..") {
                return None;
            }
            Some(PathBuf::from("/sys/fs/cgroup").join(relative.trim_start_matches('/')))
        });
        let candidate_path = candidate.clone();
        let inspected = candidate
            .ok_or_else(|| std::io::Error::other("the daemon has no usable cgroup v2 membership"))
            .and_then(|path| {
                crate::process::contained_launch::finite_native_startup_available()?;
                let (identity, limits) = NativeDomainRoot::probe_finite_startup(&path)?;
                if let Some(leaf) = leaf_limits {
                    NativeDomainRoot::verify_finite_leaf_limits(limits, leaf)?;
                }
                match NativeDomainRoot::remove_ended_leaves(&path) {
                    Ok(0) => {}
                    Ok(leaves) => {
                        tracing::info!(leaves, "removed the empty native cgroups of earlier daemons");
                    }
                    Err(error) => {
                        tracing::warn!(%error, "could not look for native cgroups of earlier daemons");
                    }
                }
                Ok(FiniteNativeRoot {
                    path,
                    identity,
                    limits,
                    leaf_limits,
                    engine_package: None,
                })
            });
        match inspected {
            Ok(root) => self.native_root = Some(root),
            Err(error) if leaf_limits.is_some() => return Err(error),
            Err(error) => {
                tracing::info!(
                    path = ?candidate_path,
                    %error,
                    "no delegated native root; finite producers run uncontained"
                );
                self.native_root_refusal = Some(error.to_string());
            }
        }
        Ok(())
    }

    /// Load the installed immutable package inventory during startup, before
    /// a planning attempt can acquire a native role.
    pub fn configure_fixed_planning_engine_package(
        &mut self,
        locator: &str,
    ) -> std::io::Result<()> {
        if let Some(root) = self.native_root.as_mut() {
            root.engine_package = FixedEnginePackage::discover(locator)?.map(Arc::new);
        }
        Ok(())
    }

    #[cfg(all(test, target_arch = "x86_64"))]
    pub(super) fn change_expected_dependency_for_test(&mut self) {
        let package = self
            .native_root
            .as_mut()
            .and_then(|root| root.engine_package.as_mut())
            .and_then(Arc::get_mut)
            .expect("unique installed test package");
        package.change_expected_dependency_for_test();
    }

    pub(super) fn fixed_planning_engine_package(&self) -> Option<Arc<FixedEnginePackage>> {
        self.native_root.as_ref()?.engine_package.clone()
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) fn fixed_planning_native_bound(
        &self,
        limits: NativeDomainLimits,
    ) -> Option<crate::adaptive_resources::ContainedProducerBound> {
        let parent = self.native_root.as_ref()?.limits;
        NativeDomainRoot::verify_finite_leaf_limits(parent, limits).ok()?;
        Some(crate::adaptive_resources::ContainedProducerBound::for_fixed_planning(limits, parent))
    }

    /// Whether this node has the contained finite producer root every
    /// [`Self::finite_native_plan`] needs. Without it no finite command can
    /// be planned here, so a caller can choose another producer before it
    /// captures or compiles anything.
    pub fn has_finite_native_root(&self) -> bool {
        self.native_root.is_some()
    }

    /// Pure structural projection from immutable startup metadata and the
    /// already-captured recipe. Repeated calls leave ledger and handles alone.
    pub fn finite_native_plan(
        &self,
        command: &finite_vod::SoftwareAvcCommand,
    ) -> Option<FiniteNativePlan> {
        let limits = self.native_root.as_ref()?.producer_limits();
        Some(FiniteNativePlan {
            ledger: self.ledger.id,
            snapshot: command.engine_snapshot(),
            executable: command.executable().sha256(),
            allowance: finite_graph_allowance(command.native_command())?,
            limits,
        })
    }

    /// Select the bounded copy recipe against the same verified producer
    /// used to capture its loader inventory. Unsupported packages leave the
    /// command eligible only for the conservative serialized backend.
    pub fn select_copy_native_resources(
        &self,
        command: &mut copy_vod::CopyPipeCommand,
        engine: &planning_probe::FixedPlanningEngineAttestation,
    ) -> Option<(u64, u64)> {
        command.native_engine = None;
        self.native_root.as_ref()?;
        let producer = engine.producer();
        let executable = command.executable();
        let mut captured_digest = [0; 32];
        hex::decode_to_slice(producer.sha256(), &mut captured_digest).ok()?;
        if producer.path() != executable.path()
            || producer.source_identity() != executable.source_identity()
            || captured_digest != executable.sha256()
        {
            return None;
        }
        let snapshot = Arc::new(
            finite_vod::FiniteEngineSnapshot::from_captured(engine.dependencies(), None).ok()?,
        );
        command.native_engine = Some(snapshot);
        let resources = self
            .copy_native_plan(command)
            .and_then(|plan| plan.requested_resources());
        if resources.is_none() {
            command.native_engine = None;
        }
        resources
    }

    pub(super) fn copy_native_plan(
        &self,
        command: &copy_vod::CopyPipeCommand,
    ) -> Option<FiniteNativePlan> {
        let snapshot = command.native_engine.as_ref()?;
        let limits = self.native_root.as_ref()?.producer_limits();
        Some(FiniteNativePlan {
            ledger: self.ledger.id,
            snapshot: Arc::clone(snapshot),
            executable: command.executable().sha256(),
            allowance: finite_graph_allowance(FiniteNativeCommand::RollingCopy(command, snapshot))?,
            limits,
        })
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) fn adaptive_planning_version_limits(&self) -> Option<NativeDomainLimits> {
        let parent = self.native_root.as_ref()?;
        // This leaf is the static version command only. Its limits come
        // from the real packaged-FFprobe containment fixture.
        let limits = NativeDomainLimits::new(64 * 1024 * 1024, 8).ok()?;
        NativeDomainRoot::verify_finite_leaf_limits(parent.limits, limits).ok()?;
        Some(limits)
    }

    #[cfg(target_arch = "x86_64")]
    pub(super) fn adaptive_planning_document_limits(&self) -> Option<NativeDomainLimits> {
        let parent = self.native_root.as_ref()?;
        // Original held-source document fixture with enforced task and
        // memory ceilings. The selected HEVC refinement is a separate root.
        let limits = NativeDomainLimits::new(96 * 1024 * 1024, 16).ok()?;
        NativeDomainRoot::verify_finite_leaf_limits(parent.limits, limits).ok()?;
        Some(limits)
    }

    /// Explicit actual preparation. Serialize the process-wide constructor
    /// before checking capacity or reserving support. There is no await from
    /// original prepayment through recording activation and exact result.
    pub(super) async fn prepare_native_factory(
        self: &Arc<Self>,
        deadline: Instant,
        continuous: Option<&crate::cluster::clock::ContinuousDeadline>,
    ) -> Result<NativeFactoryRef, AdmissionRefusal> {
        let root = self
            .native_root
            .as_ref()
            .ok_or(AdmissionRefusal::Unavailable)?;
        let mut slot = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            NATIVE_FACTORY.lock(),
        )
        .await
        .map_err(|_| AdmissionRefusal::Unavailable)?;
        if super::entry_window_closed(continuous, deadline) {
            return Err(AdmissionRefusal::Unavailable);
        }
        if let Some(owner) = slot.as_ref() {
            if owner.ledger != self.ledger.id {
                return Err(AdmissionRefusal::Unavailable);
            }
            return owner
                .original
                .as_ref()
                .filter(|original| original.root().is_ok())
                .cloned()
                .ok_or(AdmissionRefusal::Unavailable);
        }
        let profile = factory_support_profile(&root.path)?;
        let epoch = self.refresh_admission_capacity(deadline).await?;
        if super::entry_window_closed(continuous, deadline) {
            return Err(AdmissionRefusal::Unavailable);
        }
        let lease = self.reserve_support(profile, epoch)?;
        let owner = slot.insert(NativeFactoryOwner {
            ledger: self.ledger.id,
            lease,
            original: None,
        });
        owner.original = match owner.lease.activate_native_factory(
            &root.path,
            root.identity,
            root.limits,
            root.leaf_limits.is_some(),
        ) {
            Ok(original) => Some(NativeFactoryRef(original)),
            Err(error) => {
                owner.lease.mark_native_factory_unknown();
                return Err(error);
            }
        };
        let original = owner
            .original
            .as_ref()
            .expect("original factory activation recorded");
        if original.root().is_err() {
            owner.lease.mark_native_factory_unknown();
            return Err(AdmissionRefusal::Unavailable);
        }
        Ok(original.clone())
    }
}

fn finite_graph_allowance(command: FiniteNativeCommand<'_>) -> Option<FiniteNativeAllowance> {
    let mut allowance = FiniteNativeProfile::allowance(command)?;
    allowance.requested_bytes = allowance.requested_bytes.checked_add(
        u64::try_from(super::physical_graph::finite_native::setup_storage_bytes()).ok()?,
    )?;
    Some(allowance)
}

impl NodeResourceRuntime {
    /// The plan's leaf ceilings inside this runtime's delegated parent, whose
    /// own ceilings were read at startup and are reverified at every entry.
    pub(super) fn contained_producer_bound(
        &self,
        plan: &FiniteNativePlan,
    ) -> Option<crate::adaptive_resources::ContainedProducerBound> {
        let root = self.native_root.as_ref()?;
        (plan.ledger == self.ledger.id).then(|| {
            crate::adaptive_resources::ContainedProducerBound::new(plan.limits, root.limits)
        })
    }
}

impl FiniteNativePlan {
    /// Extra handles over the trusted three-pipe root and requested bytes
    /// including the original kernel leaf memory ceiling.
    pub fn requested_resources(&self) -> Option<(u64, u64)> {
        Some((
            self.allowance.handles.checked_sub(3)?,
            self.allowance
                .requested_bytes
                .checked_add(self.limits.memory_bytes())?,
        ))
    }
    pub(super) fn matches(
        &self,
        runtime: &NodeResourceRuntime,
        command: &finite_vod::SoftwareAvcCommand,
    ) -> bool {
        self.ledger == runtime.ledger.id
            && self.executable == command.executable().sha256()
            && Arc::ptr_eq(&self.snapshot, &command.engine_snapshot())
            && finite_graph_allowance(command.native_command()) == Some(self.allowance)
            && runtime
                .native_root
                .as_ref()
                .is_some_and(|root| root.producer_limits() == self.limits)
    }
}
