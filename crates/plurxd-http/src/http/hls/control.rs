use super::*;

use crate::transcode::control_response::control_response_with_selection;

#[path = "control/terminal_memory.rs"]
#[cfg(target_os = "linux")]
mod terminal_memory;

#[cfg(target_os = "linux")]
#[derive(Clone)]
struct FiniteControlHold(
    Arc<plurx_core::adaptive_resources::runtime::finite_vod::FiniteClientSlot>,
);

/// The body, rather than a handler-local DTO or response header, owns the
/// exchange's original client slot through the last streamed byte.
#[cfg(target_os = "linux")]
struct FiniteControlBody {
    bytes: Vec<u8>,
    _slot: Arc<plurx_core::adaptive_resources::runtime::finite_vod::FiniteClientSlot>,
    _preparation_copy: Option<crate::playback_control::ActorPayloadAllocation>,
    _preparation: Option<Arc<PreparationCommittedAnswer>>,
}

#[derive(Clone)]
struct PreparationControlHold {
    copy: Option<crate::playback_control::ActorPayloadAllocation>,
    answer: Arc<PreparationCommittedAnswer>,
}

/// Portable preparation answers retain their original physical context even
/// when no finite native client partition exists on this platform/path.
struct PreparationControlBody {
    bytes: Vec<u8>,
    _copy: Option<crate::playback_control::ActorPayloadAllocation>,
    _answer: Arc<PreparationCommittedAnswer>,
}
impl AsRef<[u8]> for PreparationControlBody {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

#[cfg(target_os = "linux")]
impl AsRef<[u8]> for FiniteControlBody {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

#[cfg(target_os = "linux")]
struct FixedControlJson<'a> {
    bytes: &'a mut Vec<u8>,
    maximum: usize,
}

#[cfg(target_os = "linux")]
impl std::io::Write for FixedControlJson<'_> {
    fn write(&mut self, value: &[u8]) -> std::io::Result<usize> {
        let next = self
            .bytes
            .len()
            .checked_add(value.len())
            .ok_or_else(|| std::io::Error::other("control JSON length overflow"))?;
        if next > self.maximum || next > self.bytes.capacity() {
            return Err(std::io::Error::other(
                "finite control JSON exceeds reserved capacity",
            ));
        }
        self.bytes.extend_from_slice(value);
        Ok(value.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn fixed_finite_control_json(value: &impl serde::Serialize) -> Option<Vec<u8>> {
    let maximum = crate::playback_control::MAX_RESPONSE_BYTES;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(maximum).ok()?;
    if bytes.capacity() > maximum {
        return None;
    }
    serde_json::to_writer(
        &mut FixedControlJson {
            bytes: &mut bytes,
            maximum,
        },
        value,
    )
    .ok()?;
    Some(bytes)
}

#[cfg(target_os = "linux")]
fn finite_control_body_response(
    bytes: Vec<u8>,
    slot: Arc<plurx_core::adaptive_resources::runtime::finite_vod::FiniteClientSlot>,
    preparation_copy: Option<crate::playback_control::ActorPayloadAllocation>,
    preparation: Option<Arc<PreparationCommittedAnswer>>,
) -> Response {
    let preparation_hold = preparation.as_ref().map(|answer| PreparationControlHold {
        copy: preparation_copy.clone(),
        answer: Arc::clone(answer),
    });
    let body = axum::body::Body::from(Bytes::from_owner(FiniteControlBody {
        bytes,
        _slot: Arc::clone(&slot),
        _preparation_copy: preparation_copy,
        _preparation: preparation,
    }));
    let mut response = (
        StatusCode::OK,
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_TYPE, "application/json"),
        ],
        body,
    )
        .into_response();
    response.extensions_mut().insert(FiniteControlHold(slot));
    if let Some(hold) = preparation_hold {
        response.extensions_mut().insert(hold);
    }
    response
}

/// GET /api/v1/files/:id/hls/start — **deprecated**; use `POST …/hls/sessions`.
///
/// Kept as a bridge for clients that predate the POST route, and implemented
/// over the same creation path so it cannot bypass identity or cleanup. Its
/// one concession: with no `playback_id` to key supersession by, it
/// synthesises the old (viewer, file) key, so its behaviour is exactly what it
/// was — including the two-devices-one-account collision the new route fixes.
pub async fn start(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
    Query(q): Query<StartQuery>,
    headers: HeaderMap,
    super::super::network::RemoteAddress(remote): super::super::network::RemoteAddress,
) -> Result<super::create::FundedStartReply, ApiError> {
    let legacy = CreateSession {
        // A legacy start names its presentation: the muxed copy.
        split_audio: Some(false),
        processed_upgrade: None,
        source_telemetry: Some(crate::transcode::SourceTelemetry::FilmV1),
        intent: None,
        // No control exchange precedes a legacy start, so there is no
        // ordering for it to be stale against.
        control_sequence: None,
        playback_id: format!("legacy:{}:{id}", user.username),
        request_id: None,
        previous_session_id: None,
        reopen_reason: None,
        height: q.height,
        // The GET bridge has no quality-intent parameter, so it keeps the
        // wire-presence inference it has always had.
        quality_auto: None,
        subtitle_burn: None, // the deprecated GET bridge never offered a burn
        subtitle_burn_sdr: None,
        native_subtitles: None,
        subtitle: None,
        start: q.start,
        audio: q.audio,
        copy: Some(q.copy == Some(1)),
        aac: Some(q.aac == Some(1)),
        preserve_dolby_vision: Some(false),
        // The deprecated GET bridge has no capability parameters at all, so
        // it keeps the SDR ladder it has always had.
        hdr10: None,
        // …and no capabilities document to re-derive from, so it lands on the
        // trust path with every other client that predates caps v2.
        caps: None,
        overrides: None,
        audio_offset_ms: None,
        presentation: None,
        block_budget_secs: None,
        transport: None,
    };
    create(
        AuthUser(user),
        State(state),
        AxPath(id),
        headers,
        super::super::network::RemoteAddress(remote),
        Json(legacy),
    )
    .await
}

/// GET /api/v1/hls/:session/status — how the session is actually doing.
///
/// Capability auth like its siblings (the session id is the credential), and
/// deliberately outside the `{segment}` route: a static path segment wins over
/// a parameter in the router, and `status` is not a valid segment name anyway.
///
/// This exists because the first question every buffering report asks —
/// *is the server keeping up?* — had no answer anywhere in the product. The
/// player puts `speed` and `ahead_seconds` in the stats overlay, so "why did
/// it stutter" resolves to a number instead of a theory.
pub async fn status(
    State(state): State<AppState>,
    AxPath(session): AxPath<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let request_deadline = response_publication_deadline();
    if let Some(response) = relay_if_remote(
        &state,
        &session,
        RelayResource::Status,
        RelayHeaders::from_http(&headers),
        request_deadline,
    )
    .await?
    {
        return Ok(response);
    }
    status_local_before(&state, &session, request_deadline).await
}

/// POST /api/v1/hls/:session/control — one bounded, capability-authenticated
/// playback-control exchange. The session UUID remains the bearer capability;
/// generation, epoch, client instance and sequence are mutation fences.
pub async fn control(
    State(state): State<AppState>,
    AxPath(session): AxPath<String>,
    headers: HeaderMap,
    super::super::network::RemoteAddress(remote): super::super::network::RemoteAddress,
    body: Bytes,
) -> Response {
    let deadline = std::time::Instant::now() + crate::playback_control::EXCHANGE_DEADLINE;
    let deadline_unix_ms = crate::media_sessions::unix_ms().saturating_add(
        i64::try_from(crate::playback_control::EXCHANGE_DEADLINE.as_millis()).unwrap_or(i64::MAX),
    );
    match tokio::time::timeout(crate::playback_control::EXCHANGE_DEADLINE, async {
        let observation =
            super::prepared_link::authenticate(&state, &headers, remote, deadline).await;
        control_inner_observed(state, session, body, deadline_unix_ms, observation).await
    })
    .await
    {
        Ok(response) => public_control_processing(response).await,
        Err(_) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "the playback control exchange exceeded its deadline",
                None,
                None,
                Some(500),
                None,
            )
        }
    }
}

pub(super) async fn with_current_processing_header(
    state: &AppState,
    route: &MediaSessionRoute,
    mut response: Response,
) -> Response {
    if response.status() == StatusCode::OK {
        if let Some(report) =
            super::processed_upgrade::processing_skip(&route.session_id, &route.incarnation_id)
        {
            if let Some(bytes) = report.owner_header() {
                if let Ok(header) = axum::http::HeaderValue::from_str(&bytes) {
                    response
                        .headers_mut()
                        .insert("x-plurx-processing-skip", header);
                }
            }
        }
        if let Some(mut status) =
            super::processed_upgrade::enhancement_status(&route.session_id, &route.incarnation_id)
        {
            // The scan's job is named for the player's View job; one keyed
            // read, only while the upgrade is waiting on it.
            if let Some(super::processed_upgrade::EnhancementBlocking::Job {
                file_id,
                job_id,
                source: Some((source_size, source_mtime)),
                ..
            }) = status.blocking.as_mut()
            {
                *job_id = state
                    .store
                    .active_file_job(
                        plurx_core::store::background_jobs::JobKind::DvTitleScan,
                        *file_id,
                        *source_size,
                        *source_mtime,
                    )
                    .await
                    .ok()
                    .flatten()
                    .map(|job| job.id);
            }
            if let Some(header) = status
                .owner_header()
                .and_then(|bytes| axum::http::HeaderValue::from_str(&bytes).ok())
            {
                response
                    .headers_mut()
                    .insert(ENHANCEMENT_STATUS_HEADER, header);
            }
        }
        if let Some(report) =
            current_dv_report(state, &route.session_id, &route.incarnation_id).await
        {
            let bytes = report.owner_wire_json();
            if bytes.len() <= 4096 {
                if let Ok(header) = axum::http::HeaderValue::from_str(&bytes) {
                    response
                        .headers_mut()
                        .insert("x-plurx-dv-processing", header);
                    // A separate header, so an older ingress, which parses the
                    // report with `deny_unknown_fields`, still relays it.
                    if let Some(rows) = report
                        .rows()
                        .and_then(super::processed_upgrade::ascii_header_json)
                        .and_then(|rows| axum::http::HeaderValue::from_str(&rows).ok())
                    {
                        response.headers_mut().insert(DV_ROWS_HEADER, rows);
                    }
                }
            }
        }
    }
    response
}

/// The owner-to-ingress relay of a processed delivery's Playback info rows.
const DV_ROWS_HEADER: &str = "x-plurx-dv-rows";

use super::processed_upgrade::ENHANCEMENT_STATUS_HEADER;

/// This node's current processing report for the session, with the Playback
/// info rows that describe it attached for the client response. The rows are
/// built from facts read with the report under the same fences, so no await
/// separates the report's final allowance check from the rows.
pub(crate) async fn current_dv_report(
    state: &AppState,
    session_id: &str,
    incarnation_id: &str,
) -> Option<plurx_core::transcode::dv_processing::DvEffectiveProcessingReport> {
    if let Some((report, display)) = state
        .transcode
        .dv_effective_report_with_display(session_id, incarnation_id)
        .await
    {
        let rows = processing_rows(&report, &display);
        return Some(report.with_rows(rows));
    }
    state
        .transcode
        .dv_effective_report(session_id, incarnation_id)
        .await
}

/// Both rows of a processed HDR10 or SDR delivery, from its report, the
/// session's display-target facts and the title facts frozen beside its
/// policy. Observation only: nothing here reaches a decision.
fn processing_rows(
    report: &plurx_core::transcode::dv_processing::DvEffectiveProcessingReport,
    display: &crate::vodserve::DvReportDisplay,
) -> Option<plurx_core::playback::dv_provenance::DvProcessingRows> {
    use plurx_core::playback::dv_provenance::{
        display_target_rows, dv_metadata_rows, DisplayTargetFacts, DvProcessingRows,
    };
    use plurx_core::playback::enhancement::EnhancementRoute;
    let route = report.enhancement_route();
    let sdr = match route {
        EnhancementRoute::ProcessedHdr10 { .. } => false,
        EnhancementRoute::ProcessedSdr { .. } => true,
        // A Dolby Vision carrier is never display targeted; its metadata row
        // rides the enhancement.
        _ => return None,
    };
    let facts = display.facts.clone().unwrap_or_default();
    let caps = display.display.as_ref();
    let rows = DvProcessingRows {
        dv_metadata: dv_metadata_rows(&route, facts.levels.as_ref())?,
        display_target: display_target_rows(&DisplayTargetFacts {
            reported_peak_nits: caps.and_then(|caps| caps.max_nits),
            peak_source: caps.and_then(|caps| caps.peak_source),
            mapped_nits: report.display_target_nits(),
            sdr,
            title_fits_nits: facts.title_fits_nits,
            decline_note: display.note.as_deref(),
            title_peak_nits: facts.title_peak_nits,
        }),
    };
    rows.is_well_formed().then_some(rows)
}

/// The internal relay retains its exact legacy JSON body. Only public ingress
/// projects the bounded current-owner header onto the additive client field.
pub(super) async fn public_control_processing(mut response: Response) -> Response {
    let header = response.headers_mut().remove("x-plurx-dv-processing");
    let rows = response.headers_mut().remove(DV_ROWS_HEADER);
    let skip = response.headers_mut().remove("x-plurx-processing-skip");
    let status = response.headers_mut().remove(ENHANCEMENT_STATUS_HEADER);
    if header.is_none() && skip.is_none() && status.is_none() {
        return response;
    }
    if response.status() != StatusCode::OK {
        return response;
    }
    let preparation_hold = response
        .extensions()
        .get::<PreparationControlHold>()
        .cloned();
    #[cfg(target_os = "linux")]
    let finite_hold = response.extensions().get::<FiniteControlHold>().cloned();
    #[cfg(target_os = "linux")]
    let finite_rewrite_slot = if let Some(hold) = finite_hold.as_ref() {
        match hold
            .0
            .reserve_related(crate::playback_control::MAX_RESPONSE_BYTES)
        {
            Ok(slot) => Some(slot),
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        }
    } else {
        None
    };
    let (mut parts, body) = response.into_parts();
    let bytes = match axum::body::to_bytes(body, crate::playback_control::MAX_RESPONSE_BYTES).await
    {
        Ok(bytes) => bytes,
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let mut value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(_) => return Response::from_parts(parts, axum::body::Body::from(bytes)),
    };
    let generation = value
        .get("generation")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let delivered = value
        .get("effective_selection")
        .and_then(|value| value.get("dynamic_range"))
        .and_then(serde_json::Value::as_str);
    if let Some(report) = header.as_ref().and_then(|header| {
        generation.as_deref().and_then(|generation| {
            plurx_core::transcode::dv_processing::DvEffectiveProcessingReport::from_owner_wire(
                header.as_bytes(),
                generation,
                delivered,
            )
        })
    }) {
        // Rows are relayed only beside the report they describe.
        let report = report.with_rows(rows.as_ref().and_then(|rows| {
            plurx_core::playback::dv_provenance::DvProcessingRows::from_owner_wire(rows.as_bytes())
        }));
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "effective_processing".into(),
                serde_json::to_value(report).expect("validated processing report"),
            );
        }
    }
    if let Some(report) = skip.as_ref().and_then(|header| {
        generation.as_deref().and_then(|generation| {
            super::processed_upgrade::ProcessingSkip::from_owner_wire(header.as_bytes(), generation)
        })
    }) {
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "processing_skip".into(),
                serde_json::to_value(report).expect("bounded skip report"),
            );
        }
    }
    if let Some(status) = status.as_ref().and_then(|header| {
        generation.as_deref().and_then(|generation| {
            super::processed_upgrade::EnhancementStatus::from_owner_wire(
                header.as_bytes(),
                generation,
            )
        })
    }) {
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "enhancement_status".into(),
                serde_json::to_value(status).expect("bounded enhancement status"),
            );
        }
    }
    parts.headers.remove(header::CONTENT_LENGTH);
    #[cfg(target_os = "linux")]
    if let Some(slot) = finite_rewrite_slot {
        let Some(bytes) = fixed_finite_control_json(&value) else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        return Response::from_parts(
            parts,
            axum::body::Body::from(Bytes::from_owner(FiniteControlBody {
                bytes,
                _slot: slot,
                _preparation_copy: preparation_hold.as_ref().and_then(|hold| hold.copy.clone()),
                _preparation: preparation_hold.map(|hold| hold.answer),
            })),
        );
    }
    let bytes = serde_json::to_vec(&value).expect("control JSON");
    let body = if let Some(hold) = preparation_hold {
        axum::body::Body::from(Bytes::from_owner(PreparationControlBody {
            bytes,
            _copy: hold.copy,
            _answer: hold.answer,
        }))
    } else {
        axum::body::Body::from(bytes)
    };
    Response::from_parts(parts, body)
}

#[cfg(test)]
mod dv_processing_wire_tests {
    use super::*;

    #[tokio::test]
    async fn public_report_uses_incarnation_and_omits_stale_or_missing_owner_evidence() {
        let incarnation = "00000000-0000-0000-0000-000000000001";
        let other = "00000000-0000-0000-0000-000000000002";
        let body = serde_json::json!({"generation": incarnation, "effective_selection": {"dynamic_range": "hdr10"}});
        let report = |generation: &str| {
            serde_json::json!({"generation":generation,"hdr10_enhanced":true,"fel_contributed":true,
            "applied_operations":["RpuColorConversion","TargetMapping","LinearNlqResidual"]})
            .to_string()
        };
        for (owner, accepted) in [
            (Some(report(incarnation)), true),
            (Some(report(other)), false),
            (None, false),
        ] {
            let mut response = Json(body.clone()).into_response();
            if let Some(owner) = owner {
                response.headers_mut().insert(
                    "x-plurx-dv-processing",
                    axum::http::HeaderValue::from_str(&owner).expect("bounded owner report"),
                );
            }
            let response = public_control_processing(response).await;
            assert!(!response.headers().contains_key("x-plurx-dv-processing"));
            let bytes = axum::body::to_bytes(response.into_body(), 65536)
                .await
                .expect("public body");
            let public: serde_json::Value = serde_json::from_slice(&bytes).expect("public JSON");
            assert_eq!(public.get("effective_processing").is_some(), accepted);
            assert_eq!(public["generation"], incarnation);
            if accepted {
                assert_eq!(public["effective_processing"]["generation"], incarnation);
            }
        }
    }

    /// The owner's rows come from the report plus the facts frozen beside the
    /// session's policy: targeted, already fits and not targeted, and none for
    /// a Profile 8.1 carrier.
    #[test]
    fn owner_rows_follow_the_report_and_the_frozen_policy_facts() {
        use plurx_core::playback::dv_provenance::{DisplayTargetState, DvRowFacts};
        let generation = "00000000-0000-0000-0000-000000000001";
        let report = |operations: serde_json::Value| {
            plurx_core::transcode::dv_processing::DvEffectiveProcessingReport::from_owner_wire(
                serde_json::json!({"generation":generation,"hdr10_enhanced":true,"fel_contributed":false,
                    "creative_trims_applied":false,"applied_operations":operations}).to_string().as_bytes(),
                generation,
                Some("hdr10"),
            )
            .expect("owner report")
        };
        let targeted = report(
            serde_json::json!(["RpuColorConversion","TargetMapping",{"DisplayTargetMapping":{"nits":1000}}]),
        );
        let master = report(serde_json::json!(["RpuColorConversion", "TargetMapping"]));
        let display = |note: &str, facts: DvRowFacts| crate::vodserve::DvReportDisplay {
            display: Some(plurx_core::playback::caps::DisplayCaps {
                hdr: true,
                max_nits: Some(1000),
                ..Default::default()
            }),
            note: Some(note.to_owned()),
            facts: Some(facts),
        };
        let levels = plurx_core::scan::dv_levels::DvTitleLevels {
            levels: [1, 2, 8, 254].into(),
            untyped: Default::default(),
            cm_v40: true,
        };
        let rows = processing_rows(
            &targeted,
            &display(
                "HDR10-E: …",
                DvRowFacts {
                    levels: Some(levels.clone()),
                    title_peak_nits: Some(1412),
                    title_fits_nits: None,
                },
            ),
        )
        .expect("rows");
        assert_eq!(
            rows.display_target.state,
            DisplayTargetState::Targeted { mapped_nits: 1000 }
        );
        assert_eq!(rows.dv_metadata.applied.text, "L1");
        assert_eq!(rows.display_target.title_peak_text, "1412 nits");
        let fits = processing_rows(
            &master,
            &display(
                "this title already fits a 1000-nit display; master grade sent",
                DvRowFacts {
                    levels: Some(levels.clone()),
                    title_peak_nits: Some(812),
                    title_fits_nits: Some(1000),
                },
            ),
        )
        .expect("rows");
        assert_eq!(
            fits.display_target.state,
            DisplayTargetState::AlreadyFits { bucket_nits: 1000 }
        );
        // A session that started before the scan says so, even if the title would fit now.
        let unknown = processing_rows(
            &master,
            &display(
                "complete-title Dolby Vision L1 scan unavailable; master grade sent",
                DvRowFacts::default(),
            ),
        )
        .expect("rows");
        assert!(
            matches!(unknown.display_target.state, DisplayTargetState::NotTargeted { ref reason } if reason.contains("scan unavailable"))
        );
        assert_eq!(unknown.dv_metadata.in_file.text, "Unavailable");
        let p81 = plurx_core::transcode::dv_processing::DvEffectiveProcessingReport::from_owner_wire(
            serde_json::json!({"generation":generation,"hdr10_enhanced":false,"profile81_reconstructed":true,"fel_contributed":true,
                "applied_operations":["RpuColorConversion","TargetMapping","LinearNlqResidual"]}).to_string().as_bytes(),
            generation,
            Some("dolby_vision"),
        )
        .expect("8.1 report");
        assert!(processing_rows(&p81, &display("x", DvRowFacts::default())).is_none());
    }

