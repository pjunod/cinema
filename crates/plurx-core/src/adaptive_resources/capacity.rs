//! Independent known/unknown ceilings. A ceiling that is not set is the
//! machine's (see `resource_limits`); Unknown means it could not be read.
//! Unreadable RAM must not erase measured CPU or handle limits, and zero
//! expansion needs no invented limit.
use super::{AdmissionRefusal, ResourceDimension, ResourceVector};
use crate::process::observation::{Metric, UnknownReason};

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct ResourceCapacity {
    pub cpu_ns_per_second: Metric<u64>,
    pub memory_bytes: Metric<u64>,
    pub handles: Metric<u64>,
    /// Kernel task headroom. Process roots are a known minimum task demand;
    /// producer thread peaks are separately unknown and serialized.
    pub kernel_tasks: Metric<u64>,
    /// Conservative upper bound on process roots; Linux derives this from
    /// task headroom because every root process consumes at least one task.
    pub processes: Metric<u64>,
    pub hardware_slots: Metric<u64>,
    pub tuner_slots: Metric<u64>,
    pub scratch_bytes: Metric<u64>,
}
impl Default for ResourceCapacity {
    fn default() -> Self {
        Self::from(Metric::Unknown(UnknownReason::InsufficientEvidence))
    }
}
impl From<Metric<ResourceVector>> for ResourceCapacity {
    fn from(value: Metric<ResourceVector>) -> Self {
        match value {
            Metric::Known(v) => Self {
                cpu_ns_per_second: Metric::Known(v.cpu_ns_per_second),
                memory_bytes: Metric::Known(v.peak_memory_bytes),
                handles: Metric::Known(v.handles),
                kernel_tasks: Metric::Known(v.processes),
                processes: Metric::Known(v.processes),
                hardware_slots: Metric::Known(v.hardware_slots),
                tuner_slots: Metric::Known(v.tuner_slots),
                scratch_bytes: Metric::Known(v.scratch_bytes),
            },
            Metric::Unknown(reason) => Self {
                cpu_ns_per_second: Metric::Unknown(reason),
                memory_bytes: Metric::Unknown(reason),
                handles: Metric::Unknown(reason),
                kernel_tasks: Metric::Unknown(reason),
                processes: Metric::Unknown(reason),
                hardware_slots: Metric::Unknown(reason),
                tuner_slots: Metric::Unknown(reason),
                scratch_bytes: Metric::Unknown(reason),
            },
        }
    }
}
impl ResourceCapacity {
    /// Each node-measured dimension that is Unknown, with its reason, for
    /// diagnostics. Hardware and tuner slots are counted by their devices'
    /// own owners, not measured here, so they are not listed.
    pub fn unknown_measured(&self) -> Vec<(ResourceDimension, UnknownReason)> {
        [
            (ResourceDimension::Cpu, self.cpu_ns_per_second),
            (ResourceDimension::Memory, self.memory_bytes),
            (ResourceDimension::Handles, self.handles),
            (ResourceDimension::Processes, self.processes),
            (ResourceDimension::KernelTasks, self.kernel_tasks),
            (ResourceDimension::Scratch, self.scratch_bytes),
        ]
        .into_iter()
        .filter_map(|(dimension, metric)| match metric {
            Metric::Unknown(reason) => Some((dimension, reason)),
            Metric::Known(_) => None,
        })
        .collect()
    }

    /// Whether a reservation adding `expansion` passes this capacity's
    /// evidence rule: the ledger's own check with nothing yet held, so an
    /// Unknown ceiling refuses only where the reservation adds to it.
    /// Occupancy is not judged here.
    #[must_use]
    pub fn admits_by_evidence(self, expansion: ResourceVector, serialized_cold: bool) -> bool {
        self.check(ResourceVector::default(), expansion, serialized_cold)
            .is_ok()
    }

    /// The capacity half of the ledger's admission rule against `used`,
    /// the occupancy a snapshot reported: whether adding `expansion` keeps
    /// every known ceiling and has evidence for every dimension it adds to.
    /// Memory is judged with the most permissive (serialized) claim, so a
    /// refusal here is a refusal under every memory claim. Epoch, claim
    /// serialization and the ledger's other rules are not judged here.
    pub fn admits_occupied(
        self,
        used: ResourceVector,
        expansion: ResourceVector,
    ) -> Result<(), AdmissionRefusal> {
        let total = used
            .checked_add(expansion)
            .ok_or(AdmissionRefusal::ArithmeticOverflow)?;
        self.check(total, expansion, true)
    }

    /// [`Self::unknown_measured`] as one log field, `memory=Inaccessible, …`,
    /// or `none`.
    pub fn describe_unknown(&self) -> String {
        let unknown = self.unknown_measured();
        if unknown.is_empty() {
            return "none".into();
        }
        unknown
            .iter()
            .map(|(dimension, reason)| format!("{dimension:?}={reason:?}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Unreadable RAM permits only the explicit serialized-cold producer
    /// policy. Its numeric memory remains a bounded component, never a
    /// fictitious peak. (An uncapped node is not this case: it publishes RAM.)
    /// Kernel task headroom independently checks the known minimum process roots;
    /// unknown producer task peaks are serialized in the ledger, which also sums
    /// known contained task ceilings against this headroom.
    pub(super) fn check(
        self,
        total: ResourceVector,
        expansion: ResourceVector,
        serialized_cold: bool,
    ) -> Result<(), AdmissionRefusal> {
        for (dimension, cap, held, added) in [
            (
                ResourceDimension::Cpu,
                self.cpu_ns_per_second,
                total.cpu_ns_per_second,
                expansion.cpu_ns_per_second,
            ),
            (
                ResourceDimension::Memory,
                self.memory_bytes,
                total.peak_memory_bytes,
                expansion.peak_memory_bytes,
            ),
            (
                ResourceDimension::Handles,
                self.handles,
                total.handles,
                expansion.handles,
            ),
            (
                ResourceDimension::Processes,
                self.processes,
                total.processes,
                expansion.processes,
            ),
            (
                ResourceDimension::KernelTasks,
                self.kernel_tasks,
                total.processes,
                expansion.processes,
            ),
            (
                ResourceDimension::Hardware,
                self.hardware_slots,
                total.hardware_slots,
                expansion.hardware_slots,
            ),
            (
                ResourceDimension::Tuner,
                self.tuner_slots,
                total.tuner_slots,
                expansion.tuner_slots,
            ),
            (
                ResourceDimension::Scratch,
                self.scratch_bytes,
                total.scratch_bytes,
                expansion.scratch_bytes,
            ),
        ] {
            match cap {
                Metric::Known(limit) if held > limit => {
                    return Err(AdmissionRefusal::HardLimit(dimension))
                }
                Metric::Unknown(_)
                    if added != 0
                        && !(serialized_cold && dimension == ResourceDimension::Memory) =>
                {
                    return Err(AdmissionRefusal::InsufficientEvidence);
                }
                _ => {}
            }
        }
        Ok(())
    }
}
