//! Native catalog curation requests and tag query parsing.

use serde::{Deserialize, Serialize};

use crate::browse::clamp_limit;
use crate::ids::{deserialize_i64_list_number_or_text, js_id_is_exact};

#[derive(Deserialize)]
pub struct TagPatch {
    pub name: Option<String>,
    pub color: Option<String>,
    pub archived: Option<bool>,
    pub suggest_terms: Option<Vec<String>>,
}

#[derive(Deserialize)]
pub struct ForceQuery {
    force: Option<u8>,
}

impl ForceQuery {
    pub fn is_forced(&self) -> bool {
        self.force == Some(1)
    }
}

#[derive(Deserialize)]
pub struct MergeBody {
    pub into: i64,
}

#[derive(Deserialize)]
pub struct ItemTagsBody {
    pub tag_ids: Vec<i64>,
}

#[derive(Deserialize)]
pub struct MembersBody {
    #[serde(default, deserialize_with = "deserialize_i64_list_number_or_text")]
    pub add: Vec<i64>,
    #[serde(default, deserialize_with = "deserialize_i64_list_number_or_text")]
    pub remove: Vec<i64>,
}

#[derive(Deserialize)]
pub struct PageQuery {
    offset: Option<i64>,
    limit: Option<i64>,
    pub sort: Option<String>,
}

impl PageQuery {
    pub fn window(&self) -> (i64, i64) {
        (self.offset.unwrap_or(0).max(0), clamp_limit(self.limit))
    }
}

#[derive(Deserialize)]
pub struct ReviewBody {
    #[serde(default, deserialize_with = "deserialize_i64_list_number_or_text")]
    pub accept: Vec<i64>,
    #[serde(default, deserialize_with = "deserialize_i64_list_number_or_text")]
    pub reject: Vec<i64>,
    /// Earlier rejections to put back in the queue.
    #[serde(default, deserialize_with = "deserialize_i64_list_number_or_text")]
    pub restore: Vec<i64>,
    /// Accept every open suggestion (up to the bulk limit).
    #[serde(default)]
    pub accept_all: bool,
}

#[derive(Serialize)]
pub struct ItemIdsResponse {
    pub item_ids: Vec<i64>,
    /// The same ids as exact decimal text, sent when a JSON number would lose
    /// one of them in JavaScript.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_ids_text: Option<Vec<String>>,
}

impl ItemIdsResponse {
    #[must_use]
    pub fn new(item_ids: Vec<i64>) -> Self {
        let item_ids_text = item_ids
            .iter()
            .any(|id| !js_id_is_exact(*id))
            .then(|| item_ids.iter().map(ToString::to_string).collect());
        Self {
            item_ids,
            item_ids_text,
        }
    }
}

/// Tag parameters that opt the library grid into curation.
pub struct GridTagFilter {
    pub tags: Vec<i64>,
    pub not_tags: Vec<i64>,
    pub match_all: bool,
}

impl GridTagFilter {
    pub fn parse(
        tags: Option<&str>,
        tag_mode: Option<&str>,
        not_tags: Option<&str>,
        sort: Option<&str>,
    ) -> Result<Option<Self>, String> {
        let tags = parse_tag_ids(tags)?;
        let not_tags = parse_tag_ids(not_tags)?;
        if tags.is_empty() && not_tags.is_empty() && sort != Some("recently_tagged") {
            return Ok(None);
        }
        Ok(Some(Self {
            tags,
            not_tags,
            match_all: tag_mode == Some("all"),
        }))
    }
}

fn parse_tag_ids(raw: Option<&str>) -> Result<Vec<i64>, String> {
    raw.unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.parse::<i64>()
                .map_err(|_| format!("`{s}` is not a tag id."))
        })
        .collect()
}

/// Split `tag:` / `-tag:` tokens (`tag:"two words"` quotes a name) out of a
/// search; what is left is the text query.
pub fn split_tag_query(query: &str) -> (String, Vec<(bool, String)>) {
    let mut text = Vec::new();
    let mut tags = Vec::new();
    let mut rest = query.trim();
    while !rest.is_empty() {
        let (negate, after) = if let Some(r) = rest.strip_prefix("-tag:") {
            (true, Some(r))
        } else if let Some(r) = rest.strip_prefix("tag:") {
            (false, Some(r))
        } else {
            (false, None)
        };
        match after {
            Some(r) => {
                let (name, remaining) = if let Some(q) = r.strip_prefix('"') {
                    match q.find('"') {
                        Some(end) => (&q[..end], &q[end + 1..]),
                        None => (q, ""),
                    }
                } else {
                    let end = r.find(char::is_whitespace).unwrap_or(r.len());
                    (&r[..end], &r[end..])
                };
                if !name.trim().is_empty() {
                    tags.push((negate, name.trim().to_owned()));
                }
                rest = remaining.trim_start();
            }
            None => {
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                text.push(&rest[..end]);
                rest = rest[end..].trim_start();
            }
        }
    }
    (text.join(" "), tags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_tokens_split_from_text_with_quotes_and_negation() {
        let (text, tags) = split_tag_query(r#"harbor tag:gay-themed -tag:"date night" lights"#);
        assert_eq!(text, "harbor lights");
        assert_eq!(
            tags,
            vec![
                (false, "gay-themed".to_owned()),
                (true, "date night".to_owned())
            ]
        );
        let (text, tags) = split_tag_query("plain words");
        assert_eq!((text.as_str(), tags.len()), ("plain words", 0));
        let (text, tags) = split_tag_query("tag:");
        assert_eq!((text.as_str(), tags.len()), ("", 0));
    }

    #[test]
    fn item_ids_repeat_as_text_only_when_a_number_would_round() {
        let small = serde_json::to_value(ItemIdsResponse::new(vec![1, 2])).expect("json");
        assert_eq!(small, serde_json::json!({"item_ids": [1, 2]}));
        let big = 3_709_357_290_608_609_363;
        let large = serde_json::to_value(ItemIdsResponse::new(vec![1, big])).expect("json");
        assert_eq!(
            large["item_ids_text"],
            serde_json::json!(["1", "3709357290608609363"])
        );
    }

    #[test]
    fn grid_filter_keeps_empty_and_sort_only_queries_distinct() {
        assert!(GridTagFilter::parse(Some(" , "), Some("all"), None, None)
            .expect("empty tag lists")
            .is_none());

        let sorted = GridTagFilter::parse(None, None, None, Some("recently_tagged"))
            .expect("recognized sort")
            .expect("sort opts into curation");
        assert!(sorted.tags.is_empty());
        assert!(sorted.not_tags.is_empty());
        assert!(!sorted.match_all);

        let filter = GridTagFilter::parse(Some(" +1, -2, , 1 "), Some("all"), Some("4"), None)
            .expect("signed decimal IDs")
            .expect("tag filter");
        assert_eq!(filter.tags, [1, -2, 1]);
        assert_eq!(filter.not_tags, [4]);
        assert!(filter.match_all);
    }

    #[test]
    fn grid_filter_refuses_bad_ids_before_handling_the_sort() {
        let message = GridTagFilter::parse(None, None, Some("9, wrong"), Some("recently_tagged"))
            .err()
            .expect("invalid tag ID");
        assert_eq!(message, "`wrong` is not a tag id.");
    }
}
