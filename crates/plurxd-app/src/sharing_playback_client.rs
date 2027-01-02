//! Closed Source session RPC data. Constructors convey no producer authority.
use super::*;
use crate::sharing::direct_wire::SourceDirectStart;
use plurxd_media_core::transcode::{
    source_playback::SourcePlaybackTarget, start_response::StartResponse,
};
use serde_json::{json, Value};

#[path = "sharing_direct_client.rs"]
mod direct;
pub use direct::SourcePeerDirect;

const MAX_REPLY: usize = 16 * 1024;
const MAX_EPOCH: i64 = 9_007_199_254_740_991;
/// The Source answers End within its own budget: its End owner waits up to
/// 305 s and its peer router bounds the route at 310 s, after which a
/// repeated End reattaches the same owner. B outwaits that whole budget plus
/// transit, so a slow Source settlement is answered once rather than timed
/// out into another dial.
const SOURCE_END_DEADLINE: Duration = Duration::from_secs(315);
const CLEANUP_IMPORT_LOOKUP_DEADLINE: Duration = Duration::from_secs(3);
const CLEANUP_ALTERNATIVE_ATTEMPT_DEADLINE: Duration = Duration::from_secs(30);

/// No Deref or access to catalogue, Start or resource methods. The retained
/// approved SPKI authenticates TLS; the exact authenticated End echo binds
/// the original Source identity even while its identity route is disabled.
pub struct CleanupPeerConnection(PeerConnection);
impl CleanupPeerConnection {
    pub async fn connect(egress: &impl PeerEgress, endpoint: &Endpoint) -> Result<Self, PeerError> {
        PeerConnection::connect_pinned(egress, std::slice::from_ref(endpoint))
            .await
            .map(Self)
    }
    /// Own one immutable End across approved endpoints under one total budget.
    /// A retained node can keep TLS alive while refusing/losing its End route;
    /// only a successful authenticated exact echo settles the obligation.
    #[allow(clippy::too_many_arguments)] // Exact immutable End authority plus its owner's absolute budget.
    pub async fn end_for_session(
        store: &dyn plurx_core::store::Store,
        egress: &impl PeerEgress,
        intent: &plurx_core::sharing_receiver_sessions::ReceiverSessionIntent,
        retained: &Endpoint,
        credential: &Secret,
        viewer_hash: &str,
        session: &SourcePeerSession,
        known: Option<&SourcePeerLineage>,
        deadline: tokio::time::Instant,
    ) -> Result<SourceEndReceipt, PeerError> {
        let deadline = deadline.min(tokio::time::Instant::now() + SOURCE_END_DEADLINE);
        let mut endpoints = vec![retained.clone()];
        if let Ok(Ok(Some(import))) = tokio::time::timeout_at(
            (tokio::time::Instant::now() + CLEANUP_IMPORT_LOOKUP_DEADLINE).min(deadline),
            store.sharing_import(intent.scope.import_id),
        )
        .await
        {
            if cleanup_import_matches(&import.summary, intent) {
                for endpoint in import.summary.endpoints {
                    if !endpoints.contains(&endpoint) {
                        endpoints.push(endpoint);
                    }
                }
            }
        }
        let mut last = PeerError::Unavailable;
        let candidate_count = endpoints.len();
        for (index, endpoint) in endpoints.into_iter().enumerate() {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(PeerError::Unavailable);
            }
            // Preserve useful budget for approved alternatives even if a
            // retained peer accepts TLS and then never answers End. The last
            // candidate receives the remainder, allowing a real slow owner to
            // finish the same immutable End; timeout never means settlement.
            let remaining_candidates =
                u32::try_from(candidate_count - index).map_err(|_| PeerError::Unavailable)?;
            let remaining = deadline.saturating_duration_since(now);
            let allowance = if remaining_candidates == 1 {
                remaining
            } else {
                (remaining / remaining_candidates).min(CLEANUP_ALTERNATIVE_ATTEMPT_DEADLINE)
            };
            let attempt = tokio::time::timeout_at(now + allowance, async {
                let mut connection = Self::connect(egress, &endpoint).await?;
                connection
                    .end(credential, viewer_hash, session, known)
                    .await
            })
            .await;
            match attempt {
                Ok(Ok(receipt)) => return Ok(receipt),
                Ok(Err(error)) => last = error,
                Err(_) => last = PeerError::Unavailable,
            }
        }
        Err(last)
    }
    pub async fn end(
        &mut self,
        credential: &Secret,
        viewer_hash: &str,
        session: &SourcePeerSession,
        known: Option<&SourcePeerLineage>,
    ) -> Result<SourceEndReceipt, PeerError> {
        self.0
            .file_end(credential, viewer_hash, session, known)
            .await
    }
}

fn cleanup_import_matches(
    import: &plurx_core::sharing::ImportSummary,
    intent: &plurx_core::sharing_receiver_sessions::ReceiverSessionIntent,
) -> bool {
    import.id == intent.scope.import_id
        && import.source_server_id == intent.scope.source_server_id
        && import.catalogue_epoch == intent.scope.catalogue_epoch
        && import.lifecycle_generation >= intent.scope.lifecycle_generation
        && import.remote_grant_id == Some(intent.scope.remote_grant_id)
        && import.claim_id == intent.scope.claim_id
}

