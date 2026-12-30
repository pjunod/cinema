//! The Plex catalogue reader (Plex plan §3.2, §5, §6): answers the Shared
//! Libraries catalogue reads for a Plex import from its Plex Media Server.
//!
//! Everything around a read stays common in `SharingManager`: admission,
//! import load, `state == active`, assignment checks before and after, and
//! the reply dedup cache. This module only turns a read into PMS requests and
//! PMS answers into the existing catalogue types.
//!
//! Every read also re-checks the server's epoch (PF-23): each PMS answer
//! names its section's UUID, and a section whose UUID differs from the one
//! recorded for the server means the Plex database was rebuilt and its rating
//! keys now name other titles. The import is then disabled (its generations
//! fence every session, locator and cached reply) and the admin imports the
//! server again under its new epoch.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use plurx_core::plex_source::{observe_sections, EpochWrite, PlexImportRecord, PlexServerEpoch};
use plurx_core::secrets::PlexSecret;
use plurx_core::sharing::{ImportSummary, SourceId, StoredImport};
use plurx_core::sharing_catalogue::{
    CataloguePeerBatch, CataloguePeerBatchEntry, CataloguePeerPage, CatalogueSort, MetadataBatch,
    SourceCatalogueItem,
};
use plurx_core::sharing_catalogue_details::{SourceItemDetails, SourceScopeFile, SourceScopeItem};
use plurx_core::store::sharing_catalogue_source::SourceLibrary;
use plurx_plex::net::stored_candidates;
use plurx_plex::pms::{select_connection, ListQuery, ListSort, Metadata, MetadataPage, Section};
use plurx_plex::{ClientInfo, PlexToken, PmsClient, PmsError, ServerTarget};
use sha2::{Digest, Sha256};

use crate::sharing::series_titles::SeriesTitles;
use crate::sharing_client::{PeerError, SourceCredential, SourceFailure};
use crate::state::AppState;

use super::catalogue;

/// How long a chosen connection is reused before it is probed again.
const SELECTION_TTL: Duration = Duration::from_secs(300);
/// One PMS request; the catalogue read around it has its own deadline.
const PMS_TIMEOUT: Duration = Duration::from_secs(6);
/// Requests viewers' own tokens may send one Plex server per second, all
/// viewers together, with as many again in a burst (T4c, amendment 9).
/// Reads with the import's token keep the catalogue admission they had.
pub(crate) const VIEWER_READS_PER_SECOND: u32 = 20;
/// How long a viewer's read waits for the budget before it is refused busy.
const VIEWER_READ_WAIT: Duration = Duration::from_secs(1);
/// How long a viewer's own section list is reused for their library list.
const VIEWER_SECTIONS_TTL: Duration = Duration::from_secs(60);

/// One server's budget for viewer-token reads: a token bucket.
struct ViewerBudget {
    available: f64,
    at: Instant,
    /// Reads admitted so far (what tests count).
    admitted: u64,
}

/// The sections one viewer's own token lists on one import's server.
struct ViewerSections {
    /// The link and the import adjunct it was read under: a re-link or a
    /// refresh reads again.
    account_uuid: String,
    updated_at_ms: i64,
    until: Instant,
    keys: std::collections::BTreeSet<String>,
}

#[derive(Clone)]
struct Selected {
    target: ServerTarget,
    /// The adjunct's `updated_at_ms` the choice was made from: a refreshed
    /// connection list invalidates it.
    updated_at_ms: i64,
    until: Instant,
}

/// Per-process Plex transport state: this server's Plex client identity and
/// the connection last chosen for each import. Nothing here is authority.
#[derive(Default)]
pub(crate) struct PlexConnections {
    info: tokio::sync::OnceCell<ClientInfo>,
    selected: std::sync::Mutex<HashMap<uuid::Uuid, Selected>>,
    /// Imports whose own token the server rejected (a PMS 401) on this
    /// node, with the adjunct's `updated_at_ms` it was rejected under. A
    /// refresh writes a new token and a new `updated_at_ms`, which retires
    /// the mark without touching it; a later accepted read clears it.
    rejected: std::sync::Mutex<HashMap<uuid::Uuid, i64>>,
    /// Viewer-token request budgets, by Plex server (client identifier).
    viewer_budget: std::sync::Mutex<HashMap<String, ViewerBudget>>,
    /// Viewers' own section lists, by user and import.
    viewer_sections: std::sync::Mutex<HashMap<(i64, uuid::Uuid), ViewerSections>>,
}

impl PlexConnections {
    pub(crate) async fn client_info(&self, state: &AppState) -> Result<ClientInfo, PeerError> {
        self.info
            .get_or_try_init(|| async {
                let instance = state
                    .store
                    .instance_id()
                    .await
                    .map_err(|_| PeerError::Unavailable)?;
                Ok(ClientInfo {
                    client_identifier: crate::plex_account::client_identifier(&instance),
                    product: "Cinema".into(),
                    version: env!("CARGO_PKG_VERSION").into(),
                    platform: std::env::consts::OS.into(),
                    device_name: "Cinema".into(),
                })
            })
            .await
            .cloned()
    }

    fn cached(&self, record: &PlexImportRecord) -> Option<ServerTarget> {
        let selected = self.selected.lock().expect("plex connections");
        selected
            .get(&record.import_id)
            .filter(|s| s.updated_at_ms == record.updated_at_ms && s.until > Instant::now())
            .map(|s| s.target.clone())
    }

    fn remember(&self, record: &PlexImportRecord, target: ServerTarget) {
        let mut selected = self.selected.lock().expect("plex connections");
        selected.retain(|_, s| s.until > Instant::now());
        selected.insert(
            record.import_id,
            Selected {
                target,
                updated_at_ms: record.updated_at_ms,
                until: Instant::now() + SELECTION_TTL,
            },
        );
    }

    /// The server rejected `import`'s own token, as stored at `updated_at_ms`.
    pub(crate) fn mark_token_rejected(&self, import: uuid::Uuid, updated_at_ms: i64) {
        self.rejected
            .lock()
            .expect("plex rejected tokens")
            .insert(import, updated_at_ms);
    }

    /// The server accepted `import`'s own token again (a sections read or
    /// a Start's decision).
    pub(crate) fn clear_token_rejected(&self, import: uuid::Uuid) {
        let mut rejected = self.rejected.lock().expect("plex rejected tokens");
        if !rejected.is_empty() {
            rejected.remove(&import);
        }
    }

    /// Whether this node saw the server reject `import`'s token as it is
    /// stored now (`updated_at_ms`): what an administrator is shown so they
    /// know to refresh. Node-local, like every transport observation.
    pub(crate) fn token_rejected(&self, import: uuid::Uuid, updated_at_ms: i64) -> bool {
        self.rejected
            .lock()
            .expect("plex rejected tokens")
            .get(&import)
            .is_some_and(|at| *at == updated_at_ms)
    }

    /// Take one read from `server`'s viewer-token budget without waiting;
    /// `false` when it is spent. Tests use it to spend the budget.
    #[cfg(test)]
    pub(crate) fn charge_viewer(&self, server: &str) -> bool {
        let admitted = self.try_charge_viewer(server).is_ok();
        super::metrics::viewer_read(admitted);
        admitted
    }

    /// Set what `server`'s viewer budget holds now, for tests: a large
    /// negative value keeps it spent for that many reads' refill, however
    /// loaded the machine is; `None` refills it.
    #[cfg(test)]
    pub(crate) fn set_viewer_budget(&self, server: &str, available: Option<f64>) {
        let rate = f64::from(VIEWER_READS_PER_SECOND);
        let mut budgets = self.viewer_budget.lock().expect("plex viewer budget");
        let budget = budgets.entry(server.to_owned()).or_insert(ViewerBudget {
            available: rate,
            at: Instant::now(),
            admitted: 0,
        });
        budget.available = available.unwrap_or(rate);
        budget.at = Instant::now();
    }

