use super::*;

/// A restarted daemon that stops at one named moment of the removal, so that a
/// test can kill it there.
#[cfg(target_os = "linux")]
pub(in crate::resource_custody) mod process {
    const ROOT: &str = "PLURX_CONTAINER_RESTART_ROOT";
    const STOP: &str = "PLURX_CONTAINER_RESTART_STOP";
    /// `commit`, or `removal` after the first file.
    const FAIL: &str = "PLURX_CONTAINER_RESTART_FAIL";

    /// The `mountinfo` line of the mount that shows the daemon its boot id.
    const BOOT_ID_MOUNT: &str = "PLURX_CONTAINER_RESTART_BOOT_ID_MOUNT";
    /// The inode of the daemon's time namespace.
    const TIME_NAMESPACE: &str = "PLURX_CONTAINER_RESTART_TIME_NAMESPACE";

    pub(in crate::resource_custody) fn mount_of_the_boot_id() -> Option<(u64, String)> {
        let line = std::env::var(BOOT_ID_MOUNT).ok()?;
        let id = line.split(' ').next().and_then(|id| id.parse().ok());
        Some((id.expect("a mount id"), line))
    }

    pub(in crate::resource_custody) fn time_namespace() -> Option<u64> {
        let inode = std::env::var(TIME_NAMESPACE).ok()?;
        Some(inode.parse().expect("an inode"))
    }

    fn fails(what: &str) -> bool {
        std::env::var(FAIL).is_ok_and(|fail| fail == what)
    }

    /// A violated deferred constraint, which SQLite finds only at COMMIT.
    pub(in crate::resource_custody) fn break_commit(tx: &rusqlite::Connection) {
        if fails("commit") {
            super::break_commit(tx);
        }
    }

    /// The rendition root of a restarted daemon that mounted it on itself.
    fn remount(read_only: bool) {
        use std::os::unix::ffi::OsStrExt;
        let root = std::path::PathBuf::from(std::env::var_os(ROOT).expect("installation"));
        let path = std::ffi::CString::new(root.join("renditions").as_os_str().as_bytes()).unwrap();
        let mut stat = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
        // SAFETY: a NUL-terminated path and a writable buffer.
        assert_eq!(
            unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) },
            0
        );
        // SAFETY: successful statvfs initialized it.
        let old = unsafe { stat.assume_init() }.f_flag;
        // A user namespace may not drop the flags that its mounts came with.
        let mut flags = libc::MS_REMOUNT | libc::MS_BIND;
        for (is, flag) in [
            (libc::ST_NOSUID, libc::MS_NOSUID),
            (libc::ST_NODEV, libc::MS_NODEV),
            (libc::ST_NOEXEC, libc::MS_NOEXEC),
            (libc::ST_NOATIME, libc::MS_NOATIME),
            (libc::ST_NODIRATIME, libc::MS_NODIRATIME),
            (libc::ST_RELATIME, libc::MS_RELATIME),
        ] {
            if old & is != 0 {
                flags |= flag;
            }
        }
        if read_only {
            flags |= libc::MS_RDONLY;
        }
        // SAFETY: a NUL-terminated path in this container's mount namespace.
        let result = unsafe {
            libc::mount(
                std::ptr::null(),
                path.as_ptr(),
                std::ptr::null(),
                flags,
                std::ptr::null(),
            )
        };
        assert_eq!(result, 0, "remount: {}", std::io::Error::last_os_error());
    }

    pub(in crate::resource_custody) fn reached(moment: &str) {
        if fails("removal") {
            match moment {
                "unlinked" => remount(true),
                "removed" => remount(false),
                _ => {}
            }
        }
        if std::env::var(STOP).is_ok_and(|stop| stop == moment) {
            let root = std::path::PathBuf::from(std::env::var_os(ROOT).expect("installation"));
            std::fs::write(root.join("ready"), b"").expect("ready for the kill");
            loop {
                std::thread::park();
            }
        }
    }
}

pub(in crate::resource_custody) fn break_commit(tx: &rusqlite::Connection) {
    tx.execute_batch(
        "PRAGMA defer_foreign_keys=ON; UPDATE journal_meta SET current_owner_id=randomblob(16);",
    )
    .expect("a violation that waits for the commit");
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
        written: 100,
    }
}

