#[tokio::test]
async fn the_published_identity_reaches_the_plan_and_renames_the_artifact() {
    use plurx_core::transcode::{
        ArtifactQualification, HEALTH_QUALIFIED_ARTIFACT_NAMESPACE, UNQUALIFIED_ARTIFACT_NAMESPACE,
    };

    let (unqualified, mgr, _work, _cache) = plan_under(ArtifactQualification::Unqualified).await;
    assert_eq!(
        unqualified.artifact_namespace(),
        UNQUALIFIED_ARTIFACT_NAMESPACE
    );
    assert!(!unqualified.enforces_receipt());

    let (qualified, other, _work2, _cache2) =
        plan_under(ArtifactQualification::HealthQualified).await;
    assert_eq!(
        qualified.artifact_namespace(),
        HEALTH_QUALIFIED_ARTIFACT_NAMESPACE
    );
    assert!(qualified.enforces_receipt());

    // Two identities, two artifact names: nothing produced under an
    // enforced receipt contract can land on a key an unenforced production
    // could also compute.
    let digest = mgr.digest().expect("cache configured");
    let other_digest = other.digest().expect("cache configured");
    assert_ne!(
        mgr.effective_recipe(&digest, &unqualified, false).hash(),
        other
            .effective_recipe(&other_digest, &qualified, false)
            .hash()
    );
}

#[tokio::test]
async fn the_unqualified_identity_asks_a_generation_for_nothing() {
    use plurx_core::transcode::ArtifactQualification;

    let (plan, _mgr, _work, _cache) = plan_under(ArtifactQualification::Unqualified).await;
    // Every shape, including the ones the qualified identity refuses.
    assert!(generation_permits_reuse(&plan, None));
    assert!(generation_permits_reuse(
        &plan,
        Some(&generation_manifest_with(None))
    ));
    assert!(generation_permits_reuse(
        &plan,
        Some(&generation_manifest_with(Some(health_receipt(
            crate::decoder_health::Qualification::Rejected
        ))))
    ));
}

#[tokio::test]
async fn the_qualified_identity_keeps_only_what_a_written_receipt_permits() {
    use plurx_core::transcode::ArtifactQualification;

    let (plan, _mgr, _work, _cache) = plan_under(ArtifactQualification::HealthQualified).await;

    // No manifest at all. This is the case the paths that publish none —
    // speculative warming, offline preparation — land in, and it has to be
    // a refusal: a receipt this process never wrote down cannot certify
    // the bytes to whatever reads them next.
    assert!(!generation_permits_reuse(&plan, None));

    // A manifest that carries no receipt. Every generation published
    // before receipts existed looks like this, which is exactly why the
    // qualified identity is a separate key space rather than a flag.
    assert!(!generation_permits_reuse(
        &plan,
        Some(&generation_manifest_with(None))
    ));

    for refused in [
        crate::decoder_health::Qualification::Rejected,
        crate::decoder_health::Qualification::Unqualified,
    ] {
        assert!(
            !generation_permits_reuse(
                &plan,
                Some(&generation_manifest_with(Some(health_receipt(refused))))
            ),
            "{refused:?} must not be kept"
        );
    }

    assert!(generation_permits_reuse(
        &plan,
        Some(&generation_manifest_with(Some(health_receipt(
            crate::decoder_health::Qualification::Qualified
        ))))
    ));
}

#[tokio::test]
async fn a_receipt_from_a_version_this_build_does_not_know_is_not_permission() {
    use plurx_core::transcode::ArtifactQualification;

    let (plan, _mgr, _work, _cache) = plan_under(ArtifactQualification::HealthQualified).await;
    let mut future = health_receipt(crate::decoder_health::Qualification::Qualified);
    future.receipt_version = crate::decoder_health::PRODUCER_HEALTH_RECEIPT_VERSION + 1;
    assert!(!generation_permits_reuse(
        &plan,
        Some(&generation_manifest_with(Some(future)))
    ));
}

/// The retention rule, driven through a real production.
///
/// Every other test of it calls the predicate. This one runs the producer:
/// a real ffmpeg makes a real generation, and the qualified identity
/// refuses to keep it — now for the reason that will still be true on a
/// deployed node. The path publishes a manifest, the manifest carries the
/// receipt, and the receipt does not permit reuse, because no diagnostic
/// contract covers this host's build so nothing it printed is evidence.
/// The two things that must be true afterwards are checked: nothing is
/// left claimed, and nothing is left served.
///
/// The claim half is the one worth having. A refusal that quarantined the
/// bytes and left the `complete = 0` row behind would deadlock the recipe:
/// the next request cannot claim it, finds no staging tree to resume, and
/// stands down — while the reaper refuses to collect a claim whose package
/// is still queued.
#[tokio::test]
async fn a_refused_generation_is_neither_kept_nor_left_claimed() {
    super::require_ffmpeg();
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::ArtifactQualification;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let source = media.path().join("Refused.mkv");
    write_real_video(&source, 2);
    let file_id = seed_real_file(&store, &source).await;
    let (mgr, _work, cache) = cached_manager(&store);
    mgr.test_publish_artifact_qualification(ArtifactQualification::HealthQualified);
    let mgr = Arc::new(mgr);
    let file = store.get_file(file_id).await.expect("get").expect("file");

    let hash = producer_recipe_hash_for(&mgr, &file, 240).await;
    assert!(
        mgr.produce(&file, 240, Instant::now() + Duration::from_secs(120))
            .await
            .expect("produce")
            .is_none(),
        "a generation with no written receipt must not be reported as produced"
    );

    assert!(
        store
            .cache_hit(&hash, NODE)
            .await
            .expect("cache lookup")
            .is_none(),
        "a refused generation must not be reusable"
    );
    assert!(
        !cache.path().join(&hash[..2]).join(&hash).exists(),
        "a refused generation must not be left on disk"
    );
    // And the claim is released, so the next request for this recipe can
    // take it rather than standing down against a row nothing will reap.
    assert!(
        mgr.store
            .claim_cache_entry(
                &hash,
                file.id,
                CACHE_RECIPE_VERSION,
                NODE,
                &format!("{}/{hash}", &hash[..2]),
            )
            .await
            .expect("claim after a refusal"),
        "a refused production must not leave its claim behind"
    );

    // The same producer under the identity that asks for nothing keeps its
    // work, so the assertion above is about the receipt contract and not
    // about the fixture failing to encode.
    let (lenient, _work2, lenient_cache) = cached_manager(&store);
    let lenient = Arc::new(lenient);
    let lenient_hash = producer_recipe_hash_for(&lenient, &file, 240).await;
    assert!(
        lenient
            .produce(&file, 240, Instant::now() + Duration::from_secs(120))
            .await
            .expect("produce")
            .is_some(),
        "the unqualified identity keeps what it made"
    );
    assert!(lenient_cache
        .path()
        .join(&lenient_hash[..2])
        .join(&lenient_hash)
        .exists());
}

/// A measured decoder name reaches the plan only under the qualified
/// identity, and it reaches it as the *implementation*, not the family.
///
/// Both halves matter. Naming a decoder changes an artifact's name, so
/// doing it unconditionally would rotate every deployed node's cache for a
/// value nothing there enforces. Not doing it under the qualified identity
/// would be worse: a diagnostic contract is qualified against a named
/// decoder, so a plan that names none can never be matched to one, and an
/// attempt nothing can classify can never be certified — the qualified
/// namespace would be a key space in which nothing is ever qualified.
#[tokio::test]
async fn a_measured_decoder_names_the_plan_only_where_it_is_enforced() {
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::decoder_inventory::MeasuredDecoders;
    use plurx_core::transcode::ArtifactQualification;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file(&store).await;
    let file = store.get_file(file_id).await.expect("get").expect("file");

    // The case the inventory exists for, stated as a fixture: the family
    // is one name and the decoder that runs is another.
    let measured = MeasuredDecoders::from_measured(&[(
        "hevc",
        plurx_core::transcode::DecodeBackend::Software,
        "hevc_special",
    )]);
    let build = |qualification| {
        let (mgr, work, cache) = cached_manager(&store);
        let mgr = mgr
            .with_decoders(vec!["hevc".to_owned()])
            .with_measured_decoders(measured.clone());
        mgr.test_publish_artifact_qualification(qualification);
        (mgr, work, cache)
    };

    let (unqualified, _w1, _c1) = build(ArtifactQualification::Unqualified);
    let (qualified, _w2, _c2) = build(ArtifactQualification::HealthQualified);
    let opts = unqualified.options_for_tone_map(
        Encoder::Software,
        &file,
        720,
        0.0,
        None,
        None,
        None,
        ToneMap::Zscale,
        OutputGrade::Sdr,
    );

    let plain = unqualified
        .resolve_movie_plan(&file, &opts, Encoder::Software)
        .await
        .expect("unqualified plan");
    assert_eq!(
        plain.decode().software_decoder(),
        None,
        "an unqualified plan must name no decoder, so no deployed cache moves"
    );

    let named = qualified
        .resolve_movie_plan(&file, &opts, Encoder::Software)
        .await
        .expect("qualified plan");
    assert_eq!(
        named.decode().software_decoder(),
        Some("hevc_special"),
        "a qualified plan names the decoder that will actually run"
    );

    // And the name is what moved the artifact, not merely the identity
    // the two plans were resolved under: a third plan, qualified with no
    // measurement, names nothing and lands somewhere else again.
    let (unmeasured, _w3, _c3) = {
        let (mgr, work, cache) = cached_manager(&store);
        mgr.test_publish_artifact_qualification(ArtifactQualification::HealthQualified);
        (mgr, work, cache)
    };
    let anonymous = unmeasured
        .resolve_movie_plan(&file, &opts, Encoder::Software)
        .await
        .expect("qualified plan with nothing measured");
    assert_eq!(anonymous.decode().software_decoder(), None);
    assert_ne!(
        anonymous.plan_digest(),
        named.plan_digest(),
        "the measured decoder is what names the artifact, not the identity alone"
    );
    assert_ne!(plain.plan_digest(), named.plan_digest());
}

#[tokio::test]
async fn an_unmeasured_codec_leaves_even_a_qualified_plan_unnamed() {
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::decoder_inventory::MeasuredDecoders;
    use plurx_core::transcode::ArtifactQualification;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file(&store).await;
    let file = store.get_file(file_id).await.expect("get").expect("file");
    let (mgr, _work, _cache) = cached_manager(&store);
    // Measured, but for a different codec than this file's.
    let mgr = mgr.with_measured_decoders(MeasuredDecoders::from_measured(&[(
        "av1",
        plurx_core::transcode::DecodeBackend::Software,
        "libdav1d",
    )]));
    mgr.test_publish_artifact_qualification(ArtifactQualification::HealthQualified);
    let opts = mgr.options_for_tone_map(
        Encoder::Software,
        &file,
        720,
        0.0,
        None,
        None,
        None,
        ToneMap::Zscale,
        OutputGrade::Sdr,
    );
    let plan = mgr
        .resolve_movie_plan(&file, &opts, Encoder::Software)
        .await
        .expect("qualified plan");
    assert_eq!(
        plan.decode().software_decoder(),
        None,
        "an unmeasured codec must stay unnamed rather than fall back to its family"
    );
}

/// A manifest is published off the queue too, once the identity enforces a
/// receipt — and only then.
///
/// Without it, speculative warming and offline preparation settle a
/// perfectly clean receipt and then have the generation refused for having
/// written it nowhere, because the retention rule reads the manifest. With
/// it under the *unqualified* identity, every deployed speculative and
/// offline row would newly gain a digest, and with it shared-cluster
/// fanout, cluster placement offers, integrity scrubbing, and offline
/// segment serving that fails hard where it used to degrade. Four
/// behaviour changes to live rows in exchange for a receipt nothing there
/// reads.
#[tokio::test]
async fn a_manifest_is_written_off_the_queue_only_where_a_receipt_is_enforced() {
    super::require_ffmpeg();
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::ArtifactQualification;

    for (qualification, wants_manifest) in [
        (ArtifactQualification::Unqualified, false),
        (ArtifactQualification::HealthQualified, true),
    ] {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let media = crate::test_tempdir().expect("media");
        let source = media.path().join("Manifested.mkv");
        write_real_video(&source, 2);
        let file_id = seed_real_file(&store, &source).await;
        let (mgr, _work, cache) = cached_manager(&store);
        mgr.test_publish_artifact_qualification(qualification);
        let mgr = Arc::new(mgr);
        let file = store.get_file(file_id).await.expect("get").expect("file");
        let hash = recipe_hash_for(&mgr, &file, 240).await;

        let produced = mgr
            .produce(&file, 240, Instant::now() + Duration::from_secs(120))
            .await
            .expect("produce");

        if wants_manifest {
            // A manifest *was* written, and the counter is the only thing
            // that can say so: the refusal below quarantines the
            // generation, taking the manifest with it, so every on-disk
            // observation afterwards is identical to the one a build
            // without this milestone would leave. Delete
            // `|| plan.enforces_receipt()` from the publication condition
            // and this assertion is what fails.
            assert_eq!(
                mgr.test_manifests_published(),
                1,
                "the qualified identity publishes a manifest off the queue"
            );
            // And it is still refused, for the reason a deployed node will
            // give: no diagnostic contract covers this host's build, so
            // nothing FFmpeg printed is evidence and the receipt does not
            // permit reuse. Which branch of `generation_permits_reuse`
            // refuses has changed — from manifest-absent to
            // receipt-refuses, a branch that off the queue was previously
            // unreachable — and the outcome cannot show that, so the
            // counter above carries the change and this carries the
            // invariant it must not break.
            assert!(produced.is_none(), "an unqualified receipt is not kept");
            assert!(!cache.path().join(&hash[..2]).join(&hash).exists());
        } else {
            assert_eq!(
                mgr.test_manifests_published(),
                0,
                "the unqualified identity publishes none off the queue"
            );
            let produced = produced.expect("the unqualified identity keeps its work");
            let dir = cache
                .path()
                .join(&produced.recipe[..2])
                .join(&produced.recipe);
            assert!(dir.exists(), "the generation is on disk");
            assert!(
                !dir.join(plurx_core::transcode::manifest::MANIFEST_FILE)
                    .exists(),
                "and carries no manifest, so no deployed row gains one"
            );
            let row = store
                .cache_hit(&produced.recipe, NODE)
                .await
                .expect("cache lookup")
                .expect("a completed row");
            assert_eq!(
                row.manifest_digest, None,
                "an unqualified row records no digest, so nothing that keys on one changes"
            );
        }
    }
}