pub struct SourcePeerSession {
    reference: SourcePlaybackTarget,
    request_id: Uuid,
    session: Value,
}
impl SourcePeerSession {
    pub fn new(reference: SourcePlaybackTarget, canonical_start: &[u8]) -> Result<Self, PeerError> {
        crate::sharing::start_decode::validate_source_start_request(canonical_start, &reference)
            .map_err(|_| PeerError::InvalidResponse)?;
        let value: Value =
            serde_json::from_slice(canonical_start).map_err(|_| PeerError::InvalidResponse)?;
        let session = value
            .get("session")
            .ok_or(PeerError::InvalidResponse)?
            .clone();
        let request_id = session
            .get("request_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or(PeerError::InvalidResponse)?;
        Ok(Self {
            reference,
            request_id,
            session,
        })
    }
    /// Whether this exact Source request is a direct-play start.
    pub fn is_direct(&self) -> bool {
        crate::sharing::direct_wire::session_presentation_is_direct(&self.session)
    }
    fn end_body(&self, lineage: Option<&SourcePeerLineage>) -> Result<Vec<u8>, PeerError> {
        let mut value = json!({"reference":self.reference,"session":self.session});
        if let Some(lineage) = lineage {
            value["incarnation_id"] = json!(lineage.incarnation_id);
            value["session_id"] = json!(lineage.session_id);
            value["control_epoch"] = json!(lineage.control_epoch);
        }
        let bytes = serde_json::to_vec(&value).map_err(|_| PeerError::InvalidResponse)?;
        if bytes.len() > 128 * 1024 {
            return Err(PeerError::InvalidResponse);
        }
        Ok(bytes)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct SourcePeerLineage {
    incarnation_id: Uuid,
    session_id: Uuid,
    control_epoch: i64,
}
impl SourcePeerLineage {
    pub fn from_start(incarnation_id: Uuid, response: &StartResponse) -> Result<Self, PeerError> {
        let session_id =
            Uuid::parse_str(&response.session_id).map_err(|_| PeerError::InvalidResponse)?;
        let control_epoch = i64::try_from(
            response
                .control
                .as_ref()
                .ok_or(PeerError::InvalidResponse)?
                .control_epoch,
        )
        .map_err(|_| PeerError::InvalidResponse)?;
        if !v4(incarnation_id)
            || !v4(session_id)
            || session_id.to_string() != response.session_id
            || !(1..=MAX_EPOCH).contains(&control_epoch)
        {
            return Err(PeerError::InvalidResponse);
        }
        Ok(Self {
            incarnation_id,
            session_id,
            control_epoch,
        })
    }
}

impl SourcePeerLineage {
    /// The lineage of a published Source direct session.
    pub fn from_direct(
        incarnation_id: Uuid,
        direct: &SourceDirectStart,
    ) -> Result<Self, PeerError> {
        direct.validate().map_err(|_| PeerError::InvalidResponse)?;
        let session_id =
            Uuid::parse_str(&direct.session_id).map_err(|_| PeerError::InvalidResponse)?;
        Self::from_capsule(
            incarnation_id,
            session_id,
            u64::try_from(direct.control_epoch).map_err(|_| PeerError::InvalidResponse)?,
        )
    }
    /// The same lineage checks as [`Self::from_start`], applied to the facts
    /// a recovered owner opened from its sealed upstream capsule.
    pub fn from_capsule(
        incarnation_id: Uuid,
        session_id: Uuid,
        control_epoch: u64,
    ) -> Result<Self, PeerError> {
        let control_epoch = i64::try_from(control_epoch).map_err(|_| PeerError::InvalidResponse)?;
        if !v4(incarnation_id) || !v4(session_id) || !(1..=MAX_EPOCH).contains(&control_epoch) {
            return Err(PeerError::InvalidResponse);
        }
        Ok(Self {
            incarnation_id,
            session_id,
            control_epoch,
        })
    }
}

/// Verified bounded reply facts from an authenticated pinned Source exchange.
/// B must also join its own accepted bodies/tasks before minting retirement
/// evidence. JSON decoding alone cannot establish physical settlement.
pub struct SourceEndReceipt(EndReply);
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EndReply {
    reference: SourcePlaybackTarget,
    #[serde(deserialize_with = "canonical_uuid")]
    request_id: Uuid,
    #[serde(deserialize_with = "canonical_uuid")]
    incarnation_id: Uuid,
    session_id: Option<Uuid>,
    control_epoch: Option<i64>,
    state: String,
    #[serde(deserialize_with = "canonical_uuid")]
    confirmation_id: Uuid,
    settled: bool,
}
impl SourceEndReceipt {
    fn parse(
        bytes: &[u8],
        expected: &SourcePeerSession,
        known: Option<&SourcePeerLineage>,
    ) -> Result<Self, PeerError> {
        if bytes.is_empty() || bytes.len() > MAX_REPLY {
            return Err(PeerError::InvalidResponse);
        }
        let mut decoder = serde_json::Deserializer::from_slice(bytes);
        let value = crate::sharing::decision_wire::bounded_decision_value(&mut decoder)
            .map_err(|_| PeerError::InvalidResponse)?;
        decoder.end().map_err(|_| PeerError::InvalidResponse)?;
        let reply: EndReply =
            serde_json::from_value(value.clone()).map_err(|_| PeerError::InvalidResponse)?;
        if reply.reference != expected.reference
            || value.get("reference")
                != Some(
                    &serde_json::to_value(&expected.reference)
                        .map_err(|_| PeerError::InvalidResponse)?,
                )
            || reply.request_id != expected.request_id
            || !v4(reply.request_id)
            || !v4(reply.incarnation_id)
            || !v4(reply.confirmation_id)
            || !reply.settled
            || reply.state != "settled"
        {
            return Err(PeerError::InvalidResponse);
        }
        if value.get("session_id").is_some_and(Value::is_null)
            || value.get("control_epoch").is_some_and(Value::is_null)
        {
            return Err(PeerError::InvalidResponse);
        }
        let observed = match (reply.session_id, reply.control_epoch) {
            (None, None) => None,
            (Some(session_id), Some(control_epoch))
                if v4(session_id) && (1..=MAX_EPOCH).contains(&control_epoch) =>
            {
                if value.get("session_id").and_then(Value::as_str)
                    != Some(session_id.to_string().as_str())
                {
                    return Err(PeerError::InvalidResponse);
                }
                Some(SourcePeerLineage {
                    incarnation_id: reply.incarnation_id,
                    session_id,
                    control_epoch,
                })
            }
            _ => return Err(PeerError::InvalidResponse),
        };
        if known.is_some_and(|known| observed.as_ref() != Some(known)) {
            return Err(PeerError::InvalidResponse);
        }
        Ok(Self(reply))
    }
    pub fn confirmation_id(&self) -> Uuid {
        self.0.confirmation_id
    }
    pub fn incarnation_id(&self) -> Uuid {
        self.0.incarnation_id
    }
    pub fn retirement_confirmation(
        &self,
        session: &SourcePeerSession,
    ) -> Result<String, PeerError> {
        use sha2::{Digest, Sha256};
        if self.0.reference != session.reference || self.0.request_id != session.request_id {
            return Err(PeerError::InvalidResponse);
        }
        let identity = serde_json::to_vec(&json!({
            "reference":self.0.reference,"request":self.0.request_id,
            "incarnation":self.0.incarnation_id,"session":self.0.session_id,
            "epoch":self.0.control_epoch,"confirmation":self.0.confirmation_id,
        }))
        .map_err(|_| PeerError::InvalidResponse)?;
        let mut digest = Sha256::new();
        digest.update(b"plurx.receiver.source-end-confirmation.v1\0");
        digest.update(identity);
        Ok(format!("{:x}", digest.finalize()))
    }
}
fn v4(id: Uuid) -> bool {
    !id.is_nil() && id.get_version_num() == 4 && id.get_variant() == uuid::Variant::RFC4122
}

impl PeerConnection {
    /// One dedicated pinned cleanup exchange. Timeouts retain the caller's
    /// obligation; they never synthesize an End acknowledgement or retry.
    pub async fn file_end(
        &mut self,
        credential: &Secret,
        viewer_hash: &str,
        session: &SourcePeerSession,
        known: Option<&SourcePeerLineage>,
    ) -> Result<SourceEndReceipt, PeerError> {
        if self.verified_endpoint.is_none()
            || viewer_hash.len() != 64
            || !viewer_hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(PeerError::InvalidResponse);
        }
        let body = session.end_body(known)?;
        tokio::time::timeout(SOURCE_END_DEADLINE, async {
            let mut auth = HeaderValue::from_str(&format!("CinemaShare {}", credential.expose()))
                .map_err(|_| PeerError::InvalidResponse)?;
            auth.set_sensitive(true);
            let mut viewer =
                HeaderValue::from_str(viewer_hash).map_err(|_| PeerError::InvalidResponse)?;
            viewer.set_sensitive(true);
            let request = Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/sharing/v1/items/{}/files/{}/sessions/{}/end",
                    session.reference.item_id.as_str(),
                    session.reference.file_id.as_str(),
                    session.request_id
                ))
                .header(header::HOST, &self.host)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json")
                .header(header::AUTHORIZATION, auth)
                .header("cinemashare-viewer", viewer)
                .header(
                    crate::sharing::receiver_presentation::RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::RECEIVER_HEADER_VALUE,
                )
                .header(
                    crate::sharing::receiver_presentation::DOLBY_VISION_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::DOLBY_VISION_RECEIVER_HEADER_VALUE,
                )
                .header(
                    crate::sharing::receiver_presentation::SPLIT_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::SPLIT_RECEIVER_HEADER_VALUE,
                )
                .header(
                    crate::sharing::receiver_presentation::PROCESSED_UPGRADE_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::PROCESSED_UPGRADE_RECEIVER_HEADER_VALUE,
                )
                .body(Body::from(body))
                .map_err(|_| PeerError::InvalidResponse)?;
            self.sender
                .ready()
                .await
                .map_err(|_| PeerError::Unavailable)?;
            let response = self
                .sender
                .send_request(request)
                .await
                .map_err(|_| PeerError::Unavailable)?;
            let status = response.status();
            let retry_after = response.headers().get(header::RETRY_AFTER).cloned();
            let bytes = axum::body::to_bytes(
                Body::new(
                    response
                        .into_body()
                        .map_err(|_| std::io::Error::other("sharing peer cleanup body")),
                ),
                MAX_REPLY,
            )
            .await
            .map_err(|_| PeerError::InvalidResponse)?;
            if status == StatusCode::UNAUTHORIZED {
                return Err(PeerError::Authentication);
            }
            if status == StatusCode::UPGRADE_REQUIRED {
                return Err(PeerError::ProtocolUnsupported);
            }
            if status != StatusCode::OK {
                return Err(crate::sharing_client::peer_status_refusal(
                    status,
                    retry_after.as_ref(),
                ));
            }
            SourceEndReceipt::parse(&bytes, session, known)
        })
        .await
        .map_err(|_| PeerError::Unavailable)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plurx_core::sharing_catalogue_details::FileRevision;

    #[test]
    fn sharing_cleanup_endpoint_refresh_binds_exact_import_lineage_even_after_disable() {
        use plurx_core::{
            sharing::ImportSummary,
            sharing_catalogue::SharedReference,
            sharing_receiver_sessions::{
                ReceiverProducerKind, ReceiverSessionIntent, RemoteSourceRecipe,
            },
            store::sharing_catalogue::ReceiverCatalogueScope,
        };
        let mut import = ImportSummary {
            id: Uuid::new_v4(),
            source_server_id: Uuid::new_v4(),
            catalogue_epoch: Uuid::new_v4(),
            source_name: "Source".into(),
            claim_id: Uuid::new_v4(),
            remote_grant_id: Some(Uuid::new_v4()),
            state: "disabled".into(),
            assignment_generation: 3,
            lifecycle_generation: 2,
            endpoint_generation: 4,
            observed_endpoint_revision: Some(7),
            endpoints: Vec::new(),
        };
        let scope = ReceiverCatalogueScope {
            import_id: import.id,
            source_server_id: import.source_server_id,
            catalogue_epoch: import.catalogue_epoch,
            lifecycle_generation: import.lifecycle_generation,
            assignment_generation: 1,
            endpoint_generation: 1,
            claim_id: import.claim_id,
            remote_grant_id: import.remote_grant_id.expect("grant"),
            libraries: vec![SourceId::parse("1").expect("library")],
        };
        let reference = SharedReference {
            import_id: import.id,
            server_id: import.source_server_id,
            catalogue_epoch: import.catalogue_epoch,
            library_id: scope.libraries[0].clone(),
            item_id: SourceId::parse("2").expect("item"),
        };
        let intent = ReceiverSessionIntent {
            scope,
            user_id: 1,
            login_hash: "a".repeat(64),
            source_position_ms: 0,
            recipe: RemoteSourceRecipe {
                kind: ReceiverProducerKind::RemoteSource,
                version: 1,
                reference,
                lifecycle_generation: import.lifecycle_generation,
                file_id: SourceId::parse("3").expect("file"),
                file_revision: FileRevision::parse(&"b".repeat(64)).expect("revision"),
                source_request_id: Uuid::new_v4(),
                parent_login_hash: "a".repeat(64),
                request_json: "{}".into(),
            },
        };
        assert!(
            cleanup_import_matches(&import, &intent),
            "disable and endpoint edits cannot strand owed End"
        );
        import.lifecycle_generation += 1;
        assert!(
            cleanup_import_matches(&import, &intent),
            "disable advances lifecycle but retains the original claim and grant"
        );
        import.lifecycle_generation -= 1;
        for changed in ["source", "epoch", "grant", "claim", "import"] {
            let mut foreign = import.clone();
            match changed {
                "source" => foreign.source_server_id = Uuid::new_v4(),
                "epoch" => foreign.catalogue_epoch = Uuid::new_v4(),
                "grant" => foreign.remote_grant_id = Some(Uuid::new_v4()),
                "claim" => foreign.claim_id = Uuid::new_v4(),
                _ => foreign.id = Uuid::new_v4(),
            }
            assert!(
                !cleanup_import_matches(&foreign, &intent),
                "foreign {changed} refused"
            );
        }
    }

    fn fixture() -> (SourcePeerSession, SourcePeerLineage, Value) {
        let reference = SourcePlaybackTarget {
            server_id: Uuid::new_v4(),
            catalogue_epoch: Uuid::new_v4(),
            library_id: SourceId::parse("0").expect("valid cleanup fixture"),
            item_id: SourceId::parse("9007199254740993").expect("valid cleanup fixture"),
            file_id: SourceId::parse("9223372036854775807").expect("valid cleanup fixture"),
            revision: FileRevision::parse(&"a".repeat(64)).expect("valid cleanup fixture"),
        };
        let request_id = Uuid::new_v4();
        let original = json!({"reference":reference,"session":{
            "request_id":request_id,"playback_id":"original-client",
            "quality":"1080p","start_seconds":0,"caps":{"hevc":false},
            "subtitle_stream":3
        }});
        let session = SourcePeerSession::new(
            reference.clone(),
            &serde_json::to_vec(&original).expect("valid cleanup fixture"),
        )
        .expect("valid cleanup fixture");
        let lineage = SourcePeerLineage {
            incarnation_id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            control_epoch: 7,
        };
        let reply = json!({"reference":reference,"request_id":request_id,
            "incarnation_id":lineage.incarnation_id,"session_id":lineage.session_id,
            "control_epoch":lineage.control_epoch,"state":"settled",
            "confirmation_id":Uuid::new_v4(),"settled":true});
        (session, lineage, reply)
    }

    #[test]
    fn source_end_retains_complete_private_recipe_and_requires_exact_lineage() {
        let (session, lineage, reply) = fixture();
        let body: Value = serde_json::from_slice(
            &session
                .end_body(Some(&lineage))
                .expect("valid cleanup fixture"),
        )
        .expect("valid cleanup fixture");
        assert_eq!(body["session"], session.session);
        assert_eq!(body["session"]["subtitle_stream"], 3);
        assert_eq!(body["incarnation_id"], json!(lineage.incarnation_id));
        let bytes = serde_json::to_vec(&reply).expect("valid cleanup fixture");
        let receipt = SourceEndReceipt::parse(&bytes, &session, Some(&lineage))
            .expect("valid cleanup fixture");
        assert_eq!(receipt.incarnation_id(), lineage.incarnation_id);
        assert_eq!(
            receipt.confirmation_id().to_string(),
            reply["confirmation_id"]
                .as_str()
                .expect("valid cleanup fixture")
        );
        for field in [
            "request_id",
            "incarnation_id",
            "session_id",
            "confirmation_id",
        ] {
            let mut changed = reply.clone();
            changed[field] = json!(if field == "confirmation_id" {
                Uuid::nil()
            } else {
                Uuid::new_v4()
            });
            assert!(
                SourceEndReceipt::parse(
                    &serde_json::to_vec(&changed).expect("valid cleanup fixture"),
                    &session,
                    Some(&lineage)
                )
                .is_err(),
                "{field}"
            );
        }
        let mut changed = reply.clone();
        changed["reference"]["revision"] = json!("b".repeat(64));
        assert!(SourceEndReceipt::parse(
            &serde_json::to_vec(&changed).expect("valid cleanup fixture"),
            &session,
            Some(&lineage)
        )
        .is_err());
    }

    #[test]
    fn source_end_rejects_ambiguous_or_unsettled_replies_and_allows_lost_start() {
        let (session, lineage, reply) = fixture();
        for (key, value) in [
            ("settled", json!(false)),
            ("state", json!("retiring")),
            ("control_epoch", json!(0)),
            ("control_epoch", json!(MAX_EPOCH + 1)),
            (
                "session_id",
                json!(lineage.session_id.to_string().to_uppercase()),
            ),
            ("session_id", Value::Null),
            ("control_epoch", Value::Null),
            ("unexpected", json!(true)),
        ] {
            let mut changed = reply.clone();
            changed[key] = value;
            assert!(
                SourceEndReceipt::parse(
                    &serde_json::to_vec(&changed).expect("valid cleanup fixture"),
                    &session,
                    None
                )
                .is_err(),
                "{key}"
            );
        }
        let bytes = serde_json::to_string(&reply).expect("valid cleanup fixture");
        let mut changed_reference = reply.clone();
        changed_reference["reference"]["server_id"] =
            json!(session.reference.server_id.to_string().to_uppercase());
        assert!(SourceEndReceipt::parse(
            &serde_json::to_vec(&changed_reference).expect("valid cleanup fixture"),
            &session,
            None
        )
        .is_err());
        let duplicate = format!("{{\"settled\":true,{}", &bytes[1..]);
        assert!(SourceEndReceipt::parse(duplicate.as_bytes(), &session, None).is_err());
        assert!(
            SourceEndReceipt::parse(format!("{bytes} {{}}").as_bytes(), &session, None).is_err()
        );
        assert!(SourceEndReceipt::parse(&vec![b' '; MAX_REPLY + 1], &session, None).is_err());
        let mut pending = reply.clone();
        pending
            .as_object_mut()
            .expect("valid cleanup fixture")
            .remove("session_id");
        pending
            .as_object_mut()
            .expect("valid cleanup fixture")
            .remove("control_epoch");
        assert!(SourceEndReceipt::parse(
            &serde_json::to_vec(&pending).expect("valid cleanup fixture"),
            &session,
            None
        )
        .is_ok());
        assert!(SourceEndReceipt::parse(
            &serde_json::to_vec(&pending).expect("valid cleanup fixture"),
            &session,
            Some(&lineage)
        )
        .is_err());
        pending["session_id"] = json!(lineage.session_id);
        assert!(SourceEndReceipt::parse(
            &serde_json::to_vec(&pending).expect("valid cleanup fixture"),
            &session,
            None
        )
        .is_err());
    }
}

// Authenticated live metadata from the original retained Source session. This
// receipt is neither physical settlement nor a receiver publication grant.
pub struct SourceStatusReceipt {
    response: Option<StartResponse>,
    direct: Option<SourceDirectStart>,
}
impl SourceStatusReceipt {
    /// The receiver's own Status parse, unchanged, for a test that checks
    /// what any receiver reads a Source's answer as.
    #[cfg(any(test, feature = "test-support"))]
    pub fn parse_for_test(
        bytes: &[u8],
        session: &SourcePeerSession,
        known: &SourcePeerLineage,
    ) -> Result<Self, PeerError> {
        Self::parse_with_receiver(bytes, session, known, true)
    }
    #[cfg(test)]
    fn parse(
        bytes: &[u8],
        session: &SourcePeerSession,
        known: &SourcePeerLineage,
    ) -> Result<Self, PeerError> {
        Self::parse_with_receiver(bytes, session, known, false)
    }
    fn parse_with_receiver(
        bytes: &[u8],
        session: &SourcePeerSession,
        known: &SourcePeerLineage,
        receiver_affirmed: bool,
    ) -> Result<Self, PeerError> {
        if session.is_direct() {
            let decoded = crate::sharing::direct_wire::DecodedSourceDirectStart::parse(
                bytes,
                &session.reference,
            )
            .map_err(|_| PeerError::InvalidResponse)?;
            let (_, incarnation, direct) = decoded.into_parts();
            if &SourcePeerLineage::from_direct(incarnation, &direct)? != known {
                return Err(PeerError::InvalidResponse);
            }
            return Ok(Self {
                response: None,
                direct: Some(direct),
            });
        }
        let decoded =
            crate::sharing::start_decode::decode_source_start_response(bytes, &session.reference)
                .map_err(|_| PeerError::InvalidResponse)?;
        let (_, incarnation, response) = decoded.into_parts();
        if &SourcePeerLineage::from_start(incarnation, &response)? != known
            || !crate::sharing::receiver_presentation::response_presentable(
                &response,
                crate::sharing::receiver_presentation::client_supports_range(
                    &session.session.to_string(),
                ),
                receiver_affirmed,
            )
        {
            return Err(PeerError::InvalidResponse);
        }
        Ok(Self {
            response: Some(response),
            direct: None,
        })
    }
    pub fn response(&self) -> Option<&StartResponse> {
        self.response.as_ref()
    }
    pub fn direct(&self) -> Option<&SourceDirectStart> {
        self.direct.as_ref()
    }
}
impl PeerConnection {
    // Dedicated fixed-path POST; a terminal cleanup envelope cannot satisfy it.
    pub async fn file_status(
        &mut self,
        credential: &Secret,
        viewer_hash: &str,
        session: &SourcePeerSession,
        known: &SourcePeerLineage,
    ) -> Result<SourceStatusReceipt, PeerError> {
        if self.verified_endpoint.is_none()
            || viewer_hash.len() != 64
            || !viewer_hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(PeerError::InvalidResponse);
        }
        let body = session.end_body(Some(known))?;
        tokio::time::timeout_at(self.sender.head_deadline(Duration::from_secs(10)), async {
            let mut auth = HeaderValue::from_str(&format!("CinemaShare {}", credential.expose()))
                .map_err(|_| PeerError::InvalidResponse)?;
            auth.set_sensitive(true);
            let mut viewer =
                HeaderValue::from_str(viewer_hash).map_err(|_| PeerError::InvalidResponse)?;
            viewer.set_sensitive(true);
            let request = Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/sharing/v1/items/{}/files/{}/sessions/{}/status",
                    session.reference.item_id.as_str(),
                    session.reference.file_id.as_str(),
                    session.request_id
                ))
                .header(header::HOST, &self.host)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json")
                .header(header::AUTHORIZATION, auth)
                .header("cinemashare-viewer", viewer)
                .header(
                    crate::sharing::receiver_presentation::RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::RECEIVER_HEADER_VALUE,
                )
                .header(
                    crate::sharing::receiver_presentation::DOLBY_VISION_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::DOLBY_VISION_RECEIVER_HEADER_VALUE,
                )
                .header(
                    crate::sharing::receiver_presentation::SPLIT_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::SPLIT_RECEIVER_HEADER_VALUE,
                )
                .header(
                    crate::sharing::receiver_presentation::PROCESSED_UPGRADE_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::PROCESSED_UPGRADE_RECEIVER_HEADER_VALUE,
                )
                .body(Body::from(body))
                .map_err(|_| PeerError::InvalidResponse)?;
            self.sender
                .ready()
                .await
                .map_err(|_| PeerError::Unavailable)?;
            let response = self.live_exchange(request, false).await?;
            let status = response.status();
            let retry_after = response.headers().get(header::RETRY_AFTER).cloned();
            let bytes = axum::body::to_bytes(
                Body::new(
                    response
                        .into_body()
                        .map_err(|_| std::io::Error::other("sharing peer status body")),
                ),
                if status == StatusCode::OK {
                    4 * 1024 * 1024
                } else {
                    MAX_REPLY
                },
            )
            .await
            .map_err(|_| PeerError::InvalidResponse)?;
            if status == StatusCode::UNAUTHORIZED {
                return Err(PeerError::Authentication);
            }
            if status == StatusCode::UPGRADE_REQUIRED {
                return Err(PeerError::ProtocolUnsupported);
            }
            if status != StatusCode::OK {
                return Err(crate::sharing_client::peer_status_refusal(
                    status,
                    retry_after.as_ref(),
                ));
            }
            SourceStatusReceipt::parse_with_receiver(&bytes, session, known, true)
        })
        .await
        .map_err(|_| PeerError::Unavailable)?
    }
}
#[cfg(test)]
mod status_tests {
    use super::*;
    fn fixture() -> (SourcePeerSession, SourcePeerLineage, Value) {
        let reference = SourcePlaybackTarget {
            server_id: Uuid::new_v4(),
            catalogue_epoch: Uuid::new_v4(),
            library_id: SourceId::parse("0").expect("library"),
            item_id: SourceId::parse("9007199254740993").expect("item"),
            file_id: SourceId::parse("0").expect("file"),
            revision: plurx_core::sharing_catalogue_details::FileRevision::parse(&"a".repeat(64))
                .expect("revision"),
        };
        let lineage = SourcePeerLineage {
            incarnation_id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            control_epoch: 7,
        };
        let wrapper = json!({"reference":reference,"session":{"request_id":Uuid::new_v4(),"playback_id":"original","start":30.0,"copy":true}});
        let session = SourcePeerSession::new(
            reference.clone(),
            &serde_json::to_vec(&wrapper).expect("request"),
        )
        .expect("session");
        let mut response:StartResponse=serde_json::from_value(json!({
            "session_id":lineage.session_id,"playlist_url":format!("/api/v1/hls/{}/index.m3u8",lineage.session_id),
            "duration_ms":100000,"start_seconds":30.0,"media_origin_ms":0,"height":720,"encoder":"copy","vod":true,
            "ladder":[],"plan_notes":[]
        })).expect("actual response DTO");
        response.control = plurxd_playback::playback_control::ControlBootstrap::new(
            &lineage.session_id.to_string(),
            &lineage.incarnation_id.to_string(),
            7,
            plurxd_playback::playback_control::VOD_LEASE_TIMEOUT_MS,
        );
        let value = json!({"reference":reference,"incarnation_id":lineage.incarnation_id,"response":response});
        (session, lineage, value)
    }
    #[test]
    fn source_status_requires_current_complete_exact_lineage() {
        let (session, known, value) = fixture();
        let encode = |v: &Value| serde_json::to_vec(v).expect("wire response");
        let receipt =
            SourceStatusReceipt::parse(&encode(&value), &session, &known).expect("actual shape");
        assert_eq!(
            receipt.response().expect("HLS status").session_id,
            known.session_id.to_string()
        );
        for key in ["incarnation_id", "session_id", "control_epoch"] {
            let mut foreign = known.clone();
            match key {
                "incarnation_id" => foreign.incarnation_id = Uuid::new_v4(),
                "session_id" => foreign.session_id = Uuid::new_v4(),
                _ => foreign.control_epoch += 1,
            }
            assert!(
                SourceStatusReceipt::parse(&encode(&value), &session, &foreign).is_err(),
                "{key}"
            );
        }
        let mut drift = value.clone();
        drift["reference"]["catalogue_epoch"] = json!(Uuid::new_v4());
        assert!(SourceStatusReceipt::parse(&encode(&drift), &session, &known).is_err());
        let mut drift = value.clone();
        drift["response"]["media_origin_ms"] = json!(1);
        assert!(SourceStatusReceipt::parse(&encode(&drift), &session, &known).is_err());
        let cleanup = json!({"reference":session.reference,"request_id":session.request_id,"incarnation_id":known.incarnation_id,"state":"settled"});
        assert!(SourceStatusReceipt::parse(&encode(&cleanup), &session, &known).is_err());
    }
}

