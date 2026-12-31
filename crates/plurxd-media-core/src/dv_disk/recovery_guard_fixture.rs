//! Real staged conversion used by disk recovery and daemon startup tests.
use super::*;

pub(super) const TEST_NODE_ID: &str = "dv-disk-test-node";

pub(super) async fn prepare_fresh_directory(
    paths: &ConversionPaths,
    file: &MediaFile,
) -> Result<(), String> {
    super::prepare_fresh_directory(None, paths, file, TEST_NODE_ID, &CancellationToken::new())
        .await
        .map_err(String::from)
}

pub(super) async fn publication_context(
    paths: &ConversionPaths,
    file: &MediaFile,
    expected_bytes: i64,
) -> Result<PublicationContext, String> {
    super::publication_context(paths, file, TEST_NODE_ID, expected_bytes).await
}

pub(super) async fn finalize_committed_original(
    paths: &ConversionPaths,
    context: &mut PublicationContext,
) -> Result<Option<String>, String> {
    super::finalize_verified_original_inner(paths, context, &CancellationToken::new()).await
}

pub(super) async fn bind_child(
    parent: &SecureDirectory,
    child: &str,
    role: &str,
) -> Result<BoundMedia, String> {
    bind_child_fresh(None, parent, child, &CancellationToken::new(), role)
        .await
        .map_err(String::from)
}

pub(super) async fn bind_test_replacement(
    paths: &ConversionPaths,
    file: &MediaFile,
    bytes: &[u8],
    keep_original: bool,
) -> i64 {
    tokio::fs::write(&paths.replacement, bytes)
        .await
        .expect("replacement bytes");
    let mut scratch = require_owned_scratch(paths, file, None)
        .await
        .expect("owned scratch");
    let identity = bind_child(&scratch.directory, "replacement.mkv", "test replacement")
        .await
        .expect("replacement identity");
    let bytes_after = identity.content.size as i64;
    scratch.owner.replacement = Some(persisted_binding(&identity, TEST_NODE_ID));
    scratch.owner.expected_bytes = Some(bytes_after);
    scratch.owner.keep_original = Some(keep_original);
    scratch.owner.recovery_guard_id = (!keep_original).then(|| uuid::Uuid::new_v4().to_string());
    write_scratch_owner(&scratch.directory, &scratch.owner)
        .await
        .expect("bound manifest");
    bytes_after
}

pub(super) async fn stage_and_publish_without_probe(
    context: &mut PublicationContext,
) -> Result<(), String> {
    let loss = CancellationToken::new();
    let source_parent = context.source_parent.clone();
    let source_name = context.source_name.clone();
    let source = context
        .bind_source(
            &source_parent,
            &source_name,
            &loss,
            "test source before staging",
        )
        .await?;
    let scratch = context.scratch.directory.clone();
    let staged_local = rename_expected_noreplace_between(
        &source_parent,
        &source_name,
        &source.local,
        &scratch,
        "source.p7.original",
        &loss,
    )
    .await?
    .ok_or_else(|| "test staged destination exists".to_owned())?;
    context.rebaseline_source(staged_local).await?;

    let replacement = context
        .bind_replacement(
            &scratch,
            "replacement.mkv",
            &loss,
            "test replacement before publish",
        )
        .await?;
    if !context.keep_original {
        let guard_local = ensure_public_replacement_proof(
            &scratch,
            "replacement.mkv",
            &replacement.local,
            &scratch,
        )
        .await?;
        context.rebaseline_replacement(guard_local).await?;
    }
    let replacement = context
        .bind_replacement(
            &scratch,
            "replacement.mkv",
            &loss,
            "test replacement after guard creation",
        )
        .await?;
    let published_local = rename_expected_noreplace_between(
        &scratch,
        "replacement.mkv",
        &replacement.local,
        &source_parent,
        &source_name,
        &loss,
    )
    .await?
    .ok_or_else(|| "test public destination exists".to_owned())?;
    context.rebaseline_replacement(published_local).await
}

pub async fn prepare_test_published_recovery_guard(
    file: &MediaFile,
) -> Result<RecoveryGuardIntent, String> {
    let paths = ConversionPaths::for_file(file)?;
    prepare_fresh_directory(&paths, file).await?;
    let bytes_after = bind_test_replacement(&paths, file, b"profile eight", false).await;
    let mut context = publication_context(&paths, file, bytes_after).await?;
    stage_and_publish_without_probe(&mut context).await?;
    finalize_committed_original(&paths, &mut context).await?;
    recovery_guard_intent(file)
        .await?
        .ok_or_else(|| "test destructive publication did not create a guard".to_owned())
}

/// A Profile 7 source and its Profile 8.1 replacement, as FFprobe sees them:
/// the tracked synthetic Profile 8.1 clip, and the same clip with its Dolby
/// Vision configuration changed to 7.6 with an enhancement layer. FFprobe
/// reads the content, so both may be stored under a Matroska name.
pub fn test_dv_media() -> (Vec<u8>, Vec<u8>) {
    let replacement =
        include_bytes!("../../../plurx-core/tests/fixtures/dv-synthetic/SYNTHETIC-cm4plus-p81.mp4")
            .to_vec();
    let mut source = replacement.clone();
    let configuration = source
        .windows(4)
        .position(|window| window == b"dvvC")
        .expect("Dolby Vision configuration box")
        + 4;
    // Profile 7, level 1, RPU, enhancement and base layer, compatibility 6.
    source[configuration + 2..configuration + 5].copy_from_slice(&[0x0e, 0x0f, 0x60]);
    source.extend_from_slice(&64_u32.to_be_bytes());
    source.extend_from_slice(b"free");
    source.resize(source.len() + 56, 0);
    (source, replacement)
}

/// The state `build_and_verify` leaves: the source still in place, nothing
/// staged, and a verified replacement in owned scratch. Returns its size.
pub async fn prepare_test_verified_replacement(
    file: &MediaFile,
    replacement: &[u8],
    keep_original: bool,
) -> Result<i64, String> {
    let paths = ConversionPaths::for_file(file)?;
    prepare_fresh_directory(&paths, file).await?;
    Ok(bind_test_replacement(&paths, file, replacement, keep_original).await)
}
