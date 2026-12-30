//! The series title of each shared episode in one catalogue reply.
//!
//! A Source describes an episode with only its season's ID, so its series is
//! two more reads away: the seasons, then their shows. Both use the ordinary
//! metadata batch every deployed Source answers, on the connection the reply
//! came from. A title is an addition to a reply that is already complete, so
//! nothing here can fail it: whatever cannot be read is left out.
use crate::sharing_client::{PeerConnection, PeerError};
use plurx_core::{
    secrets::Secret,
    sharing::SourceId,
    sharing_catalogue::{
        CataloguePeerBatch, MetadataBatch, SourceCatalogueItem, SourceItemKind, MAX_BATCH_ITEMS,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    time::Duration,
};

/// The most both lookups together may add to a reply.
pub(crate) const SERIES_TITLE_BUDGET: Duration = Duration::from_millis(1500);

/// The show an episode belongs to. Its title is Source content, so a reply
/// that carries it must also prove `show_id` in `library_id` is still shared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SeriesTitle {
    pub library_id: SourceId,
    pub show_id: SourceId,
    pub title: String,
}
/// Keyed by the episode's ID.
pub(crate) type SeriesTitles = BTreeMap<SourceId, SeriesTitle>;

pub(crate) trait ParentRead {
    fn read(
        &mut self,
        batch: MetadataBatch,
    ) -> impl Future<Output = Result<CataloguePeerBatch, PeerError>> + Send;
}
pub(super) struct PeerParents<'a> {
    pub peer: &'a mut PeerConnection,
    pub credential: &'a Secret,
}
impl ParentRead for PeerParents<'_> {
    async fn read(&mut self, batch: MetadataBatch) -> Result<CataloguePeerBatch, PeerError> {
        self.peer.catalogue_batch(self.credential, &batch).await
    }
}
/// A Plex import's own batch read, under the same account as the reply.
pub(super) struct PlexParents<'a> {
    pub manager: &'a super::SharingManager,
    pub state: &'a crate::state::AppState,
    pub import: &'a plurx_core::sharing::StoredImport,
    pub user: i64,
}
impl ParentRead for PlexParents<'_> {
    async fn read(&mut self, batch: MetadataBatch) -> Result<CataloguePeerBatch, PeerError> {
        let request = super::CatalogueRead::Batch(batch);
        match self
            .manager
            .read_plex_catalogue(self.state, self.import, self.user, &request)
            .await?
        {
            (super::CatalogueReply::Batch(batch), _) => Ok(batch),
            _ => Err(PeerError::InvalidResponse),
        }
    }
}

/// Names the series of the episodes among `items`, in at most two batches.
/// `assigned` is the viewer's own libraries.
pub(crate) async fn series_titles(
    reader: &mut impl ParentRead,
    items: &[&SourceCatalogueItem],
    assigned: &[SourceId],
) -> SeriesTitles {
    match tokio::time::timeout(SERIES_TITLE_BUDGET, lookup(reader, items, assigned)).await {
        Ok(Ok(titles)) => titles,
        Ok(Err(error)) => {
            tracing::info!(?error, "shared series titles left out: lookup failed");
            SeriesTitles::new()
        }
        Err(_) => {
            tracing::info!("shared series titles left out: lookup exceeded its budget");
            SeriesTitles::new()
        }
    }
}

async fn lookup(
    reader: &mut impl ParentRead,
    items: &[&SourceCatalogueItem],
    assigned: &[SourceId],
) -> Result<SeriesTitles, PeerError> {
    // One scope proof covers the reply's items and the shows named with them,
    // and holds as many items as a batch does.
    let room = MAX_BATCH_ITEMS.saturating_sub(items.len());
    let episodes = items
        .iter()
        .filter(|item| {
            matches!(item.kind, SourceItemKind::Episode) && assigned.contains(&item.library_id)
        })
        .filter_map(|item| Some((*item, item.parent_id.as_ref()?)))
        .collect::<Vec<_>>();
    if room == 0 || episodes.is_empty() {
        return Ok(SeriesTitles::new());
    }
    let seasons = parents(
        reader,
        |kind| matches!(kind, SourceItemKind::Season),
        episodes.iter().map(|(_, season)| *season),
        MAX_BATCH_ITEMS,
    )
    .await?;
    // A parent counts only inside its child's own library: the one the viewer
    // is known to be assigned.
    let episodes = episodes
        .into_iter()
        .filter_map(|(episode, season)| {
            let season = seasons.get(season)?;
            (season.library_id == episode.library_id)
                .then_some((episode, season.parent_id.as_ref()?))
        })
        .collect::<Vec<_>>();
    // In reply order, so a reply with little room names its first series.
    let shows = parents(
        reader,
        |kind| matches!(kind, SourceItemKind::Show),
        episodes.iter().map(|(_, show)| *show),
        room,
    )
    .await?;
    Ok(episodes
        .into_iter()
        .filter_map(|(episode, show)| {
            let show = shows.get(show)?;
            (show.library_id == episode.library_id).then(|| {
                (
                    episode.item_id.clone(),
                    SeriesTitle {
                        library_id: show.library_id.clone(),
                        show_id: show.item_id.clone(),
                        title: show.title.clone(),
                    },
                )
            })
        })
        .collect())
}

/// One batch of the first `limit` distinct IDs, keeping only items the Source
/// still shares and that are of `kind`. No IDs, no request.
async fn parents<'a>(
    reader: &mut impl ParentRead,
    kind: fn(&SourceItemKind) -> bool,
    ids: impl Iterator<Item = &'a SourceId>,
    limit: usize,
) -> Result<BTreeMap<SourceId, SourceCatalogueItem>, PeerError> {
    let mut seen = BTreeSet::new();
    let item_ids = ids
        .filter(|id| seen.insert(*id))
        .take(limit)
        .cloned()
        .collect::<Vec<_>>();
    if item_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    Ok(reader
        .read(MetadataBatch { item_ids })
        .await?
        .items
        .into_iter()
        .filter_map(|entry| entry.item)
        .filter(|item| kind(&item.kind))
        .map(|item| (item.item_id.clone(), item))
        .collect())
}

#[cfg(test)]
#[path = "series_titles_tests.rs"]
mod tests;