/// A request is not a switch: the node intersects it with what it
/// measured about itself.
///
/// Honouring a request this node cannot serve is not a degraded mode. The
/// identity names a content-addressed key space, so the node would rotate
/// its whole transcode cache to keys whose every generation is then
/// refused — re-encoding each title once per request, forever, while every
/// counter reads healthy. Each of the three prerequisites is checked here
/// on its own, because a refusal an operator cannot act on is the same as
/// no refusal at all.
#[test]
fn a_request_is_enabled_while_coverage_remains_advisory() {
    use plurx_core::transcode::decoder_inventory::MeasuredDecoders;
    use plurx_core::transcode::ArtifactQualification;

    let contract = |input_codec: &str, decoder: &str| crate::decoder_health::DiagnosticContract {
        id: format!("fixture-{input_codec}-{decoder}"),
        host: "workstation".to_owned(),
        ffmpeg_version: "ffmpeg version 9.0.1".to_owned(),
        binary_sha256: "b".repeat(64),
        buildconf_sha256: "c".repeat(64),
        stderr_mode: crate::decoder_health::QUALIFIED_STDERR_MODE.to_owned(),
        input_codec: input_codec.to_owned(),
        decoder: decoder.to_owned(),
        decode_backend: plurx_core::transcode::DecodeBackend::Software
            .name()
            .to_owned(),
        require_context_addresses: true,
        primary_message: "Decoding error:".to_owned(),
        subordinate_message: None,
        attributes_every_failure: false,
        error_detail: "corrupt input packet".to_owned(),
        fixture: "f".to_owned(),
        fixture_sha256: "d".repeat(64),
        scope: "workstation".to_owned(),
        backend_fault_detail: None,
    };
    let build = || crate::decoder_health::MeasuredBuild {
        ffmpeg_version: "ffmpeg version 9.0.1".to_owned(),
        binary_sha256: "b".repeat(64),
        buildconf_sha256: "c".repeat(64),
    };
    let covered =
        crate::decoder_health::DiagnosticPolicy::new(Some(build()), vec![contract("h264", "h264")]);
    let measured = MeasuredDecoders::from_measured(&[
        (
            "h264",
            plurx_core::transcode::DecodeBackend::Software,
            "h264",
        ),
        (
            "hevc",
            plurx_core::transcode::DecodeBackend::Software,
            "hevc",
        ),
    ]);
    let selectable = vec![
        (
            "h264".to_owned(),
            plurx_core::transcode::DecodeBackend::Software,
        ),
        (
            "hevc".to_owned(),
            plurx_core::transcode::DecodeBackend::Software,
        ),
    ];

    // Nobody asked. Every deployed node, and the reason it is a separate
    // refusal rather than an absent one: the surface says so out loud.
    let idle = artifact_qualification_readiness(false, &covered, &measured, &selectable);
    assert_eq!(idle.effective, ArtifactQualification::Unqualified);
    assert_eq!(idle.refusal, Some(QualificationRefusal::NotRequested));
    assert!(
        idle.eligible(),
        "a node that could honour a request reports so before one is made, \
             so an operator can see the answer before paying for it"
    );

    // Asked, and enabled. Only the covered pair is listed: hevc was
    // measured and is not covered, so the surface must call the node
    // partially covered rather than imply every plan is verified.
    let asked = artifact_qualification_readiness(true, &covered, &measured, &selectable);
    assert_eq!(asked.effective, ArtifactQualification::Unqualified);
    assert_eq!(
        asked.refusal,
        Some(QualificationRefusal::IncompleteCoverage)
    );
    assert_eq!(
        asked.covered_decoders,
        vec![(
            "h264".to_owned(),
            plurx_core::transcode::DecodeBackend::Software,
            "h264".to_owned(),
        )]
    );
    assert_eq!(asked.measured_decoders.len(), 2);

    // No build measured: nothing this node prints can be matched to a
    // contract, so nothing it prints is evidence.
    let unmeasured =
        crate::decoder_health::DiagnosticPolicy::new(None, vec![contract("h264", "h264")]);
    let readiness = artifact_qualification_readiness(true, &unmeasured, &measured, &selectable);
    assert_eq!(
        readiness.effective,
        ArtifactQualification::Unqualified,
        "the legacy whole-node projection stays conservative without disabling the request"
    );
    assert_eq!(
        readiness.refusal,
        Some(QualificationRefusal::BuildUnmeasured)
    );
    assert!(
        !readiness.eligible() && readiness.covered_decoders.is_empty(),
        "coverage is about a build, so a node that identified none has none"
    );

    // No decoder named. A contract is qualified against a *named* decoder,
    // so a plan that names none can never be matched to one.
    let readiness =
        artifact_qualification_readiness(true, &covered, &MeasuredDecoders::default(), &selectable);
    assert_eq!(readiness.effective, ArtifactQualification::Unqualified);
    assert_eq!(
        readiness.refusal,
        Some(QualificationRefusal::NoDecoderMeasured)
    );

    // Build measured, decoders named, and no contract covers it. This is
    // the fleet's state today and the only refusal that takes real work to
    // leave: it needs a capture from this build.
    let uncovered = crate::decoder_health::DiagnosticPolicy::new(Some(build()), Vec::new());
    let readiness = artifact_qualification_readiness(true, &uncovered, &measured, &selectable);
    assert_eq!(readiness.effective, ArtifactQualification::Unqualified);
    assert_eq!(
        readiness.refusal,
        Some(QualificationRefusal::NoContractCoversThisBuild)
    );
    assert!(!readiness.eligible());
    assert_eq!(
        readiness.measured_decoders.len(),
        2,
        "what it did measure is still reported; a refusal that hides the \
             evidence leaves an operator with nothing to fix"
    );

    // A contract for a decoder this build does not select covers nothing.
    // The measurement is what the plan will name, so a contract qualified
    // against `libdav1d` says nothing about a node whose probe named
    // `av1` — and the family name is exactly the substitution M3d exists
    // to refuse.
    let wrong_decoder = crate::decoder_health::DiagnosticPolicy::new(
        Some(build()),
        vec![contract("av1", "libdav1d")],
    );
    let readiness = artifact_qualification_readiness(
        true,
        &wrong_decoder,
        &MeasuredDecoders::from_measured(&[(
            "av1",
            plurx_core::transcode::DecodeBackend::Software,
            "av1",
        )]),
        &[(
            "av1".to_owned(),
            plurx_core::transcode::DecodeBackend::Software,
        )],
    );
    assert_eq!(
        readiness.refusal,
        Some(QualificationRefusal::NoContractCoversThisBuild)
    );
}

#[test]
fn readiness_matches_each_measurement_on_its_own_backend() {
    use plurx_core::transcode::decoder_inventory::MeasuredDecoders;
    use plurx_core::transcode::DecodeBackend;

    let contract = decode_contract_fixture(DecodeBackend::VideoToolbox);
    let policy = crate::decoder_health::DiagnosticPolicy::new(
        Some(crate::decoder_health::MeasuredBuild {
            ffmpeg_version: contract.ffmpeg_version.clone(),
            binary_sha256: contract.binary_sha256.clone(),
            buildconf_sha256: contract.buildconf_sha256.clone(),
        }),
        vec![contract],
    );
    let measured = MeasuredDecoders::from_measured(&[
        ("h264", DecodeBackend::Software, "h264"),
        ("h264", DecodeBackend::VideoToolbox, "h264"),
    ]);

    let readiness = artifact_qualification_readiness(
        true,
        &policy,
        &measured,
        &[
            ("h264".to_owned(), DecodeBackend::Software),
            ("h264".to_owned(), DecodeBackend::VideoToolbox),
        ],
    );
    assert_eq!(
        readiness.covered_decoders,
        vec![(
            "h264".to_owned(),
            DecodeBackend::VideoToolbox,
            "h264".to_owned(),
        )],
        "the identical software decoder name does not inherit the hardware contract"
    );
    assert_eq!(readiness.measured_decoders.len(), 2);
    assert_eq!(
        readiness.refusal,
        Some(QualificationRefusal::IncompleteCoverage)
    );
}

#[tokio::test]
async fn an_enabled_partial_policy_qualifies_only_its_exact_decode_path() {
    use plurx_core::store::keys::DECODER_HEALTH_QUALIFIED_ARTIFACTS;
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::decoder_inventory::MeasuredDecoders;
    use plurx_core::transcode::DecodeBackend;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file(&store).await;
    let file = store.get_file(file_id).await.expect("get").expect("file");
    let mut contract = decode_contract_fixture(DecodeBackend::VideoToolbox);
    contract.input_codec = "hevc".to_owned();
    contract.decoder = "hevc".to_owned();
    let policy = crate::decoder_health::DiagnosticPolicy::new(
        Some(crate::decoder_health::MeasuredBuild {
            ffmpeg_version: contract.ffmpeg_version.clone(),
            binary_sha256: contract.binary_sha256.clone(),
            buildconf_sha256: contract.buildconf_sha256.clone(),
        }),
        vec![contract],
    );
    let measured = MeasuredDecoders::from_measured(&[
        ("hevc", DecodeBackend::Software, "hevc"),
        ("hevc", DecodeBackend::VideoToolbox, "hevc"),
    ]);
    let (mgr, _work, _cache) = cached_manager(&store);
    let mgr = mgr
        .with_measured_decoders(measured)
        .with_diagnostic_policy(Arc::new(policy));
    store
        .put_setting(DECODER_HEALTH_QUALIFIED_ARTIFACTS, "1")
        .await
        .expect("enable requested policy");
    let published = mgr.publish_artifact_qualification().await;
    assert_eq!(
        published.refusal,
        Some(QualificationRefusal::IncompleteCoverage),
        "hardware-only coverage is visible as unsafe for automatic recovery"
    );

    let hardware_options = mgr.options_for_tone_map(
        Encoder::Software,
        &file,
        720,
        0.0,
        None,
        None,
        None,
        ToneMap::Zscale,
        OutputGrade::Sdr,
    );
    let hardware = mgr
        .resolve_movie_plan(&file, &hardware_options, Encoder::VideoToolbox)
        .await
        .expect("hardware plan");
    assert_eq!(hardware.decode().backend(), DecodeBackend::VideoToolbox);
    assert!(hardware.enforces_receipt());

    let software_options = mgr.options_for_tone_map(
        Encoder::Software,
        &file,
        720,
        0.0,
        None,
        None,
        None,
        ToneMap::Zscale,
        OutputGrade::Sdr,
    );
    let software = mgr
        .resolve_movie_plan(&file, &software_options, Encoder::Software)
        .await
        .expect("software plan");
    assert_eq!(software.decode().backend(), DecodeBackend::Software);
    assert!(
            !software.enforces_receipt(),
            "one hardware contract must not rotate an uncovered software path into a namespace it cannot certify"
        );
}