fn expected(device: u64) -> Expected {
    Expected {
        root: (device, 2),
        child_inode: Some(40),
        files: BTreeMap::from([("init.mp4".into(), (41, 900))]),
        unfinished: None,
        rebooted: None,
    }
}

impl Expected {
    /// The names on disk of a write in flight, and whether the journal still
    /// has the output directory.
    pub(in crate::resource_custody) fn parts(&self) -> (Option<&[String; 2]>, bool) {
        let names = self.unfinished.as_ref().map(|(names, _)| names);
        (names, self.child_inode.is_some())
    }

    pub(in crate::resource_custody) fn names(&self) -> Vec<&str> {
        self.files.keys().map(String::as_str).collect()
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
    // Another tmpfs may be mounted here, or another btrfs subvolume: each has
    // the same root inode, and may have been given the freed device number.
    assert!(!gone(OVERLAY, OVERLAY, 2, true));
    assert!(!gone(OVERLAY, OVERLAY + 1, 2, true));
}

/// A reboot may give a disk another number, and the number to another disk.
#[test]
fn after_a_reboot_the_inodes_alone_identify_the_output() {
    let rebooted = |device| Expected {
        rebooted: Some(200),
        ..expected(device)
    };
    let gone = |inode, mount_point| {
        rebooted(DISK).missing_is_removed(&Root {
            object: directory(DISK, inode),
            mount_point,
        })
    };
    for device in [DISK, DISK + 1, OVERLAY] {
        let (root, child) = (directory(device, 2), directory(device, 40));
        assert!(rebooted(DISK).is_child(&root, &child));
        assert!(!rebooted(DISK).is_child(&directory(device, 3), &child));
        assert!(!rebooted(DISK).is_child(&root, &directory(device, 39)));
        let other_mount = Object { mount: 8, ..child };
        assert!(!rebooted(DISK).is_child(&root, &other_mount));
    }
    // Another disk can have the same inode there, or the directory below a
    // disk that is not mounted.
    for (inode, mount_point) in [(2, false), (2, true), (3, false)] {
        assert!(!gone(inode, mount_point), "{inode} {mount_point}");
    }
    let removed = Expected {
        child_inode: None,
        ..rebooted(DISK)
    };
    assert!(
        removed.missing_is_removed(&Root {
            object: directory(DISK + 1, 2),
            mount_point: false,
        }),
        "the journal itself has the removal"
    );
    assert!(expected(DISK).missing_is_removed(&Root {
        object: directory(DISK, 2),
        mount_point: true,
    }));

    // Contents that were not synced may be missing, but never more or other.
    let child = directory(DISK, 40);
    let file = |inode, length| Object {
        directory: false,
        regular: true,
        inode,
        length,
        ..child
    };
    for (inode, length, before, after) in [
        (41, 900, true, true),
        (41, 0, false, true),
        (41, 901, false, false),
        (42, 900, false, false),
    ] {
        let file = file(inode, length);
        assert_eq!(expected(DISK).is_file(&child, "init.mp4", &file), before);
        assert_eq!(rebooted(DISK).is_file(&child, "init.mp4", &file), after);
    }
}

/// Another boot id alone may be a container manager's, on the same kernel.
#[test]
fn a_producer_that_wrote_since_this_kernel_started_keeps_its_output() {
    let rebooted = Expected {
        rebooted: Some(200),
        ..expected(DISK)
    };
    let written = |written| Object {
        written,
        ..directory(DISK, 40)
    };
    let (before, after) = (written(199), written(200));
    assert!(rebooted.outlived_its_boot(&before, &[]));
    assert!(!rebooted.outlived_its_boot(&after, &[]));
    // The removal of another file, which a crash cut short, is newer.
    assert!(rebooted.outlived_its_boot(&after, &[before, before]));
    assert!(!rebooted.outlived_its_boot(&before, &[before, after]));
    // The end of a namespace needs no such evidence.
    assert!(expected(DISK).outlived_its_boot(&after, &[after]));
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

/// The root of a job whose daemon's PID namespace `ended`, or still exists.
#[test]
fn a_contained_root_ends_only_with_its_daemons_namespace() {
    let daemon = planning_exit::tests::init_owner("7:4026532757", 1);
    let binding = format!("software-avc-executable-sha256:{}", "1".repeat(64));
    let (mut manifest, _, _) = v2::tests::never_acquired_v3_fixture();
    let v2::MemberPlan::LegacyV1 { planned } = &mut manifest.members[0] else {
        unreachable!()
    };
    planned.locator = "/fixture/ffmpeg".into();
    let mut root = planned.clone();
    let v2::MemberPlan::SourceV1 { slot, source } = &mut manifest.members[1] else {
        unreachable!()
    };
    slot.protected_paths = vec![root.locator.clone()];
    source.source_association.media_file_id = binding.clone();
    let recorded = |root: &PlannedMember, daemon: &OwnerIdentity, ended| {
        recorded_root(&manifest, root, daemon, ended)
            .map(|(namespace, executable)| (namespace.to_owned(), executable.to_owned()))
    };
    let known = |namespace: &str| Some((namespace.to_owned(), binding.clone()));

    root.recovery = RecoveryMethod::LiveOnly {
        reason: v2::FINITE_NATIVE_LIVE_ONLY_REASON.into(),
    };
    assert_eq!(recorded(&root, &daemon, true), known("7:4026532757"));
    // Another daemon in the same namespace: the process may have survived.
    assert_eq!(recorded(&root, &daemon, false), None);
    let mut unknown = daemon.clone();
    unknown.platform_domain.namespace = None;
    assert_eq!(recorded(&root, &unknown, true), None);
    let mut other = root.clone();
    other.locator = "/fixture/other".into();
    assert_eq!(recorded(&other, &daemon, true), None);

    // Older releases compare the whole reason too.
    for reason in [
        "fixed software VOD root namespace unavailable",
        "original native domain authority is live-only.",
    ] {
        root.recovery = RecoveryMethod::LiveOnly {
            reason: reason.into(),
        };
        assert_eq!(recorded(&root, &daemon, true), None, "{reason}");
    }

    // An uncontained root names its own namespace, whichever way it ended.
    root.recovery = RecoveryMethod::TrustedFixedSoftwareSameBootV1 {
        pid_namespace: "7:1".into(),
        executable_binding: binding.clone(),
    };
    assert_eq!(recorded(&root, &daemon, true), known("7:1"));
    assert_eq!(recorded(&root, &daemon, false), known("7:1"));
}

/// The bindings are those that the constructors of the three jobs write.
#[test]
fn a_finite_job_is_bound_by_its_rendition_key_or_by_its_indexed_command() {
    let (manifest, _, _) = v2::tests::never_acquired_v3_fixture();
    let find = |member: &v2::MemberPlan| match member {
        v2::MemberPlan::ScratchAssetsV3 { plan, .. } => Some(plan.clone()),
        _ => None,
    };
    let mut plan = manifest.members.iter().find_map(find).unwrap();
    let find = |member: &v2::MemberPlan| match member {
        v2::MemberPlan::VodOutputTaskV1 { task, .. } => Some(task.clone()),
        _ => None,
    };
    let mut task = manifest.members.iter().find_map(find).unwrap();
    let digest = "7a".repeat(32);
    let mut bound = |binding: &str, encoded_process, segments, ended| {
        task.source_association.recipe_source_binding = binding.into();
        plan.rendition_id = "key".into();
        plan.outputs.naming = OutputNamingV1::FiniteVodMetadataV2 { encoded_process };
        plan.outputs.first_segment = 0;
        plan.outputs.segment_end_exclusive = segments;
        finite_output_is_bound(&task, &plan, ended)
    };
    for ended in [false, true] {
        assert!(bound("key", true, 40, ended), "an encode");
        assert!(!bound("other", true, 40, ended));
        assert!(!bound(&digest, true, 1, ended), "no indexed copy");
        // A process that may be alive keeps an indexed copy, as before.
        assert_eq!(bound(&digest, false, 1, ended), ended, "an indexed copy");
        assert!(
            !bound(&digest, false, 2, ended),
            "more than its one segment"
        );
        assert!(!bound(&digest.to_uppercase(), false, 1, ended));
        assert!(!bound("other", false, 1, ended));
    }
}

/// The kernel hides the namespace of a child that the daemon may not trace.
/// Such a child still launches.
#[test]
fn only_a_known_other_namespace_refuses_a_launch() {
    let (own, other) = (Some("7:4026532757"), Some("7:4026532758"));
    assert!(!outside_pid_namespace(own, own));
    assert!(outside_pid_namespace(own, other));
    assert!(!outside_pid_namespace(own, None));
    assert!(!outside_pid_namespace(None, other));
    assert!(!outside_pid_namespace(None, None));
}