    /// Take one read from `server`'s viewer-token budget, waiting up to
    /// [`VIEWER_READ_WAIT`] for it to refill before refusing: a burst of
    /// posters is spread out rather than answered busy. One catalogue read a
    /// viewer's own token makes (a page, an image, an item, a library list) is
    /// one charge, however many requests it sends the server, whichever
    /// viewer and import it reads for.
    pub(crate) async fn admit_viewer(&self, server: &str) -> bool {
        let deadline = Instant::now() + VIEWER_READ_WAIT;
        loop {
            let wait = match self.try_charge_viewer(server) {
                Ok(()) => {
                    super::metrics::viewer_read(true);
                    return true;
                }
                Err(wait) => wait,
            };
            if Instant::now() + wait > deadline {
                super::metrics::viewer_read(false);
                return false;
            }
            tokio::time::sleep(wait).await;
        }
    }

    /// One charge, or how long until the budget holds one.
    fn try_charge_viewer(&self, server: &str) -> Result<(), Duration> {
        let rate = f64::from(VIEWER_READS_PER_SECOND);
        let now = Instant::now();
        let mut budgets = self.viewer_budget.lock().expect("plex viewer budget");
        if budgets.len() > 256 {
            // A server unused for a while is back at a full budget anyway.
            budgets.retain(|_, b| now.saturating_duration_since(b.at) < Duration::from_secs(5));
        }
        let budget = budgets.entry(server.to_owned()).or_insert(ViewerBudget {
            available: rate,
            at: now,
            admitted: 0,
        });
        budget.available = (budget.available
            + now.saturating_duration_since(budget.at).as_secs_f64() * rate)
            .min(rate);
        budget.at = now;
        if budget.available >= 1.0 {
            budget.available -= 1.0;
            budget.admitted += 1;
            Ok(())
        } else {
            Err(Duration::from_secs_f64((1.0 - budget.available) / rate)
                .max(Duration::from_millis(5)))
        }
    }

    /// How many viewer reads `server`'s budget admitted so far.
    #[cfg(test)]
    pub(crate) fn viewer_reads_admitted(&self, server: &str) -> u64 {
        self.viewer_budget
            .lock()
            .expect("plex viewer budget")
            .get(server)
            .map_or(0, |b| b.admitted)
    }

    /// Forget a viewer's own section lists when the server rejected their
    /// token. Unlinking or relinking changes the account a cached list was
    /// made for, so it is never reused after that; it expires instead.
    pub(crate) fn forget_viewer(&self, user: i64) {
        self.viewer_sections
            .lock()
            .expect("plex viewer sections")
            .retain(|(u, _), _| *u != user);
    }

    /// Forget a connection that failed, or one an import's refresh replaced,
    /// so the next read probes again.
    pub(crate) fn forget_selection(&self, import: uuid::Uuid) {
        self.selected
            .lock()
            .expect("plex connections")
            .remove(&import);
    }

    /// Use `target` for `import` without probing again: the import route
    /// just proved it answers as the server. `updated_at_ms` is the
    /// adjunct's, so a later refresh invalidates it. Tests also use it to
    /// point an import at a fake server on plain HTTP loopback, which no
    /// stored connection may name.
    pub(crate) fn pin_selection(
        &self,
        import: uuid::Uuid,
        target: ServerTarget,
        updated_at_ms: i64,
    ) {
        self.selected.lock().expect("plex connections").insert(
            import,
            Selected {
                target,
                updated_at_ms,
                until: Instant::now() + SELECTION_TTL,
            },
        );
    }
}

/// A PMS failure as the catalogue paths report it, read with `credential`.
/// The Plex reason stays in the log; the answer carries only the neutral
/// [`SourceFailure`]. Tokens never reach logs.
pub(crate) fn peer(import: uuid::Uuid, error: PmsError, credential: SourceCredential) -> PeerError {
    let reason = match &error {
        PmsError::Unauthorized => "plex_token_rejected",
        PmsError::Forbidden => "plex_access_refused",
        PmsError::WrongServer | PmsError::Transport(_) => "plex_server_unreachable",
        PmsError::Status(429 | 503) => "plex_busy",
        PmsError::NotFound | PmsError::Status(_) => "plex_status",
        PmsError::Protocol(_) => "plex_protocol",
    };
    tracing::warn!(target: "plurx::sharing", %import, reason, ?credential, %error, "Plex catalogue read failed");
    let failed = |reason| PeerError::DirectSourceFailed { reason, credential };
    match error {
        PmsError::Status(429 | 503) => PeerError::Busy {
            retry_after_secs: 2,
        },
        PmsError::Unauthorized => failed(SourceFailure::CredentialsRejected),
        PmsError::Forbidden => failed(SourceFailure::AccessRefused),
        PmsError::WrongServer | PmsError::Transport(_) => failed(SourceFailure::Unreachable),
        PmsError::Protocol(_) => failed(SourceFailure::Protocol),
        // A missing item is answered by the catalogue's own absence rules;
        // any other status is the server failing, reason unknown.
        PmsError::NotFound | PmsError::Status(_) => PeerError::Unavailable,
    }
}

/// A page cursor this server issues for a Plex list. It carries no
/// authority: library, parent and query are request fields checked against
/// the viewer's assignment on every read. It binds the query (a cursor from
/// another list is refused) and the section's `updatedAt`, so a library that
/// changed mid-scroll answers `sharing_cursor_expired` rather than skipping
/// or repeating titles.
fn cursor(query: &[u8; 8], offset: i64, stamp: i64) -> String {
    format!("plex1.{}.{offset}.{stamp}", hex::encode(query))
}
fn parse_cursor(value: &str, query: &[u8; 8], stamp: i64) -> Result<i64, PeerError> {
    let mut parts = value.split('.');
    let (Some("plex1"), Some(q), Some(offset), Some(at), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(PeerError::InvalidResponse);
    };
    let offset: i64 = offset.parse().map_err(|_| PeerError::InvalidResponse)?;
    if q != hex::encode(query) || at.parse::<i64>().ok() != Some(stamp) {
        return Err(PeerError::Rejected(axum::http::StatusCode::GONE));
    }
    if !(0..=10_000_000).contains(&offset) {
        return Err(PeerError::InvalidResponse);
    }
    Ok(offset)
}

/// One list page, as `CatalogueRead::Page` asks for it.
pub(crate) struct PageRequest<'r> {
    pub library: &'r SourceId,
    pub parent: Option<&'r SourceId>,
    pub q: &'r str,
    pub cursor: Option<&'r str>,
    pub limit: usize,
    pub sort: CatalogueSort,
}

/// What changes when a section's titles do: Plex's content-change counter,
/// last scan and settings time, hashed into one positive stamp. A section
/// with none of them has stamp 0, and its cursors never expire.
fn content_stamp(section: &Section) -> i64 {
    let digest = Sha256::new()
        .chain_update(b"plurx.plex.section-stamp.v1")
        .chain_update(section.content_changed_at.unwrap_or(-1).to_be_bytes())
        .chain_update(section.scanned_at.unwrap_or(-1).to_be_bytes())
        .chain_update(section.updated_at.unwrap_or(-1).to_be_bytes())
        .finalize();
    i64::from_be_bytes(digest[..8].try_into().expect("eight bytes")) & i64::MAX
}