/// A successful probe is evidence about that path, not evidence that an
/// advertised path which failed to produce a probe no longer exists.
#[tokio::test]
async fn legacy_whole_node_state_includes_plan_capable_unmeasured_codecs() {
    use plurx_core::domain::{ItemKind, NewItem, ProbeResult};
    use plurx_core::store::keys::DECODER_HEALTH_QUALIFIED_ARTIFACTS;
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::decoder_inventory::MeasuredDecoders;
    use plurx_core::transcode::{ArtifactQualification, DecodeBackend};

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let h264_id = seed_file_with_probe_at(
        &store,
        "/media/H264.mkv",
        ProbeResult {
            duration_ms: Some(60_000),
            container: Some("mkv".into()),
            video_codec: Some("h264".into()),
            width: Some(1920),
            height: Some(1080),
            ..Default::default()
        },
    )
    .await;
    let library_id = store
        .list_libraries()
        .await
        .expect("libraries")
        .into_iter()
        .next()
        .expect("seed library")
        .id;
    let hevc_item = store
        .insert_item(&NewItem {
            library_id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "HEVC".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("hevc item");
    let hevc_id = store
        .upsert_file(
            hevc_item,
            "/media/HEVC.mkv",
            1,
            1,
            &ProbeResult {
                duration_ms: Some(60_000),
                container: Some("mkv".into()),
                video_codec: Some("hevc".into()),
                width: Some(3840),
                height: Some(2160),
                ..Default::default()
            },
        )
        .await
        .expect("hevc file");
    let h264 = store.get_file(h264_id).await.expect("get").expect("h264");
    let hevc = store.get_file(hevc_id).await.expect("get").expect("hevc");
    let contract = decode_contract_fixture(DecodeBackend::Software);
    let policy = crate::decoder_health::DiagnosticPolicy::new(
        Some(crate::decoder_health::MeasuredBuild {
            ffmpeg_version: contract.ffmpeg_version.clone(),
            binary_sha256: contract.binary_sha256.clone(),
            buildconf_sha256: contract.buildconf_sha256.clone(),
        }),
        vec![contract],
    );
    let (mgr, _work, _cache) = cached_manager(&store);
    let mgr = mgr
        .with_decoders(vec!["h264".to_owned(), "hevc".to_owned()])
        .with_measured_decoders(MeasuredDecoders::from_measured(&[(
            "h264",
            DecodeBackend::Software,
            "h264",
        )]))
        .with_diagnostic_policy(Arc::new(policy));
    store
        .put_setting(DECODER_HEALTH_QUALIFIED_ARTIFACTS, "1")
        .await
        .expect("enable request");
    let published = mgr.publish_artifact_qualification().await;
    assert!(published.requested, "prerequisites do not gate the setting");
    assert_eq!(
        published.refusal,
        Some(QualificationRefusal::IncompleteCoverage)
    );
    assert_eq!(
        published.effective,
        ArtifactQualification::Unqualified,
        "legacy whole-node state cannot ignore the advertised unmeasured codec"
    );
    let explanation = published
        .refusal
        .expect("selectable HEVC is not measured")
        .explanation();
    assert!(
        explanation.contains("selectable decode paths"),
        "the guidance must name the completeness denominator: {explanation}"
    );
    assert!(
            explanation.contains("missing measurements or contracts"),
            "the guidance must distinguish an unmeasured selectable path from a missing contract: {explanation}"
        );
    assert!(
        !explanation.contains("Only some measured decode paths"),
        "every measured path in this case is covered: {explanation}"
    );

    let options = |file: &plurx_core::domain::MediaFile| {
        mgr.options_for_tone_map(
            Encoder::Software,
            file,
            720,
            0.0,
            None,
            None,
            None,
            ToneMap::Zscale,
            OutputGrade::Sdr,
        )
    };
    let h264_plan = mgr
        .resolve_movie_plan(&h264, &options(&h264), Encoder::Software)
        .await
        .expect("h264 plan");
    let hevc_plan = mgr
        .resolve_movie_plan(&hevc, &options(&hevc), Encoder::Software)
        .await
        .expect("hevc plan");
    assert!(
        h264_plan.enforces_receipt(),
        "the covered exact path still qualifies"
    );
    assert!(
        !hevc_plan.enforces_receipt(),
        "the plan-capable but unmeasured codec keeps its stable identity"
    );
}

/// The publisher writes the requested policy, and a covered path's
/// identity moves its cache key.
///
/// The free-function test above proves the rule. This proves the two
/// things only the manager can: that the published value is what planning
/// actually reads, and that it is part of the recipe hash. Without the
/// second, every claim in this milestone about renaming a node's cache is
/// an assertion about code nobody ran.
#[tokio::test]
async fn the_published_identity_is_the_request_this_node_can_honour_and_moves_its_cache_keys() {
    use plurx_core::store::keys::DECODER_HEALTH_QUALIFIED_ARTIFACTS;
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::decoder_inventory::MeasuredDecoders;
    use plurx_core::transcode::ArtifactQualification;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file(&store).await;
    let (mgr, _work, _cache) = cached_manager(&store);
    // A contract covering exactly what this manager measured, on the build
    // it was told it is running. Nothing else can produce a qualified
    // node, which is why the policy is handed to the manager rather than
    // reached for.
    let contract = crate::decoder_health::DiagnosticContract {
        id: "fixture-hevc".to_owned(),
        host: "workstation".to_owned(),
        ffmpeg_version: "ffmpeg version 9.0.1".to_owned(),
        binary_sha256: "b".repeat(64),
        buildconf_sha256: "c".repeat(64),
        stderr_mode: crate::decoder_health::QUALIFIED_STDERR_MODE.to_owned(),
        input_codec: "hevc".to_owned(),
        decoder: "hevc".to_owned(),
        decode_backend: plurx_core::transcode::DecodeBackend::Software
            .name()
            .to_owned(),
        require_context_addresses: true,
        primary_message: "Decoding error:".to_owned(),
        subordinate_message: None,
        attributes_every_failure: false,
        error_detail: "corrupt input packet".to_owned(),
        fixture: "f".to_owned(),
        fixture_sha256: "d".repeat(64),
        scope: "workstation".to_owned(),
        backend_fault_detail: None,
    };
    let mgr = mgr
        .with_decoders(vec!["hevc".to_owned()])
        .with_measured_decoders(MeasuredDecoders::from_measured(&[(
            "hevc",
            plurx_core::transcode::DecodeBackend::Software,
            "hevc",
        )]))
        .with_diagnostic_policy(Arc::new(crate::decoder_health::DiagnosticPolicy::new(
            Some(crate::decoder_health::MeasuredBuild {
                ffmpeg_version: "ffmpeg version 9.0.1".to_owned(),
                binary_sha256: "b".repeat(64),
                buildconf_sha256: "c".repeat(64),
            }),
            vec![contract],
        )));
    let file = store.get_file(file_id).await.expect("get").expect("file");

    // Nothing asked, so nothing moves — and the published answer says so
    // rather than being an absence.
    let published = mgr.publish_artifact_qualification().await;
    assert_eq!(published.effective, ArtifactQualification::Unqualified);
    assert_eq!(published.refusal, Some(QualificationRefusal::NotRequested));
    assert!(published.eligible(), "this node could honour a request");
    assert_eq!(
        mgr.artifact_qualification(),
        ArtifactQualification::Unqualified,
        "planning reads the published value"
    );
    let unqualified_hash = recipe_hash_for(&mgr, &file, 1080).await;

    // Asked, and honoured.
    store
        .put_setting(DECODER_HEALTH_QUALIFIED_ARTIFACTS, "1")
        .await
        .expect("request");
    let published = mgr.publish_artifact_qualification().await;
    assert_eq!(published.effective, ArtifactQualification::HealthQualified);
    assert_eq!(published.refusal, None);
    assert!(published.requested);
    assert_eq!(
        mgr.artifact_qualification(),
        ArtifactQualification::HealthQualified
    );
    assert_eq!(
        mgr.published_artifact_qualification(),
        published,
        "the surface reports what was published, not a recomputation"
    );
    let qualified_hash = recipe_hash_for(&mgr, &file, 1080).await;
    assert_ne!(
        unqualified_hash, qualified_hash,
        "the identity is part of the cache key: turning this on renames \
             every transcode the node caches, which is the cost the settings \
             card states and the reason this is not applied to a live node"
    );

    // And back. The rename is paid a second time, which is worth knowing
    // before turning it off as casually as it was turned on.
    store
        .put_setting(DECODER_HEALTH_QUALIFIED_ARTIFACTS, "0")
        .await
        .expect("withdraw");
    let published = mgr.publish_artifact_qualification().await;
    assert_eq!(published.effective, ArtifactQualification::Unqualified);
    assert_eq!(published.refusal, Some(QualificationRefusal::NotRequested));
    assert_eq!(
        recipe_hash_for(&mgr, &file, 1080).await,
        unqualified_hash,
        "withdrawing the request returns the node to its own earlier keys"
    );
}

/// Two contracts covering one build is a different problem from none, and
/// the fix for one makes the other worse.
///
/// `contract_for` refuses ambiguity by returning no contract at all, so
/// without this it reads downstream as "capture one" to an operator who
/// has captured two.
#[test]
fn ambiguous_coverage_is_not_reported_as_missing_coverage() {
    use plurx_core::transcode::decoder_inventory::MeasuredDecoders;

    let contract = |id: &str, codec: &str| crate::decoder_health::DiagnosticContract {
        id: id.to_owned(),
        host: "workstation".to_owned(),
        ffmpeg_version: "ffmpeg version 9.0.1".to_owned(),
        binary_sha256: "b".repeat(64),
        buildconf_sha256: "c".repeat(64),
        stderr_mode: crate::decoder_health::QUALIFIED_STDERR_MODE.to_owned(),
        input_codec: codec.to_owned(),
        decoder: codec.to_owned(),
        decode_backend: plurx_core::transcode::DecodeBackend::Software
            .name()
            .to_owned(),
        require_context_addresses: true,
        primary_message: "Decoding error:".to_owned(),
        subordinate_message: None,
        attributes_every_failure: false,
        error_detail: "corrupt input packet".to_owned(),
        fixture: "f".to_owned(),
        fixture_sha256: "d".repeat(64),
        scope: "workstation".to_owned(),
        backend_fault_detail: None,
    };
    let policy = crate::decoder_health::DiagnosticPolicy::new(
        Some(crate::decoder_health::MeasuredBuild {
            ffmpeg_version: "ffmpeg version 9.0.1".to_owned(),
            binary_sha256: "b".repeat(64),
            buildconf_sha256: "c".repeat(64),
        }),
        vec![
            contract("unique", "h264"),
            contract("first", "hevc"),
            contract("second", "hevc"),
        ],
    );
    let readiness = artifact_qualification_readiness(
        true,
        &policy,
        &MeasuredDecoders::from_measured(&[
            (
                "h264",
                plurx_core::transcode::DecodeBackend::Software,
                "h264",
            ),
            (
                "hevc",
                plurx_core::transcode::DecodeBackend::Software,
                "hevc",
            ),
        ]),
        &[
            (
                "h264".to_owned(),
                plurx_core::transcode::DecodeBackend::Software,
            ),
            (
                "hevc".to_owned(),
                plurx_core::transcode::DecodeBackend::Software,
            ),
        ],
    );
    assert_eq!(
        readiness.refusal,
        Some(QualificationRefusal::AmbiguousContract)
    );
    assert_eq!(readiness.covered_decoders.len(), 1);
    assert_eq!(
        readiness.covered_decoders[0].0, "h264",
        "the unique path remains visible while the mixed ambiguous path is called out"
    );
    assert!(
        readiness.eligible(),
        "the unique path remains usable; ambiguity on another path remains an advisory"
    );
    assert!(
        readiness
            .refusal
            .expect("refusal")
            .explanation()
            .contains("Remove the duplicate"),
        "the instruction must not be the one that makes it worse"
    );
}

/// Every refusal has a distinct name and a sentence someone can act on.
///
/// A control whose only feedback is "still off" tells the person who
/// turned it on nothing, and this one is off by default on every node.
#[test]
fn every_qualification_refusal_says_what_to_do_about_it() {
    let all = [
        QualificationRefusal::NotRequested,
        QualificationRefusal::BuildUnmeasured,
        QualificationRefusal::NoDecoderMeasured,
        QualificationRefusal::NoContractCoversThisBuild,
        QualificationRefusal::IncompleteCoverage,
        QualificationRefusal::AmbiguousContract,
        QualificationRefusal::SettingUnreadable,
    ];
    let names = all.map(QualificationRefusal::name);
    let mut unique = names.to_vec();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), all.len(), "each refusal is distinguishable");
    for refusal in all {
        let explanation = refusal.explanation();
        assert!(explanation.ends_with('.'), "{}", refusal.name());
        assert!(
            explanation.len() > 24,
            "{} explains nothing",
            refusal.name()
        );
        assert!(
            !refusal.name().contains(' ') && refusal.name() == refusal.name().to_lowercase(),
            "a machine-readable name"
        );
    }
}

#[test]
fn a_japanese_dub_does_not_change_session_audio_or_burn_subtitles() {
    fn movie(codec: &str) -> plurx_core::domain::MediaFile {
        plurx_core::domain::MediaFile {
            audio_equivalence: Vec::new(),
            downloaded_subtitles: Vec::new(),
            id: 4_242,
            item_id: 1,
            path: "/media/Multilingual Remux.mkv".into(),
            size: 1,
            mtime: 1,
            duration_ms: Some(1_440_000),
            container: Some("mkv".into()),
            video_codec: Some("hevc".into()),
            video_codec_tag: None,
            field_order: None,
            video_profile: None,
            width: Some(1920),
            height: Some(1080),
            bit_depth: Some(10),
            hdr: Some("dolby_vision".into()),
            hdr_format: Some("Dolby Vision".into()),
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            hdr10plus_authored: None,
            bitrate: Some(8_000_000),
            audio_streams: vec![
                plurx_core::domain::AudioStream {
                    index: 0,
                    codec: "aac".into(),
                    channels: Some(2),
                    language: Some("eng".into()),
                    default: true,
                    ..Default::default()
                },
                plurx_core::domain::AudioStream {
                    index: 1,
                    codec: "aac".into(),
                    channels: Some(2),
                    language: Some("jpn".into()),
                    ..Default::default()
                },
            ],
            subtitle_streams: vec![plurx_core::domain::SubtitleStream {
                index: 0,
                codec: codec.into(),
                language: Some("eng".into()),
                default: true,
                ..Default::default()
            }],
            scanned_at: 0,
            audio_offset_ms: 0,
            probed: true,
            dolby_vision: Default::default(),
        }
    }
    let prefs = plurx_core::tracks::LangPrefs::default();

    let file = movie("ass");
    let select = |audio, subtitle, prefs: &plurx_core::tracks::LangPrefs, hdr| {
        TranscodeManager::select_tracks_with_prefs(&file, audio, subtitle, prefs, hdr)
    };
    let automatic = select(None, None, &prefs, false);
    assert_eq!(automatic.audio_index, Some(0));
    assert!(automatic.subtitle_burn.is_none());

    let japanese = plurx_core::tracks::LangPrefs {
        audio_lang: "jpn".into(),
        ..prefs.clone()
    };
    let audio_and_subtitles = select(None, None, &japanese, false);
    assert_eq!(audio_and_subtitles.audio_index, Some(1));
    assert_eq!(
        audio_and_subtitles.subtitle_burn.map(|burn| burn.subtitle_index),
        Some(0)
    );
    assert!(select(None, None, &japanese, true).subtitle_burn.is_none());
    assert!(select(Some(1), None, &japanese, false).subtitle_burn.is_none());

    assert!(select(None, Some(-1), &japanese, false).subtitle_burn.is_none());
    let subtitles_off = plurx_core::tracks::LangPrefs {
        sub_mode: plurx_core::tracks::SubMode::Off,
        ..japanese
    };
    assert!(select(None, None, &subtitles_off, false).subtitle_burn.is_none());

    let explicit = select(Some(1), Some(0), &prefs, true);
    assert_eq!(explicit.audio_index, Some(1));
    assert_eq!(explicit.subtitle_burn.map(|burn| burn.subtitle_index), Some(0));
}

/// The generation id off the queue is stable across the resume passes of
/// one production.
///
/// It is the digest checkpoint's key. A value that changed per pass would
/// throw away the checkpoint every time and rehash the whole film, which
/// on a long title is the difference between finishing and never
/// finishing.
#[test]
fn the_generation_identity_is_the_final_directory_and_survives_a_fence() {
    // The three shapes `produce_normalized` builds, spelled the way it
    // spells them, so a change to that formatting fails here.
    let hash = "a".repeat(64);
    let unfenced = format!("{}/{hash}", &hash[..2]);
    let publication_fenced = format!("{}/{hash}-f7", &hash[..2]);
    let queue_owned = format!("{}/{hash}-j3-f9", &hash[..2]);
    assert_eq!(identity_for(&unfenced).expect("identity"), hash);
    assert_eq!(
        identity_for(&publication_fenced).expect("identity"),
        format!("{hash}-f7"),
        "a publication fence renames the staging tree with it, so the \
             checkpoint a fence bump orphans is one this pass cannot see"
    );
    assert_eq!(
        identity_for(&queue_owned).expect("identity"),
        format!("{hash}-j3-f9")
    );
    // Every shape is one `publish_controlled_directory` will accept.
    // Deriving a name it rejects would fail the production as a retryable
    // error, so the title would retry on a backoff forever and be reported
    // as an encoder fault.
    for relative in [&unfenced, &publication_fenced, &queue_owned] {
        assert!(plurx_core::transcode::manifest::is_safe_generation_id(
            identity_for(relative).expect("identity")
        ));
    }
    assert!(identity_for("").is_err(), "no shard prefix");
    assert!(identity_for("abcdef").is_err(), "no shard prefix");
    assert!(identity_for("ab/").is_err(), "no identity");
    assert!(identity_for("/abcdef").is_err(), "no shard");
    assert!(
        identity_for("ab/what a name").is_err(),
        "a name publication would reject is rejected where it is derived"
    );
    assert!(
        identity_for(&format!("ab/{}", "z".repeat(257))).is_err(),
        "and so is one publication would reject for length"
    );
}

// S-14 M8: the position of every awaited Session hook point. Each test
// holds a point and checks that the step before it has happened and the
// step after it has not, or that a path refused by the step before it
// never reaches the point; the plan's execution log records the mutation
// that moves each point to either side of its step and the test it fails.

/// The path-owner point sits between the replacement-marker check and the
/// attempt sample: a reader that sees the marker answers without reaching
/// it, and a reader held there samples the attempts a successor installs
/// while it waits.
#[tokio::test]
async fn path_owner_sample_point_follows_the_marker_check_and_precedes_the_sample() {
    let dir = crate::test_tempdir().expect("tempdir");
    seeded_session_dir(dir.path(), 2, 2.0).await;
    let session = Arc::new(test_session(dir.path().to_path_buf()));

    let point = session
        .test_hooks()
        .path_owner_sample
        .arm("path_owner_sample");
    session.replacing_child.store(true, Release);
    assert_eq!(
        tokio::time::timeout(
            Duration::from_secs(2),
            session.coherent_path_producer_attempt()
        )
        .await
        .expect("a reader that sees the marker answers without waiting"),
        None
    );
    assert!(
        !point.was_reached(),
        "the marker check comes before the point"
    );
    session.replacing_child.store(false, Release);

    let point = session
        .test_hooks()
        .path_owner_sample
        .arm("path_owner_sample");
    let reader = tokio::spawn({
        let session = Arc::clone(&session);
        async move { session.coherent_path_producer_attempt().await }
    });
    let held = point.reached().await;
    let successor = session
        .control
        .begin_producer_attempt()
        .await
        .expect("successor attempt");
    session.reset_compatibility_delivery(successor).await;
    held.release();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), reader)
            .await
            .expect("the reader answers")
            .expect("reader task"),
        Some(successor),
        "the attempts are sampled after the point"
    );
}

/// Compatibility publication's point sits between its first deadline
/// check and the store: an expired publication answers without reaching
/// it, and one held there has not published yet.
#[tokio::test]
async fn playlist_publication_point_follows_the_deadline_check_and_precedes_the_store() {
    let dir = crate::test_tempdir().expect("tempdir");
    seeded_session_dir(dir.path(), 2, 2.0).await;
    let session = Arc::new(test_session(dir.path().to_path_buf()));
    let attempt = session.compatibility_producer_attempt();

    let point = session
        .test_hooks()
        .playlist_publication
        .arm("playlist_publication");
    assert!(
        !tokio::time::timeout(
            Duration::from_secs(2),
            session.publish_compatibility_playlist(attempt, std::time::Instant::now()),
        )
        .await
        .expect("an expired publication answers without waiting"),
        "an expired publication does not publish"
    );
    assert!(
        !point.was_reached(),
        "the deadline check comes before the point"
    );

    let point = session
        .test_hooks()
        .playlist_publication
        .arm("playlist_publication");
    let publish = tokio::spawn({
        let session = Arc::clone(&session);
        async move {
            session
                .publish_compatibility_playlist(
                    attempt,
                    std::time::Instant::now() + Duration::from_secs(30),
                )
                .await
        }
    });
    let held = point.reached().await;
    assert_eq!(
        session.compatibility_playlist_published(attempt),
        Some(false),
        "the store comes after the point"
    );
    held.release();
    assert!(tokio::time::timeout(Duration::from_secs(5), publish)
        .await
        .expect("the publication answers")
        .expect("publication task"));
    assert_eq!(
        session.compatibility_playlist_published(attempt),
        Some(true)
    );
}