/// Inclusive offsets on immutable files. The presence of this field is the
/// Receiver's resource_range_v1 affirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceRange {
    pub start: u64,
    pub end: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceContentRange {
    Partial { start: u64, end: u64, total: u64 },
    Unsatisfiable { total: u64 },
}

impl ResourceRange {
    pub fn allowed(resource: &plurx_core::sharing_resources::SharingHlsResource) -> bool {
        use plurx_core::sharing_resources::SharingHlsResourceKind as Kind;
        matches!(
            resource.kind(),
            Kind::Init | Kind::ChildInit { .. } | Kind::MediaSegment | Kind::ChildSegment { .. }
        )
    }

    pub fn valid(self) -> bool {
        self.end.is_none_or(|end| end >= self.start)
    }

    pub fn resolve(self, total: u64) -> ResourceContentRange {
        if !self.valid() || self.start >= total {
            return ResourceContentRange::Unsatisfiable { total };
        }
        ResourceContentRange::Partial {
            start: self.start,
            end: self.end.unwrap_or(u64::MAX).min(total - 1),
            total,
        }
    }
}

impl ResourceContentRange {
    pub fn header(self) -> String {
        match self {
            Self::Partial { start, end, total } => format!("bytes {start}-{end}/{total}"),
            Self::Unsatisfiable { total } => format!("bytes */{total}"),
        }
    }
    pub fn status(self) -> StatusCode {
        match self {
            Self::Partial { .. } => StatusCode::PARTIAL_CONTENT,
            Self::Unsatisfiable { .. } => StatusCode::RANGE_NOT_SATISFIABLE,
        }
    }
    pub fn length(self) -> u64 {
        match self {
            Self::Partial { start, end, .. } => end - start + 1,
            Self::Unsatisfiable { .. } => 0,
        }
    }