/// The part a Start plays, as the server lists it now.
#[derive(Debug, Clone)]
pub(crate) struct PlayablePart {
    pub(crate) rating_key: String,
    pub(crate) media_index: u32,
    pub(crate) part_index: u32,
    pub(crate) part_key: String,
    pub(crate) source_height: Option<i64>,
    /// The source's own width, which a direct ask names (playback §5.3).
    pub(crate) source_width: Option<i64>,
    pub(crate) video_codec: Option<String>,
    /// Catalogue audio track index → Plex stream id.
    pub(crate) audio: BTreeMap<i64, i64>,
    /// Catalogue subtitle track index → Plex stream id.
    pub(crate) subtitles: BTreeMap<i64, i64>,
    /// What a direct play is checked against (playback §5.3, T3b-3a): the
    /// Media and Part ids Plex's decision must name, the catalogue's
    /// `Media.container` (the part key's extension must agree), its size and
    /// duration, the video's profile and dynamic range, and the default
    /// audio track (its catalogue index and Plex's codec name), which a
    /// direct play always plays.
    pub(crate) media_id: i64,
    pub(crate) part_id: i64,
    pub(crate) container: Option<String>,
    pub(crate) size: Option<i64>,
    pub(crate) duration_ms: Option<i64>,
    pub(crate) video_profile: Option<String>,
    pub(crate) sdr: bool,
    pub(crate) default_audio: Option<(i64, String)>,
    /// Facts reported by Plex for the selected default audio track.
    pub(crate) default_audio_channels: Option<i64>,
    pub(crate) default_audio_layout: Option<String>,
    pub(crate) default_audio_profile: Option<String>,
    pub(crate) default_audio_sample_rate: Option<i64>,
    /// Media bitrate in kb/s, as reported by Plex.
    pub(crate) bitrate_kbps: Option<i64>,
    /// How often the reading account (the import's) finished the item,
    /// absent = 0: an Importer playback's baseline (T6 consult A).
    pub(crate) view_count: i64,
}

fn default_audio_stream(streams: &[plurx_plex::pms::Stream]) -> Option<&plurx_plex::pms::Stream> {
    let mut embedded = streams
        .iter()
        .filter(|stream| stream.stream_type == 2 && stream.key.is_none());
    embedded
        .clone()
        .find(|stream| stream.default == Some(true))
        .or_else(|| embedded.next())
}

/// Whether a part's video is known SDR, so a client's SDR-only caps cover
/// it for direct play: a video stream with no HDR or Dolby Vision transfer,
/// and, when Plex names no transfer, neither BT.2020 primaries nor more
/// than 8 bits (an HDR file Plex has not fully analysed).
pub(crate) fn plays_as_sdr(video: Option<&plurx_plex::pms::Stream>) -> bool {
    video.is_some_and(|v| {
        catalogue::dynamic_range(Some(v)).0.is_none()
            && (v.color_trc.is_some()
                || (v.color_primaries.as_deref() != Some("bt2020")
                    && v.bit_depth.is_none_or(|depth| depth <= 8)))
    })
}

/// Reads one Plex import's server: catalogue reads with the import's own
/// token, or with a viewer's own ([`PlexReader::with_viewer_token`]); playback and
/// the scope proof always with the import's.
pub(crate) struct PlexReader<'a> {
    connections: &'a PlexConnections,
    client: PmsClient,
    /// The connection this reader dialled, and the identity it dialled as:
    /// playback opens its own client on the same verified selection.
    target: ServerTarget,
    info: ClientInfo,
    token: PlexToken,
    /// The token catalogue reads use, and whose it is: the import's, or a
    /// viewer's own on a shared server (T4c).
    read_token: PlexToken,
    credential: SourceCredential,
    record: PlexImportRecord,
    summary: ImportSummary,
    /// This receiver's locator key, which signs the Plex art resources
    /// (plan §6.3). Absent until sharing purpose keys are installed; items
    /// then list no art.
    art_key: Option<plurx_core::sharing_file_locators::FileLocatorKey>,
}

impl<'a> PlexReader<'a> {
    /// Open a reader for `import`: its adjunct, its token, and a connection
    /// that answers as the named server.
    pub(crate) async fn open(
        connections: &'a PlexConnections,
        key: &plurx_core::secrets::CredentialKey,
        state: &AppState,
        import: &StoredImport,
    ) -> Result<Self, PeerError> {
        let id = import.summary.id;
        let record = tokio::time::timeout(Duration::from_secs(1), state.store.plex_import(id))
            .await
            .map_err(|_| PeerError::Unavailable)?
            .map_err(|_| PeerError::Unavailable)?
            .ok_or(PeerError::ProtocolUnsupported)?;
        let token = key
            .open_plex(
                PlexSecret::ServerToken {
                    import: id,
                    client_identifier: &record.client_identifier,
                },
                &record.token,
            )
            .map_err(|_| PeerError::Unavailable)?;
        let token = PlexToken::new(token.expose()).ok_or(PeerError::Unavailable)?;
        let info = connections.client_info(state).await?;
        let target = match connections.cached(&record) {
            Some(target) => target,
            None => {
                let targets = stored_candidates(&record.connections_json)
                    .iter()
                    .map(ServerTarget::from)
                    .collect();
                let target = select_connection(&info, targets, &record.client_identifier)
                    .await
                    .map_err(|error| peer(id, error, SourceCredential::Import))?;
                connections.remember(&record, target.clone());
                target
            }
        };
        let client = PmsClient::new(&info, &target, PMS_TIMEOUT)
            .map_err(|error| peer(id, error, SourceCredential::Import))?;
        let art_key = Self::art_key(key, state).await;
        Ok(Self {
            connections,
            client,
            target,
            info,
            read_token: token.clone(),
            credential: SourceCredential::Import,
            token,
            record,
            summary: import.summary.clone(),
            art_key,
        })
    }

    /// This reader's catalogue reads use a viewer's own server token: Plex's
    /// own share filters then decide what that viewer sees. A rejection is
    /// reported as the viewer's credential, never the import's, and every
    /// request is charged to the server's viewer budget.
    pub(crate) fn with_viewer_token(mut self, token: PlexToken) -> Self {
        self.read_token = token;
        self.credential = SourceCredential::Viewer;
        self
    }

    /// Before each catalogue read with the read token (once per read, not
    /// per request): a viewer's own is charged to the server's budget,
    /// waiting briefly for it, and refused as busy once it stays spent.
    async fn admit(&self) -> Result<(), PeerError> {
        if self.credential == SourceCredential::Viewer
            && !self
                .connections
                .admit_viewer(&self.record.client_identifier)
                .await
        {
            return Err(PeerError::Busy {
                retry_after_secs: 1,
            });
        }
        Ok(())
    }

    async fn art_key(
        key: &plurx_core::secrets::CredentialKey,
        state: &AppState,
    ) -> Option<plurx_core::sharing_file_locators::FileLocatorKey> {
        let identity = state
            .store
            .sharing_identity(crate::state::clock_ms())
            .await
            .ok()?;
        let envelope = state
            .store
            .receiver_file_locator_key(identity.server_id, identity.catalogue_epoch)
            .await
            .ok()??;
        plurx_core::sharing_file_locators::FileLocatorKey::open(key, &identity, &envelope).ok()
    }

    /// The catalogue item for `m`, with the art resources this receiver
    /// issues for it: poster variants from `thumb`, backdrops from `art`.
    fn listed(&self, m: &Metadata, library: &SourceId) -> Option<SourceCatalogueItem> {
        use plurx_core::sharing_artwork::{
            artwork_expiry, ArtKind, ArtVariant, SourceArtReference, SourceArtwork,
        };
        let mut item = catalogue::item(m, library)?;
        let (Some(key), Some(grant)) = (&self.art_key, self.summary.remote_grant_id) else {
            return Some(item);
        };
        let now = crate::state::clock_ms();
        let Ok(expires_at_ms) = artwork_expiry(now) else {
            return Some(item);
        };
        let wanted = [
            (m.thumb.is_some(), ArtKind::Poster, ArtVariant::W300),
            (m.thumb.is_some(), ArtKind::Poster, ArtVariant::W500),
            (m.thumb.is_some(), ArtKind::Poster, ArtVariant::W780),
            (m.thumb.is_some(), ArtKind::Poster, ArtVariant::Original),
            (m.art.is_some(), ArtKind::Backdrop, ArtVariant::W780),
            (m.art.is_some(), ArtKind::Backdrop, ArtVariant::Original),
        ];
        for (present, kind, variant) in wanted {
            if !present {
                continue;
            }
            let reference = SourceArtReference {
                server_id: self.summary.source_server_id,
                catalogue_epoch: self.summary.catalogue_epoch,
                grant_id: grant,
                library_id: item.library_id.clone(),
                item_id: item.item_id.clone(),
                kind,
                variant,
                expires_at_ms,
            };
            if let Ok(resource) = key.issue_plex_art(&reference, now) {
                item.art.push(SourceArtwork {
                    kind,
                    variant,
                    resource,
                });
            }
        }
        Some(item)
    }

