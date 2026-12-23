//! First supported recovery import: a dormant retained finite VOD output on
//! the original Linux boot. This owns reopened native Files but cannot settle
//! an old producer, mint a live reservation, or turn disk rows into receipts.
#![cfg(target_os = "linux")]

mod producer;
pub(super) use producer::RecoveredProducerNativeParts;
pub(super) use producer::RecoveryRAdoption;
pub(crate) use producer::{ImportedActiveR, NativeActiveRImportProof, RecoveredRAuthority};

use super::operations::Remount;
use super::*;
use crate::resource_custody::codec_v2::{self as v2, scratch::OutputKey};
use crate::resource_custody::recovery::{PositivePreviousOwnerExit, RetainedSImportClaim};
use std::collections::BTreeSet;
use std::ffi::{CStr, CString};
use std::fs::{File, OpenOptions};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

/// Original physical objects newly held by the current daemon under the full
/// restored S charge. This is not a journal adoption or settlement receipt.
/// The runtime integration owner must retain it through serving/cleanup.
pub(crate) struct ImportedRetainedS {
    claim: RetainedSImportClaim,
    pub(super) directories: Mutex<Option<(File, File)>>,
    #[cfg(test)]
    verification_close_unknown: std::sync::atomic::AtomicBool,
}

impl ImportedRetainedS {
    pub(super) fn claim(&self) -> &RetainedSImportClaim {
        &self.claim
    }
}

/// Nonserde authority retained by the journal's original queued adoption. The
/// same Arc also remains in the runtime import map; neither cancellation nor a
/// lost acknowledgment can drop the actual reopened parent and child owners.
/// Only native import below constructs this capability.
pub(crate) struct NativeRetainedSImportProof {
    owner: Arc<ImportedRetainedS>,
    current_owner_id: Uuid,
    binding: ReservationBinding,
}
impl NativeRetainedSImportProof {
    pub(crate) fn claim(&self) -> &RetainedSImportClaim {
        &self.owner.claim
    }
    pub(crate) fn journal_id(&self) -> Uuid {
        self.owner.claim.journal_id()
    }
    pub(crate) fn installation_id(&self) -> Uuid {
        self.owner.claim.installation_id()
    }
    pub(crate) fn obligation_id(&self) -> Uuid {
        self.owner.claim.obligation_id()
    }
    pub(crate) fn previous_owner_id(&self) -> Uuid {
        self.owner.claim.old_owner_id()
    }
    pub(crate) fn current_owner_id(&self) -> Uuid {
        self.current_owner_id
    }
    pub(crate) fn binding(&self) -> ReservationBinding {
        self.binding
    }
    pub(crate) fn state_head(&self) -> &v2::scratch::AssetEventRefV1 {
        self.owner.claim.current_head()
    }
    pub(crate) fn frozen_digest(&self) -> &str {
        self.owner.claim.inventory_sha256()
    }
}

/// Compact current-holder authority after durable adoption. Actual imported
/// Files move into the runtime S adapter; this capability retains only the
/// exact lineage needed by its journal writer, never an uncharged inventory.
#[derive(Clone)]
pub(crate) struct RecoveredSAuthority {
    journal_id: Uuid,
    installation_id: Uuid,
    obligation_id: Uuid,
    original_owner_id: Uuid,
    previous_owner_id: Uuid,
    current_owner_id: Uuid,
    binding: ReservationBinding,
    adoption_operation_id: Uuid,
    adoption_sequence: i64,
    state_head: v2::scratch::AssetEventRefV1,
    frozen_digest: String,
}
impl std::fmt::Debug for RecoveredSAuthority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecoveredSAuthority")
            .field("obligation", &self.obligation_id())
            .field("adoption_sequence", &self.adoption_sequence)
            .finish_non_exhaustive()
    }
}
impl RecoveredSAuthority {
    pub(crate) fn journal_id(&self) -> Uuid {
        self.journal_id
    }
    pub(crate) fn installation_id(&self) -> Uuid {
        self.installation_id
    }
    pub(crate) fn obligation_id(&self) -> Uuid {
        self.obligation_id
    }
    pub(crate) fn original_owner_id(&self) -> Uuid {
        self.original_owner_id
    }
    pub(crate) fn previous_owner_id(&self) -> Uuid {
        self.previous_owner_id
    }
    pub(crate) fn current_owner_id(&self) -> Uuid {
        self.current_owner_id
    }
    pub(crate) fn binding(&self) -> ReservationBinding {
        self.binding
    }
    pub(crate) fn adoption_operation_id(&self) -> Uuid {
        self.adoption_operation_id
    }
    pub(crate) fn adoption_sequence(&self) -> i64 {
        self.adoption_sequence
    }
    pub(crate) fn state_head(&self) -> &v2::scratch::AssetEventRefV1 {
        &self.state_head
    }
    pub(crate) fn frozen_digest(&self) -> &str {
        &self.frozen_digest
    }
}
impl NativeRetainedSImportProof {
    pub(crate) fn adopted_authority(
        &self,
        ack: &crate::resource_custody::RecoveryAdoptionAck,
    ) -> Option<RecoveredSAuthority> {
        if ack.obligation_id != self.obligation_id()
            || ack.previous_owner_id != self.previous_owner_id()
            || ack.current_owner_id != self.current_owner_id()
            || ack.operation_id.is_nil()
            || ack.sequence <= 0
        {
            return None;
        }
        Some(RecoveredSAuthority {
            journal_id: self.journal_id(),
            installation_id: self.installation_id(),
            obligation_id: self.obligation_id(),
            original_owner_id: self.owner.claim.original_owner_id(),
            previous_owner_id: self.previous_owner_id(),
            state_head: self.state_head().clone(),
            frozen_digest: self.frozen_digest().to_owned(),
            current_owner_id: self.current_owner_id,
            binding: self.binding,
            adoption_operation_id: ack.operation_id,
            adoption_sequence: ack.sequence,
        })
    }
}