    #[tokio::test]
    async fn public_rows_ride_only_a_current_report_and_never_leak_as_a_header() {
        use plurx_core::playback::dv_provenance::{
            display_target_rows, dv_metadata_rows, DisplayTargetFacts, DvProcessingRows,
        };
        use plurx_core::playback::enhancement::{CreativeTrims, EnhancementRoute};
        let incarnation = "00000000-0000-0000-0000-000000000001";
        let other = "00000000-0000-0000-0000-000000000002";
        let body = serde_json::json!({"generation": incarnation, "effective_selection": {"dynamic_range": "hdr10"}});
        let report = |generation: &str| {
            serde_json::json!({"generation":generation,"hdr10_enhanced":true,"creative_trims_applied":true,
            "fel_contributed":false,
            "applied_operations":["RpuColorConversion","TargetMapping",{"DisplayTargetMapping":{"nits":1000}},"CreativeTrimApplication"]})
            .to_string()
        };
        let levels = plurx_core::scan::dv_levels::DvTitleLevels {
            levels: [1, 2, 5, 6, 8, 9, 11, 254].into(),
            untyped: Default::default(),
            cm_v40: true,
        };
        let rows = DvProcessingRows {
            dv_metadata: dv_metadata_rows(
                &EnhancementRoute::ProcessedHdr10 {
                    fel_contributed: false,
                    display_target: Some(1000),
                    creative_trims: CreativeTrims::All,
                },
                Some(&levels),
            )
            .expect("DV"),
            display_target: display_target_rows(&DisplayTargetFacts {
                reported_peak_nits: Some(1000),
                peak_source: Some(plurx_core::playback::caps::DisplayPeakSource::Viewer),
                mapped_nits: Some(1000),
                title_peak_nits: Some(1412),
                ..Default::default()
            }),
        };
        let header = super::super::processed_upgrade::ascii_header_json(&rows).expect("bounded");
        assert!(header.is_ascii(), "the row text's · and — travel escaped");
        async fn project(
            body: &serde_json::Value,
            owner: Option<String>,
            rows: Option<String>,
        ) -> serde_json::Value {
            let mut response = Json(body.clone()).into_response();
            if let Some(owner) = owner {
                response.headers_mut().insert(
                    "x-plurx-dv-processing",
                    axum::http::HeaderValue::from_str(&owner).expect("owner report"),
                );
            }
            if let Some(rows) = rows {
                response.headers_mut().insert(
                    DV_ROWS_HEADER,
                    axum::http::HeaderValue::from_str(&rows).expect("owner rows"),
                );
            }
            let response = public_control_processing(response).await;
            assert!(!response.headers().contains_key(DV_ROWS_HEADER));
            let bytes = axum::body::to_bytes(response.into_body(), 65536)
                .await
                .expect("public body");
            serde_json::from_slice::<serde_json::Value>(&bytes).expect("public JSON")
        }
        let public = project(&body, Some(report(incarnation)), Some(header.clone())).await;
        let processing = &public["effective_processing"];
        assert_eq!(processing["generation"], incarnation);
        assert_eq!(processing["dv_metadata"]["applied"]["text"], "L1 · L8");
        assert_eq!(
            processing["dv_metadata"]["left_for_display"]["text"],
            "None; delivered as HDR10"
        );
        assert_eq!(
            processing["display_target"]["reported_peak_text"],
            "1000 nits · your setting"
        );
        assert_eq!(processing["display_target"]["mapped_for_text"], "1000 nits");
        assert_eq!(processing["display_target"]["title_peak_text"], "1412 nits");
        // A stale report takes its rows with it; rows alone are never shown.
        let stale = project(&body, Some(report(other)), Some(header.clone())).await;
        assert!(stale.get("effective_processing").is_none());
        let alone = project(&body, None, Some(header)).await;
        assert!(alone.get("effective_processing").is_none());
        // Out-of-shape rows are dropped whole; the report still relays.
        let bad = project(
            &body,
            Some(report(incarnation)),
            Some(r#"{"dv_metadata":1}"#.into()),
        )
        .await;
        assert_eq!(bad["effective_processing"]["generation"], incarnation);
        assert!(bad["effective_processing"].get("dv_metadata").is_none());
        // The owner wire itself never carries rows an older ingress would refuse.
        let parsed =
            plurx_core::transcode::dv_processing::DvEffectiveProcessingReport::from_owner_wire(
                report(incarnation).as_bytes(),
                incarnation,
                Some("hdr10"),
            )
            .expect("owner report");
        let with_rows = parsed.clone().with_rows(Some(rows));
        assert_eq!(with_rows.owner_wire_json(), parsed.owner_wire_json());
        assert!(
            plurx_core::transcode::dv_processing::DvEffectiveProcessingReport::from_owner_wire(
                with_rows.owner_wire_json().as_bytes(),
                incarnation,
                Some("hdr10"),
            )
            .is_some()
        );
    }
}

#[derive(serde::Deserialize, serde::Serialize)]
pub(super) struct RetainedTerminalResponse {
    pub(super) platform: crate::playback_control::ClientPlatform,
    pub(super) response: crate::playback_control::ControlResponseV1,
}

#[derive(serde::Serialize)]
struct RetainedTerminalResponseRef<'a> {
    platform: crate::playback_control::ClientPlatform,
    response: &'a crate::playback_control::ControlResponseV1,
}

#[cfg(target_os = "linux")]
fn terminal_ack_clone_heap_bytes(ack: &MediaSessionTerminalAck) -> Option<usize> {
    let mut bytes = std::mem::size_of::<MediaSessionTerminalAck>();
    for value in [
        &ack.incarnation_id,
        &ack.session_id,
        &ack.owner_node_id,
        &ack.client_instance_id,
        &ack.request_fingerprint,
        &ack.response_json,
    ] {
        bytes = bytes.checked_add(value.capacity())?;
    }
    Some(bytes)
}

fn unavailable_terminal_commit(
    handoff: Option<crate::playback_control::TerminalResponseHandoff>,
) -> crate::playback_control::TerminalCommitReceipt {
    let (receipt, sender) = crate::playback_control::TerminalCommitReceipt::pending();
    if let Some(handoff) = handoff {
        handoff.complete();
    }
    let _ = sender.send(Some(Err(())));
    receipt
}

#[cfg(test)]
mod processing_skip_wire_tests {
    use super::*;
    #[tokio::test]
    async fn public_skip_report_requires_current_generation_and_bounded_owner_text() {
        let generation = "00000000-0000-0000-0000-000000000001";
        let reason = "the title’s reconstruction is being measured on this server’s GPU";
        for (owner_generation, text, accepted) in [
            (generation, reason.to_owned(), true),
            ("old-generation", reason.to_owned(), false),
            (generation, "x".repeat(513), false),
            (generation, "bad\nreason".to_owned(), false),
        ] {
            let report = super::super::processed_upgrade::ProcessingSkip {
                generation: owner_generation.to_owned(),
                reason: text,
            };
            let mut response = Json(serde_json::json!({"generation":generation})).into_response();
            response.headers_mut().insert(
                "x-plurx-processing-skip",
                axum::http::HeaderValue::from_str(&report.owner_header().expect("bounded header"))
                    .expect("ASCII header"),
            );
            let response = public_control_processing(response).await;
            assert!(!response.headers().contains_key("x-plurx-processing-skip"));
            let bytes = axum::body::to_bytes(response.into_body(), 65536)
                .await
                .expect("public body");
            let value: serde_json::Value = serde_json::from_slice(&bytes).expect("public JSON");
            assert_eq!(value.get("processing_skip").is_some(), accepted);
            if accepted {
                assert_eq!(value["processing_skip"]["reason"], reason);
            }
        }
    }

    #[tokio::test]
    async fn public_enhancement_status_requires_current_generation_and_a_known_stage() {
        use super::super::processed_upgrade::{EnhancementBlocking, EnhancementStatus};
        let generation = "00000000-0000-0000-0000-000000000002";
        let qualifying = |owner: &str, stage: &str, job_id: Option<&str>| EnhancementStatus {
            generation: owner.to_owned(),
            stage: stage.to_owned(),
            reason_code: Some("qualification_pending".into()),
            reason: Some("waiting for this title’s quality measurement".into()),
            blocking: Some(EnhancementBlocking::Job {
                kind: "dv_title_scan".into(),
                file_id: 7,
                job_id: job_id.map(str::to_owned),
                source: None,
            }),
        };
        let job = "0b7b2c5e-1f1a-4c3e-9a8f-6f1d2e3c4b5a";
        for (status, accepted) in [
            (qualifying(generation, "qualifying", Some(job)), true),
            (qualifying(generation, "qualifying", None), true),
            (qualifying("old-generation", "qualifying", Some(job)), false),
            (qualifying(generation, "active", Some(job)), false),
            (qualifying(generation, "qualifying", Some("bad id;")), false),
        ] {
            let mut response = Json(serde_json::json!({"generation":generation})).into_response();
            response.headers_mut().insert(
                ENHANCEMENT_STATUS_HEADER,
                axum::http::HeaderValue::from_str(&status.owner_header().expect("bounded header"))
                    .expect("ASCII header"),
            );
            let response = public_control_processing(response).await;
            assert!(!response.headers().contains_key(ENHANCEMENT_STATUS_HEADER));
            let bytes = axum::body::to_bytes(response.into_body(), 65536)
                .await
                .expect("public body");
            let value: serde_json::Value = serde_json::from_slice(&bytes).expect("public JSON");
            assert_eq!(
                value.get("enhancement_status").is_some(),
                accepted,
                "{value}"
            );
            if accepted {
                assert_eq!(value["enhancement_status"]["stage"], "qualifying");
                assert_eq!(value["enhancement_status"]["blocking"]["type"], "job");
                assert_eq!(value["enhancement_status"]["blocking"]["file_id"], 7);
            }
        }
    }
}

/// Resolve the selected native text track's cache state for the control
/// response.
///
/// Gated on `Native` before anything is read: `Off`, `Overlay` and `Burn` name
/// no sidecar, so the common case costs one enum comparison and no store hit.
/// Nothing here starts an extraction — a readiness probe that did would make
/// every control exchange a reason to spawn ffmpeg.
async fn subtitle_track_cache(
    state: &AppState,
    recipe: &RemoteStartRequest,
    selection: &crate::playback_control::SubtitleSelection,
    request: &crate::playback_control::ControlRequestV1,
    window_seconds: i64,
) -> Option<(crate::playback_control::SubtitleTrackCache, Option<String>)> {
    use crate::playback_control::{SubtitleMode, SubtitleTrackCache};

    if !matches!(selection.mode, SubtitleMode::Native) {
        return None;
    }
    let index = selection.track?;
    let file = state.store.get_file(recipe.request.file_id).await.ok()??;
    // A track that is not there, or is there as a bitmap, will never produce a
    // sidecar however long the client waits. Saying `unavailable` is the whole
    // point of distinguishing it from `warming`.
    let Some(track) = usize::try_from(index)
        .ok()
        .and_then(|i| file.subtitle_streams.get(i))
    else {
        return Some((SubtitleTrackCache::Unavailable, None));
    };
    if !plurx_core::tracks::is_native_text_subtitle(&track.codec) {
        return Some((SubtitleTrackCache::Unavailable, None));
    }
    // Control positions are already absolute film time. The segment path gets
    // the same value by adding its item-local segment start to
    // `media_origin_seconds`; snapping both through the shared grid is what
    // prevents readiness from reporting on a window the segment will not use.
    let demand_seconds = request.seek_target_ms.unwrap_or(request.position_ms).max(0) / 1_000;
    let (state, revision) = crate::subtitles::readiness_revision_with_store(
        &state.subs_dir,
        &file,
        index,
        demand_seconds,
        window_seconds,
        &state.subtitle_source_access(),
    )
    .await;
    let cache = match state {
        crate::subtitles::SidecarState::Ready => SubtitleTrackCache::Ready,
        crate::subtitles::SidecarState::Failed => SubtitleTrackCache::Unavailable,
        crate::subtitles::SidecarState::Warming | crate::subtitles::SidecarState::Absent => {
            SubtitleTrackCache::Warming
        }
    };
    Some((cache, revision))
}

fn local_control_response(
    route: &MediaSessionRoute,
    start: &StartResponse,
    recipe: &RemoteStartRequest,
    request: &crate::playback_control::ControlRequestV1,
    result: &crate::playback_control::LocalControlResult,
    server_time_unix_ms: i64,
    subtitle_readiness: Option<String>,
) -> crate::playback_control::ControlResponseV1 {
    control_response_with_selection(
        route,
        crate::media_sessions::effective_selection_from_recipe(
            recipe,
            start.height,
            start.delivered_dynamic_range.clone(),
        )
        .started_as(&start.playlist_url),
        request,
        result,
        server_time_unix_ms,
        subtitle_readiness,
    )
}

const PREPARATION_SETTLEMENT_CAPACITY: usize = 32;
pub(super) const PREPARATION_SETTLEMENT_RETRY_BUDGET: Duration = Duration::from_secs(5);
pub(super) const PREPARATION_SETTLEMENT_RETRY_MIN: Duration = Duration::from_millis(25);
pub(super) const PREPARATION_SETTLEMENT_RETRY_MAX: Duration = Duration::from_millis(500);

#[derive(Clone)]
pub(super) enum PreparationSettlement {
    Committed(Arc<PreparationCommittedAnswer>),
    Aborted,
    Rejected,
    Unavailable,
}

/// Every replay shares the same physical canonical answer. It retains the
/// original context until its final HTTP consumer releases the answer alias.
pub(super) struct PreparationCommittedAnswer {
    pub(super) response: crate::playback_control::ControlResponseV1,
    presented_local_session: Option<(i64, uuid::Uuid)>,
    _capacity: Arc<PreparationSettlementCapacity>,
    _context: Arc<PreparationSettlementContext>,
}

type PreparationControllerTask =
    tokio::task::JoinHandle<Option<crate::playback_control::PreparationStoreTerminal>>;
type PreparationControllerJoinResult =
    Result<Option<crate::playback_control::PreparationStoreTerminal>, tokio::task::JoinError>;

struct OriginalPreparationJoin {
    task: Option<PreparationControllerTask>,
    failed: bool,
}

/// The original run input independently retains the context before its start
/// latch. Neither the task nor its result holds a strong link to this owner.
struct OriginalPreparationController {
    task: tokio::sync::Mutex<OriginalPreparationJoin>,
    joined: std::sync::atomic::AtomicBool,
    terminal: std::sync::atomic::AtomicBool,
    operation: crate::playback_control::PreparationStoreOperation,
    _capacity: Option<Arc<PreparationSettlementCapacity>>,
    // Last: task storage/selectors are destroyed before application custody.
    _context: Arc<PreparationSettlementContext>,
}
impl OriginalPreparationController {
    fn record_join(
        &self,
        original: &mut OriginalPreparationJoin,
        result: PreparationControllerJoinResult,
    ) {
        original.task.take();
        match result {
            Ok(receipt) => {
                self.terminal.store(
                    receipt.is_some_and(|receipt| receipt.matches(self.operation)),
                    std::sync::atomic::Ordering::Release,
                );
                self.joined
                    .store(true, std::sync::atomic::Ordering::Release);
            }
            Err(_) => original.failed = true,
        }
    }
    async fn join_before(&self, deadline: tokio::time::Instant) {
        let Ok(mut original) = tokio::time::timeout_at(deadline, self.task.lock()).await else {
            return;
        };
        if original.failed {
            return;
        }
        let Some(task) = original.task.as_mut() else {
            return;
        };
        // Borrow the actual retained handle. Cancelling this wait cannot
        // detach it or let a subsequent map prune claim its task drained.
        if let Ok(result) = tokio::time::timeout_at(deadline, task).await {
            self.record_join(&mut original, result);
        }
    }
    fn try_join_finished(&self) {
        use futures_util::FutureExt as _;
        let Ok(mut original) = self.task.try_lock() else {
            return;
        };
        if original.failed {
            return;
        }
        let Some(task) = original.task.as_mut() else {
            return;
        };
        if task.is_finished() {
            // is_finished is only a polling hint, never the drain evidence.
            if let Some(result) = task.now_or_never() {
                self.record_join(&mut original, result);
            }
        }
    }
    fn closed(&self) -> bool {
        self.joined.load(std::sync::atomic::Ordering::Acquire)
            && self.terminal.load(std::sync::atomic::Ordering::Acquire)
    }
}

struct PreparationRunInput {
    start: tokio::sync::oneshot::Receiver<()>,
    context: Arc<PreparationSettlementContext>,
    capacity: Arc<PreparationSettlementCapacity>,
    serving_commit: tokio::sync::OwnedRwLockReadGuard<()>,
    outcome: crate::playback_control::PreparationControlOutcome,
    operation: crate::playback_control::PreparationStoreOperation,
    sender: tokio::sync::watch::Sender<Option<PreparationSettlement>>,
}
async fn run_original_preparation(
    input: PreparationRunInput,
) -> Option<crate::playback_control::PreparationStoreTerminal> {
    let PreparationRunInput {
        start,
        context,
        capacity,
        serving_commit,
        outcome,
        operation,
        sender,
    } = input;
    if start.await.is_err() {
        return None;
    }
    let mut terminal = None;
    let result = settle_preparation_control(
        context,
        capacity,
        serving_commit,
        outcome,
        operation,
        &mut terminal,
    )
    .await;
    sender.send_replace(Some(result));
    terminal
}

#[derive(Clone)]
pub(super) struct PreparationSettlementReceipt {
    result: tokio::sync::watch::Receiver<Option<PreparationSettlement>>,
    original: Option<Arc<OriginalPreparationController>>,
}