/// A playlist response's point sits between the first-playlist gate and
/// the actor observation: a playlist below the start cushion waits without
/// reaching it, and a response held there has not reported the playlist
/// to the actor.
#[tokio::test]
async fn playlist_response_point_follows_the_first_playlist_gate_and_precedes_the_observation() {
    use plurx_core::store::SqliteStore;

    let dir = crate::test_tempdir().expect("tempdir");
    let manager_dir = crate::test_tempdir().expect("manager tempdir");
    // One segment is below the first-playlist gate.
    seeded_session_dir(dir.path(), 1, 4.0).await;
    let session = Arc::new(test_session(dir.path().to_path_buf()));
    session.publication_worker_started.store(true, Release);
    install_seeded_served_playlist_snapshot(&session, 0).await;
    let point = session
        .test_hooks()
        .playlist_publication
        .arm("playlist_publication");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let mgr = Arc::new(TranscodeManager::new(
        store,
        manager_dir.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    mgr.playlist_wait_override_ms.store(5_000, Relaxed);
    mgr.sessions
        .lock()
        .await
        .insert("gate-order".into(), Arc::clone(&session));

    let playlist = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move { mgr.playlist("gate-order").await }
    });
    tokio::time::sleep(PLAYLIST_WAIT_POLL * 2).await;
    assert!(
        !playlist.is_finished(),
        "a playlist below the cushion waits"
    );
    assert!(
        !point.was_reached(),
        "the first-playlist gate comes before the point"
    );

    seeded_session_dir(dir.path(), 12, 4.0).await;
    install_seeded_served_playlist_snapshot(&session, 0).await;
    let held = point.reached().await;
    assert!(
        !session
            .control
            .snapshot()
            .await
            .expect("rolling actor")
            .delivery
            .playlist_ready,
        "the actor observes the playlist after the point"
    );
    held.release();
    let bytes = tokio::time::timeout(Duration::from_secs(5), playlist)
        .await
        .expect("the playlist answers")
        .expect("playlist task")
        .expect("playlist");
    assert!(String::from_utf8(bytes)
        .expect("playlist text")
        .contains("seg00011.ts"));
    assert!(
        session
            .control
            .snapshot()
            .await
            .expect("rolling actor")
            .delivery
            .playlist_ready
    );
}

/// Install a stand-in producer through the prepublication install path,
/// the pipe variant when `pipe` is set.
async fn install_stand_in_producer(
    session: &Session,
    producer_attempt: u64,
    pipe: bool,
) -> Result<(), String> {
    if pipe {
        session
            .spawn_and_install_prepublication_pipe_child(producer_attempt, |_| {
                let mut child = tokio::process::Command::new("sleep")
                    .arg("60")
                    .stdout(std::process::Stdio::piped())
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|error| error.to_string())?;
                let stdout = child.stdout.take().expect("piped stdout");
                Ok((ObservedFfmpeg::for_test(child), stdout))
            })
            .await
            .map(drop)
    } else {
        session
            .spawn_and_install_prepublication_child(producer_attempt, |_| {
                Ok(ObservedFfmpeg::for_test(long_running_child()))
            })
            .await
    }
}

/// Every producer install path's point sits between the actor's install
/// authorization and the final install fence: a retired session's install
/// is refused without reaching it, and retirement while an install is
/// held there is refused by the fence.
#[tokio::test]
async fn producer_install_points_follow_authorization_and_precede_the_final_fence() {
    let dir = crate::test_tempdir().expect("dir");
    for pipe in [false, true] {
        let session = watchdog_session(dir.path(), None, false);
        let (mut replacement, attempt) = session
            .kill_child_for_replacement()
            .await
            .expect("admit a producer attempt");
        session.control.end().await.expect("end verdict");
        let point = session
            .test_hooks()
            .producer_install
            .arm("producer_install");
        assert!(
            tokio::time::timeout(
                Duration::from_secs(5),
                install_stand_in_producer(&session, attempt, pipe),
            )
            .await
            .expect("a refused authorization answers without waiting")
            .is_err(),
            "a retired session's install is refused (pipe: {pipe})"
        );
        assert!(
            !point.was_reached(),
            "authorization comes before the point (pipe: {pipe})"
        );
        replacement.settle_terminal_rejection();

        let session = watchdog_session(dir.path(), None, false);
        let (mut replacement, attempt) = session
            .kill_child_for_replacement()
            .await
            .expect("admit a producer attempt");
        let point = session
            .test_hooks()
            .producer_install
            .arm("producer_install");
        let install = install_stand_in_producer(&session, attempt, pipe);
        let retire = async {
            let held = point.reached().await;
            session.control.end().await.expect("end verdict");
            held.release();
        };
        let (result, ()) = tokio::join!(install, retire);
        assert!(
            result.is_err(),
            "the final fence comes after the point (pipe: {pipe})"
        );
        replacement.settle_terminal_rejection();
    }

    let session = watchdog_session(dir.path(), Some(long_running_child()), false);
    let (mut replacement, attempt) = session
        .kill_child_for_replacement()
        .await
        .expect("admit a replacement");
    session.control.end().await.expect("end verdict");
    let point = session
        .test_hooks()
        .producer_install
        .arm("producer_install");
    assert!(
        tokio::time::timeout(
            Duration::from_secs(5),
            session.install_replacement_child(attempt, long_running_child()),
        )
        .await
        .expect("a refused authorization answers without waiting")
        .is_err(),
        "a retired session's replacement install is refused"
    );
    assert!(
        !point.was_reached(),
        "authorization comes before the replacement install's point"
    );
    replacement.settle_terminal_rejection();
}

/// A refresh's point follows its playlist read: a playlist rewritten while
/// the refresh is held there is not what it merges.
#[tokio::test]
async fn refresh_point_follows_the_playlist_read() {
    let dir = crate::test_tempdir().expect("tempdir");
    seeded_session_dir(dir.path(), 2, 2.0).await;
    let session = Arc::new(test_session(dir.path().to_path_buf()));
    let point = session
        .test_hooks()
        .refresh_after_read
        .arm("refresh_after_read");
    let refresh = tokio::spawn({
        let session = Arc::clone(&session);
        async move { session.refresh_segments().await }
    });
    let held = point.reached().await;
    seeded_session_dir(dir.path(), 3, 2.0).await;
    held.release();
    tokio::time::timeout(Duration::from_secs(5), refresh)
        .await
        .expect("the refresh answers")
        .expect("refresh task");
    assert_eq!(
        session.segments.lock().await.segs.len(),
        2,
        "the refresh merges the bytes it read before the point"
    );
}

/// An activity read's point sits after the actor snapshot and before the
/// segment index is read: an index refreshed while the read is held there
/// is the one it reports.
#[tokio::test]
async fn activity_point_precedes_the_index_read() {
    let dir = crate::test_tempdir().expect("tempdir");
    seeded_session_dir(dir.path(), 2, 2.0).await;
    let session = Arc::new(test_session(dir.path().to_path_buf()));
    let point = session.test_hooks().activity_detail.arm("activity_detail");
    let reader = tokio::spawn({
        let session = Arc::clone(&session);
        async move {
            session_info(
                "activity-order",
                &session,
                AheadLimits {
                    max_secs: 0,
                    max_bytes: 0,
                    global_max_bytes: 0,
                },
                0,
                0,
            )
            .await
        }
    });
    let held = point.reached().await;
    session.refresh_segments().await;
    held.release();
    let info = tokio::time::timeout(Duration::from_secs(5), reader)
        .await
        .expect("the activity read answers")
        .expect("activity task");
    assert_eq!(
        info.produced_end_ms,
        Some(4_000),
        "the index is read after the point"
    );
}

/// A client waiting for a growing playlist needs completed-media evidence
/// before the conservative publication cushion is ready. It cannot depend on
/// the unrelated fifteen-second reaper tick to discover the writer's work.
#[tokio::test]
async fn preparation_status_tracks_writer_inventory_before_first_publication() {
    let dir = crate::test_tempdir().expect("preparation inventory");
    let session = test_session(dir.path().to_path_buf());
    for count in [8, 12] {
        seeded_session_dir(dir.path(), count, 2.0).await;
        session
            .publication_cycle("preparation-inventory")
            .await
            .expect("staging cycle");
        let info = session_info(
            "preparation-inventory",
            &session,
            AheadLimits {
                max_secs: 0,
                max_bytes: 0,
                global_max_bytes: 0,
            },
            0,
            0,
        )
        .await;
        assert_eq!(info.produced_end_ms, Some(count * 2_000));
        assert_eq!(info.playlist_ready, Some(false));
        assert!(info.served_end_ms.is_none());
        assert!(session.publication.lock().await.served.is_none());
    }
}

/// The first-media owner point follows an accepted settlement: a refused
/// settlement never reaches it.
#[tokio::test]
async fn first_media_owner_point_follows_an_accepted_settlement() {
    let root = crate::test_tempdir().expect("first-media root");
    let scratch = root.path().join("scratch");
    tokio::fs::create_dir_all(&scratch)
        .await
        .expect("create scratch");
    let session =
        watchdog_session_with_publication(&scratch, Some(long_running_child()), false, true);
    let point = session
        .test_hooks()
        .first_media_owner_claim
        .arm("first_media_owner_claim");
    let (handoff, applied) = begin_first_media_publication_handoff(&session, "first-media-refused")
        .await
        .expect("first-media settlement capacity");
    handoff.settle_for_test(false);
    assert!(
        !tokio::time::timeout(Duration::from_secs(2), applied)
            .await
            .expect("a refused settlement answers without waiting")
            .expect("first-media handoff application"),
        "a refused settlement is not applied"
    );
    assert!(
        !point.was_reached(),
        "only an accepted settlement reaches the point"
    );
    assert!(!session.first_media_handoff_applied.load(Acquire));
    session.fail(PlaylistError::SessionFailed("test complete".into()));
}

/// Both scratch owners' point sits after the scratch release began and
/// before the directory is removed.
#[tokio::test]
async fn scratch_cleanup_points_follow_the_release_and_precede_the_removal() {
    let root = crate::test_tempdir().expect("scratch root");
    let ledger = crate::scratch_ledger::ScratchLedger::new();
    let scratch_session = |name: &'static str| {
        let dir = root.path().join(name);
        std::fs::create_dir_all(&dir).expect("create scratch");
        std::fs::write(dir.join("seg00000.ts"), b"scratch").expect("seed scratch");
        let mut session = watchdog_session(&dir, None, false);
        Arc::get_mut(&mut session)
            .expect("unshared scratch fixture")
            .scratch = Some(
            ledger
                .reserve(0, HLS_SCRATCH_MAX_BYTES_DEFAULT)
                .expect("fixture admission")
                .bound_to(name, 0),
        );
        (session, dir)
    };

    let (session, dir) = scratch_session("rolling-owner");
    let key = session.scratch.as_ref().expect("scratch permit").key();
    let point = session.test_hooks().scratch_cleanup.arm("scratch_cleanup");
    spawn_rolling_scratch_cleanup_owner("rolling-owner".to_owned(), &session);
    let held = point.reached().await;
    assert_eq!(
        ledger.lifecycle_of(key),
        Some(crate::scratch_ledger::ScratchLifecycle::Releasing),
        "the release begins before the point"
    );
    assert!(dir.exists(), "the directory is removed after the point");
    held.release();
    await_scratch_removed(&dir).await;

    let (session, dir) = scratch_session("retired-owner");
    let key = session.scratch.as_ref().expect("scratch permit").key();
    let point = session.test_hooks().scratch_cleanup.arm("scratch_cleanup");
    spawn_retired_presentation_cleanup_owner(
        Arc::new(Mutex::new(std::collections::BTreeMap::new())),
        "retired-owner".to_owned(),
        RetiredPresentation {
            session: Arc::clone(&session),
            producer_attempt: 0,
            serve_until: Instant::now(),
        },
    );
    let held = point.reached().await;
    assert_eq!(
        ledger.lifecycle_of(key),
        Some(crate::scratch_ledger::ScratchLifecycle::Releasing),
        "the retired owner begins the release before the point"
    );
    assert!(
        dir.exists(),
        "the retired owner removes the directory after the point"
    );
    held.release();
    await_scratch_removed(&dir).await;
}

/// The production hook slot of `manager`, which must still hold
/// [`NoopTranscodeManagerHooks`] `when`.
fn assert_manager_on_noop_hooks(manager: &TranscodeManager, when: &str) {
    let installed: &dyn std::any::Any = manager.hooks();
    assert!(
        installed.is::<NoopTranscodeManagerHooks>(),
        "the manager's slot holds the no-op hooks {when}"
    );
}

