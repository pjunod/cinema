//! Sharing policy uses its own closed bodies. A missing limits key must not
//! accidentally clear an override, so only an explicit null means reset.
use super::*;
use plurx_core::{sharing_limits::SharedPlaybackLimits, store::sharing::LimitsDefaults};

pub(super) fn affirmed(headers: &HeaderMap) -> bool {
    let mut values = headers
        .get_all(crate::sharing_client::PLAYBACK_LIMITS_HEADER)
        .iter();
    values.next().is_some_and(|v| v == "v1") && values.next().is_none()
}

// The device and peer wire carries u32. Only the administrative controls
// have the narrower 2–80 Mb/s range shown in Settings.
fn valid_bitrate(limits: SharedPlaybackLimits) -> bool {
    limits
        .max_bitrate_kbps
        .is_none_or(|rate| (2_000..=80_000).contains(&rate))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    generation: u64,
    #[serde(deserialize_with = "required_limits")]
    limits: Option<SharedPlaybackLimits>,
}
fn required_limits<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<SharedPlaybackLimits>, D::Error> {
    Deserialize::deserialize(d)
}

pub(super) async fn defaults(
    _admin: AdminUser,
    State(state): State<AppState>,
) -> Result<Json<LimitsDefaults>, ApiError> {
    Ok(Json(
        state
            .store
            .sharing_limits_defaults()
            .await
            .map_err(authority)?,
    ))
}

pub(super) async fn save_defaults(
    _admin: AdminUser,
    State(state): State<AppState>,
    raw: Body,
) -> Result<Json<LimitsDefaults>, ApiError> {
    let update: LimitsDefaults = body(raw).await?;
    if !valid_bitrate(update.source_default)
        || !valid_bitrate(update.receiver_default)
        || !update.receiver_default.receiver_valid()
    {
        return Err(invalid());
    }
    state
        .store
        .save_sharing_limits_defaults(update)
        .await
        .map_err(authority)?;
    Ok(Json(update))
}

async fn export_reply(state: &AppState, grant: Uuid) -> Result<Json<Value>, ApiError> {
    let limits = state
        .store
        .share_export_limits(grant)
        .await
        .map_err(authority)?
        .ok_or_else(|| failure(StatusCode::NOT_FOUND, "sharing_not_found"))?;
    Ok(Json(json!(limits)))
}

pub(super) async fn export(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    export_reply(&state, id(&key)?).await
}
pub(super) async fn save_export(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(key): Path<String>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let grant = id(&key)?;
    let update: Save = body(raw).await?;
    if update.limits.is_some_and(|v| !valid_bitrate(v)) {
        return Err(invalid());
    }
    let _ = mutation(
        state
            .store
            .save_share_export_limits(grant, update.generation, update.limits)
            .await
            .map_err(authority)?,
    )?;
    export_reply(&state, grant).await
}

async fn import_reply(state: &AppState, import: Uuid) -> Result<Json<Value>, ApiError> {
    let limits = state
        .store
        .share_import_limits(import)
        .await
        .map_err(authority)?
        .ok_or_else(|| failure(StatusCode::NOT_FOUND, "sharing_not_found"))?;
    let mut reply = json!(limits.local);
    reply["source_limits"] = limits
        .source_limits
        .map_or_else(|| json!("unknown"), |v| json!(v));
    // T10 link_rate_v1: replace the unmeasured estimate with state.sharing.links.estimate(import).
    reply["link"] = json!({"down_kbps":null,"age_ms":null,"samples":0});
    Ok(Json(reply))
}

pub(super) async fn import(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    import_reply(&state, id(&key)?).await
}
pub(super) async fn save_import(
    _admin: AdminUser,
    State(state): State<AppState>,
    Path(key): Path<String>,
    raw: Body,
) -> Result<Json<Value>, ApiError> {
    let import = id(&key)?;
    let update: Save = body(raw).await?;
    if update
        .limits
        .is_some_and(|v| !v.receiver_valid() || !valid_bitrate(v))
    {
        return Err(invalid());
    }
    let _ = mutation(
        state
            .store
            .save_share_import_limits(import, update.generation, update.limits)
            .await
            .map_err(authority)?,
    )?;
    import_reply(&state, import).await
}