impl PreparationSettlementReceipt {
    #[cfg(test)]
    pub(super) fn fixture_original_closed(&self) -> bool {
        self.original
            .as_ref()
            .is_some_and(|original| original.closed())
    }
    #[cfg(test)]
    pub(super) fn fixture_original_registered(&self) -> bool {
        self.original.as_ref().is_some_and(|original| {
            original
                .task
                .try_lock()
                .is_ok_and(|join| join.task.is_some())
        })
    }
    #[cfg(test)]
    pub(super) fn fixture_expired(&self, now: std::time::Instant) -> bool {
        let Some(original) = self.original.as_ref() else {
            return false;
        };
        let mut entry = ActivePreparationSettlement {
            request_fingerprint: "fixture-observation".to_owned(),
            receipt: self.clone(),
            replay_until: Some(now - Duration::from_secs(1)),
            _context: Arc::clone(&original._context),
        };
        preparation_settlement_expired(&mut entry, now)
    }
    #[cfg(test)]
    pub(super) fn fixture_context_weak(
        &self,
    ) -> Option<std::sync::Weak<PreparationSettlementContext>> {
        self.original
            .as_ref()
            .map(|original| Arc::downgrade(&original._context))
    }
    #[cfg(test)]
    pub(super) async fn fixture_join_before(&self, deadline: tokio::time::Instant) {
        if let Some(original) = self.original.as_ref() {
            original.join_before(deadline).await;
        }
    }
    #[cfg(test)]
    pub(super) fn fixture_uncertain(
        context: Arc<PreparationSettlementContext>,
        wait: tokio::sync::oneshot::Receiver<()>,
    ) -> Self {
        // An actual task with NO Store operation/terminal receipt. It can
        // exercise join cancellation but can never become known-closed.
        let operation = crate::playback_control::PreparationExecutor::retained_operation_for_route(
            &context.route,
            "no-store-operation",
            "unknown-fixture",
            "unknown-fixture",
        );
        let run_context = Arc::clone(&context);
        let task = tokio::spawn(async move {
            let _ = wait.await;
            drop(run_context);
            None
        });
        let original = Arc::new(OriginalPreparationController {
            task: tokio::sync::Mutex::new(OriginalPreparationJoin {
                task: Some(task),
                failed: false,
            }),
            joined: std::sync::atomic::AtomicBool::new(false),
            terminal: std::sync::atomic::AtomicBool::new(false),
            operation,
            _capacity: None,
            _context: context,
        });
        let (_sender, result) =
            tokio::sync::watch::channel(Some(PreparationSettlement::Unavailable));
        Self {
            result,
            original: Some(original),
        }
    }
    pub(super) async fn wait_before(&self, deadline_unix_ms: i64) -> Option<PreparationSettlement> {
        let remaining = crate::playback_control::inherited_exchange_budget(
            deadline_unix_ms,
            crate::media_sessions::unix_ms(),
        )?;
        let mut result = self.result.clone();
        let deadline = tokio::time::Instant::now() + remaining;
        let wait = async move {
            loop {
                let outcome = result.borrow().clone();
                if let Some(outcome) = outcome {
                    if let Some(original) = self.original.as_ref() {
                        original.join_before(deadline).await;
                    }
                    return Some(outcome);
                }
                if result.changed().await.is_err() {
                    return None;
                }
            }
        };
        tokio::time::timeout_at(deadline, wait).await.ok().flatten()
    }
}

pub(super) struct ActivePreparationSettlement {
    request_fingerprint: String,
    receipt: PreparationSettlementReceipt,
    /// `None` while the owner is running; completed canonical responses stay
    /// joinable through the same durable replay window as their Store row.
    replay_until: Option<std::time::Instant>,
    _context: Arc<PreparationSettlementContext>,
}

fn preparation_settlement_expired(
    operation: &mut ActivePreparationSettlement,
    now: std::time::Instant,
) -> bool {
    let Some(original) = operation.receipt.original.as_ref() else {
        return false;
    };
    original.try_join_finished();
    if !original.closed() {
        return false;
    }
    let replay_until = operation.replay_until.get_or_insert_with(|| {
        now + Duration::from_millis(crate::playback_control::TERMINAL_ACK_REPLAY_TTL_MS as u64)
    });
    *replay_until <= now
    // External receipts/canonical answers retain their original context even
    // after the eligible map alias is removed.
}

#[cfg(test)]
pub(super) fn fixture_preparation_receipt(
    incarnation: &str,
    staged: &str,
) -> Option<(String, PreparationSettlementReceipt)> {
    preparation_settlements()
        .lock()
        .expect("fixture map")
        .iter()
        .find(|(key, entry)| {
            entry._context.route.incarnation_id == incarnation && key.ends_with(staged)
        })
        .map(|(key, entry)| (key.clone(), entry.receipt.clone()))
}

#[cfg(test)]
pub(super) fn fixture_prune_preparation(key: &str, now: std::time::Instant) -> bool {
    let mut operations = preparation_settlements().lock().expect("fixture map");
    if operations
        .get_mut(key)
        .is_some_and(|entry| preparation_settlement_expired(entry, now))
    {
        operations.remove(key);
        true
    } else {
        false
    }
}

pub(super) fn preparation_settlements(
) -> &'static std::sync::Mutex<std::collections::HashMap<String, ActivePreparationSettlement>> {
    static OPERATIONS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, ActivePreparationSettlement>>,
    > = std::sync::OnceLock::new();
    OPERATIONS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

pub(super) fn preparation_settlement_slots() -> Arc<tokio::sync::Semaphore> {
    static SLOTS: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    Arc::clone(
        SLOTS
            .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(PREPARATION_SETTLEMENT_CAPACITY))),
    )
}

/// Borrowed services shared by activation/stop helpers. This exposes no fresh
/// admission or native closure operation; every method returns existing state.
pub(super) trait ActivationServices: Send + Sync {
    fn store(&self) -> &Arc<dyn plurx_core::store::Store>;
    fn transcode(&self) -> &Arc<crate::transcode::TranscodeManager>;
    fn media_sessions(&self) -> &Arc<crate::media_sessions::MediaSessionCoordinator>;
    fn node_id(&self) -> &str;
}
impl ActivationServices for AppState {
    fn store(&self) -> &Arc<dyn plurx_core::store::Store> {
        &self.store
    }
    fn transcode(&self) -> &Arc<crate::transcode::TranscodeManager> {
        &self.transcode
    }
    fn media_sessions(&self) -> &Arc<crate::media_sessions::MediaSessionCoordinator> {
        &self.media_sessions
    }
    fn node_id(&self) -> &str {
        &self.node_id
    }
}
impl<T: ActivationServices + ?Sized> ActivationServices for Arc<T> {
    fn store(&self) -> &Arc<dyn plurx_core::store::Store> {
        self.as_ref().store()
    }
    fn transcode(&self) -> &Arc<crate::transcode::TranscodeManager> {
        self.as_ref().transcode()
    }
    fn media_sessions(&self) -> &Arc<crate::media_sessions::MediaSessionCoordinator> {
        self.as_ref().media_sessions()
    }
    fn node_id(&self) -> &str {
        self.as_ref().node_id()
    }
}

/// One immutable service view. The cluster facade is a cheap shared-handle
/// clone; settlement asks it for authority and outage operations.
pub(super) struct PreparationSettlementServices {
    store: Arc<dyn plurx_core::store::Store>,
    transcode: Arc<crate::transcode::TranscodeManager>,
    media_sessions: Arc<crate::media_sessions::MediaSessionCoordinator>,
    media_pool: Arc<crate::media_pool::MediaPool>,
    cluster: crate::cluster::Cluster,
    link_receipts: Arc<crate::http::hls::link_receipts::LinkReceipts>,
    hls_route_hooks: Arc<crate::seam_hooks::HookSlot<dyn crate::http::hls::HlsRouteHooks>>,
    node_id: String,
    _allocation: Option<crate::playback_control::ActorPayloadAllocation>,
    _lifetime: crate::playback_control::ActorPayloadLifetime,
}
impl ActivationServices for PreparationSettlementServices {
    fn store(&self) -> &Arc<dyn plurx_core::store::Store> {
        &self.store
    }
    fn transcode(&self) -> &Arc<crate::transcode::TranscodeManager> {
        &self.transcode
    }
    fn media_sessions(&self) -> &Arc<crate::media_sessions::MediaSessionCoordinator> {
        &self.media_sessions
    }
    fn node_id(&self) -> &str {
        &self.node_id
    }
}
impl crate::media_pool::QualityCatalogServices for PreparationSettlementServices {
    fn quality_store(&self) -> &Arc<dyn plurx_core::store::Store> {
        &self.store
    }
    fn quality_transcode(&self) -> &Arc<crate::transcode::TranscodeManager> {
        &self.transcode
    }
    fn quality_node_id(&self) -> &str {
        &self.node_id
    }
    fn quality_maintenance_active(&self) -> bool {
        self.cluster.maintenance_active()
    }
    fn quality_serving(&self) -> crate::serving_fence::ServingAuthority {
        self.cluster.authority()
    }
    fn quality_app(&self) -> &dyn crate::media_pool::MediaPoolAppHooks {
        &crate::http::internal_media::MediaPoolHttpHooks
    }
}

impl PreparationSettlementServices {
    fn capture(
        state: &AppState,
        allocation: Option<crate::playback_control::ActorPayloadAllocation>,
        lifetime: crate::playback_control::ActorPayloadLifetime,
    ) -> Self {
        Self {
            store: Arc::clone(&state.store),
            transcode: Arc::clone(&state.transcode),
            media_sessions: Arc::clone(&state.media_sessions),
            media_pool: Arc::clone(&state.media_pool),
            cluster: state.cluster.clone(),
            link_receipts: Arc::clone(&state.link_receipts),
            hls_route_hooks: Arc::clone(&state.hls_route_hooks),
            node_id: state.node_id.clone(),
            _allocation: allocation,
            _lifetime: lifetime,
        }
    }

    #[cfg(test)]
    pub(super) fn fixture(state: &AppState) -> Arc<Self> {
        Arc::new(Self::capture(state, None, Default::default()))
    }

    #[cfg(test)]
    pub(super) fn fixture_shares_original_handles(&self, state: &AppState) -> bool {
        Arc::ptr_eq(&self.store, &state.store)
            && Arc::ptr_eq(&self.transcode, &state.transcode)
            && Arc::ptr_eq(&self.media_sessions, &state.media_sessions)
            && Arc::ptr_eq(&self.media_pool, &state.media_pool)
            && Arc::ptr_eq(&self.link_receipts, &state.link_receipts)
            && Arc::ptr_eq(&self.hls_route_hooks, &state.hls_route_hooks)
    }
}

/// Shared physical request/status payload; accepted settlement and replay
/// retain this same allocation instead of deep-cloning another AppState/DTO.
pub(super) struct PreparationSettlementContext {
    pub(super) gate: Arc<dyn crate::playback_control::PreparationGate>,
    pub(super) route: MediaSessionRoute,
    pub(super) start: StartResponse,
    pub(super) recipe: RemoteStartRequest,
    pub(super) request: crate::playback_control::ControlRequestV1,
    pub(super) status: Option<crate::transcode::HlsSessionInfo>,
    pub(super) _allocation: Option<crate::playback_control::ActorPayloadAllocation>,
    // Last: every owned DTO drops before original application custody.
    pub(super) state: Arc<PreparationSettlementServices>,
}

pub(super) struct DurablePreparationSettlementAdmission {
    pub(super) reservation: std::sync::Mutex<Option<PreparationSettlementReservation>>,
    pub(super) receipt: std::sync::Mutex<Option<PreparationSettlementReceipt>>,
    // Last: no context lifetime is released ahead of the receipt/controller.
    pub(super) context: Arc<PreparationSettlementContext>,
}

/// Original capacity remains held through Unknown and escaped body aliases.
/// Serving mutation authority stays only in the actual run frame.
struct PreparationSettlementCapacity {
    _permit: tokio::sync::OwnedSemaphorePermit,
}

pub(super) struct PreparationSettlementReservation {
    _permit: tokio::sync::OwnedSemaphorePermit,
    _serving_commit: tokio::sync::OwnedRwLockReadGuard<()>,
}

pub(super) async fn reserve_preparation_settlement(
    state: &AppState,
    deadline_unix_ms: i64,
    slots: Arc<tokio::sync::Semaphore>,
) -> Option<PreparationSettlementReservation> {
    let remaining = crate::playback_control::inherited_exchange_budget(
        deadline_unix_ms,
        crate::media_sessions::unix_ms(),
    )?;
    let deadline = tokio::time::Instant::now() + remaining.min(PREPARATION_SETTLEMENT_RETRY_BUDGET);
    let permit = tokio::time::timeout_at(deadline, slots.acquire_owned())
        .await
        .ok()?
        .ok()?;
    let authority = state.cluster.authority();
    let serving_generation = authority.admit()?;
    let serving_commit = authority
        .commit_guard_before(serving_generation, deadline.into_std())
        .await?;
    Some(PreparationSettlementReservation {
        _permit: permit,
        _serving_commit: serving_commit,
    })
}

pub(super) fn preparation_settlement_key(
    incarnation_id: &str,
    owner_epoch: i64,
    client_instance_id: &str,
    sequence: u64,
    staged_incarnation_id: &str,
) -> String {
    format!(
        "{incarnation_id}:{owner_epoch}:{client_instance_id}:{sequence}:{staged_incarnation_id}"
    )
}

