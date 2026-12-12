//! Ambient byte allowance for readers that do not own a source lease.

use std::{future::Future, sync::Arc};

#[async_trait::async_trait]
pub(crate) trait SourceBudget: Send + Sync {
    async fn allowance(&self, want: usize) -> Result<usize, String>;
}

tokio::task_local! { static SOURCE_BUDGET: Arc<dyn SourceBudget>; }

pub(crate) async fn scope<T>(budget: Arc<dyn SourceBudget>, work: impl Future<Output = T>) -> T {
    SOURCE_BUDGET.scope(budget, work).await
}

pub(crate) fn current() -> Option<Arc<dyn SourceBudget>> {
    SOURCE_BUDGET.try_with(Arc::clone).ok()
}
