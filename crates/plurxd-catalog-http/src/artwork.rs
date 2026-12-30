//! Native catalog artwork URL and size hints.

/// Build the API URL for a cached artwork filename.
///
/// Artwork filenames historically contain only the item id, so importing a
/// catalog or refreshing a poster can put different bytes behind the same
/// path. Native image loaders and browsers are then entitled to keep the old
/// response for its full cache lifetime. The replicated item revision changes
/// with every metadata/artwork patch and makes that mutable filename a new
/// cache identity without exposing node-local filesystem state in the API.
pub fn image_url(filename: &Option<String>, revision: i64) -> Option<String> {
    filename
        .as_ref()
        .map(|f| format!("/api/v1/images/{f}?v={revision}"))
}

pub fn poster_sizes(filename: &Option<String>) -> Option<[&'static str; 3]> {
    filename.as_ref().map(|_| ["w300", "w500", "w780"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artwork_urls_change_with_the_replicated_item_revision() {
        let filename = Some("287-poster.jpg".to_owned());
        let before = image_url(&filename, 1_785_733_260);
        let after = image_url(&filename, 1_785_733_261);

        assert_eq!(
            before.as_deref(),
            Some("/api/v1/images/287-poster.jpg?v=1785733260")
        );
        assert_eq!(
            after.as_deref(),
            Some("/api/v1/images/287-poster.jpg?v=1785733261")
        );
        assert_ne!(before, after, "changed artwork must get a fresh cache key");
        assert_eq!(image_url(&None, 1_785_733_260), None);
        assert_eq!(poster_sizes(&filename), Some(["w300", "w500", "w780"]));
        assert_eq!(poster_sizes(&None), None);
    }
}
