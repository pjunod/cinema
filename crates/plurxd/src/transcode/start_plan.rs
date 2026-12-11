use std::sync::Arc;

use plurx_core::domain::MediaFile;
use plurx_core::store::{PlaybackPlanningSnapshot, ViewSource};

use crate::media_pool::PlanningBinding;

/// One create's planning inputs, read once.
#[derive(Clone, Debug)]
pub(crate) struct StartPlan {
    /// The file, its probe, the planning keys, the generation and the title.
    pub(crate) snapshot: Arc<PlaybackPlanningSnapshot>,
    /// The binding a peer checks its own plan against (unchanged wire type).
    pub(crate) binding: PlanningBinding,
    /// Where the snapshot came from: the replica, or Authority.
    pub(crate) source: ViewSource,
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    origin: OriginPlanning,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[derive(Clone, Debug)]
enum OriginPlanning {
    Ordinary,
    Bounded {
        _funding:
            Option<Arc<plurx_core::adaptive_resources::runtime::attempt_root::OriginPlanPermit>>,
    },
    OrdinaryAfterBoundedRefusal,
}

impl StartPlan {
    pub(crate) fn new(snapshot: PlaybackPlanningSnapshot, source: ViewSource) -> Self {
        let binding = PlanningBinding::from_snapshot(&snapshot);
        Self {
            snapshot: Arc::new(snapshot),
            binding,
            source,
            #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
            origin: OriginPlanning::Ordinary,
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    pub(crate) fn bounded_origin(&self) -> bool {
        matches!(self.origin, OriginPlanning::Bounded { .. })
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    pub(crate) fn allows_exact_fel(&self) -> bool {
        !matches!(self.origin, OriginPlanning::OrdinaryAfterBoundedRefusal)
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    pub(crate) fn mark_bounded_origin(
        &mut self,
        funding: Option<
            Arc<plurx_core::adaptive_resources::runtime::attempt_root::OriginPlanPermit>,
        >,
    ) {
        self.origin = OriginPlanning::Bounded { _funding: funding };
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    pub(crate) fn mark_ordinary_after_bounded_refusal(&mut self) {
        self.origin = OriginPlanning::OrdinaryAfterBoundedRefusal;
    }

    /// One planning setting as stored; `None` when unset.
    pub(crate) fn setting(&self, key: &str) -> Option<&str> {
        self.snapshot.settings.get(key).map(String::as_str)
    }

    /// A boolean planning setting with the store's own parsing and default.
    pub(crate) fn switch(&self, key: &str, default: bool) -> bool {
        plurx_core::store::stored_switch(self.setting(key), default)
    }

    /// Whether the plan describes exactly this file revision: id, size and
    /// modification time.
    pub(crate) fn describes(&self, file: &MediaFile) -> bool {
        let planned = &self.snapshot.file;
        planned.id == file.id && planned.size == file.size && planned.mtime == file.mtime
    }

    /// The stored probe the plan holds for `file`, when it describes exactly
    /// that revision; `None` asks the caller to read it.
    pub(crate) fn probe_for(&self, file: &MediaFile) -> Option<Option<&str>> {
        self.describes(file)
            .then(|| self.snapshot.probe_json.as_deref())
    }
}