    /// One image for an art resource this receiver issued (plan §6.3). The
    /// item is read again, so the image is the current one and the item must
    /// still be in the library the resource names.
    pub(crate) async fn artwork(
        &self,
        state: &AppState,
        resource: &plurx_core::sharing_artwork::SourceArtResource,
    ) -> Result<crate::sharing_client::PeerArtwork, PeerError> {
        use plurx_core::sharing_artwork::{ArtKind, ArtVariant, MAX_ART_BYTES};
        let key = self.art_key.as_ref().ok_or(PeerError::Unavailable)?;
        let reference = key
            .verify_plex_art(
                resource,
                self.summary.source_server_id,
                self.summary.catalogue_epoch,
                self.summary.remote_grant_id.ok_or(PeerError::Unavailable)?,
                crate::state::clock_ms(),
            )
            .map_err(|_| PeerError::Authentication)?;
        self.admit().await?;
        let page = self
            .client
            .item(&self.read_token, reference.item_id.as_str())
            .await
            .map_err(|e| self.fail(e))?
            .ok_or(PeerError::Rejected(axum::http::StatusCode::NOT_FOUND))?;
        self.check_section(state, &page).await?;
        let m = page
            .items
            .first()
            .filter(|m| m.rating_key == reference.item_id.as_str())
            .ok_or(PeerError::InvalidResponse)?;
        if Self::library_of(m, &page).as_ref() != Some(&reference.library_id) {
            return Err(PeerError::Authentication);
        }
        let (plex_kind, path) = match reference.kind {
            ArtKind::Poster => ("thumb", m.thumb.as_deref()),
            ArtKind::Backdrop => ("art", m.art.as_deref()),
        };
        // Only `/library/metadata/{ratingKey}/{thumb|art}/{stamp}` of this
        // item is served, never an agent URL or another item's image.
        let prefix = format!("/library/metadata/{}/{plex_kind}/", m.rating_key);
        let stamp = path
            .and_then(|p| p.strip_prefix(prefix.as_str()))
            .and_then(|stamp| stamp.parse::<i64>().ok())
            .ok_or(PeerError::Rejected(axum::http::StatusCode::NOT_FOUND))?;
        let (width, height) = match (reference.kind, reference.variant) {
            (ArtKind::Poster, ArtVariant::W300) => (300, 450),
            (ArtKind::Poster, ArtVariant::W500) => (500, 750),
            (ArtKind::Poster, ArtVariant::W780) => (780, 1170),
            (ArtKind::Poster, ArtVariant::Original) => (1000, 1500),
            (ArtKind::Backdrop, ArtVariant::W300) => (300, 169),
            (ArtKind::Backdrop, ArtVariant::W500) => (500, 281),
            (ArtKind::Backdrop, ArtVariant::W780) => (780, 439),
            (ArtKind::Backdrop, ArtVariant::Original) => (1920, 1080),
        };
        let (bytes, content_type) = self
            .client
            .artwork(
                &self.read_token,
                &m.rating_key,
                plex_kind,
                stamp,
                width,
                height,
            )
            .await
            .map_err(|e| self.fail(e))?;
        let mime = match content_type
            .as_deref()
            .and_then(|t| t.split(';').next())
            .map(str::trim)
        {
            Some("image/jpeg") => "image/jpeg",
            Some("image/png") => "image/png",
            Some("image/webp") => "image/webp",
            _ => return Err(PeerError::InvalidResponse),
        };
        if bytes.is_empty() || bytes.len() > MAX_ART_BYTES {
            return Err(PeerError::InvalidResponse);
        }
        Ok(crate::sharing_client::PeerArtwork {
            digest: Sha256::digest(&bytes).into(),
            bytes: bytes.into(),
            mime,
            poster_revision: None,
        })
    }

    /// A failed catalogue read with the read token.
    fn fail(&self, error: PmsError) -> PeerError {
        self.fail_as(error, self.credential)
    }

    /// A failed read with the import's own token (playback and scope).
    fn fail_import(&self, error: PmsError) -> PeerError {
        self.fail_as(error, SourceCredential::Import)
    }

    fn fail_as(&self, error: PmsError, credential: SourceCredential) -> PeerError {
        if matches!(error, PmsError::Transport(_) | PmsError::WrongServer) {
            self.connections.forget_selection(self.record.import_id);
        }
        // Only the import's own token rejected is marked for its
        // administrator; a viewer's is theirs (the caller forgets it).
        if matches!(error, PmsError::Unauthorized) && credential == SourceCredential::Import {
            self.connections
                .mark_token_rejected(self.record.import_id, self.record.updated_at_ms);
        }
        peer(self.record.import_id, error, credential)
    }

    /// The import's server rotated (PF-23): disable the import, which bumps
    /// its generations, and refuse.
    async fn rotated(&self, state: &AppState) -> PeerError {
        tracing::warn!(target: "plurx::sharing", import = %self.summary.id,
            reason = "plex_server_rotated", "Plex server database changed; import disabled");
        if let Err(error) = state
            .store
            .disable_share_import(self.summary.id, crate::state::clock_ms())
            .await
        {
            tracing::warn!(target: "plurx::sharing", import = %self.summary.id, %error,
                "could not disable the rotated Plex import; the next read retries");
        }
        PeerError::Unavailable
    }

    pub(crate) async fn plex_members(
        state: &AppState,
    ) -> Result<Option<plurx_core::plex_source::PlexSourceMembers>, PeerError> {
        if !state.cluster.sharing().is_clustered() {
            return Ok(None);
        }
        state
            .cluster
            .plex_members()
            .observe()
            .await
            .map_err(|_| PeerError::Unavailable)?
            .ok_or(PeerError::Unavailable)
            .map(Some)
    }

    /// The server's sections, folded into its epoch record. Refuses (and
    /// disables the import) when the server's epoch is no longer the one the
    /// import was made under.
    ///
    /// Not charged to a viewer's budget itself: it is part of the read that
    /// asks for it, which was.
    async fn sections(&self, state: &AppState) -> Result<Vec<Section>, PeerError> {
        let sections = self
            .client
            .sections(&self.read_token)
            .await
            .map_err(|e| self.fail(e))?;
        if self.credential == SourceCredential::Import {
            self.connections.clear_token_rejected(self.record.import_id);
        }
        let observed: BTreeMap<String, String> = sections
            .iter()
            .filter_map(|s| Some((s.key.clone(), s.uuid.clone()?)))
            .collect();
        let client = &self.record.client_identifier;
        let previous = state
            .store
            .plex_server_epoch(client)
            .await
            .map_err(|_| PeerError::Unavailable)?;
        let observation = match &previous {
            // The record is written when the server is imported; one that is
            // missing is recreated under the import's own epoch.
            None => plurx_core::plex_source::EpochObservation {
                next: PlexServerEpoch {
                    epoch: self.summary.catalogue_epoch,
                    sections: observe_sections(None, &observed).next.sections,
                },
                rotated: false,
                changed: true,
            },
            Some(previous) => observe_sections(Some(previous), &observed),
        };
        if observation.rotated || observation.next.epoch != self.summary.catalogue_epoch {
            if observation.rotated {
                let members = Self::plex_members(state).await?;
                if let Err(error) = state
                    .store
                    .record_plex_server_epoch(
                        client,
                        previous.as_ref(),
                        &observation.next,
                        crate::state::clock_ms(),
                        members.as_ref(),
                    )
                    .await
                {
                    tracing::warn!(target: "plurx::sharing", import = %self.summary.id, %error,
                        "could not record the rotated Plex server epoch");
                }
            }
            return Err(self.rotated(state).await);
        }
        if observation.changed {
            let members = Self::plex_members(state).await?;
            match state
                .store
                .record_plex_server_epoch(
                    client,
                    previous.as_ref(),
                    &observation.next,
                    crate::state::clock_ms(),
                    members.as_ref(),
                )
                .await
                .map_err(|_| PeerError::Unavailable)?
            {
                EpochWrite::Written => {}
                // Another node recorded first; the next read folds again.
                EpochWrite::Conflict => {}
                EpochWrite::Unsupported => return Err(PeerError::Unavailable),
            }
        }
        Ok(sections)
    }