impl DurablePreparationSettlementAdmission {
    pub(super) fn receipt(&self) -> Option<PreparationSettlementReceipt> {
        self.receipt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl crate::playback_control::PreparationSettlementAdmission
    for DurablePreparationSettlementAdmission
{
    fn accepted(&self, outcome: crate::playback_control::PreparationControlOutcome) {
        let staged_incarnation_id = match &outcome.preparation_directive {
            crate::playback_control::PreparationDirective::Commit {
                staged_incarnation_id,
            }
            | crate::playback_control::PreparationDirective::Abort {
                staged_incarnation_id,
                ..
            } => staged_incarnation_id.as_str(),
        };
        let Some(request_fingerprint) = self.context.request.fingerprint() else {
            return;
        };
        let key = preparation_settlement_key(
            &self.context.route.incarnation_id,
            self.context.route.owner_epoch,
            &self.context.request.client_instance_id,
            self.context.request.sequence,
            staged_incarnation_id,
        );
        let mut operations = preparation_settlements()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = std::time::Instant::now();
        operations.retain(|_, operation| !preparation_settlement_expired(operation, now));
        if let Some(active) = operations.get(&key) {
            if active.request_fingerprint == request_fingerprint {
                *self
                    .receipt
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Some(active.receipt.clone());
            }
            return;
        }
        let Some(reservation) = self
            .reservation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        else {
            // Every request shape which can emit a directive reserves first.
            // Fail closed if a future actor path violates that invariant;
            // absence of a reservation is never evidence of durable cleanup.
            let (_sender, result) =
                tokio::sync::watch::channel(Some(PreparationSettlement::Unavailable));
            *self
                .receipt
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(PreparationSettlementReceipt {
                    result,
                    original: None,
                });
            return;
        };
        let PreparationSettlementReservation {
            _permit,
            _serving_commit,
        } = reservation;
        let capacity = Arc::new(PreparationSettlementCapacity { _permit });
        let (sender, receiver) = tokio::sync::watch::channel(None);
        let (start, start_wait) = tokio::sync::oneshot::channel();
        let operation = crate::playback_control::PreparationExecutor::retained_operation_for_route(
            &self.context.route,
            staged_incarnation_id,
            &key,
            &request_fingerprint,
        );
        let task = tokio::spawn(run_original_preparation(PreparationRunInput {
            start: start_wait,
            context: Arc::clone(&self.context),
            capacity: Arc::clone(&capacity),
            serving_commit: _serving_commit,
            outcome,
            operation,
            sender,
        }));
        let original = Arc::new(OriginalPreparationController {
            task: tokio::sync::Mutex::new(OriginalPreparationJoin {
                task: Some(task),
                failed: false,
            }),
            joined: std::sync::atomic::AtomicBool::new(false),
            terminal: std::sync::atomic::AtomicBool::new(false),
            operation,
            _capacity: Some(capacity),
            _context: Arc::clone(&self.context),
        });
        let receipt = PreparationSettlementReceipt {
            result: receiver,
            original: Some(original),
        };
        operations.insert(
            key.clone(),
            ActivePreparationSettlement {
                request_fingerprint,
                receipt: receipt.clone(),
                replay_until: None,
                _context: Arc::clone(&self.context),
            },
        );
        *self
            .receipt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(receipt);
        drop(operations);

        // The actual original handle is registered before its task may run.
        let _ = start.send(());
    }
}

fn preparation_executor_for_context(
    context: &PreparationSettlementContext,
) -> crate::playback_control::PreparationExecutor {
    crate::playback_control::PreparationExecutor::new(
        Arc::clone(&context.state.store),
        Arc::clone(&context.gate),
        context.route.principal.clone(),
        context.route.playback_id.clone(),
        context.route.owner_node_id.clone(),
        context.route.owner_epoch,
    )
}

fn retain_preparation_store_result<T>(
    result: crate::playback_control::RetainedPreparationResult<T>,
    expected: crate::playback_control::PreparationStoreOperation,
    terminal: &mut Option<crate::playback_control::PreparationStoreTerminal>,
) -> T {
    if let Some(receipt) = result.terminal.filter(|receipt| receipt.matches(expected)) {
        *terminal = Some(receipt);
    }
    result.value
}

async fn settle_preparation_control(
    context: Arc<PreparationSettlementContext>,
    capacity: Arc<PreparationSettlementCapacity>,
    _serving_commit: tokio::sync::OwnedRwLockReadGuard<()>,
    outcome: crate::playback_control::PreparationControlOutcome,
    operation: crate::playback_control::PreparationStoreOperation,
    terminal: &mut Option<crate::playback_control::PreparationStoreTerminal>,
) -> PreparationSettlement {
    let state = &context.state;
    let route = &context.route;
    let start = &context.start;
    let recipe = &context.recipe;
    let request = &context.request;
    // The one acknowledgement status copy was reserved before actor mutation.
    // Arc-sharing removes all other repeated request/service DTO copies.
    let status = context.status.as_ref();
    let executor = preparation_executor_for_context(&context);
    let now = tokio::time::Instant::now();
    let deadline = now
        + state.hls_route_hooks.get().preparation_settlement_budget(
            &route.incarnation_id,
            PREPARATION_SETTLEMENT_RETRY_BUDGET,
        );
    state
        .hls_route_hooks
        .get()
        .before_preparation_settlement(&route.incarnation_id)
        .await;
    let staged_incarnation_id = match &outcome.preparation_directive {
        crate::playback_control::PreparationDirective::Commit {
            staged_incarnation_id,
        }
        | crate::playback_control::PreparationDirective::Abort {
            staged_incarnation_id,
            ..
        } => staged_incarnation_id.as_str(),
    };
    // Take the one process-local owner before the deadline/disable/wait paths
    // can do so. From here this detached settlement task owns the exact row,
    // actor slot, and worker until it commits or explicitly aborts them.
    let active_preparation = take_active_preparation(staged_incarnation_id);
    let deferred_fel = active_preparation
        .as_ref()
        .is_some_and(|stage| stage.deferred_fel);
    let acknowledgement_rejected = matches!(
        &outcome.preparation_directive,
        crate::playback_control::PreparationDirective::Abort {
            acknowledgement_rejected: true,
            ..
        }
    );
    let commit_acknowledgement = if matches!(
        &outcome.preparation_directive,
        crate::playback_control::PreparationDirective::Commit { .. }
    ) {
        status.cloned().and_then(|status| {
            let response_time = unix_ms();
            let result = crate::playback_control::LocalControlResult {
                disposition: outcome.disposition,
                accepted_sequence: outcome.accepted_sequence,
                action: outcome.action.clone(),
                action_suppressed: outcome.action_suppressed,
                preparation_directive: Some(outcome.preparation_directive.clone()),
                lease_expires_at_unix_ms: outcome.lease_expires_at_unix_ms,
                lease_timeout_ms: outcome.lease_timeout_ms,
                lease_state: outcome.lease_state,
                status,
                platform: outcome.platform,
                terminal_handoff: None,
                terminal_commit: None,
                selection: outcome.selection.clone(),
                #[cfg(target_os = "linux")]
                finite_client_slot: None,
            };
            let mut response =
                local_control_response(route, start, recipe, request, &result, response_time, None);
            // Answered in the receipt, not stamped on top of it afterwards. A
            // settled answer announces no successor — it carries no `Prepare`
            // action and its ask is consumed or aborted — and saying so here is
            // what makes the first answer and its own replay the same bytes.
            response.delivery.preparation = Some("none".to_owned());
            match (
                i64::try_from(request.sequence),
                request.fingerprint(),
                serde_json::to_string(&RetainedTerminalResponse {
                    platform: outcome.platform,
                    response,
                }),
            ) {
                (Ok(sequence), Some(request_fingerprint), Ok(response_json)) => {
                    Some(MediaSessionTerminalAck {
                        incarnation_id: route.incarnation_id.clone(),
                        session_id: route.session_id.clone(),
                        owner_node_id: route.owner_node_id.clone(),
                        owner_epoch: route.owner_epoch,
                        client_instance_id: request.client_instance_id.clone(),
                        sequence,
                        request_fingerprint,
                        response_json,
                        expires_at_ms: response_time
                            .saturating_add(crate::playback_control::TERMINAL_ACK_REPLAY_TTL_MS),
                        updated_at_ms: response_time,
                    })
                }
                _ => None,
            }
        })
    } else {
        None
    };
    let mut delay = PREPARATION_SETTLEMENT_RETRY_MIN;
    loop {
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        let settled: Result<PreparationSettlement, StoreError> = match &outcome
            .preparation_directive
        {
            crate::playback_control::PreparationDirective::Commit { .. } => {
                if !candidate_snapshot_current(
                    state,
                    staged_incarnation_id,
                    outcome.selection.capabilities.as_ref(),
                    active_preparation.as_ref(),
                )
                .await
                {
                    if executor
                        .reject_commit_retained(staged_incarnation_id, unix_ms(), Some(operation))
                        .await
                        .map(|result| retain_preparation_store_result(result, operation, terminal))
                        .is_ok_and(|rejected| rejected)
                    {
                        retire_prepared_incarnation(
                            state,
                            staged_incarnation_id,
                            "candidate target or decoder snapshot changed before commit",
                            deferred_fel,
                        )
                        .await;
                    }
                    return PreparationSettlement::Rejected;
                }
                let planned_commit_guard =
                    match active_preparation.as_ref().map(|active| active.purpose) {
                        Some(PreparationPurpose::PlannedRelocation(fence)) => {
                            let Ok(guard) = state.cluster.operations().claim_outage_operation()
                            else {
                                let wake = (tokio::time::Instant::now() + delay).min(deadline);
                                tokio::time::sleep_until(wake).await;
                                delay = delay
                                    .saturating_mul(2)
                                    .min(PREPARATION_SETTLEMENT_RETRY_MAX);
                                continue;
                            };
                            if !state.cluster.operations().outage_is_current(fence).await {
                                if let Some(active) = active_preparation.clone() {
                                    settle_cancelled_preparation(
                                        active,
                                        "planned relocation expired before commit",
                                    )
                                    .await;
                                } else if executor
                                    .reject_commit_retained(
                                        staged_incarnation_id,
                                        unix_ms(),
                                        Some(operation),
                                    )
                                    .await
                                    .map(|result| {
                                        retain_preparation_store_result(result, operation, terminal)
                                    })
                                    .is_ok_and(|rejected| rejected)
                                {
                                    retire_prepared_incarnation(
                                        state,
                                        staged_incarnation_id,
                                        "planned relocation expired before commit",
                                        deferred_fel,
                                    )
                                    .await;
                                }
                                return PreparationSettlement::Rejected;
                            }
                            Some(guard)
                        }
                        _ => None,
                    };
                if active_preparation.is_none()
                    && !planned_preparation_still_current(state, staged_incarnation_id).await
                {
                    match executor
                        .reject_commit_retained(staged_incarnation_id, unix_ms(), Some(operation))
                        .await
                        .map(|result| retain_preparation_store_result(result, operation, terminal))
                    {
                        Ok(rejected) => {
                            if rejected {
                                retire_prepared_incarnation(
                                    state,
                                    staged_incarnation_id,
                                    "planned relocation expired before commit",
                                    deferred_fel,
                                )
                                .await;
                            }
                            return PreparationSettlement::Rejected;
                        }
                        Err(_) => return PreparationSettlement::Unavailable,
                    }
                }
                if state
                    .hls_route_hooks
                    .get()
                    .preparation_settlement_fault(&route.incarnation_id)
                {
                    let wake = (tokio::time::Instant::now() + delay).min(deadline);
                    tokio::time::sleep_until(wake).await;
                    delay = delay
                        .saturating_mul(2)
                        .min(PREPARATION_SETTLEMENT_RETRY_MAX);
                    continue;
                }
                if let Some(acknowledgement) = commit_acknowledgement.clone() {
                    let committed = executor
                        .commit_retained(
                            staged_incarnation_id,
                            unix_ms(),
                            outcome.lease_expires_at_unix_ms,
                            Some(acknowledgement),
                            Some(operation),
                        )
                        .await
                        .map(|result| retain_preparation_store_result(result, operation, terminal));
                    // A cancellation/exit request needs this same gate, so it
                    // cannot clear the exact fence between the predicate above
                    // and the durable pointer CAS.
                    drop(planned_commit_guard);
                    match committed {
                        Ok(crate::playback_control::PreparationCommitOutcome::Committed(
                            commit,
                        ))
                        | Ok(crate::playback_control::PreparationCommitOutcome::Replayed(commit)) =>
                        {
                            settle_committed_preparation(state, &commit).await;
                            let presented_local_session = commit
                                .route
                                .principal
                                .local_user_id()
                                .filter(|_| commit.route.owner_node_id == state.node_id)
                                .zip(uuid::Uuid::parse_str(&commit.route.session_id).ok());
                            Ok(commit
                                .control_receipt
                                .filter(|receipt| {
                                    commit_acknowledgement.as_ref().is_some_and(|expected| {
                                        terminal_ack_matches(receipt, expected)
                                    })
                                })
                                .and_then(|receipt| {
                                    serde_json::from_str::<RetainedTerminalResponse>(
                                        &receipt.response_json,
                                    )
                                    .ok()
                                })
                                .map(|retained| {
                                    PreparationSettlement::Committed(Arc::new(
                                        PreparationCommittedAnswer {
                                            response: retained.response,
                                            presented_local_session,
                                            _capacity: Arc::clone(&capacity),
                                            _context: Arc::clone(&context),
                                        },
                                    ))
                                })
                                .unwrap_or(PreparationSettlement::Unavailable))
                        }
                        Ok(crate::playback_control::PreparationCommitOutcome::Refused) => {
                            if let Some(active) = active_preparation.as_ref() {
                                retire_prepared_worker(
                                    state,
                                    &active.preparation.owner_node_id,
                                    staged_incarnation_id,
                                    &active.preparation.session_id,
                                    active.owner_epoch,
                                    "prepared successor commit refused",
                                    active.deferred_fel,
                                )
                                .await;
                            } else {
                                retire_prepared_incarnation(
                                    state,
                                    staged_incarnation_id,
                                    "prepared successor commit refused",
                                    deferred_fel,
                                )
                                .await;
                            }
                            Ok(PreparationSettlement::Rejected)
                        }
                        Err(error) => Err(error),
                    }
                } else {
                    // A status snapshot is needed only to construct the exact
                    // successful response. If it disappeared after actor
                    // acceptance, convert the reserved commit to an abort and
                    // durably clean it up instead of leaving Committing stuck.
                    match executor
                        .reject_commit_retained(staged_incarnation_id, unix_ms(), Some(operation))
                        .await
                        .map(|result| retain_preparation_store_result(result, operation, terminal))
                    {
                        Ok(rejected) => {
                            if rejected {
                                retire_prepared_incarnation(
                                    state,
                                    staged_incarnation_id,
                                    "prepared successor commit response unavailable",
                                    deferred_fel,
                                )
                                .await;
                            }
                            Ok(PreparationSettlement::Unavailable)
                        }
                        Err(error) => Err(error),
                    }
                }
            }
            crate::playback_control::PreparationDirective::Abort { .. } => {
                match executor
                    .abort_retained(staged_incarnation_id, unix_ms(), Some(operation))
                    .await
                    .map(|result| retain_preparation_store_result(result, operation, terminal))
                {
                    Ok(aborted) => {
                        if aborted {
                            // A client that failed or aborted its successor
                            // reports its own reason. Every other abort is
                            // this server's, of a successor the client may
                            // never have been offered.
                            let client_ended =
                                request.acknowledgement.as_ref().is_some_and(|ack| {
                                    matches!(
                                    ack.state,
                                    crate::playback_control::AcknowledgementState::Failed
                                        | crate::playback_control::AcknowledgementState::Aborted
                                )
                                });
                            if let Some(active) = active_preparation
                                .as_ref()
                                .filter(|active| active.processed_upgrade && !client_ended)
                            {
                                super::processed_upgrade::report_withdrawn_successor(
                                    &active.preparation.expected_predecessor_incarnation_id,
                                    "prepared successor aborted",
                                );
                            }
                            if let Some(active) = active_preparation.as_ref() {
                                retire_prepared_worker(
                                    state,
                                    &active.preparation.owner_node_id,
                                    staged_incarnation_id,
                                    &active.preparation.session_id,
                                    active.owner_epoch,
                                    "prepared successor aborted",
                                    active.deferred_fel,
                                )
                                .await;
                            } else {
                                retire_prepared_incarnation(
                                    state,
                                    staged_incarnation_id,
                                    "prepared successor aborted",
                                    deferred_fel,
                                )
                                .await;
                            }
                        }
                        Ok(if !aborted {
                            PreparationSettlement::Unavailable
                        } else if acknowledgement_rejected {
                            PreparationSettlement::Rejected
                        } else {
                            PreparationSettlement::Aborted
                        })
                    }
                    Err(error) => Err(error),
                }
            }
        };
        match settled {
            Ok(result) => return result,
            Err(_) => {
                let wake = (tokio::time::Instant::now() + delay).min(deadline);
                tokio::time::sleep_until(wake).await;
                delay = delay
                    .saturating_mul(2)
                    .min(PREPARATION_SETTLEMENT_RETRY_MAX);
            }
        }
    }
    if matches!(
        &outcome.preparation_directive,
        crate::playback_control::PreparationDirective::Commit { .. }
    ) && executor
        .reject_commit_retained(staged_incarnation_id, unix_ms(), Some(operation))
        .await
        .map(|result| retain_preparation_store_result(result, operation, terminal))
        .is_ok_and(|rejected| rejected)
    {
        retire_prepared_incarnation(
            state,
            staged_incarnation_id,
            "prepared successor commit settlement expired",
            deferred_fel,
        )
        .await;
    }
    if let Some(active) = active_preparation {
        settle_cancelled_preparation(active, "prepared successor settlement expired").await;
    }
    PreparationSettlement::Unavailable
}

async fn planned_preparation_still_current(
    state: &Arc<PreparationSettlementServices>,
    incarnation_id: &str,
) -> bool {
    let Ok(Some(route)) = state
        .store
        .media_session_route_by_incarnation(incarnation_id)
        .await
    else {
        return false;
    };
    let Ok(response) = serde_json::from_str::<serde_json::Value>(&route.response_json) else {
        return false;
    };
    let reason = response
        .get(PREPARATION_REASON_RESPONSE_FIELD)
        .and_then(serde_json::Value::as_str);
    let Some(reason) = reason else {
        return true;
    };
    state
        .cluster
        .operations()
        .current_outage()
        .await
        .is_some_and(|fence| reason == format!("planned_relocation:{}", fence.identity()))
}

async fn retire_prepared_incarnation(
    state: &Arc<PreparationSettlementServices>,
    staged_incarnation_id: &str,
    reason: &'static str,
    deferred_fel: bool,
) {
    let route = tokio::time::timeout(
        PREPARATION_STORE_BUDGET,
        state
            .store
            .media_session_route_by_incarnation(staged_incarnation_id),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .flatten()
    .filter(|route| route.state == "ended" && route.terminal_reason.as_deref() == Some("replaced"));
    if let Some(route) = route {
        let deferred_fel = deferred_fel
            || super::create::deferred_fel_stage_enhancement(&route.response_json).is_some();
        retire_prepared_worker(
            state,
            &route.owner_node_id,
            &route.incarnation_id,
            &route.session_id,
            route.owner_epoch,
            reason,
            deferred_fel,
        )
        .await;
    }
}

/// Project the exact predecessor once its intentional drain retires it, then
/// clear a committed successor's control publication fence. If the fast proof
/// cannot be obtained, arm the existing full response-lifetime safety
/// boundary; the lease reconciler also resumes that durable state after a
/// crash.
async fn settle_committed_preparation(
    state: &Arc<PreparationSettlementServices>,
    commit: &plurx_core::domain::MediaSessionPreparationCommit,
) {
    let successor = commit.route.clone();
    state
        .transcode
        .promote_prepared_session(&successor.session_id)
        .await;
    // The staged link proof ends with the stage: the committed successor is
    // an ordinary binding, not a staged one waiting out its deadline.
    state
        .link_receipts
        .settle_committed(&successor, &state.node_id);
    state.media_sessions.cache_route(successor.clone()).await;
    if successor.owner_node_id == state.node_id {
        state.media_sessions.seed_owned_lease(&successor).await;
    }
    if successor.publication_ready_at_ms == 0 {
        return;
    }
    let authority = state.cluster.authority();
    let Some(admitted_generation) = authority.admit() else {
        return;
    };
    let predecessor = commit
        .predecessor
        .as_ref()
        .map(|route| route.incarnation_id.clone());
    let state = Arc::clone(state);
    tokio::spawn(async move {
        publish_committed_preparation(
            state,
            successor,
            predecessor,
            authority,
            admitted_generation,
        )
        .await;
    });
}

/// Continue publication independently of the four-second control exchange.
/// The commit is already durable and replayable; making its response wait for
/// a draining predecessor would turn success into a false 503. Prepared media
/// remains authorized by its durable response marker and current pointer while
/// this task proves the control-plane publication boundary.
async fn publish_committed_preparation(
    state: Arc<PreparationSettlementServices>,
    successor: MediaSessionRoute,
    predecessor: Option<String>,
    authority: crate::serving_fence::ServingAuthority,
    admitted_generation: u64,
) {
    if let Some(predecessor_incarnation) = predecessor.as_ref() {
        let deadline = tokio::time::Instant::now() + PREDECESSOR_PROJECTION_FAST_WINDOW;
        if project_activation_predecessor_until(&state, predecessor_incarnation, deadline).await
            && matches!(
                complete_activation_handoff_until(
                    &state,
                    &successor,
                    MediaSessionProjectionCompletion::PredecessorAcknowledged,
                    &authority,
                    admitted_generation,
                    deadline,
                )
                .await,
                ActivationHandoffVerdict::Ready | ActivationHandoffVerdict::SuccessorGone
            )
        {
            return;
        }
    }

    let now_ms = unix_ms();
    let not_before_ms = now_ms.saturating_add(
        i64::try_from(TERMINAL_PROJECTION_SAFETY_WINDOW.as_millis()).unwrap_or(i64::MAX),
    );
    let arm_deadline = tokio::time::Instant::now() + ACTIVATION_STORE_DEADLINE;
    let Some(_guard) = authority
        .commit_guard_before(admitted_generation, arm_deadline.into_std())
        .await
    else {
        return;
    };
    let armed = tokio::time::timeout_at(
        arm_deadline,
        state.store.arm_media_session_handoff(
            &successor.incarnation_id,
            &successor.owner_node_id,
            successor.owner_epoch,
            not_before_ms,
            now_ms,
        ),
    )
    .await;
    let Ok(Ok(Some(armed))) = armed else {
        return;
    };
    drop(_guard);
    state.media_sessions.cache_route(armed.clone()).await;
    if let Some(predecessor_incarnation) = predecessor {
        let _ = settle_armed_activation_handoff(
            &state,
            predecessor_incarnation,
            armed,
            authority,
            admitted_generation,
        )
        .await;
    }
}

struct DurableTerminalCommitter {
    store: Arc<dyn plurx_core::store::Store>,
    route: MediaSessionRoute,
    start: StartResponse,
    recipe: RemoteStartRequest,
    request: crate::playback_control::ControlRequestV1,
    faults: Option<Arc<TerminalCommitFaults>>,
    // Last: destroy the retained context before returning its original quota.
    _allocation: Option<crate::playback_control::ActorPayloadAllocation>,
}

pub(super) const TERMINAL_COMMIT_RETRY_BUDGET: Duration = Duration::from_secs(5);
const TERMINAL_COMMIT_RETRY_MIN: Duration = Duration::from_millis(25);
const TERMINAL_COMMIT_RETRY_MAX: Duration = Duration::from_millis(500);

fn terminal_ack_matches(
    stored: &MediaSessionTerminalAck,
    acknowledgement: &MediaSessionTerminalAck,
) -> bool {
    stored.incarnation_id == acknowledgement.incarnation_id
        && stored.session_id == acknowledgement.session_id
        && stored.owner_node_id == acknowledgement.owner_node_id
        && stored.owner_epoch == acknowledgement.owner_epoch
        && stored.client_instance_id == acknowledgement.client_instance_id
        && stored.sequence == acknowledgement.sequence
        && stored.request_fingerprint == acknowledgement.request_fingerprint
        && stored.response_json == acknowledgement.response_json
}

pub(super) async fn terminal_io_before<T>(
    deadline: tokio::time::Instant,
    operation: impl std::future::Future<Output = T>,
) -> Option<T> {
    tokio::time::timeout_at(deadline, operation).await.ok()
}

async fn terminal_ack_is_visible_before(
    store: &dyn plurx_core::store::Store,
    acknowledgement: &MediaSessionTerminalAck,
    deadline: tokio::time::Instant,
) -> bool {
    terminal_io_before(
        deadline,
        store.media_session_terminal_ack(&acknowledgement.session_id, unix_ms()),
    )
    .await
    .and_then(Result::ok)
    .flatten()
    .as_ref()
    .is_some_and(|stored| terminal_ack_matches(stored, acknowledgement))
}

#[derive(Default)]
pub(super) struct TerminalCommitFaults {
    pub(super) fail_before_commit: std::sync::atomic::AtomicUsize,
    pub(super) fail_after_commit: std::sync::atomic::AtomicUsize,
}

impl TerminalCommitFaults {
    fn consume(counter: &std::sync::atomic::AtomicUsize) -> bool {
        counter
            .try_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |remaining| remaining.checked_sub(1),
            )
            .is_ok()
    }
}

async fn persist_terminal_ack(
    store: Arc<dyn plurx_core::store::Store>,
    acknowledgement: MediaSessionTerminalAck,
) -> bool {
    persist_terminal_ack_with_faults(store, acknowledgement, None).await
}

pub(super) async fn persist_terminal_ack_with_faults(
    store: Arc<dyn plurx_core::store::Store>,
    acknowledgement: MediaSessionTerminalAck,
    faults: Option<&TerminalCommitFaults>,
) -> bool {
    let remaining_ms = acknowledgement.expires_at_ms.saturating_sub(unix_ms());
    let Some(remaining_ms) = u64::try_from(remaining_ms)
        .ok()
        .filter(|remaining| *remaining > 0)
    else {
        return false;
    };
    let now = tokio::time::Instant::now();
    let acknowledgement_deadline = now
        .checked_add(Duration::from_millis(remaining_ms))
        .unwrap_or(now);
    let deadline = (now + TERMINAL_COMMIT_RETRY_BUDGET).min(acknowledgement_deadline);
    let mut delay = TERMINAL_COMMIT_RETRY_MIN;
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return false;
        }
        let fail_before =
            faults.is_some_and(|faults| TerminalCommitFaults::consume(&faults.fail_before_commit));
        let write = if fail_before {
            Some(Err(()))
        } else {
            let write = match terminal_io_before(
                deadline,
                store.record_media_session_terminal_ack(&acknowledgement),
            )
            .await
            {
                Some(Ok(persisted)) => Ok(persisted),
                Some(Err(_)) => Err(()),
                None => return false,
            };
            let fail_after = write == Ok(true)
                && faults
                    .is_some_and(|faults| TerminalCommitFaults::consume(&faults.fail_after_commit));
            Some(if fail_after { Err(()) } else { write })
        };
        match write {
            Some(Ok(true)) => return true,
            Some(Ok(false)) => {
                // `false` is normally a definitive route/identity conflict,
                // but first resolve an earlier unknown commit of these exact
                // immutable bytes.
                return terminal_ack_is_visible_before(store.as_ref(), &acknowledgement, deadline)
                    .await;
            }
            Some(Err(_))
                if terminal_ack_is_visible_before(store.as_ref(), &acknowledgement, deadline)
                    .await =>
            {
                // The write may have committed before its answer was lost.
                // Read-after-unknown prevents a second outcome from replacing
                // the accepted terminal response.
                return true;
            }
            Some(Err(_)) => {}
            None => unreachable!("write outcome is always classified"),
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return false;
        }
        let wake = now.checked_add(delay).unwrap_or(deadline).min(deadline);
        tokio::time::sleep_until(wake).await;
        delay = delay.saturating_mul(2).min(TERMINAL_COMMIT_RETRY_MAX);
    }
}

impl crate::playback_control::TerminalControlCommitter for DurableTerminalCommitter {
    #[cfg(target_os = "linux")]
    fn requested_heap_bytes(&self) -> Option<usize> {
        terminal_memory::committer(self)
    }