/// Native ownership moved only after the exact known journal adoption. This
/// has no public constructor and carries the actual newly held descriptors.
pub(super) struct RecoveredNativeParts {
    pub(super) plan: v2::scratch::bootstrap::ScratchPlanV3,
    pub(super) fold: v2::scratch::bootstrap::BootstrapFold,
    pub(super) parent: File,
    pub(super) child: File,
    pub(super) parent_observed: v2::scratch::DirectoryObservedV1,
    pub(super) child_observed: v2::scratch::DirectoryObservedV1,
    pub(super) adoption_id: v2::Id,
    pub(super) remount: Remount,
}
impl RecoveredSAuthority {
    pub(super) fn take_native(
        &self,
        owner: &ImportedRetainedS,
    ) -> Result<RecoveredNativeParts, RuntimeOpenError> {
        let claim = &owner.claim;
        if claim.journal_id() != self.journal_id
            || claim.installation_id() != self.installation_id
            || claim.obligation_id() != self.obligation_id
            || claim.old_owner_id() != self.previous_owner_id
            || claim.original_owner_id() != self.original_owner_id
            || claim.current_head() != &self.state_head
            || claim.inventory_sha256() != self.frozen_digest
        {
            return Err(unavailable());
        }
        let full = claim.full();
        let plan = claim.plan().clone();
        let parent_observed = full
            .state
            .bootstrap
            .parent
            .as_ref()
            .ok_or_else(unavailable)?
            .observed
            .clone();
        let child_observed = full
            .state
            .asset
            .directory
            .as_ref()
            .ok_or_else(unavailable)?
            .clone();
        if parent_observed.held_copy_ids.len() != 1
            || child_observed.held_copy_ids.len() != 1
            || parent_observed.held_copy_ids[0] == child_observed.held_copy_ids[0]
        {
            return Err(unavailable());
        }
        let adoption_id = v2::Id::new(self.adoption_operation_id)?;
        let mut directories = owner.directories.lock().map_err(|_| unavailable())?;
        let (parent, child) = directories.as_ref().ok_or_else(unavailable)?;
        if !native_matches(
            parent,
            &parent_observed.native_object,
            &plan.filesystem_domain,
        ) || !native_matches(
            child,
            &child_observed.native_object,
            &plan.filesystem_domain,
        ) {
            return Err(unavailable());
        }
        // Lock and validate the complete owner before either one-shot take.
        // A failure above leaves both descriptors and target fold retained.
        let fold = claim.take_target_for_runtime()?;
        let (parent, child) = directories
            .take()
            .expect("validated retained directory owners");
        Ok(RecoveredNativeParts {
            plan,
            fold,
            parent,
            child,
            parent_observed,
            child_observed,
            adoption_id,
            // A retained output is imported only in the mount namespace that
            // wrote it.
            remount: Remount::default(),
        })
    }
}

/// The original queued command and receiver stay runtime-owned across every
/// borrowed wait. No retry chooses another operation UUID or imports again.
pub(super) struct RecoveryAdoption {
    operation_id: Uuid,
    obligation_id: Uuid,
    previous_owner_id: Uuid,
    proof: Option<NativeRetainedSImportProof>,
    exit: Option<PositivePreviousOwnerExit>,
    pending: Option<crate::resource_custody::PendingOperation>,
    result: Option<Result<crate::resource_custody::OperationResult, CustodyError>>,
    acknowledged: bool,
    handle: Option<(crate::resource_custody::ObligationHandle, i64)>,
    preparation: Option<super::operations::OwnedPreparation>,
}
impl RecoveryAdoption {
    pub(super) fn exit_sequence(&self) -> Option<i64> {
        self.acknowledged
            .then(|| self.handle.as_ref().map(|(_, sequence)| *sequence))
            .flatten()
    }

    /// Observe only the already submitted original operation. No submit/retry
    /// branch is reachable from shutdown, even after error/cancellation.
    pub(super) async fn resolve_for_exit(
        &mut self,
        runtime: &NodeResourceRuntime,
        owner: &Arc<ImportedRetainedS>,
    ) -> Result<i64, RuntimeOpenError> {
        // submit moved the original proof into the queued journal command;
        // it must never be reconstructed or required to reappear here. Match
        // the actual still-registered native owner and original command IDs.
        if self.obligation_id != owner.claim.obligation_id()
            || self.previous_owner_id != owner.claim.old_owner_id()
            || runtime
                .recovered_s
                .lock()
                .map_err(|_| unavailable())?
                .get(&self.obligation_id)
                .is_none_or(|saved| !Arc::ptr_eq(saved, owner))
        {
            return Err(unavailable());
        }
        self.resolve(runtime).await?;
        let (handle, sequence) = self.handle.as_ref().ok_or_else(unavailable)?;
        let authority = handle.recovery_authority().ok_or_else(unavailable)?;
        let Some(Ok(crate::resource_custody::OperationResult::RecoveredSAdoption(ack))) =
            self.result.as_ref()
        else {
            return Err(unavailable());
        };
        // The returned tuple keeps the original S mutation sequence used by
        // recovered runtime roles. The independent holder append has its own
        // journal sequence: match it to this SAME original Adopt's retained
        // acknowledgment, never to the historical S mutation coordinate.
        if *sequence != owner.claim.sequence()
            || ack.operation_id != self.operation_id
            || ack.obligation_id != self.obligation_id
            || ack.previous_owner_id != self.previous_owner_id
            || ack.current_owner_id != runtime.owner.owner_id
            || ack.sequence <= 0
            || authority.obligation_id() != owner.claim.obligation_id()
            || authority.adoption_operation_id() != self.operation_id
            || authority.adoption_sequence() != ack.sequence
            || authority.previous_owner_id() != self.previous_owner_id
            || authority.current_owner_id() != runtime.owner.owner_id
            || authority.binding()
                != *runtime
                    .recovered_bindings
                    .get(&owner.claim.obligation_id())
                    .ok_or_else(unavailable)?
            || authority.state_head() != owner.claim.current_head()
        {
            return Err(unavailable());
        }
        Ok(*sequence)
    }