/// M8's shipped-shape test for the transcode manager (§3.9, §5.9): the
/// production constructor leaves its hook slot on
/// [`NoopTranscodeManagerHooks`], and the migrated manager paths run
/// through that no-op to their production answers:
///
/// - the real artifact-qualification publisher (the record point);
/// - plan resolution under an enabled, partially covered policy (the
///   `forces_artifact_qualification` override): the one covered hardware
///   path is qualified and the uncovered software path is not, which a
///   plan forced onto the published identity would not produce;
/// - a held-source plan through `decode_fact_source` (the plumbing
///   point), bound to the held descriptor;
/// - an offline production with nothing scripted (the
///   `scripted_offline_outcome` override), which really enters
///   `produce_normalized` and pins its recipe;
/// - a VOD publication through the serving admission and its point.
///
/// The subtitle playlist, an HTTP path, is driven by the companion
/// `transcode_manager_shipped_shape_subtitle_playlist` in `http::hls`,
/// which the same test filter selects. No path fills the slot.
#[tokio::test]
async fn transcode_manager_shipped_shape() {
    use plurx_core::domain::{NewOfflinePackage, OfflineCreateOutcome};
    use plurx_core::store::keys::DECODER_HEALTH_QUALIFIED_ARTIFACTS;
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::decoder_inventory::MeasuredDecoders;
    use plurx_core::transcode::DecodeBackend;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file(&store).await;
    let file = store.get_file(file_id).await.expect("get").expect("file");
    let mut contract = decode_contract_fixture(DecodeBackend::VideoToolbox);
    contract.input_codec = "hevc".to_owned();
    contract.decoder = "hevc".to_owned();
    let policy = crate::decoder_health::DiagnosticPolicy::new(
        Some(crate::decoder_health::MeasuredBuild {
            ffmpeg_version: contract.ffmpeg_version.clone(),
            binary_sha256: contract.binary_sha256.clone(),
            buildconf_sha256: contract.buildconf_sha256.clone(),
        }),
        vec![contract],
    );
    let (manager, _work, _cache) = cached_manager(&store);
    let manager = Arc::new(
        manager
            .with_measured_decoders(MeasuredDecoders::from_measured(&[
                ("hevc", DecodeBackend::Software, "hevc"),
                ("hevc", DecodeBackend::VideoToolbox, "hevc"),
            ]))
            .with_diagnostic_policy(Arc::new(policy)),
    );
    assert_manager_on_noop_hooks(&manager, "after the production constructor");

    // The record point: the real publisher, with the policy requested.
    store
        .put_setting(DECODER_HEALTH_QUALIFIED_ARTIFACTS, "1")
        .await
        .expect("request the policy");
    let readiness = tokio::time::timeout(
        Duration::from_secs(5),
        manager.publish_artifact_qualification(),
    )
    .await
    .expect("the publisher answers");
    assert!(readiness.requested);
    assert_eq!(
        readiness.effective,
        plurx_core::transcode::ArtifactQualification::Unqualified,
        "one hardware contract does not qualify the whole node"
    );

    // The override point: per-path selection, never the forced identity.
    let options = manager.options_for_tone_map(
        Encoder::Software,
        &file,
        720,
        0.0,
        None,
        None,
        None,
        ToneMap::Zscale,
        OutputGrade::Sdr,
    );
    let hardware = manager
        .resolve_movie_plan(&file, &options, Encoder::VideoToolbox)
        .await
        .expect("hardware plan");
    assert_eq!(hardware.decode().backend(), DecodeBackend::VideoToolbox);
    assert!(
        hardware.enforces_receipt(),
        "the covered hardware path resolves under the qualified identity"
    );
    let software = manager
        .resolve_movie_plan(&file, &options, Encoder::Software)
        .await
        .expect("software plan");
    assert_eq!(software.decode().backend(), DecodeBackend::Software);
    assert!(
        !software.enforces_receipt(),
        "the uncovered software path keeps the unqualified identity"
    );
    assert_manager_on_noop_hooks(&manager, "after plan resolution");

    // The two override/fault points of an offline production: nothing is
    // scripted, so the recipe is really produced (and, at an expired
    // deadline, yields after pinning its recipe).
    let user = store.create_user("paul", "hash", true).await.expect("user");
    let package_id = "offline-shipped-shape";
    let requested = NewOfflinePackage {
        audio_recipe: None,
        id: package_id.to_owned(),
        request_id: "offline-shipped-shape-request".to_owned(),
        user_id: user.id,
        file_id,
        node_id: NODE.to_owned(),
        source_path: file.path.to_string_lossy().into_owned(),
        source_size: file.size,
        source_mtime: file.mtime,
        effective_rate_control: "vbr".to_owned(),
        target_height: 720,
        output_width: Some(1280),
        output_height: Some(720),
        audio_index: None,
        audio_offset_ms: 0,
        subtitle_index: None,
        subtitle_language: None,
        subtitle_cache_identity: None,
        subtitle_mode: "none".to_owned(),
        estimated_bytes: 1_000_000,
        reserved_bytes: 1_100_000,
        expires_at: i64::MAX,
    };
    assert!(matches!(
        store
            .create_offline_package(&requested, 10, 10_000_000, 20_000_000)
            .await
            .expect("create package"),
        OfflineCreateOutcome::Created(_)
    ));
    let claimed = store
        .claim_next_offline_package(NODE)
        .await
        .expect("claim")
        .expect("queued package");
    let spec = OfflineSpec {
        audio_delivery: None,
        target_height: 720,
        audio_index: None,
        subtitle: OfflineSubtitle::None,
        effective_rate_control: EffectiveRateControl::Vbr,
    };
    let produced = tokio::time::timeout(
        Duration::from_secs(30),
        manager.ensure_offline(
            &claimed,
            &file,
            &spec,
            Instant::now(),
            &tokio_util::sync::CancellationToken::new(),
        ),
    )
    .await
    .expect("the offline pass answers")
    .expect("offline pass");
    assert!(
        matches!(produced, OfflineProduceOutcome::Yielded(_)),
        "an unscripted production reaches the real producer and yields at its deadline"
    );
    assert!(
        store
            .offline_package_for_user(package_id, user.id)
            .await
            .expect("read package")
            .expect("package")
            .recipe_hash
            .is_some(),
        "the real production pinned its recipe"
    );
    assert_manager_on_noop_hooks(&manager, "after an offline production");

    // The VOD publication point, behind the serving admission.
    let root = crate::test_tempdir().expect("VOD root");
    manager
        .install_vod_http_test_session("vod-shipped-shape", file_id, root.path())
        .await;
    let publication = manager
        .vod_playlist("vod-shipped-shape")
        .await
        .expect("VOD publication fixture");
    assert!(
        tokio::time::timeout(
            Duration::from_secs(5),
            manager.authorize_response_publication(
                "vod-shipped-shape",
                &publication.owner,
                MediaResponsePublication::attempt_media("playlist", Some("index.m3u8")),
                Instant::now() + Duration::from_secs(1),
            ),
        )
        .await
        .expect("the VOD publication answers")
        .is_ok(),
        "the VOD publication is admitted through the no-op point"
    );
    assert_manager_on_noop_hooks(&manager, "after a VOD publication");

    // The plumbing point: a held-source plan probes through the source
    // it was handed.
    #[cfg(unix)]
    {
        let media = crate::test_tempdir().expect("media");
        let source_path = media.path().join("shipped-shape.mkv");
        std::fs::write(&source_path, b"held source").expect("source fixture");
        // Its own store: the held file is seeded into a library of its own.
        let held_store: Arc<dyn Store> =
            Arc::new(SqliteStore::open_in_memory().expect("held store"));
        let held_id = seed_real_file(&held_store, &source_path).await;
        let held_file = held_store
            .get_file(held_id)
            .await
            .expect("get held file")
            .expect("held file");
        let probe_path = media.path().join("ffprobe-shipped-shape");
        crate::write_test_executable(
                &probe_path,
                "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then printf '%s\\n' 'ffprobe version shipped-shape'; exit 0; fi\nprintf '%s\\n' '{\"streams\":[{\"index\":0,\"codec_type\":\"video\",\"codec_name\":\"h264\",\"profile\":\"High\",\"pix_fmt\":\"yuv420p\",\"width\":160,\"height\":120,\"avg_frame_rate\":\"24/1\",\"r_frame_rate\":\"24/1\",\"color_transfer\":\"bt709\",\"disposition\":{\"attached_pic\":0}}]}'\n",
                0o755,
            );
        let probe = crate::decode_facts::DecodeProbeIdentity::discover_fixture(
            probe_path.to_str().expect("probe path"),
        )
        .await
        .expect("probe identity");
        let (held_manager, _held_work, _held_cache) = cached_manager(&held_store);
        let held_manager = held_manager.with_decode_probe(Some(probe));
        let held_options = held_manager.options_for_tone_map(
            Encoder::Software,
            &held_file,
            120,
            0.0,
            None,
            None,
            Some(1),
            ToneMap::None,
            OutputGrade::Sdr,
        );
        let held = held_manager
            .resolve_held_movie_plan(
                &held_file,
                &held_options,
                Encoder::Software,
                BoundPlanCaller::Vod.decode_fact_source(
                    Arc::new(std::fs::File::open(&source_path).expect("open held source")),
                    Arc::new(tokio::sync::Semaphore::new(1)),
                ),
                Instant::now() + Duration::from_secs(5),
                None,
            )
            .await
            .expect("held plan");
        assert_eq!(
            held.source_binding(),
            plurx_core::transcode::PlanSourceBinding::DescriptorBound,
            "the plan's facts were read through the held source"
        );
        assert_manager_on_noop_hooks(&held_manager, "after a held-source plan");
    }

    let waker = futures_util::task::noop_waker();
    let mut context = std::task::Context::from_waker(&waker);
    let hooks = manager.hooks();
    for (point, mut hook) in [
        (
            "before_subtitle_playlist_commit",
            hooks.before_subtitle_playlist_commit(),
        ),
        (
            "after_vod_publication_admission",
            hooks.after_vod_publication_admission(),
        ),
        (
            "before_vod_fallback_start",
            hooks.before_vod_fallback_start(),
        ),
    ] {
        assert!(
            hook.as_mut().poll(&mut context).is_ready(),
            "the production {point} point is ready at its first poll"
        );
    }
}
#[test]
fn actual_audio_delivery_changes_manifest_codec_and_rung_budget() {
    use plurx_core::playback::audio::{AudioAction, AudioDelivery};
    let mut audio = AudioDelivery {
        source_index: None,
        action: AudioAction::Encode {
            codec: "eac3".into(),
            channels: 6,
            layout: Some("5.1".into()),
            bitrate_kbps: 640,
            sample_rate: 48_000,
        },
        downmix: None,
        reason: "actual producer audio".into(),
    };
    assert_eq!(
        super::ladder::audio_delivery_hls_codecs("avc1.640028,mp4a.40.2".into(), Some(&audio)),
        "avc1.640028,ec-3"
    );
    let legacy = super::ladder::advertised_ladder(Some(1080), 1080);
    let rungs = super::ladder::advertised_ladder_with_audio(Some(1080), 1080, Some(&audio));
    for (old, new) in legacy.iter().zip(&rungs) {
        assert_eq!(new.total_kbps, old.total_kbps + 480);
        assert_eq!(new.peak_kbps, old.peak_kbps + 480);
    }
    assert_eq!(
        super::ladder::advertised_ladder_with_audio(Some(1080), 1080, None),
        legacy
    );
    audio.action = AudioAction::None;
    assert_eq!(
        super::ladder::audio_delivery_hls_codecs("avc1.640028,mp4a.40.2".into(), Some(&audio)),
        "avc1.640028"
    );
}

#[test]
fn audio_intent_fingerprint_keys_the_claim_not_a_refreshed_server_answer() {
    use plurx_core::playback::audio::{AudioAction, AudioClaim, AudioDelivery, AudioSink};
    let mut request = SessionRequest {
        subtitle_burn_pq: false,
        split_audio: false,
        vod_copy_layout: None,
        rolling_hls_layout: None,
        source_telemetry: None,
        speaker_atmos_source: None,
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        control_sequence: None,
        file_id: 1,
        playback_id: "player".into(),
        request_id: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        automatic: false,
        previous_session_id: None,
        reopen_reason: None,
        kind: SessionKind::Transcode { height: 720 },
        start_seconds: 0.0,
        audio_index: None,
        audio_delivery: None,
        audio_claim: None,
        subtitle_burn: None,
        audio_offset_ms: 0,
        hdr10: false,
        presentation: Default::default(),
        block_budget_secs: None,
        transport: None,
    };
    let legacy = request.intent_fingerprint("paul");
    assert_eq!(
        legacy,
        r#"["paul",1,"player",0,"t720","0.000",null,null,0,null,null]"#
    );
    request.audio_delivery = Some(AudioDelivery {
        source_index: None,
        action: AudioAction::None,
        downmix: None,
        reason: "server source refresh".into(),
    });
    assert_eq!(request.intent_fingerprint("paul"), legacy);
    request.audio_claim = Some(AudioClaim { hls_truehd_sample_entry: None,
            muxed_copy: None,
        decoders: vec!["aac".into()],
        sinks: vec![AudioSink {
            limits: None,
            evidence: None,
            codec: "aac".into(),
            max_channels: 6,
            passthrough: false,
            sample_rates_hz: vec![48_000],
        }],
    });
    let claimed = request.intent_fingerprint("paul");
    assert_ne!(claimed, legacy);
    request
        .audio_delivery
        .as_mut()
        .expect("audio answer")
        .reason = "new explanation".into();
    assert_eq!(request.intent_fingerprint("paul"), claimed);
    request.audio_claim.as_mut().expect("sink claim").sinks[0].max_channels = 2;
    assert_ne!(request.intent_fingerprint("paul"), claimed);
}

fn integration_quality_plan(
    file: &plurx_core::domain::MediaFile,
    options: &TranscodeOptions,
) -> ResolvedTranscode {
    use plurx_core::transcode::*;
    let mut options = options.clone();
    options.video_bitrate_kbps = AutoQualityRateProfile::H264Sdr1440P30V1.video_bitrate_kbps();
    options.effective_rate_control = EffectiveRateControl::Vbr;
    let facts = DecodeFacts::from_ffprobe_json(
        &serde_json::json!({"streams":[{
            "index":0,"codec_type":"video","codec_name":"h264","profile":"High",
            "width":3840,"height":2160,"sample_aspect_ratio":"1:1","pix_fmt":"yuv420p",
            "avg_frame_rate":"30/1","r_frame_rate":"30/1","color_transfer":"bt709",
            "side_data_list":[{"side_data_type":"Display Matrix","rotation":0,
            "displaymatrix":"00000000: 65536 0 0\n00000001: 0 65536 0\n00000002: 0 0 1073741824\n"}]
        }]}),
        DecodeSourceIdentity::from_sha256("a".repeat(64)).expect("source"),
    )
    .expect("facts");
    let caps = DecodeCapabilities::new(
        DecodeCapabilitySnapshotIdentity::new(
            "f".repeat(64),
            "fixture".into(),
            Some("e".repeat(64)),
        )
        .expect("identity"),
        vec![],
        vec![SoftwareDecoder {
            codec: "h264".into(),
            implementation: Some("h264".into()),
        }],
    )
    .expect("caps");
    let request = TranscodeRequest::new(
        Encoder::Software,
        TranscodeMediaOptions::from_options(file, &options),
    )
    .with_auto_quality_rate_profile(AutoQualityRateProfile::H264Sdr1440P30V1);
    resolve_transcode(
        &request,
        &facts,
        &caps,
        &DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, None),
        &AttemptRestrictions::none(),
    )
    .expect("plan")
}