    fn verify(
        headers: &axum::http::HeaderMap,
        request: ResourceRange,
        status: StatusCode,
    ) -> Result<Self, PeerError> {
        let text = single_header(headers, "content-range")?;
        let total = text
            .rsplit_once('/')
            .and_then(|(_, total)| total.parse::<u64>().ok())
            .ok_or(PeerError::InvalidResponse)?;
        let range = request.resolve(total);
        if total == 0
            || total > 256 * 1024 * 1024
            || range.status() != status
            || range.header() != text
        {
            return Err(PeerError::InvalidResponse);
        }
        Ok(range)
    }
}

/// Validated Source response facts. This value does not authorize a B reader;
/// that requires the original receiver login and its exact delivery grant.
pub struct SourcePeerResource {
    pub content_range: Option<ResourceContentRange>,
    lineage: SourcePeerLineage,
    pub body: Body,
    pub length: u64,
    pub mime: &'static str,
    pub etag: Option<String>,
    pub subtitle_complete: Option<bool>,
    pub subtitle_absent: bool,
}
impl SourcePeerResource {
    const MAX_REOPENS: u8 = 2;

    /// Keep the client response open across lost upstream connections. Each
    /// reopen goes through the Receiver actor's normal admission and head
    /// checks. Never splice an unverified offset or a different representation.
    /// Silence exhausts the downstream no-progress budget too. Only a
    /// reported transport interruption or premature EOF can trigger a reopen.
    pub fn with_resume<F, Fut, E>(mut self, reopen: F) -> Self
    where
        F: FnMut(ResourceRange) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<Self, E>> + Send + 'static,
    {
        let Some(etag) = self.etag.clone() else {
            return self;
        };
        if self.length == 0 || etag.starts_with("W/") {
            return self;
        }
        let (start, end, total) = match self.content_range {
            Some(ResourceContentRange::Partial { start, end, total }) => (start, end, total),
            Some(ResourceContentRange::Unsatisfiable { .. }) => return self,
            None => (0, self.length - 1, self.length),
        };
        let lineage = self.lineage.clone();
        let mime = self.mime;
        let body = self.body;
        self.body = Body::from_stream(futures_util::stream::try_unfold(
            (body, start, Self::MAX_REOPENS, reopen, lineage, etag),
            move |(mut body, mut offset, mut attempts, mut reopen, lineage, etag)| async move {
                loop {
                    let Some(frame) = body.frame().await else {
                        return Ok(None);
                    };
                    match frame {
                        Ok(frame) => {
                            let data = frame
                                .into_data()
                                .map_err(|_| std::io::Error::other("unexpected trailers"))?;
                            offset += data.len() as u64;
                            return Ok(Some((
                                data,
                                (body, offset, attempts, reopen, lineage, etag),
                            )));
                        }
                        Err(error) => {
                            let mut cause: &(dyn std::error::Error + 'static) = &error;
                            while let Some(next) = cause.source() {
                                cause = next;
                            }
                            if attempts == 0
                                || offset > end
                                || !cause.is::<body_relay::Interrupted>()
                            {
                                return Err(std::io::Error::other(error));
                            }
                        }
                    }
                    attempts -= 1;
                    drop(body);
                    let range = ResourceRange {
                        start: offset,
                        end: Some(end),
                    };
                    let next = reopen(range)
                        .await
                        .map_err(|_| std::io::Error::other("sharing resume refused"))?;
                    if next.content_range != Some(range.resolve(total))
                        || next.length != end - offset + 1
                        || next.mime != mime
                        || next.etag.as_ref() != Some(&etag)
                        || next.lineage != lineage
                    {
                        return Err(std::io::Error::other(
                            "sharing resume representation changed",
                        ));
                    }
                    body = next.body;
                }
            },
        ));
        self
    }
}

#[derive(Clone)]
pub struct SourceResourceHead {
    pub supports_range: bool,
    content_range: Option<ResourceContentRange>,
    lineage: SourcePeerLineage,
    length: u64,
    mime: &'static str,
    etag: Option<String>,
    playlist: bool,
    subtitle_complete: Option<bool>,
    subtitle_absent: bool,
}
fn single_header<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Result<&'a str, PeerError> {
    let mut values = headers.get_all(name).iter();
    let value = values.next().ok_or(PeerError::InvalidResponse)?;
    if values.next().is_some() {
        return Err(PeerError::InvalidResponse);
    }
    value.to_str().map_err(|_| PeerError::InvalidResponse)
}
impl SourceResourceHead {
    pub fn with_body(self, body: Body) -> SourcePeerResource {
        SourcePeerResource {
            content_range: self.content_range,
            lineage: self.lineage,
            body,
            length: self.length,
            mime: self.mime,
            etag: self.etag,
            subtitle_complete: self.subtitle_complete,
            subtitle_absent: self.subtitle_absent,
        }
    }
    #[cfg(test)]
    fn parse(
        headers: &axum::http::HeaderMap,
        session: &SourcePeerSession,
        known: &SourcePeerLineage,
        resource: &plurx_core::sharing_resources::SharingHlsResource,
    ) -> Result<Self, PeerError> {
        Self::parse_range(headers, session, known, resource, None)
    }

    fn parse_range(
        headers: &axum::http::HeaderMap,
        session: &SourcePeerSession,
        known: &SourcePeerLineage,
        resource: &plurx_core::sharing_resources::SharingHlsResource,
        content_range: Option<ResourceContentRange>,
    ) -> Result<Self, PeerError> {
        use plurx_core::sharing_resources::{
            SharingHlsResourceKind as Kind, MAX_SHARING_PLAYLIST_BYTES,
        };
        let expected = [
            (
                "cinemashare-reference",
                serde_json::to_string(&session.reference)
                    .map_err(|_| PeerError::InvalidResponse)?,
            ),
            ("cinemashare-request-id", session.request_id.to_string()),
            (
                "cinemashare-incarnation-id",
                known.incarnation_id.to_string(),
            ),
            ("cinemashare-session-id", known.session_id.to_string()),
            ("cinemashare-control-epoch", known.control_epoch.to_string()),
            ("cinemashare-resource", resource.as_str().to_owned()),
        ];
        for (name, value) in expected {
            if single_header(headers, name)? != value {
                return Err(PeerError::InvalidResponse);
            }
        }
        if headers.contains_key(header::TRANSFER_ENCODING)
            || headers.contains_key(header::CONTENT_ENCODING)
            || single_header(headers, "cache-control")? != "no-store"
        {
            return Err(PeerError::InvalidResponse);
        }
        let length_text = single_header(headers, "content-length")?;
        let length = length_text
            .parse::<u64>()
            .map_err(|_| PeerError::InvalidResponse)?;
        let cached = resource.cached_subtitle_revision().is_some();
        let (subtitle_complete, subtitle_absent) = if cached {
            let complete = match single_header(headers, "x-plurx-subtitle-complete")? {
                "true" => true,
                "false" => false,
                _ => return Err(PeerError::InvalidResponse),
            };
            let absent = match single_header(headers, "x-plurx-subtitle-absent")? {
                "true" => true,
                "false" => false,
                _ => return Err(PeerError::InvalidResponse),
            };
            if absent != (length == 0) || absent && complete {
                return Err(PeerError::InvalidResponse);
            }
            (Some(complete), absent)
        } else {
            (None, false)
        };
        if (!cached
            && length == 0
            && !matches!(
                content_range,
                Some(ResourceContentRange::Unsatisfiable { .. })
            ))
            || length.to_string() != length_text
            || content_range.is_some_and(|range| range.length() != length)
            || content_range.is_none() && headers.contains_key(header::CONTENT_RANGE)
        {
            return Err(PeerError::InvalidResponse);
        }
        let (mime, maximum, playlist, file) = match resource.kind() {
            Kind::Master
            | Kind::Index
            | Kind::Video
            | Kind::SubtitlePlaylist { .. }
            | Kind::ChildPlaylist { .. } => (
                "application/vnd.apple.mpegurl",
                MAX_SHARING_PLAYLIST_BYTES as u64,
                true,
                false,
            ),
            Kind::ChildInit {
                role: plurx_core::sharing_resources::SharingHlsRole::Audio,
            } => ("audio/mp4", 256 * 1024 * 1024, false, true),
            Kind::ChildSegment {
                role: plurx_core::sharing_resources::SharingHlsRole::Audio,
            } => ("audio/iso.segment", 256 * 1024 * 1024, false, true),
            Kind::Init | Kind::ChildInit { .. } => ("video/mp4", 256 * 1024 * 1024, false, true),
            Kind::MediaSegment | Kind::ChildSegment { .. } => {
                ("video/iso.segment", 256 * 1024 * 1024, false, true)
            }
            Kind::SubtitleSegment { .. } => ("text/vtt", 2 * 1024 * 1024, false, false),
        };
        if length > maximum || single_header(headers, "content-type")? != mime {
            return Err(PeerError::InvalidResponse);
        }
        let etag = if file {
            let value = single_header(headers, "etag")?;
            if value.is_empty()
                || value.len() > 512
                || !value.is_ascii()
                || value.bytes().any(|b| b <= b' ' || b == 127)
            {
                return Err(PeerError::InvalidResponse);
            }
            Some(value.to_owned())
        } else {
            if headers.contains_key("etag") {
                return Err(PeerError::InvalidResponse);
            }
            None
        };
        Ok(Self {
            supports_range: false,
            content_range,
            lineage: known.clone(),
            length,
            mime,
            etag,
            playlist,
            subtitle_complete,
            subtitle_absent,
        })
    }
}
impl PeerConnection {
    pub async fn file_resource(
        self,
        credential: &Secret,
        viewer_hash: &str,
        session: &SourcePeerSession,
        known: &SourcePeerLineage,
        resource: &plurx_core::sharing_resources::SharingHlsResource,
    ) -> Result<SourcePeerResource, PeerError> {
        self.file_resource_range(credential, viewer_hash, session, known, resource, None)
            .await
    }

