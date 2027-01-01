//! Private Source pre-session file assets: one text track as WebVTT, the PGS
//! overlay manifest and its immutable objects, chapter thumbnails, and the
//! Dolby Vision Level 5 active-area timeline.
//!
//! Each read checks the same current grant/item/file/revision authority as a
//! Source decision and allocates no media session. The work behind it is the
//! Local per-file work, unchanged: subtitle extraction and overlay preparation
//! run in their own owned flights and publish into the Local caches, so a
//! request that times out leaves a result the retry reads; a chapter
//! extraction is bounded by its permit wait plus extraction timeout, inside
//! this route's deadline. Bodies are complete in memory when the handler
//! returns, so `source_content_guard` is their authority point.
use super::{
    chapter_thumbs, dv_active_area, error::ApiError, hls::SourcePlaybackTarget, pgs_overlay,
    scrub_previews, shared_library, shared_playback, stream,
};
#[cfg(test)]
use crate::sharing::asset_wire::encode_reference;
use crate::sharing::asset_wire::{
    MAX_REFERENCE_BYTES, MAX_SUBTITLE_REVISION_BYTES, REFERENCE_HEADER, SUBTITLE_REVISION_HEADER,
};
use crate::state::AppState;
use axum::{
    extract::{Path, RawQuery, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::get,
    Router,
};
use plurx_core::{
    sharing::SourceId,
    sharing_resources::{SharingFileResource, SharingFileResourceKind},
};
use std::sync::{Arc, LazyLock};

/// Peer asset reads in flight on this Source. A refusal is a 429 the receiver
/// reports as capacity; nothing queues behind it.
static ASSETS: LazyLock<Arc<tokio::sync::Semaphore>> =
    LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(16)));

/// Every asset route; the peer guard bounds each at the 30 s resource deadline.
pub(crate) const ROUTES: [&str; 7] = [
    "/sharing/v1/items/{item}/files/{file}/subs/{subtitle}",
    "/sharing/v1/items/{item}/files/{file}/subs/{index}/overlay.json",
    "/sharing/v1/items/{item}/files/{file}/subs/{index}/overlay/{generation}/objects/{object}",
    "/sharing/v1/items/{item}/files/{file}/chapters/{index}/thumb",
    "/sharing/v1/items/{item}/files/{file}/dv/active-area.json",
    "/sharing/v1/items/{item}/files/{file}/scrub-previews",
    "/sharing/v1/items/{item}/files/{file}/scrub-previews/{generation}/{sheet}",
];

pub(crate) fn peer_router(state: AppState) -> Router<AppState> {
    let [subs, manifest, object, chapter, active_area, scrub, scrub_sheet] = ROUTES;
    Router::new()
        .route(subs, get(subtitle))
        .route(manifest, get(overlay_manifest))
        .route(object, get(overlay_object))
        .route(chapter, get(chapter_thumb))
        .route(active_area, get(dv_active_area_timeline))
        .route(scrub, get(scrub_preview_manifest))
        .route(scrub_sheet, get(scrub_preview_sheet))
        .route(
            "/sharing/v1/items/{item}/files/{file}/captions",
            get(captions),
        )
        .route(
            "/sharing/v1/items/{item}/files/{file}/captions/{asset}/manifest",
            get(caption_manifest),
        )
        .route(
            "/sharing/v1/items/{item}/files/{file}/captions/{asset}/segments/{segment}",
            get(caption_segment),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            state,
            shared_library::source_content_guard,
        ))
}

fn invalid() -> ApiError {
    ApiError::typed(
        StatusCode::BAD_REQUEST,
        "sharing_invalid_request",
        "Invalid shared asset request",
    )
}
fn unavailable() -> ApiError {
    ApiError::typed(
        StatusCode::SERVICE_UNAVAILABLE,
        "sharing_asset_unavailable",
        "Shared asset authority is unavailable",
    )
}

fn reference(headers: &HeaderMap) -> Result<SourcePlaybackTarget, ApiError> {
    let mut values = headers.get_all(REFERENCE_HEADER).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return Err(invalid());
    };
    if value.len() > MAX_REFERENCE_BYTES {
        return Err(invalid());
    }
    serde_json::from_slice(value.as_bytes()).map_err(|_| invalid())
}

async fn captions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((item, file)): Path<(String, String)>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let suffix = format!(
        "captions{}",
        query.map(|q| format!("?{q}")).unwrap_or_default()
    );
    serve_with_revision(&state, &headers, &item, &file, &suffix, None).await
}
async fn caption_manifest(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((item, file, asset)): Path<(String, String, String)>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let suffix = format!(
        "captions/{asset}/manifest{}",
        query.map(|q| format!("?{q}")).unwrap_or_default()
    );
    serve_with_revision(&state, &headers, &item, &file, &suffix, None).await
}
async fn caption_segment(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((item, file, asset, segment)): Path<(String, String, String, String)>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let suffix = format!(
        "captions/{asset}/segments/{segment}{}",
        query.map(|q| format!("?{q}")).unwrap_or_default()
    );
    serve_with_revision(&state, &headers, &item, &file, &suffix, None).await
}