#[tokio::test]
async fn candidate_catalog_and_execution_share_typed_audio_recipe_identity() {
    use plurx_core::playback::audio::{AudioAction, AudioClaim, AudioDelivery, AudioSink};
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let (manager, _work, _cache) = cached_manager(&store);
    let mut file = profile5_file();
    file.width = Some(3840);
    file.height = Some(2160);
    file.video_codec = Some("h264".into());
    file.hdr = None;
    file.hdr_format = None;
    file.dolby_vision = Default::default();
    file.audio_streams = vec![plurx_core::domain::AudioStream {
        stream_id: None,
        sample_entry: None,
        commentary: false,
        descriptions: false,
        profile: None,
        index: 0,
        codec: "truehd".into(),
        channels: Some(2),
        sample_rate: Some(48_000),
        channel_layout: Some("stereo".into()),
        language: None,
        title: None,
        default: true,
    }];
    let claim = AudioClaim { hls_truehd_sample_entry: None,
            muxed_copy: None,
        decoders: vec!["aac".into()],
        sinks: vec![AudioSink {
            limits: None,
            evidence: None,
            codec: "aac".into(),
            max_channels: 6,
            passthrough: false,
            sample_rates_hz: vec![48_000],
        }],
    };
    let mut request = SessionRequest {
        subtitle_burn_pq: false,
        split_audio: false,
        vod_copy_layout: None,
        rolling_hls_layout: None,
        source_telemetry: None,
        speaker_atmos_source: None,
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        control_sequence: None,
        file_id: file.id,
        playback_id: "integration".into(),
        request_id: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        automatic: true,
        previous_session_id: None,
        reopen_reason: None,
        kind: SessionKind::Transcode { height: 1440 },
        start_seconds: 0.0,
        audio_index: Some(0),
        audio_delivery: None,
        audio_claim: Some(claim),
        subtitle_burn: None,
        audio_offset_ms: 0,
        hdr10: false,
        presentation: Presentation::Vod,
        block_budget_secs: None,
        transport: None,
    };
    let base = TranscodeOptions {
        target_height: 1440,
        audio_index: Some(0),
        ..Default::default()
    };
    for retained in [
        None,
        Some(AudioDelivery {
            source_index: None,
            action: AudioAction::None,
            downmix: None,
            reason: "retained no-audio producer answer".into(),
        }),
        Some(AudioDelivery {
            source_index: None,
            action: AudioAction::Encode {
                codec: "aac".into(),
                channels: 6,
                layout: Some("5.1".into()),
                bitrate_kbps: 320,
                sample_rate: 48_000,
            },
            downmix: None,
            reason: "retained prepared audio".into(),
        }),
    ] {
        request.audio_delivery = retained;
        let catalog = manager
            .candidate_audio_options(
                &file,
                request.audio_claim.as_ref(),
                request.audio_delivery.as_ref(),
                request.presentation,
                base.clone(),
            )
            .expect("catalog");
        let execution = manager
            .encoded_start_audio_options(&request, &file, base.clone())
            .expect("execution");
        assert!(
            catalog.audio.is_some(),
            "the catalog must not silently omit claimed audio"
        );
        let advertised = manager
            .candidate_recipe_digest(
                &integration_quality_plan(&file, &catalog),
                request.presentation,
                false,
            )
            .expect("catalog digest");
        let actual = manager
            .candidate_recipe_digest(
                &integration_quality_plan(&file, &execution),
                request.presentation,
                false,
            )
            .expect("execution digest");
        assert_eq!(advertised, actual);
        assert_eq!(
            plurx_core::playback::candidate::CandidateId::for_recipe_digest(advertised),
            plurx_core::playback::candidate::CandidateId::for_recipe_digest(actual)
        );
    }
    request.audio_delivery = Some(AudioDelivery {
        source_index: None,
        action: AudioAction::Copy {
            codec: "eac3".into(),
            channels: 6,
        },
        downmix: None,
        reason: "retained rolling copy".into(),
    });
    assert!(
        manager
            .candidate_audio_options(
                &file,
                request.audio_claim.as_ref(),
                request.audio_delivery.as_ref(),
                Presentation::Vod,
                base.clone()
            )
            .is_err(),
        "incompatible retained output must refuse, not re-negotiate"
    );
    let rolling = manager
        .candidate_audio_options(
            &file,
            request.audio_claim.as_ref(),
            request.audio_delivery.as_ref(),
            Presentation::Live,
            base,
        )
        .expect("rolling catalog");
    assert_eq!(rolling.audio, request.audio_delivery);
}

/// The web player keeps an encode row's id across a change of audio output only
/// while the AAC claim stands. Both `/decision` and a create plan their rows as
/// VOD, whose encodes carry only AAC, so another codec in the claim, such as one
/// that a single HLS engine adds, does not move the row.
#[tokio::test]
async fn an_encode_row_follows_the_aac_claim_and_ignores_other_codecs() {
    use plurx_core::playback::audio::{AudioClaim, AudioSink};
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let (manager, _work, _cache) = cached_manager(&store);
    let mut file = profile5_file();
    file.width = Some(3840);
    file.height = Some(2160);
    file.video_codec = Some("h264".into());
    file.hdr = None;
    file.hdr_format = None;
    file.dolby_vision = Default::default();
    file.audio_streams = vec![plurx_core::domain::AudioStream {
        stream_id: None,
        sample_entry: None,
        commentary: false,
        descriptions: false,
        profile: None,
        index: 0,
        codec: "truehd".into(),
        channels: Some(6),
        sample_rate: Some(48_000),
        channel_layout: Some("5.1".into()),
        language: None,
        title: None,
        default: true,
    }];
    let claim = |codecs: &[(&str, u8)]| AudioClaim {
        hls_truehd_sample_entry: None,
        muxed_copy: None,
        decoders: codecs.iter().map(|(codec, _)| (*codec).to_owned()).collect(),
        sinks: codecs
            .iter()
            .map(|(codec, channels)| AudioSink {
                limits: None,
                evidence: None,
                codec: (*codec).into(),
                max_channels: *channels,
                passthrough: false,
                sample_rates_hz: vec![48_000],
            })
            .collect(),
    };
    let row = |claim: AudioClaim| {
        let options = manager
            .candidate_audio_options(
                &file,
                Some(&claim),
                None,
                Presentation::Vod,
                TranscodeOptions {
                    target_height: 1440,
                    audio_index: Some(0),
                    ..Default::default()
                },
            )
            .expect("audio options");
        let digest = manager
            .candidate_recipe_digest(
                &integration_quality_plan(&file, &options),
                Presentation::Vod,
                false,
            )
            .expect("digest");
        (digest, options.audio)
    };
    let stereo = row(claim(&[("aac", 2)]));
    let surround = row(claim(&[("aac", 6)]));
    let widened = row(claim(&[("aac", 6), ("flac", 6), ("eac3", 6)]));
    assert_ne!(stereo.0, surround.0, "{stereo:?} {surround:?}");
    assert_eq!(surround, widened);
}

#[test]
fn normalized_presentation_freeze_preserves_actual_audio_codec_identity() {
    let mut file = profile5_file();
    file.width = Some(3840);
    file.height = Some(2160);
    file.video_codec = Some("h264".into());
    file.hdr = None;
    file.hdr_format = None;
    file.dolby_vision = Default::default();
    let plan = integration_quality_plan(
        &file,
        &TranscodeOptions {
            target_height: 1440,
            ..Default::default()
        },
    );
    let qualified_video = plan
        .output_contract()
        .hls_codecs()
        .expect("qualified codec")
        .split(',')
        .next()
        .expect("video")
        .to_owned();
    let mut fingerprints = std::collections::HashSet::new();
    for suffix in [",ec-3", ",ac-3", ",mp4a.40.2", ""] {
        let frozen = FrozenHlsPresentation::from_contract(
            file.clone(),
            HlsContext {
                codec_facts: None,
                bandwidth: None,
                file_id: file.id,
                start_seconds: 0.0,
                media_origin_seconds: 0.0,
                film_zero_seconds: 0,
                codecs: format!("avc1.640034{suffix}"),
                supplemental_codecs: None,
                frame_rate: Some(30.0),
            },
            &SessionKind::Transcode { height: 1440 },
            Some(plan.output_contract()),
        );
        assert_eq!(frozen.context.codecs, format!("{qualified_video}{suffix}"));
        assert_eq!(
            frozen.context.bandwidth,
            plan.output_contract().output_bandwidth()
        );
        assert_eq!(
            (frozen.file.width, frozen.file.height),
            (Some(2560), Some(1440))
        );
        assert!(
            fingerprints.insert(frozen.contract_fingerprint),
            "different audio must freeze different identity"
        );
    }
}

async fn retained_audio_consumer_case(encoded: bool) {
    use plurx_core::playback::audio::{AudioAction, AudioClaim, AudioDelivery, AudioSink};
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let (mgr, _work, _cache) = cached_manager(&store);
    let mut file = profile5_file();
    file.hdr = None;
    file.hdr_format = None;
    file.video_codec = Some("h264".into());
    file.video_profile = None;
    file.bit_depth = Some(8);
    file.audio_streams = vec![plurx_core::domain::AudioStream {
        stream_id: None,
        sample_entry: None,
        commentary: false,
        descriptions: false,
        profile: None,
        index: 0,
        codec: "truehd".into(),
        channels: Some(2),
        sample_rate: Some(48_000),
        channel_layout: Some("stereo".into()),
        language: None,
        title: None,
        default: true,
    }];
    let claim = AudioClaim { hls_truehd_sample_entry: None,
            muxed_copy: None,
        decoders: vec!["aac".into()],
        sinks: vec![AudioSink {
            limits: None,
            evidence: None,
            codec: "aac".into(),
            max_channels: 6,
            passthrough: false,
            sample_rates_hz: vec![48_000],
        }],
    };
    let retained = AudioDelivery {
        source_index: None,
        action: AudioAction::Encode {
            codec: "aac".into(),
            channels: 6,
            layout: Some("5.1".into()),
            bitrate_kbps: 320,
            sample_rate: 48_000,
        },
        downmix: None,
        reason: "retained actual producer".into(),
    };
    let mut request = SessionRequest {
        subtitle_burn_pq: false,
        split_audio: false,
        vod_copy_layout: None,
        rolling_hls_layout: None,
        source_telemetry: None,
        speaker_atmos_source: None,
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        control_sequence: None,
        file_id: file.id,
        playback_id: "retained-player".into(),
        request_id: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        automatic: false,
        previous_session_id: None,
        reopen_reason: None,
        kind: SessionKind::Transcode { height: 720 },
        start_seconds: 0.0,
        audio_index: Some(0),
        audio_delivery: Some(retained.clone()),
        audio_claim: Some(claim.clone()),
        subtitle_burn: None,
        audio_offset_ms: 0,
        hdr10: false,
        presentation: Default::default(),
        block_budget_secs: None,
        transport: None,
    };
    let base = mgr.live_lookup_options(
        mgr.rate_control_snapshot(),
        Encoder::Software,
        &file,
        720,
        0.0,
        Some(0),
        None,
        None,
        OutputGrade::Sdr,
    );
    let actual = if encoded {
        mgr.encoded_start_audio_options(&request, &file, base.clone())
            .expect("AAC lattice")
    } else {
        mgr.rolling_start_audio_options(
            &file,
            base.clone(),
            request.audio_claim.as_ref(),
            request.audio_delivery.as_ref(),
        )
    };
    assert_eq!(
        actual
            .audio
            .as_ref()
            .expect("producer audio")
            .byte_identity(),
        retained.byte_identity()
    );
    let plan = mgr
        .resolve_movie_plan(&file, &actual, Encoder::Software)
        .await
        .expect("actual plan");
    let execution =
        TranscodeExecution::from_options(&file, &actual, Pacing::unpaced(), "/tmp/retained-audio")
            .expect("execution");
    let argv = if encoded {
        transcode::vod_pipe_args(
            &file,
            &plan,
            &execution,
            transcode::VodFrameGrid::new(24_000, 1_001).expect("film cadence"),
            1.0,
        )
    } else {
        transcode::hls_args(&plan, &execution)
    };
    for pair in [
        ["-c:a", "aac"],
        ["-ac", "6"],
        ["-b:a", "320k"],
        ["-ar", "48000"],
        ["-channel_layout:a", "5.1"],
    ] {
        assert!(
            argv.windows(2)
                .any(|args| args[0] == pair[0] && args[1] == pair[1]),
            "missing {pair:?}: {argv:?}"
        );
    }
    request.audio_delivery = None;
    let current = if encoded {
        mgr.encoded_start_audio_options(&request, &file, base.clone())
            .expect("initial encoded")
    } else {
        mgr.rolling_start_audio_options(&file, base.clone(), Some(&claim), None)
    };
    assert_eq!(current.audio_channels, 2);
    let current_plan = mgr
        .resolve_movie_plan(&file, &current, Encoder::Software)
        .await
        .expect("current plan");
    assert_ne!(
        plan.plan_digest(),
        current_plan.plan_digest(),
        "retained six channels must key different bytes from current stereo"
    );
    assert_ne!(
        recipe_hash_for_options(&mgr, &file, &actual, Encoder::Software).await,
        recipe_hash_for_options(&mgr, &file, &current, Encoder::Software).await
    );
    request.audio_claim = None;
    let legacy = if encoded {
        mgr.encoded_start_audio_options(&request, &file, base.clone())
            .expect("legacy encoded")
    } else {
        mgr.rolling_start_audio_options(&file, base.clone(), None, None)
    };
    assert_eq!(
        legacy, base,
        "absent legacy claim retains the original options"
    );
    file.audio_streams[0].channels = Some(6);
    request.audio_claim = Some(AudioClaim { hls_truehd_sample_entry: None,
            muxed_copy: None,
        decoders: vec!["aac".into(), "eac3".into()],
        sinks: vec![
            claim.sinks[0].clone(),
            AudioSink {
                limits: None,
                evidence: None,
                codec: "eac3".into(),
                max_channels: 6,
                passthrough: false,
                sample_rates_hz: vec![48_000],
            },
        ],
    });
    let initial = if encoded {
        mgr.encoded_start_audio_options(&request, &file, base.clone())
            .expect("initial VOD AAC")
    } else {
        mgr.rolling_start_audio_options(&file, base, request.audio_claim.as_ref(), None)
    };
    assert!(matches!(&initial.audio.expect("route audio").action,
            AudioAction::Encode { codec, channels: 6, .. } if codec == if encoded { "aac" } else { "eac3" }));
    if encoded {
        request.audio_delivery = Some(AudioDelivery {
            source_index: None,
            action: AudioAction::Encode {
                codec: "eac3".into(),
                channels: 6,
                layout: Some("5.1".into()),
                bitrate_kbps: 640,
                sample_rate: 48_000,
            },
            downmix: None,
            reason: "retained rolling producer".into(),
        });
        assert!(
            mgr.encoded_start_audio_options(&request, &file, TranscodeOptions::default())
                .is_err(),
            "incompatible retained audio must refuse rather than re-resolve"
        );
    }
}

#[tokio::test]
async fn rolling_producer_retains_audio_despite_refreshed_source_and_unchanged_claim() {
    retained_audio_consumer_case(false).await;
}

#[tokio::test]
async fn encoded_producer_retains_audio_despite_refreshed_source_and_unchanged_claim() {
    retained_audio_consumer_case(true).await;
}

#[tokio::test]
async fn queued_transcode_publishes_while_holding_its_own_admission() {
    super::require_ffmpeg();
    use plurx_core::cluster::coordination::UnclusteredJobAuthority;
    use plurx_core::domain::{NewPretranscodeJob, PretranscodeRequirements};
    use plurx_core::store::background_jobs::{ClaimJob, ClaimOutcome, JobKind, JobState};
    use plurx_core::store::background_jobs_pretranscode::{enqueue_request, projection};
    use plurx_core::store::SqliteStore;

    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let path = media.path().join("Queued.mkv");
    write_real_video(&path, 6);
    std::fs::File::open(&path)
        .expect("source")
        .set_times(
            std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1)),
        )
        .expect("fixture source generation");
    let id = seed_real_file(&store, &path).await;
    let file = store.get_file(id).await.expect("get").expect("file");
    let (mgr, _work, cache) = cached_manager(&store);
    let policy = mgr
        .try_pretranscode_policy_snapshot()
        .await
        .expect("policy");
    let now = unix_ms();
    let request = enqueue_request(&NewPretranscodeJob {
        id: uuid::Uuid::new_v4().to_string(),
        dedupe_key: "publication-own-admission".into(),
        file_id: id,
        source_size: file.size,
        source_mtime: file.mtime,
        target_height: 240,
        policy_generation: policy.generation,
        requirements_json: serde_json::to_string(&PretranscodeRequirements {
            version: 1,
            decoder: file.video_codec.clone().expect("codec"),
            acceptable_encoder_families: vec!["software".into()],
            output_contract: "hls-mpegts-v1".into(),
            tone_map: false,
            output_grade: "sdr".into(),
            scratch_bytes: 1,
        })
        .expect("requirements"),
        reason: "recent".into(),
        priority: 1,
        not_before_ms: now,
        created_at_ms: now,
    })
    .expect("request");
    store.enqueue_job(request.clone()).await.expect("enqueue");
    let admission = mgr
        .admit_pretranscode(&file, 240)
        .await
        .expect("admission")
        .expect("idle");
    assert!(
        !mgr.pretranscode_worker_idle(),
        "the job owns the slot until settlement"
    );
    let claimed = match store
        .claim_job(ClaimJob {
            job_id: request.id.clone(),
            expected_revision: 0,
            node_id: NODE.into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::TranscodePrepare,
            payload_version: 1,
            now_ms: now,
            dispatched_at_ms: now,
        })
        .await
        .expect("claim")
    {
        ClaimOutcome::Claimed { job } => *job,
        other => panic!("{other:?}"),
    };
    let job = projection(&claimed).expect("projection");
    let original_claim = claimed.token.clone().expect("token");
    let active = crate::background_jobs::ActiveBackgroundJob::start(
        Arc::clone(&store),
        Arc::new(UnclusteredJobAuthority),
        original_claim.clone(),
        tokio::time::Instant::now() + Duration::from_secs(30),
        JobKind::TranscodePrepare,
    ).await
    .expect("active job");
    let fence = PretranscodeFence::new(job, active.fence(), admission, original_claim);
    let source = pretranscode_source_snapshot(&file, &[media.path().to_path_buf()])
        .await
        .expect("source");
    let outcome = mgr
        .produce_pretranscode_job(
            &file,
            240,
            Instant::now() + Duration::from_secs(120),
            &active.fence().loss_token(),
            source,
            fence,
        )
        .await
        .expect("produce");
    let PretranscodeProduceOutcome::Ready(produced) = outcome else {
        panic!("{outcome:?}")
    };
    let row = store
        .background_job(&request.id)
        .await
        .expect("read")
        .expect("job");
    assert_eq!(row.state, JobState::Succeeded);
    assert_eq!(row.yield_count, 0);
    assert_eq!(row.failed_attempts, 0);
    let location = store
        .cache_hit(&produced.recipe, NODE)
        .await
        .expect("cache lookup")
        .expect("published");
    assert!(location.manifest_digest.is_some());
    assert!(cache
        .path()
        .join(location.relative_dir)
        .join(plurx_core::transcode::manifest::MANIFEST_FILE)
        .exists());
    active.finish().await;
    assert!(mgr.pretranscode_worker_idle());
}

