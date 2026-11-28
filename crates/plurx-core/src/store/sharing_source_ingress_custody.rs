//! Source-owned adjunct accounting. These writes never mint driver closure;
//! the retained physical owner authenticates exact receipts before calling Ack.
use super::sharing::{Backend, Statement};
use super::sharing_ingress_custody::{self as ledger, IngressCustodySnapshot};
use crate::{
    error::StoreError,
    sharing::invalid,
    sharing_ingress_custody::{CustodyMutation, IngressRegistration},
    sharing_source_sessions::{
        SourceAdmissionMembers, SourceDispatchAssignment, SourceIngressAdmissionPermission,
    },
};
use async_trait::async_trait;
use uuid::Uuid;

pub(crate) async fn routing<T: Backend>(
    store: &T,
    binding: &crate::sharing_source_sessions::SourceBindingHandle,
    owner: &str,
) -> Result<Option<crate::sharing_ingress_custody::SourceIngressRouting>, StoreError> {
    let hash = crate::sharing_source_sessions::binding_custody_identity(binding, owner, 1);
    Ok(
        ledger::read(store, "source", binding.incarnation_id(), &hash)
            .await?
            .and_then(|row| row.state.source_routing().cloned())
            .filter(|route| route.owner_node_id == owner),
    )
}
/// Untrusted durable routing observation. It cannot be converted to factory,
/// admission, non-admission or physical closure authority.
#[derive(Clone, serde::Deserialize)]
pub struct SourceIngressRoute {
    pub grant_id: Uuid,
    pub viewer_key: String,
    pub incarnation_id: Uuid,
    pub request_fingerprint: String,
    pub playback_id: String,
    pub dispatch_generation: i64,
    pub owner_identity: String,
    pub owner_node_id: String,
    pub registry_boot_id: Uuid,
    pub sealed: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceCustodyWrite {
    Applied,
    ExactReplay,
    /// Metadata fence after an independently verified actual closure receipt.
    ReconciledClosed,
    Refused,
}
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}
// Bare Core has no replicated Source installation or admission authority.
// Keep its SQL guard closed without importing the Hiqlite-only schema module.
fn installed_source_guard() -> String {
    #[cfg(feature = "hiqlite-store")]
    {
        super::sharing_source_schema::installed_guard()
    }
    #[cfg(not(feature = "hiqlite-store"))]
    {
        "0".to_owned()
    }
}
fn source_guard(assignment: &SourceDispatchAssignment) -> String {
    let b = assignment.binding();
    let exact = format!(
        "b.incarnation_id={} AND b.owner_key={} AND b.request_id={} AND b.request_fingerprint={} AND b.playback_id={} AND b.source_server_id={} AND b.catalogue_epoch={} AND b.library_id={} AND b.item_id={} AND b.file_id={} AND b.file_revision={} AND b.reservation_state='held' AND b.dispatch_generation=1",
        quote(&b.incarnation_id().to_string()),
        quote(&b.principal().owner_key()),
        quote(b.request_id()),
        quote(b.request_fingerprint()),
        quote(b.playback_id()),
        quote(&b.source_server_id().to_string()),
        quote(&b.catalogue_epoch().to_string()),
        quote(b.library_id().as_str()),
        quote(b.item_id().as_str()),
        quote(b.file_id().as_str()),
        quote(b.file_revision().as_str())
    );
    format!(
        "({}) AND EXISTS(SELECT 1 FROM sharing_source_session_bindings b JOIN media_session_requests r ON r.incarnation_id=b.incarnation_id AND r.owner_key=b.owner_key AND r.request_id=b.request_id AND r.request_fingerprint=b.request_fingerprint AND r.playback_id=b.playback_id AND r.principal_kind='sharing' AND r.user_id IS NULL AND r.share_grant_id=b.share_grant_id AND r.share_viewer_key=b.share_viewer_key JOIN sharing_identity s ON s.singleton=1 AND s.server_id=b.source_server_id AND s.catalogue_epoch=b.catalogue_epoch WHERE {exact} AND r.owner_node_id={} AND r.state IN('starting','resolved','failed'))",
        installed_source_guard(),
        quote(assignment.owner_node_id())
    )
}
fn assertion(condition: &str) -> Statement {
    (
        format!(
            "INSERT INTO sharing_source_session_bindings(incarnation_id) SELECT NULL WHERE NOT({condition})"
        ),
        vec![],
    )
}
fn snapshot_guard(snapshot: &IngressCustodySnapshot) -> Result<String, StoreError> {
    Ok(format!(
        "EXISTS(SELECT 1 FROM sharing_ingress_custody WHERE principal_kind='source' AND incarnation_id={} AND owner_identity={} AND revision={} AND custody_json={})",
        quote(&snapshot.incarnation_id.to_string()),
        quote(&snapshot.owner_identity),
        snapshot.revision,
        quote(&snapshot.state.encode()?)
    ))
}
/// Admission observes current semantic custody, not an accounting CAS revision.
/// Register/ACK may legitimately change slots while retaining this exact owner.
/// Mutating accounting operations continue to use `snapshot_guard` unchanged.
fn current_admission_guard(
    snapshot: &IngressCustodySnapshot,
    fresh_factory: bool,
) -> Result<String, StoreError> {
    let routing = snapshot.state.source_routing().ok_or_else(invalid)?;
    let routing_json = serde_json::to_string(routing).map_err(|_| invalid())?;
    let open = if fresh_factory {
        // Option<String> decodes both JSON null and an omitted optional field
        // as None. Other JSON types never describe an open registration.
        "AND EXISTS(SELECT 1 FROM json_each(c.custody_json,'$.slots') slot WHERE json_type(slot.value)='object' AND (json_type(slot.value,'$.closed_confirmation')='null' OR json_type(slot.value,'$.closed_confirmation') IS NULL))"
    } else {
        ""
    };
    Ok(format!(
        "EXISTS(SELECT 1 FROM sharing_ingress_custody c WHERE c.principal_kind='source' AND c.incarnation_id={} AND c.owner_identity={} AND json_valid(c.custody_json) AND (SELECT count(*) FROM json_each(c.custody_json))=5 AND json_type(c.custody_json,'$.version')='integer' AND json_extract(c.custody_json,'$.version')=1 AND json_type(c.custody_json,'$.sealed')='false' AND json_type(c.custody_json,'$.slots')='array' AND json_type(c.custody_json,'$.highwater')='array' AND json_type(c.custody_json,'$.source_routing')='object' AND json_extract(c.custody_json,'$.source_routing')={} {open})",
        quote(&snapshot.incarnation_id.to_string()),
        quote(&snapshot.owner_identity),
        quote(&routing_json),
    ))
}
async fn snapshot<T: Backend>(
    store: &T,
    assignment: &SourceDispatchAssignment,
) -> Result<Option<IngressCustodySnapshot>, StoreError> {
    ledger::read(
        store,
        "source",
        assignment.binding().incarnation_id(),
        &assignment.custody_identity(),
    )
    .await
}
// The daemon's dev-dependency enables `fixtures`; release builds carry no
// scheduling seam. Keying by the complete request UUID isolates concurrent tests.
#[cfg(feature = "fixtures")]
#[derive(Default)]
enum InitializationAssertion {
    #[default]
    CurrentAuthority,
    AccountingSnapshotCounterfactual,
}
#[cfg(feature = "fixtures")]
struct InitializationPause {
    reached: tokio::sync::oneshot::Sender<(SourceDispatchAssignment, i64)>,
    release: tokio::sync::oneshot::Receiver<InitializationAssertion>,
    captured: tokio::sync::watch::Sender<bool>,
}
#[cfg(feature = "fixtures")]
static INITIALIZATION_PAUSES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, InitializationPause>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

