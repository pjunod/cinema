//! Bounds and headers for complete shared file assets.

use plurxd_media_core::transcode::source_playback::SourcePlaybackTarget;

/// The complete expected Source file identity travels in this one bounded
/// request header; the path names only the file-relative resource.
pub const REFERENCE_HEADER: &str = "cinemashare-reference";
pub const SUBTITLE_REVISION_HEADER: &str = "cinemashare-subtitle-revision";
pub const MAX_REFERENCE_BYTES: usize = 1024;
pub const MAX_SUBTITLE_REVISION_BYTES: usize = 192;

/// What B accepts from a Source for each closed asset kind.
pub const MAX_VTT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
pub const MAX_IMAGE_BYTES: usize = 1024 * 1024;
pub const MAX_CAPTION_PAGE_BYTES: usize = 65_536;
pub const MAX_CAPTION_SEGMENT_BYTES: usize = 16_384;

/// The exact single header value a receiver sends for `target`.
pub fn encode_reference(target: &SourcePlaybackTarget) -> Option<String> {
    serde_json::to_string(target)
        .ok()
        .filter(|value| value.len() <= MAX_REFERENCE_BYTES)
}
