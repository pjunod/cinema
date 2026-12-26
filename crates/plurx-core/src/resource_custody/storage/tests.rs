//! Persisted installation-location guard regressions; not host-continuity tests.
use super::super::tests::{options, owner};
use super::*;

#[cfg(unix)]
fn copy_installation(source: &Path, target: &Path) {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(target)
        .expect("private copy directory");
    for name in ["installation.json", "obligations.sqlite3"] {
        std::fs::copy(source.join(name), target.join(name)).expect("coherent ordinary copy");
    }
}

#[cfg(unix)]
#[test]
fn coherent_same_host_copy_is_refused_without_rewriting_original_or_copy() {
    let original = tempfile::tempdir().expect("original");
    let copied = tempfile::tempdir().expect("copied");
    let identity = owner();
    let store = Storage::open(&options(
        original.path(),
        identity.clone(),
        InstallationContext::FirstInstallation,
    ))
    .expect("install");
    drop(store);
    let original_custody = original.path().join("resource-custody");
    let copied_custody = copied.path().join("resource-custody");
    copy_installation(&original_custody, &copied_custody);
    let witness = std::fs::read(copied_custody.join("installation.json")).expect("copied witness");
    let database =
        std::fs::read(copied_custody.join("obligations.sqlite3")).expect("copied database");
    let error = Storage::open(&options(
        copied.path(),
        identity.clone(),
        InstallationContext::Existing,
    ))
    .err()
    .expect("no copied authority");
    assert_eq!(error.kind, ErrorKind::IdentityMismatch);
    assert_eq!(
        std::fs::read(copied_custody.join("installation.json")).expect("preserved witness"),
        witness
    );
    assert_eq!(
        std::fs::read(copied_custody.join("obligations.sqlite3")).expect("preserved database"),
        database
    );
    Storage::open(&options(
        original.path(),
        identity,
        InstallationContext::Existing,
    ))
    .expect("original authority unaffected");
}

#[cfg(unix)]
#[test]
fn same_path_directory_copy_replacement_fails_persisted_inode_binding() {
    let root = tempfile::tempdir().expect("fixture");
    let identity = owner();
    let store = Storage::open(&options(
        root.path(),
        identity.clone(),
        InstallationContext::FirstInstallation,
    ))
    .expect("install");
    drop(store);
    let custody = root.path().join("resource-custody");
    let preserved = root.path().join("preserved-custody");
    std::fs::rename(&custody, &preserved).expect("retain original native object");
    copy_installation(&preserved, &custody);
    let error = Storage::open(&options(
        root.path(),
        identity,
        InstallationContext::Existing,
    ))
    .err()
    .expect("same path is not same installation object");
    assert_eq!(error.kind, ErrorKind::IdentityMismatch);
    assert!(preserved.join("obligations.sqlite3").exists());
    assert!(custody.join("obligations.sqlite3").exists());
}

/// Rewrite the recorded storage identity, as another boot, host or build
/// would have left it.
#[cfg(unix)]
fn rewrite_identity(custody: &Path, change: impl FnOnce(&mut serde_json::Value)) {
    use std::os::unix::fs::PermissionsExt;
    let path = custody.join("installation.json");
    let mut witness: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("witness")).expect("witness json");
    change(&mut witness["storage_identity"]);
    std::fs::write(&path, serde_json::to_vec(&witness).expect("encode")).expect("rewrite");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("private");
}

#[cfg(unix)]
fn shift(field: &'static str) -> impl Fn(&mut serde_json::Value) {
    move |identity| {
        let recorded = identity[field].as_u64().expect("recorded number");
        identity[field] = (recorded + 6).into();
    }
}

/// What builds before the filesystem identity wrote.
#[cfg(unix)]
fn as_version_1(identity: &mut serde_json::Value) {
    identity["version"] = 1.into();
    identity
        .as_object_mut()
        .expect("identity object")
        .remove("filesystem");
}

#[cfg(unix)]
struct Installed {
    root: tempfile::TempDir,
    owner: super::super::OwnerIdentity,
    custody: PathBuf,
}

#[cfg(unix)]
impl Installed {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("fixture");
        let owner = owner();
        drop(
            Storage::open(&options(
                root.path(),
                owner.clone(),
                InstallationContext::FirstInstallation,
            ))
            .expect("install"),
        );
        let custody = std::fs::canonicalize(root.path().join("resource-custody")).expect("custody");
        Self {
            root,
            owner,
            custody,
        }
    }

    fn open(&self) -> Result<Storage, CustodyError> {
        Storage::open(&options(
            self.root.path(),
            self.owner.clone(),
            InstallationContext::Existing,
        ))
    }

    fn retire(&self) -> Result<(), CustodyError> {
        verify_settled_legacy_installation(
            &self.custody,
            &self.owner.node_id,
            &self.owner.cluster_id,
        )
    }

    fn record(&self) -> Vec<u8> {
        std::fs::read(self.custody.join("installation.json")).expect("record")
    }

    fn identity(&self) -> serde_json::Value {
        serde_json::from_slice::<serde_json::Value>(&self.record()).expect("record json")
            ["storage_identity"]
            .clone()
    }

    /// Both readers refuse, and neither rewrites the record.
    fn assert_refused(&self, why: &str) {
        let before = self.record();
        assert_eq!(
            self.open().err().expect(why).kind,
            ErrorKind::IdentityMismatch,
            "{why}"
        );
        assert_eq!(
            self.retire().expect_err(why).kind,
            ErrorKind::IdentityMismatch,
            "{why}"
        );
        assert_eq!(self.record(), before, "{why}");
    }
}