#[cfg(feature = "fixtures")]
pub struct SourceIngressInitializationPause {
    request_id: String,
    reached: tokio::sync::oneshot::Receiver<(SourceDispatchAssignment, i64)>,
    release: Option<tokio::sync::oneshot::Sender<InitializationAssertion>>,
}
#[cfg(feature = "fixtures")]
impl SourceIngressInitializationPause {
    pub async fn reached(
        &mut self,
    ) -> Result<(SourceDispatchAssignment, i64), tokio::sync::oneshot::error::RecvError> {
        (&mut self.reached).await
    }
    pub fn release(mut self) {
        if let Some(release) = self.release.take() {
            let _ = release.send(InitializationAssertion::CurrentAuthority);
        }
    }
    /// Execute the original accounting predicate in this one armed fixture
    /// request, so its actual SQL/HTTP failure can be compared in one binary.
    pub fn release_old_accounting_assertion(mut self) {
        if let Some(release) = self.release.take() {
            let _ = release.send(InitializationAssertion::AccountingSnapshotCounterfactual);
        }
    }
}
#[cfg(feature = "fixtures")]
impl Drop for SourceIngressInitializationPause {
    fn drop(&mut self) {
        INITIALIZATION_PAUSES
            .lock()
            .expect("fixture initialization pauses")
            .remove(&self.request_id);
        // Dropping the sender also releases an initializer if its test exits.
    }
}
/// Order actual accepted-driver registration after initialization's captured
/// snapshot and before its authority assertion. This confers no authority.
#[cfg(feature = "fixtures")]
pub fn pause_source_ingress_initialization_for_fixture(
    request_id: &str,
) -> SourceIngressInitializationPause {
    let (reached, observed) = tokio::sync::oneshot::channel();
    let (release, released) = tokio::sync::oneshot::channel();
    let mut pauses = INITIALIZATION_PAUSES
        .lock()
        .expect("fixture initialization pauses");
    assert!(
        !pauses.contains_key(request_id),
        "request initialization already paused"
    );
    let (captured, _) = tokio::sync::watch::channel(false);
    pauses.insert(
        request_id.to_owned(),
        InitializationPause {
            reached,
            release: released,
            captured,
        },
    );
    SourceIngressInitializationPause {
        request_id: request_id.to_owned(),
        reached: observed,
        release: Some(release),
    }
}