/// Cap each entry independently. The legacy Source derives the maximum
/// bitrate across entries, and forced Original would bypass those ceilings.
pub(crate) fn narrow_receiver(
    caps: &mut plurx_core::playback::DeviceCaps,
    limits: SharedPlaybackLimits,
    force: &mut Option<String>,
) {
    let sdr = limits.allow_hdr == Some(false);
    let no_dv = sdr || limits.allow_dolby_vision == Some(false);
    if (limits.max_height.is_some() || limits.max_bitrate_kbps.is_some() || no_dv)
        && force.as_deref() == Some("original")
    {
        *force = None;
    }
    if let Some(height) = limits.max_height.map(i64::from) {
        caps.max_height = Some(caps.max_height.map_or(height, |old| old.min(height)));
    }
    // DeviceProfile::from_caps_v2 falls back to H.264 when no codec was
    // named. Make that implicit decoder explicit so it carries the ceiling.
    if limits.max_bitrate_kbps.is_some() && caps.video.iter().all(|v| v.codec.trim().is_empty()) {
        caps.video = vec![plurx_core::playback::VideoCaps {
            codec: "h264".into(),
            ..Default::default()
        }];
    }
    for video in &mut caps.video {
        if let Some(height) = limits.max_height.map(i64::from) {
            video.max_height = Some(video.max_height.map_or(height, |old| old.min(height)));
        }
        if let Some(bps) = limits.max_bitrate_kbps.map(|kbps| i64::from(kbps) * 1000) {
            video.max_bitrate_bps = Some(
                video
                    .max_bitrate_bps
                    .filter(|v| *v > 0)
                    .map_or(bps, |old| old.min(bps)),
            );
        }
        if no_dv {
            video.dv_profiles.clear();
        }
        if sdr {
            video
                .present
                .retain(|t| *t == plurx_core::playback::Transfer::Sdr);
        }
    }
    if no_dv {
        caps.dv_transport = None;
        caps.legacy_blanket_dolby_vision = false;
    }
    if let Some(display) = caps.display.as_mut() {
        if sdr {
            display.hdr = false;
            display.hdr10plus = None;
        }
        if no_dv {
            display.dolby_vision = false;
        }
        if sdr || limits.allow_dv_processing == Some(false) {
            display.max_nits = None;
        }
    }
}

