use super::RemoteStartRequest;

pub(crate) fn linux_picture_splice_admitted(
    presentation: crate::transcode::Presentation,
    transport: Option<&str>,
    caps: Option<&plurx_core::playback::DeviceCaps>,
) -> bool {
    presentation == crate::transcode::Presentation::Vod
        && transport == Some("mpv")
        && caps.is_some_and(|caps| {
            caps.plays_split_av()
                && caps
                    .hls_hevc_sample_entries
                    .as_ref()
                    .is_some_and(|entries| entries.iter().any(|entry| entry == "hev1"))
        })
}

/// The signed START body for a worker that advertises owner-side upgrades.
/// The extra context is dispatch-only and never becomes a durable route recipe.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoteUpgradeStart<T = RemoteStartRequest> {
    pub(crate) start: T,
    pub(crate) upgrade: RemoteUpgrade,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoteUpgrade {
    pub(crate) accepted_query: Option<crate::media_pool::QualityCatalogRequest>,
    pub(crate) hdr10_intent: bool,
    pub(crate) auto_policy: bool,
    pub(crate) network: Option<RemoteUpgradeNetwork>,
    pub(crate) link_starvation: Option<(i64, i64)>,
    pub(crate) incumbent_receipt: Option<String>,
}

/// Private, inbound-only lookup context. The owner derives the actual
/// credential generation from its user row; the signed proof prevents
/// silently moving the lookup to a replacement credential.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoteUpgradeNetwork {
    pub(crate) client_class: String,
    pub(crate) network_fingerprint: String,
    pub(crate) generation_proof: [u8; 32],
}

pub(crate) fn generation_proof(generation: &plurx_core::domain::CredentialGeneration) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(generation.as_str().as_bytes()).into()
}

impl RemoteUpgrade {
    pub(crate) fn from_ingress(
        request: &crate::transcode::SessionRequest,
        hdr10_intent: bool,
        auto_policy: bool,
        network: Option<&crate::telemetry::NetworkIdentity>,
        prior: Option<&plurx_core::domain::NetworkPrior>,
        incumbent_receipt: Option<&str>,
    ) -> Option<Self> {
        let accepted_query = request
            .accepted_processed_ask
            .as_ref()
            .and_then(|ask| ask.catalog_query.clone());
        if request.candidate_context.is_none() && accepted_query.is_none() {
            return None;
        }
        let network = match network {
            Some(network) => Some(RemoteUpgradeNetwork {
                client_class: network.client_class.clone(),
                network_fingerprint: network.network_fingerprint.clone(),
                generation_proof: generation_proof(network.credential_generation.as_ref()?),
            }),
            None => None,
        };
        Some(Self {
            accepted_query,
            hdr10_intent,
            auto_policy,
            network,
            link_starvation: prior
                .and_then(|prior| prior.link_worst_rung_height.zip(prior.link_starved_at_ms)),
            incumbent_receipt: incumbent_receipt.map(str::to_owned),
        })
    }
}

/// An explanation from the owner of this exact session generation. It is
/// informational: a refused optional upgrade never changes its ordinary delivery.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct ProcessingSkip {
    pub(crate) generation: String,
    pub(crate) reason: String,
}

impl ProcessingSkip {
    pub(crate) fn owner_header(&self) -> Option<String> {
        ascii_header_json(self)
    }

    pub(crate) fn from_owner_wire(bytes: &[u8], generation: &str) -> Option<Self> {
        if bytes.len() > 4096 {
            return None;
        }
        let report: Self = serde_json::from_slice(bytes).ok()?;
        (report.generation == generation
            && !report.reason.trim().is_empty()
            && report.reason.chars().count() <= 512
            && !report.reason.chars().any(char::is_control))
        .then_some(report)
    }
}

/// What a session's processed upgrade is doing, for the player's stage
/// timeline (docs/features/ENHANCEMENT-VISIBILITY-PLAN.md). Additive beside
/// [`ProcessingSkip`], whose text stays the reason; an older ingress drops
/// the header it does not know and the client sees what it saw before.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EnhancementStatus {
    pub(crate) generation: String,
    /// `first_frame` · `qualifying` · `preparing` · `declined`. Staged is the
    /// control response's `prepare` action and active is its
    /// `effective_processing`, so neither is repeated here.
    pub(crate) stage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reason_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) blocking: Option<EnhancementBlocking>,
}

/// What the upgrade waits on. Most waits are not jobs: the processed trial
/// runs in a node's slot after the first frame.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum EnhancementBlocking {
    Job {
        kind: String,
        file_id: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        job_id: Option<String>,
        /// The source generation (size, mtime) the wait measures, which only
        /// the owner uses to name the current job; never on the wire.
        #[serde(skip)]
        source: Option<(i64, i64)>,
    },
    SlotTrial,
    AwaitingFirstFrame,
}

const ENHANCEMENT_STAGES: [&str; 4] = ["first_frame", "qualifying", "preparing", "declined"];

/// The owner-to-ingress relay of [`EnhancementStatus`], beside
/// `x-plurx-processing-skip`.
pub(crate) const ENHANCEMENT_STATUS_HEADER: &str = "x-plurx-enhancement-status";

fn bounded_reason(reason: &str) -> bool {
    !reason.trim().is_empty()
        && reason.chars().count() <= 512
        && !reason.chars().any(char::is_control)
}

fn wire_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

impl EnhancementStatus {
    pub(crate) fn owner_header(&self) -> Option<String> {
        ascii_header_json(self)
    }

    pub(crate) fn from_owner_wire(bytes: &[u8], generation: &str) -> Option<Self> {
        if bytes.len() > 4096 {
            return None;
        }
        let status: Self = serde_json::from_slice(bytes).ok()?;
        let blocking_ok = match &status.blocking {
            Some(EnhancementBlocking::Job { kind, job_id, .. }) => {
                wire_identifier(kind) && job_id.as_deref().is_none_or(wire_identifier)
            }
            _ => true,
        };
        (status.generation == generation
            && ENHANCEMENT_STAGES.contains(&status.stage.as_str())
            && status.reason.as_deref().is_none_or(bounded_reason)
            && status.reason_code.as_deref().is_none_or(wire_identifier)
            && blocking_ok)
            .then_some(status)
    }
}

/// JSON for a bounded private owner header: header values are visible ASCII,
/// so every other character travels as a JSON `\u` escape, which the
/// receiving `serde_json` parse restores. `None` past 4096 bytes.
pub(crate) fn ascii_header_json(value: &impl serde::Serialize) -> Option<String> {
    let json = serde_json::to_string(value).ok()?;
    let mut ascii = String::with_capacity(json.len());
    for ch in json.chars() {
        if ch.is_ascii() {
            ascii.push(ch);
        } else {
            for unit in ch.encode_utf16(&mut [0; 2]) {
                ascii.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    (ascii.len() <= 4096).then_some(ascii)
}
