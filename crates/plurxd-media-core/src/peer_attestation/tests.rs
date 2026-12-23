use super::*;
use crate::fragment_index_cluster::{attest_copy_source, inspect_copy_source, tests::sampled_file};
use plurx_core::store::{ClusterFragmentIndexStore, SqliteStore};

struct Fixture {
    _dir: tempfile::TempDir,
    file: MediaFile,
    version: String,
    identity: SourceIdentity,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("fixture directory");
    let path = dir.path().join("film.mkv");
    tokio::fs::write(&path, b"every byte of the film")
        .await
        .expect("fixture film");
    let file = sampled_file(path);
    let version = inspect_copy_source(&file).await.expect("object version");
    let identity = full_identity(&version).expect("whole-file identity");
    Fixture {
        _dir: dir,
        file,
        version,
        identity,
    }
}

impl Fixture {
    /// A peer's record of `identity`, with a digest no read would produce, so
    /// a test can tell a reused digest from a computed one.
    fn peer(&self, identity: SourceIdentity) -> FragmentIndexSourceObservation {
        FragmentIndexSourceObservation {
            node_id: "peer".to_owned(),
            file_id: self.file.id,
            object_version: format!("{FULL_COPY_PREFIX}{}", identity.render_s1()),
            source_size: self.file.size,
            source_mtime: self.file.mtime,
            source_sha256: "a".repeat(64),
            observed_at_ms: 1,
        }
    }

    /// The same object as another NFS client sees it.
    fn same_object(&self) -> FragmentIndexSourceObservation {
        self.peer(SourceIdentity {
            dev: self.identity.dev + 1,
            ..self.identity
        })
    }

    fn adopt(
        &self,
        required: Option<&str>,
        peers: &[FragmentIndexSourceObservation],
        on_nfs: bool,
    ) -> Option<FragmentIndexSourceObservation> {
        adopt("us", &self.file, &self.version, required, peers, on_nfs)
    }
}

#[tokio::test]
async fn a_peer_digest_of_the_same_object_replaces_the_whole_file_read() {
    let fixture = fixture().await;
    let memo = fixture
        .adopt(None, &[fixture.same_object()], true)
        .expect("only the client-private device differs");
    let attested = attest_copy_source("us", &fixture.file, Some(&memo), &|_| {
        panic!("an adopted digest must avoid the read")
    })
    .await
    .expect("attest from the adopted digest");
    assert_eq!(attested.observation.node_id, "us");
    assert_eq!(attested.observation.object_version, fixture.version);
    assert_eq!(attested.observation.source_sha256, "a".repeat(64));
}

#[tokio::test]
async fn any_server_supplied_field_that_differs_is_another_object() {
    let fixture = fixture().await;
    let same = SourceIdentity {
        dev: fixture.identity.dev + 1,
        ..fixture.identity
    };
    let mut others = [same; 6];
    others[0].ino += 1;
    others[1].size += 1;
    others[2].mtime += 1;
    others[3].mtime_nsec ^= 1;
    others[4].ctime += 1;
    others[5].ctime_nsec ^= 1;
    for other in others {
        assert_eq!(
            fixture.adopt(None, &[fixture.peer(other)], true),
            None,
            "{other:?}"
        );
    }
    // The same rows do not hide a good one behind them.
    let mut peers: Vec<_> = others.map(|other| fixture.peer(other)).into();
    peers.push(fixture.same_object());
    assert!(fixture.adopt(None, &peers, true).is_some());
}