/// Build the same private Start on dispatch, retry and crash cleanup. Leave
/// the original request untouched so a later quality change can lift a cap.
pub(crate) fn narrow_session(
    session: &mut Value,
    limits: SharedPlaybackLimits,
) -> Result<(), crate::sharing_client::PeerError> {
    use crate::sharing_client::PeerError;
    if limits == SharedPlaybackLimits::default() {
        return Ok(());
    }
    if limits.allow_dv_processing == Some(false)
        && session.get("processed_upgrade").and_then(Value::as_bool) == Some(true)
    {
        return Err(PeerError::InvalidResponse);
    }
    let mut force = session
        .pointer("/overrides/force")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let original = force.as_deref() == Some("original");
    let caps = session.get_mut("caps").ok_or(PeerError::InvalidResponse)?;
    let mut typed: plurx_core::playback::DeviceCaps =
        serde_json::from_value(caps.clone()).map_err(|_| PeerError::InvalidResponse)?;
    narrow_receiver(&mut typed, limits, &mut force);
    *caps = serde_json::to_value(typed).map_err(|_| PeerError::InvalidResponse)?;
    if original && force.is_none() {
        session["overrides"]["force"] = Value::Null;
        session["quality_auto"] = json!(true);
    }
    if limits.max_height.is_some()
        || limits.max_bitrate_kbps.is_some()
        || limits.allow_hdr == Some(false)
        || limits.allow_dolby_vision == Some(false)
    {
        if let Some(obj) = session.as_object_mut() {
            obj.remove("copy");
        }
    }
    if let (Some(height), Some(max)) = (
        session.get("height").and_then(Value::as_i64),
        limits.max_height,
    ) {
        session["height"] = json!(height.min(i64::from(max)));
    }
    if limits.allow_hdr == Some(false) {
        session["hdr10"] = json!(false);
    }
    if limits.allow_hdr == Some(false) || limits.allow_dolby_vision == Some(false) {
        session["preserve_dolby_vision"] = json!(false);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_limits_narrow_every_codec_and_original_on_legacy_peers() {
        let mut session = json!({"caps":{"v":2,"video":[
            {"codec":"hevc","max_height":2160,"dv_profiles":[8],"present":["sdr","pq"],"max_bitrate_bps":80000000},
            {"codec":"av1","max_height":720,"max_bitrate_bps":4000000},
            {"codec":"h264"}],"display":{"hdr":true,"dolby_vision":true,"max_nits":600}},
            "overrides":{"force":"original"},"height":2160,"copy":true,"hdr10":true,"preserve_dolby_vision":true});
        let original = session.clone();
        narrow_session(&mut session, SharedPlaybackLimits::default()).expect("unlimited");
        assert_eq!(session, original);
        let limits = SharedPlaybackLimits {
            max_height: Some(1080),
            max_bitrate_kbps: Some(12000),
            allow_hdr: Some(false),
            ..Default::default()
        };
        narrow_session(&mut session, limits).expect("legacy projection");
        assert_eq!(session["height"], 1080);
        assert!(session["overrides"]["force"].is_null());
        assert!(session.get("copy").is_none());
        assert_eq!(session["caps"]["display"]["hdr"], false);
        assert_eq!(session["caps"]["display"]["dolby_vision"], false);
        let v = &session["caps"]["video"];
        assert_eq!(v[0]["dv_profiles"], json!([]));
        assert_eq!(v[0]["present"], json!(["sdr"]));
        for (index, (height, bps)) in [(1080, 12000000), (720, 4000000), (1080, 12000000)]
            .into_iter()
            .enumerate()
        {
            assert_eq!(v[index]["max_height"], height);
            assert_eq!(v[index]["max_bitrate_bps"], bps);
        }
        let mut repeated = session.clone();
        narrow_session(&mut repeated, limits).expect("retry");
        assert_eq!(session, repeated);
    }
    #[test]
    fn shared_limits_legacy_decoder_fallback_has_a_ceiling() {
        let mut caps: plurx_core::playback::DeviceCaps =
            serde_json::from_value(json!({"v":2,"audio":["aac"],"max_height":720}))
                .expect("legacy caps");
        narrow_receiver(
            &mut caps,
            SharedPlaybackLimits {
                max_height: Some(1080),
                max_bitrate_kbps: Some(8_000),
                ..Default::default()
            },
            &mut None,
        );
        let profile = plurx_core::playback::DeviceProfile::from_caps_v2(&caps);
        assert_eq!(profile.max_bitrate, Some(8_000_000));
        assert_eq!(profile.max_height, Some(720));
    }
    #[test]
    fn shared_limits_dv_switches_are_independent() {
        let mut session = json!({"caps":{"v":2,"video":[{"codec":"hevc","dv_profiles":[8]}],"display":{"hdr":true,"dolby_vision":true}},"processed_upgrade":true});
        let limits = SharedPlaybackLimits {
            allow_dv_processing: Some(false),
            ..Default::default()
        };
        assert!(narrow_session(&mut session, limits).is_err());
        session["processed_upgrade"] = json!(false);
        narrow_session(&mut session, limits).expect("unprocessed");
        assert_eq!(session["caps"]["video"][0]["dv_profiles"], json!([8]));
        narrow_session(
            &mut session,
            SharedPlaybackLimits {
                allow_dolby_vision: Some(false),
                ..Default::default()
            },
        )
        .expect("base HDR");
        assert_eq!(session["caps"]["display"]["hdr"], true);
        assert_eq!(session["caps"]["display"]["dolby_vision"], false);
    }
    #[test]
    fn shared_limits_admin_bitrate_range_is_distinct_from_device_capabilities() {
        assert!(valid_bitrate(SharedPlaybackLimits::default()));
        for rate in [0, 1, 1999, 2000, 80000, 80001, u32::MAX] {
            let value: SharedPlaybackLimits =
                serde_json::from_value(json!({"max_bitrate_kbps":rate})).expect("peer limit");
            assert_eq!(valid_bitrate(value), matches!(rate, 2000 | 80000));
        }
    }
    #[test]
    fn shared_limits_clear_requires_explicit_null_and_generation() {
        let clear: Save =
            serde_json::from_value(json!({"limits":null,"generation":7})).expect("explicit clear");
        assert_eq!(clear.limits, None);
        for value in [
            json!({"generation":7}),
            json!({"limits":null}),
            json!({"limits":{},"generation":7,"effective":{}}),
        ] {
            assert!(serde_json::from_value::<Save>(value).is_err());
        }
    }
    #[test]
    fn shared_limits_grant_requires_exact_single_affirmation() {
        let key = crate::sharing_client::PLAYBACK_LIMITS_HEADER;
        let mut headers = HeaderMap::new();
        assert!(!affirmed(&headers));
        headers.insert(key, "v2".parse().expect("header"));
        assert!(!affirmed(&headers));
        headers.insert(key, "v1".parse().expect("header"));
        assert!(affirmed(&headers));
        headers.append(key, "v1".parse().expect("header"));
        assert!(!affirmed(&headers));
    }
}