    fn start(
        &self,
        result: &crate::playback_control::LocalControlResult,
    ) -> crate::playback_control::TerminalCommitReceipt {
        #[cfg(target_os = "linux")]
        let finite_terminal_slot = if let Some(source) = result.finite_client_slot.as_ref() {
            let Some(payload) = crate::playback_control::MAX_RESPONSE_BYTES.checked_mul(4) else {
                return unavailable_terminal_commit(result.terminal_handoff.clone());
            };
            match source.reserve_related(payload) {
                Ok(slot) => Some(slot),
                Err(_) => return unavailable_terminal_commit(result.terminal_handoff.clone()),
            }
        } else {
            None
        };
        let server_time_unix_ms = unix_ms();
        let mut response = local_control_response(
            &self.route,
            &self.start,
            &self.recipe,
            &self.request,
            result,
            server_time_unix_ms,
            // The session is ending. Subtitle readiness is a fact about a
            // stream that will keep serving segments, and this one will not;
            // absent is the honest answer, and this trait method cannot await
            // a probe anyway.
            None,
        );
        // Answered in the receipt, not stamped on top of it afterwards. A
        // settled answer announces no successor — it carries no `Prepare`
        // action and its ask is consumed or aborted — and saying so here is
        // what makes the first answer and its own replay the same bytes.
        response.delivery.preparation = Some("none".to_owned());
        // Persist the outcome before the commit machinery, because a terminal
        // is the thing most worth explaining after a restart and the atomics
        // that count it do not survive one. `durable_outcome` decides what
        // deserves a row; this only carries it to the store.
        //
        // Not awaited and not fatal: `emit` spawns, and a telemetry write that
        // fails must not turn a terminal the viewer's client is waiting on
        // into an error. Losing the row is worse than not having it only if
        // the alternative is losing the terminal.
        {
            let metrics = crate::playback_control::action_metrics(
                &response.action,
                &response.delivery,
                &self.request,
                result.action_suppressed,
            );
            if let Some(event) = crate::playback_control::durable_outcome(
                &response.action,
                &response.delivery,
                &self.request,
                &metrics,
                server_time_unix_ms,
            ) {
                crate::telemetry::emit(Arc::clone(&self.store), event);
            }
        }
        let retained_response = RetainedTerminalResponseRef {
            platform: result.platform,
            response: &response,
        };
        #[cfg(target_os = "linux")]
        let response_json = if finite_terminal_slot.is_some() {
            fixed_finite_control_json(&retained_response)
                .and_then(|bytes| String::from_utf8(bytes).ok())
        } else {
            serde_json::to_string(&retained_response).ok()
        };
        #[cfg(not(target_os = "linux"))]
        let response_json = serde_json::to_string(&retained_response).ok();
        let identity = (
            i64::try_from(self.request.sequence),
            self.request.fingerprint(),
        );
        let handoff = result.terminal_handoff.clone();
        let (Some(response_json), (Ok(sequence), Some(request_fingerprint))) =
            (response_json, identity)
        else {
            return unavailable_terminal_commit(handoff);
        };
        let acknowledgement = MediaSessionTerminalAck {
            incarnation_id: self.route.incarnation_id.clone(),
            session_id: self.route.session_id.clone(),
            owner_node_id: self.route.owner_node_id.clone(),
            owner_epoch: self.route.owner_epoch,
            client_instance_id: self.request.client_instance_id.clone(),
            sequence,
            request_fingerprint,
            response_json,
            expires_at_ms: server_time_unix_ms
                .saturating_add(crate::playback_control::TERMINAL_ACK_REPLAY_TTL_MS),
            updated_at_ms: server_time_unix_ms,
        };
        #[cfg(target_os = "linux")]
        let finite_retry_payload = if let Some(slot) = finite_terminal_slot.as_ref() {
            let Some(payload) = response
                .requested_heap_bytes()
                .and_then(|bytes| {
                    bytes.checked_add(terminal_ack_clone_heap_bytes(&acknowledgement)?)
                })
                .and_then(|bytes| bytes.checked_add(self.route.session_id.capacity()))
            else {
                return unavailable_terminal_commit(handoff);
            };
            let Some(initial) = response.requested_heap_bytes().and_then(|bytes| {
                bytes.checked_add(terminal_ack_clone_heap_bytes(&acknowledgement)?)
            }) else {
                return unavailable_terminal_commit(handoff);
            };
            if acknowledgement.response_json.len() > crate::playback_control::MAX_RESPONSE_BYTES
                || slot.validate_actual(initial).is_err()
            {
                return unavailable_terminal_commit(handoff);
            }
            Some(payload)
        } else {
            None
        };
        let store = Arc::clone(&self.store);
        let faults = self.faults.clone();
        // A terminal exchange on a *draining* predecessor is not receipted,
        // and that is the whole handling.
        //
        // The receipt table holds one row per `session_id`, and on a draining
        // predecessor that row is already the commit's: the prepared commit
        // runs on this route and retains its reply here. Until the drain, no
        // second receipted exchange could reach a predecessor, because the
        // commit ended it in the same transaction. Now the viewer closing the
        // player sends `demand: end` to a session that is still live, and a
        // write that loses to the commit receipt reads back as "not durably
        // committed" — a 503 the client retries twice a second for the rest
        // of the window.
        //
        // Ending the row is a better answer than a receipt anyway. The
        // retained reply exists so a lost terminal answer can be replayed;
        // once this row is `ended`, a client that missed the reply asks again
        // and gets `410 session_ended` from the row itself, which is the same
        // terminal by a shorter path. So the drain ends here, early, and the
        // commit keeps the receipt slot it needs for its own replay.
        //
        // `end_media_session` rather than the owner-scoped CAS: the lease
        // boundary on this route was read when the request arrived and the
        // owner's tick renews every three seconds, so an exact-boundary CAS
        // would lose a race it has no reason to enter. The pointer delete
        // inside it is guarded on this exact incarnation, and the pointer
        // names the successor, so ending the predecessor cannot take it.
        let draining = self.route.drain_deadline_ms.is_some();
        let session_id = self.route.session_id.clone();
        crate::playback_control::TerminalCommitReceipt::retryable_until(
            acknowledgement.expires_at_ms,
            move |attempt| {
                #[cfg(target_os = "linux")]
                let finite_retry_slot = if let Some(source) = finite_terminal_slot.as_ref() {
                    match source.reserve_related(finite_retry_payload.expect("finite retry size")) {
                        Ok(slot) => Some(slot),
                        Err(_) => {
                            attempt.complete(Err(()));
                            return;
                        }
                    }
                } else {
                    None
                };
                let store = Arc::clone(&store);
                let acknowledgement = acknowledgement.clone();
                let response = response.clone();
                let handoff = handoff.clone();
                let faults = faults.clone();
                let session_id = session_id.clone();
                if let Some(handoff) = &handoff {
                    handoff.restart();
                }
                tokio::spawn(async move {
                    let persisted = if draining {
                        matches!(
                            store
                                .end_media_session(&session_id, "superseded", unix_ms())
                                .await,
                            Ok(Some(_))
                        )
                    } else {
                        match faults {
                            Some(faults) => {
                                persist_terminal_ack_with_faults(
                                    store,
                                    acknowledgement,
                                    Some(faults.as_ref()),
                                )
                                .await
                            }
                            None => persist_terminal_ack(store, acknowledgement).await,
                        }
                    };
                    if let Some(handoff) = handoff {
                        handoff.complete();
                    }
                    attempt.complete_answer(if persisted {
                        Ok(crate::playback_control::TerminalControlAnswer {
                            response,
                            #[cfg(target_os = "linux")]
                            finite_slot: finite_retry_slot,
                        })
                    } else {
                        Err(())
                    });
                });
            },
        )
    }
}

pub(crate) struct TerminalAckReplay {
    response: crate::playback_control::ControlResponseV1,
    pub(super) platform: Option<crate::playback_control::ClientPlatform>,
}

pub(crate) async fn terminal_ack_replay(
    state: &AppState,
    route: &MediaSessionRoute,
    request: &crate::playback_control::ControlRequestV1,
    deadline_unix_ms: i64,
) -> Result<Option<TerminalAckReplay>, ()> {
    if request.demand != crate::playback_control::PlaybackDemand::End {
        return Ok(None);
    }
    let Some(acknowledgement) = state
        .store
        .media_session_terminal_ack(&route.session_id, unix_ms())
        .await
        .map_err(|_| ())?
    else {
        return Ok(None);
    };
    if acknowledgement.incarnation_id != route.incarnation_id
        || acknowledgement.owner_node_id != route.owner_node_id
        || acknowledgement.owner_epoch != route.owner_epoch
        || acknowledgement.client_instance_id != request.client_instance_id
        || u64::try_from(acknowledgement.sequence).ok() != Some(request.sequence)
        || request.fingerprint().as_deref() != Some(acknowledgement.request_fingerprint.as_str())
    {
        return Ok(None);
    }
    let relay = crate::playback_control::ControlRelayRequest {
        session_id: route.session_id.clone(),
        generation: route.incarnation_id.clone(),
        expected_owner_node_id: route.owner_node_id.clone(),
        expected_owner_epoch: route.owner_epoch,
        deadline_unix_ms,
        control: request.clone(),
    };
    let retained = serde_json::from_str::<RetainedTerminalResponse>(&acknowledgement.response_json)
        .map(|retained| TerminalAckReplay {
            response: retained.response,
            platform: Some(retained.platform),
        })
        // Compatibility with terminal acknowledgements written by an earlier M3
        // build. New writes always retain platform independently of a retry's
        // optional capabilities.
        .or_else(|_| {
            serde_json::from_str::<crate::playback_control::ControlResponseV1>(
                &acknowledgement.response_json,
            )
            .map(|response| TerminalAckReplay {
                response,
                platform: request.capabilities.as_ref().map(|caps| caps.platform),
            })
        })
        .map_err(|_| ())?;
    retained
        .response
        .is_valid_for(&relay)
        .then_some(retained)
        .map(Some)
        .ok_or(())
}

pub(crate) async fn preparation_ack_replay(
    state: &AppState,
    route: &MediaSessionRoute,
    request: &crate::playback_control::ControlRequestV1,
    deadline_unix_ms: i64,
) -> Result<Option<TerminalAckReplay>, ()> {
    // Gated on the receipt, not on the route's state.
    //
    // The state check was the same fact by a different name — the commit
    // retires the predecessor in its own transaction, so `ended`/`superseded`
    // and "this commit already happened" were one condition. §4 has to break
    // that pairing: a predecessor a client may still be displaying cannot be
    // retired at commit, and the moment it is not, a client whose commit
    // response was lost would be answered by the live control plane instead of
    // by the exact durable answer — the one case §4 says must always replay.
    //
    // The receipt is a stricter fence than the state was. Its two writers are
    // the commit transaction and `record_media_session_terminal_ack`, which
    // ends the session in the same transaction, and every field of the
    // exchange is compared below: incarnation, owner, epoch, client instance,
    // sequence and request fingerprint. Only the byte-identical request that
    // produced a receipt can replay it, so a live serving session cannot have
    // a real exchange short-circuited.
    if !matches!(
        request.acknowledgement.as_ref().map(|ack| ack.state),
        Some(crate::playback_control::AcknowledgementState::Committed)
    ) {
        return Ok(None);
    }
    let Some(receipt) = state
        .store
        .media_session_terminal_ack(&route.session_id, unix_ms())
        .await
        .map_err(|_| ())?
    else {
        return Ok(None);
    };
    if receipt.incarnation_id != route.incarnation_id
        || receipt.owner_node_id != route.owner_node_id
        || receipt.owner_epoch != route.owner_epoch
        || receipt.client_instance_id != request.client_instance_id
        || u64::try_from(receipt.sequence).ok() != Some(request.sequence)
        || request.fingerprint().as_deref() != Some(receipt.request_fingerprint.as_str())
    {
        return Ok(None);
    }
    let retained =
        serde_json::from_str::<RetainedTerminalResponse>(&receipt.response_json).map_err(|_| ())?;
    let relay = crate::playback_control::ControlRelayRequest {
        session_id: route.session_id.clone(),
        generation: route.incarnation_id.clone(),
        expected_owner_node_id: route.owner_node_id.clone(),
        expected_owner_epoch: route.owner_epoch,
        deadline_unix_ms,
        control: request.clone(),
    };
    retained
        .response
        .is_valid_for(&relay)
        .then_some(TerminalAckReplay {
            response: retained.response,
            platform: Some(retained.platform),
        })
        .map(Some)
        .ok_or(())
}

pub(crate) fn terminal_ack_response(replay: TerminalAckReplay) -> Response {
    crate::playback_control::record(crate::playback_control::MetricOutcome::Replay);
    if let Some(platform) = replay.platform {
        crate::playback_control::record_platform(
            crate::playback_control::MetricOutcome::Replay,
            platform,
        );
    }
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(replay.response),
    )
        .into_response()
}

#[cfg(test)]
pub(super) async fn control_inner(
    state: AppState,
    session: String,
    body: Bytes,
    deadline_unix_ms: i64,
) -> Response {
    control_inner_observed(state, session, body, deadline_unix_ms, None).await
}

async fn control_inner_observed(
    state: AppState,
    session: String,
    body: Bytes,
    deadline_unix_ms: i64,
    observation: Option<super::prepared_link::HttpObservation>,
) -> Response {
    if uuid::Uuid::parse_str(&session).is_err() {
        crate::playback_control::record(crate::playback_control::MetricOutcome::Gone);
        return control_error(
            StatusCode::NOT_FOUND,
            "session_gone",
            "no active or durable media session has this capability",
            None,
            None,
            None,
            None,
        );
    }
    let request = match serde_json::from_slice::<crate::playback_control::ControlRequestV1>(&body) {
        Ok(request) => request,
        Err(_) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Invalid);
            return control_error(
                StatusCode::BAD_REQUEST,
                "invalid_control",
                "the control body is not valid protocol v1 JSON",
                None,
                None,
                None,
                None,
            );
        }
    };
    let route = match state.media_sessions.control_route(&session).await {
        Ok(Some(route)) => route,
        Ok(None) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Gone);
            return control_error(
                StatusCode::NOT_FOUND,
                "session_gone",
                "no active or durable media session has this capability",
                None,
                None,
                None,
                None,
            );
        }
        Err(error) => {
            super::fence::note_control_route_failure(&error);
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            return control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "the durable media route is temporarily unavailable",
                None,
                None,
                Some(500),
                None,
            );
        }
    };
    if let Some(refusal) = library_channel_control_refusal(&state, &route).await {
        return refusal;
    }
    let owner_epoch = match u64::try_from(route.owner_epoch)
        .ok()
        .filter(|epoch| *epoch > 0)
    {
        Some(epoch) => epoch,
        None => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            return control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "the durable media route has an invalid owner epoch",
                Some(route.incarnation_id),
                None,
                Some(500),
                None,
            );
        }
    };
    let start = match control_start_response(&route) {
        Some(start) => start,
        None => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Gone);
            return control_error(
                StatusCode::NOT_FOUND,
                "session_gone",
                "playback control was not advertised for this session",
                None,
                None,
                None,
                None,
            );
        }
    };
    let recipe = match serde_json::from_str::<RemoteStartRequest>(&route.recipe_json) {
        Ok(recipe) => recipe,
        Err(_) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            return control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "the durable delivery recipe is unreadable",
                Some(route.incarnation_id),
                Some(owner_epoch),
                Some(500),
                None,
            );
        }
    };
    if let Err(field) = request.validate(
        start.duration_ms,
        crate::media_sessions::target_duration_ms(&recipe),
    ) {
        crate::playback_control::record(crate::playback_control::MetricOutcome::Invalid);
        return control_error(
            StatusCode::BAD_REQUEST,
            "invalid_control",
            "a control field is outside the bounded v1 contract",
            Some(route.incarnation_id),
            Some(owner_epoch),
            None,
            Some(field),
        );
    }
    if request.generation != route.incarnation_id {
        crate::playback_control::record(crate::playback_control::MetricOutcome::Stale);
        return control_error(
            StatusCode::CONFLICT,
            "stale_control",
            "the control generation is no longer current",
            Some(route.incarnation_id),
            Some(owner_epoch),
            None,
            None,
        );
    }
    if request.control_epoch != owner_epoch {
        crate::playback_control::record(crate::playback_control::MetricOutcome::OwnerChanged);
        return control_error(
            StatusCode::CONFLICT,
            "owner_changed",
            "the media session owner epoch changed",
            Some(route.incarnation_id),
            Some(owner_epoch),
            None,
            None,
        );
    }
    match terminal_ack_replay(&state, &route, &request, deadline_unix_ms).await {
        Ok(Some(replay)) => return terminal_ack_response(replay),
        Ok(None) => {}
        Err(()) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            return control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "the terminal control acknowledgement is temporarily unavailable",
                Some(route.incarnation_id.clone()),
                Some(owner_epoch),
                Some(500),
                None,
            );
        }
    }
    match preparation_ack_replay(&state, &route, &request, deadline_unix_ms).await {
        Ok(Some(replay)) => return terminal_ack_response(replay),
        Ok(None) => {}
        Err(()) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            return control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "the preparation acknowledgement replay is temporarily unavailable",
                Some(route.incarnation_id.clone()),
                Some(owner_epoch),
                Some(500),
                None,
            );
        }
    }
    if let Err(retry_after_ms) = state.media_sessions.admit_control(&session) {
        crate::playback_control::record(crate::playback_control::MetricOutcome::RateLimited);
        return control_error(
            StatusCode::TOO_MANY_REQUESTS,
            "control_rate_limited",
            "the ingress control budget is exhausted",
            None,
            None,
            Some(retry_after_ms),
            None,
        );
    }
    if route.state != "active" {
        crate::playback_control::record(crate::playback_control::MetricOutcome::Gone);
        return (StatusCode::GONE, [(header::CACHE_CONTROL, "no-store")], Json(serde_json::json!({
            "code": "session_ended", "message": "this media session has ended or been superseded",
            "generation": route.incarnation_id, "control_epoch": owner_epoch,
            "terminal_reason": crate::vodserve::Terminal::from_durable_reason(route.terminal_reason.as_deref())
                .map(|cause| cause.durable_reason()),
        }))).into_response();
    }
    if let Some(refusal) =
        control_exchange_refusal(state.store.as_ref(), &route, Some(owner_epoch)).await
    {
        return refusal;
    }
    if route.owner_node_id != state.node_id {
        let relay = crate::playback_control::ControlRelayRequest {
            session_id: session.clone(),
            generation: route.incarnation_id.clone(),
            expected_owner_node_id: route.owner_node_id.clone(),
            expected_owner_epoch: route.owner_epoch,
            deadline_unix_ms,
            control: request,
        };
        return match state
            .media_sessions
            .control(&route.owner_node_id, &relay)
            .await
        {
            Ok(response) => response,
            Err(_) => {
                crate::playback_control::record(
                    crate::playback_control::MetricOutcome::Unavailable,
                );
                control_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "control_unavailable",
                    "the owning media worker did not answer the control exchange",
                    Some(route.incarnation_id),
                    Some(owner_epoch),
                    Some(500),
                    None,
                )
            }
        };
    }
    let response =
        control_local_observed(&state, &route, request, deadline_unix_ms, observation).await;
    with_current_processing_header(&state, &route, response).await
}

