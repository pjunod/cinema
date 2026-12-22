//! Seal the actual private output choice of a newly reserved, unpublished successor.
use serde_json::Value;

use crate::error::StoreError;
use crate::transcode::VodCopyLayout;

#[derive(Clone, Debug)]
pub struct PreparedOutputSeal {
    pub incarnation_id: String,
    pub session_id: String,
    pub user_id: i64,
    pub playback_id: String,
    pub owner_node_id: String,
    pub owner_epoch: i64,
    pub expected_recipe_json: String,
    pub expected_response_json: String,
    pub predecessor_incarnation_id: String,
    pub predecessor_owner_node_id: String,
    pub predecessor_owner_epoch: i64,
    pub deadline_ms: i64,
    pub now_ms: i64,
    /// A sealed replay validates current ownership without changing either JSON value.
    pub already_complete: bool,
    /// Exact facts from the attachment's opaque response owner; None is a sealed choice too.
    pub retained_output: Option<Value>,
    /// Digest of what the attached muxed encode serves; None for other outputs.
    pub encoded_output: Option<String>,
    /// Actual layout captured behind the same unpublished attachment fence.
    pub vod_copy_layout: Option<VodCopyLayout>,
}
fn valid_encoded_output(digest: Option<&str>) -> bool {
    digest.is_none_or(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn valid_proof(proof: Option<&serde_json::Value>) -> bool {
    proof.is_none_or(|proof| {
        proof.as_object().is_some_and(|fields| fields.len() == 4)
            && proof["artifact_id"]
                .as_str()
                .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
            && proof["output_identity"].as_str().is_some_and(|id| {
                id.len() == 64
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
            && proof["average_bps"].as_u64().is_some_and(|rate| rate > 0)
            && proof["peak_bps"].as_u64().is_some_and(|rate| rate > 0)
    })
}

impl PreparedOutputSeal {
    /// A caller which reserved pending capture accepts only its exact sealed
    /// successor. Receipt presence alone cannot prove any other recipe/owner.
    pub fn matches_reservation(
        preparation: &crate::domain::MediaSessionPreparation,
        route: &crate::domain::MediaSessionRoute,
    ) -> bool {
        route.incarnation_id == preparation.incarnation_id
            && route.session_id == preparation.session_id
            && route.principal == preparation.principal
            && route.playback_id == preparation.playback_id
            && route.request_fingerprint == preparation.request_fingerprint
            && route.owner_node_id == preparation.owner_node_id
            && route.owner_epoch == 1
            && route.state == "active"
            && route.media_origin_ms == preparation.media_origin_ms
            && route.lease_expires_at_ms == preparation.deadline_ms
            && route.publication_ready_at_ms == crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED
            && sealed_reservation_matches(
                &preparation.recipe_json,
                &preparation.response_json,
                &route.recipe_json,
                &route.response_json,
            )
    }

    /// Whether a route row still carries this reservation's own recipe and
    /// response: exactly as reserved, or as its own sealed capture. Sealing
    /// rewrites both values, so exact equality alone stops recognizing the
    /// row the moment its capture completes. Every other value stays exact.
    pub fn reserved_json_matches(
        preparation: &crate::domain::MediaSessionPreparation,
        route: &crate::domain::MediaSessionRoute,
    ) -> bool {
        (route.recipe_json == preparation.recipe_json
            && route.response_json == preparation.response_json)
            || sealed_reservation_matches(
                &preparation.recipe_json,
                &preparation.response_json,
                &route.recipe_json,
                &route.response_json,
            )
    }

    pub(crate) fn sealed_json(&self) -> Result<(String, String), StoreError> {
        let invalid = || StoreError::Task("invalid first-preparation output seal".into());
        let response: Value =
            serde_json::from_str(&self.expected_response_json).map_err(|_| invalid())?;
        let recipe: Value =
            serde_json::from_str(&self.expected_recipe_json).map_err(|_| invalid())?;
        if self.user_id <= 0
            || self.owner_epoch <= 0
            || self.predecessor_owner_epoch <= 0
            || self.now_ms < 0
            || self.deadline_ms <= self.now_ms
            || self.expected_recipe_json.len() > 32768
            || self.expected_response_json.len() > 65536
            || recipe["retained_output_receiver"] != 1
            || !valid_proof(self.retained_output.as_ref())
            || !valid_encoded_output(self.encoded_output.as_deref())
        {
            return Err(invalid());
        }
        if self.vod_copy_layout.is_some() && response["session_id"] != self.session_id {
            return Err(invalid());
        }
        if self.already_complete {
            if response["prepared_output_capture_complete"] != true
                || response.get("prepared_output_capture_pending").is_some()
                || recipe
                    .get("retained_output")
                    .filter(|value| !value.is_null())
                    != self.retained_output.as_ref()
                || recipe.get("encoded_output").and_then(Value::as_str)
                    != self.encoded_output.as_deref()
                || layout_from_recipe(&recipe) != Some(self.vod_copy_layout.clone())
                || !completed_layout_is_valid(&recipe, &response, self.vod_copy_layout.as_ref())
            {
                return Err(invalid());
            }
            return Ok((
                self.expected_recipe_json.clone(),
                self.expected_response_json.clone(),
            ));
        }
        let (recipe, response) = seal_values(
            recipe,
            response,
            self.retained_output.clone(),
            self.encoded_output.as_deref(),
            self.vod_copy_layout.as_ref(),
        )
        .ok_or_else(invalid)?;
        let sealed_recipe = recipe.to_string();
        let sealed_response = response.to_string();
        if sealed_recipe.len() > 32768 || sealed_response.len() > 65536 {
            return Err(invalid());
        }
        Ok((sealed_recipe, sealed_response))
    }
}

fn layout_from_recipe(recipe: &Value) -> Option<Option<VodCopyLayout>> {
    match recipe.pointer("/request/vod_copy_layout") {
        Some(value) => serde_json::from_value(value.clone()).ok(),
        None => Some(None),
    }
}

fn playlist_paths(response: &Value) -> Option<(String, String)> {
    let id = response["session_id"].as_str()?;
    let uuid = uuid::Uuid::parse_str(id).ok()?;
    if uuid.to_string() != id {
        return None;
    }
    Some((
        format!("/api/v1/hls/{id}/index.m3u8"),
        format!("/api/v1/hls/{id}/master.m3u8"),
    ))
}

fn completed_layout_is_valid(
    recipe: &Value,
    response: &Value,
    layout: Option<&VodCopyLayout>,
) -> bool {
    let Some(layout) = layout else {
        return true;
    };
    let Some((index, master)) = playlist_paths(response) else {
        return false;
    };
    let playlist = response["playlist_url"].as_str().unwrap_or_default();
    if layout.pending() || !layout.valid() {
        return false;
    }
    if layout.split() {
        recipe["request"]["split_audio"] == true
            && playlist == master
            && response.get("prepared_playlist_shape").is_none()
    } else {
        recipe["request"]["split_audio"] != true
            && playlist.split('?').next() == Some(index.as_str())
    }
}

fn seal_values(
    mut recipe: Value,
    mut response: Value,
    proof: Option<Value>,
    encoded_output: Option<&str>,
    layout: Option<&VodCopyLayout>,
) -> Option<(Value, Value)> {
    if recipe["retained_output_receiver"] != 1
        || !recipe["retained_output"].is_null()
        || recipe.get("encoded_output").is_some()
        || response["prepared_output_capture_pending"] != true
        || response.get("prepared_output_capture_complete").is_some()
        || !valid_proof(proof.as_ref())
        || !valid_encoded_output(encoded_output)
    {
        return None;
    }
    match (layout_from_recipe(&recipe)?, layout) {
        (None, None) => {}
        (Some(pending), Some(layout)) if pending.accepts(layout) => {
            let (index, master) = playlist_paths(&response)?;
            if recipe["request"]["split_audio"] != true
                || response["playlist_url"].as_str()?.split('?').next() != Some(index.as_str())
            {
                return None;
            }
            let request = recipe.get_mut("request")?.as_object_mut()?;
            request.insert("vod_copy_layout".into(), serde_json::to_value(layout).ok()?);
            if layout.split() {
                let response_fields = response.as_object_mut()?;
                response_fields.insert("playlist_url".into(), Value::String(master));
                response_fields.remove("prepared_playlist_shape");
            } else {
                request.remove("split_audio");
            }
        }
        _ => return None,
    }
    let recipe_fields = recipe.as_object_mut()?;
    recipe_fields.insert("retained_output".into(), proof.unwrap_or(Value::Null));
    // Absent rather than null, the shape the recipe itself serializes.
    if let Some(digest) = encoded_output {
        recipe_fields.insert("encoded_output".into(), digest.into());
    }
    let fields = response.as_object_mut()?;
    if let Some(paired) = fields.remove("prepared_paired_audio") {
        // The response may select only the exact paired encode already
        // frozen in this reservation. Replays reconstruct the same choice.
        if paired != recipe["request"]["audio_delivery"]
            || paired["action"]["kind"] != "encode"
            || fields.get("delivered_audio")?["action"]["kind"] != "copy"
        {
            return None;
        }
        match layout? {
            VodCopyLayout::EncodedCompanionV1 { .. } => {}
            VodCopyLayout::EncodedSplitV1 { .. } | VodCopyLayout::EncodedMuxed => {
                fields.insert("delivered_audio".into(), paired);
            }
            _ => return None,
        }
    }
    fields.remove("prepared_output_capture_pending");
    fields.insert("prepared_output_capture_complete".into(), Value::Bool(true));
    Some((recipe, response))
}

/// An original fresh reservation can replay its own sealed row without
/// changing the captured choice. Every other recipe/response value stays exact.
pub(crate) fn sealed_reservation_matches(
    expected_recipe: &str,
    expected_response: &str,
    actual_recipe: &str,
    actual_response: &str,
) -> bool {
    let parse = |text: &str| serde_json::from_str::<Value>(text).ok();
    let (
        Some(expected_recipe),
        Some(expected_response),
        Some(mut actual_recipe),
        Some(actual_response),
    ) = (
        parse(expected_recipe),
        parse(expected_response),
        parse(actual_recipe),
        parse(actual_response),
    )
    else {
        return false;
    };
    let Some(actual_layout) = layout_from_recipe(&actual_recipe) else {
        return false;
    };
    let Some((mut expected_recipe, expected_response)) = seal_values(
        expected_recipe,
        expected_response,
        actual_recipe
            .get("retained_output")
            .filter(|value| !value.is_null())
            .cloned(),
        actual_recipe.get("encoded_output").and_then(Value::as_str),
        actual_layout.as_ref(),
    ) else {
        return false;
    };
    if let Some(fields) = actual_recipe.as_object_mut() {
        fields.remove("retained_output");
    }
    expected_recipe
        .as_object_mut()
        .expect("sealed recipe object")
        .remove("retained_output");
    expected_recipe == actual_recipe && expected_response == actual_response
}

#[test]
fn prepared_paired_audio_is_sealed_only_for_the_reserved_encode() {
    use serde_json::json;
    let id = uuid::Uuid::new_v4().to_string();
    let paired = json!({"action":{"kind":"encode","codec":"aac","channels":2,"sample_rate":48000,"bitrate_kbps":160},"reason":"paired"});
    let recipe = json!({"retained_output_receiver":1, "request":{
        "split_audio":true,"vod_copy_layout":VodCopyLayout::PendingEncodedV1,
        "audio_delivery":paired
    }});
    let response = json!({"session_id":id,"playlist_url":format!("/api/v1/hls/{id}/index.m3u8"),
        "prepared_output_capture_pending":true, "prepared_paired_audio":paired,
        "delivered_audio":{"action":{"kind":"copy","codec":"aac","channels":2},"reason":"source"}
    });
    let layout = VodCopyLayout::EncodedMuxed;
    let (sealed, output) =
        seal_values(recipe.clone(), response.clone(), None, None, Some(&layout)).expect("paired");
    assert_eq!(output["delivered_audio"], paired);
    assert!(output.get("prepared_paired_audio").is_none());
    assert!(sealed_reservation_matches(
        &recipe.to_string(),
        &response.to_string(),
        &sealed.to_string(),
        &output.to_string()
    ));
    let mut altered = response;
    altered["prepared_paired_audio"]["action"]["channels"] = json!(6);
    assert!(seal_values(recipe, altered, None, None, Some(&layout)).is_none());
}

#[test]
fn a_pending_reservation_is_recognized_exact_and_sealed_but_not_altered() {
    use serde_json::json;
    let id = uuid::Uuid::new_v4().to_string();
    let recipe = json!({"retained_output_receiver":1, "request":{"file_id":7874}});
    let response = json!({"session_id":id,"playlist_url":format!("/api/v1/hls/{id}/index.m3u8"),
        "height":2160,"prepared_output_capture_pending":true});
    let (sealed, output) = seal_values(
        recipe.clone(),
        response.clone(),
        None,
        Some(&"ab".repeat(32)),
        None,
    )
    .expect("sealed");
    assert_eq!(sealed["encoded_output"], "ab".repeat(32));
    assert!(output.get("prepared_output_capture_pending").is_none());
    assert_eq!(output["prepared_output_capture_complete"], true);
    let (recipe, response) = (recipe.to_string(), response.to_string());
    assert!(sealed_reservation_matches(
        &recipe,
        &response,
        &sealed.to_string(),
        &output.to_string()
    ));
    let mut altered = output.clone();
    altered["height"] = json!(1080);
    assert!(!sealed_reservation_matches(
        &recipe,
        &response,
        &sealed.to_string(),
        &altered.to_string()
    ));
    // A sealed row for a different request is not this reservation's seal.
    let mut other = sealed.clone();
    other["request"]["file_id"] = json!(7875);
    assert!(!sealed_reservation_matches(
        &recipe,
        &response,
        &other.to_string(),
        &output.to_string()
    ));
}

// The ownership predicate one seal must satisfy. Shared by the conditional
// writer and its consistent read, so the two can never drift apart.
macro_rules! seal_predicate {
    () => {
        "s.incarnation_id=$4 AND s.session_id=$5 AND s.user_id=$6 AND s.playback_id=$7
 AND s.owner_node_id=$8 AND s.owner_epoch=$9 AND s.state='active'
 AND length(CAST($15 AS BLOB))<=32768
 AND length(CAST($16 AS BLOB))<=65536
 AND s.publication_ready_at_ms=9223372036854775807 AND s.lease_expires_at_ms=$10 AND s.lease_expires_at_ms>$11
 AND ((s.recipe_json=$2 AND s.response_json=$3)
 OR (NOT $1 AND s.recipe_json=$15
 AND s.response_json=$16))
 AND NOT EXISTS(SELECT 1 FROM quality_preparation_owners q JOIN quality_cancellation_receipts c ON c.receipt_key=q.cancellation_key WHERE q.staged_incarnation_id=s.incarnation_id)
 AND EXISTS(SELECT 1 FROM job_leases j WHERE j.resource='session:'||s.incarnation_id
 AND j.owner_node_id=s.owner_node_id AND j.fence=s.owner_epoch AND j.expires_at_ms=s.lease_expires_at_ms)
 AND EXISTS(SELECT 1 FROM media_session_preparations p JOIN media_playback_pointers ptr
 ON ptr.user_id=p.user_id AND ptr.playback_id=p.playback_id
 JOIN media_sessions predecessor ON predecessor.incarnation_id=p.expected_predecessor_incarnation_id
 WHERE p.user_id=$6 AND p.playback_id=$7 AND p.staged_incarnation_id=$4
 AND p.expected_predecessor_incarnation_id=$12 AND p.deadline_ms=$10 AND p.deadline_ms>$11
 AND ptr.current_incarnation_id=$12 AND predecessor.user_id=$6 AND predecessor.playback_id=$7
 AND predecessor.owner_node_id=$13 AND predecessor.owner_epoch=$14 AND predecessor.state='active'
 AND predecessor.lease_expires_at_ms>$11)"
    };
}

// Both backends bind the same ownership fence and completed JSON values.
macro_rules! seal_bindings {
    () => {
        "WITH seal_bindings AS (SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9,
 $10, $11, $12, $13, $14, $15, $16) "
    };
}
pub(crate) const SEAL: &str = concat!(
    seal_bindings!(),
    "UPDATE media_sessions AS s SET
 recipe_json=CASE WHEN $1 THEN s.recipe_json ELSE $15 END,
 response_json=CASE WHEN $1 THEN s.response_json ELSE $16 END
 WHERE ",
    seal_predicate!()
);

// A read of the same predicate avoids a replicated UPDATE on sealed replays.
pub(crate) const SEALED: &str = concat!(
    seal_bindings!(),
    "SELECT EXISTS(SELECT 1 FROM media_sessions AS s WHERE ",
    seal_predicate!(),
    ") AS sealed"
);
