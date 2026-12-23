//! Model artifact types and verification against durable receipts.

use plurx_core::{
    fs_secure::FileIdentity, store::background_jobs_transcription::SubtitleModelReceipt,
};
use serde::{Deserialize, Serialize};
use std::{fs::File, path::PathBuf};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CatalogModel {
    pub id: String,
    pub label: String,
    pub languages: Vec<String>,
    pub download_bytes: u64,
    pub sha256: String,
    pub url: String,
    pub source: String,
    pub license: String,
}

pub struct Engine {
    pub handle: File,
    pub path: PathBuf,
    pub binary_sha256: String,
    pub adapter_contract: String,
    pub platform: String,
    pub identity: FileIdentity,
    pub self_test_handle: File,
    pub self_test_identity: FileIdentity,
    pub self_test_sha256: String,
}

pub fn identity_key(identity: FileIdentity) -> String {
    #[cfg(windows)]
    let high = identity.inode_high;
    #[cfg(not(windows))]
    let high = 0_u64;
    format!(
        "v1:{}:{}:{high}:{}:{}:{}",
        identity.device,
        identity.inode,
        identity.size,
        identity.changed_seconds,
        identity.changed_nanoseconds
    )
}

pub struct ManagedModel {
    pub handle: File,
    pub path: PathBuf,
    pub sha256: String,
    pub identity: FileIdentity,
}

/// What a model receipt binds of the packaged engine.
#[derive(Clone, Copy, Debug)]
pub struct EngineIdentity<'a> {
    pub adapter_contract: &'a str,
    pub binary_sha256: &'a str,
    pub identity: FileIdentity,
}
impl<'a> EngineIdentity<'a> {
    pub fn of(engine: &'a Engine) -> Self {
        Self {
            adapter_contract: &engine.adapter_contract,
            binary_sha256: &engine.binary_sha256,
            identity: engine.identity,
        }
    }
}

/// The one verification record for a model: the receipt published by its
/// last successful model operation on this node, in this boot, against this
/// packaged engine and these exact model bytes. Whole-file transcription
/// and both progressive speech profiles accept it; nothing else qualifies a
/// speech model.
pub fn current_receipt<'r>(
    receipts: &'r [SubtitleModelReceipt],
    node_id: &str,
    boot_id: &str,
    spec: &CatalogModel,
    engine: &EngineIdentity<'_>,
    model: FileIdentity,
) -> Option<&'r SubtitleModelReceipt> {
    receipts.iter().find(|receipt| {
        receipt.node_id == node_id
            && receipt.boot_id == boot_id
            && receipt.model_id == spec.id
            && receipt.model_sha256 == spec.sha256
            && receipt.adapter_contract == engine.adapter_contract
            && receipt.engine_sha256 == engine.binary_sha256
            && receipt.model_file_identity == identity_key(model)
            && receipt.engine_file_identity == identity_key(engine.identity)
    })
}

/// Which self-test qualifies a model. A multilingual model runs the German
/// clip translated to English, which exercises the decoder, the language
/// path and the translate task, so its receipt also covers transcription.
/// An English-only model keeps the packaged English clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelfTest {
    English,
    GermanToEnglish,
}
pub fn self_test_for(spec: &CatalogModel) -> SelfTest {
    if spec.languages.len() > 1 {
        SelfTest::GermanToEnglish
    } else {
        SelfTest::English
    }
}

/// Check the installed model against a previously accepted receipt.
/// Playback readiness also requires the current boot and engine in [`current_receipt`].
pub fn accepted_model_identity(
    node_id: &str,
    spec: &CatalogModel,
    identity: FileIdentity,
    receipt: Option<&SubtitleModelReceipt>,
) -> bool {
    receipt.is_some_and(|receipt| {
        receipt.node_id == node_id
            && receipt.model_id == spec.id
            && receipt.model_sha256 == spec.sha256
            && receipt.model_file_identity == identity_key(identity)
    })
}