async fn subtitle(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((item, file, subtitle)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    let mut values = headers.get_all(SUBTITLE_REVISION_HEADER).iter();
    let revision = match (values.next(), values.next()) {
        (None, None) => None,
        (Some(value), None) if value.len() <= MAX_SUBTITLE_REVISION_BYTES => {
            Some(value.to_str().map_err(|_| invalid())?)
        }
        _ => return Err(invalid()),
    };
    serve_with_revision(
        &state,
        &headers,
        &item,
        &file,
        &format!("subs/{subtitle}"),
        revision,
    )
    .await
}
async fn overlay_manifest(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((item, file, index)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    serve(
        &state,
        &headers,
        &item,
        &file,
        &format!("subs/{index}/overlay.json"),
    )
    .await
}
async fn overlay_object(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((item, file, index, generation, object)): Path<(String, String, String, String, String)>,
) -> Result<Response, ApiError> {
    serve(
        &state,
        &headers,
        &item,
        &file,
        &format!("subs/{index}/overlay/{generation}/objects/{object}"),
    )
    .await
}
async fn dv_active_area_timeline(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((item, file)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    serve(&state, &headers, &item, &file, "dv/active-area.json").await
}
async fn scrub_preview_manifest(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((item, file)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    serve(&state, &headers, &item, &file, "scrub-previews").await
}
async fn scrub_preview_sheet(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((item, file, generation, sheet)): Path<(String, String, String, String)>,
) -> Result<Response, ApiError> {
    let suffix = format!("scrub-previews/{generation}/{sheet}");
    serve(&state, &headers, &item, &file, &suffix).await
}
async fn chapter_thumb(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((item, file, index)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    serve(
        &state,
        &headers,
        &item,
        &file,
        &format!("chapters/{index}/thumb"),
    )
    .await
}

/// Authorize the complete reference, run the Local per-file work, then
/// re-observe authority before the response leaves. No receiver identifier is
/// ever looked up as a Local file before the witness admits it.
pub(super) async fn serve(
    state: &AppState,
    headers: &HeaderMap,
    item: &str,
    file: &str,
    suffix: &str,
) -> Result<Response, ApiError> {
    serve_with_revision(state, headers, item, file, suffix, None).await
}

async fn serve_with_revision(
    state: &AppState,
    headers: &HeaderMap,
    item: &str,
    file: &str,
    suffix: &str,
    revision: Option<&str>,
) -> Result<Response, ApiError> {
    let resource = SharingFileResource::parse(suffix).map_err(|_| invalid())?;
    let target = reference(headers)?;
    if SourceId::parse(item).map_err(|_| invalid())? != target.item_id
        || SourceId::parse(file).map_err(|_| invalid())? != target.file_id
    {
        return Err(invalid());
    }
    let _permit = ASSETS.clone().try_acquire_owned().map_err(|_| {
        ApiError::typed(
            StatusCode::TOO_MANY_REQUESTS,
            "sharing_asset_capacity",
            "Shared asset capacity is busy",
        )
    })?;
    let authority = shared_playback::source_file_authority(state, headers, &target).await?;
    let file_id = target
        .file_id
        .as_str()
        .parse::<i64>()
        .map_err(|_| invalid())?;
    let media = state
        .store
        .get_file(file_id)
        .await?
        .ok_or_else(unavailable)?;
    let mut response = match resource.kind() {
        SharingFileResourceKind::Captions
        | SharingFileResourceKind::CaptionManifest
        | SharingFileResourceKind::CaptionSegment => {
            super::shared_captions::source(state, &target, authority.grant, &resource).await?
        }
        SharingFileResourceKind::Subtitle { index } => {
            stream::subtitle_vtt_for_file_revision(state, &media, index.into(), revision).await?
        }
        SharingFileResourceKind::SubtitleManifest { index } => {
            pgs_overlay::manifest_for_file(state, &media, index.into()).await?
        }
        SharingFileResourceKind::SubtitleObject { index } => {
            let [_, _, _, generation, _, object] = suffix.split('/').collect::<Vec<_>>()[..] else {
                return Err(invalid());
            };
            pgs_overlay::object_for_file(state, &media, index.into(), generation, object).await?
        }
        SharingFileResourceKind::ChapterThumbnail { index } => {
            chapter_thumbs::serve_for_file(state, &media, index.into()).await?
        }
        SharingFileResourceKind::ScrubPreviews => {
            scrub_previews::manifest_for_file(state, &media).await
        }
        SharingFileResourceKind::ScrubPreviewSheet { index } => {
            let [_, generation, _] = suffix.split('/').collect::<Vec<_>>()[..] else {
                return Err(invalid());
            };
            scrub_previews::sheet_for_file(state, &media, generation, index.into()).await?
        }
        // The Local answer from the same durable outcome, always whole: the
        // receiver applies its own viewer's `If-None-Match`.
        SharingFileResourceKind::DvActiveArea => {
            dv_active_area::timeline_for_file(state, &media).await?
        }
        SharingFileResourceKind::Decision
        | SharingFileResourceKind::Start
        | SharingFileResourceKind::Direct
        | SharingFileResourceKind::Progressive => return Err(invalid()),
    };
    authority.still_current(state, headers, &target).await?;
    shared_library::attach_source_file_authority(&mut response, authority.grant, &target);
    Ok(response)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        response::IntoResponse,
    };
    use plurx_core::{
        domain::{ItemKind, LibraryKind, NewItem, NewLibrary},
        sharing::*,
        sharing_catalogue_details::{CatalogueRevisionKey, FileRevision},
        store::SqliteStore,
    };

    /// The Source's own text track: a downloaded caption, appended after the
    /// three embedded tracks (text, PGS, PGS), so no FFmpeg is needed.
    pub(crate) const SOURCE_VTT: &str = "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nSource caption\n";
    pub(crate) const TEXT_TRACK: i64 = 3;
    pub(crate) const JPEG: &[u8] = b"\xff\xd8\xff\xe0source-thumb";
    pub(crate) const PNG: &[u8] = b"\x89PNG\r\n\x1a\nsource-object";

    pub(crate) struct SourceFixture {
        pub(crate) _directory: tempfile::TempDir,
        pub(crate) state: AppState,
        pub(crate) path: std::path::PathBuf,
        pub(crate) secret: plurx_core::secrets::Secret,
        pub(crate) private: i64,
        pub(crate) item: i64,
        pub(crate) file_id: i64,
        pub(crate) target: SourcePlaybackTarget,
    }

    impl SourceFixture {
        pub(crate) fn headers(&self) -> HeaderMap {
            let mut headers = HeaderMap::new();
            headers.insert(
                axum::http::header::AUTHORIZATION,
                format!("CinemaShare {}", self.secret.expose())
                    .parse()
                    .expect("credential header"),
            );
            headers.insert(
                REFERENCE_HEADER,
                encode_reference(&self.target)
                    .expect("bounded reference")
                    .parse()
                    .expect("reference header"),
            );
            headers
        }
        pub(crate) fn writer(&self) -> rusqlite::Connection {
            rusqlite::Connection::open(&self.path).expect("Source writer")
        }
        pub(crate) async fn file(&self) -> plurx_core::domain::MediaFile {
            self.state
                .store
                .get_file(self.file_id)
                .await
                .expect("file read")
                .expect("Source file")
        }
    }

    /// A Source with one granted and one private library, one shared item
    /// whose file is numbered 0, a sealed revision key and an approved grant.
    pub(crate) async fn source_fixture() -> SourceFixture {
        source_fixture_with(0, false).await
    }

    /// [`source_fixture`] with the file numbered `file_id` and, when
    /// `dolby_vision`, a Profile 8 HEVC video with an RPU. The file row is
    /// complete before the witness and revision are derived, so the target
    /// names the file as stored.
    pub(crate) async fn source_fixture_with(file_id: i64, dolby_vision: bool) -> SourceFixture {
        let directory = crate::test_tempdir().expect("Source fixture directory");
        let path = directory.path().join("source.sqlite");
        let store: Arc<dyn plurx_core::store::Store> =
            Arc::new(SqliteStore::open(&path).expect("Source store"));
        let (_, mut state) = super::super::tests::test_app_with_state();
        state.store = store.clone();
        state.catalogue = plurx_core::store::CatalogueReader::authority(store);
        state.subs_dir = directory.path().join("subs");
        state.runtime_cache_dir = directory.path().join("runtime");
        state
            .store
            .put_setting(plurx_core::store::keys::SHARING_ENABLED, "true")
            .await
            .expect("enable sharing");
        let identity = state
            .store
            .sharing_identity(1000)
            .await
            .expect("Source identity");
        let mut libraries = Vec::new();
        for name in ["Shared", "Private"] {
            libraries.push(
                state
                    .store
                    .create_library(&NewLibrary {
                        name: name.into(),
                        kind: LibraryKind::Movies,
                        paths: vec![directory.path().join(name)],
                        anime: false,
                    })
                    .await
                    .expect("library")
                    .id,
            );
        }
        let writer = rusqlite::Connection::open(&path).expect("candidate writer");
        for schema in [
            plurx_core::store::sharing_catalogue_source::CANDIDATE_ITEM_IDENTITY_SCHEMA,
            plurx_core::store::sharing_catalogue_source::CANDIDATE_SCHEMA,
            plurx_core::store::sharing_catalogue_source::CANDIDATE_REVISION_KEY_SCHEMA,
        ] {
            writer.execute_batch(schema).expect("candidate schema");
        }
        let item = state
            .store
            .insert_item(&NewItem {
                library_id: libraries[0],
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Shared film".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let invitation = uuid::Uuid::new_v4();
        let grant = uuid::Uuid::new_v4();
        let secret = new_secret().expect("grant secret");
        state
            .store
            .create_share_invitation(InvitationRecord {
                id: invitation,
                token_hash: "a".repeat(64),
                library_ids: vec![libraries[0]],
                created_at_ms: 1000,
                expires_at_ms: 2000,
            })
            .await
            .expect("invitation");
        state
            .store
            .claim_share(ShareClaim {
                invitation_id: invitation,
                invitation_hash: "a".repeat(64),
                claim_id: uuid::Uuid::new_v4(),
                grant_id: grant,
                recipient_server_id: uuid::Uuid::new_v4(),
                recipient_name: "Recipient".into(),
                credential_hash: secret_hash(SecretDomain::Grant, &secret),
                now_ms: 1001,
            })
            .await
            .expect("claim");
        state
            .store
            .approve_share(grant, 1, 1002)
            .await
            .expect("approval");
        let envelope = CatalogueRevisionKey::generate_sealed(&state.sharing.key, identity.clone())
            .expect("revision key");
        let key = CatalogueRevisionKey::open(&state.sharing.key, identity.clone(), &envelope)
            .expect("revision signer");
        writer
            .execute(
                "INSERT INTO sharing_catalogue_keys VALUES(1,?1,?2,?3)",
                rusqlite::params![
                    identity.server_id.to_string(),
                    identity.catalogue_epoch.to_string(),
                    envelope.as_stored()
                ],
            )
            .expect("revision key row");
        let media = directory.path().join("film.mkv");
        std::fs::write(&media, b"Source presence").expect("Source file");
        let embedded = serde_json::json!([
            {"index":0,"codec":"subrip","default":false,"forced":false},
            {"index":1,"codec":"hdmv_pgs_subtitle","default":false,"forced":false},
            {"index":2,"codec":"hdmv_pgs_subtitle","default":false,"forced":false}
        ]);
        let downloaded = serde_json::json!([{
            "source_size":15,"source_mtime":1000,"provider_file_id":1,"language":"en",
            "title":"Downloaded","hearing_impaired":false,"forced":false,"vtt":SOURCE_VTT
        }]);
        let probe = serde_json::json!({"chapters":[
            {"id":0,"start_time":"0.000000","end_time":"30.000000"},
            {"id":1,"start_time":"30.000000","end_time":"60.000000"}
        ]});
        writer.execute("INSERT INTO files(id,item_id,path,size,mtime,duration_ms,container,video_codec,width,height,bit_depth,bitrate,subtitle_streams,downloaded_subtitles,probe_json) VALUES(?6,?1,?2,15,1000,60000,'matroska','h264',1920,1080,8,1000000,?3,?4,?5)",rusqlite::params![item,media.to_str().expect("path"),embedded.to_string(),downloaded.to_string(),probe.to_string(),file_id]).expect("Source file");
        if dolby_vision {
            writer
                .execute(
                    "UPDATE files SET video_codec='hevc',bit_depth=10,dv_profile=8,dv_rpu_present=1 WHERE id=?1",
                    [file_id],
                )
                .expect("a Dolby Vision source");
        }
        drop(writer);
        let hash = secret_hash(SecretDomain::Grant, &secret);
        let plurx_core::store::sharing_catalogue_details::SourceDetailsRead::Authorized(witness) =
            state
                .store
                .source_item_file_witness(
                    &hash,
                    grant,
                    SourceId::parse(&item.to_string()).expect("item"),
                    SourceId::parse(&file_id.to_string()).expect("file"),
                )
                .await
                .expect("witness")
        else {
            panic!("authorized witness")
        };
        let target = SourcePlaybackTarget {
            server_id: identity.server_id,
            catalogue_epoch: identity.catalogue_epoch,
            library_id: SourceId::parse(&libraries[0].to_string()).expect("library"),
            item_id: SourceId::parse(&item.to_string()).expect("item"),
            file_id: SourceId::parse(&file_id.to_string()).expect("file"),
            revision: key.file_revision(&witness).expect("revision"),
        };
        SourceFixture {
            _directory: directory,
            state,
            path,
            secret,
            private: libraries[1],
            item,
            file_id,
            target,
        }
    }

    pub(crate) fn vtt_suffix() -> String {
        format!("subs/{TEXT_TRACK}.vtt")
    }

    async fn call(fixture: &SourceFixture, headers: &HeaderMap, suffix: &str) -> Response {
        let item = fixture.target.item_id.as_str().to_owned();
        let file = fixture.target.file_id.as_str().to_owned();
        match serve(&fixture.state, headers, &item, &file, suffix).await {
            Ok(response) => response,
            Err(error) => error.into_response(),
        }
    }
    async fn body(response: Response) -> Vec<u8> {
        to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("bounded body")
            .to_vec()
    }
    /// The guard is the response's authority point: an in-memory asset body
    /// leaves only while its attached grant/item/file scope is still current.
    async fn guarded(fixture: &SourceFixture, response: Response) -> Response {
        shared_library::guard_source_response(fixture.state.clone(), None, response).await
    }

    #[tokio::test]
    async fn sharing_source_asset_requires_current_grant_item_file_revision() {
        let fixture = source_fixture().await;
        let response = guarded(
            &fixture,
            call(&fixture, &fixture.headers(), &vtt_suffix()).await,
        )
        .await;
        let status = response.status();
        if status != StatusCode::OK {
            panic!(
                "asset response {status}: {}",
                String::from_utf8_lossy(&body(response).await)
            );
        }
        assert_eq!(
            response.headers()[axum::http::header::CONTENT_TYPE],
            "text/vtt; charset=utf-8"
        );
        assert_eq!(body(response).await, SOURCE_VTT.as_bytes());

        let mut no_grant = fixture.headers();
        no_grant.remove(axum::http::header::AUTHORIZATION);
        assert_eq!(
            call(&fixture, &no_grant, &vtt_suffix()).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let mut unknown_grant = fixture.headers();
        unknown_grant.insert(
            axum::http::header::AUTHORIZATION,
            format!("CinemaShare {}", new_secret().expect("other").expose())
                .parse()
                .expect("header"),
        );
        assert_eq!(
            call(&fixture, &unknown_grant, &vtt_suffix()).await.status(),
            StatusCode::NOT_FOUND
        );
        let mut missing = fixture.headers();
        missing.remove(REFERENCE_HEADER);
        assert_eq!(
            call(&fixture, &missing, &vtt_suffix()).await.status(),
            StatusCode::BAD_REQUEST
        );
        let mut duplicated = fixture.headers();
        duplicated.append(
            REFERENCE_HEADER,
            encode_reference(&fixture.target)
                .expect("reference")
                .parse()
                .expect("header"),
        );
        assert_eq!(
            call(&fixture, &duplicated, &vtt_suffix()).await.status(),
            StatusCode::BAD_REQUEST
        );
        // The path file must be the referenced file.
        let other = serve(
            &fixture.state,
            &fixture.headers(),
            fixture.target.item_id.as_str(),
            "1",
            &vtt_suffix(),
        )
        .await;
        assert_eq!(
            other
                .expect_err("path/reference mismatch")
                .into_response()
                .status(),
            StatusCode::BAD_REQUEST
        );
        for changed in [
            SourcePlaybackTarget {
                server_id: uuid::Uuid::new_v4(),
                ..fixture.target.clone()
            },
            SourcePlaybackTarget {
                catalogue_epoch: uuid::Uuid::new_v4(),
                ..fixture.target.clone()
            },
            SourcePlaybackTarget {
                library_id: SourceId::parse(&fixture.private.to_string()).expect("private"),
                ..fixture.target.clone()
            },
            SourcePlaybackTarget {
                revision: FileRevision::parse(&"0".repeat(64)).expect("revision"),
                ..fixture.target.clone()
            },
        ] {
            let mut headers = fixture.headers();
            headers.insert(
                REFERENCE_HEADER,
                encode_reference(&changed)
                    .expect("reference")
                    .parse()
                    .expect("header"),
            );
            assert_eq!(
                call(&fixture, &headers, &vtt_suffix()).await.status(),
                StatusCode::SERVICE_UNAVAILABLE
            );
        }
        // A changed file is a new revision; the old reference names nothing.
        fixture
            .writer()
            .execute("UPDATE files SET mtime=2000 WHERE id=0", [])
            .expect("change revision");
        assert_eq!(
            call(&fixture, &fixture.headers(), &vtt_suffix())
                .await
                .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        fixture
            .writer()
            .execute("UPDATE files SET mtime=1000 WHERE id=0", [])
            .expect("restore revision");
        fixture
            .state
            .store
            .put_setting(plurx_core::store::keys::SHARING_ENABLED, "false")
            .await
            .expect("disable sharing");
        assert_eq!(
            call(&fixture, &fixture.headers(), &vtt_suffix())
                .await
                .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[tokio::test]
    async fn sharing_source_asset_library_removed_mid_request_refuses() {
        let fixture = source_fixture().await;
        let file = fixture.file().await;
        let filter = chapter_thumbs::filter_for(&file).await.expect("SDR");
        let thumbs = chapter_thumbs::title_dir(
            &fixture.state.runtime_cache_dir,
            0,
            file.size,
            file.mtime,
            &filter,
        );
        std::fs::create_dir_all(&thumbs).expect("thumbnail cache");
        let stem = chapter_thumbs::cache_stem(1, 32_000);
        std::fs::write(thumbs.join(format!("{stem}.jpg")), JPEG).expect("cached thumbnail");
        for suffix in [vtt_suffix(), "chapters/1/thumb".to_owned()] {
            let response = call(&fixture, &fixture.headers(), &suffix).await;
            assert_eq!(response.status(), StatusCode::OK, "{suffix}");
            // The item leaves the granted library after the work and before
            // the body leaves: the attached file scope refuses it.
            fixture
                .writer()
                .execute(
                    "UPDATE items SET library_id=?1 WHERE id=?2",
                    rusqlite::params![fixture.private, fixture.item],
                )
                .expect("move outside grant");
            let refused = guarded(&fixture, response).await;
            assert_eq!(
                refused.status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "{suffix}"
            );
            assert!(!String::from_utf8_lossy(&body(refused).await).contains("caption"));
            assert_eq!(
                call(&fixture, &fixture.headers(), &suffix).await.status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "{suffix}: the next request is refused before any work"
            );
            let library = fixture
                .target
                .library_id
                .as_str()
                .parse::<i64>()
                .expect("id");
            fixture
                .writer()
                .execute(
                    "UPDATE items SET library_id=?1 WHERE id=?2",
                    rusqlite::params![library, fixture.item],
                )
                .expect("restore grant");
        }
        let chapter = guarded(
            &fixture,
            call(&fixture, &fixture.headers(), "chapters/1/thumb").await,
        )
        .await;
        assert_eq!(chapter.status(), StatusCode::OK);
        assert_eq!(
            chapter.headers()[axum::http::header::CONTENT_TYPE],
            "image/jpeg"
        );
        assert_eq!(body(chapter).await, JPEG);
    }

    #[tokio::test]
    async fn sharing_source_asset_refuses_bitmap_track() {
        let fixture = source_fixture().await;
        for track in [1, 2] {
            let response = call(&fixture, &fixture.headers(), &format!("subs/{track}.vtt")).await;
            assert_eq!(
                response.status(),
                StatusCode::BAD_REQUEST,
                "bitmap track {track}"
            );
        }
        assert!(
            !fixture.state.subs_dir.exists()
                || std::fs::read_dir(&fixture.state.subs_dir)
                    .expect("subs dir")
                    .next()
                    .is_none(),
            "a refused bitmap track starts no extraction"
        );
        assert_eq!(
            call(&fixture, &fixture.headers(), "subs/9.vtt")
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        // A text track is not a pgs-v1 overlay.
        fixture
            .state
            .store
            .put_setting(plurx_core::store::keys::PGS_OVERLAY, "true")
            .await
            .expect("overlay on");
        assert_eq!(
            call(&fixture, &fixture.headers(), "subs/0/overlay.json")
                .await
                .status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
        // Non-asset file suffixes are never served by this route family.
        for suffix in ["direct", "stream.mp4", "decision", "hls/sessions"] {
            assert_eq!(
                call(&fixture, &fixture.headers(), suffix).await.status(),
                StatusCode::BAD_REQUEST,
                "{suffix}"
            );
        }
    }

    #[tokio::test]
    async fn sharing_receiver_pgs_object_cross_track_refused() {
        let fixture = source_fixture().await;
        fixture
            .state
            .store
            .put_setting(plurx_core::store::keys::PGS_OVERLAY, "true")
            .await
            .expect("overlay on");
        let file = fixture.file().await;
        let hash = "b".repeat(64);
        let manifest = crate::pgs_overlay::manifest_path(
            &fixture.state.subs_dir,
            &file,
            1,
            crate::pgs_overlay::PaletteColors::Sdr,
        );
        let object = crate::pgs_overlay::object_path(
            &fixture.state.subs_dir,
            &file,
            1,
            crate::pgs_overlay::PaletteColors::Sdr,
            &hash,
        )
        .expect("object path");
        std::fs::create_dir_all(object.parent().expect("objects")).expect("generation");
        std::fs::write(&manifest, b"{}").expect("published manifest");
        std::fs::write(&object, PNG).expect("published object");
        let own = crate::pgs_overlay::generation(&file, 1, crate::pgs_overlay::PaletteColors::Sdr);
        let other =
            crate::pgs_overlay::generation(&file, 2, crate::pgs_overlay::PaletteColors::Sdr);
        assert_ne!(own, other);
        let response = guarded(
            &fixture,
            call(
                &fixture,
                &fixture.headers(),
                &format!("subs/1/overlay/{own}/objects/{hash}.png"),
            )
            .await,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[axum::http::header::CONTENT_TYPE],
            "image/png"
        );
        assert_eq!(body(response).await, PNG);
        // Track 1's generation named under track 2, and track 2's generation
        // under track 1, both name no object.
        for suffix in [
            format!("subs/2/overlay/{own}/objects/{hash}.png"),
            format!("subs/1/overlay/{other}/objects/{hash}.png"),
        ] {
            assert_eq!(
                call(&fixture, &fixture.headers(), &suffix).await.status(),
                StatusCode::NOT_FOUND,
                "{suffix}"
            );
        }
    }

    #[tokio::test]
    async fn sharing_source_asset_routes_through_the_peer_router_with_its_deadline_group() {
        use tower::ServiceExt;
        let fixture = source_fixture().await;
        let app = super::super::sharing::peer_router(fixture.state.clone());
        let mut request = axum::http::Request::builder()
            .uri(format!(
                "/sharing/v1/items/{}/files/0/{}",
                fixture.item,
                vtt_suffix()
            ))
            .body(Body::empty())
            .expect("request");
        *request.headers_mut() = fixture.headers();
        let response = app.clone().oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[axum::http::header::CACHE_CONTROL],
            "no-store"
        );
        assert_eq!(body(response).await, SOURCE_VTT.as_bytes());
        let mut head = axum::http::Request::builder()
            .method("HEAD")
            .uri(format!(
                "/sharing/v1/items/{}/files/0/chapters/5/thumb",
                fixture.item
            ))
            .body(Body::empty())
            .expect("request");
        *head.headers_mut() = fixture.headers();
        // HEAD is served by the GET route; a chapter the file lacks is a Local 404.
        assert_eq!(
            app.oneshot(head).await.expect("response").status(),
            StatusCode::NOT_FOUND
        );
    }
    #[tokio::test]
    async fn shared_caption_catalog_is_grant_read_only_and_rechecks_before_delivery() {
        let fixture = source_fixture().await;
        let counts = || {
            fixture.writer().query_row("SELECT (SELECT count(*) FROM users),(SELECT count(*) FROM background_jobs),(SELECT count(*) FROM subtitle_translation_demands)",[],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?))).expect("read-only authority counts")
        };
        let before = counts();
        assert!(matches!(
            serve(
                &fixture.state,
                &fixture.headers(),
                fixture.target.item_id.as_str(),
                "1",
                "captions"
            )
            .await,
            Err(ApiError::Typed {
                status: StatusCode::BAD_REQUEST,
                ..
            })
        ));
        let response = guarded(
            &fixture,
            call(&fixture, &fixture.headers(), "captions").await,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let catalog: serde_json::Value =
            serde_json::from_slice(&body(response).await).expect("catalog");
        assert_eq!(
            catalog,
            serde_json::json!({"version":1,"assets":[],"next_asset":null})
        );
        assert_eq!(
            counts(),
            before,
            "media grant cannot create a Source user, job or demand"
        );
        let mut missing = fixture.headers();
        missing.remove(axum::http::header::AUTHORIZATION);
        assert_eq!(
            call(&fixture, &missing, "captions").await.status(),
            StatusCode::UNAUTHORIZED
        );
        let response = call(&fixture, &fixture.headers(), "captions").await;
        fixture
            .writer()
            .execute(
                "UPDATE items SET library_id=?1 WHERE id=?2",
                rusqlite::params![fixture.private, fixture.item],
            )
            .expect("revoke item scope after read");
        assert_eq!(
            guarded(&fixture, response).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_ne!(
            call(&fixture, &fixture.headers(), "captions")
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(counts(), before);
    }

    /// The Source's active-area answer is the Local one for the same file:
    /// the same served bytes and generation, the same typed `404`s and the
    /// same `202` for a miss, under the grant witness, through the peer
    /// router and the receiver's asset client.
    #[tokio::test]
    async fn sharing_source_dv_active_area_matches_the_local_answer() {
        use plurx_core::scan::dv_active_area::{
            build, Frame, Level5, Picture, StoredKind, StoredOutcome, TimeBase,
        };
        // Store and job validation take positive file ids only.
        const FILE: i64 = 7;
        // Not a Dolby Vision source: the same typed 404 as Local.
        let plain = source_fixture_with(FILE, false).await;
        let local = super::dv_active_area::timeline_for_file(&plain.state, &plain.file().await)
            .await
            .expect_err("a source the pass never reads");
        assert_eq!(local.code(), Some("no_active_area"));
        let response = call(&plain, &plain.headers(), "dv/active-area.json").await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let refusal: serde_json::Value =
            serde_json::from_slice(&body(response).await).expect("typed body");
        assert_eq!(refusal["code"], "no_active_area");

        let fixture = source_fixture_with(FILE, true).await;
        let record = |stored: &StoredOutcome| {
            fixture
                .writer()
                .execute(
                    "INSERT OR REPLACE INTO dv_active_area VALUES(?1,15,1000,?2,?3,?4)",
                    rusqlite::params![
                        FILE,
                        plurx_core::scan::dv_levels::PARSER,
                        stored.outcome.as_str(),
                        stored.body
                    ],
                )
                .expect("active-area row");
        };
        // A miss asks for the levels job and waits, as Local does.
        let response = call(&fixture, &fixture.headers(), "dv/active-area.json").await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let jobs = || -> i64 {
            fixture
                .writer()
                .query_row(
                    "SELECT count(*) FROM background_jobs WHERE kind='dv_levels_scan'",
                    [],
                    |row| row.get(0),
                )
                .expect("levels jobs")
        };
        assert_eq!(jobs(), 1, "the miss enqueued the Source's levels job");
        let response = call(&fixture, &fixture.headers(), "dv/active-area.json").await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert_eq!(jobs(), 1, "asking again finds it");
        let pictures: Vec<Picture> = (0..4)
            .map(|index| Picture {
                pts: 120_000 + index * 3754,
                duration: 3754,
                level5: Level5::Area([0, 132, 0, 132]),
            })
            .collect();
        let stored = StoredOutcome::of(
            &build(
                Frame {
                    width: 1920,
                    height: 1080,
                },
                TimeBase {
                    num: 1,
                    den: 90_000,
                },
                1_400_000,
                &pictures,
            )
            .expect("timeline"),
        );
        record(&stored);
        let media = fixture.file().await;
        let local = super::dv_active_area::timeline_for_file(&fixture.state, &media)
            .await
            .expect("Local answer");
        let local_etag = local.headers()[axum::http::header::ETAG].clone();
        let local_bytes = body(local).await;
        let response = guarded(
            &fixture,
            call(&fixture, &fixture.headers(), "dv/active-area.json").await,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[axum::http::header::CONTENT_TYPE],
            "application/json"
        );
        assert_eq!(response.headers()[axum::http::header::ETAG], local_etag);
        assert_eq!(body(response).await, local_bytes);

        // The same bytes cross the peer router to the receiver's client.
        let app = super::super::sharing::peer_router(fixture.state.clone());
        let (client, server) = tokio::io::duplex(1024 * 1024);
        let server = tokio::spawn(async move {
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(
                    hyper_util::rt::TokioIo::new(server),
                    hyper_util::service::TowerToHyperService::new(app),
                )
                .await;
        });
        let mut peer = crate::sharing_client::PeerConnection::over_test_stream(client)
            .await
            .expect("fixture connection");
        let resource = SharingFileResource::parse("dv/active-area.json").expect("resource");
        let Ok(crate::sharing_client::PeerFileAsset::Ready { bytes, mime, .. }) = peer
            .file_asset(&fixture.secret, &fixture.target, &resource, None)
            .await
        else {
            panic!("the Source served its timeline")
        };
        assert_eq!(mime, "application/json");
        assert_eq!(bytes, local_bytes);
        for kind in [
            StoredKind::NoActiveArea,
            StoredKind::Unreadable,
            StoredKind::TooVariable,
            StoredKind::Refused,
        ] {
            record(&StoredOutcome {
                outcome: kind,
                body: None,
            });
            let local = super::dv_active_area::timeline_for_file(&fixture.state, &media)
                .await
                .expect_err("a negative outcome");
            assert_eq!(local.code(), Some(kind.as_str()));
            assert!(
                matches!(
                    peer.file_asset(&fixture.secret, &fixture.target, &resource, None).await,
                    Ok(crate::sharing_client::PeerFileAsset::NoActiveArea(seen)) if seen == kind
                ),
                "{kind:?}"
            );
        }
        drop(peer);
        server.abort();
        let _ = server.await;
    }
}