    pub async fn file_resource_range(
        self,
        credential: &Secret,
        viewer_hash: &str,
        session: &SourcePeerSession,
        known: &SourcePeerLineage,
        resource: &plurx_core::sharing_resources::SharingHlsResource,
        range: Option<ResourceRange>,
    ) -> Result<SourcePeerResource, PeerError> {
        let (head, body) = self
            .resource_parts(credential, viewer_hash, session, known, resource, range)
            .await?;
        Ok(head.with_body(body))
    }
    pub(super) async fn resource_parts(
        mut self,
        credential: &Secret,
        viewer_hash: &str,
        session: &SourcePeerSession,
        known: &SourcePeerLineage,
        resource: &plurx_core::sharing_resources::SharingHlsResource,
        range: Option<ResourceRange>,
    ) -> Result<(SourceResourceHead, Body), PeerError> {
        if self.verified_endpoint.is_none()
            || viewer_hash.len() != 64
            || !viewer_hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(PeerError::InvalidResponse);
        }
        let mut value: Value = serde_json::from_slice(&session.end_body(Some(known))?)
            .map_err(|_| PeerError::InvalidResponse)?;
        value["resource"] = json!(resource.as_str());
        if let Some(range) = range {
            if !range.valid() || !ResourceRange::allowed(resource) {
                return Err(PeerError::InvalidResponse);
            }
            value["range"] = json!(range);
        }
        let body = serde_json::to_vec(&value).map_err(|_| PeerError::InvalidResponse)?;
        if body.len() > 128 * 1024 {
            return Err(PeerError::InvalidResponse);
        }
        let deadline = self.sender.head_deadline(Duration::from_secs(30));
        let response = tokio::time::timeout_at(deadline, async {
            let mut auth = HeaderValue::from_str(&format!("CinemaShare {}", credential.expose()))
                .map_err(|_| PeerError::InvalidResponse)?;
            auth.set_sensitive(true);
            let mut viewer =
                HeaderValue::from_str(viewer_hash).map_err(|_| PeerError::InvalidResponse)?;
            viewer.set_sensitive(true);
            let request = Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/sharing/v1/items/{}/files/{}/sessions/{}/resources",
                    session.reference.item_id.as_str(),
                    session.reference.file_id.as_str(),
                    session.request_id
                ))
                .header(header::HOST, &self.host)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, auth)
                .header("cinemashare-viewer", viewer)
                .header(
                    crate::sharing::receiver_presentation::RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::RECEIVER_HEADER_VALUE,
                )
                .header(
                    crate::sharing::receiver_presentation::DOLBY_VISION_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::DOLBY_VISION_RECEIVER_HEADER_VALUE,
                )
                .header(
                    crate::sharing::receiver_presentation::SPLIT_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::SPLIT_RECEIVER_HEADER_VALUE,
                )
                .header(
                    crate::sharing::receiver_presentation::PROCESSED_UPGRADE_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::PROCESSED_UPGRADE_RECEIVER_HEADER_VALUE,
                )
                .body(Body::from(body))
                .map_err(|_| PeerError::InvalidResponse)?;
            self.sender
                .ready()
                .await
                .map_err(|_| PeerError::Unavailable)?;
            self.live_exchange(request, range.is_some()).await
        })
        .await
        .map_err(|_| PeerError::Unavailable)??;
        match response.status() {
            StatusCode::OK if range.is_none() => {}
            StatusCode::PARTIAL_CONTENT | StatusCode::RANGE_NOT_SATISFIABLE if range.is_some() => {}
            StatusCode::OK | StatusCode::PARTIAL_CONTENT | StatusCode::RANGE_NOT_SATISFIABLE => {
                return Err(PeerError::InvalidResponse)
            }
            StatusCode::TOO_MANY_REQUESTS => {
                return Err(PeerError::Busy {
                    retry_after_secs: peer_retry_after_secs(
                        response.headers().get(header::RETRY_AFTER),
                    ),
                })
            }
            StatusCode::UNAUTHORIZED => return Err(PeerError::Authentication),
            StatusCode::UPGRADE_REQUIRED => return Err(PeerError::ProtocolUnsupported),
            status => {
                return Err(crate::sharing_client::peer_status_refusal(
                    status,
                    response.headers().get(header::RETRY_AFTER),
                ))
            }
        }
        let content_range = range
            .map(|request| {
                ResourceContentRange::verify(response.headers(), request, response.status())
            })
            .transpose()?;
        let head = SourceResourceHead::parse_range(
            response.headers(),
            session,
            known,
            resource,
            content_range,
        )?;
        let body = if head.playlist {
            let bytes =
                collect_playlist_head(Body::new(response.into_body()), head.length, deadline)
                    .await?;
            plurx_core::sharing_resources::validate_sharing_playlist(resource, &bytes)
                .map_err(|_| PeerError::InvalidResponse)?;
            // Single-use sockets join here. A pooled stream releases its own guard.
            self.finish_one_shot().await;
            Body::from(bytes)
        } else {
            bounded_resource_body(self, Body::new(response.into_body()), head.length, deadline)
        };
        Ok((head, body))
    }
}

/// A playlist must be validated in full before B can publish a client head.
/// Keep that admission work inside the original exchange budget. There is
/// no equivalent collection or total deadline on a streaming response.
async fn collect_playlist_head(
    incoming: Body,
    length: u64,
    deadline: tokio::time::Instant,
) -> Result<axum::body::Bytes, PeerError> {
    let body = bounded_resource_body((), incoming, length, deadline);
    tokio::time::timeout_at(deadline, axum::body::to_bytes(body, length as usize))
        .await
        .map_err(|_| PeerError::Unavailable)?
        .map_err(|_| PeerError::Unavailable)
}

fn bounded_resource_body<O: Send + Unpin + 'static>(
    peer: O,
    incoming: Body,
    length: u64,
    deadline: tokio::time::Instant,
) -> Body {
    relay_body(
        owned_body(peer, incoming, Some(length)),
        BodyBounds {
            head_deadline: deadline,
            idle: direct::DIRECT_BODY_IDLE,
        },
        |_| {},
    )
}

#[cfg(test)]
pub(super) mod resource_tests {
    use super::*;
    /// A real Hyper client and a short-writing HTTP/1 Source. Read the
    /// request off the wire before sending the head, then cut the socket
    /// without completing the advertised Content-Length.
    struct Segment {
        session: SourcePeerSession,
        lineage: SourcePeerLineage,
        headers: axum::http::HeaderMap,
        total: u64,
    }

    impl Segment {
        fn new(total: u64) -> Arc<Self> {
            let (session, lineage, _, mut headers) = fixture();
            headers.insert(
                "cinemashare-resource",
                "seg00001.m4s".parse().expect("path"),
            );
            headers.insert(
                header::CONTENT_TYPE,
                "video/iso.segment".parse().expect("mime"),
            );
            headers.insert(header::ETAG, "\"segment-v1\"".parse().expect("tag"));
            Arc::new(Self {
                session,
                lineage,
                headers,
                total,
            })
        }

