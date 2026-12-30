use super::*;
use serde_json::json;

fn id(value: &str) -> SourceId {
    SourceId::parse(value).expect("canonical fixture ID")
}
fn item(
    kind: &str,
    item: &str,
    library: &str,
    parent: Option<&str>,
    title: &str,
) -> SourceCatalogueItem {
    serde_json::from_value(json!({
        "item_id":item,"library_id":library,"parent_id":parent,"kind":kind,"title":title,
        "sort_title":title,"year":null,"overview":null,"genres":[],
        "season_number":null,"episode_number":null,
    }))
    .expect("closed fixture item")
}
/// What a Source answers for the items it shares, and `None` for the rest.
#[derive(Default)]
struct Source {
    shared: Vec<SourceCatalogueItem>,
    batches: Vec<Vec<String>>,
    fail_at: Option<usize>,
    hang_at: Option<usize>,
}
impl ParentRead for Source {
    async fn read(&mut self, batch: MetadataBatch) -> Result<CataloguePeerBatch, PeerError> {
        batch.validate().expect("within the Source's batch limit");
        self.batches.push(
            batch
                .item_ids
                .iter()
                .map(|id| id.as_str().to_owned())
                .collect(),
        );
        if self.hang_at == Some(self.batches.len()) {
            std::future::pending::<()>().await;
        }
        if self.fail_at == Some(self.batches.len()) {
            return Err(PeerError::Unavailable);
        }
        let items = batch
            .item_ids
            .iter()
            .map(|id| json!({"item_id":id,"item":self.shared.iter().find(|i| &i.item_id == id)}))
            .collect::<Vec<_>>();
        Ok(serde_json::from_value(json!({ "items": items })).expect("batch"))
    }
}
fn northfield() -> Source {
    Source {
        shared: vec![
            item("show", "1", "12", None, "Northfield"),
            item("season", "2", "12", Some("1"), "Season 1"),
            item("season", "3", "12", Some("1"), "Season 2"),
        ],
        ..Default::default()
    }
}
async fn named(source: &mut Source, items: &[SourceCatalogueItem]) -> Vec<(String, String)> {
    series_titles(source, &items.iter().collect::<Vec<_>>(), &[id("12")])
        .await
        .into_iter()
        .map(|(episode, series)| {
            assert_eq!(series.library_id, id("12"));
            (episode.as_str().to_owned(), series.title)
        })
        .collect()
}
fn pair(episode: &str, title: &str) -> (String, String) {
    (episode.into(), title.into())
}

#[tokio::test]
async fn sharing_series_titles_share_one_lookup_per_season_and_show() {
    let mut source = northfield();
    let items = [
        item("episode", "10", "12", Some("2"), "The Ferry"),
        item("movie", "11", "12", None, "A film"),
        item("episode", "13", "12", Some("2"), "The Weir"),
        item("episode", "14", "12", Some("3"), "The Return"),
    ];
    assert_eq!(
        named(&mut source, &items).await,
        [
            pair("10", "Northfield"),
            pair("13", "Northfield"),
            pair("14", "Northfield"),
        ]
    );
    assert_eq!(source.batches, [vec!["2", "3"], vec!["1"]]);
}

#[tokio::test]
async fn sharing_series_titles_ask_nothing_without_an_episode_that_has_a_season() {
    let mut source = northfield();
    let items = [
        item("movie", "11", "12", None, "A film"),
        item("season", "2", "12", Some("1"), "Season 1"),
        item("episode", "10", "12", None, "Orphan"),
        item("episode", "15", "99", Some("2"), "Unassigned library"),
    ];
    assert!(named(&mut source, &items).await.is_empty());
    assert!(source.batches.is_empty());
}

#[tokio::test]
async fn sharing_series_titles_leave_out_a_missing_or_ungranted_parent() {
    let mut source = northfield();
    source.shared.extend([
        item("season", "4", "12", None, "Season without a show"),
        // Its show is not shared, so the Source answers nothing for it.
        item("season", "5", "12", Some("6"), "Season of a withheld show"),
        // Shared with this server, but outside the episode's own library.
        item("season", "7", "12", Some("8"), "Season"),
        item("show", "8", "99", None, "Another library's show"),
        item("season", "9", "99", Some("8"), "Another library's season"),
        // Not a show.
        item("season", "20", "12", Some("21"), "Season"),
        item("movie", "21", "12", None, "A film"),
    ]);
    let items = [
        item("episode", "10", "12", Some("2"), "Named"),
        item("episode", "30", "12", Some("4"), "No show"),
        item("episode", "31", "12", Some("5"), "Show withheld"),
        item("episode", "32", "12", Some("7"), "Show elsewhere"),
        item("episode", "33", "12", Some("9"), "Season elsewhere"),
        item("episode", "34", "12", Some("404"), "Season missing"),
        item("episode", "35", "12", Some("20"), "Wrong kind"),
    ];
    assert_eq!(named(&mut source, &items).await, [pair("10", "Northfield")]);
    assert_eq!(source.batches.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn sharing_series_titles_give_up_on_a_failed_or_stalled_lookup() {
    let items = [item("episode", "10", "12", Some("2"), "The Ferry")];
    for at in [1, 2] {
        let mut source = northfield();
        source.fail_at = Some(at);
        assert!(named(&mut source, &items).await.is_empty());
        assert_eq!(source.batches.len(), at);

        let mut source = northfield();
        source.hang_at = Some(at);
        let started = tokio::time::Instant::now();
        assert!(named(&mut source, &items).await.is_empty());
        assert_eq!(source.batches.len(), at);
        // Tokio's paused clock has millisecond granularity.
        assert!(started.elapsed() >= SERIES_TITLE_BUDGET);
        assert!(started.elapsed() <= SERIES_TITLE_BUDGET + Duration::from_millis(5));
    }
}

/// One scope proof takes 200 items: the reply's own plus the shows it names.
#[tokio::test]
async fn sharing_series_titles_never_outgrow_the_scope_proof() {
    let mut source = Source::default();
    let mut items = Vec::new();
    for n in 1..=150 {
        let (show, season) = (format!("{}", 1000 + n), format!("{}", 2000 + n));
        source
            .shared
            .push(item("show", &show, "12", None, &format!("Show {n}")));
        source
            .shared
            .push(item("season", &season, "12", Some(&show), "Season 1"));
        items.push(item(
            "episode",
            &format!("{}", 3000 + n),
            "12",
            Some(&season),
            "Pilot",
        ));
    }
    let titles = named(&mut source, &items).await;
    assert_eq!(titles.len(), 50);
    assert_eq!(titles[0], pair("3001", "Show 1"));
    assert_eq!(titles[49], pair("3050", "Show 50"));

    let full = (1..=200)
        .map(|n| item("episode", &format!("{}", 3000 + n), "12", Some("2001"), "x"))
        .collect::<Vec<_>>();
    source.batches.clear();
    assert!(named(&mut source, &full).await.is_empty());
    assert!(source.batches.is_empty());
}