/// Revalidate a durable following purpose at every normal control exchange.
/// The session UUID is still the bearer capability, but it cannot keep a
/// deleted, disabled, or newly-hidden channel alive. Ordinary VOD response
/// JSON has no `library_channel` member and pays only one object lookup.
pub(super) async fn library_channel_control_refusal(
    state: &AppState,
    route: &MediaSessionRoute,
) -> Option<Response> {
    let response = match serde_json::from_str::<serde_json::Value>(&route.response_json) {
        Ok(response) => response,
        Err(_) => return None, // The ordinary response parser reports this below.
    };
    let raw_purpose = response.get("library_channel")?;
    let purpose = match serde_json::from_value::<
        crate::http::library_channels::LibraryChannelPlaybackPurpose,
    >(raw_purpose.clone())
    {
        Ok(purpose) => purpose,
        Err(_) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            return Some(control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "the durable Library-channel purpose is unreadable",
                Some(route.incarnation_id.clone()),
                u64::try_from(route.owner_epoch).ok(),
                Some(500),
                None,
            ));
        }
    };
    let runtime_enabled = match state
        .store
        .get_setting(plurx_core::store::keys::LIBRARY_CHANNELS_ENABLED)
        .await
    {
        Ok(value) => plurx_core::store::stored_switch(value.as_deref(), false),
        Err(_) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            return Some(control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "Library-channel authority is temporarily unavailable",
                Some(route.incarnation_id.clone()),
                u64::try_from(route.owner_epoch).ok(),
                Some(500),
                None,
            ));
        }
    };
    if !runtime_enabled {
        return Some(control_error(
            StatusCode::GONE,
            "channel_unavailable",
            "Library-channel playback was disabled",
            Some(route.incarnation_id.clone()),
            u64::try_from(route.owner_epoch).ok(),
            None,
            None,
        ));
    }
    let user = match if let Some(user_id) = route.principal.local_user_id() {
        state.store.get_user(user_id).await
    } else {
        Ok(None)
    } {
        Ok(Some(user)) => user,
        Ok(None) => {
            return Some(control_error(
                StatusCode::GONE,
                "channel_unavailable",
                "the Library-channel viewer no longer exists",
                Some(route.incarnation_id.clone()),
                u64::try_from(route.owner_epoch).ok(),
                None,
                None,
            ));
        }
        Err(_) => {
            return Some(control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "Library-channel authorization is temporarily unavailable",
                Some(route.incarnation_id.clone()),
                u64::try_from(route.owner_epoch).ok(),
                Some(500),
                None,
            ));
        }
    };
    match state
        .store
        .get_library_channel(user.id, false, &purpose.channel_id)
        .await
    {
        Ok(Some(channel)) if channel.enabled => None,
        Ok(_) => Some(control_error(
            StatusCode::GONE,
            "channel_unavailable",
            "the Library channel was deleted, disabled, or is no longer visible",
            Some(route.incarnation_id.clone()),
            u64::try_from(route.owner_epoch).ok(),
            None,
            None,
        )),
        Err(_) => Some(control_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "control_unavailable",
            "Library-channel authorization is temporarily unavailable",
            Some(route.incarnation_id.clone()),
            u64::try_from(route.owner_epoch).ok(),
            Some(500),
            None,
        )),
    }
}

pub(super) fn control_start_response(route: &MediaSessionRoute) -> Option<StartResponse> {
    serde_json::from_str::<StartResponse>(&route.response_json)
        .ok()
        .filter(|response| response.control.is_some())
}

pub(crate) use crate::transcode::session_description::prepared_successor_enhancement;

/// Resolve the staged successor this predecessor may announce now.
///
/// The ledger is the wanted-work authority: a route at the publication
/// sentinel is not enough, because commit and abort both remove the ledger
/// row. The owner-local [`crate::playback_control::ControlState`] checks the
/// matching preparation slot once more when it accepts the exchange; this
/// read therefore proposes an action but cannot create a second authority.
async fn candidate_snapshot_current(
    state: &Arc<PreparationSettlementServices>,
    staged_incarnation: &str,
    latest: Option<&crate::playback_control::DynamicCapabilities>,
    active: Option<&super::preparation::ActivePreparedSuccessor>,
) -> bool {
    let Ok(Some(route)) = state
        .store
        .media_session_route_by_incarnation(staged_incarnation)
        .await
    else {
        return false;
    };
    let Ok(recipe) = serde_json::from_str::<RemoteStartRequest>(&route.recipe_json) else {
        return false;
    };
    if recipe.candidate_id.is_none() {
        return true;
    }
    let Some(latest) = latest else { return false };
    if latest.presentation_target != recipe.presentation_target
        || !crate::playback_control::same_decoder_constraints(
            latest.decoder_caps.as_ref(),
            recipe.decoder_caps.as_ref(),
        )
    {
        return false;
    }
    let Some(catalog) = recipe.candidate_catalog.as_ref() else {
        return false;
    };
    if recipe.candidate_id != Some(catalog.candidate.id) || !catalog.candidate.identity_matches() {
        return false;
    }
    let Ok(Some(file)) = state.store.get_file(recipe.request.file_id).await else {
        return false;
    };
    if recipe.source_size != file.size || recipe.source_mtime != file.mtime {
        return false;
    }
    let Some(query) = catalog.validated_catalog_query(&recipe.request, file.size, file.mtime)
    else {
        return false;
    };
    if super::create::deferred_fel_stage_enhancement(&route.response_json).is_some()
        || active.is_some_and(|stage| stage.deferred_fel)
    {
        if !active.is_some_and(|stage| stage.matches_deferred_fel_stage(&route)) {
            return false;
        }
        // This peer was selected by its private FEL preparation proof. Its
        // exact prepared recipe need not be present in the ordinary offer
        // catalog. Recheck the source, settings, and live worker capability.
        let Ok(Some(planning)) = state
            .store
            .playback_planning_snapshot(
                recipe.request.file_id,
                &crate::transcode::QUALITY_PLANNING_KEYS,
            )
            .await
        else {
            return false;
        };
        return crate::media_pool::PlanningBinding::from_snapshot(&planning) == catalog.binding
            && state
                .media_pool
                .adaptive_fel_stage_quote(&route.owner_node_id, route.owner_epoch > 1)
                .await
                .is_some();
    }
    let candidates = state.media_pool.quality_candidates(state, query).await;
    candidates.iter().any(|entry| {
        entry.node_id == route.owner_node_id
            && Some(entry.candidate.id) == recipe.candidate_id
            && entry.candidate.recipe_digest == catalog.candidate.recipe_digest
            && entry.candidate.processed_dv == catalog.candidate.processed_dv
            && entry.candidate.decoder_compatible
    })
}

pub(super) fn processed_candidate_transition(
    predecessor: &RemoteStartRequest,
    successor: &RemoteStartRequest,
    effective: &crate::playback_control::EffectiveSelection,
    profile: Option<u8>,
    enhancement: Option<&plurx_core::playback::enhancement::PlaybackEnhancement>,
) -> Option<Box<crate::playback_control::ProcessedCandidateTransition>> {
    let incumbent = &predecessor.candidate_catalog.as_ref()?.candidate;
    let replacement = &successor.candidate_catalog.as_ref()?.candidate;
    if !predecessor.request.automatic
        || predecessor.candidate_id != Some(incumbent.id)
        || !incumbent.identity_matches()
        || incumbent.processed_dv
        || incumbent.target_height != replacement.target_height
        || predecessor.request.file_id != successor.request.file_id
        || predecessor.source_size != successor.source_size
        || predecessor.source_mtime != successor.source_mtime
    {
        return None;
    }
    let transition = crate::playback_control::ProcessedCandidateTransition {
        predecessor_candidate_id: incumbent.id,
        successor_candidate: replacement.clone(),
    };
    transition
        .matches_delivery(effective, profile, enhancement)
        .then(|| Box::new(transition))
}

/// Why a staged successor read produced no offer.
///
/// The two are answered differently, and the difference is the client's wait.
/// `Unavailable` is a read that failed: the next exchange may succeed, so the
/// exchange fails without advancing. `Invalid` is a read that succeeded and
/// found a successor that can never be offered, because a durable route is
/// immutable and every retry reads the same row. Failing that exchange too
/// kept the client on 503s for its whole offer bound before it reopened.
enum StagedSuccessorRefusal {
    Unavailable,
    Invalid(String),
}

async fn staged_successor_action(
    state: &AppState,
    predecessor: &MediaSessionRoute,
    staged: Option<plurx_core::domain::MediaSessionStagedGeneration>,
) -> Result<Option<crate::playback_control::PreparedSuccessorAction>, StagedSuccessorRefusal> {
    let Some(staged) = staged else {
        return Ok(None);
    };
    let staged_id = staged.staged_incarnation_id.clone();
    let invalid = || StagedSuccessorRefusal::Invalid(staged_id.clone());
    if staged.expected_predecessor_incarnation_id != predecessor.incarnation_id {
        tracing::warn!(
            target: "plurxd::http::hls",
            "staged playback generation names the wrong predecessor"
        );
        return Err(invalid());
    }
    if staged.deadline_ms <= unix_ms() {
        return Ok(None);
    }
    let successor = state
        .store
        .media_session_route_by_incarnation(&staged.staged_incarnation_id)
        .await
        .map_err(|error| {
            tracing::warn!(
                target: "plurxd::http::hls",
                ?error, "staged media-session route read failed"
            );
            StagedSuccessorRefusal::Unavailable
        })?
        .ok_or_else(|| {
            tracing::warn!(
                target: "plurxd::http::hls",
                "staged playback generation has no media-session route"
            );
            invalid()
        })?;
    let active = super::preparation::active_preparation(&successor.incarnation_id);
    let remote_fel = successor.owner_node_id != state.node_id
        && active
            .as_ref()
            .is_some_and(|stage| stage.matches_deferred_fel_stage(&successor));
    if successor.incarnation_id != staged.staged_incarnation_id
        || successor.principal != predecessor.principal
        || successor.playback_id != predecessor.playback_id
        || (successor.owner_node_id != state.node_id && !remote_fel)
        || (!remote_fel && successor.owner_epoch != 1)
        || successor.state != "active"
        || successor.publication_ready_at_ms
            != plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED
    {
        tracing::warn!(
            target: "plurxd::http::hls",
            "staged media-session route failed its authority checks"
        );
        return Err(invalid());
    }
    let start = control_start_response(&successor).ok_or_else(|| {
        tracing::warn!(target: "plurxd::http::hls", "staged media-session response is unreadable");
        invalid()
    })?;
    let recipe =
        serde_json::from_str::<RemoteStartRequest>(&successor.recipe_json).map_err(|_| {
            tracing::warn!(
                target: "plurxd::http::hls",
                "staged media-session recipe is unreadable"
            );
            invalid()
        })?;
    // A rolling successor is primed only on this node (`RollingRemoteOwner`),
    // and a deferred FEL stage is VOD, so only a local owner may carry one.
    let local = successor.owner_node_id == state.node_id && !remote_fel;
    let mismatch = [
        (
            "recipe",
            crate::media_sessions::staged_successor_recipe_is_valid(&recipe, local),
        ),
        (
            "incarnation",
            recipe.incarnation_id == successor.incarnation_id,
        ),
        ("principal", successor.principal == recipe.principal),
        (
            "playback",
            recipe.request.playback_id == successor.playback_id,
        ),
        ("session", start.session_id == successor.session_id),
        (
            "media_origin",
            start.media_origin_ms == Some(successor.media_origin_ms),
        ),
        (
            "playlist",
            crate::playback_control::is_node_relative_playlist(
                &start.playlist_url,
                &successor.session_id,
            ),
        ),
    ]
    .into_iter()
    .find_map(|(check, holds)| (!holds).then_some(check));
    if let Some(check) = mismatch {
        tracing::warn!(
            target: "plurxd::http::hls",
            check, "staged media-session payload failed its identity checks"
        );
        return Err(invalid());
    }
    let enhancement = if remote_fel {
        // The authenticated staged Adopt verified the response against its
        // original processed root before the incumbent could offer this slot.
        super::create::deferred_fel_stage_enhancement(&successor.response_json)
    } else {
        let successor_probe = state
            .store
            .get_file_probe_json(recipe.request.file_id)
            .await
            .ok()
            .flatten();
        let successor_title = plurx_core::playback::enhancement::TitleScanFacts::from_probe(
            successor_probe.as_deref(),
        );
        prepared_successor_enhancement(
            &state.transcode,
            &successor.session_id,
            &successor.incarnation_id,
            recipe.request.file_id,
            start.delivered_dynamic_range.as_deref(),
            start.delivered_dolby_vision_profile,
            Some(&successor_title),
        )
        .await
    };
    let effective_selection = crate::media_sessions::effective_selection_from_recipe(
        &recipe,
        start.height,
        start.delivered_dynamic_range,
    )
    .started_as(&start.playlist_url);
    let verified_fel_stage = active
        .filter(|stage| {
            stage.matches_verified_fel_upgrade(&successor)
                && stage.preparation.expected_predecessor_incarnation_id
                    == predecessor.incarnation_id
                && stage.preparation.expected_predecessor_owner_node_id == predecessor.owner_node_id
                && stage.preparation.expected_predecessor_owner_epoch == predecessor.owner_epoch
        })
        .is_some();
    let processed_transition = verified_fel_stage
        .then(|| serde_json::from_str::<RemoteStartRequest>(&predecessor.recipe_json).ok())
        .flatten()
        .and_then(|predecessor| {
            processed_candidate_transition(
                &predecessor,
                &recipe,
                &effective_selection,
                start.delivered_dolby_vision_profile,
                enhancement.as_ref(),
            )
        });
    if verified_fel_stage && processed_transition.is_none() {
        // The fenced verified stage is this successor, yet no transition was
        // built: the client will decline it and the FEL upgrade is lost.
        tracing::warn!(
            target: "plurxd::http::hls",
            session = %successor.session_id,
            "verified FEL successor offered without its processed transition"
        );
    }
    let prepared = crate::playback_control::PreparedSuccessorAction {
        staged_incarnation_id: staged.staged_incarnation_id,
        deadline_ms: staged.deadline_ms,
        session_id: successor.session_id,
        playlist_url: start.playlist_url.clone(),
        control: start.control.map(Box::new),
        media_origin_ms: successor.media_origin_ms,
        effective_selection,
        enhancement,
        delivered_dolby_vision_profile: start.delivered_dolby_vision_profile,
        delivered_hdr10plus: start.delivered_hdr10plus,
        processed_transition,
    };
    if !crate::playback_control::prepared_payload_is_valid(
        None,
        &prepared.session_id,
        &prepared.playlist_url,
        prepared.media_origin_ms,
        &prepared.effective_selection,
    ) {
        tracing::warn!(
            target: "plurxd::http::hls",
            "staged media-session action payload is invalid"
        );
        return Err(invalid());
    }
    Ok(Some(prepared))
}

#[track_caller]
pub(crate) fn control_error(
    status: StatusCode,
    code: &'static str,
    message: impl Into<String>,
    generation: Option<String>,
    control_epoch: Option<u64>,
    retry_after_ms: Option<u32>,
    invalid_field: Option<&'static str>,
) -> Response {
    super::fence::note_control_error_origin(std::panic::Location::caller());
    let mut response = (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(crate::playback_control::ControlErrorBody {
            terminal_reason: None,
            code: code.to_owned(),
            message: message.into(),
            generation,
            control_epoch,
            retry_after_ms,
            invalid_field: invalid_field.map(str::to_owned),
        }),
    )
        .into_response();
    response
        .extensions_mut()
        .insert(crate::http::error::ApiErrorCode::new(code));
    response
}

/// Whether this route's handoff and lease are settled, and the answer if not.
///
/// The gate of the quality-intent and quality-schedule endpoints. A control
/// exchange asks [`control_exchange_refusal`], which also admits a committed
/// prepared successor.
pub(in crate::http) fn control_owner_refusal(
    route: &MediaSessionRoute,
    owner_epoch: Option<u64>,
) -> Option<Response> {
    let now_unix_ms = unix_ms();
    (route.publication_ready_at_ms != 0 || route.lease_expires_at_ms <= now_unix_ms)
        .then(|| control_owner_answer(route, owner_epoch, now_unix_ms))
}

/// [`control_owner_refusal`] for a control exchange, which a committed
/// prepared successor accepts while its predecessor drains
/// ([`crate::media_sessions::authorize_control_exchange`]). Public ingress and
/// the owner side of the relay both ask here, so neither has logic of its own
/// to drift; the owner's re-read before it mutates asks the same function.
pub(in crate::http) async fn control_exchange_refusal(
    store: &dyn plurx_core::store::Store,
    route: &MediaSessionRoute,
    owner_epoch: Option<u64>,
) -> Option<Response> {
    let now_unix_ms = unix_ms();
    match crate::media_sessions::authorize_control_exchange(store, route, now_unix_ms).await {
        Ok(()) => None,
        Err(crate::playback_control::ControlStateError::Unavailable) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            Some(control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "whether this session is current could not be read",
                Some(route.incarnation_id.clone()),
                owner_epoch,
                Some(500),
                None,
            ))
        }
        Err(_) => Some(control_owner_answer(route, owner_epoch, now_unix_ms)),
    }
}

/// The control-plane answer for a route that is no longer authorizing control
/// — its publication handoff is pending, or its owner lease has stopped being
/// renewed.
///
/// There are **three** gates: public ingress, the owner side of the relay in
/// `internal_media_sessions::control_inner`, and `verify_authority`'s re-read
/// at the owner. They must not diverge, because the earlier ones return
/// before the later ones run and would otherwise decide the answer on their
/// own. All three reach this function, and the classification is the media
/// plane's, so neither plane can answer one route differently from the other.
///
/// `now_unix_ms` comes from the caller's own liveness test rather than being
/// read again here, so the two cannot land on opposite sides of the lease
/// boundary.
pub(in crate::http) fn control_owner_answer(
    route: &MediaSessionRoute,
    owner_epoch: Option<u64>,
    now_unix_ms: i64,
) -> Response {
    match crate::media_sessions::classify_control_owner(route, now_unix_ms) {
        crate::playback_control::ControlStateError::OwnerLost => {
            control_owner_lost(route, owner_epoch)
        }
        _ => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Transition);
            control_error(
                StatusCode::TOO_EARLY,
                "owner_transition",
                "the media owner is not currently authorizing control; takeover is not settled",
                Some(route.incarnation_id.clone()),
                owner_epoch,
                Some(500),
                None,
            )
        }
    }
}

/// No successor can answer this session's control exchange, so the client is
/// told to stop rather than to retry every 500 ms forever. The retry hint is
/// deliberately absent: there is nothing to come back to, and all three
/// reporters read 425-with-a-hint as an instruction to keep going.
///
/// The wording does not assert that a node died. On a single-node install
/// every session is untakeoverable by construction, and the common cause
/// there is the node's own store writes stalling past the lease rather than
/// the node being gone — so the message says what is true in both cases: this
/// session cannot be recovered, reopen.
pub(in crate::http) fn control_owner_lost(
    route: &MediaSessionRoute,
    owner_epoch: Option<u64>,
) -> Response {
    crate::playback_control::record(crate::playback_control::MetricOutcome::OwnerLost);
    control_error(
        StatusCode::GONE,
        "owner_lost",
        "this media session's owner no longer holds it and nothing can take it over; \
         reopen playback",
        Some(route.incarnation_id.clone()),
        owner_epoch,
        None,
        None,
    )
}

/// Execute a control exchange after ingress (or the exact-write relay) has
/// proved the durable owner tuple. The manager repeats the tuple fence against
/// owner-local state before it can renew activity.
pub(crate) async fn control_local(
    state: &AppState,
    route: &MediaSessionRoute,
    request: crate::playback_control::ControlRequestV1,
    deadline_unix_ms: i64,
) -> Response {
    let response = control_local_observed(state, route, request, deadline_unix_ms, None).await;
    with_current_processing_header(state, route, response).await
}

async fn control_local_observed(
    state: &AppState,
    route: &MediaSessionRoute,
    request: crate::playback_control::ControlRequestV1,
    deadline_unix_ms: i64,
    observation: Option<super::prepared_link::HttpObservation>,
) -> Response {
    // Public ingress and the internal relay both own the absolute exchange
    // deadline. Keep admission and every nonterminal mutation in that caller
    // future; only an already-accepted End receives a detached continuation
    // below for its durable acknowledgement.
    //
    // `switched` on a draining predecessor releases it, and it is released
    // *here* — after the exchange, on the owner — for three reasons, each of
    // which was a defect in the first placement:
    //
    // Only the owner reaches this function, and it reaches it on both paths:
    // public ingress that owns the route falls through to it, and a relayed
    // request arrives at `internal_media_sessions::control_authorized`, which
    // calls it directly. `control_inner` is on neither of those for a remote
    // route, so a release placed there ran only when the client happened to
    // hit the owning node.
    //
    // After the exchange, so the exchange is answered. Ending the row first
    // meant the very packet reporting the switch was answered `410
    // session_ended` — every successful early release counted as `Gone`, and
    // anything else riding that request was dropped.
    //
    // After the actor's fences. `control_inner` checks the generation, the
    // owner epoch and the route state; the client-instance and monotonic
    // sequence fences live in `ControlState::accept`, inside this call. The
    // drain exists to protect the instance that committed, so a packet from a
    // second instance — or a replayed one with a stale sequence — must not be
    // able to pull it out from under that instance.
    let releases_drain = route.drain_deadline_ms.is_some()
        && request.acknowledgement.as_ref().map(|ack| ack.state)
            == Some(crate::playback_control::AcknowledgementState::Switched);
    let response = control_local_with_observation(
        state,
        route,
        request,
        deadline_unix_ms,
        preparation_settlement_slots(),
        observation,
    )
    .await;
    // Only on an accepted exchange. A refused one proves nothing about what
    // reached a screen.
    if releases_drain && response.status().is_success() {
        if let Err(error) = state
            .store
            .end_media_session(&route.session_id, "superseded", unix_ms())
            .await
        {
            // Not fatal. The deadline and the cross-node sweep are both still
            // behind this, so a failed early release costs the rest of the
            // window, not correctness.
            tracing::debug!(
                target: "plurxd::http::hls",
                %error, "a switched acknowledgement could not release the drain"
            );
        }
    }
    response
}

