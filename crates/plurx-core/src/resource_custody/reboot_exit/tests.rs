use super::*;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

/// A configured root holding one output directory with two published files.
struct Fixture {
    _scratch: tempfile::TempDir,
    root: std::path::PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let scratch = tempfile::tempdir().expect("scratch");
        let root = scratch
            .path()
            .canonicalize()
            .expect("canonical")
            .join("renditions");
        std::fs::create_dir_all(root.join("asset")).expect("output directory");
        std::fs::write(root.join("asset").join("init.mp4"), b"init").expect("init");
        std::fs::write(root.join("asset").join("index.m3u8"), b"#EXTM3U\n").expect("playlist");
        Self {
            _scratch: scratch,
            root,
        }
    }

    fn child(&self) -> std::path::PathBuf {
        self.root.join("asset")
    }

    /// What the journal recorded when the output was retained.
    fn expected(&self) -> Expected {
        let inode = |path: &Path| std::fs::symlink_metadata(path).expect("stat").ino();
        let length = |path: &Path| std::fs::symlink_metadata(path).expect("stat").len();
        let mut files = BTreeMap::new();
        for name in ["init.mp4", "index.m3u8"] {
            let path = self.child().join(name);
            files.insert(name.to_owned(), (inode(&path), length(&path)));
        }
        Expected {
            components: self
                .root
                .components()
                .filter_map(|part| match part {
                    Component::Normal(name) => Some(name.to_str().expect("utf-8").to_owned()),
                    _ => None,
                })
                .collect(),
            child_component: "asset".into(),
            root_inode: inode(&self.root),
            child_inode: inode(&self.child()),
            files,
        }
    }
}

#[test]
fn boot_ended_disposal_removes_only_the_recorded_output() {
    let fixture = Fixture::new();
    let expected = fixture.expected();
    std::fs::write(fixture.root.join("neighbour"), b"keep").expect("neighbour");
    assert_eq!(dispose(&expected), Disposal::Removed);
    assert!(!fixture.child().exists());
    assert!(fixture.root.join("neighbour").exists());
    // A rerun after a commit failure finds the output already gone.
    assert_eq!(dispose(&expected), Disposal::Removed);
}

#[test]
fn boot_ended_disposal_finishes_a_partial_removal() {
    let fixture = Fixture::new();
    let expected = fixture.expected();
    std::fs::remove_file(fixture.child().join("init.mp4")).expect("crash part way");
    assert_eq!(dispose(&expected), Disposal::Removed);
    assert!(!fixture.child().exists());
}

#[test]
fn boot_ended_disposal_holds_anything_it_cannot_identify() {
    // An extra entry: something other than the recorded output lives here.
    let fixture = Fixture::new();
    let expected = fixture.expected();
    std::fs::write(fixture.child().join("unknown"), b"x").expect("extra");
    assert_eq!(dispose(&expected), Disposal::Held);
    assert!(fixture.child().join("init.mp4").exists());

    // A file rewritten to another size.
    let fixture = Fixture::new();
    let expected = fixture.expected();
    std::fs::write(fixture.child().join("init.mp4"), b"different").expect("rewrite");
    assert_eq!(dispose(&expected), Disposal::Held);
    assert!(fixture.child().join("index.m3u8").exists());

    // A recorded name replaced by a link to elsewhere.
    let fixture = Fixture::new();
    let expected = fixture.expected();
    std::fs::remove_file(fixture.child().join("init.mp4")).expect("remove");
    std::os::unix::fs::symlink("/etc/hostname", fixture.child().join("init.mp4")).expect("link");
    assert_eq!(dispose(&expected), Disposal::Held);
    assert!(fixture.child().join("index.m3u8").exists());

    // A different directory at the recorded name is a different object.
    // The original stays alive elsewhere, so its inode cannot be reused.
    let fixture = Fixture::new();
    let expected = fixture.expected();
    std::fs::rename(fixture.child(), fixture.root.join("elsewhere")).expect("move");
    std::fs::create_dir(fixture.child()).expect("replace");
    assert_eq!(dispose(&expected), Disposal::Held);
    assert!(fixture.child().exists());
    assert!(fixture.root.join("elsewhere").join("init.mp4").exists());
}

#[test]
fn boot_ended_disposal_needs_the_recorded_root_before_calling_output_gone() {
    // A root that is not the recorded directory (an unmounted volume's empty
    // mount point, or a recreated tmpfs) proves nothing about the output.
    let fixture = Fixture::new();
    let mut expected = fixture.expected();
    std::fs::remove_dir_all(fixture.child()).expect("output gone");
    expected.root_inode = expected.root_inode.wrapping_add(1);
    assert_eq!(dispose(&expected), Disposal::Held);
    // A link on the way to the root is never followed.
    let fixture = Fixture::new();
    let expected = fixture.expected();
    let moved = fixture.root.with_file_name("moved");
    std::fs::rename(&fixture.root, &moved).expect("move");
    std::os::unix::fs::symlink(&moved, &fixture.root).expect("link");
    assert_eq!(dispose(&expected), Disposal::Held);
    assert!(moved.join("asset").join("init.mp4").exists());
}

#[test]
fn boot_ended_disposal_never_calls_output_gone_under_a_mount_point() {
    // A filesystem's top directory has the same inode on every disk of its
    // type, so a different disk mounted at the root would match it. `/` is
    // always such a directory: a missing child there stays held.
    let root = std::fs::metadata("/").expect("root");
    let expected = Expected {
        components: Vec::new(),
        child_component: format!("plurx-absent-{}", Uuid::new_v4().simple()),
        root_inode: root.ino(),
        child_inode: 1,
        files: BTreeMap::new(),
    };
    assert_eq!(dispose(&expected), Disposal::Held);
}

fn owner(boot: Uuid, node: &str) -> OwnerIdentity {
    OwnerIdentity {
        owner_id: Uuid::new_v4(),
        node_id: node.into(),
        cluster_id: "fixture-cluster".into(),
        os_boot: BootIdentity::Known {
            value: boot,
            provider: "linux_kernel_boot_id".into(),
            version: 1,
        },
        daemon_process: ProcessIdentity {
            version: 1,
            pid: 1,
            creation_marker: Some(1),
            domain: "local_process_observation_v1".into(),
        },
        platform_domain: PlatformDomain {
            version: 1,
            platform: "linux".into(),
            host_identity: None,
            namespace: None,
            continuity_provider: None,
        },
    }
}

#[test]
fn only_an_earlier_known_boot_of_the_same_node_ends_the_old_owner() {
    use crate::resource_custody::planning_exit::earlier_boot_of_same_node;
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
    assert!(earlier_boot_of_same_node(
        &owner(first, "node"),
        &owner(second, "node")
    ));
    assert!(!earlier_boot_of_same_node(
        &owner(first, "node"),
        &owner(first, "node")
    ));
    assert!(!earlier_boot_of_same_node(
        &owner(first, "node"),
        &owner(second, "other-node")
    ));
    assert!(!earlier_boot_of_same_node(
        &owner(Uuid::nil(), "node"),
        &owner(second, "node")
    ));
    let mut unknown = owner(first, "node");
    unknown.os_boot = BootIdentity::Unknown {
        reason: "unavailable".into(),
    };
    assert!(!earlier_boot_of_same_node(&unknown, &owner(second, "node")));
    let mut macos = owner(first, "node");
    macos.platform_domain.platform = "macos".into();
    assert!(!earlier_boot_of_same_node(&macos, &owner(second, "node")));
}