        async fn open(
            self: Arc<Self>,
            range: Option<ResourceRange>,
            cut: u64,
            shaped: bool,
        ) -> Result<SourcePeerResource, PeerError> {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut peer, mut server) = wire_peer().await;
            peer.verified_endpoint = Some(Endpoint {
                ipv4: "100.64.0.1".parse().expect("fixture address"),
                ipv6: None,
                ts_fqdn: "source.fixture.ts.net".into(),
                port: 443,
                spki_sha256: "a".repeat(64),
            });
            peer.persistence = range.is_some();
            let mut headers = self.headers.clone();
            let total = self.total;
            tokio::spawn(async move {
                let mut request = Vec::new();
                let input = loop {
                    let count = server.read_buf(&mut request).await.expect("read request");
                    assert_ne!(count, 0);
                    if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        if let Ok(value) = serde_json::from_slice::<Value>(&request[end + 4..]) {
                            break value;
                        }
                    }
                };
                assert_eq!(input.get("range").cloned(), range.map(|range| json!(range)));
                let (start, length, status) = match range {
                    Some(range) => {
                        let resolved = range.resolve(total);
                        headers.insert(
                            header::CONTENT_RANGE,
                            resolved.header().parse().expect("range"),
                        );
                        (range.start, resolved.length(), resolved.status())
                    }
                    None => (0, total, StatusCode::OK),
                };
                headers.insert(header::CONTENT_LENGTH, length.into());
                let mut head = format!("HTTP/1.1 {status}\r\n");
                for (name, value) in &headers {
                    head.push_str(&format!("{name}: {}\r\n", value.to_str().expect("header")));
                }
                head.push_str("\r\n");
                server
                    .write_all(head.as_bytes())
                    .await
                    .expect("response head");
                let start_time = tokio::time::Instant::now();
                let mut offset = start;
                let limit = (start + length).min(cut);
                while offset < limit {
                    let next = (offset + 62_500).min(limit);
                    if shaped {
                        // 10,000,000 bits/s, one 62,500-byte burst per 50 ms.
                        tokio::time::sleep_until(
                            start_time + Duration::from_nanos((next - start) * 800),
                        )
                        .await;
                    }
                    let bytes: Vec<u8> = (offset..next).map(|i| (i % 251) as u8).collect();
                    if server.write_all(&bytes).await.is_err() {
                        return;
                    }
                    offset = next;
                }
            });
            let resource = plurx_core::sharing_resources::SharingHlsResource::parse("seg00001.m4s")
                .expect("segment");
            peer.file_resource_range(
                &Secret::from_cleartext("fixture credential"),
                &"b".repeat(64),
                &self.session,
                &self.lineage,
                &resource,
                range,
            )
            .await
        }
    }

    async fn verify_bytes(mut body: Body, mut offset: u64, end: u64) {
        while let Some(frame) = body.frame().await {
            let bytes = frame
                .expect("continuous client response")
                .into_data()
                .expect("data");
            assert!(bytes.len() <= 64 * 1024);
            assert!(
                bytes
                    .iter()
                    .enumerate()
                    .all(|(i, b)| *b == ((offset + i as u64) % 251) as u8),
                "gap or overlap at {offset}"
            );
            offset += bytes.len() as u64;
        }
        assert_eq!(offset, end);
    }

    #[tokio::test(start_paused = true)]
    async fn shared_playlist_progress_cannot_extend_client_head_admission() {
        let started = tokio::time::Instant::now();
        let bytes =
            collect_playlist_head(Body::from("#EXTM3U"), 7, started + Duration::from_secs(30))
                .await
                .expect("prompt playlist");
        assert_eq!(bytes, "#EXTM3U");
        let paced = futures_util::stream::unfold(0, |index| async move {
            if index == 3 {
                return None;
            }
            tokio::time::sleep(Duration::from_secs(12)).await;
            Some((Ok::<_, std::io::Error>("x"), index + 1))
        });
        let result = collect_playlist_head(
            Body::from_stream(paced),
            3,
            started + Duration::from_secs(30),
        )
        .await;
        assert!(matches!(result, Err(PeerError::Unavailable)));
        assert!(started.elapsed() < Duration::from_secs(31));
    }

    #[tokio::test(start_paused = true)]
    async fn shared_segment_silence_ends_the_response_without_reopening() {
        use futures_util::StreamExt;
        let (_, lineage, _, _) = fixture();
        let data = futures_util::stream::iter([Ok::<_, std::io::Error>("first")])
            .chain(futures_util::stream::pending());
        let started = tokio::time::Instant::now();
        let resource = SourcePeerResource {
            body: bounded_resource_body(
                (),
                Body::from_stream(data),
                10,
                started + Duration::from_secs(30),
            ),
            length: 10,
            content_range: None,
            lineage,
            mime: "video/iso.segment",
            etag: Some("immutable".into()),
            subtitle_complete: None,
            subtitle_absent: false,
        };
        let mut body = resource
            .with_resume(
                |_| -> std::future::Ready<Result<SourcePeerResource, PeerError>> {
                    panic!("idle expiry must not restart the downstream idle budget")
                },
            )
            .body;
        assert_eq!(
            body.frame()
                .await
                .expect("first frame")
                .expect("data")
                .into_data()
                .expect("bytes"),
            "first"
        );
        assert!(body.frame().await.expect("idle failure").is_err());
        assert!(started.elapsed() >= Duration::from_secs(30));
    }

    #[tokio::test(start_paused = true)]
    async fn shared_segment_64_mib_at_ten_mbps_finishes() {
        let total = 64 * 1024 * 1024;
        let start = tokio::time::Instant::now();
        let response = Segment::new(total)
            .open(None, total, true)
            .await
            .expect("head");
        verify_bytes(response.body, 0, total).await;
        assert!(start.elapsed() >= Duration::from_nanos(total * 800));
    }

    #[tokio::test]
    async fn shared_segment_sixty_mb_resumes_at_ninety_percent() {
        let total = 60_000_000;
        let cut = total * 9 / 10;
        let source = Segment::new(total);
        let initial = source.clone().open(None, cut, false).await.expect("head");
        let resumed = initial.with_resume(move |range| {
            assert_eq!(
                range,
                ResourceRange {
                    start: cut,
                    end: Some(total - 1)
                }
            );
            source.clone().open(Some(range), total, false)
        });
        assert_eq!(resumed.length, total);
        verify_bytes(resumed.body, 0, total).await;
    }

    #[tokio::test]
    async fn shared_segment_partial_resume_requires_exact_validator_and_has_a_limit() {
        let source = Segment::new(1024);
        let demand = ResourceRange {
            start: 100,
            end: Some(300),
        };
        let initial = source
            .clone()
            .open(Some(demand), 225, false)
            .await
            .expect("partial");
        assert_eq!(initial.content_range, Some(demand.resolve(1024)));
        let retry = source.clone();
        let resumed = initial.with_resume(move |range| {
            assert_eq!(
                range,
                ResourceRange {
                    start: 225,
                    end: Some(300)
                }
            );
            retry.clone().open(Some(range), 1024, false)
        });
        verify_bytes(resumed.body, 100, 301).await;

        let initial = source.clone().open(None, 17, false).await.expect("head");
        let retry = source.clone();
        let resumed = initial.with_resume(move |range| {
            let next = retry.clone().open(Some(range), 1024, false);
            async move {
                let mut reply = next.await?;
                reply.etag = Some("\"different\"".into());
                Ok::<_, PeerError>(reply)
            }
        });
        assert!(resumed.body.collect().await.is_err());

        let initial = source.clone().open(None, 17, false).await.expect("head");
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let attempts = calls.clone();
        let resumed = initial.with_resume(move |range| {
            attempts.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            source.clone().open(Some(range), range.start + 1, false)
        });
        assert!(resumed.body.collect().await.is_err());
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn shared_segment_unsatisfiable_range_keeps_total_and_has_no_body() {
        let demand = ResourceRange {
            start: 1024,
            end: None,
        };
        let response = Segment::new(1024)
            .open(Some(demand), 1024, false)
            .await
            .expect("416");
        assert_eq!(
            response.content_range,
            Some(ResourceContentRange::Unsatisfiable { total: 1024 })
        );
        assert_eq!(response.length, 0);
        assert!(response
            .body
            .collect()
            .await
            .expect("empty")
            .to_bytes()
            .is_empty());
    }

    #[test]
    fn shared_range_rejects_ambiguous_or_mismatched_heads() {
        let range = ResourceRange {
            start: 10,
            end: None,
        };
        let mut headers = axum::http::HeaderMap::new();
        for value in [
            "bytes 0-99/100",
            "bytes 10-98/100",
            "bytes 10-99/0100",
            "bytes 10-99/*",
            "bytes 10-99/999999999",
        ] {
            headers.insert(header::CONTENT_RANGE, value.parse().expect("header"));
            assert!(
                ResourceContentRange::verify(&headers, range, StatusCode::PARTIAL_CONTENT).is_err()
            );
        }
        headers.insert(
            header::CONTENT_RANGE,
            "bytes 10-99/100".parse().expect("header"),
        );
        assert!(ResourceContentRange::verify(&headers, range, StatusCode::OK).is_err());
        headers.append(
            header::CONTENT_RANGE,
            "bytes 10-99/100".parse().expect("header"),
        );
        assert!(
            ResourceContentRange::verify(&headers, range, StatusCode::PARTIAL_CONTENT).is_err()
        );
    }

    async fn wire_peer() -> (PeerConnection, tokio::io::DuplexStream) {
        let (client, server) = tokio::io::duplex(4096);
        (
            PeerConnection::from_stream(client, "body-framing-fixture".into())
                .await
                .expect("actual Hyper driver"),
            server,
        )
    }
    #[tokio::test]
    async fn shared_persistence_handshake_and_truncated_playlist() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for negotiated in [false, true] {
            let (mut peer, mut server) = wire_peer().await;
            peer.verified_endpoint = Some(Endpoint {
                ipv4: "100.64.0.1".parse().unwrap(),
                ipv6: None,
                ts_fqdn: "source.fixture.ts.net".into(),
                port: 443,
                spki_sha256: "a".repeat(64),
            });
            let (session, known, _, mut headers) = fixture();
            let expected = SharingIdentity {
                server_id: session.reference.server_id,
                catalogue_epoch: session.reference.catalogue_epoch,
                created_at_ms: 0,
            };
            let features = if negotiated {
                vec![persistence::FEATURE]
            } else {
                vec![]
            };
            let identity =
                json!({"server_id":expected.server_id, "catalogue_epoch":expected.catalogue_epoch,
                "protocol_min":1,"protocol_max":1,"features":features,"name":"fixture"})
                .to_string();
            let resource =
                plurx_core::sharing_resources::SharingHlsResource::parse("index.m3u8").unwrap();
            headers.remove("etag");
            headers.insert("cinemashare-resource", resource.as_str().parse().unwrap());
            headers.insert(
                "content-type",
                HeaderValue::from_static("application/vnd.apple.mpegurl"),
            );
            let serving = tokio::spawn(async move {
                let mut request = [0; 4096];
                let n = server.read(&mut request).await.unwrap();
                assert!(std::str::from_utf8(&request[..n])
                    .unwrap()
                    .starts_with("GET /sharing/v1/identity "));
                server.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{identity}",identity.len()).as_bytes()).await.unwrap();
                let n = server.read(&mut request).await.unwrap();
                let text = std::str::from_utf8(&request[..n]).unwrap();
                assert_eq!(
                    text.contains("x-plurx-receiver-persistence: v1"),
                    negotiated
                );
                let mut reply = "HTTP/1.1 200 OK\r\n".to_owned();
                for (name, value) in headers.iter() {
                    reply.push_str(&format!("{}: {}\r\n", name, value.to_str().unwrap()));
                }
                reply.push_str("\r\n#EXTM3U\n");
                server.write_all(reply.as_bytes()).await.unwrap();
                server.shutdown().await.unwrap();
            });
            peer.verify_identity(&expected).await.unwrap();
            let contact = persistence::Contact::default();
            peer.observe_answers(&contact);
            let result = peer
                .file_resource(
                    &Secret::from_cleartext("fixture credential"),
                    &"b".repeat(64),
                    &session,
                    &known,
                    &resource,
                )
                .await;
            serving.await.unwrap();
            assert!(contact.last_authenticated_at().is_some());
            assert!(contact.last_progress_at().is_none());
            // T2 bounds both legacy and negotiated playlist bodies.
            assert!(matches!(result, Err(PeerError::Unavailable)));
        }
    }

    #[tokio::test]
    async fn sharing_resource_http_429_preserves_bounded_retry_and_other_refusals() {
        for (status, retry_after, expected) in [
            (StatusCode::TOO_MANY_REQUESTS, None, Some(1)),
            (StatusCode::TOO_MANY_REQUESTS, Some("3"), Some(3)),
            (StatusCode::TOO_MANY_REQUESTS, Some("invalid"), Some(1)),
            (StatusCode::TOO_MANY_REQUESTS, Some("99999"), Some(10)),
            (
                StatusCode::TOO_MANY_REQUESTS,
                Some("99999999999999999999999999"),
                Some(1),
            ),
            // A Source whose own authority is unknown answers 503 with
            // Retry-After: unavailable (never busy); a plain 503 is a refusal.
            (StatusCode::SERVICE_UNAVAILABLE, Some("3"), None),
            (StatusCode::SERVICE_UNAVAILABLE, None, None),
            (StatusCode::UNAUTHORIZED, Some("3"), None),
            (StatusCode::UPGRADE_REQUIRED, Some("3"), None),
        ] {
            let (mut peer, server) = wire_peer().await;
            // This fixture exercises HTTP response decoding only. The real
            // pinned Source/B fixture separately proves authenticated transport.
            peer.verified_endpoint = Some(Endpoint {
                ipv4: "100.64.0.1".parse().expect("fixture address"),
                ipv6: None,
                ts_fqdn: "source.fixture.ts.net".into(),
                port: 443,
                spki_sha256: "a".repeat(64),
            });
            let serving = tokio::spawn(async move {
                let service = hyper::service::service_fn(move |_request| async move {
                    let mut response = axum::http::Response::builder().status(status);
                    if let Some(retry_after) = retry_after {
                        response = response.header(header::RETRY_AFTER, retry_after);
                    }
                    Ok::<_, std::convert::Infallible>(
                        response
                            .body(Body::from(
                                "untrusted peer prose is not a client retry message",
                            ))
                            .expect("fixture response"),
                    )
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(server), service)
                    .await;
            });
            let (session, known, resource, _) = fixture();
            let error = match peer
                .file_resource(
                    &Secret::from_cleartext("fixture credential"),
                    &"b".repeat(64),
                    &session,
                    &known,
                    &resource,
                )
                .await
            {
                Ok(_) => panic!("an HTTP refusal cannot produce resource data"),
                Err(error) => error,
            };
            if let Some(expected) = expected {
                assert!(
                    matches!(error, PeerError::Busy { retry_after_secs } if retry_after_secs == expected),
                    "{retry_after:?}: {error:?}"
                );
            } else {
                assert!(
                    match error {
                        PeerError::Authentication => status == StatusCode::UNAUTHORIZED,
                        PeerError::ProtocolUnsupported => status == StatusCode::UPGRADE_REQUIRED,
                        PeerError::Unavailable => {
                            status == StatusCode::SERVICE_UNAVAILABLE && retry_after.is_some()
                        }
                        PeerError::Rejected(actual) => {
                            actual == status
                                && !(status == StatusCode::SERVICE_UNAVAILABLE
                                    && retry_after.is_some())
                        }
                        _ => false,
                    },
                    "a genuine refusal must not become resource busy: {error:?}"
                );
            }
            tokio::time::timeout(Duration::from_secs(5), serving)
                .await
                .expect("actual HTTP fixture driver closes")
                .expect("HTTP fixture joined");
        }
    }
    /// Regression (M4 Air, 2026-11-23 16:06:36Z): the decision and catalogue
    /// reads' generic request turned the ingress's typed 429 into a plain
    /// refusal, dropping its Retry-After. Over actual HTTP decoding it is
    /// `Busy` with the Source's own wait; an untyped 429 is busy after the default wait.
    #[tokio::test]
    async fn sharing_catalogue_request_http_429_with_retry_after_is_busy() {
        for (status, retry_after) in [
            (StatusCode::TOO_MANY_REQUESTS, Some("3")),
            (StatusCode::TOO_MANY_REQUESTS, None),
            (StatusCode::SERVICE_UNAVAILABLE, Some("3")),
        ] {
            let (mut peer, server) = wire_peer().await;
            let serving = tokio::spawn(async move {
                let service = hyper::service::service_fn(move |_request| async move {
                    let mut response = axum::http::Response::builder().status(status);
                    if let Some(retry_after) = retry_after {
                        response = response.header(header::RETRY_AFTER, retry_after);
                    }
                    Ok::<_, std::convert::Infallible>(
                        response.body(Body::from("busy")).expect("fixture response"),
                    )
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(server), service)
                    .await;
            });
            let error = match peer
                .catalogue_libraries(&Secret::from_cleartext("fixture credential"))
                .await
            {
                Ok(_) => panic!("an HTTP refusal cannot produce libraries"),
                Err(error) => error,
            };
            match (status, retry_after) {
                (StatusCode::TOO_MANY_REQUESTS, Some(_)) => assert!(
                    matches!(
                        error,
                        PeerError::Busy {
                            retry_after_secs: 3
                        }
                    ),
                    "{error:?}"
                ),
                (StatusCode::TOO_MANY_REQUESTS, None) => assert!(
                    matches!(
                        error,
                        PeerError::Busy {
                            retry_after_secs: 1
                        }
                    ),
                    "{error:?}"
                ),
                _ => assert!(matches!(error, PeerError::Unavailable), "{error:?}"),
            }
            drop(peer);
            tokio::time::timeout(Duration::from_secs(5), serving)
                .await
                .expect("actual HTTP fixture driver closes")
                .expect("HTTP fixture joined");
        }
    }
    /// Regression (M4 Air, 2026-11-22 22:15:30Z): the ingress's full credit
    /// pool answered a status renewal 429 with `Retry-After`, and the status
    /// client turned it into a refusal that retired a live session. Over the
    /// actual HTTP decoding: typed busy is `Busy` with the Source's wait.
    #[tokio::test]
    async fn sharing_status_http_429_with_retry_after_is_busy_not_a_refusal() {
        for (status, retry_after) in [
            (StatusCode::TOO_MANY_REQUESTS, Some("3")),
            (StatusCode::TOO_MANY_REQUESTS, None),
            (StatusCode::SERVICE_UNAVAILABLE, Some("3")),
        ] {
            let (mut peer, server) = wire_peer().await;
            peer.verified_endpoint = Some(Endpoint {
                ipv4: "100.64.0.1".parse().expect("fixture address"),
                ipv6: None,
                ts_fqdn: "source.fixture.ts.net".into(),
                port: 443,
                spki_sha256: "a".repeat(64),
            });
            let serving = tokio::spawn(async move {
                let service = hyper::service::service_fn(move |_request| async move {
                    let mut response = axum::http::Response::builder().status(status);
                    if let Some(retry_after) = retry_after {
                        response = response.header(header::RETRY_AFTER, retry_after);
                    }
                    Ok::<_, std::convert::Infallible>(
                        response.body(Body::from("busy")).expect("fixture response"),
                    )
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(server), service)
                    .await;
            });
            let (session, known, _, _) = fixture();
            let error = match peer
                .file_status(
                    &Secret::from_cleartext("fixture credential"),
                    &"b".repeat(64),
                    &session,
                    &known,
                )
                .await
            {
                Ok(_) => panic!("an HTTP refusal cannot produce a status receipt"),
                Err(error) => error,
            };
            match (status, retry_after) {
                (StatusCode::TOO_MANY_REQUESTS, Some(_)) => assert!(
                    matches!(
                        error,
                        PeerError::Busy {
                            retry_after_secs: 3
                        }
                    ),
                    "{error:?}"
                ),
                (StatusCode::TOO_MANY_REQUESTS, None) => assert!(
                    matches!(
                        error,
                        PeerError::Busy {
                            retry_after_secs: 1
                        }
                    ),
                    "{error:?}"
                ),
                _ => assert!(matches!(error, PeerError::Unavailable), "{error:?}"),
            }
            drop(peer);
            tokio::time::timeout(Duration::from_secs(5), serving)
                .await
                .expect("actual HTTP fixture driver closes")
                .expect("HTTP fixture joined");
        }
    }
    #[tokio::test]
    async fn source_resource_body_bounds_frames_bytes_and_original_deadline() {
        let data = vec![b'x'; 3 * 64 * 1024 + 17];
        let (peer, _server) = wire_peer().await;
        let mut body = bounded_resource_body(
            peer,
            Body::from(data.clone()),
            data.len() as u64,
            tokio::time::Instant::now() + Duration::from_secs(5),
        );
        let mut received = Vec::new();
        let mut frames = 0;
        while let Some(frame) = body.frame().await {
            let bytes = frame.expect("bounded body").into_data().expect("data");
            assert!(bytes.len() <= 64 * 1024);
            received.extend_from_slice(&bytes);
            frames += 1;
        }
        assert_eq!(received, data);
        assert_eq!(frames, 4);
        for expected in [data.len() as u64 - 1, data.len() as u64 + 1] {
            let (peer, _server) = wire_peer().await;
            let body = bounded_resource_body(
                peer,
                Body::from(data.clone()),
                expected,
                tokio::time::Instant::now() + Duration::from_secs(5),
            );
            assert!(
                body.collect().await.is_err(),
                "exact declared length {expected}"
            );
        }
        let (peer, _server) = wire_peer().await;
        let body = bounded_resource_body(
            peer,
            Body::from(data.clone()),
            data.len() as u64,
            tokio::time::Instant::now(),
        );
        assert!(
            body.collect().await.is_err(),
            "even immediately ready bytes cannot rescue a late head"
        );
        let (peer, _server) = wire_peer().await;
        let frames =
            futures_util::stream::iter([Ok::<_, std::convert::Infallible>(hyper::body::Frame::<
                axum::body::Bytes,
            >::trailers(
                axum::http::HeaderMap::new(),
            ))]);
        let body = bounded_resource_body(
            peer,
            Body::new(http_body_util::StreamBody::new(frames)),
            0,
            tokio::time::Instant::now() + Duration::from_secs(5),
        );
        assert!(
            body.collect().await.is_err(),
            "closed resource representation has no trailers"
        );
    }
    pub(in crate::sharing_client) fn fixture() -> (
        SourcePeerSession,
        SourcePeerLineage,
        plurx_core::sharing_resources::SharingHlsResource,
        axum::http::HeaderMap,
    ) {
        use plurx_core::{sharing::SourceId, sharing_catalogue_details::FileRevision};
        let reference = SourcePlaybackTarget {
            server_id: Uuid::new_v4(),
            catalogue_epoch: Uuid::new_v4(),
            library_id: SourceId::parse("1").expect("library"),
            item_id: SourceId::parse("9007199254740993").expect("item"),
            file_id: SourceId::parse("9223372036854775807").expect("file"),
            revision: FileRevision::parse(&"a".repeat(64)).expect("revision"),
        };
        let request_id = Uuid::new_v4();
        let session=SourcePeerSession::new(reference.clone(),&serde_json::to_vec(&json!({"reference":reference,"session":{"request_id":request_id,"playback_id":"original-player","quality":"1080p","start_seconds":0,"caps":{"hevc":false}}})).expect("request")).expect("session");
        let known = SourcePeerLineage {
            incarnation_id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            control_epoch: 7,
        };
        let resource =
            plurx_core::sharing_resources::SharingHlsResource::parse("init.mp4").expect("resource");
        let mut headers = axum::http::HeaderMap::new();
        for (name, value) in [
            (
                "cinemashare-reference",
                serde_json::to_string(&reference).expect("reference"),
            ),
            ("cinemashare-request-id", request_id.to_string()),
            (
                "cinemashare-incarnation-id",
                known.incarnation_id.to_string(),
            ),
            ("cinemashare-session-id", known.session_id.to_string()),
            ("cinemashare-control-epoch", known.control_epoch.to_string()),
            ("cinemashare-resource", resource.as_str().to_owned()),
            ("content-length", "8192".into()),
            ("content-type", "video/mp4".into()),
            ("etag", "immutable-file-8192".into()),
            ("cache-control", "no-store".into()),
        ] {
            headers.insert(
                axum::http::HeaderName::from_bytes(name.as_bytes()).expect("name"),
                value.parse().expect("value"),
            );
        }
        (session, known, resource, headers)
    }
    #[test]
    fn cached_caption_resource_keeps_complete_absent_and_exact_source_lineage() {
        let (session, known, _, mut headers) = fixture();
        let resource = plurx_core::sharing_resources::SharingHlsResource::parse(
            "subs/0/cached-source-ready.vtt",
        )
        .expect("cached caption fixture");
        headers.insert(
            "cinemashare-resource",
            resource.as_str().parse().expect("cached caption fixture"),
        );
        headers.insert(
            "content-type",
            "text/vtt".parse().expect("cached caption fixture"),
        );
        headers.remove("etag");
        headers.insert(
            "x-plurx-subtitle-complete",
            "true".parse().expect("cached caption fixture"),
        );
        headers.insert(
            "x-plurx-subtitle-absent",
            "false".parse().expect("cached caption fixture"),
        );
        let ready = SourceResourceHead::parse(&headers, &session, &known, &resource)
            .expect("cached caption fixture");
        assert_eq!(ready.subtitle_complete, Some(true));
        assert!(!ready.subtitle_absent);
        headers.insert(
            "content-length",
            "0".parse().expect("cached caption fixture"),
        );
        headers.insert(
            "x-plurx-subtitle-complete",
            "false".parse().expect("cached caption fixture"),
        );
        headers.insert(
            "x-plurx-subtitle-absent",
            "true".parse().expect("cached caption fixture"),
        );
        assert!(
            SourceResourceHead::parse(&headers, &session, &known, &resource)
                .expect("cached caption fixture")
                .subtitle_absent
        );
        headers.insert(
            "cinemashare-session-id",
            Uuid::new_v4()
                .to_string()
                .parse()
                .expect("cached caption fixture"),
        );
        assert!(SourceResourceHead::parse(&headers, &session, &known, &resource).is_err());
    }

    #[test]
    fn source_resource_echo_requires_exact_lineage_single_headers_and_closed_representation() {
        let (session, known, resource, headers) = fixture();
        let parsed =
            SourceResourceHead::parse(&headers, &session, &known, &resource).expect("exact head");
        assert_eq!(parsed.length, 8192);
        for (name, value) in [
            ("cinemashare-request-id", Uuid::new_v4().to_string()),
            ("cinemashare-incarnation-id", Uuid::new_v4().to_string()),
            ("cinemashare-session-id", Uuid::new_v4().to_string()),
            ("cinemashare-control-epoch", "8".into()),
            ("cinemashare-resource", "seg00000.m4s".into()),
            ("content-length", "08192".into()),
            ("content-length", "0".into()),
            ("content-length", (256_u64 * 1024 * 1024 + 1).to_string()),
            ("content-type", "application/octet-stream".into()),
            ("cache-control", "public".into()),
            ("etag", "".into()),
        ] {
            let mut changed = headers.clone();
            changed.insert(
                axum::http::HeaderName::from_bytes(name.as_bytes()).expect("name"),
                value.parse().expect("value"),
            );
            assert!(
                SourceResourceHead::parse(&changed, &session, &known, &resource).is_err(),
                "{name}"
            );
        }
        for name in [
            "cinemashare-reference",
            "cinemashare-resource",
            "content-length",
            "content-type",
            "etag",
        ] {
            let mut changed = headers.clone();
            changed.append(
                axum::http::HeaderName::from_bytes(name.as_bytes()).expect("name"),
                headers[name].clone(),
            );
            assert!(
                SourceResourceHead::parse(&changed, &session, &known, &resource).is_err(),
                "duplicate {name}"
            );
        }
        for name in ["transfer-encoding", "content-encoding"] {
            let mut changed = headers.clone();
            changed.insert(
                axum::http::HeaderName::from_bytes(name.as_bytes()).expect("name"),
                "identity".parse().expect("value"),
            );
            assert!(
                SourceResourceHead::parse(&changed, &session, &known, &resource).is_err(),
                "{name}"
            );
        }
        let mut changed = headers;
        let mut reference = serde_json::to_value(&session.reference).expect("reference");
        reference["revision"] = json!("b".repeat(64));
        changed.insert(
            "cinemashare-reference",
            serde_json::to_string(&reference)
                .expect("reference")
                .parse()
                .expect("header"),
        );
        assert!(SourceResourceHead::parse(&changed, &session, &known, &resource).is_err());
    }
}

/// B's bounded, closed copy of one Source VOD observation. Text fields are
/// short machine vocabulary, never prose; numbers are the same bounds the
/// Source applied before publishing. Neither a Local session identity nor a
/// numeric Source file identity can be represented.
#[derive(Clone, Debug, PartialEq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct SharedVodStatus {
    pub active_encode_milli_realtime: Option<u32>,
    pub active_encode_age_ms: Option<u32>,
    pub active_encode_active_ms: Option<u32>,
    pub active_encode_segments: Option<u32>,
    pub active_encode_candidate_id: Option<plurx_core::playback::candidate::CandidateId>,
    pub target_height: i64,
    pub encoder: String,
    pub tone_map_peak_nits: Option<u32>,
    pub tone_map_peak_source: Option<String>,
    pub playlist_shape: String,
    pub producer_state: String,
    pub producer_hold: Option<String>,
    pub producer_decision: Option<String>,
    pub control_demand: Option<String>,
    pub reported_position_ms: Option<i64>,
    pub client_runway_ms: Option<i64>,
    pub render_state: Option<String>,
    pub server_ready_state: String,
    pub server_ready_anchor_ms: Option<i64>,
    pub server_ready_end_ms: Option<i64>,
    pub server_ready_seconds: Option<f64>,
    pub server_next_ready_start_ms: Option<i64>,
    pub server_next_ready_end_ms: Option<i64>,
    pub published_end_ms: Option<i64>,
    pub ready_ahead_end_ms: Option<i64>,
    pub fetched_end_ms: i64,
    pub fetched_segment: Option<i64>,
    pub ahead_seconds: Option<i64>,
    pub materialized_segments: u64,
    pub planned_segments: u64,
    pub materialized_bytes: u64,
    pub planned_bytes: u64,
    pub working_set_bytes: u64,
    pub working_set_budget_bytes: u64,
    pub completed_cache_bytes: u64,
    pub admitted: bool,
    pub delivered_bytes: i64,
    pub delivered_bps: Option<i64>,
    pub delivered_idle_ms: i64,
    pub http_wait_count: u64,
    pub http_wait_oldest_ms: Option<i64>,
    pub http_wait_segment: Option<i64>,
    pub status_generated_unix_ms: i64,
    pub suspended: bool,
    #[serde(rename = "final")]
    pub final_: bool,
}
fn status_token(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 32
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}
impl SharedVodStatus {
    pub fn is_valid(&self) -> bool {
        const MAX_SAFE: i64 = 9_007_199_254_740_991;
        let safe = |value: i64| (0..=MAX_SAFE).contains(&value);
        (1..=16_384).contains(&self.target_height)
            && self
                .server_ready_seconds
                .is_none_or(|value| value.is_finite() && value >= 0.0)
            && safe(self.delivered_bytes)
            && self.delivered_bps.is_none_or(safe)
            && safe(self.delivered_idle_ms)
            && safe(self.fetched_end_ms)
            && safe(self.status_generated_unix_ms)
            && [
                self.reported_position_ms,
                self.client_runway_ms,
                self.server_ready_anchor_ms,
                self.server_ready_end_ms,
                self.server_next_ready_start_ms,
                self.server_next_ready_end_ms,
                self.published_end_ms,
                self.ready_ahead_end_ms,
                self.fetched_segment,
                self.ahead_seconds,
                self.http_wait_oldest_ms,
                self.http_wait_segment,
            ]
            .into_iter()
            .flatten()
            .all(safe)
            && [
                Some(self.encoder.as_str()),
                Some(self.playlist_shape.as_str()),
                Some(self.producer_state.as_str()),
                self.producer_hold.as_deref(),
                self.producer_decision.as_deref(),
                self.control_demand.as_deref(),
                self.render_state.as_deref(),
                Some(self.server_ready_state.as_str()),
                self.tone_map_peak_source.as_deref(),
            ]
            .into_iter()
            .flatten()
            .all(status_token)
            && [
                self.materialized_segments,
                self.planned_segments,
                self.materialized_bytes,
                self.planned_bytes,
                self.working_set_bytes,
                self.working_set_budget_bytes,
                self.completed_cache_bytes,
                self.http_wait_count,
            ]
            .into_iter()
            .all(|value| value <= MAX_SAFE as u64)
    }
}

/// The exact echo every Source session operation reply must carry.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OperationEcho {
    reference: SourcePlaybackTarget,
    #[serde(deserialize_with = "canonical_uuid")]
    request_id: Uuid,
    #[serde(deserialize_with = "canonical_uuid")]
    incarnation_id: Uuid,
    #[serde(deserialize_with = "canonical_uuid")]
    session_id: Uuid,
    control_epoch: i64,
}
/// Split a bounded reply into its exact echo and its one payload member.
fn operation_reply(
    bytes: &[u8],
    session: &SourcePeerSession,
    known: &SourcePeerLineage,
    payloads: &[&str],
) -> Result<(String, Value), PeerError> {
    if bytes.is_empty() || bytes.len() > MAX_REPLY {
        return Err(PeerError::InvalidResponse);
    }
    let mut decoder = serde_json::Deserializer::from_slice(bytes);
    let value = crate::sharing::decision_wire::bounded_decision_value(&mut decoder)
        .map_err(|_| PeerError::InvalidResponse)?;
    decoder.end().map_err(|_| PeerError::InvalidResponse)?;
    let mut object = match value {
        Value::Object(object) => object,
        _ => return Err(PeerError::InvalidResponse),
    };
    let present: Vec<&str> = payloads
        .iter()
        .copied()
        .filter(|key| object.contains_key(*key))
        .collect();
    let [payload] = present.as_slice() else {
        return Err(PeerError::InvalidResponse);
    };
    let payload = (*payload).to_owned();
    let member = object.remove(&payload).ok_or(PeerError::InvalidResponse)?;
    let expected_reference =
        serde_json::to_value(&session.reference).map_err(|_| PeerError::InvalidResponse)?;
    if object.get("reference") != Some(&expected_reference)
        || object.get("session_id").and_then(Value::as_str)
            != Some(known.session_id.to_string().as_str())
        || object.get("incarnation_id").and_then(Value::as_str)
            != Some(known.incarnation_id.to_string().as_str())
    {
        return Err(PeerError::InvalidResponse);
    }
    let echo: OperationEcho =
        serde_json::from_value(Value::Object(object)).map_err(|_| PeerError::InvalidResponse)?;
    if echo.reference != session.reference
        || echo.request_id != session.request_id
        || echo.incarnation_id != known.incarnation_id
        || echo.session_id != known.session_id
        || echo.control_epoch != known.control_epoch
    {
        return Err(PeerError::InvalidResponse);
    }
    Ok((payload, member))
}