#[cfg(test)]
pub(super) async fn control_local_inner(
    state: &AppState,
    route: &MediaSessionRoute,
    request: crate::playback_control::ControlRequestV1,
    deadline_unix_ms: i64,
) -> Response {
    control_local_with_settlement_capacity(
        state,
        route,
        request,
        deadline_unix_ms,
        preparation_settlement_slots(),
    )
    .await
}

/// A verified controlled family owns its in-family video intent. Legacy
/// control still owns transport, other recipe axes and planned relocation.
pub(super) fn continuous_family_owns_quality(
    recipe: &RemoteStartRequest,
    selection: &crate::playback_control::ClientSelection,
) -> bool {
    use crate::playback_control::{
        CodecPolicy, DynamicRangePolicy, QualitySelection, SubtitleMode,
    };
    let Some(media) = recipe.request.continuous_media.as_ref() else {
        return false;
    };
    let Some(family) = media.family_descriptor.as_ref() else {
        return false;
    };
    if !media.controlled
        || media.role != crate::transcode::ContinuousMediaRole::Video
        || family.mode != "controlled"
        || !family.valid()
        || selection.audio_track != recipe.request.audio_index
        || selection.audio_offset_ms != recipe.request.audio_offset_ms
        || !matches!(selection.codec, CodecPolicy::Auto | CodecPolicy::H264)
        || !matches!(
            selection.dynamic_range,
            DynamicRangePolicy::Auto | DynamicRangePolicy::Sdr
        )
        || (if selection.subtitle.mode == SubtitleMode::Burn {
            selection.subtitle.track
        } else {
            None
        }) != recipe.request.subtitle_burn
    {
        return false;
    }
    let published = match selection.quality {
        QualitySelection::Original => false,
        QualitySelection::Manual { height } => family
            .video
            .iter()
            .any(|row| i64::from(row.height) == height),
        QualitySelection::Auto {
            height,
            candidate_id,
        } => family.video.iter().any(|row| {
            height.is_none_or(|height| i64::from(row.height) == height)
                && candidate_id.is_none_or(|candidate| row.candidate_id == candidate)
        }),
    };
    // A v2 controlled family publishes its primary alone and adds the
    // bootstrap-bound companion's row only once that child's init exists.
    // The VOD owner already directs that pending companion from the accepted
    // selection, by the same rule; legacy control must not also prepare a
    // successor session for it.
    published
        || (media.version == 2 && family.version == 2)
            && media.autonomous_companion.is_some_and(|companion| {
                !family.video.iter().any(|row| row.candidate_id == companion)
                    && selection.quality.named_video_role(
                        family
                            .video
                            .iter()
                            .map(|row| (row.candidate_id, Some(i64::from(row.height))))
                            .chain(std::iter::once((
                                companion,
                                media
                                    .companion_catalog
                                    .as_deref()
                                    .filter(|catalog| catalog.id == companion)
                                    .map(|catalog| i64::from(catalog.target_height)),
                            ))),
                    ) == Some(companion)
            })
}

#[cfg(test)]
pub(super) async fn control_local_with_settlement_capacity(
    state: &AppState,
    route: &MediaSessionRoute,
    request: crate::playback_control::ControlRequestV1,
    deadline_unix_ms: i64,
    slots: Arc<tokio::sync::Semaphore>,
) -> Response {
    control_local_with_observation(state, route, request, deadline_unix_ms, slots, None).await
}