#[tokio::test]
async fn admitted_publication_still_yields_to_viewers_and_downloads() {
    use plurx_core::store::SqliteStore;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let (mgr, _work, _cache) = cached_manager(&store);
    let estimate = crate::admission::TranscodeResourceEstimate {
        hardware_slot: true,
        cpu_threads: 2,
        decoder_threads: None,
    };
    let permit = mgr
        .admissions
        .try_admit_bundle(2, 8, &estimate, crate::admission::Priority::Background)
        .expect("permit");
    assert!(!mgr.pretranscode_publication_yield_reason().is_some());
    let viewer = mgr.admissions.wait_for_slot();
    assert!(mgr.pretranscode_publication_yield_reason().is_some());
    drop(viewer);
    mgr.offline_waiting
        .store(true, std::sync::atomic::Ordering::Release);
    assert!(mgr.pretranscode_publication_yield_reason().is_some());
    mgr.offline_waiting
        .store(false, std::sync::atomic::Ordering::Release);
    assert!(!mgr.pretranscode_publication_yield_reason().is_some());
    drop(permit);
    let live = mgr
        .admissions
        .try_admit_bundle(2, 8, &estimate, crate::admission::Priority::Live)
        .expect("live permit");
    assert!(mgr.pretranscode_publication_yield_reason().is_some());
    drop(live);
    let handoff = mgr
        .admissions
        .reserve_for_handoff(&estimate, Duration::from_secs(30));
    assert!(mgr.pretranscode_publication_yield_reason().is_some());
    mgr.admissions.release_reservation(handoff);
    assert!(mgr.pretranscode_publication_yield_reason().is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn producer_interruptions_distinguish_foreground_download_and_deadline() {
    use plurx_core::store::SqliteStore;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let (mgr, _work, _cache) = cached_manager(&store);
    for expected in [
        "foreground_demand",
        "offline_waiting",
        "ownership_lost",
        "production_deadline",
    ] {
        let cancelled = tokio_util::sync::CancellationToken::new();
        let viewer = (expected == "foreground_demand").then(|| mgr.admissions.wait_for_slot());
        mgr.offline_waiting.store(
            expected == "offline_waiting",
            std::sync::atomic::Ordering::Release,
        );
        if expected == "ownership_lost" {
            cancelled.cancel();
        }
        let deadline = if expected == "production_deadline" {
            Instant::now()
        } else {
            Instant::now() + Duration::from_secs(30)
        };
        let mut child = tokio::process::Command::new("sh")
            .args(["-c", "exec sleep 30"])
            .kill_on_drop(true)
            .spawn()
            .expect("child");
        let ended = mgr
            .run_part(&mut child, deadline, true, Some(&cancelled))
            .await;
        let observed = match ended {
            PartEnd::Preempted(reason) => reason,
            PartEnd::Deadline => "production_deadline",
            other => panic!("{other:?}"),
        };
        assert_eq!(observed, expected);
        assert!(child.try_wait().expect("reaped").is_some());
        drop(viewer);
    }
}

#[test]
fn compatibility_finite_budget_contains_native_audio_and_video_peak_and_changes_identity() {
    let mut file = profile7_file();
    file.bitrate = Some(1_000_000);
    file.audio_streams = vec![plurx_core::domain::AudioStream {
        codec: "aac".into(),
        channels: Some(2),
        ..Default::default()
    }];
    let mut request = reopen_request(file.id, "compat-player", "jellyfin:compat-play", "unused");
    request.previous_session_id = None;
    request.reopen_reason = None;
    request.vod_only = true;
    request.passive_vod = true;
    let native = request.durable_intent_fingerprint(
        &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 },
    );
    let json = serde_json::to_value(&request).expect("native wire");
    assert!(json.get("finite_bitrate_limit_bps").is_none());
    request.finite_bitrate_limit_bps = Some(750_000);
    assert_ne!(
        native,
        request.durable_intent_fingerprint(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 }
        )
    );
    let mut options = plurx_core::transcode::TranscodeOptions {
        audio_bitrate_kbps: 256,
        video_bitrate_kbps: 8000,
        ..Default::default()
    };
    // The fixture has audio; the real native audio options set its rate.
    assert!(!file.audio_streams.is_empty());
    super::manager_create::constrain_finite_vod_rate(&request, &file, &mut options)
        .expect("bounded native recipe");
    assert!(
        u64::from(options.video_bitrate_kbps) * 1500 + u64::from(options.audio_bitrate_kbps) * 1000
            <= 750_000
    );
    assert_eq!(
        options.effective_rate_control,
        plurx_core::transcode::EffectiveRateControl::Vbr
    );
    let first = request.durable_intent_fingerprint(
        &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 },
    );
    request.finite_bitrate_limit_bps = Some(500_000);
    assert_ne!(
        first,
        request.durable_intent_fingerprint(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 }
        )
    );
    request.finite_bitrate_limit_bps = Some(256_000);
    assert!(
        super::manager_create::constrain_finite_vod_rate(&request, &file, &mut options).is_err()
    );
    request.kind = SessionKind::Copy {
        aac: true,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    request.finite_bitrate_limit_bps = Some(750_000);
    assert!(super::manager_create::validate_finite_copy_rate(&request, &file).is_err());
    request.finite_bitrate_limit_bps = Some(1_320_000);
    super::manager_create::validate_finite_copy_rate(&request, &file)
        .expect("source plus conservative audio allowance fits");
    file.bitrate = None;
    assert!(super::manager_create::validate_finite_copy_rate(&request, &file).is_err());
    let mut unexpected = serde_json::to_value(&request).expect("bounded wire");
    unexpected["unknown_future_policy"] = serde_json::json!(true);
    assert!(
        serde_json::from_value::<SessionRequest>(unexpected).is_err(),
        "worker request schemas refuse unknown policy fields before startup"
    );
}