    fn submit(
        &mut self,
        journal: &CustodyJournal,
        deadline: Instant,
    ) -> Result<(), RuntimeOpenError> {
        if self.pending.is_some() || self.acknowledged {
            return Err(unavailable());
        }
        if let Some(proof) = self.proof.take() {
            let exit = self.exit.take().ok_or_else(unavailable)?;
            match journal.recover_retained_s(self.operation_id, proof, exit, deadline) {
                Ok(pending) => self.pending = Some(pending),
                Err((error, proof, exit)) => {
                    self.proof = Some(proof);
                    self.exit = Some(exit);
                    self.result = Some(Err(error.clone()));
                    return Err(error.into());
                }
            }
        } else {
            self.pending = Some(journal.retry(self.operation_id, deadline)?);
        }
        self.result = None;
        Ok(())
    }
    async fn resolve(&mut self, runtime: &NodeResourceRuntime) -> Result<(), RuntimeOpenError> {
        if self.acknowledged {
            return Ok(());
        }
        if let Some(pending) = self.pending.as_mut() {
            let result = pending.wait_retained().await;
            self.pending = None;
            self.result = Some(result);
        }
        let result = self.result.as_ref().ok_or_else(unavailable)?;
        let ack = match result {
            Ok(crate::resource_custody::OperationResult::RecoveredSAdoption(ack)) => ack,
            Err(error) => return Err(error.clone().into()),
            _ => return Err(unavailable()),
        };
        if ack.operation_id != self.operation_id
            || ack.obligation_id != self.obligation_id
            || ack.previous_owner_id != self.previous_owner_id
            || ack.current_owner_id != runtime.owner.owner_id
            || ack.sequence <= 0
        {
            return Err(unavailable());
        }
        // This only drops the completed queue proof. The actual native owner
        // remains in recovered_s and the complete restored ledger charge stays.
        if self.handle.is_none() {
            self.handle = Some(runtime.journal.take_recovered_s_handle(self.operation_id)?);
        }
        runtime.journal.acknowledge(self.operation_id)?;
        self.acknowledged = true;
        Ok(())
    }
}

fn unavailable() -> RuntimeOpenError {
    RuntimeOpenError::Accounting(AdmissionRefusal::Unavailable)
}

fn component(name: &str) -> Result<CString, RuntimeOpenError> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.len() > 255 {
        return Err(unavailable());
    }
    CString::new(name).map_err(|_| unavailable())
}

fn open_dir(parent: &File, name: &str) -> Result<File, RuntimeOpenError> {
    let name = component(name)?;
    // SAFETY: the parent File stays held, name is one NUL-terminated component,
    // and success returns a newly owned descriptor.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY
                | libc::O_DIRECTORY
                | libc::O_NOFOLLOW
                | libc::O_CLOEXEC
                | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return Err(unavailable());
    }
    // SAFETY: successful openat yields one owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn mount_id(file: &File) -> Option<u64> {
    let mut stat = std::mem::MaybeUninit::<libc::statx>::zeroed();
    // SAFETY: file is held, AT_EMPTY_PATH selects its fd, stat is writable.
    let rc = unsafe {
        libc::statx(
            file.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH,
            libc::STATX_MNT_ID,
            stat.as_mut_ptr(),
        )
    };
    if rc != 0 {
        return None;
    }
    // SAFETY: successful statx initialized this struct.
    let stat = unsafe { stat.assume_init() };
    (stat.stx_mask & libc::STATX_MNT_ID != 0).then_some(stat.stx_mnt_id)
}

fn native_matches(file: &File, expected: &v2::NativeObject, domain: &v2::FilesystemDomain) -> bool {
    let Ok(meta) = file.metadata() else {
        return false;
    };
    let kind_matches = match &expected.file_type {
        v2::FileType::Directory => meta.is_dir(),
        v2::FileType::Regular => meta.is_file(),
    };
    kind_matches
        && expected.filesystem_domain == *domain
        && matches!(&expected.device, v2::NativeValue::Known { value } if *value == meta.dev())
        && matches!(&expected.inode, v2::NativeValue::Known { value } if *value == meta.ino())
        && matches!(&expected.mount_id, v2::NativeValue::Known { value } if Some(*value) == mount_id(file))
}

fn filename(output: OutputKey) -> String {
    output.file_name()
}

/// Match recorded native identity and allocation without acquiring another
/// descriptor. Future counted readers must do their own native open/recheck.
fn regular_entry_matches(
    child: &File,
    name: &str,
    expected: &v2::scratch::FileObservedV1,
    domain: &v2::FilesystemDomain,
) -> bool {
    regular_entry_identity(child, name, expected, &expected.native_object, domain).is_some_and(
        |allocated| {
            expected.reported_allocated_bytes == (v2::NativeValue::Known { value: allocated })
                && expected.charged_bytes >= allocated
        },
    )
}