    /// A PMS answer's section is still the one recorded for this epoch.
    async fn check_section(&self, state: &AppState, page: &MetadataPage) -> Result<(), PeerError> {
        // An answer that does not name its section cannot be checked against
        // the epoch: fold the sections in, which still refuses a rotation.
        let (Some(section), Some(uuid)) = (page.section_id, page.section_uuid.as_deref()) else {
            return self.sections(state).await.map(|_| ());
        };
        let recorded = state
            .store
            .plex_server_epoch(&self.record.client_identifier)
            .await
            .map_err(|_| PeerError::Unavailable)?;
        match recorded
            .as_ref()
            .filter(|r| r.epoch == self.summary.catalogue_epoch)
            .map(|r| r.sections.get(&section.to_string()))
        {
            Some(Some(seen)) if seen == uuid => Ok(()),
            // Fold the sections in first, so the rotation is recorded; fail
            // closed even if the section list disagrees with the item.
            Some(Some(_)) => {
                self.sections(state).await?;
                Err(self.rotated(state).await)
            }
            // A section not seen yet: fold the sections in, which rotates or
            // records it.
            Some(None) | None => self.sections(state).await.map(|_| ()),
        }
    }

    pub(crate) async fn libraries(
        &self,
        state: &AppState,
    ) -> Result<Vec<SourceLibrary>, PeerError> {
        self.admit().await?;
        Ok(self
            .sections(state)
            .await?
            .iter()
            .filter_map(catalogue::library)
            .collect())
    }

    /// The section keys a viewer's own token lists (a reader made
    /// [`PlexReader::with_viewer_token`]), reused for 60 s per viewer and import
    /// while the link and the import stay the same: what their library
    /// list is intersected with (PF-21).
    pub(crate) async fn viewer_section_keys(
        &self,
        state: &AppState,
        user: i64,
        account_uuid: &str,
    ) -> Result<std::collections::BTreeSet<String>, PeerError> {
        let key = (user, self.record.import_id);
        let now = Instant::now();
        if let Some(cached) = self
            .connections
            .viewer_sections
            .lock()
            .expect("plex viewer sections")
            .get(&key)
            .filter(|c| {
                c.account_uuid == account_uuid
                    && c.updated_at_ms == self.record.updated_at_ms
                    && c.until > now
            })
        {
            return Ok(cached.keys.clone());
        }
        let keys: std::collections::BTreeSet<String> = self
            .libraries(state)
            .await?
            .into_iter()
            .map(|l| l.library_id.as_str().to_owned())
            .collect();
        let mut cache = self
            .connections
            .viewer_sections
            .lock()
            .expect("plex viewer sections");
        cache.retain(|_, c| c.until > now);
        cache.insert(
            key,
            ViewerSections {
                account_uuid: account_uuid.to_owned(),
                updated_at_ms: self.record.updated_at_ms,
                until: now + VIEWER_SECTIONS_TTL,
                keys: keys.clone(),
            },
        );
        Ok(keys)
    }

    pub(crate) async fn page(
        &self,
        state: &AppState,
        request: PageRequest<'_>,
    ) -> Result<(CataloguePeerPage, SeriesTitles), PeerError> {
        let PageRequest {
            library,
            parent,
            q,
            cursor: cursor_in,
            limit,
            sort,
        } = request;
        self.admit().await?;
        let sections = self.sections(state).await?;
        let section = sections
            .iter()
            .find(|s| s.key == library.as_str())
            .ok_or(PeerError::Rejected(axum::http::StatusCode::NOT_FOUND))?;
        let plex_type = match section.kind.as_str() {
            "movie" => 1,
            "show" => 2,
            _ => return Err(PeerError::Rejected(axum::http::StatusCode::NOT_FOUND)),
        };
        let (plex_sort, honoured) = match sort {
            CatalogueSort::Title => (ListSort::Title, true),
            CatalogueSort::Added => (ListSort::AddedDesc, true),
            CatalogueSort::Year => (ListSort::YearDesc, true),
            CatalogueSort::Resolution => (ListSort::Title, false),
        };
        let query: [u8; 8] = Sha256::new()
            .chain_update(library.as_str())
            .chain_update([0])
            .chain_update(parent.map(SourceId::as_str).unwrap_or(""))
            .chain_update([0])
            .chain_update(q)
            .chain_update([0])
            .chain_update(match plex_sort {
                ListSort::Title => "title",
                ListSort::AddedDesc => "added",
                ListSort::YearDesc => "year",
            })
            .finalize()[..8]
            .try_into()
            .expect("eight bytes");
        let stamp = content_stamp(section);
        let start = cursor_in
            .map(|c| parse_cursor(c, &query, stamp))
            .transpose()?
            .unwrap_or(0);
        let size = i64::try_from(limit).map_err(|_| PeerError::InvalidResponse)?;
        let page = match parent {
            None => self
                .client
                .section_items(
                    &self.read_token,
                    &ListQuery {
                        section: &section.key,
                        plex_type,
                        sort: plex_sort,
                        title: (!q.is_empty()).then_some(q),
                        start,
                        size,
                    },
                )
                .await
                .map_err(|e| self.fail(e))?,
            Some(parent) => match self
                .client
                .children(&self.read_token, parent.as_str(), start, size)
                .await
            {
                Ok(page) => page,
                // A parent this token cannot see (Plex answers 404) is
                // absent, as the item read answers it, never an outage.
                Err(PmsError::NotFound) => {
                    return Err(PeerError::Rejected(axum::http::StatusCode::NOT_FOUND))
                }
                Err(e) => return Err(self.fail(e)),
            },
        };
        if page.section_id.map(|s| s.to_string()).as_deref() != Some(library.as_str()) {
            return Err(PeerError::Authentication);
        }
        self.check_section(state, &page).await?;
        let returned = i64::try_from(page.items.len()).unwrap_or(i64::MAX);
        let next = start.saturating_add(returned);
        let more = returned > 0
            && page
                .total_size
                .map_or(returned >= size, |total| next < total);
        let titles = catalogue::series_titles(page.items.iter().map(|m| (m, library)));
        let listing = CataloguePeerPage {
            items: page
                .items
                .iter()
                .filter_map(|m| self.listed(m, library))
                .collect(),
            next_cursor: more.then(|| cursor(&query, next, stamp)),
            catalogue_revision: stamp,
            scope_generation: 0,
            catalogue_generation: stamp,
            total: (parent.is_none() && cursor_in.is_none() && honoured)
                .then_some(page.total_size)
                .flatten(),
        };
        Ok((listing, titles))
    }

    fn library_of(m: &Metadata, page: &MetadataPage) -> Option<SourceId> {
        SourceId::parse(&m.library_section_id.or(page.section_id)?.to_string()).ok()
    }

    pub(crate) async fn item(
        &self,
        state: &AppState,
        item: &SourceId,
    ) -> Result<(SourceItemDetails, SeriesTitles), PeerError> {
        self.admit().await?;
        let page = self
            .client
            .item(&self.read_token, item.as_str())
            .await
            .map_err(|e| self.fail(e))?
            .ok_or(PeerError::Rejected(axum::http::StatusCode::NOT_FOUND))?;
        self.check_section(state, &page).await?;
        let m = page
            .items
            .first()
            .filter(|m| m.rating_key == item.as_str())
            .ok_or(PeerError::InvalidResponse)?;
        let library = Self::library_of(m, &page).ok_or(PeerError::InvalidResponse)?;
        let mut details = catalogue::details(m, &library)
            .ok_or(PeerError::Rejected(axum::http::StatusCode::NOT_FOUND))?;
        if let Some(listed) = self.listed(m, &library) {
            details.item.art = listed.art;
        }
        let titles = catalogue::series_titles(std::iter::once((m, &library)));
        Ok((details, titles))
    }

