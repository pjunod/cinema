//! Bind a buffered response allocation to the SAME admitted finite role.
use super::super::response_memory::{
    FiniteClientStateLease, FiniteMetadataLease, FiniteResponseBuffer, ResponseBudget,
};
use super::*;

impl NodeResourceRuntime {
    /// Called synchronously after prepare and before any selected-path native
    /// entry. A recovering role never reconstructs allocation authority.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current direct/copy response builders are Linux-only; preserve the original-budget installation guard on other platforms."
        )
    )]
    pub(in crate::adaptive_resources::runtime) fn install_finite_response_budget(
        &self,
        owner: &OwnedPreparation,
        index: usize,
        budget: Arc<ResponseBudget>,
    ) -> Result<(), OperationError> {
        self.validate_preparation(owner)?;
        let mut bundle = owner.state.try_lock().map_err(|_| OperationError::State)?;
        let role = bundle.roles.get_mut(index).ok_or(OperationError::State)?;
        if role.response_budget.is_some()
            || role.finite_vod.is_some()
            || {
                #[cfg(target_os = "linux")]
                {
                    role.copy_vod.is_some()
                }
                #[cfg(not(target_os = "linux"))]
                {
                    false
                }
            }
            || !role.bootstrap.is_empty()
            || role.transition.is_some()
            || role.refunded
        {
            return Err(OperationError::State);
        }
        role.response_budget = Some(budget);
        Ok(())
    }

    pub(in crate::adaptive_resources::runtime) async fn reserve_finite_metadata_partitions(
        &self,
        owner: &OwnedPreparation,
        index: usize,
        required_bytes: usize,
        client_limit: usize,
    ) -> Result<(FiniteMetadataLease, FiniteClientStateLease), OperationError> {
        self.validate_preparation(owner)?;
        // The reservation and budget already exist before durable prepare is
        // resolved. Metadata construction grants no selected native entry.
        let bundle = owner.state.lock().await;
        let role = bundle.roles.get(index).ok_or(OperationError::State)?;
        if role.refunded || role.transition.is_some() {
            return Err(OperationError::State);
        }
        role.response_budget
            .as_ref()
            .ok_or(OperationError::State)?
            .reserve_metadata_partitions(required_bytes, client_limit)
    }

    pub(in crate::adaptive_resources::runtime) async fn wait_finite_allocations_release(
        &self,
        owner: &OwnedPreparation,
        index: usize,
        deadline: std::time::Instant,
    ) -> Result<(), OperationError> {
        self.validate_preparation(owner)?;
        let budget = {
            let bundle = owner.state.lock().await;
            let role = bundle.roles.get(index).ok_or(OperationError::State)?;
            if role.refunded {
                return Ok(());
            }
            Arc::clone(role.response_budget.as_ref().ok_or(OperationError::State)?)
        };
        budget.wait_drained(deadline).await
    }

    pub(in crate::adaptive_resources::runtime) async fn allocate_finite_response_buffer(
        &self,
        owner: &OwnedPreparation,
        index: usize,
        requested_member: Uuid,
        capacity: usize,
        deadline: std::time::Instant,
    ) -> Result<FiniteResponseBuffer, OperationError> {
        self.validate_preparation(owner)?;
        if std::time::Instant::now() >= deadline {
            return Err(OperationError::Deadline);
        }
        let slot = loop {
            let bundle = owner.state.lock().await;
            self.eligible(&bundle)?;
            let role = bundle.roles.get(index).ok_or(OperationError::State)?;
            // A joined producer may still have an Open asset while native
            // reader entry is fenced. Its existing response-memory budget
            // remains usable; only non-ready allocation waits for S.
            let allocation_ready = role
                .bootstrap
                .get(&requested_member)
                .is_some_and(|native| native.response_allocation_ready());
            if !allocation_ready {
                if let Some(progress) = bootstrap::finite_handoff_progress(role, requested_member) {
                    bootstrap::wait_for_handoff(bundle, progress, deadline).await?;
                    continue;
                }
            }
            let member = if role.bootstrap.contains_key(&requested_member) {
                requested_member
            } else {
                role.retirement
                    .as_ref()
                    .and_then(|retirement| retirement.resolve_source_member(requested_member))
                    .ok_or(OperationError::State)?
            };
            let bootstrap = role.bootstrap.get(&member).ok_or(OperationError::State)?;
            // A client that stopped waiting mid-commit leaves its read's journal
            // step unobserved here. That is no refusal: a publication clock
            // that took it for one retired a healthy session.
            if !role.refunded && bootstrap.response_allocation_waits(role.transition.is_some()) {
                if let Some(progress) = bootstrap::io_slot_held(role, member) {
                    self.wait_for_io_slot(bundle, index, member, progress, deadline)
                        .await?;
                    continue;
                }
            }
            if role.refunded
                || role.transition.is_some()
                || !bootstrap.response_allocation_ready()
                || std::time::Instant::now() >= deadline
            {
                return Err(OperationError::State);
            }
            break role
                .response_budget
                .as_ref()
                .ok_or(OperationError::State)?
                .reserve(capacity)?;
        };
        if std::time::Instant::now() >= deadline {
            return Err(OperationError::Deadline);
        }
        FiniteResponseBuffer::allocate(slot, capacity)
    }
}
