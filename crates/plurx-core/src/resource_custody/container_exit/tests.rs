use super::*;

/// A restarted daemon that stops at one named moment of the removal, so that a
/// test can kill it there.
#[cfg(target_os = "linux")]
pub(in crate::resource_custody) mod process {
    const ROOT: &str = "PLURX_CONTAINER_RESTART_ROOT";
    const STOP: &str = "PLURX_CONTAINER_RESTART_STOP";

    pub(in crate::resource_custody) fn reached(moment: &str) {
        if std::env::var(STOP).is_ok_and(|stop| stop == moment) {
            let root = std::path::PathBuf::from(std::env::var_os(ROOT).expect("installation"));
            std::fs::write(root.join("ready"), b"").expect("ready for the kill");
            loop {
                std::thread::park();
            }
        }
    }
}

/// `makedev(8, 1)`, a disk partition, and `makedev(0, 48)`, an overlay.
const DISK: u64 = 0x801;
const OVERLAY: u64 = 0x30;

fn directory(device: u64, inode: u64) -> Object {
    Object {
        directory: true,
        regular: false,
        device,
        inode,
        mount: 7,
        length: 4096,
    }
}

fn expected(device: u64) -> Expected {
    Expected {
        root: (device, 2),
        child_inode: Some(40),
        files: BTreeMap::from([("init.mp4".into(), (41, 900))]),
        unfinished: None,
    }
}

impl Expected {
    /// The names on disk of a write in flight, and whether the journal still
    /// has the output directory.
    pub(in crate::resource_custody) fn parts(&self) -> (Option<&[String; 2]>, bool) {
        let names = self.unfinished.as_ref().map(|(names, _)| names);
        (names, self.child_inode.is_some())
    }
}

#[test]
fn a_block_device_is_never_translated() {
    // Two disks of one kind mounted at the same path have equal root inodes.
    assert!(expected(DISK).is_root(&directory(DISK, 2)));
    assert!(!expected(DISK).is_root(&directory(DISK + 1, 2)));
    assert!(!expected(DISK).is_root(&directory(OVERLAY, 2)));
    assert!(!expected(OVERLAY).is_root(&directory(DISK, 2)));
    // An anonymous number is given to the mount, not to the filesystem.
    assert!(expected(OVERLAY).is_root(&directory(OVERLAY + 1, 2)));
    assert!(!expected(OVERLAY).is_root(&directory(OVERLAY + 1, 3)));

    assert!(anonymous(0x1000_00ff), "major 0, minor 65791");
    for (major, device) in [(1, 0x100), (259, 0x1_0300), (4096, 0x1000_0000_0000)] {
        assert!(!anonymous(device), "major {major}");
    }
}

#[test]
fn a_missing_output_is_removed_only_below_the_recorded_root() {
    let gone = |recorded, found, inode, mount_point| {
        expected(recorded).missing_is_removed(&Root {
            object: directory(found, inode),
            mount_point,
        })
    };
    assert!(gone(DISK, DISK, 2, true));
    assert!(gone(DISK, DISK, 2, false));
    assert!(gone(OVERLAY, OVERLAY + 1, 2, false));
    assert!(!gone(DISK, DISK + 1, 2, true));
    assert!(!gone(DISK, DISK, 3, false));
    // Another overlay or tmpfs may be mounted here, with the same root inode.
    assert!(!gone(OVERLAY, OVERLAY, 2, true));
}

#[test]
fn a_recorded_removal_needs_no_look_at_the_mount() {
    let removed = Expected {
        child_inode: None,
        ..expected(OVERLAY)
    };
    let root = directory(OVERLAY, 2);
    assert!(removed.missing_is_removed(&Root {
        object: root,
        mount_point: true,
    }));
    // The name exists again, so it is not this output.
    assert!(!removed.is_child(&root, &directory(OVERLAY, 40)));
}

#[test]
fn a_write_in_flight_adds_its_two_names_only() {
    let expected = Expected {
        unfinished: Some((["index.m3u8".into(), ".index.m3u8.io.tmp".into()], 300)),
        ..expected(DISK)
    };
    let child = directory(DISK, 40);
    let file = Object {
        directory: false,
        regular: true,
        inode: 77,
        length: 300,
        ..child
    };
    for name in ["index.m3u8", ".index.m3u8.io.tmp"] {
        assert!(expected.is_file(&child, name, &file));
        assert!(expected.is_file(&child, name, &Object { length: 0, ..file }));
        for wrong in [
            Object {
                length: 301,
                ..file
            },
            Object { mount: 8, ..file },
            Object {
                device: 0x802,
                ..file
            },
            Object {
                regular: false,
                ..file
            },
        ] {
            assert!(!expected.is_file(&child, name, &wrong), "{name} {wrong:?}");
        }
    }
    assert!(!expected.is_file(&child, ".index.m3u8.other.tmp", &file));
    assert!(!expected.is_file(&child, "init.mp4", &file), "recorded");
}

#[test]
fn only_the_recorded_output_on_the_mount_of_its_root_is_removable() {
    let expected = expected(DISK);
    let root = directory(DISK, 2);
    let child = directory(DISK, 40);
    assert!(expected.is_child(&root, &child));
    assert!(!expected.is_child(&root, &Object { inode: 39, ..child }));
    assert!(!expected.is_child(&root, &Object { mount: 8, ..child }));
    assert!(!expected.is_child(
        &root,
        &Object {
            device: 0x802,
            ..child
        }
    ));
    assert!(!expected.is_child(&directory(DISK, 3), &child));

    let file = Object {
        directory: false,
        regular: true,
        inode: 41,
        length: 900,
        ..child
    };
    assert!(expected.is_file(&child, "init.mp4", &file));
    assert!(!expected.is_file(&child, "init.mp4", &Object { inode: 42, ..file }));
    assert!(!expected.is_file(
        &child,
        "init.mp4",
        &Object {
            length: 899,
            ..file
        }
    ));
    assert!(!expected.is_file(&child, "init.mp4", &Object { mount: 8, ..file }));
    assert!(!expected.is_file(
        &child,
        "init.mp4",
        &Object {
            device: 0x802,
            ..file
        }
    ));
    assert!(!expected.is_file(
        &child,
        "init.mp4",
        &Object {
            regular: false,
            ..file
        }
    ));
    assert!(!expected.is_file(&child, "seg00001.m4s", &file));
}