    /// The part a Start names (playback §4): the item is read again, it must
    /// still be in the library the reference names, and the part's revision
    /// must still be the one the locator was issued for. A changed file is
    /// refused as the Cinema path refuses a revision mismatch: unavailable.
    pub(crate) async fn playable_part(
        &self,
        state: &AppState,
        reference: &plurx_core::sharing_catalogue::SharedReference,
        file_id: &SourceId,
        revision: &plurx_core::sharing_catalogue_details::FileRevision,
    ) -> Result<PlayablePart, PeerError> {
        let page = self.item_page(state, reference).await?;
        Self::part_of(&page, reference, file_id, revision)
    }

    /// The part a decision describes, checked exactly as a Start checks it,
    /// with the catalogue's facts for that file from the same read.
    pub(crate) async fn playable_file(
        &self,
        state: &AppState,
        reference: &plurx_core::sharing_catalogue::SharedReference,
        file_id: &SourceId,
        revision: &plurx_core::sharing_catalogue_details::FileRevision,
    ) -> Result<
        (
            PlayablePart,
            plurx_core::sharing_catalogue_details::SourcePlayableFile,
        ),
        PeerError,
    > {
        let page = self.item_page(state, reference).await?;
        let part = Self::part_of(&page, reference, file_id, revision)?;
        let file = page
            .items
            .first()
            .and_then(|m| catalogue::details(m, &reference.library_id))
            .and_then(|details| details.files.into_iter().find(|f| &f.file_id == file_id))
            .filter(|f| &f.revision == revision)
            .ok_or(PeerError::Unavailable)?;
        Ok((part, file))
    }

    /// The item a reference names, read again, in the library it names.
    async fn item_page(
        &self,
        state: &AppState,
        reference: &plurx_core::sharing_catalogue::SharedReference,
    ) -> Result<plurx_plex::pms::MetadataPage, PeerError> {
        let page = self
            .client
            .item(&self.token, reference.item_id.as_str())
            .await
            .map_err(|e| self.fail_import(e))?
            .ok_or(PeerError::Rejected(axum::http::StatusCode::NOT_FOUND))?;
        self.check_section(state, &page).await?;
        let m = page
            .items
            .first()
            .filter(|m| m.rating_key == reference.item_id.as_str())
            .ok_or(PeerError::InvalidResponse)?;
        if Self::library_of(m, &page).as_ref() != Some(&reference.library_id) {
            return Err(PeerError::Authentication);
        }
        Ok(page)
    }

    fn part_of(
        page: &plurx_plex::pms::MetadataPage,
        reference: &plurx_core::sharing_catalogue::SharedReference,
        file_id: &SourceId,
        revision: &plurx_core::sharing_catalogue_details::FileRevision,
    ) -> Result<PlayablePart, PeerError> {
        let m = page
            .items
            .first()
            .filter(|m| m.rating_key == reference.item_id.as_str())
            .ok_or(PeerError::InvalidResponse)?;
        let (media_index, media, part_index, part) = m
            .media
            .iter()
            .enumerate()
            .flat_map(|(mi, media)| {
                media
                    .parts
                    .iter()
                    .enumerate()
                    .map(move |(pi, part)| (mi, media, pi, part))
            })
            .find(|(_, _, _, part)| part.id.to_string() == file_id.as_str())
            .ok_or(PeerError::Rejected(axum::http::StatusCode::NOT_FOUND))?;
        if catalogue::revision(m, media.id, part).as_ref() != Some(revision) {
            return Err(PeerError::Unavailable);
        }
        if !plurx_plex::playback::valid_part_key(&part.key) {
            return Err(PeerError::InvalidResponse);
        }
        // Catalogue index → Plex stream id, for the tracks the catalogue
        // lists: a sidecar subtitle has no index and is not offered.
        let streams = |kind: i64| -> BTreeMap<i64, i64> {
            part.streams
                .iter()
                .filter(|s| s.stream_type == kind && s.key.is_none())
                .filter_map(|s| Some((s.index?, s.id)))
                .collect()
        };
        let video = part.streams.iter().find(|s| s.stream_type == 1);
        // PMS chooses the embedded default track, or its first embedded audio
        // track when no default is marked. Check for an index after selecting it
        // so a different track cannot supply evidence for this decision.
        let default_track = default_audio_stream(&part.streams);
        let default_audio =
            default_track.and_then(|s| Some((s.index?, s.codec.as_deref()?.to_ascii_lowercase())));
        Ok(PlayablePart {
            rating_key: m.rating_key.clone(),
            media_index: u32::try_from(media_index).map_err(|_| PeerError::InvalidResponse)?,
            part_index: u32::try_from(part_index).map_err(|_| PeerError::InvalidResponse)?,
            part_key: part.key.clone(),
            source_height: video
                .and_then(|v| v.height)
                .or(media.height)
                .filter(|h| *h > 0),
            source_width: video
                .and_then(|v| v.width)
                .or(media.width)
                .filter(|w| *w > 0),
            video_codec: video
                .and_then(|v| v.codec.clone())
                .or_else(|| media.video_codec.clone()),
            audio: streams(2),
            subtitles: streams(3),
            media_id: media.id,
            part_id: part.id,
            container: media.container.as_deref().map(str::to_ascii_lowercase),
            size: part.size.filter(|n| *n >= 0),
            duration_ms: part.duration.or(media.duration).filter(|d| *d > 0),
            video_profile: video
                .and_then(|v| v.profile.clone())
                .or_else(|| media.video_profile.clone()),
            sdr: plays_as_sdr(video),
            default_audio,
            default_audio_channels: default_track.and_then(|s| s.channels).filter(|c| *c > 0),
            default_audio_layout: default_track.and_then(|s| s.audio_channel_layout.clone()),
            default_audio_profile: default_track.and_then(|s| s.profile.clone()),
            default_audio_sample_rate: default_track
                .and_then(|s| s.sampling_rate)
                .filter(|r| *r > 0),
            bitrate_kbps: media.bitrate.filter(|b| *b > 0),
            view_count: super::scrobble::view_count(m),
        })
    }