/// The allocated bytes of `name`, when it is the regular file `native` with
/// the recorded length.
// libc device/inode widths differ across supported Unix/Linux ABIs; retain
// the same explicit identity projection rather than specializing to x86_64.
#[allow(clippy::unnecessary_cast)]
fn regular_entry_identity(
    child: &File,
    name: &str,
    expected: &v2::scratch::FileObservedV1,
    native: &v2::NativeObject,
    domain: &v2::FilesystemDomain,
) -> Option<u64> {
    let Ok(name) = component(name) else {
        return None;
    };
    let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: child stays held, name is one NUL-terminated component, and the
    // output buffer is writable. AT_SYMLINK_NOFOLLOW rejects a substituted link.
    if unsafe {
        libc::fstatat(
            child.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return None;
    }
    // SAFETY: successful fstatat initialized stat.
    let stat = unsafe { stat.assume_init() };
    if stat.st_blocks < 0 {
        return None;
    }
    let allocated = (stat.st_blocks as u64).checked_mul(512)?;
    if stat.st_mode & libc::S_IFMT != libc::S_IFREG
        || stat.st_size < 0
        || stat.st_size as u64 != expected.logical_len
        || native.file_type != v2::FileType::Regular
        || native.filesystem_domain != *domain
        || native.device
            != (v2::NativeValue::Known {
                value: stat.st_dev as u64,
            })
        || native.inode
            != (v2::NativeValue::Known {
                value: stat.st_ino as u64,
            })
    {
        return None;
    }
    let mut extra = std::mem::MaybeUninit::<libc::statx>::zeroed();
    // SAFETY: same held child/name; statx supplies recorded mount identity.
    if unsafe {
        libc::statx(
            child.as_raw_fd(),
            name.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
            libc::STATX_MNT_ID,
            extra.as_mut_ptr(),
        )
    } != 0
    {
        return None;
    }
    // SAFETY: successful statx initialized extra.
    let extra = unsafe { extra.assume_init() };
    (extra.stx_mask & libc::STATX_MNT_ID != 0
        && extra.stx_ino == stat.st_ino as u64
        && extra.stx_size == expected.logical_len
        && native.mount_id
            == (v2::NativeValue::Known {
                value: extra.stx_mnt_id,
            }))
    .then_some(allocated)
}

/// Read the exact held directory without opening an uncharged directory fd.
/// Linux getdents64 supplies only names; each named file is subsequently
/// identified descriptor-relative without acquiring an extra file handle.
fn exact_entries(child: &File, expected: &BTreeSet<String>) -> Result<(), RuntimeOpenError> {
    let mut found = BTreeSet::new();
    let mut buffer = [0u8; 8192];
    loop {
        // SAFETY: child is a held directory fd and buffer is writable.
        let n = unsafe {
            libc::syscall(
                libc::SYS_getdents64,
                child.as_raw_fd(),
                buffer.as_mut_ptr(),
                buffer.len(),
            )
        };
        if n < 0 {
            return Err(unavailable());
        }
        if n == 0 {
            break;
        }
        let n = usize::try_from(n).map_err(|_| unavailable())?;
        let mut offset = 0usize;
        while offset < n {
            if n - offset < 20 {
                return Err(unavailable());
            }
            let reclen = u16::from_ne_bytes([buffer[offset + 16], buffer[offset + 17]]) as usize;
            if reclen < 20 || reclen > n - offset {
                return Err(unavailable());
            }
            let name = CStr::from_bytes_until_nul(&buffer[offset + 19..offset + reclen])
                .map_err(|_| unavailable())?;
            let name = name.to_str().map_err(|_| unavailable())?;
            if name != "."
                && name != ".."
                && (!expected.contains(name)
                    || found.len() >= expected.len()
                    || !found.insert(name.to_owned()))
            {
                return Err(unavailable());
            }
            offset += reclen;
        }
    }
    if &found != expected {
        return Err(unavailable());
    }
    Ok(())
}

impl NodeResourceRuntime {
    /// Select once from the same opened journal, retain native owners and the
    /// original adoption operation before enqueue. Failed imports stay protected
    /// and fully charged; they cannot fall back to pathname/legacy ownership.
    pub(crate) fn begin_recovered_s_imports(
        &self,
        deadline: Instant,
    ) -> Result<(), RuntimeOpenError> {
        for (claim, exit) in self.journal.take_recovery_candidates() {
            let id = claim.obligation_id();
            let previous_owner_id = exit.owner_id();
            let proof = match self.install_dormant_retained_s(claim, &exit) {
                Ok(proof) => proof,
                Err(_) => continue,
            };
            let operation = RecoveryAdoption {
                operation_id: Uuid::new_v4(),
                obligation_id: id,
                previous_owner_id,
                proof: Some(proof),
                exit: Some(exit),
                pending: None,
                result: None,
                acknowledged: false,
                handle: None,
                preparation: None,
            };
            let operation = Arc::new(tokio::sync::Mutex::new(operation));
            self.recovered_adoptions
                .lock()
                .map_err(|_| unavailable())?
                .insert(id, operation.clone());
            // No await: this is startup's single import owner and the record was
            // installed before the first possible queue entry.
            let mut operation = operation.try_lock().map_err(|_| unavailable())?;
            let _ = operation.submit(&self.journal, deadline);
        }
        Ok(())
    }

    /// The eventual caller must own the blocking operation through checked
    /// shutdown. This synchronous primitive cannot be cancelled in a kernel
    /// read. It returns no adoption, serving, or cleanup authority.
    #[cfg(test)]
    pub(super) fn verify_quarantined_indexed_s(
        &self,
        rendition_id: &str,
        command: &super::finite_vod::SoftwareAvcCommand,
        producer: &super::finite_vod::SoftwareAvcPumpPlan,
        source: &super::finite_vod::FiniteSourceRequest,
        deadline: Instant,
    ) -> Result<(), RuntimeOpenError> {
        use super::operations::bootstrap::{digest_exact_retained_file, RetainedFileDigestError};
        use super::response_memory::FiniteResponseBuffer;
        use std::sync::atomic::Ordering;
        use v2::scratch::indexed_recovery::indexed_output_commitment;

        const CHUNK_BYTES: usize = 4096;
        let binding = command.indexed_binding().ok_or_else(unavailable)?;
        if Instant::now() >= deadline
            || !command.matches_producer(producer)
            || !command.matches_source(source)
        {
            return Err(unavailable());
        }
        let owner = {
            let owners = self.recovered_s.lock().map_err(|_| unavailable())?;
            let mut matching = owners
                .values()
                .filter(|owner| owner.claim.plan().rendition_id == rendition_id);
            let owner = matching.next().cloned().ok_or_else(unavailable)?;
            if matching.next().is_some() {
                return Err(unavailable());
            }
            owner
        };
        let claim = owner.claim();
        let evidence = claim.indexed_evidence().ok_or_else(unavailable)?;
        let [media] = claim.media_sources() else {
            return Err(unavailable());
        };
        if media.media_file_id != source.media_file_id
            || media.object_version != source.object_version
            || media.recipe_source_binding != hex::encode(binding)
            || !evidence.matches_binding(binding)
        {
            return Err(unavailable());
        }

        // The same lock serializes the single verification slot and the
        // existing Imported-without-Adopt close; the pair never moves here.
        let directories = owner.directories.try_lock().map_err(|_| unavailable())?;
        let (parent, child) = directories.as_ref().ok_or_else(unavailable)?;
        if owner.verification_close_unknown.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        let recovered_binding = self
            .recovered_bindings
            .get(&claim.obligation_id())
            .ok_or_else(unavailable)?;
        let resources = {
            let ledger = self.ledger.inner.lock().map_err(|_| unavailable())?;
            let entry = ledger
                .entries
                .get(&recovered_binding.reservation)
                .ok_or_else(unavailable)?;
            if ledger.draining
                || entry.binding != *recovered_binding
                || entry.durable != Some(claim.obligation_id())
                || entry.state != ReservationState::UnknownHeld
                || entry.resources != claim.resources()
            {
                return Err(unavailable());
            }
            entry.resources
        };
        let plan = claim.plan();
        let full = claim.full();
        let (response_memory, _) = Self::recovered_retained_response_layout(claim, resources)
            .map_err(|_| unavailable())?;
        let read_memory = FiniteResponseBuffer::required_partition_bytes(CHUNK_BYTES, 1)
            .and_then(|size| usize::try_from(size).ok())
            .ok_or_else(unavailable)?;
        let needed_handles = full
            .state
            .asset
            .totals
            .handles_reserved
            .checked_add(1)
            .ok_or_else(unavailable)?;
        if needed_handles > plan.limits.live_handles
            || u64::from(needed_handles) > resources.handles
            || plan.limits.reader_leases == 0
            || CHUNK_BYTES as u64 > plan.limits.one_io_payload_bytes
            || read_memory > response_memory
        {
            return Err(unavailable());
        }
        let source_is_current = || {
            let Ok(metadata) = std::fs::symlink_metadata(&source.path) else {
                return false;
            };
            metadata.is_file()
                && crate::source_identity::SourceIdentity::from_metadata(&metadata).render_s1()
                    == source.object_version
                && command.engine_snapshot().checked_current() == Some(true)
        };
        let dir_is_current = || {
            full.state
                .bootstrap
                .parent
                .as_ref()
                .is_some_and(|original| {
                    native_matches(
                        parent,
                        &original.observed.native_object,
                        &plan.filesystem_domain,
                    )
                })
                && full.state.asset.directory.as_ref().is_some_and(|original| {
                    native_matches(child, &original.native_object, &plan.filesystem_domain)
                })
        };
        if !source_is_current() || !dir_is_current() {
            return Err(unavailable());
        }
        let mut chunk = [0u8; CHUNK_BYTES];
        let mut digest = |key| {
            let observed = full
                .files
                .iter()
                .find(|file| file.published == Some(key))
                .ok_or_else(unavailable)?;
            let name = filename(key);
            if !regular_entry_matches(child, &name, observed, &plan.filesystem_domain) {
                return Err(unavailable());
            }
            let basename = component(&name)?;
            let facts = match digest_exact_retained_file(
                child,
                &basename,
                observed,
                plan.limits.one_file_logical_bytes,
                &mut chunk,
                deadline,
            ) {
                Ok(facts) => facts,
                Err(RetainedFileDigestError::CloseUnknown) => {
                    owner
                        .verification_close_unknown
                        .store(true, Ordering::Release);
                    return Err(unavailable());
                }
                Err(RetainedFileDigestError::Refused) => return Err(unavailable()),
            };
            if !regular_entry_matches(child, &name, observed, &plan.filesystem_domain) {
                return Err(unavailable());
            }
            Ok(facts)
        };
        let init = digest(OutputKey::Init)?;
        let identity = digest(OutputKey::IdentityMetadata)?;
        let media = digest(OutputKey::Segment { index: 0 })?;
        if !evidence.matches_payload(
            binding,
            indexed_output_commitment(binding, init, identity, media),
        ) || !source_is_current()
            || !dir_is_current()
            || Instant::now() >= deadline
        {
            return Err(unavailable());
        }
        Ok(())
    }

    pub(crate) async fn reconcile_recovered_s_imports(
        &self,
        deadline: Instant,
    ) -> Result<(), RuntimeOpenError> {
        let operations: Vec<_> = self
            .recovered_adoptions
            .lock()
            .map_err(|_| unavailable())?
            .values()
            .cloned()
            .collect();
        // One job's failure leaves only that job held and charged; every
        // other recovered job is still reconciled. The first error is
        // returned for the caller to classify.
        let mut failed = None;
        for operation in operations {
            let result: Result<(), RuntimeOpenError> = async {
                let mut operation = operation.lock().await;
                if !operation.acknowledged && operation.pending.is_none() {
                    operation.submit(&self.journal, deadline)?;
                }
                operation.resolve(self).await?;
                if operation.preparation.is_none() {
                    let (handle, sequence) = operation.handle.as_ref().ok_or_else(unavailable)?;
                    let preparation = self
                        .install_recovered_finite_preparation(handle.clone(), *sequence)
                        .map_err(|_| unavailable())?;
                    operation.preparation = Some(preparation);
                }
                Ok(())
            }
            .await;
            if let Err(error) = result {
                failed.get_or_insert(error);
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// Close and refund every adopted cleanup-only S (indexed output) through
    /// the ordinary retained close, so startup leaves no charge or protected
    /// path for it. Serving selection never sees these. A failure keeps the
    /// charge and the adoption, and the next startup finishes the same close.
    pub(crate) async fn dispose_cleanup_only_recovered_s(
        &self,
        deadline: Instant,
    ) -> Result<(), RuntimeOpenError> {
        let operations: Vec<_> = self
            .recovered_adoptions
            .lock()
            .map_err(|_| unavailable())?
            .values()
            .cloned()
            .collect();
        // One job's failure leaves only that job held and charged; every
        // other recovered job is still reconciled. The first error is
        // returned for the caller to classify.
        let mut failed = None;
        for operation in operations {
            let result: Result<(), RuntimeOpenError> = async {
                let (preparation, id) = {
                    let operation = operation.lock().await;
                    if !operation.acknowledged {
                        return Err(unavailable());
                    }
                    (
                        operation
                            .preparation
                            .as_ref()
                            .ok_or_else(unavailable)?
                            .clone(),
                        operation.obligation_id,
                    )
                };
                let member = {
                    let owners = self.recovered_s.lock().map_err(|_| unavailable())?;
                    let claim = owners.get(&id).ok_or_else(unavailable)?.claim();
                    if !claim.is_cleanup_only() {
                        return Ok(());
                    }
                    claim.member_id().uuid()
                };
                if !self
                    .ledger
                    .inner
                    .lock()
                    .map_err(|_| unavailable())?
                    .entries
                    .contains_key(
                        &self
                            .recovered_bindings
                            .get(&id)
                            .ok_or_else(unavailable)?
                            .reservation,
                    )
                {
                    return Ok(());
                }
                self.prepare_retained_finite_output_close(&preparation, 0, member, deadline)
                    .await
                    .map_err(|_| unavailable())?;
                let app_state = self
                    .finite_app_state(&preparation, 0)
                    .map_err(|_| unavailable())?;
                if !app_state.wait_released(deadline).await {
                    return Err(unavailable());
                }
                drop(app_state);
                let mut selection = Some(preparation);
                self.finish_finite_close(&mut selection, 0, deadline)
                    .await
                    .map_err(|_| unavailable())?;
                Ok(())
            }
            .await;
            if let Err(error) = result {
                failed.get_or_insert(error);
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// Select only the exact imported/adopted, complete fixed-software cache.
    /// The recipe key alone is insufficient: compare the original journal's
    /// media object association before returning a live response selection.
    pub(super) async fn recovered_finite_selection(
        &self,
        rendition_id: &str,
        media_file_id: &str,
        object_version: &str,
        segment_count: u32,
    ) -> Result<
        Option<(
            super::operations::OwnedPreparation,
            Uuid,
            PathBuf,
            bool,
            Arc<super::finite_lifetime::FiniteAppGuard>,
            u32,
        )>,
        RuntimeOpenError,
    > {
        let ids: Vec<_> = self
            .recovered
            .retained_assets
            .iter()
            .filter_map(|asset| {
                let name = match &asset.custody {
                    v2::RetainedAssetsDocument::V1(custody) => &custody.rendition_id,
                    v2::RetainedAssetsDocument::V2(custody) => &custody.rendition_id,
                };
                (name == rendition_id).then_some(asset.obligation_id)
            })
            .collect();
        if ids.is_empty() {
            return Ok(None);
        }
        let [id] = ids.as_slice() else {
            return Err(unavailable());
        };
        {
            let state = self.ledger.inner.lock().map_err(|_| unavailable())?;
            let binding = self.recovered_bindings.get(id).ok_or_else(unavailable)?;
            if !state.entries.contains_key(&binding.reservation) {
                return Ok(None);
            }
        }
        let (member, path, marker, first_segment) = {
            let owners = self.recovered_s.lock().map_err(|_| unavailable())?;
            let owner = owners.get(id).ok_or_else(unavailable)?;
            let claim = &owner.claim;
            if claim.is_cleanup_only() {
                return Err(unavailable());
            }
            // S covers its producer's planned range; a suffix starts later.
            let first_segment = claim.plan().outputs.first_segment;
            let [source] = claim.media_sources() else {
                return Err(unavailable());
            };
            if source.media_file_id != media_file_id
                || source.object_version != object_version
                || source.recipe_source_binding != rendition_id
                || claim.media_source_member_count() == 0
                || segment_count == 0
            {
                return Err(unavailable());
            }
            let mut segments = BTreeSet::new();
            let mut init = false;
            let mut identity = false;
            let mut marker = false;
            for file in &claim.full().files {
                match file.published.ok_or_else(unavailable)? {
                    OutputKey::Init => init = file.logical_len > 0,
                    OutputKey::IdentityMetadata => identity = file.logical_len > 0,
                    OutputKey::EncodedProcessMetadata => marker = true,
                    OutputKey::CompleteArtifactManifest => return Err(unavailable()),
                    OutputKey::Playlist => return Err(unavailable()),
                    OutputKey::Segment { index } => {
                        if index < first_segment
                            || index >= segment_count
                            || file.logical_len == 0
                            || !segments.insert(index)
                        {
                            return Err(unavailable());
                        }
                    }
                }
            }
            if first_segment >= segment_count
                || !init
                || !identity
                || !marker
                || segments.len() != (segment_count - first_segment) as usize
            {
                return Err(unavailable());
            }
            (
                claim.member_id().uuid(),
                PathBuf::from(&claim.plan().bootstrap().protected_child_path),
                marker,
                first_segment,
            )
        };
        let operation = self
            .recovered_adoptions
            .lock()
            .map_err(|_| unavailable())?
            .get(id)
            .cloned()
            .ok_or_else(unavailable)?;
        let operation = operation.lock().await;
        if !operation.acknowledged {
            return Err(unavailable());
        }
        let preparation = operation.preparation.clone().ok_or_else(unavailable)?;
        let guard = self
            .finite_app_guard(&preparation, 0)
            .map_err(|_| unavailable())?;
        Ok(Some((
            preparation,
            member,
            path,
            marker,
            guard,
            first_segment,
        )))
    }

    /// A different still-charged recovery owner at the same immutable indexed
    /// directory (`<key>.ix1`) blocks a fresh indexed build. The startup
    /// snapshot itself never authorizes replacing or removing this path.
    pub(super) fn require_no_recovered_output_conflict(
        &self,
        rendition_id: &str,
    ) -> Result<(), RuntimeOpenError> {
        use crate::resource_custody::ObligationInventory;

        let root = self
            .rendition_root
            .as_ref()
            .and_then(|path| path.to_str())
            .ok_or_else(unavailable)?;
        let (child, _) = super::finite_vod::finite_directory_path(
            root,
            rendition_id,
            super::finite_vod::FiniteOutputKind::Indexed,
        )
        .map_err(|_| unavailable())?;
        let state = self.ledger.inner.lock().map_err(|_| unavailable())?;
        for obligation in &self.recovered.obligations {
            let protects_child = match &obligation.inventory {
                ObligationInventory::LegacyV1 { manifest, .. } => manifest
                    .members
                    .iter()
                    .any(|member| member.protected_paths.iter().any(|path| path == &child)),
                ObligationInventory::TypedV2 { manifest, .. } => manifest
                    .members
                    .iter()
                    .any(|member| member.protected_paths().iter().any(|path| path == &child)),
            };
            if protects_child {
                let binding = self
                    .recovered_bindings
                    .get(&obligation.obligation_id)
                    .ok_or_else(unavailable)?;
                if state.entries.contains_key(&binding.reservation) {
                    return Err(unavailable());
                }
            }
        }
        Ok(())
    }

    /// The known terminal close has no remaining use for its one internal
    /// adoption selector. Drop its native/import metadata and preparation
    /// alias before the finite terminal consumes the original bundle.
    pub(super) fn release_settled_recovered_preparation(
        &self,
        obligation: Uuid,
    ) -> Result<(), super::operations::OperationError> {
        let mut adoptions = self
            .recovered_adoptions
            .lock()
            .map_err(|_| super::operations::OperationError::State)?;
        let Some(adoption) = adoptions.get(&obligation) else {
            return Ok(());
        };
        {
            let mut adoption = adoption
                .try_lock()
                .map_err(|_| super::operations::OperationError::State)?;
            if !adoption.acknowledged || adoption.pending.is_some() || adoption.proof.is_some() {
                return Err(super::operations::OperationError::State);
            }
            adoption.preparation.take();
        }
        adoptions.remove(&obligation);
        Ok(())
    }

    /// Called under the actual S role lock only after native closed-head
    /// validation and before its proof-bearing settlement can refund memory.
    pub(super) fn retire_recovered_metadata(
        &self,
        obligation: Uuid,
    ) -> Result<(), RuntimeOpenError> {
        let mut owners = self.recovered_s.lock().map_err(|_| unavailable())?;
        if let Some(owner) = owners.get(&obligation) {
            if owner
                .directories
                .lock()
                .map_err(|_| unavailable())?
                .is_some()
            {
                return Err(unavailable());
            }
        }
        owners.remove(&obligation);
        Ok(())
    }

    /// A known native holder and committed adoption replace only that exact
    /// restored S's uncertainty. Every other original obligation remains held.
    pub fn has_unreconciled_custody(&self) -> bool {
        self.has_unreconciled_custody_outside_quarantine(None)
    }

    /// Check if unresolved custody extends beyond positively extinct
    /// rolling-copy graphs whose exact output is protected in the configured
    /// rendition namespace. This query keeps all original charges and grants
    /// no capability to reopen or remove scratch.
    pub fn has_unreconciled_custody_outside_rolling_copy_quarantine(&self) -> bool {
        self.has_unreconciled_custody_outside_quarantine(self.canonical_rendition_root())
    }

    fn canonical_rendition_root(&self) -> Option<&Path> {
        self.rendition_root
            .as_deref()
            .filter(|_| self.rendition_root_is_canonical)
    }

    fn has_unreconciled_custody_outside_quarantine(&self, quarantine_root: Option<&Path>) -> bool {
        let Ok(state) = self.ledger.inner.lock() else {
            return true;
        };
        if state.invalid || state.native_overage_fenced || state.any_support() {
            return true;
        }
        let active = self.active_recovered(&state, |_| true);
        drop(state);
        self.any_unadopted(&active, quarantine_root)
    }

    /// Whether nothing of an earlier daemon instance can still run or hold
    /// capacity: all its processes are proven to have ended, and no custody it
    /// recorded is still charged here, unless this instance has adopted it.
    /// An extinct rolling copy in the quarantine stays charged but does not
    /// count, as in the query above: it never belongs to an attempt.
    /// `false` also covers an instance this node never recorded and one whose
    /// processes might survive, as after a crash outside a container.
    pub fn previous_instance_settled(&self, instance: Uuid) -> bool {
        if instance == self.owner.owner_id || !self.journal.previous_instance_exited(instance) {
            return false;
        }
        self.previous_custody_settled(instance)
    }

    /// The custody half of [`Self::previous_instance_settled`]. What this
    /// instance adopted has a durable holder of its own and stays charged
    /// here, so it no longer belongs to the earlier instance.
    fn previous_custody_settled(&self, instance: Uuid) -> bool {
        let recovered = &self.recovered;
        let recorded = recovered
            .obligations
            .iter()
            .map(|record| (record.owner_id, record.obligation_id));
        let r_holders = recovered
            .recovered_r_holders
            .iter()
            .map(|holder| (holder.current_owner_id, holder.obligation_id));
        let s_holders = recovered
            .recovered_s_holders
            .iter()
            .map(|holder| (holder.current_owner_id, holder.obligation_id));
        let named: BTreeSet<Uuid> = recorded
            .chain(r_holders)
            .chain(s_holders)
            .filter(|(owner, _)| *owner == instance)
            .map(|(_, obligation)| obligation)
            .collect();
        let Ok(state) = self.ledger.inner.lock() else {
            return false;
        };
        if state.invalid {
            return false;
        }
        let active = self.active_recovered(&state, |id| named.contains(&id));
        drop(state);
        !self.any_unadopted(&active, self.canonical_rendition_root())
    }

    #[cfg(feature = "fixtures")]
    pub fn previous_custody_settled_for_test(&self, instance: Uuid) -> bool {
        self.previous_custody_settled(instance)
    }

    /// The selected restored obligations that the ledger still charges.
    fn active_recovered(&self, state: &State, select: impl Fn(Uuid) -> bool) -> Vec<Uuid> {
        self.recovered_bindings
            .iter()
            .filter(|(id, binding)| {
                select(**id) && state.entries.contains_key(&binding.reservation)
            })
            .map(|(id, _)| *id)
            .collect()
    }

    /// Whether any of these charged obligations has no committed adoption by
    /// this instance, outside the optional canonical quarantine.
    fn any_unadopted(&self, active: &[Uuid], quarantine_root: Option<&Path>) -> bool {
        let Ok(adoptions) = self.recovered_adoptions.lock() else {
            return true;
        };
        active.iter().any(|id| {
            if quarantine_root.is_some_and(|root| {
                self.journal
                    .extinct_copy_output_path(*id)
                    .is_some_and(|path| path.parent() == Some(root))
            }) {
                return false;
            }
            let Some(operation) = adoptions.get(id) else {
                return true;
            };
            let Ok(operation) = operation.try_lock() else {
                return true;
            };
            !operation.acknowledged || operation.preparation.is_none()
        })
    }

    /// Synchronous registration retains actual reopened owners before any
    /// adoption wait. Serialize repeated/concurrent imports of this runtime;
    /// this is a recovery-owner mutex, never the scheduler/ledger lock.
    fn install_dormant_retained_s(
        &self,
        claim: RetainedSImportClaim,
        exit: &PositivePreviousOwnerExit,
    ) -> Result<NativeRetainedSImportProof, RuntimeOpenError> {
        let binding = *self
            .recovered_bindings
            .get(&claim.obligation_id())
            .ok_or_else(unavailable)?;
        let owner = self.hold_imported_retained_s(claim, exit)?;
        Ok(NativeRetainedSImportProof {
            owner,
            current_owner_id: self.owner.owner_id,
            binding,
        })
    }

    fn hold_imported_retained_s(
        &self,
        claim: RetainedSImportClaim,
        exit: &PositivePreviousOwnerExit,
    ) -> Result<Arc<ImportedRetainedS>, RuntimeOpenError> {
        let id = claim.obligation_id();
        let mut owners = self.recovered_s.lock().map_err(|_| unavailable())?;
        if owners.contains_key(&id) {
            return Err(unavailable());
        }
        let imported = Arc::new(self.import_dormant_retained_s(claim, exit)?);
        owners.insert(id, imported.clone());
        Ok(imported)
    }

    /// A complete native import still leaves the original S entry UnknownHeld.
    /// The caller must retain the returned Files before any journal adoption or
    /// serving. A failed import never credits capacity or unprotects paths.
    fn import_dormant_retained_s(
        &self,
        claim: RetainedSImportClaim,
        exit: &PositivePreviousOwnerExit,
    ) -> Result<ImportedRetainedS, RuntimeOpenError> {
        let id = claim.obligation_id();
        let binding = *self.recovered_bindings.get(&id).ok_or_else(unavailable)?;
        let state = self.ledger.inner.lock().map_err(|_| unavailable())?;
        let entry = state
            .entries
            .get(&binding.reservation)
            .ok_or_else(unavailable)?;
        if entry.binding != binding
            || entry.durable != Some(id)
            || entry.resources != claim.resources()
            || entry.resources.handles < 2
            || entry.state != ReservationState::UnknownHeld
            || claim.old_owner_id() != exit.owner_id()
            || claim.journal_id() != self.recovered.journal_id
            || claim.installation_id() != self.recovered.installation_id
            || !exit.matches(&self.recovered, &self.owner, claim.old_owner_id())
        {
            return Err(unavailable());
        }
        drop(state);
        let plan = claim.plan();
        let full = claim.full();
        let root = plan.bootstrap();
        if self.rendition_root.as_deref() != Some(Path::new(&root.authority.resolved_absolute_root))
            || root.authority.installation_id.uuid() != self.recovered.installation_id
            || plan.filesystem_domain.daemon_owner_id.uuid() != claim.original_owner_id()
            || plan.filesystem_domain.os_boot != self.owner.os_boot
            || !matches!(&plan.filesystem_domain.mount_namespace, v2::NativeValue::Known { value }
                if std::fs::metadata("/proc/self/ns/mnt").is_ok_and(|m| m.ino() == *value))
            || !full.readers.is_empty()
            // The same finite output contract allows up to 65,536 objects.
            // Bound requested inventory payload separately, instead of imposing
            // a 34-minute (1,021 two-second segment) cache-recovery cutoff.
            || full.files.len() > 65_536
            || full.resident_inventory_bytes().map_err(|_| unavailable())?
                > plan.limits.resident_memory_bytes
            || full.files.len()
                > usize::try_from(plan.limits.resident_file_objects).map_err(|_| unavailable())?
        {
            return Err(unavailable());
        }
        let mut dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open("/")
            .map_err(|_| unavailable())?;
        for name in &root.components {
            let next = open_dir(&dir, name)?;
            // Explicit once-only close of the original intermediate handle.
            // Unknown close never becomes an installed/imported S owner.
            let fd = dir.into_raw_fd();
            if unsafe { libc::close(fd) } != 0 {
                return Err(unavailable());
            }
            dir = next;
        }
        let parent_observed = &full
            .state
            .bootstrap
            .parent
            .as_ref()
            .ok_or_else(unavailable)?
            .observed;
        if parent_observed.held_copy_ids.len() != 1
            || !native_matches(
                &dir,
                &parent_observed.native_object,
                &plan.filesystem_domain,
            )
        {
            return Err(unavailable());
        }
        let child = open_dir(&dir, &root.child_component)?;
        let child_observed = full
            .state
            .asset
            .directory
            .as_ref()
            .ok_or_else(unavailable)?;
        if child_observed.held_copy_ids.len() != 1
            || !native_matches(
                &child,
                &child_observed.native_object,
                &plan.filesystem_domain,
            )
            || mount_id(&dir) != mount_id(&child)
            || dir.metadata().map_err(|_| unavailable())?.dev()
                != child.metadata().map_err(|_| unavailable())?.dev()
        {
            return Err(unavailable());
        }
        let mut names = BTreeSet::new();
        for observed in &full.files {
            if observed.temporary || !observed.held_copy_ids.is_empty() {
                return Err(unavailable());
            }
            let output = observed.published.ok_or_else(unavailable)?;
            if !plan.outputs.contains(&output) {
                return Err(unavailable());
            }
            let name = filename(output);
            if !names.insert(name.clone()) {
                return Err(unavailable());
            }
            if !regular_entry_matches(&child, &name, observed, &plan.filesystem_domain) {
                return Err(unavailable());
            }
        }
        exact_entries(&child, &names)?;
        Ok(ImportedRetainedS {
            claim,
            directories: Mutex::new(Some((dir, child))),
            #[cfg(test)]
            verification_close_unknown: std::sync::atomic::AtomicBool::new(false),
        })
    }
}

// The cache sweeper uses the canonical root. An aliased root must never
// exempt custody fenced under a different path spelling.
pub(super) fn canonical_quarantine_root(root: &Path) -> bool {
    std::fs::canonicalize(root).is_ok_and(|canonical| canonical == root)
}

#[cfg(test)]
mod quarantine_root_tests {
    use super::*;

    #[test]
    fn rolling_copy_quarantine_requires_the_canonical_sweep_root() {
        let fixture = tempfile::tempdir().unwrap();
        let fixture = fixture.path().canonicalize().unwrap();
        let actual = fixture.join("renditions");
        let alias = fixture.join("alias");
        std::fs::create_dir(&actual).unwrap();
        std::os::unix::fs::symlink(&actual, &alias).unwrap();

        assert!(canonical_quarantine_root(&actual));
        assert!(!canonical_quarantine_root(&alias));
        assert!(!canonical_quarantine_root(&fixture.join("missing")));
    }
}