/// M2 (Linux player plan §3.3): a 12-thread worker debited a GPU-decoded FEL
/// graph as if its renderer ran eight software decoder threads, so the
/// reconstructed Profile 8.1 (and FEL HDR10-E) was unadmittable there:
/// "DV processing needs 15 CPU threads (10 renderer, 5 encoder) and this
/// server's software encoder budget is 11".
#[cfg(target_os = "linux")]
#[test]
fn a_gpu_decoded_fel_graph_fits_a_twelve_thread_worker() {
    use crate::dv_segment::{streaming_helper_cpu_threads, RendererDecode};
    use plurx_core::transcode::dv_processing::DvProcessingMode;
    // The renderer decodes on the GPU only with the device and a proved
    // VA-API HEVC Main10 decode; anything else keeps the software debit.
    assert_eq!(
        crate::dv_segment::RendererDecode::from_capabilities(true, true),
        RendererDecode::Gpu
    );
    for (device, proved) in [(false, true), (true, false), (false, false)] {
        assert_eq!(
            crate::dv_segment::RendererDecode::from_capabilities(device, proved),
            RendererDecode::Software
        );
    }
    let budget = 12 - 1; // crate::admission::software_budget() on 12 threads
    let audio_encoder = 5;
    let fel = |decode| streaming_helper_cpu_threads(DvProcessingMode::Fel, decode) + audio_encoder;
    assert!(
        fel(RendererDecode::Gpu) <= budget,
        "{}",
        fel(RendererDecode::Gpu)
    );
    assert!(
        fel(RendererDecode::Software) > budget,
        "software decode keeps its full debit"
    );
    // What the node reports (and the preparation debits) follows the same
    // decision from the same inputs.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let base = crate::test_tempdir().expect("runtime");
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("isolated store"));
    let manager = TranscodeManager::new(
        store,
        base.path().join("runtime"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let facts = rt.block_on(manager.live_reconstruction_facts());
    let decode = crate::dv_segment::RendererDecode::from_capabilities(
        facts.device_present,
        facts.main10_vaapi_decode,
    );
    assert_eq!(facts.gpu_decode, decode == RendererDecode::Gpu);
    assert_eq!(
        facts.renderer_threads,
        streaming_helper_cpu_threads(DvProcessingMode::Fel, decode)
    );
}

/// A runtime recipe (the processed graph's lifetime: the encoding and its
/// producer share it) holding `slot`.
#[cfg(target_os = "linux")]
async fn graph_holding(
    store: &Arc<dyn Store>,
    dir: &std::path::Path,
    slot: Option<tokio::sync::OwnedSemaphorePermit>,
) -> crate::vodencode::dv_runtime::RuntimeRecipe {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    use plurx_core::transcode::dv_processing::{
        DvBackendIdentity, DvDestination, DvDigest, DvProcessingMode, DvSourceOrigin, DvTimestamp,
    };
    use sha2::Digest as _;
    let digest =
        |bytes: &[u8]| DvDigest::new(hex::encode(sha2::Sha256::digest(bytes))).expect("digest");
    let path = dir.join("graph-source.mkv");
    std::fs::write(&path, b"held source").expect("source");
    let metadata = std::fs::metadata(&path).expect("metadata");
    let library = store
        .create_library(&NewLibrary {
            name: "graph".into(),
            kind: LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "graph".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("epoch")
        .as_secs() as i64;
    let id = store
        .upsert_file(
            item,
            path.to_str().expect("path"),
            metadata.len() as i64,
            mtime,
            &ProbeResult::default(),
        )
        .await
        .expect("file");
    let file = store.get_file(id).await.expect("file").expect("file");
    let source = Arc::new(
        crate::fragment_index_cluster::open_source_fence(&file, None)
            .await
            .expect("held source"),
    );
    let backend = DvBackendIdentity::new(
        digest(b"renderer"),
        digest(b"libraries"),
        digest(b"parser"),
        digest(b"graph"),
        1,
        digest(b"environment"),
    )
    .expect("backend");
    crate::vodencode::dv_runtime::RuntimeRecipe {
        adaptive_terminal: std::sync::OnceLock::new(),
        tools: Arc::new(crate::vodencode::dv_runtime::ToolSet::lifecycle_fixture(
            backend,
        )),
        source,
        source_offsets: Arc::new(tokio::sync::Semaphore::new(1)),
        display_target: None,
        display: None,
        display_target_note: None,
        dv_row_facts: None,
        source_tick: (1, 1000),
        source_origin: DvSourceOrigin::observed_common(
            DvTimestamp::new(0, 1_000_000).expect("origin"),
            plurx_core::transcode::VodSourceClock::ReportedOrigin(0),
        )
        .expect("origin"),
        native_bl: (64, 64),
        enhancement_index: None,
        source_clock: plurx_core::transcode::VodSourceClock::ReportedOrigin(0),
        source_mastering: Ok(None),
        source_mastering_minimum: Ok(None),
        source_master_metadata: None,
        source_frame_probe: None,
        preferences: Default::default(),
        destination: DvDestination::Profile81,
        hdr10_splice_video: false,
        mode: DvProcessingMode::Fel,
        decode: crate::dv_segment::RendererDecode::Gpu,
        reconstruction_slot: slot,
        encoder: plurx_core::transcode::Encoder::Vaapi,
        vaapi_hdr_policy: None,
        runtime_cache: dir.join("runtime"),
        shader_cache: Arc::new(crate::test_tempdir().expect("shader cache")),
        prepared: std::sync::Mutex::new(None),
        verified_output_grid: None,
        window_run: Default::default(),
        failure_episode: digest(b"episode"),
        preparation_budget: std::time::Duration::from_secs(5),
        materialize_budget: std::time::Duration::from_secs(30),
        report_revision: std::sync::atomic::AtomicU64::new(0),
        published_receipt: std::sync::Mutex::new(None),
        title_pairing: plurx_core::transcode::dv_processing::DvTitlePairing::Unproven,
    }
}

/// One live reconstructed 8.1 per worker: its graph holds the slot for its
/// whole life (shared by the encoding and its producer), a second play is
/// declined with the reason it reports, other destinations (HDR10-E, SDR)
/// never take it, and it frees when the last owner of the graph drops it.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn one_live_reconstruction_per_worker_frees_with_the_graph_and_is_profile81_only() {
    use plurx_core::transcode::dv_processing::DvDestination;
    let base = crate::test_tempdir().expect("runtime");
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("isolated store"));
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("runtime"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    for other in [DvDestination::Hdr10, DvDestination::Sdr] {
        assert!(manager
            .acquire_reconstruction_slot(other)
            .await
            .expect("not a reconstruction slot")
            .is_none());
    }
    let first = manager
        .acquire_reconstruction_slot(DvDestination::Profile81)
        .await
        .expect("free slot");
    assert!(first.is_some());
    let graph = Arc::new(graph_holding(&store, base.path(), first).await);
    let producer = Arc::clone(&graph);
    let refused = manager
        .acquire_reconstruction_slot(DvDestination::Profile81)
        .await
        .expect_err("second live reconstruction");
    assert_eq!(refused, TranscodeManager::reconstruction_slot_busy());
    assert!(manager
        .acquire_reconstruction_slot(DvDestination::Hdr10)
        .await
        .expect("HDR10-E is not limited by the slot")
        .is_none());
    let facts = manager.live_reconstruction_facts().await;
    assert_eq!((facts.slots_in_use, facts.slots), (1, 1));
    assert!(!facts.held_by_qualification);
    drop(graph);
    assert!(
        manager
            .acquire_reconstruction_slot(DvDestination::Profile81)
            .await
            .is_err(),
        "the producer still owns the graph"
    );
    drop(producer);
    assert!(manager
        .acquire_reconstruction_slot(DvDestination::Profile81)
        .await
        .expect("freed with the graph")
        .is_some());
}

/// A FEL qualification holds the slot preemptibly: a live play cancels it,
/// takes the slot once it lets go, and a qualification that does not let go
/// in time gives the play its own reason, not the live-play one.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_live_play_takes_the_slot_from_a_qualification_or_says_it_was_held_by_one() {
    use plurx_core::transcode::dv_processing::DvDestination;
    let base = crate::test_tempdir().expect("runtime");
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("isolated store"));
    let manager = Arc::new(TranscodeManager::new(
        store,
        base.path().join("runtime"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let preempt = tokio_util::sync::CancellationToken::new();
    let slot = manager
        .try_qualification_slot(preempt.clone())
        .expect("free slot");
    assert!(manager
        .try_qualification_slot(tokio_util::sync::CancellationToken::new())
        .is_none());
    assert!(
        manager
            .live_reconstruction_facts()
            .await
            .held_by_qualification
    );
    // The qualification lets go when told (its stages kill and reap).
    let releaser = tokio::spawn({
        let preempt = preempt.clone();
        async move {
            preempt.cancelled().await;
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            drop(slot);
        }
    });
    let live = manager
        .acquire_reconstruction_slot(DvDestination::Profile81)
        .await
        .expect("taken from the qualification");
    assert!(live.is_some() && preempt.is_cancelled());
    releaser.await.expect("releaser");
    assert!(
        !manager
            .live_reconstruction_facts()
            .await
            .held_by_qualification
    );
    drop(live);
    // One that ignores the signal: the play waits the bounded yield, then
    // says the slot was held by a qualification.
    tokio::time::pause();
    let stubborn = manager
        .try_qualification_slot(tokio_util::sync::CancellationToken::new())
        .expect("free slot");
    let refused = manager
        .acquire_reconstruction_slot(DvDestination::Profile81)
        .await
        .expect_err("held past the yield");
    assert_eq!(
        refused,
        TranscodeManager::reconstruction_slot_held_by_qualification()
    );
    assert_ne!(refused, TranscodeManager::reconstruction_slot_busy());
    drop(stubborn);
}

/// The reconstructed 8.1 is served only for a title whose own verdict, for
/// this reconstruction, recipe and encoder class, admits it. Until a verdict
/// exists, or when it refuses, the play keeps the plain conversion and says
/// why; a node whose encoder has no qualified recipe never serves it.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn fel_reconstruction_is_served_only_on_an_admitting_verdict_and_otherwise_says_why() {
    use plurx_core::domain::{
        DolbyVisionFacts, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult,
    };
    use plurx_core::transcode::dv_fel_qualification::{self as q, FelVerdict, VerdictState};
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("isolated store"));
    let library = store
        .create_library(&NewLibrary {
            name: "fel".into(),
            kind: LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "fel".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let probe = ProbeResult {
        video_codec: Some("hevc".into()),
        dolby_vision: DolbyVisionFacts {
            profile: Some(7),
            el_present: Some(true),
            rpu_present: Some(true),
            ..Default::default()
        },
        raw_json: Some(r#"{"streams":[{"index":0,"codec_type":"video"}]}"#.into()),
        ..Default::default()
    };
    let id = store
        .upsert_file(item, "/fel.mkv", 10, 20, &probe)
        .await
        .expect("file");
    let file = store.get_file(id).await.expect("file").expect("file");
    let scanner = "a".repeat(64);
    let class = |gpu: &str| q::EncoderClass {
        family: "vaapi".into(),
        gpu: gpu.into(),
        driver: "Mesa 26.0".into(),
        ffmpeg: "FFmpeg 8.0".into(),
    };
    let identity = q::identity(
        &scanner,
        plurx_core::transcode::RECONSTRUCTED_P81_RECIPE,
        &class("1002:15bf"),
    );
    let verdict = |admitted| FelVerdict {
        schema: q::SCHEMA,
        identity: identity.clone(),
        source_size: file.size,
        source_mtime: file.mtime,
        admitted,
        served_mean: 2.9,
        dropped_mean: 1.79,
        served_p99: 7.78,
        dropped_p99: 9.6,
        p99_tolerance: 0.0,
        measured_at_ms: 3,
        derived_from: None,
        refused: None,
        windows: vec![
            q::WindowScore {
                start_ms: 0,
                served_mean: 2.9,
                served_p99: 7.78,
                dropped_mean: 1.79,
                dropped_p99: 9.6,
                samples: 1,
            };
            q::MIN_WINDOWS
        ],
    };
    let document = |verdict: &FelVerdict| serde_json::json!({ q::PROBE_KEY: verdict }).to_string();
    // Admitting verdict: served.
    TranscodeManager::fel_route_decision(&file, Some(&document(&verdict(true))), &identity)
        .expect("served");
    // Refusing verdict: the measured reason.
    let refused =
        TranscodeManager::fel_route_decision(&file, Some(&document(&verdict(false))), &identity)
            .expect_err("refused");
    assert!(
        refused.contains("adds less than re-encoding loses for this title"),
        "{refused}"
    );
    assert!(
        refused.contains("2.90 reconstructed vs 1.79 without the EL"),
        "{refused}"
    );
    // A verdict for another encoder class is no verdict: being measured. A
    // play only says so; the measurement is the head request's or the
    // sweep's, never a rescan.
    let other = q::identity(
        &scanner,
        plurx_core::transcode::RECONSTRUCTED_P81_RECIPE,
        &class("8086:7d51"),
    );
    assert_eq!(
        TranscodeManager::fel_route_decision(&file, Some(&document(&verdict(true))), &other)
            .expect_err("measured first"),
        TranscodeManager::fel_being_measured()
    );
    // Capability decides before any verdict.
    for state in [VerdictState::Missing, VerdictState::Current(verdict(true))] {
        assert_eq!(
            TranscodeManager::fel_gate(false, state),
            crate::transcode::FelGate::Decline(TranscodeManager::fel_recipe_unqualified().into())
        );
    }
    assert!(crate::transcode::fel_requalification::REQUALIFY_RETRY >= std::time::Duration::from_secs(3600));
}

/// One rolling worker registered under `id`, with a real child the
/// retirement owner must reap, for the release-cause tests below.
async fn release_cause_fixture(
    id: &str,
    control: Option<crate::playback_control::RollingControlHandle>,
) -> (tempfile::TempDir, Arc<TranscodeManager>, Arc<Session>) {
    use plurx_core::store::SqliteStore;

    let dir = crate::test_tempdir().expect("release cause root");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let manager = Arc::new(TranscodeManager::new(
        store,
        dir.path().join("manager-work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let session = match control {
        Some(control) => watchdog_session_with_control(
            dir.path(),
            Some(long_running_child()),
            false,
            false,
            control,
            0,
        ),
        None => watchdog_session(dir.path(), Some(long_running_child()), false),
    };
    manager
        .sessions
        .lock()
        .await
        .insert(id.to_owned(), Arc::clone(&session));
    manager.active_session_count.store(1, Relaxed);
    (dir, manager, session)
}

fn settled_retirement_cause(session: &Session) -> String {
    session
        .retirement_settlement
        .lock()
        .expect("retirement settlement")
        .as_ref()
        .expect("a retirement owner settled this session")
        .cause()
        .to_string()
}

async fn actor_terminal(
    session: &Session,
) -> Option<crate::playback_control::RollingTerminalCause> {
    session
        .control
        .snapshot()
        .await
        .expect("retired actor still answers its snapshot")
        .terminal
}

/// R1: a client DELETE's phase-one publication fence (as `release_session`
/// runs it) commits the requester's release, not an authority fence, and the
/// stop that follows settles `client_released`.
#[tokio::test]
async fn client_release_settles_released_not_authority_fence() {
    use crate::playback_control::RollingTerminalCause;

    let (_dir, manager, session) = release_cause_fixture("client-release", None).await;
    manager
        .begin_session_release_fence("client-release", crate::vodserve::Terminal::Deleted)
        .await;
    assert_eq!(
        actor_terminal(&session).await,
        Some(RollingTerminalCause::Released),
        "phase one commits the release, not an authority fence"
    );
    assert!(
        manager
            .stop_session_for_terminal(
                "client-release",
                crate::vodserve::Terminal::Deleted,
                "released by client",
            )
            .await
    );
    assert_eq!(settled_retirement_cause(&session), "client_released");
    assert_eq!(
        actor_terminal(&session).await,
        Some(RollingTerminalCause::Released)
    );
}

/// R1: an operator stop's phase-two projection commits `Stopped`, and its
/// retirement settles `killed`; the same holds for `stop_session` alone.
#[tokio::test]
async fn admin_stop_settles_stopped_not_authority_fence() {
    use crate::playback_control::RollingTerminalCause;

    let (_dir, manager, session) = release_cause_fixture("admin-stop", None).await;
    manager
        .begin_session_terminal(
            "admin-stop",
            crate::vodserve::Terminal::AdminStop,
            "stopped by admin",
        )
        .await;
    assert_eq!(
        actor_terminal(&session).await,
        Some(RollingTerminalCause::Stopped),
        "the durable winner projects the operator stop"
    );
    // Join (or follow) the stop the projection spawned.
    let outcome = manager
        .retire_session_until_with_cause("admin-stop", &session, None, "killed")
        .await
        .expect("stop retirement settles");
    assert_eq!(outcome.cause.as_ref(), "killed");

    let (_dir, manager, session) = release_cause_fixture("admin-stop-direct", None).await;
    assert!(
        manager
            .stop_session_for_terminal(
                "admin-stop-direct",
                crate::vodserve::Terminal::AdminStop,
                "stopped by admin",
            )
            .await
    );
    assert_eq!(settled_retirement_cause(&session), "killed");
    assert_eq!(
        actor_terminal(&session).await,
        Some(RollingTerminalCause::Stopped)
    );
}

/// Review 1, S12: the cause of a stop is typed by its caller, not read out
/// of its reason sentence. An internal stop whose reason happens to say
/// "released" or "admin" is an ordinary retirement under that reason; only
/// the terminal a release or operator stop won makes it `client_released` or
/// `killed`.
#[tokio::test]
async fn a_reason_sentence_does_not_type_a_stop() {
    let (_dir, manager, session) = release_cause_fixture("sentence-only", None).await;
    assert!(
        manager
            .stop_session("sentence-only", "released by client")
            .await
    );
    assert_eq!(settled_retirement_cause(&session), "released by client");
    assert_ne!(
        actor_terminal(&session).await,
        Some(crate::playback_control::RollingTerminalCause::Released),
        "a sentence did not project the viewer's release"
    );
}

/// R1: a genuine serving fence that retires the worker first keeps its
/// cause; the client release that follows observes it and cannot relabel
/// failover as a routine release.
#[tokio::test]
async fn serving_fence_before_release_still_settles_authority_fence() {
    use crate::playback_control::RollingTerminalCause;

    let (_dir, manager, session) = release_cause_fixture("fence-first", None).await;
    manager.fence_sessions(&["fence-first".to_owned()]).await;
    assert!(
        manager
            .stop_session_for_terminal(
                "fence-first",
                crate::vodserve::Terminal::Deleted,
                "released by client",
            )
            .await
    );
    assert_eq!(settled_retirement_cause(&session), "authority_fence");
    assert_eq!(
        actor_terminal(&session).await,
        Some(RollingTerminalCause::AuthorityFence)
    );
}

/// R1: a release that committed first wins over a serving fence racing it,
/// and the two retirement requests share one cleanup owner.
#[tokio::test]
async fn release_before_serving_fence_wins_and_cleanup_runs_once() {
    use crate::playback_control::RollingTerminalCause;

    let (_dir, manager, session) = release_cause_fixture("release-first", None).await;
    manager
        .begin_session_release_fence("release-first", crate::vodserve::Terminal::Deleted)
        .await;
    manager.fence_sessions(&["release-first".to_owned()]).await;
    let (released, fenced) = tokio::join!(
        manager.retire_session_until_with_cause("release-first", &session, None, "client_released"),
        manager.retire_session_until_with_cause("release-first", &session, None, "authority_fence"),
    );
    let released = released.expect("release retirement settles");
    let fenced = fenced.expect("fence retirement settles");
    assert_eq!(
        [released.participation, fenced.participation]
            .iter()
            .filter(|participation| **participation == RollingRetirementParticipation::Won)
            .count(),
        1,
        "exactly one retirement owner runs cleanup"
    );
    assert!(released.removed || fenced.removed);
    assert_eq!(released.cause.as_ref(), "client_released");
    assert_eq!(fenced.cause.as_ref(), "client_released");
    assert_eq!(
        actor_terminal(&session).await,
        Some(RollingTerminalCause::Released)
    );
}

/// R1: with no actor left to answer a snapshot, the retirement of a
/// released worker still settles the release it projected rather than the
/// fail-closed authority-fence default.
#[tokio::test]
async fn release_with_unavailable_actor_settles_the_projected_release() {
    let (_dir, manager, session) = release_cause_fixture(
        "release-no-actor",
        Some(crate::playback_control::RollingControlHandle::unavailable_for_test()),
    )
    .await;
    assert!(
        manager
            .stop_session_for_terminal(
                "release-no-actor",
                crate::vodserve::Terminal::Deleted,
                "released by client",
            )
            .await
    );
    assert_eq!(settled_retirement_cause(&session), "client_released");
}

/// The stale-FEL pass runs at most once per interval on a node, whatever the
/// title backlog. Asking does not spend it: a pass that cannot start stays due.
#[cfg(target_os = "linux")]
#[test]
fn the_stale_fel_pass_is_due_once_per_interval() {
    use plurx_core::store::SqliteStore;
    let root = crate::test_tempdir().expect("root");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let manager = TranscodeManager::new(
        store,
        root.path().join("transcode"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    assert!(manager.fel_stale_pass_due());
    assert!(manager.fel_stale_pass_due());
    manager.fel_stale_pass_started();
    assert!(!manager.fel_stale_pass_due());
    assert!(crate::transcode::FEL_STALE_PASS_INTERVAL < crate::transcode::fel_requalification::REQUALIFY_RETRY);
}

/// A VA-API proof that failed at startup and passes later makes this node
/// able to measure FEL without a restart.
#[cfg(target_os = "linux")]
#[test]
fn a_later_vaapi_proof_makes_the_node_fel_capable() {
    use plurx_core::store::SqliteStore;
    let root = crate::test_tempdir().expect("root");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let manager = TranscodeManager::new(
        store,
        root.path().join("transcode"),
        EncoderCaps {
            vaapi: true,
            ..Default::default()
        },
        Pipeline::Cpu,
    )
    .with_hdr10_passthrough_vaapi(false);
    assert!(!manager.fel_qualification_capable());
    manager.fel_stale_pass_started();
    manager.hdr10_passthrough_vaapi_proved();
    assert!(manager.fel_qualification_capable());
    assert!(manager.fel_stale_pass_due(), "its stale titles are listed at once");
}

/// An F+ fit never takes CPU from a playing session: it does not start while
/// one holds a permit, even with room to spare, and starts once it ends.
#[tokio::test]
async fn an_fplus_fit_waits_for_live_sessions_to_end() {
    use plurx_core::store::SqliteStore;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "16")
        .await
        .expect("room for both");
    let (mgr, _work, _cache) = cached_manager(&store);
    let estimate = crate::admission::TranscodeResourceEstimate {
        hardware_slot: false,
        cpu_threads: 1,
        decoder_threads: None,
    };
    let live = mgr
        .admissions
        .try_admit_bundle(2, 16, &estimate, crate::admission::Priority::Live)
        .expect("live permit");
    assert!(mgr.admit_dv_refit(3).await.is_none());
    drop(live);
    assert!(mgr.admit_dv_refit(3).await.is_some());
}
