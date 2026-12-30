//! Audiobook part order and chapter detail projection.

use std::cmp::Ordering;
use std::path::Path;

use serde::Serialize;

/// Compare paths the way a listener reads numbered parts: Part 2 precedes
/// Part 10 even though lexical ordering puts `10` first. Non-numeric runs are
/// compared case-insensitively, with the original spelling as a stable tie.
pub fn natural_path_cmp(left: &Path, right: &Path) -> Ordering {
    fn chunks(value: &str) -> Vec<(&str, bool)> {
        let mut out = Vec::new();
        let mut start = 0;
        let mut digit = value.as_bytes().first().is_some_and(u8::is_ascii_digit);
        for (index, byte) in value.bytes().enumerate().skip(1) {
            let next = byte.is_ascii_digit();
            if next != digit {
                out.push((&value[start..index], digit));
                start = index;
                digit = next;
            }
        }
        if start < value.len() {
            out.push((&value[start..], digit));
        }
        out
    }

    let left_text = left.to_string_lossy();
    let right_text = right.to_string_lossy();
    let left_chunks = chunks(&left_text);
    let right_chunks = chunks(&right_text);
    for ((left, left_digit), (right, right_digit)) in left_chunks.iter().zip(&right_chunks) {
        let order = if *left_digit && *right_digit {
            let left_trimmed = left.trim_start_matches('0');
            let right_trimmed = right.trim_start_matches('0');
            left_trimmed
                .len()
                .cmp(&right_trimmed.len())
                .then_with(|| left_trimmed.cmp(right_trimmed))
                .then_with(|| left.len().cmp(&right.len()))
        } else {
            left.to_ascii_lowercase().cmp(&right.to_ascii_lowercase())
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    left_chunks
        .len()
        .cmp(&right_chunks.len())
        .then_with(|| left_text.cmp(&right_text))
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct ChapterDto {
    pub index: i64,
    pub title: String,
    pub start_ms: i64,
    pub end_ms: i64,
}

/// Read the general chapter table out of stored ffprobe JSON. Playback's
/// marker classifier consumes the same source but intentionally returns only
/// intro/credits; audiobook detail needs every authored chapter.
pub fn chapters_from_probe_json(raw: Option<&str>) -> Vec<ChapterDto> {
    let Some(probe) = raw.and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
    else {
        return Vec::new();
    };
    let Some(chapters) = probe.get("chapters").and_then(|value| value.as_array()) else {
        return Vec::new();
    };
    let mut out: Vec<ChapterDto> = chapters
        .iter()
        .enumerate()
        .filter_map(|(position, chapter)| {
            let seconds = |key: &str| {
                chapter
                    .get(key)
                    .and_then(|value| value.as_str())
                    .and_then(|value| value.parse::<f64>().ok())
                    .map(|value| (value * 1000.0).round() as i64)
            };
            let start_ms = seconds("start_time")?;
            let end_ms = seconds("end_time")?;
            if end_ms <= start_ms {
                return None;
            }
            let index = chapter
                .get("id")
                .and_then(|value| value.as_i64())
                .unwrap_or(position as i64);
            let title = chapter
                .get("tags")
                .and_then(|tags| tags.get("title"))
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Chapter {}", position + 1));
            Some(ChapterDto {
                index,
                title,
                start_ms,
                end_ms,
            })
        })
        .collect();
    out.sort_by_key(|chapter| chapter.start_ms);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_paths_sort_by_number_then_padding_and_spelling() {
        let mut parts = ["part 10", "part 02", "part 2", "Part 2", "part 1"];
        parts.sort_by(|a, b| natural_path_cmp(Path::new(a), Path::new(b)));
        assert_eq!(parts, ["part 1", "Part 2", "part 2", "part 02", "part 10"]);
    }

    #[test]
    fn chapter_table_is_named_sorted_and_converted_to_milliseconds() {
        let raw = r#"{"chapters":[
            {"id":8,"start_time":"12.500","end_time":"20.000","tags":{"title":"Second"}},
            {"id":7,"start_time":"0.000","end_time":"12.500","tags":{}},
            {"id":9,"start_time":"30.000","end_time":"29.000","tags":{"title":"invalid"}}
        ]}"#;
        let chapters = chapters_from_probe_json(Some(raw));
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[0].title, "Chapter 2");
        assert_eq!((chapters[0].start_ms, chapters[0].end_ms), (0, 12_500));
        assert_eq!(chapters[1].title, "Second");
        assert_eq!(chapters[1].index, 8);
    }

    #[test]
    fn malformed_probe_has_no_chapters() {
        assert!(chapters_from_probe_json(Some("not json")).is_empty());
        assert!(chapters_from_probe_json(None).is_empty());
    }
}