/// Authenticated live VOD metrics for the retained Source session. Neither a
/// readiness grant nor an activity renewal.
pub struct SourceVodStatusReceipt(SharedVodStatus);
impl SourceVodStatusReceipt {
    pub fn parse(
        bytes: &[u8],
        session: &SourcePeerSession,
        known: &SourcePeerLineage,
    ) -> Result<Self, PeerError> {
        let (_, status) = operation_reply(bytes, session, known, &["status"])?;
        let status: SharedVodStatus =
            serde_json::from_value(status).map_err(|_| PeerError::InvalidResponse)?;
        if !status.is_valid() {
            return Err(PeerError::InvalidResponse);
        }
        Ok(Self(status))
    }
    pub fn into_status(self) -> SharedVodStatus {
        self.0
    }
}

/// One Source control outcome, checked against the exact Source tuple and the
/// request that was actually sent. B rebinds it before any client sees it.
pub struct SourceControlReceipt(
    Result<
        plurxd_playback::playback_control::ControlResponseV1,
        crate::sharing::control_wire::SharedControlRefusal,
    >,
);
impl SourceControlReceipt {
    pub fn parse(
        bytes: &[u8],
        session: &SourcePeerSession,
        known: &SourcePeerLineage,
        sent: &plurxd_playback::playback_control::ControlRequestV1,
    ) -> Result<Self, PeerError> {
        let (payload, member) = operation_reply(bytes, session, known, &["response", "refusal"])?;
        if payload == "refusal" {
            let refusal: crate::sharing::control_wire::SharedControlRefusal =
                serde_json::from_value(member).map_err(|_| PeerError::InvalidResponse)?;
            if !refusal.is_valid() {
                return Err(PeerError::InvalidResponse);
            }
            return Ok(Self(Err(refusal)));
        }
        let response: plurxd_playback::playback_control::ControlResponseV1 =
            serde_json::from_value(member).map_err(|_| PeerError::InvalidResponse)?;
        let relay = plurxd_playback::playback_control::ControlRelayRequest {
            session_id: known.session_id.to_string(),
            generation: known.incarnation_id.to_string(),
            expected_owner_node_id: "source".to_owned(),
            expected_owner_epoch: known.control_epoch,
            deadline_unix_ms: 0,
            control: sent.clone(),
        };
        if sent.generation != relay.generation
            || i64::try_from(sent.control_epoch).ok() != Some(known.control_epoch)
            || !response.is_valid_for(&relay)
            || matches!(
                response.action,
                plurxd_playback::playback_control::ControlAction::Prepare { .. }
            )
        {
            return Err(PeerError::InvalidResponse);
        }
        Ok(Self(Ok(response)))
    }
    pub fn into_outcome(
        self,
    ) -> Result<
        plurxd_playback::playback_control::ControlResponseV1,
        crate::sharing::control_wire::SharedControlRefusal,
    > {
        self.0
    }
}