#[cfg(unix)]
#[test]
fn custody_survives_a_reboot_that_renumbers_the_device() {
    let installed = Installed::new();
    rewrite_identity(&installed.custody, shift("device"));
    installed.retire().expect("legacy check after renumbering");
    drop(installed.open().expect("open after renumbering"));
}

#[cfg(unix)]
#[test]
fn version_1_record_opens_after_renumbering_and_gains_the_filesystem() {
    let installed = Installed::new();
    let current = installed.identity();
    rewrite_identity(&installed.custody, as_version_1);
    rewrite_identity(&installed.custody, shift("device"));
    let before = installed.record();
    installed.retire().expect("legacy check reads version 1");
    assert_eq!(installed.record(), before, "the legacy check only reads");

    let storage = installed.open().expect("open version 1 after renumbering");
    let written: Witness = codec::decode(&String::from_utf8(installed.record()).expect("utf8"))
        .expect("published record");
    let old: Witness = codec::decode(&String::from_utf8(before).expect("utf8")).expect("old");
    assert_eq!(written.installation_id, old.installation_id);
    assert_eq!(written.journal_id, old.journal_id);
    assert_eq!(written.state, "ready");
    drop(storage);
    if cfg!(target_os = "linux") {
        assert_eq!(installed.identity(), current, "replaced by version 2");
        assert_eq!(current["version"], 2);
        assert!(current["filesystem"].is_string());
    } else {
        assert_eq!(installed.identity()["version"], 1);
    }
    drop(installed.open().expect("open again"));
}

#[cfg(unix)]
#[test]
fn another_inode_or_path_is_refused_for_both_record_versions() {
    for version_1 in [false, true] {
        let change_path = |identity: &mut serde_json::Value| {
            identity["canonical_directory"] = "/elsewhere/resource-custody".into();
        };
        for change in [
            &shift("inode") as &dyn Fn(&mut serde_json::Value),
            &change_path,
        ] {
            let installed = Installed::new();
            if version_1 {
                rewrite_identity(&installed.custody, as_version_1);
            }
            rewrite_identity(&installed.custody, change);
            installed.assert_refused("another directory");
        }
    }
}

/// The directory was copied to another filesystem and got the same path, inode
/// and even device number there.
#[cfg(target_os = "linux")]
#[test]
fn another_filesystem_is_refused() {
    let installed = Installed::new();
    rewrite_identity(&installed.custody, |identity| {
        identity["filesystem"] = "ext:0123456789abcdef".into();
    });
    installed.assert_refused("another filesystem");
}

#[cfg(unix)]
#[test]
fn a_record_whose_version_and_filesystem_disagree_is_refused() {
    for (version, filesystem) in [(1, Some("ext:0123456789abcdef")), (2, None), (3, None)] {
        let installed = Installed::new();
        rewrite_identity(&installed.custody, |identity| {
            as_version_1(identity);
            identity["version"] = version.into();
            if let Some(filesystem) = filesystem {
                identity["filesystem"] = filesystem.into();
            }
        });
        installed.assert_refused("inconsistent record");
    }
}

/// Nothing is replaced or cleaned up before the journal proves the binding.
#[cfg(unix)]
#[test]
fn a_foreign_journal_leaves_a_version_1_record_and_leftovers_untouched() {
    use std::os::unix::fs::PermissionsExt;
    let installed = Installed::new();
    rewrite_identity(&installed.custody, as_version_1);
    let path = installed.custody.join("installation.json");
    let mut witness: serde_json::Value =
        serde_json::from_slice(&installed.record()).expect("record json");
    witness["journal_id"] = Uuid::new_v4().to_string().into();
    std::fs::write(&path, serde_json::to_vec(&witness).expect("encode")).expect("rewrite");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("private");
    let pending = installed
        .custody
        .join(format!("installation-{}.pending", Uuid::new_v4()));
    drop(secure_file(&pending, true).expect("pending"));
    let before = installed.record();
    installed.open().err().expect("another journal");
    assert_eq!(installed.record(), before);
    assert!(pending.exists());
}

#[cfg(unix)]
#[test]
fn a_crash_while_replacing_the_record_does_not_block_the_next_open() {
    let installed = Installed::new();
    rewrite_identity(&installed.custody, as_version_1);
    let pending = installed
        .custody
        .join(format!("installation-{}.pending", Uuid::new_v4()));
    secure_file(&pending, true)
        .expect("pending")
        .write_all(b"{\"version\":1,")
        .expect("partial record");
    installed.retire().expect("legacy check ignores it");
    drop(installed.open().expect("the published record decides"));
    assert!(!pending.exists());

    let unknown = installed.custody.join("installation-copy.pending");
    drop(secure_file(&unknown, true).expect("unknown"));
    assert_eq!(
        installed.open().err().expect("unknown file").kind,
        ErrorKind::UnreadableAuthority
    );
    assert!(unknown.exists());
}