#[tokio::test]
async fn records_that_do_not_prove_every_byte_are_refused() {
    let fixture = fixture().await;
    let good = fixture.same_object();
    let bare = good
        .object_version
        .strip_prefix(FULL_COPY_PREFIX)
        .expect("prefix")
        .to_owned();
    let refused = [
        FragmentIndexSourceObservation {
            object_version: bare.clone(),
            ..good.clone()
        },
        FragmentIndexSourceObservation {
            object_version: format!("{FULL_COPY_PREFIX}{}", bare.replacen("s1:", "s1:0", 1)),
            ..good.clone()
        },
        FragmentIndexSourceObservation {
            object_version: format!("{FULL_COPY_PREFIX}w1:1:2"),
            ..good.clone()
        },
        FragmentIndexSourceObservation {
            source_sha256: "not a digest".to_owned(),
            ..good.clone()
        },
        FragmentIndexSourceObservation {
            file_id: good.file_id + 1,
            ..good.clone()
        },
        FragmentIndexSourceObservation {
            node_id: "us".to_owned(),
            ..good.clone()
        },
    ];
    for peer in refused {
        let peers = [peer];
        assert_eq!(fixture.adopt(None, &peers, true), None, "{peers:?}");
    }
}

#[tokio::test]
async fn a_local_filesystem_never_adopts() {
    let fixture = fixture().await;
    assert_eq!(fixture.adopt(None, &[fixture.same_object()], false), None);
}

#[tokio::test]
async fn a_build_adopts_only_the_digest_it_was_queued_for() {
    let fixture = fixture().await;
    let wanted = "b".repeat(64);
    assert_eq!(
        fixture.adopt(Some(&wanted), &[fixture.same_object()], true),
        None
    );
    let agreeing = FragmentIndexSourceObservation {
        node_id: "second-peer".to_owned(),
        source_sha256: wanted.clone(),
        ..fixture.same_object()
    };
    let memo = fixture
        .adopt(Some(&wanted), std::slice::from_ref(&agreeing), true)
        .expect("the peer that agrees with the job");
    assert_eq!(memo.source_sha256, wanted);
    // Two digests of one object: one is wrong, and nothing here says which.
    let disagreeing = [fixture.same_object(), agreeing];
    assert_eq!(fixture.adopt(Some(&wanted), &disagreeing, true), None);
    assert_eq!(fixture.adopt(None, &disagreeing, true), None);
}

#[tokio::test]
async fn a_file_that_changes_after_adoption_is_read_in_full() {
    let fixture = fixture().await;
    let memo = fixture
        .adopt(None, &[fixture.same_object()], true)
        .expect("adopted before the change");
    // Same length, new bytes and a new ctime.
    tokio::fs::write(&fixture.file.path, b"EVERY BYTE OF THE FILM")
        .await
        .expect("rewrite film");
    let file = sampled_file(fixture.file.path.clone());
    let read = AtomicU64::new(0);
    let attested = attest_copy_source("us", &file, Some(&memo), &|bytes| {
        read.store(bytes, Ordering::Relaxed);
    })
    .await
    .expect("attest the rewritten film");
    assert_eq!(read.load(Ordering::Relaxed), file.size as u64);
    assert_ne!(attested.observation.source_sha256, memo.source_sha256);
}

#[tokio::test]
async fn this_nodes_own_record_comes_first_and_a_local_test_disk_adopts_nothing() {
    let fixture = fixture().await;
    let store = SqliteStore::open_in_memory().expect("store");
    store
        .record_fragment_index_source(&fixture.same_object())
        .await
        .expect("peer record");
    let adopted = copy_source_memo_on(
        &store,
        "us",
        &fixture.file,
        &fixture.version,
        None,
        |_| true,
    )
    .await
    .expect("lookup")
    .expect("the stored peer record is adopted on NFS");
    assert_eq!(adopted.node_id, "us");
    assert_eq!(adopted.object_version, fixture.version);
    // The fixture is on a local disk, so production would not use it.
    let missing = copy_source_memo(&store, "us", &fixture.file, &fixture.version, None)
        .await
        .expect("lookup");
    assert_eq!(missing, None);
    let own = FragmentIndexSourceObservation {
        node_id: "us".to_owned(),
        source_sha256: "c".repeat(64),
        ..fixture.peer(fixture.identity)
    };
    store
        .record_fragment_index_source(&own)
        .await
        .expect("own record");
    let found = copy_source_memo(&store, "us", &fixture.file, &fixture.version, None)
        .await
        .expect("lookup");
    assert_eq!(found, Some(own));
}