    /// Whether the account behind `token`, a viewer's own, sees the item
    /// `rating_key` on this server (T4b): Plex's own share filters decide
    /// what a viewer's account may play. `Some` with that account's own
    /// view count (absent = 0; a Viewer playback's baseline, T6 consult A)
    /// when it does. A 404 (Plex answers one with an HTML body, never
    /// parsed) or a 403 hides it; a rejected token (401) and any other
    /// failure are the caller's to answer. Not charged to the viewer
    /// budget: a decision or Start is bounded by the transcode admission
    /// already, and poster traffic must not refuse it. Logs never carry the
    /// token.
    pub(crate) async fn item_visible(
        &self,
        token: &PlexToken,
        rating_key: &str,
    ) -> Result<Option<i64>, PmsError> {
        match self.client.item(token, rating_key).await {
            Ok(Some(page)) => Ok(page
                .items
                .iter()
                .find(|m| m.rating_key == rating_key)
                .map(super::scrobble::view_count)),
            Ok(None) | Err(PmsError::NotFound | PmsError::Forbidden) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The item `rating_key` as the account behind `token` sees it, with
    /// that account's own view state (`viewOffset`, `lastViewedAt`; T4d's
    /// resume fallback). `None` if the account does not see it. The caller
    /// charges the viewer budget; logs never carry the token.
    pub(crate) async fn viewed_as(
        &self,
        token: &PlexToken,
        rating_key: &str,
    ) -> Result<Option<plurx_plex::pms::Metadata>, PmsError> {
        super::scrobble::viewed(&self.client, token, rating_key).await
    }

    /// The import's Plex record this reader opened.
    pub(crate) fn record(&self) -> &PlexImportRecord {
        &self.record
    }

    /// The import's server token, opened from its sealed envelope.
    pub(crate) fn token(&self) -> &PlexToken {
        &self.token
    }

    /// The verified connection this reader dialled.
    pub(crate) fn target(&self) -> &ServerTarget {
        &self.target
    }

    /// A client on the same verified connection with a playback deadline:
    /// a transcode start answers slower than a catalogue read.
    pub(crate) fn playback_client(&self, timeout: Duration) -> Result<PmsClient, PeerError> {
        PmsClient::new(&self.info, &self.target, timeout).map_err(|e| self.fail_import(e))
    }

    pub(crate) async fn batch(
        &self,
        state: &AppState,
        batch: &MetadataBatch,
    ) -> Result<(CataloguePeerBatch, SeriesTitles), PeerError> {
        let keys: Vec<&str> = batch.item_ids.iter().map(SourceId::as_str).collect();
        self.admit().await?;
        let found = self
            .client
            .items(&self.read_token, &keys)
            .await
            .map_err(|e| self.fail(e))?;
        // Batch answers carry no section UUID per item: fold the sections in,
        // which refuses a rotated server before any item is mapped.
        self.sections(state).await?;
        let found: Vec<(&Metadata, SourceId)> = found
            .iter()
            .filter_map(|m| {
                let library = SourceId::parse(&m.library_section_id?.to_string()).ok()?;
                Some((m, library))
            })
            .collect();
        let reply = CataloguePeerBatch {
            items: batch
                .item_ids
                .iter()
                .map(|id| CataloguePeerBatchEntry {
                    item_id: id.clone(),
                    item: found
                        .iter()
                        .find(|(m, _)| m.rating_key == id.as_str())
                        .and_then(|(m, library)| self.listed(m, library)),
                })
                .collect(),
        };
        let titles = catalogue::series_titles(found.iter().map(|(m, library)| (*m, library)));
        Ok((reply, titles))
    }

    /// The live scope check (plan §6.2): every library is still shared with
    /// the import's account, every item is still in its library, and every
    /// file still belongs to its item. Fails closed.
    pub(crate) async fn scope(
        &self,
        state: &AppState,
        libraries: &[SourceId],
        items: &[SourceScopeItem],
        files: &[SourceScopeFile],
    ) -> Result<bool, PeerError> {
        let sections = self.sections(state).await?;
        if !libraries
            .iter()
            .all(|l| sections.iter().any(|s| s.key == l.as_str()))
        {
            return Ok(false);
        }
        let mut keys: Vec<&str> = items
            .iter()
            .map(|i| i.item_id.as_str())
            .chain(files.iter().map(|f| f.item_id.as_str()))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        if keys.is_empty() {
            return Ok(true);
        }
        let found = self
            .client
            .items(&self.token, &keys)
            .await
            .map_err(|e| self.fail_import(e))?;
        let in_library = |item: &SourceId, library: &SourceId| {
            found
                .iter()
                .find(|m| m.rating_key == item.as_str())
                .filter(|m| {
                    m.library_section_id
                        .is_some_and(|s| s.to_string() == library.as_str())
                })
        };
        Ok(items
            .iter()
            .all(|i| in_library(&i.item_id, &i.library_id).is_some())
            && files.iter().all(|f| {
                in_library(&f.item_id, &f.library_id).is_some_and(|m| {
                    m.media
                        .iter()
                        .flat_map(|media| &media.parts)
                        .any(|part| part.id.to_string() == f.file_id.as_str())
                })
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::test_support::{serve, MOVIES_UUID};
    use crate::sharing::{CatalogueRead, CatalogueReply};

    #[test]
    fn an_unindexed_audio_default_is_not_replaced_by_an_indexed_track() {
        use plurx_plex::pms::Stream;

        let mut streams = [
            Stream {
                id: 10,
                index: Some(1),
                stream_type: 2,
                ..Default::default()
            },
            Stream {
                id: 11,
                stream_type: 2,
                default: Some(true),
                ..Default::default()
            },
        ];
        let selected = default_audio_stream(&streams).expect("marked default");
        assert_eq!((selected.id, selected.index), (11, None));

        streams.swap(0, 1);
        streams[0].default = None;
        let selected = default_audio_stream(&streams).expect("first audio track");
        assert_eq!((selected.id, selected.index), (11, None));

        streams[0].key = Some("/sidecar".into());
        let selected = default_audio_stream(&streams).expect("first embedded track");
        assert_eq!((selected.id, selected.index), (10, Some(1)));
    }

    #[test]
    fn only_a_known_sdr_video_plays_as_sdr() {
        use plurx_plex::pms::Stream;
        let video = |trc: Option<&str>, primaries: Option<&str>, depth: Option<i64>| Stream {
            stream_type: 1,
            color_trc: trc.map(str::to_owned),
            color_primaries: primaries.map(str::to_owned),
            bit_depth: depth,
            ..Default::default()
        };
        assert!(!plays_as_sdr(None), "no video stream is no proof");
        assert!(plays_as_sdr(Some(&video(
            Some("bt709"),
            Some("bt709"),
            Some(8)
        ))));
        assert!(plays_as_sdr(Some(&video(None, None, Some(8)))));
        assert!(plays_as_sdr(Some(&video(None, None, None))));
        // A known SDR transfer decides, whatever the primaries or depth.
        assert!(plays_as_sdr(Some(&video(
            Some("bt709"),
            Some("bt2020"),
            Some(10)
        ))));
        assert!(!plays_as_sdr(Some(&video(Some("smpte2084"), None, None))));
        assert!(!plays_as_sdr(Some(&video(
            Some("arib-std-b67"),
            None,
            None
        ))));
        // No transfer named: wide primaries or high depth are refused.
        assert!(!plays_as_sdr(Some(&video(None, Some("bt2020"), None))));
        assert!(!plays_as_sdr(Some(&video(None, None, Some(10)))));
        let mut dovi = video(Some("bt709"), None, Some(8));
        dovi.dovi_present = Some(true);
        assert!(!plays_as_sdr(Some(&dovi)));
    }

    /// T4c: viewers' own tokens share one per-server budget of 20 requests
    /// a second, whichever viewer and import they read for; another server
    /// has its own, and a spent budget refills with time.
    #[test]
    fn viewer_reads_share_one_budget_per_server() {
        let connections = PlexConnections::default();
        for n in 0..VIEWER_READS_PER_SECOND {
            assert!(connections.charge_viewer("server-a"), "request {n}");
        }
        assert!(
            !connections.charge_viewer("server-a"),
            "the 21st within the second"
        );
        assert!(
            connections.charge_viewer("server-b"),
            "another server's budget"
        );
        std::thread::sleep(Duration::from_millis(150));
        assert!(connections.charge_viewer("server-a"), "refilled");
    }

    /// An import of the fake Plex server with `library` assigned to a viewer:
    /// the import, the viewer and the server.
    async fn assigned_import(
        state: &AppState,
        library: &str,
    ) -> (uuid::Uuid, i64, super::super::test_support::Fake) {
        let viewer = state
            .store
            .create_user("plex-catalogue-viewer", "fixture-hash", false)
            .await
            .expect("viewer");
        let id = crate::http::plex_import_test_fixture(state, viewer.id).await;
        let import = state
            .store
            .sharing_import(id)
            .await
            .expect("import")
            .expect("present");
        assert!(matches!(
            state
                .store
                .assign_share_viewers(
                    id,
                    import.summary.assignment_generation,
                    vec![plurx_core::sharing::Assignment {
                        library_id: SourceId::parse(library).expect("id"),
                        user_id: viewer.id,
                    }],
                    crate::state::clock_ms(),
                )
                .await
                .expect("assign"),
            plurx_core::sharing::MutationOutcome::Applied
        ));
        let record = state
            .store
            .plex_import(id)
            .await
            .expect("record")
            .expect("present");
        let (base, fake) = serve().await;
        state.sharing.plex.pin_selection(
            id,
            ServerTarget {
                base_url: base,
                resolve: None,
                class: plurx_plex::net::ConnectionClass::Local,
            },
            record.updated_at_ms,
        );
        (id, viewer.id, fake)
    }

    #[tokio::test]
    async fn a_plex_episode_names_its_series() {
        let receiver = super::super::test_support::receiver().await;
        let state = receiver.state.clone();
        let (id, viewer, _fake) = assigned_import(&state, "2").await;
        let episode = SourceId::parse("5").expect("id");
        let (_, reply, titles) = state
            .sharing
            .read_catalogue_with_series(
                &state,
                id,
                viewer,
                CatalogueRead::Batch(MetadataBatch {
                    item_ids: vec![episode.clone()],
                }),
            )
            .await
            .expect("batch");
        let CatalogueReply::Batch(batch) = reply else {
            panic!("batch");
        };
        assert!(batch.items[0].item.is_some());
        let series = titles.get(&episode).expect("named");
        assert_eq!(
            (
                series.library_id.as_str(),
                series.show_id.as_str(),
                series.title.as_str()
            ),
            ("2", "3", "Spike")
        );
    }

    #[tokio::test]
    async fn plex_imports_answer_catalogue_reads_and_disable_on_a_rebuilt_server() {
        let receiver = super::super::test_support::receiver().await;
        let state = receiver.state.clone();
        let movies = SourceId::parse("1").expect("id");
        let (id, viewer, fake) = assigned_import(&state, "1").await;
        let import = state
            .store
            .sharing_import(id)
            .await
            .expect("import")
            .expect("present");
        let record = state
            .store
            .plex_import(id)
            .await
            .expect("record")
            .expect("present");
        let read = |request| state.sharing.read_catalogue(&state, id, viewer, request);

        // Libraries: the server's movie and show sections, re-filtered to
        // the viewer's assignment.
        let Ok((_, CatalogueReply::Libraries(libraries))) = read(CatalogueRead::Libraries).await
        else {
            panic!("libraries");
        };
        assert_eq!(
            libraries
                .iter()
                .map(|l| l.library_id.as_str())
                .collect::<Vec<_>>(),
            ["1"]
        );
        // The first read recorded the server's epoch under the import's own.
        let epoch = state
            .store
            .plex_server_epoch(&record.client_identifier)
            .await
            .expect("epoch")
            .expect("recorded");
        assert_eq!(epoch.epoch, import.summary.catalogue_epoch);
        assert_eq!(
            epoch.sections.get("1").map(String::as_str),
            Some(MOVIES_UUID)
        );

        let Ok((_, CatalogueReply::Page(page))) = read(CatalogueRead::Page {
            library: movies.clone(),
            parent: None,
            q: String::new(),
            cursor: None,
            limit: 50,
            sort: CatalogueSort::Added,
        })
        .await
        else {
            panic!("page");
        };
        assert_eq!(page.items.len(), 2);
        assert!(page.items.iter().all(|i| i.library_id == movies));
        assert_eq!(page.total, Some(2));
        assert!(page.next_cursor.is_none());

        let Ok((_, CatalogueReply::Item(details))) =
            read(CatalogueRead::Item(SourceId::parse("1").expect("id"))).await
        else {
            panic!("item");
        };
        assert_eq!(details.item.library_id, movies);
        assert!(!details.files.is_empty());

        // Art: this receiver issues the inner resources and serves them from
        // the item's current image.
        let poster = details
            .item
            .art
            .iter()
            .find(|a| {
                a.kind == plurx_core::sharing_artwork::ArtKind::Poster
                    && a.variant == plurx_core::sharing_artwork::ArtVariant::W300
            })
            .expect("poster")
            .resource
            .clone();
        let current = state
            .store
            .sharing_import(id)
            .await
            .expect("import")
            .expect("present");
        let art_reference = plurx_core::sharing_artwork::ReceiverArtReference {
            item: plurx_core::sharing_catalogue::SharedReference {
                import_id: id,
                server_id: current.summary.source_server_id,
                catalogue_epoch: current.summary.catalogue_epoch,
                library_id: movies.clone(),
                item_id: SourceId::parse("1").expect("id"),
            },
            user_id: viewer,
            lifecycle_generation: current.summary.lifecycle_generation,
            source: poster,
        };
        let art = state
            .sharing
            .fetch_artwork(&state, &art_reference, &current)
            .await
            .expect("art");
        assert_eq!(art.mime, "image/jpeg");
        assert_eq!(art.bytes.as_ref(), [0xff, 0xd8, 0xff, 0xd9]);
        // A resource issued for another grant does not verify.
        let mut other = current.clone();
        other.summary.remote_grant_id = Some(uuid::Uuid::new_v4());
        assert!(matches!(
            state
                .sharing
                .fetch_artwork(&state, &art_reference, &other)
                .await,
            Err(PeerError::Authentication)
        ));

        let Ok((_, CatalogueReply::Batch(batch))) = read(CatalogueRead::Batch(MetadataBatch {
            item_ids: vec![
                SourceId::parse("1").expect("id"),
                SourceId::parse("2").expect("id"),
            ],
        }))
        .await
        else {
            panic!("batch");
        };
        assert!(batch.items.iter().all(|e| e.item.is_some()));

        // The unassigned Shows section is refused before Plex is asked.
        assert!(matches!(
            read(CatalogueRead::Page {
                library: SourceId::parse("2").expect("id"),
                parent: None,
                q: String::new(),
                cursor: None,
                limit: 50,
                sort: CatalogueSort::Title,
            })
            .await,
            Err(PeerError::Authentication)
        ));

        // A rebuilt Plex database: the import is disabled, never read again
        // under the old rating keys.
        *fake.rebuilt.lock().expect("lock") = Some("00000000-0000-4000-8000-0000000000ff".into());
        assert!(matches!(
            read(CatalogueRead::Item(SourceId::parse("1").expect("id"))).await,
            Err(PeerError::Unavailable)
        ));
        let after = state
            .store
            .sharing_import(id)
            .await
            .expect("import")
            .expect("present");
        assert_eq!(after.summary.state, "disabled");
        let rotated = state
            .store
            .plex_server_epoch(&record.client_identifier)
            .await
            .expect("epoch")
            .expect("recorded");
        assert_ne!(rotated.epoch, epoch.epoch);
    }

    #[test]
    fn pms_failures_answer_neutral_reasons_by_the_credential_used() {
        use crate::sharing_client::{SourceCredential, SourceFailure};
        let import = uuid::Uuid::nil();
        let failed = |error, credential| peer(import, error, credential);
        for credential in [SourceCredential::Import, SourceCredential::Viewer] {
            for (error, reason) in [
                (PmsError::Unauthorized, SourceFailure::CredentialsRejected),
                (PmsError::Forbidden, SourceFailure::AccessRefused),
                (PmsError::WrongServer, SourceFailure::Unreachable),
                (
                    PmsError::Transport("refused".into()),
                    SourceFailure::Unreachable,
                ),
                (PmsError::Protocol("shape".into()), SourceFailure::Protocol),
            ] {
                assert!(
                    matches!(
                        failed(error, credential),
                        PeerError::DirectSourceFailed { reason: r, credential: c } if r == reason && c == credential
                    ),
                    "{reason:?} {credential:?}"
                );
            }
        }
        assert!(matches!(
            failed(PmsError::Status(503), SourceCredential::Import),
            PeerError::Busy { .. }
        ));
        assert!(matches!(
            failed(PmsError::Status(500), SourceCredential::Import),
            PeerError::Unavailable
        ));
    }

    #[test]
    fn cursors_bind_the_query_and_the_section_stamp() {
        let query = [7u8; 8];
        let c = cursor(&query, 50, 1_700);
        assert_eq!(parse_cursor(&c, &query, 1_700).expect("same list"), 50);
        assert!(matches!(
            parse_cursor(&c, &query, 1_701),
            Err(PeerError::Rejected(axum::http::StatusCode::GONE))
        ));
        assert!(matches!(
            parse_cursor(&c, &[8u8; 8], 1_700),
            Err(PeerError::Rejected(axum::http::StatusCode::GONE))
        ));
        for bad in [
            "",
            "plex1",
            "plex1.x.1.1",
            "plex1.0707070707070707.-1.1700",
            "cinema.1",
        ] {
            assert!(parse_cursor(bad, &query, 1_700).is_err(), "{bad}");
        }
    }
}