impl SourcePeerSession {
    fn operation_body(
        &self,
        known: &SourcePeerLineage,
        control: Option<&plurxd_playback::playback_control::ControlRequestV1>,
    ) -> Result<Vec<u8>, PeerError> {
        let mut value: Value = serde_json::from_slice(&self.end_body(Some(known))?)
            .map_err(|_| PeerError::InvalidResponse)?;
        if let Some(control) = control {
            value["control"] =
                serde_json::to_value(control).map_err(|_| PeerError::InvalidResponse)?;
        }
        let bytes = serde_json::to_vec(&value).map_err(|_| PeerError::InvalidResponse)?;
        if bytes.len() > 128 * 1024 {
            return Err(PeerError::InvalidResponse);
        }
        Ok(bytes)
    }
}

impl PeerConnection {
    /// One fixed-path authenticated POST with a bounded reply. The caller owns
    /// the connection lifetime; a timeout never synthesizes a reply.
    async fn session_operation(
        &mut self,
        credential: &Secret,
        viewer_hash: &str,
        session: &SourcePeerSession,
        operation: &'static str,
        body: Vec<u8>,
        budget: Duration,
    ) -> Result<Vec<u8>, PeerError> {
        if self.verified_endpoint.is_none()
            || viewer_hash.len() != 64
            || !viewer_hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(PeerError::InvalidResponse);
        }
        tokio::time::timeout_at(self.sender.head_deadline(budget), async {
            let mut auth = HeaderValue::from_str(&format!("CinemaShare {}", credential.expose()))
                .map_err(|_| PeerError::InvalidResponse)?;
            auth.set_sensitive(true);
            let mut viewer =
                HeaderValue::from_str(viewer_hash).map_err(|_| PeerError::InvalidResponse)?;
            viewer.set_sensitive(true);
            let request = Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/sharing/v1/items/{}/files/{}/sessions/{}/{operation}",
                    session.reference.item_id.as_str(),
                    session.reference.file_id.as_str(),
                    session.request_id
                ))
                .header(header::HOST, &self.host)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json")
                .header(header::AUTHORIZATION, auth)
                .header("cinemashare-viewer", viewer)
                .header(
                    crate::sharing::receiver_presentation::RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::RECEIVER_HEADER_VALUE,
                )
                .header(
                    crate::sharing::receiver_presentation::DOLBY_VISION_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::DOLBY_VISION_RECEIVER_HEADER_VALUE,
                )
                .header(
                    crate::sharing::receiver_presentation::SPLIT_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::SPLIT_RECEIVER_HEADER_VALUE,
                )
                .header(
                    crate::sharing::receiver_presentation::PROCESSED_UPGRADE_RECEIVER_HEADER,
                    crate::sharing::receiver_presentation::PROCESSED_UPGRADE_RECEIVER_HEADER_VALUE,
                )
                .body(Body::from(body))
                .map_err(|_| PeerError::InvalidResponse)?;
            self.sender
                .ready()
                .await
                .map_err(|_| PeerError::Unavailable)?;
            let response = self.live_exchange(request, false).await?;
            let status = response.status();
            let retry_after = response.headers().get(header::RETRY_AFTER).cloned();
            let bytes = axum::body::to_bytes(
                Body::new(
                    response
                        .into_body()
                        .map_err(|_| std::io::Error::other("sharing peer operation body")),
                ),
                MAX_REPLY,
            )
            .await
            .map_err(|_| PeerError::InvalidResponse)?;
            if status == StatusCode::UNAUTHORIZED {
                return Err(PeerError::Authentication);
            }
            if status == StatusCode::UPGRADE_REQUIRED {
                return Err(PeerError::ProtocolUnsupported);
            }
            if status != StatusCode::OK {
                return Err(crate::sharing_client::peer_status_refusal(
                    status,
                    retry_after.as_ref(),
                ));
            }
            Ok(bytes.to_vec())
        })
        .await
        .map_err(|_| PeerError::Unavailable)?
    }
    pub async fn file_vod_status(
        &mut self,
        credential: &Secret,
        viewer_hash: &str,
        session: &SourcePeerSession,
        known: &SourcePeerLineage,
    ) -> Result<SourceVodStatusReceipt, PeerError> {
        let body = session.operation_body(known, None)?;
        let bytes = self
            .session_operation(
                credential,
                viewer_hash,
                session,
                "vod-status",
                body,
                Duration::from_secs(10),
            )
            .await?;
        SourceVodStatusReceipt::parse(&bytes, session, known)
    }
    pub async fn file_control(
        &mut self,
        credential: &Secret,
        viewer_hash: &str,
        session: &SourcePeerSession,
        known: &SourcePeerLineage,
        control: &plurxd_playback::playback_control::ControlRequestV1,
    ) -> Result<SourceControlReceipt, PeerError> {
        let body = session.operation_body(known, Some(control))?;
        let bytes = self
            .session_operation(
                credential,
                viewer_hash,
                session,
                "control",
                body,
                crate::sharing::control_wire::SOURCE_CONTROL_PEER_BUDGET,
            )
            .await?;
        SourceControlReceipt::parse(&bytes, session, known, control)
    }
}