async fn initialized<T: Backend>(
    store: &T,
    assignment: &SourceDispatchAssignment,
) -> Result<SourceCustodyWrite, StoreError> {
    if assignment.dispatch_generation() != 1 {
        return Err(invalid());
    }
    let Some(snapshot) = snapshot(store, assignment).await? else {
        return Ok(SourceCustodyWrite::Refused);
    };
    #[cfg(feature = "fixtures")]
    let mut assertion_mode = InitializationAssertion::CurrentAuthority;
    #[cfg(feature = "fixtures")]
    {
        let pause = INITIALIZATION_PAUSES
            .lock()
            .expect("fixture initialization pauses")
            .remove(assignment.binding().request_id());
        if let Some(pause) = pause {
            // The actual registrar may run now; the captured snapshot predates
            // its accounting mutation regardless of which task arrived first.
            pause.captured.send_replace(true);
            let _ = pause.reached.send((assignment.clone(), snapshot.revision));
            assertion_mode = pause.release.await.unwrap_or_default();
        }
    }
    let Some(routing) = snapshot.state.source_routing() else {
        return Ok(SourceCustodyWrite::Refused);
    };
    if routing.owner_node_id != assignment.owner_node_id() {
        return Ok(SourceCustodyWrite::Refused);
    }
    // This operation only asserts ownership. A registration or ACK can
    // change accounting while retaining the same current owner.
    let custody_guard = current_admission_guard(&snapshot, false)?;
    #[cfg(feature = "fixtures")]
    let custody_guard = match assertion_mode {
        InitializationAssertion::CurrentAuthority => custody_guard,
        InitializationAssertion::AccountingSnapshotCounterfactual => snapshot_guard(&snapshot)?,
    };
    let counts = store
        .sharing_txn(vec![assertion(&format!(
            "{} AND {}",
            source_guard(assignment),
            custody_guard
        ))])
        .await?;
    if counts.as_slice() == [0] {
        Ok(SourceCustodyWrite::ExactReplay)
    } else {
        Err(invalid())
    }
}
async fn replace<T: Backend>(
    store: &T,
    assignment: &SourceDispatchAssignment,
    snapshot: &IngressCustodySnapshot,
    next: &crate::sharing_ingress_custody::IngressCustodyState,
    extra: &str,
    values: Vec<super::sharing::Value>,
) -> Result<SourceCustodyWrite, StoreError> {
    let guard = format!(
        "({}) AND ({}) AND ({extra})",
        source_guard(assignment),
        snapshot_guard(snapshot)?
    );
    let mut check = assertion(&guard);
    check.1 = values;
    let counts = store
        .sharing_txn(vec![check, ledger::compare_and_swap(snapshot, next)?])
        .await?;
    if counts.as_slice() == [0, 1] {
        Ok(SourceCustodyWrite::Applied)
    } else {
        Err(invalid())
    }
}
/// Accounting-only replay after terminal Source release. The caller owns an
/// exact actual closure receipt; this guard cannot issue publication/admission.
async fn replace_closed<T: Backend>(
    store: &T,
    assignment: &SourceDispatchAssignment,
    snapshot: &IngressCustodySnapshot,
    next: &crate::sharing_ingress_custody::IngressCustodyState,
) -> Result<SourceCustodyWrite, StoreError> {
    let source = source_guard(assignment).replace(
        "b.reservation_state='held'",
        "b.reservation_state IN('held','released')",
    );
    let released=format!("NOT EXISTS(SELECT 1 FROM sharing_source_session_bindings b WHERE b.incarnation_id={} AND b.reservation_state='released') OR ({})",quote(&assignment.binding().incarnation_id().to_string()),if snapshot.state.is_sealed() && snapshot.state.settled(){"1"}else{"0"});
    let guard = format!(
        "({source}) AND ({released}) AND ({})",
        snapshot_guard(snapshot)?
    );
    let counts = store
        .sharing_txn(vec![
            assertion(&guard),
            ledger::compare_and_swap(snapshot, next)?,
        ])
        .await?;
    if counts.as_slice() == [0, 1] {
        Ok(SourceCustodyWrite::Applied)
    } else {
        Err(invalid())
    }
}
fn admission_guard(
    assignment: &SourceDispatchAssignment,
    boot: Uuid,
    members: &SourceAdmissionMembers,
) -> Result<(String, Vec<super::sharing::Value>), StoreError> {
    if boot.is_nil() || boot.get_version_num() != 4 {
        return Err(invalid());
    }
    let now = super::sharing::wall_clock_ms()?;
    let (guard, roster, cutoff, observed) =
        members.write_guard(now, 1, 2, 3).map_err(|_| invalid())?;
    #[cfg(feature = "hiqlite-store")]
    let floor = crate::cluster::membership::sharing_member_guard_predicate(
        crate::cluster::membership::SharingMemberFloor::IngressCustody,
        1,
        2,
        3,
    );
    #[cfg(not(feature = "hiqlite-store"))]
    let floor = "0".to_owned();
    let boot = format!(
        "EXISTS(SELECT 1 FROM cluster_nodes n JOIN cluster_node_capabilities c ON c.node_id=n.node_id AND c.last_seen_at=n.last_seen_at WHERE n.node_id={} AND n.removed_at IS NULL AND c.capability={})",
        quote(assignment.owner_node_id()),
        quote(&format!("sharing_ingress_boot_v1:{boot}"))
    );
    Ok((
        format!("{guard} AND {floor} AND {boot}"),
        vec![roster.into(), cutoff.into(), observed.into()],
    ))
}
/// The slot's node is a live member whose latest heartbeat published a
/// registry boot other than the slot's. The heartbeat replaces every prior
/// boot marker in the same write, so this proves the slot's boot is gone.
fn superseded_boot_guard(registration: &IngressRegistration) -> Result<String, StoreError> {
    #[cfg(feature = "hiqlite-store")]
    {
        use crate::cluster::timing::membership::NODE_REACHABLE_WINDOW_MS;
        let observed_at = super::sharing::wall_clock_ms()?;
        let reachable_after = observed_at.saturating_sub(NODE_REACHABLE_WINDOW_MS);
        let node = quote(&registration.node_id);
        let old_boot = quote(&format!("sharing_ingress_boot_v1:{}", registration.boot_id));
        Ok(format!(
            "EXISTS(SELECT 1 FROM cluster_nodes n \
             JOIN cluster_node_capabilities c ON c.node_id=n.node_id AND c.last_seen_at=n.last_seen_at \
             WHERE n.node_id={node} AND n.removed_at IS NULL \
             AND n.last_seen_at>0 AND n.last_seen_at BETWEEN {reachable_after} AND {observed_at} \
             AND c.capability GLOB 'sharing_ingress_boot_v1:*' AND c.capability<>{old_boot}) \
             AND NOT EXISTS(SELECT 1 FROM cluster_node_capabilities c \
             WHERE c.node_id={node} AND c.capability={old_boot})"
        ))
    }
    #[cfg(not(feature = "hiqlite-store"))]
    {
        let _ = registration;
        Ok("0".to_owned())
    }
}
async fn ingress_admission<T: Backend>(
    store: &T,
    assignment: &SourceDispatchAssignment,
    boot: Uuid,
    members: &SourceAdmissionMembers,
    fresh_factory: bool,
) -> Result<Option<Box<SourceIngressAdmissionPermission>>, StoreError> {
    let Some(snapshot) = snapshot(store, assignment).await? else {
        return Ok(None);
    };
    let Some(routing) = snapshot.state.source_routing() else {
        return Ok(None);
    };
    if snapshot.state.sealed
        || routing.owner_node_id != assignment.owner_node_id()
        || routing.registry_boot_id != boot
        || (fresh_factory && snapshot.state.open().next().is_none())
    {
        return Ok(None);
    }
    let (floor, values) = admission_guard(assignment, boot, members)?;
    let mut check = assertion(&format!(
        "{} AND {} AND ({floor})",
        source_guard(assignment),
        current_admission_guard(&snapshot, fresh_factory)?
    ));
    check.1 = values;
    let counts = store.sharing_txn(vec![check]).await?;
    if counts.as_slice() != [0] {
        return Err(invalid());
    }
    Ok(Some(Box::new(SourceIngressAdmissionPermission {
        assignment: assignment.clone(),
        registry_boot_id: boot,
        members: members.clone(),
    })))
}
#[async_trait]
pub trait SharingSourceIngressCustodyStore: Send + Sync {
    // Keep every exact reference field explicit; this lookup grants no authority.
    #[allow(clippy::too_many_arguments)]
    async fn lookup_source_ingress_route(
        &self,
        credential_hash: &str,
        viewer_key: &str,
        request_id: &str,
        source_server: Uuid,
        catalogue_epoch: Uuid,
        library_id: &str,
        item_id: &str,
        file_id: &str,
        file_revision: &str,
    ) -> Result<Option<SourceIngressRoute>, StoreError>;
    /// Refresh only a retained actual factory-issued permission; a connection gap
    /// is ordinary lifetime behavior and never revokes the admitted producer.
    async fn refresh_source_ingress_admission(
        &self,
        retained: &SourceIngressAdmissionPermission,
        members: &SourceAdmissionMembers,
    ) -> Result<Option<Box<SourceIngressAdmissionPermission>>, StoreError>;
    async fn prepare_source_ingress_admission(
        &self,
        assignment: &SourceDispatchAssignment,
        registry_boot: Uuid,
        members: &SourceAdmissionMembers,
    ) -> Result<Option<Box<SourceIngressAdmissionPermission>>, StoreError>;
    async fn initialize_source_ingress_custody(
        &self,
        assignment: &SourceDispatchAssignment,
    ) -> Result<SourceCustodyWrite, StoreError>;
    async fn source_ingress_custody(
        &self,
        assignment: &SourceDispatchAssignment,
    ) -> Result<Option<IngressCustodySnapshot>, StoreError>;
    async fn register_source_ingress_custody(
        &self,
        assignment: &SourceDispatchAssignment,
        registration: &IngressRegistration,
        members: &SourceAdmissionMembers,
    ) -> Result<SourceCustodyWrite, StoreError>;
    async fn seal_source_ingress_custody(
        &self,
        assignment: &SourceDispatchAssignment,
    ) -> Result<SourceCustodyWrite, StoreError>;
    async fn acknowledge_source_ingress_custody(
        &self,
        assignment: &SourceDispatchAssignment,
        registration: &IngressRegistration,
        confirmation: &str,
    ) -> Result<SourceCustodyWrite, StoreError>;
    /// Close one open slot of a sealed ledger whose registry boot its node
    /// has superseded. Recorded as supersession, never as a closure receipt.
    async fn supersede_source_ingress_custody(
        &self,
        assignment: &SourceDispatchAssignment,
        registration: &IngressRegistration,
    ) -> Result<SourceCustodyWrite, StoreError>;
    /// Fresh registered boot markers used as a change signal. Settlement
    /// independently checks each exact owner and slot in the Store.
    async fn observed_source_ingress_boots(&self) -> Result<Vec<(String, String)>, StoreError>;
    async fn current_source_ingress_owner(
        &self,
        incarnation: Uuid,
        owner_identity: &str,
        caller_node: &str,
        dispatch_generation: i64,
    ) -> Result<bool, StoreError>;
}
#[async_trait]
impl<T: Backend> SharingSourceIngressCustodyStore for T {
    async fn lookup_source_ingress_route(
        &self,
        credential_hash: &str,
        viewer_key: &str,
        request_id: &str,
        source_server: Uuid,
        catalogue_epoch: Uuid,
        library_id: &str,
        item_id: &str,
        file_id: &str,
        file_revision: &str,
    ) -> Result<Option<SourceIngressRoute>, StoreError> {
        if !crate::sharing::is_hash(credential_hash) || !crate::sharing::is_hash(viewer_key) {
            return Err(invalid());
        }
        let rows=self.sharing_read("SELECT json_object('grant_id',b.share_grant_id,'viewer_key',b.share_viewer_key,'incarnation_id',b.incarnation_id,'request_fingerprint',b.request_fingerprint,'playback_id',b.playback_id,'dispatch_generation',b.dispatch_generation,'owner_identity',c.owner_identity,'owner_node_id',json_extract(c.custody_json,'$.source_routing.owner_node_id'),'registry_boot_id',json_extract(c.custody_json,'$.source_routing.registry_boot_id'),'sealed',json(CASE WHEN json_extract(c.custody_json,'$.sealed')=1 THEN 'true' ELSE 'false' END)) AS payload FROM sharing_source_session_bindings b JOIN sharing_ingress_custody c ON c.principal_kind='source' AND c.incarnation_id=b.incarnation_id WHERE b.share_viewer_key=$2 AND b.request_id=$3 AND b.source_server_id=$4 AND b.catalogue_epoch=$5 AND b.library_id=$6 AND b.item_id=$7 AND b.file_id=$8 AND b.file_revision=$9 AND (json_extract(c.custody_json,'$.source_routing.initial_credential_hash')=$1 OR EXISTS(SELECT 1 FROM sharing_exports e WHERE e.id=b.share_grant_id AND e.token_hash=$1)) LIMIT 2",vec![credential_hash.to_owned().into(),viewer_key.to_owned().into(),request_id.to_owned().into(),source_server.into(),catalogue_epoch.into(),library_id.to_owned().into(),item_id.to_owned().into(),file_id.to_owned().into(),file_revision.to_owned().into()]).await?;
        match rows.as_slice() {
            [] => Ok(None),
            [row] => serde_json::from_str(row).map(Some).map_err(|_| invalid()),
            _ => Ok(None),
        }
    }
    async fn refresh_source_ingress_admission(
        &self,
        retained: &SourceIngressAdmissionPermission,
        members: &SourceAdmissionMembers,
    ) -> Result<Option<Box<SourceIngressAdmissionPermission>>, StoreError> {
        ingress_admission(
            self,
            retained.assignment(),
            retained.registry_boot_id(),
            members,
            false,
        )
        .await
    }
    async fn prepare_source_ingress_admission(
        &self,
        assignment: &SourceDispatchAssignment,
        registry_boot: Uuid,
        members: &SourceAdmissionMembers,
    ) -> Result<Option<Box<SourceIngressAdmissionPermission>>, StoreError> {
        ingress_admission(self, assignment, registry_boot, members, true).await
    }
    async fn initialize_source_ingress_custody(
        &self,
        assignment: &SourceDispatchAssignment,
    ) -> Result<SourceCustodyWrite, StoreError> {
        initialized(self, assignment).await
    }
    async fn source_ingress_custody(
        &self,
        assignment: &SourceDispatchAssignment,
    ) -> Result<Option<IngressCustodySnapshot>, StoreError> {
        snapshot(self, assignment).await
    }
    async fn register_source_ingress_custody(
        &self,
        assignment: &SourceDispatchAssignment,
        registration: &IngressRegistration,
        fresh_members: &SourceAdmissionMembers,
    ) -> Result<SourceCustodyWrite, StoreError> {
        if !registration.valid() || registration.closed_confirmation.is_some() {
            return Err(invalid());
        }
        #[cfg(feature = "fixtures")]
        {
            let captured = INITIALIZATION_PAUSES
                .lock()
                .expect("fixture initialization pauses")
                .get(assignment.binding().request_id())
                .map(|pause| pause.captured.subscribe());
            if let Some(mut captured) = captured {
                // Cancellation of the owning test also releases this wait.
                let _ = captured.wait_for(|captured| *captured).await;
            }
        }
        let Some(snapshot) = snapshot(self, assignment).await? else {
            return Ok(SourceCustodyWrite::Refused);
        };
        let mut next = snapshot.state.clone();
        match next.register(registration.clone()) {
            CustodyMutation::Refused => Ok(SourceCustodyWrite::Refused),
            CustodyMutation::Replay => Ok(SourceCustodyWrite::ExactReplay),
            CustodyMutation::Applied => {
                let now = chrono::Utc::now().timestamp_millis();
                let (members, roster, cutoff, observed) = fresh_members
                    .write_guard(now, 1, 2, 3)
                    .map_err(|_| invalid())?;
                #[cfg(feature = "hiqlite-store")]
                let floor = crate::cluster::membership::sharing_member_guard_predicate(
                    crate::cluster::membership::SharingMemberFloor::IngressCustody,
                    1,
                    2,
                    3,
                );
                #[cfg(not(feature = "hiqlite-store"))]
                let floor = "0".to_owned();
                let boot = format!(
                    "EXISTS(SELECT 1 FROM cluster_nodes n JOIN cluster_node_capabilities c ON c.node_id=n.node_id AND c.last_seen_at=n.last_seen_at WHERE n.node_id={} AND n.removed_at IS NULL AND c.capability={})",
                    quote(&registration.node_id),
                    quote(&format!("sharing_ingress_boot_v1:{}", registration.boot_id))
                );
                replace(
                    self,
                    assignment,
                    &snapshot,
                    &next,
                    &format!("{members} AND {floor} AND {boot}"),
                    vec![roster.into(), cutoff.into(), observed.into()],
                )
                .await
            }
        }
    }
    async fn seal_source_ingress_custody(
        &self,
        assignment: &SourceDispatchAssignment,
    ) -> Result<SourceCustodyWrite, StoreError> {
        let Some(mut observed) = snapshot(self, assignment).await? else {
            return Ok(SourceCustodyWrite::Refused);
        };
        for _ in 0..4 {
            let mut next = observed.state.clone();
            if next.seal() == CustodyMutation::Replay {
                return Ok(SourceCustodyWrite::ExactReplay);
            }
            match replace(self, assignment, &observed, &next, "1", vec![]).await {
                Ok(outcome) => return Ok(outcome),
                Err(error) => {
                    // Natural driver closure may acknowledge a registration
                    // between this read and the seal CAS. Retry only when the
                    // exact ledger moved; unchanged authority/SQL faults remain
                    // failures and no closure receipt is inferred.
                    let Some(current) = snapshot(self, assignment).await? else {
                        return Err(error);
                    };
                    if current.revision == observed.revision {
                        return Err(error);
                    }
                    observed = current;
                }
            }
        }
        Err(invalid())
    }
    async fn acknowledge_source_ingress_custody(
        &self,
        assignment: &SourceDispatchAssignment,
        registration: &IngressRegistration,
        confirmation: &str,
    ) -> Result<SourceCustodyWrite, StoreError> {
        let Some(mut observed) = snapshot(self, assignment).await? else {
            return Ok(SourceCustodyWrite::Refused);
        };
        for _ in 0..4 {
            let mut next = observed.state.clone();
            let outcome = next.acknowledge(registration, confirmation);
            let result = if outcome == CustodyMutation::Refused {
                if next.fence_closed_registration(registration, confirmation)
                    == CustodyMutation::Refused
                {
                    return Ok(SourceCustodyWrite::Refused);
                }
                // Same-write owner/snapshot CAS installs or confirms a fence
                // before any delayed Register can admit this closed ordinal.
                match replace_closed(self, assignment, &observed, &next).await {
                    Ok(SourceCustodyWrite::Applied) => Ok(SourceCustodyWrite::ReconciledClosed),
                    Ok(_) => Err(invalid()),
                    Err(error) => Err(error),
                }
            } else {
                match replace_closed(self, assignment, &observed, &next).await {
                    Ok(SourceCustodyWrite::Applied) => Ok(if outcome == CustodyMutation::Replay {
                        SourceCustodyWrite::ExactReplay
                    } else {
                        SourceCustodyWrite::Applied
                    }),
                    Ok(_) => Err(invalid()),
                    Err(error) => Err(error),
                }
            };
            match result {
                Ok(outcome) => return Ok(outcome),
                Err(error) => {
                    // Seal or another exact closure ACK may move this ledger
                    // after the read. Recompute only when its revision moved;
                    // every attempt retains the same owner and receipt guards.
                    let Some(current) = snapshot(self, assignment).await? else {
                        return Err(error);
                    };
                    if current.revision == observed.revision {
                        return Err(error);
                    }
                    observed = current;
                }
            }
        }
        Err(invalid())
    }
    async fn supersede_source_ingress_custody(
        &self,
        assignment: &SourceDispatchAssignment,
        registration: &IngressRegistration,
    ) -> Result<SourceCustodyWrite, StoreError> {
        let confirmation = crate::sharing_ingress_custody::superseded_confirmation(
            &assignment.custody_identity(),
            registration,
        );
        let Some(mut observed) = snapshot(self, assignment).await? else {
            return Ok(SourceCustodyWrite::Refused);
        };
        for _ in 0..4 {
            let mut next = observed.state.clone();
            match next.supersede_registration(registration, &confirmation) {
                CustodyMutation::Refused => return Ok(SourceCustodyWrite::Refused),
                CustodyMutation::Replay => return Ok(SourceCustodyWrite::ExactReplay),
                CustodyMutation::Applied => {}
            }
            let guard = superseded_boot_guard(registration)?;
            match replace(self, assignment, &observed, &next, &guard, vec![]).await {
                Ok(outcome) => return Ok(outcome),
                Err(error) => {
                    // A real closure ACK may land between the read and this
                    // CAS. Recompute only when the exact ledger moved.
                    let Some(current) = snapshot(self, assignment).await? else {
                        return Err(error);
                    };
                    if current.revision == observed.revision {
                        return Err(error);
                    }
                    observed = current;
                }
            }
        }
        Err(invalid())
    }
    async fn observed_source_ingress_boots(&self) -> Result<Vec<(String, String)>, StoreError> {
        #[cfg(feature = "hiqlite-store")]
        {
            use crate::cluster::timing::membership::NODE_REACHABLE_WINDOW_MS;
            let observed_at = super::sharing::wall_clock_ms()?;
            let cutoff = observed_at.saturating_sub(NODE_REACHABLE_WINDOW_MS);
            self.sharing_read(
                "SELECT json_array(n.node_id,c.capability) AS payload
                     FROM cluster_nodes n JOIN cluster_node_capabilities c
                       ON c.node_id=n.node_id AND c.last_seen_at=n.last_seen_at
                     WHERE n.removed_at IS NULL AND n.last_seen_at>0
                       AND n.last_seen_at BETWEEN $1 AND $2
                       AND c.capability GLOB 'sharing_ingress_boot_v1:*'
                     ORDER BY n.node_id,c.capability",
                vec![cutoff.into(), observed_at.into()],
            )
            .await?
            .iter()
            .map(|row| serde_json::from_str(row).map_err(|_| invalid()))
            .collect()
        }
        #[cfg(not(feature = "hiqlite-store"))]
        Ok(Vec::new())
    }
    async fn current_source_ingress_owner(
        &self,
        incarnation: Uuid,
        owner_identity: &str,
        caller_node: &str,
        dispatch_generation: i64,
    ) -> Result<bool, StoreError> {
        if incarnation.is_nil()
            || !crate::sharing::is_hash(owner_identity)
            || caller_node.is_empty()
            || dispatch_generation != 1
        {
            return Ok(false);
        }
        let sql = format!(
            "SELECT json_quote(count(*)) AS payload FROM sharing_source_session_bindings b JOIN media_session_requests r ON r.incarnation_id=b.incarnation_id AND r.owner_key=b.owner_key AND r.request_id=b.request_id AND r.request_fingerprint=b.request_fingerprint AND r.playback_id=b.playback_id AND r.principal_kind='sharing' AND r.user_id IS NULL AND r.share_grant_id=b.share_grant_id AND r.share_viewer_key=b.share_viewer_key JOIN sharing_ingress_custody c ON c.principal_kind='source' AND c.incarnation_id=b.incarnation_id JOIN sharing_identity s ON s.singleton=1 AND s.server_id=b.source_server_id AND s.catalogue_epoch=b.catalogue_epoch WHERE b.incarnation_id=$1 AND b.dispatch_generation=1 AND b.reservation_state='held' AND r.owner_node_id=$2 AND c.owner_identity=$3 AND ({})",
            installed_source_guard()
        );
        Ok(self
            .sharing_read(
                &sql,
                vec![
                    incarnation.into(),
                    caller_node.to_owned().into(),
                    owner_identity.to_owned().into(),
                ],
            )
            .await?
            .as_slice()
            == ["1"])
    }
}
