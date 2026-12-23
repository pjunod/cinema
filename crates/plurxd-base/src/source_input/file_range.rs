use axum::http::{header, HeaderMap, Method, StatusCode};
use std::path::Path;

/// The media type a raw-file response names for `path`.
pub fn file_content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .as_deref()
    {
        Some("mp4") | Some("m4v") | Some("mov") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        Some("ts") | Some("m2ts") => "video/mp2t",
        Some("avi") => "video/x-msvideo",
        Some("m4a") | Some("m4b") => "audio/mp4",
        Some("aac") => "audio/aac",
        Some("mp3") => "audio/mpeg",
        Some("flac") => "audio/flac",
        Some("ogg") | Some("opus") => "audio/ogg",
        Some("wav") => "audio/wav",
        Some("wma") => "audio/x-ms-wma",
        Some("epub") => "application/epub+zip",
        Some("pdf") => "application/pdf",
        Some("mobi") => "application/x-mobipocket-ebook",
        Some("azw") | Some("azw3") => "application/vnd.amazon.ebook",
        Some("fb2") => "application/x-fictionbook+xml",
        Some("cbz") => "application/vnd.comicbook+zip",
        Some("cbr") => "application/vnd.comicbook-rar",
        // Home libraries serve stills through the same range-capable helper.
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        // Safari renders HEIC natively; everyone else falls back to the
        // generated JPEG thumbnail (see http/photos.rs).
        Some("heic") => "image/heic",
        Some("heif") => "image/heif",
        _ => "application/octet-stream",
    }
}

/// Parse byte ranges without conflating absence with invalid/unsatisfiable
/// demand. RFC 9110 permits a response with one requested satisfiable range;
/// validate the complete bounded list before choosing its first usable member.
#[allow(
    clippy::result_unit_err,
    reason = "Invalid ranges have one existing 416 outcome"
)]
pub fn parse_range(headers: &HeaderMap, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(value) = headers.get(header::RANGE) else {
        return Ok(None);
    };
    // These raw-file routes do not publish a strong representation validator.
    // An If-Range precondition therefore cannot authorize a partial response.
    if headers.contains_key(header::IF_RANGE) {
        return Ok(None);
    }
    let raw = value.to_str().map_err(|_| ())?;
    let (unit, spec) = raw.split_once('=').ok_or(())?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return Ok(None); // An origin must ignore an unknown range unit.
    }
    if headers.get_all(header::RANGE).iter().count() != 1 {
        return Err(());
    }
    let mut chosen = None;
    let mut empty_suffix = false;
    let mut members = 0;
    for member in spec.split(',').filter(|member| !member.trim().is_empty()) {
        members += 1;
        if members > 16 {
            return Err(());
        }
        let (start, end) = member.trim().split_once('-').ok_or(())?;
        let range = if start.is_empty() {
            let suffix = range_decimal(end)?;
            // A nonzero suffix is satisfiable even for an empty file
            // (RFC 9110 §14.1.2). Ignore Range rather than inventing -1.
            empty_suffix |= suffix > 0 && len == 0;
            (suffix > 0 && len > 0).then(|| (len.saturating_sub(suffix), len - 1))
        } else {
            let first = range_decimal(start)?;
            let last = if end.is_empty() {
                u64::MAX
            } else {
                let last = range_decimal(end)?;
                // Validate original decimal order before saturating to a
                // machine offset: two huge numbers can both become MAX.
                let first_digits = start.trim_start_matches('0');
                let last_digits = end.trim_start_matches('0');
                if (first_digits.len(), first_digits) > (last_digits.len(), last_digits) {
                    return Err(());
                }
                last
            };
            (first < len).then(|| (first, last.min(len - 1)))
        };
        if chosen.is_none() {
            chosen = range;
        }
    }
    if empty_suffix {
        Ok(None)
    } else {
        chosen.map(Some).ok_or(())
    }
}

/// Decimal positions may exceed machine integers. Saturation keeps their
/// ordering against every representable file length without overflow or
/// treating a huge suffix/end as an absent request.
fn range_decimal(value: &str) -> Result<u64, ()> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(());
    }
    Ok(value.bytes().fold(0_u64, |number, digit| {
        number
            .saturating_mul(10)
            .saturating_add(u64::from(digit - b'0'))
    }))
}

/// The byte answer one raw-file request receives. Local direct play and the
/// shared Source direct lane derive it from the same inputs with the same
/// function, so their 200/206/416 and If-Range behaviour cannot drift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileRangePlan {
    /// The whole representation (also every HEAD and every ignored Range).
    Full,
    /// One satisfiable inclusive byte range.
    Partial { start: u64, end: u64 },
    /// A Range this file cannot satisfy (416).
    Unsatisfiable,
}

/// Plan a raw-file response. HEAD never ranges; an If-Range precondition
/// cannot authorize a partial response because these routes publish no
/// strong validator, so the Range is ignored and the whole file is sent.
pub fn plan_file_range(headers: &HeaderMap, method: &Method, len: u64) -> FileRangePlan {
    if method != Method::GET {
        return FileRangePlan::Full;
    }
    match parse_range(headers, len) {
        Err(()) => FileRangePlan::Unsatisfiable,
        Ok(Some((start, end))) => FileRangePlan::Partial { start, end },
        Ok(None) => FileRangePlan::Full,
    }
}

/// The exact status and header set a planned raw-file response carries.
/// Shared by Local direct play and the Source direct lane.
pub fn file_range_head(
    plan: FileRangePlan,
    len: u64,
    ctype: &str,
) -> (StatusCode, Vec<(header::HeaderName, String)>) {
    match plan {
        FileRangePlan::Unsatisfiable => (
            StatusCode::RANGE_NOT_SATISFIABLE,
            vec![
                (header::CONTENT_RANGE, format!("bytes */{len}")),
                (header::ACCEPT_RANGES, "bytes".to_owned()),
                (header::CONTENT_LENGTH, "0".to_owned()),
            ],
        ),
        FileRangePlan::Partial { start, end } => (
            StatusCode::PARTIAL_CONTENT,
            vec![
                (header::CONTENT_TYPE, ctype.to_owned()),
                (header::ACCEPT_RANGES, "bytes".to_owned()),
                (header::CONTENT_LENGTH, (end - start + 1).to_string()),
                (header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}")),
            ],
        ),
        FileRangePlan::Full => (
            StatusCode::OK,
            vec![
                (header::CONTENT_TYPE, ctype.to_owned()),
                (header::ACCEPT_RANGES, "bytes".to_owned()),
                (header::CONTENT_LENGTH, len.to_string()),
            ],
        ),
    }
}
