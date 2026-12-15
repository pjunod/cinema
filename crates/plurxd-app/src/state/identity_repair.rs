//! Bounded, node-local identity repair previews shared by the job manager.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use plurx_core::store::{
    IdentityRepairPlan, IdentityRepairSnapshot, IDENTITY_REPAIR_PLAN_BYTES_MAX,
};
use tokio::sync::Mutex;

#[derive(Debug)]
pub enum CacheError {
    Encode(String),
    TooLarge,
    Busy,
    Unknown,
    NotFound,
    WrongNode(String),
    Expired,
}

pub const PLAN_TTL: Duration = Duration::from_secs(15 * 60);
const PLAN_CACHE_MAX: usize = 8;

#[derive(Clone, Default)]
pub struct IdentityRepairCache {
    inner: Arc<Mutex<HashMap<String, CachedPlan>>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CachedStatus {
    Ready,
    Applying,
    Applied,
    OutcomeUnknown,
    Stale,
    Blocked,
}

impl CachedStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Applying => "applying",
            Self::Applied => "applied",
            Self::OutcomeUnknown => "outcome_unknown",
            Self::Stale => "stale",
            Self::Blocked => "blocked",
        }
    }

    fn completed(self) -> bool {
        matches!(self, Self::Applied | Self::Stale | Self::Blocked)
    }
}

#[derive(Clone)]
pub struct CachedPlan {
    pub plan_id: String,
    pub node_id: String,
    admin_user_id: i64,
    pub library_id: i64,
    created_at: tokio::time::Instant,
    pub expires_at_unix: i64,
    pub snapshot: IdentityRepairSnapshot,
    pub plan: IdentityRepairPlan,
    pub status: CachedStatus,
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs().min(i64::MAX as u64) as i64)
        .unwrap_or_default()
}

impl IdentityRepairCache {
    pub async fn insert(
        &self,
        node_id: &str,
        admin_user_id: i64,
        library_id: i64,
        snapshot: IdentityRepairSnapshot,
        plan: IdentityRepairPlan,
    ) -> Result<CachedPlan, CacheError> {
        let encoded_bytes = serde_json::to_vec(&(&snapshot, &plan))
            .map_err(|error| CacheError::Encode(error.to_string()))?
            .len();
        if encoded_bytes > IDENTITY_REPAIR_PLAN_BYTES_MAX {
            return Err(CacheError::TooLarge);
        }
        let now = tokio::time::Instant::now();
        let mut plans = self.inner.lock().await;
        plans.retain(|_, entry| {
            entry.created_at + PLAN_TTL > now || entry.status == CachedStatus::Applying
        });
        if plans.len() >= PLAN_CACHE_MAX {
            let candidate = plans
                .iter()
                .filter(|(_, entry)| entry.status.completed())
                .min_by_key(|(_, entry)| entry.created_at)
                .or_else(|| {
                    plans
                        .iter()
                        .filter(|(_, entry)| entry.status != CachedStatus::Applying)
                        .min_by_key(|(_, entry)| entry.created_at)
                })
                .map(|(id, _)| id.clone());
            let Some(candidate) = candidate else {
                return Err(CacheError::Busy);
            };
            plans.remove(&candidate);
        }
        let entry = CachedPlan {
            plan_id: uuid::Uuid::new_v4().to_string(),
            node_id: node_id.to_owned(),
            admin_user_id,
            library_id,
            created_at: now,
            expires_at_unix: now_unix() + PLAN_TTL.as_secs() as i64,
            status: if plan.ready() {
                CachedStatus::Ready
            } else {
                CachedStatus::Blocked
            },
            snapshot,
            plan,
        };
        plans.insert(entry.plan_id.clone(), entry.clone());
        Ok(entry)
    }

    pub async fn get(
        &self,
        plan_id: &str,
        admin_user_id: i64,
        library_id: i64,
        node_id: &str,
    ) -> Result<CachedPlan, CacheError> {
        let mut plans = self.inner.lock().await;
        let Some(entry) = plans.get(plan_id).cloned() else {
            return Err(CacheError::Unknown);
        };
        if entry.admin_user_id != admin_user_id || entry.library_id != library_id {
            return Err(CacheError::NotFound);
        }
        if entry.node_id != node_id {
            return Err(CacheError::WrongNode(entry.node_id));
        }
        if entry.created_at + PLAN_TTL <= tokio::time::Instant::now()
            && entry.status != CachedStatus::Applying
        {
            plans.remove(plan_id);
            return Err(CacheError::Expired);
        }
        Ok(entry)
    }

    pub async fn set_status(&self, plan_id: &str, status: CachedStatus) {
        if let Some(entry) = self.inner.lock().await.get_mut(plan_id) {
            entry.status = status;
        }
    }
}
