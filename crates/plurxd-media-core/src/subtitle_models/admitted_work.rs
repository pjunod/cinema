//! Lifetime carriers for existing admitted subtitle workers, never admission or closure proof.
use crate::fragment_admission::FragmentAdmission;
use plurx_core::process::bounded::{self, OriginalWorkKeeper};
use std::{future::Future, sync::Arc};

pub(crate) use plurxd_base::admitted_work::spawn_blocking;

/// Scope only an already acquired original admission. Download/discovery with
/// no admission stays unadmitted; spawned workers explicitly capture this Arc.
pub(crate) async fn scope<T>(
    admission: Option<&Arc<FragmentAdmission>>,
    operation: impl Future<Output = T>,
) -> T {
    if let Some(admission) = admission {
        let keeper: Arc<dyn OriginalWorkKeeper> = admission.clone();
        bounded::with_original_work_keeper(keeper, operation).await
    } else {
        operation.await
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests;