async fn control_local_with_observation(
    state: &AppState,
    route: &MediaSessionRoute,
    request: crate::playback_control::ControlRequestV1,
    deadline_unix_ms: i64,
    slots: Arc<tokio::sync::Semaphore>,
    observation: Option<super::prepared_link::HttpObservation>,
) -> Response {
    let owner_epoch = match u64::try_from(route.owner_epoch)
        .ok()
        .filter(|epoch| *epoch > 0)
    {
        Some(epoch) => epoch,
        None => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            return control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "the local media route has an invalid owner epoch",
                Some(route.incarnation_id.clone()),
                None,
                Some(500),
                None,
            );
        }
    };
    let start = match control_start_response(route) {
        Some(start) => start,
        None => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Gone);
            return control_error(
                StatusCode::NOT_FOUND,
                "session_gone",
                "playback control was not advertised for this session",
                None,
                None,
                None,
                None,
            );
        }
    };
    let recipe = match serde_json::from_str::<RemoteStartRequest>(&route.recipe_json) {
        Ok(recipe) => recipe,
        Err(_) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            return control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "the durable delivery recipe is unreadable",
                Some(route.incarnation_id.clone()),
                Some(owner_epoch),
                Some(500),
                None,
            );
        }
    };
    if let Err(field) = request.validate(
        start.duration_ms,
        crate::media_sessions::target_duration_ms(&recipe),
    ) {
        crate::playback_control::record(crate::playback_control::MetricOutcome::Invalid);
        return control_error(
            StatusCode::BAD_REQUEST,
            "invalid_control",
            "a control field is outside the bounded v1 contract",
            Some(route.incarnation_id.clone()),
            Some(owner_epoch),
            None,
            Some(field),
        );
    }
    if request.generation != route.incarnation_id {
        crate::playback_control::record(crate::playback_control::MetricOutcome::Stale);
        return control_error(
            StatusCode::CONFLICT,
            "stale_control",
            "the control generation is no longer current",
            Some(route.incarnation_id.clone()),
            Some(owner_epoch),
            None,
            None,
        );
    }
    if request.control_epoch != owner_epoch {
        crate::playback_control::record(crate::playback_control::MetricOutcome::OwnerChanged);
        return control_error(
            StatusCode::CONFLICT,
            "owner_changed",
            "the media session owner epoch changed",
            Some(route.incarnation_id.clone()),
            Some(owner_epoch),
            None,
            None,
        );
    }
    let can_settle_preparation = request
        .accepts(crate::playback_control::PREPARE_REPLACEMENT_ACTION)
        || request.acknowledgement.is_some()
        || owner_epoch > 1
        || request.demand == crate::playback_control::PlaybackDemand::End;
    let staged_read = if !can_settle_preparation {
        Ok(None)
    } else {
        let read = state
            .store
            .staged_media_session_for_playback(&route.principal, &route.playback_id)
            .await;
        let read = if state
            .hls_route_hooks
            .get()
            .staged_read_fault(&route.incarnation_id)
        {
            Err(plurx_core::error::StoreError::Database(
                "injected staged ledger read failure".into(),
            ))
        } else {
            read
        };
        read.map_err(|error| {
            tracing::warn!(
                target: "plurxd::http::hls",
                ?error, "staged playback generation read failed"
            );
        })
    };
    let ledger_unavailable = staged_read.is_err();
    let staged_generation = staged_read.ok().flatten();
    // A committed successor answers control before its own handoff settles
    // ([`control_exchange_refusal`]). One preparation settles at a time, so
    // until then this session is neither offered a successor nor given one.
    let publication_settled = route.publication_ready_at_ms == 0;
    // Staging is detached from the exchange that requested it, so only a
    // later exchange can see the durable result. End never announces new
    // work: its owner-local transaction aborts any slot the session held.
    let prepared_successor = if request.demand == crate::playback_control::PlaybackDemand::End {
        crate::playback_control::PreparedSuccessorObservation::Inactive
    } else if !request.accepts(crate::playback_control::PREPARE_REPLACEMENT_ACTION) {
        crate::playback_control::PreparedSuccessorObservation::NotRequested
    } else if ledger_unavailable {
        crate::playback_control::PreparedSuccessorObservation::Unavailable
    } else if !publication_settled {
        crate::playback_control::PreparedSuccessorObservation::Absent
    } else {
        match staged_successor_action(state, route, staged_generation.clone()).await {
            Ok(Some(successor)) => {
                crate::playback_control::PreparedSuccessorObservation::Ready(Box::new(successor))
            }
            Ok(None) => crate::playback_control::PreparedSuccessorObservation::Absent,
            Err(StagedSuccessorRefusal::Unavailable) => {
                crate::playback_control::PreparedSuccessorObservation::Unavailable
            }
            Err(StagedSuccessorRefusal::Invalid(staged_incarnation_id)) => {
                crate::playback_control::PreparedSuccessorObservation::Invalid {
                    staged_incarnation_id,
                }
            }
        }
    };
    #[cfg(target_os = "linux")]
    let terminal_context_allocation = if request.demand
        == crate::playback_control::PlaybackDemand::End
    {
        let Some(bytes) = terminal_memory::committer_parts(route, &start, &recipe, &request) else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let Some(wait_budget) =
            crate::playback_control::inherited_exchange_budget(deadline_unix_ms, unix_ms())
        else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        match tokio::time::timeout(
            wait_budget,
            state
                .transcode
                .reserve_rolling_control_payload(&route.session_id, bytes),
        )
        .await
        {
            Ok(Ok(allocation)) => allocation,
            _ => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        }
    } else {
        None
    };
    #[cfg(not(target_os = "linux"))]
    let terminal_context_allocation = None;
    let terminal_committer =
        (request.demand == crate::playback_control::PlaybackDemand::End).then(|| {
            let committer = DurableTerminalCommitter {
                store: Arc::clone(&state.store),
                route: route.clone(),
                start: start.clone(),
                recipe: recipe.clone(),
                request: request.clone(),
                faults: None,
                _allocation: terminal_context_allocation,
            };
            #[cfg(target_os = "linux")]
            if let Some(allocation) = committer._allocation.as_ref() {
                allocation
                    .validate_actual(
                        terminal_memory::committer(&committer)
                            .expect("same retained terminal context projection"),
                    )
                    .expect("terminal context clone exceeded its original source capacities");
            }
            Arc::new(committer) as Arc<dyn crate::playback_control::TerminalControlCommitter>
        });
    #[cfg(target_os = "linux")]
    let (needs_preparation_context, selected_end) =
        if request.demand == crate::playback_control::PlaybackDemand::End {
            match state
                .transcode
                .selected_preparation_requirement(
                    &route.session_id,
                    &route.incarnation_id,
                    owner_epoch,
                    &request,
                    deadline_unix_ms,
                )
                .await
            {
                Ok(Some(required)) => (required, true),
                Ok(None) => (true, false),
                Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
            }
        } else {
            (true, false)
        };
    #[cfg(not(target_os = "linux"))]
    let needs_preparation_context = true;
    let preparation_admission = if needs_preparation_context {
        // Resolve the engine-local gate before actor acceptance. It must remain
        // available even on a request without an acknowledgement: an owner-epoch
        // rollover can itself produce the abort directive that transfers an
        // inherited preparation away from the now-fenced old executor.
        let Some(preparation_gate) = state
            .transcode
            .session_preparation_gate(&route.session_id)
            .await
        else {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Transition);
            return control_error(
                StatusCode::TOO_EARLY,
                "owner_transition",
                "the durable route is active but its local worker is not yet available",
                Some(route.incarnation_id.clone()),
                Some(owner_epoch),
                Some(500),
                None,
            );
        };
        #[cfg(target_os = "linux")]
        let service_bytes = terminal_memory::preparation_services(&state.node_id);
        #[cfg(not(target_os = "linux"))]
        let service_bytes = None;
        let Some(service_wait_budget) =
            crate::playback_control::inherited_exchange_budget(deadline_unix_ms, unix_ms())
        else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let (service_allocation, service_lifetime) = match tokio::time::timeout(
            service_wait_budget,
            state
                .transcode
                .reserve_rolling_control_context(&route.session_id, service_bytes),
        )
        .await
        {
            Ok(Ok(custody)) => custody,
            _ => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        };
        let services =
            PreparationSettlementServices::capture(state, service_allocation, service_lifetime);
        #[cfg(target_os = "linux")]
        if let Some(allocation) = services._allocation.as_ref() {
            allocation
                .validate_actual(
                    terminal_memory::preparation_services_value(&services)
                        .expect("same service view projection"),
                )
                .expect("service node ID clone exceeded original source capacity");
        }
        let services = Arc::new(services);
        // Settlement never serializes this copy, so it drops the rolling
        // `sent_stream` before the context reservation below measures it.
        let preparation_status = state
            .transcode
            .hls_session_status_publication(&route.session_id)
            .await
            .and_then(|publication| publication.result.ok())
            .map(|mut status| {
                if let crate::transcode::HlsSessionInfo::Live(live) = &mut status {
                    live.sent_stream = None;
                }
                status
            });
        // A missing ledger can mean maintenance already removed an Aborting
        // successor. Acknowledgements still need an owned executor to settle the
        // exact actor slot. Unknown reads must also reach frozen actor replay.
        let preparation_reservation = if staged_generation.is_some()
            || ledger_unavailable
            || request.acknowledgement.is_some()
            || owner_epoch > 1
            || request.demand == crate::playback_control::PlaybackDemand::End
        {
            let Some(reservation) =
                reserve_preparation_settlement(state, deadline_unix_ms, slots).await
            else {
                crate::playback_control::record(
                    crate::playback_control::MetricOutcome::Unavailable,
                );
                return control_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "control_unavailable",
                    "preparation settlement capacity or serving authority is unavailable",
                    Some(route.incarnation_id.clone()),
                    Some(owner_epoch),
                    Some(500),
                    None,
                );
            };
            Some(reservation)
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let context_allocation = if let Some(source) = services._allocation.as_ref() {
            let Some(bytes) = terminal_memory::preparation_context_parts(
                route,
                &start,
                &recipe,
                &request,
                preparation_status.as_ref(),
            ) else {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            match source.reserve_related(bytes) {
                Ok(allocation) => Some(allocation),
                Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
            }
        } else {
            None
        };
        #[cfg(not(target_os = "linux"))]
        let context_allocation = None;
        let context = Arc::new(PreparationSettlementContext {
            gate: preparation_gate,
            route: route.clone(),
            start: start.clone(),
            recipe: recipe.clone(),
            request: request.clone(),
            status: preparation_status,
            _allocation: context_allocation,
            state: services,
        });
        #[cfg(target_os = "linux")]
        if let Some(allocation) = context._allocation.as_ref() {
            allocation
                .validate_actual(
                    terminal_memory::preparation_context_value(&context)
                        .expect("same immutable preparation context projection"),
                )
                .expect("preparation DTO clones exceeded original source capacities");
        }
        Some(Arc::new(DurablePreparationSettlementAdmission {
            reservation: std::sync::Mutex::new(preparation_reservation),
            receipt: std::sync::Mutex::new(None),
            context,
        }))
    } else {
        None
    };
    let preparation_admission_trait = preparation_admission.as_ref().map(|admission| {
        Arc::clone(admission) as Arc<dyn crate::playback_control::PreparationSettlementAdmission>
    });
    #[cfg(target_os = "linux")]
    let _original_control_input = if selected_end {
        let Some(bytes) = request.requested_control_input_bytes() else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let Some(remaining) =
            crate::playback_control::inherited_exchange_budget(deadline_unix_ms, unix_ms())
        else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        match tokio::time::timeout(
            remaining,
            state
                .transcode
                .reserve_rolling_control_payload(&route.session_id, bytes),
        )
        .await
        {
            Ok(Ok(Some(allocation))) => Some(allocation),
            _ => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        }
    } else {
        None
    };
    let result = match state
        .transcode
        .hls_session_control_with_terminal(
            crate::playback_control::LocalControlRequest {
                session_id: &route.session_id,
                generation: &route.incarnation_id,
                owner_node_id: &route.owner_node_id,
                owner_epoch,
                client_instance_id: &request.client_instance_id,
                sequence: request.sequence,
                snapshot: crate::playback_control::PlaybackDemandSnapshot::from(&request),
                prepared_successor,
            },
            deadline_unix_ms,
            terminal_committer,
            preparation_admission_trait,
        )
        .await
    {
        Some(Ok(result)) => result,
        Some(Err(crate::playback_control::ControlStateError::OwnerChanged)) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::OwnerChanged);
            return control_error(
                StatusCode::CONFLICT,
                "owner_changed",
                "the owner-local control epoch changed",
                Some(route.incarnation_id.clone()),
                Some(owner_epoch),
                None,
                None,
            );
        }
        Some(Err(crate::playback_control::ControlStateError::RateLimited(retry_after_ms))) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::RateLimited);
            return control_error(
                StatusCode::TOO_MANY_REQUESTS,
                "control_rate_limited",
                "the control sequence advanced faster than the per-session budget",
                Some(route.incarnation_id.clone()),
                Some(owner_epoch),
                Some(retry_after_ms),
                None,
            );
        }
        Some(Err(crate::playback_control::ControlStateError::RollingEnded(cause))) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Gone);
            return (StatusCode::GONE, [(header::CACHE_CONTROL, "no-store")], Json(serde_json::json!({
                "code": "session_ended", "message": "the rolling media session ended before control could renew it",
                "generation": route.incarnation_id, "control_epoch": owner_epoch,
                "terminal_reason": cause.terminal_reason().durable_reason(),
            }))).into_response();
        }
        Some(Err(crate::playback_control::ControlStateError::SessionEnded)) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Gone);
            return control_error(
                StatusCode::GONE,
                "session_ended",
                "the durable media session ended before control could renew it",
                Some(route.incarnation_id.clone()),
                Some(owner_epoch),
                None,
                None,
            );
        }
        Some(Err(crate::playback_control::ControlStateError::PauseExpired)) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Gone);
            return (StatusCode::GONE, [(header::CACHE_CONTROL, "no-store")], Json(serde_json::json!({
                "code": "pause_grace_expired", "message": "the paused rolling presentation reached its finite grace; resume may open one replacement at the saved position",
                "generation": route.incarnation_id, "control_epoch": owner_epoch,
                "terminal_reason": crate::vodserve::Terminal::PauseExpired.durable_reason(),
            }))).into_response();
        }
        Some(Err(crate::playback_control::ControlStateError::OwnerTransition)) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Transition);
            return control_error(
                StatusCode::TOO_EARLY,
                "owner_transition",
                "the media owner changed while control was being admitted",
                Some(route.incarnation_id.clone()),
                Some(owner_epoch),
                Some(500),
                None,
            );
        }
        Some(Err(crate::playback_control::ControlStateError::OwnerLost)) => {
            return control_owner_lost(route, Some(owner_epoch));
        }
        Some(Err(crate::playback_control::ControlStateError::Unavailable)) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            return control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "the owner could not revalidate durable control authority",
                Some(route.incarnation_id.clone()),
                Some(owner_epoch),
                Some(500),
                None,
            );
        }
        Some(Err(_)) => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Stale);
            return control_error(
                StatusCode::CONFLICT,
                "stale_control",
                "the generation, client instance, or sequence fence is stale",
                Some(route.incarnation_id.clone()),
                Some(owner_epoch),
                None,
                None,
            );
        }
        None => {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Transition);
            return control_error(
                StatusCode::TOO_EARLY,
                "owner_transition",
                "the durable route is active but its local worker is not yet available",
                Some(route.incarnation_id.clone()),
                Some(owner_epoch),
                Some(500),
                None,
            );
        }
    };
    // Each finite HTTP exchange owns its own response DTO and serialized body.
    // Reserve from the still-live control slot before constructing either;
    // concurrent replays cannot reuse the same allocation's charge.
    #[cfg(target_os = "linux")]
    let finite_response_slot = if let Some(source) = result.finite_client_slot.as_ref() {
        let Some(payload) = crate::playback_control::MAX_RESPONSE_BYTES
            .checked_mul(3)
            .and_then(|value| {
                value.checked_add(std::mem::size_of::<
                    crate::playback_control::ControlResponseV1,
                >())
            })
        else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        match source.reserve_related(payload) {
            Ok(slot) => Some(slot),
            Err(_) => {
                return control_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "control_unavailable",
                    "finite control response capacity is unavailable",
                    Some(route.incarnation_id.clone()),
                    Some(owner_epoch),
                    Some(500),
                    None,
                );
            }
        }
    } else {
        None
    };
    let mut retained_preparation_answer = None;
    #[cfg(target_os = "linux")]
    let mut preparation_copy_allocation = None;
    #[cfg(not(target_os = "linux"))]
    let preparation_copy_allocation = None;
    let retained_preparation_response = if result.preparation_directive.is_some() {
        let settlement = match preparation_admission
            .as_ref()
            .and_then(|admission| admission.receipt())
        {
            Some(receipt) => receipt.wait_before(deadline_unix_ms).await,
            None => None,
        };
        match settlement {
            Some(PreparationSettlement::Committed(answer)) => {
                if let Some((user_id, session)) = answer.presented_local_session {
                    super::processed_upgrade::note_presented(state, user_id, &session.to_string());
                }
                #[cfg(target_os = "linux")]
                if let Some(source) = answer._context._allocation.as_ref() {
                    let Some(bytes) = answer.response.requested_heap_bytes().and_then(|bytes| {
                        bytes.checked_add(std::mem::size_of::<
                            crate::playback_control::ControlResponseV1,
                        >())
                    }) else {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    };
                    let Ok(allocation) = source.reserve_related(bytes) else {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    };
                    // This is distinct from the canonical answer allocation:
                    // reserve BEFORE this final consumer deep-copies the DTO.
                    preparation_copy_allocation = Some(allocation);
                }
                let response = answer.response.clone();
                #[cfg(target_os = "linux")]
                if let Some(allocation) = preparation_copy_allocation.as_ref() {
                    let Some(actual) = response.requested_heap_bytes().and_then(|bytes| {
                        bytes.checked_add(std::mem::size_of::<
                            crate::playback_control::ControlResponseV1,
                        >())
                    }) else {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    };
                    if allocation.validate_actual(actual).is_err() {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                }
                retained_preparation_answer = Some(answer);
                Some(response)
            }
            Some(PreparationSettlement::Aborted) => None,
            Some(PreparationSettlement::Rejected) => {
                crate::playback_control::record(crate::playback_control::MetricOutcome::Stale);
                return control_error(
                    StatusCode::CONFLICT,
                    "stale_control",
                    "the preparation acknowledgement lost its commit or deadline fence",
                    Some(route.incarnation_id.clone()),
                    Some(owner_epoch),
                    None,
                    None,
                );
            }
            Some(PreparationSettlement::Unavailable) | None => {
                crate::playback_control::record(
                    crate::playback_control::MetricOutcome::Unavailable,
                );
                return control_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "control_unavailable",
                    "the preparation acknowledgement was not durably settled",
                    Some(route.incarnation_id.clone()),
                    Some(owner_epoch),
                    Some(500),
                    None,
                );
            }
        }
    } else {
        None
    };
    // A response that came back from a durable settlement is the byte-exact
    // body that was stored, and `preparation_ack_replay` / `terminal_ack_replay`
    // serve that stored JSON without ever reaching the stamp below. Anything
    // this exchange adds to it afterwards makes the first answer and its own
    // replay differ, which is the one property §4 says must always hold.
    let durable_receipt_response =
        retained_preparation_response.is_some() || result.lease_state == "ended";
    #[cfg(target_os = "linux")]
    let mut _finite_terminal_answer_slot = None;
    let mut response = if let Some(response) = retained_preparation_response {
        response
    } else if result.lease_state == "ended" {
        if request.demand != crate::playback_control::PlaybackDemand::End {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            return control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "a terminal control result did not match the requested demand",
                Some(route.incarnation_id.clone()),
                Some(owner_epoch),
                Some(500),
                None,
            );
        }
        let Some(commit) = &result.terminal_commit else {
            crate::playback_control::record(crate::playback_control::MetricOutcome::Unavailable);
            return control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "the terminal control continuation was not admitted",
                Some(route.incarnation_id.clone()),
                Some(owner_epoch),
                Some(500),
                None,
            );
        };
        match commit.wait().await {
            Ok(answer) => {
                #[cfg(target_os = "linux")]
                {
                    _finite_terminal_answer_slot = answer.finite_slot;
                }
                answer.response
            }
            Err(()) => {
                crate::playback_control::record(
                    crate::playback_control::MetricOutcome::Unavailable,
                );
                return control_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "control_unavailable",
                    "the terminal control acknowledgement was not durably committed",
                    Some(route.incarnation_id.clone()),
                    Some(owner_epoch),
                    Some(500),
                    None,
                );
            }
        }
    } else {
        let subtitle_window_seconds = state.subtitle_window_seconds().await;
        let (subtitle_cache, subtitle_revision) = subtitle_track_cache(
            state,
            &recipe,
            &request.selection.subtitle,
            &request,
            subtitle_window_seconds,
        )
        .await
        .map_or((None, None), |(cache, revision)| (Some(cache), revision));
        let mut response = local_control_response(
            route,
            &start,
            &recipe,
            &request,
            &result,
            unix_ms(),
            crate::playback_control::subtitle_readiness_value(
                &request.selection.subtitle,
                subtitle_cache,
            ),
        );
        response.delivery.subtitle_revision = subtitle_revision;
        response
    };
    // The ask becomes durable before this exchange is reported accepted.
    //
    // §1's rule, and the window it closes is narrow but real: a client told
    // its new selection was taken, with nothing durable saying so, leaves
    // every later admission decision comparing against an ask that never
    // landed — and a restart or an owner change in that window loses the
    // request entirely, with the session continuing to serve the old
    // selection and nothing anywhere recording that anything was asked.
    //
    // Only an exchange whose ask the row does not already name pays for this.
    // A heartbeat repeats the same selection, so it writes nothing and cannot
    // fail here; the cost falls on the exchange that actually changed
    // something, which is the one that has something to lose.
    //
    // A failed write refuses the exchange rather than answering it. That is
    // the whole point of "before reported accepted": answering anyway would
    // be reporting a request taken that nothing has recorded, which is worse
    // than a client retrying one exchange.
    if let Some(desired) = result.selection.persist_desired.clone() {
        match state
            .store
            .record_desired_selection(
                &route.principal,
                &route.playback_id,
                &desired.digest,
                &desired.canonical_form,
                unix_ms(),
            )
            .await
        {
            Ok(_) => {
                state
                    .transcode
                    .record_desired_persisted(&route.session_id, &desired.digest)
                    .await;
            }
            Err(error) => {
                tracing::warn!(
                    target: "plurxd::http::hls",
                    session = %crate::transcode::session_log_id(&route.session_id),
                    "recording the viewer's selection failed: {error}"
                );
                crate::playback_control::record(
                    crate::playback_control::MetricOutcome::Unavailable,
                );
                return control_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "control_unavailable",
                    "this selection could not be recorded; retry shortly",
                    Some(route.incarnation_id.clone()),
                    Some(owner_epoch),
                    Some(500),
                    None,
                );
            }
        }
    }
    let outcome = match result.disposition {
        crate::playback_control::ControlDisposition::Accepted => {
            crate::playback_control::MetricOutcome::Accepted
        }
        crate::playback_control::ControlDisposition::Replay => {
            crate::playback_control::MetricOutcome::Replay
        }
    };
    crate::playback_control::record(outcome);
    crate::playback_control::record_platform(outcome, result.platform);
    let incumbent_waiting = result.disposition
        == crate::playback_control::ControlDisposition::Accepted
        && request.demand == crate::playback_control::PlaybackDemand::Active
        && matches!(
            request.render_state,
            crate::playback_control::RenderState::Waiting
                | crate::playback_control::RenderState::Stalled
        );
    if incumbent_waiting {
        // Cold and voluntary preparation must release spare capacity, except the
        // viewer's own change while the incumbent has its media loaded. A sealed,
        // exact cached Auto recovery holds no encoder and may resolve this wait.
        // Its liveness/intent check never awaits. Unknown preserves only an
        // existing unexpired witness; it never mints or renews one. The
        // original exchange deadline and detached settlement owner remain.
        cancel_preparations_for_incumbent_wait(
            &route.playback_id,
            Some((route, &request, deadline_unix_ms)),
        );
    }
    // The replacement seam. A viewer's quality change arrives as a new session
    // that replaces the old one, so the transition to measure is
    // predecessor-delivered against this session's delivered — both already
    // resolved, which is why nothing here reads the store or spawns.
    //
    // `reopen_reason: Some(Stall)` is excluded deliberately: that is the
    // client adapting to a failure, not a viewer asking for something, and
    // §3.3's own rule is that M6 prepares for a change the *client asked for*.
    let replaced = if recipe.request.reopen_reason.is_none() {
        remember_delivered_selection(
            &recipe.request.playback_id,
            &route.session_id,
            recipe.request.file_id,
            &request.selection,
            &response.effective_selection,
            crate::transcode::grade_intent_from_request(&recipe.request),
        )
    } else {
        None
    };
    if let Some((previous, previous_grade)) = replaced {
        crate::playback_control::record_preparation_observation(
            crate::playback_control::PreparationSeam::Replacement,
        );
        let delivered_view = crate::playback_control::RecipeView {
            selection: &previous,
            grade: previous_grade,
        };
        let proposed_view = crate::playback_control::RecipeView {
            selection: &response.effective_selection,
            grade: crate::transcode::grade_intent_from_request(&recipe.request),
        };
        let conditions = crate::playback_control::PreparationConditions {
            observed_download_bps: request.observed_download_bps,
            delivered_bps: response.delivery.delivered_bps,
        };
        let capabilities = result.selection.capabilities.clone();
        crate::playback_control::record_preparation_decision(
            result.platform,
            crate::playback_control::decide_preparation(
                delivered_view,
                proposed_view,
                capabilities.as_ref(),
                conditions,
            ),
        );
        crate::playback_control::record_preparation_counterfactual(
            result.platform,
            crate::playback_control::decide_preparation_after_client_release(
                delivered_view,
                proposed_view,
                conditions,
            ),
        );
    }
    // Not `selection.changed`: an ask that arrived while the preparation slot
    // was busy is "changed" for exactly one exchange and then never again, so
    // the successor the viewer actually asked for was built once, refused, and
    // forgotten. This stays true until the ask has been dispatched.
    let planned_relocation = if route.owner_node_id == state.node_id {
        state.cluster.operations().current_outage().await
    } else {
        None
    };
    // Computed once for both the claim below and the answer at the end of the
    // exchange: they must be the same string, or a client would be told
    // `staging` about a candidate for an ask it has already left.
    let desired_digest = request.selection.desired().digest();
    let quality_intent_cancelled = if let Some(intent) = request.intent.as_ref() {
        state
            .store
            .quality_intent_cancelled(
                &request.generation,
                &request.client_instance_id,
                &intent.lifetime_id,
                i64::try_from(intent.recipe_revision).unwrap_or(i64::MAX),
            )
            .await
            .unwrap_or(true)
    } else {
        false
    };
    // A cancelled intent is never a fresh preparation because the owner
    // restarted or its reporter sent another ordinary exchange.
    // During a wait, only the change that same wait keeps may start.
    let change_may_start = !incumbent_waiting
        || crate::playback_control::change_to_keep_through_wait(&request).is_some();
    let preparation_purpose = (change_may_start && !quality_intent_cancelled)
        .then(|| {
            planned_relocation
                .map(PreparationPurpose::PlannedRelocation)
                .or_else(|| {
                    result
                        .selection
                        .dispatch_preparation
                        .then_some(PreparationPurpose::SelectionChange)
                        .filter(|_| !continuous_family_owns_quality(&recipe, &request.selection))
                })
        })
        .flatten()
        .filter(|purpose| {
            !incumbent_waiting || matches!(purpose, PreparationPurpose::SelectionChange)
        });
    // Work this session will do once its own handoff settles. The client is
    // told `staging` below and keeps asking: `none` would end the change, and
    // the reopen some changes fall back to is refused until this same handoff
    // settles.
    let preparation_held = preparation_purpose.is_some() && !publication_settled;
    let preparation_purpose = preparation_purpose.filter(|_| publication_settled);
    if preparation_held && result.selection.dispatch_preparation {
        // The actor counts the ask as dispatched, and it was not.
        state
            .transcode
            .defer_preparation_ask(&route.session_id, &desired_digest)
            .await;
    }
    if result.disposition == crate::playback_control::ControlDisposition::Accepted
        && !durable_receipt_response
        && publication_settled
    {
        if request.generation == route.incarnation_id
            && request.demand == crate::playback_control::PlaybackDemand::Active
            && request.render_state == crate::playback_control::RenderState::Rendering
        {
            super::processed_upgrade::note_rendering(state, route);
        }
        super::processed_upgrade::note_accepted_control(
            state,
            route,
            &recipe,
            &request,
            &response.effective_selection,
            result.selection.capabilities.as_ref(),
            preparation_purpose.is_none()
                && !incumbent_waiting
                && !quality_intent_cancelled
                && request.demand == crate::playback_control::PlaybackDemand::Active
                && request.render_state == crate::playback_control::RenderState::Rendering,
        );
    }
    // Not on an exchange answering from a durable receipt. That body says
    // `none` and cannot say anything else — it is the stored answer, and its
    // replay has to be the same bytes — so dispatching here would tell a client
    // `none` on the very exchange that started its successor, which is the one
    // thing this whole seam exists to prevent: the client reopens immediately
    // and orphans a successor that then holds the slot until it expires. The
    // planned-relocation purpose consults no slot state, so it would otherwise
    // fire on a commit acknowledgement or an End during a drain. The next
    // exchange composes its own body and dispatches there.
    if let Some(purpose) = preparation_purpose.filter(|_| !durable_receipt_response) {
        crate::playback_control::record_preparation_observation(
            crate::playback_control::PreparationSeam::InSession,
        );
        // The film time this exchange accepted, bounded by the film itself.
        //
        // `validate` is deliberately looser than that: it allows the duration
        // plus one target duration of slack, so a client reporting the final
        // segment's *end* is not refused, and it falls back to
        // `MAX_MEDIA_MILLIS` when the duration is unknown. Neither is a place a
        // successor may begin. Staging past the end would hold this playback's
        // one preparation slot, a durable row and an admission slot for a full
        // `PREPARATION_DEADLINE_MS` on a resume no viewer can ever reach — and
        // this value is now client-reported rather than derived from what the
        // server observed itself delivering, so the seam is where it earns a
        // bound. `.max(0)` cannot fire on a validated envelope; it is here so a
        // future caller that has not validated cannot serialize a negative
        // `start_seconds`.
        let accepted_film_time_ms = {
            let asked = request.seek_target_ms.unwrap_or(request.position_ms).max(0);
            match start.duration_ms {
                Some(duration) if duration > 0 => asked.min(duration),
                _ => asked,
            }
        };
        // Claimed before the spawn, not inside it: a task that has not been
        // polled yet is still work this playback is doing, and an exchange
        // that raced in between would otherwise be told `none`.
        // Owned by this control exchange: the quality intent identity and the
        // settlement route ride the guard (`begin_control` claims the same
        // `desired_digest` this exchange answers against).
        let pending = PendingCandidateGuard::begin_control(state, route, &request);
        let observation_budget = Duration::from_millis(
            u64::try_from(deadline_unix_ms.saturating_sub(unix_ms()))
                .unwrap_or(0)
                .min(100),
        );
        let accepted_observation = tokio::time::timeout(
            observation_budget,
            super::prepared_link::capture(state, route, &request, result.disposition, observation),
        )
        .await
        .ok()
        .flatten();
        // Spawned, never awaited: see the function's own doc. The exchange has
        // spent its deadline by here and the response is already built.
        tokio::spawn(process_preparation_candidate(
            state.clone(),
            pending,
            PreparationCandidateInputs {
                accepted_observation,
                session_id: route.session_id.clone(),
                route: route.clone(),
                recipe: recipe.clone(),
                planning_caps: retained_planning_caps(&route.response_json),
                planning_overrides: retained_planning_overrides(&route.response_json),
                selection: request.selection.clone(),
                observed_download_bps: request.observed_download_bps,
                delivered: response.effective_selection.clone(),
                delivered_bps: response.delivery.delivered_bps,
                capabilities: result.selection.capabilities.clone(),
                // The exchange's own accepted platform, the same value
                // `record_platform` just used — not the retained capability
                // document's, which can be absent on a session this build did
                // not start and would then leave the measurement
                // unattributable.
                platform: result.platform,
                accepted_film_time_ms,
                purpose,
            },
        ));
    }
    // Answered last, because it is the only field that depends on the action
    // this exchange ended up carrying. `offered` is not a guess about the slot:
    // it is a restatement of what `action` already is, which is what keeps the
    // two from ever disagreeing.
    //
    // `staging` covers four different truths that the client must treat
    // identically — this exchange just dispatched a candidate, it would have
    // but this session's own handoff has yet to settle, a candidate spawned by
    // an earlier exchange is still doing its Store reads, or a successor is
    // registered and priming. A client that could distinguish them would have
    // nothing different to do with the distinction.
    //
    // Every one of the four is measured against *this exchange's*
    // `desired_digest`, which is what keeps `staging` honest across a change of
    // mind: work still winding down for the selection the viewer just left is
    // not work being done for the ask they are waiting on, and saying `staging`
    // about it would hold them past the point where reopening was the better
    // answer — and then make them reopen anyway, several seconds later.
    //
    // The first clause is not redundant with the second, though it looks it.
    // The guard is claimed just above with exactly this digest, so the marker
    // does normally answer for the dispatching exchange — but the task it was
    // claimed for is already spawned and may run to completion on another
    // thread before this line reads the map. Whether the exchange that
    // dispatched says `staging` is a fact about that exchange, not a fact about
    // a map another thread owns, and a client told `none` on the very exchange
    // that started its successor reopens immediately and orphans it.
    state
        .hls_route_hooks
        .get()
        .before_dispatch_answer(&route.playback_id)
        .await;
    // Only on a body this exchange composed. On a durable-receipt body the
    // field stays absent, which is the tri-state's documented "not evaluated
    // here" — the honest answer for a response written before this exchange
    // evaluated the slot, and never a decline.
    //
    // Nor is a decline given while this session's own handoff is unsettled: a
    // replay of a held exchange, or a slot a background upgrade is using, says
    // nothing about what this session can do once it settles.
    if !durable_receipt_response {
        let answer = if matches!(
            response.action,
            crate::playback_control::ControlAction::Prepare { .. }
        ) {
            "offered"
        } else if preparation_purpose.is_some()
            || preparation_held
            || pending_candidate_for_playback(&route.playback_id)
                .is_some_and(|pending| pending == desired_digest)
            || has_active_preparation_for_ask(&route.playback_id, &desired_digest)
        {
            "staging"
        } else {
            "none"
        };
        response.delivery.preparation =
            (publication_settled || answer != "none").then(|| answer.to_owned());
    }
    tracing::debug!(
        target: "plurxd::http::hls",
        session = %crate::transcode::session_log_id(&route.session_id),
        owner_epoch,
        sequence = result.accepted_sequence,
        replay = result.disposition == crate::playback_control::ControlDisposition::Replay,
        lease_timeout_ms = result.lease_timeout_ms,
        "playback control exchange"
    );
    #[cfg(target_os = "linux")]
    if let Some(slot) = finite_response_slot {
        let Some(actual) = response
            .requested_heap_bytes()
            .and_then(|bytes| bytes.checked_add(crate::playback_control::MAX_RESPONSE_BYTES))
        else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        if slot.validate_actual(actual).is_err() {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        return match fixed_finite_control_json(&response) {
            Some(bytes) => finite_control_body_response(
                bytes,
                slot,
                preparation_copy_allocation,
                retained_preparation_answer,
            ),
            None => control_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "control_unavailable",
                "the finite control response exceeds its reserved capacity",
                Some(route.incarnation_id.clone()),
                Some(owner_epoch),
                Some(500),
                None,
            ),
        };
    }
    if let Some(answer) = retained_preparation_answer {
        // Same JSON serializer as Json(response), now with original context
        // custody on the actual Bytes owner through the last body alias.
        let Ok(bytes) = serde_json::to_vec(&response) else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        let hold = PreparationControlHold {
            copy: preparation_copy_allocation.clone(),
            answer: Arc::clone(&answer),
        };
        let mut response = (
            StatusCode::OK,
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::CONTENT_TYPE, "application/json"),
            ],
            axum::body::Body::from(Bytes::from_owner(PreparationControlBody {
                bytes,
                _copy: preparation_copy_allocation,
                _answer: answer,
            })),
        )
            .into_response();
        response.extensions_mut().insert(hold);
        return response;
    }
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(response),
    )
        .into_response()
}
