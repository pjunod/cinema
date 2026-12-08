//! Sidecar text subtitles from a Plex server (playback §5.3, §5.4, T3b-3b).
//!
//! Plex serves an embedded SRT track's text as SRT; Cinema's clients take
//! WebVTT. The conversion is strict and bounded: the input and the output
//! are at most [`MAX_SUBTITLE_BYTES`] (the receiver's WebVTT bound), every
//! block must be a well-formed cue, and the output is WebVTT that the
//! receiver's check accepts. Anything over the bound or not SRT is a typed
//! error the caller answers as a refusal, never as a missing track.
//!
//! Cue text keeps the SRT styling WebVTT also has (`<i>`, `<b>`, `<u>`);
//! `<font>` tags and `{\...}` override tags (positioning carried over from
//! ASS) are dropped, and every other `<`, `>` and `&` is escaped, so no Plex
//! text is ever interpreted as markup it was not. A zero-length cue shows
//! nothing and is dropped.

/// Largest subtitle text read from Plex or written as WebVTT: the bound
/// Cinema's receiver applies to a WebVTT track (`MAX_VTT_BYTES`).
pub const MAX_SUBTITLE_BYTES: usize = 2 * 1024 * 1024;

/// Why a subtitle track cannot be converted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SubtitleError {
    /// The input, or the WebVTT it would become, is over
    /// [`MAX_SUBTITLE_BYTES`].
    #[error("the subtitle track is too large")]
    TooLarge,
    /// The input is not UTF-8 SRT.
    #[error("the subtitle track is not valid SRT: {0}")]
    Malformed(&'static str),
}

/// Longest cue time accepted: 999 hours, far past any title.
const MAX_TIME_MS: u64 = 999 * 3_600_000 + 59 * 60_000 + 59_999;

/// One SRT time, `H+:MM:SS,mmm` (a `.` before the milliseconds is also
/// written by some tools), in milliseconds.
fn srt_time(text: &str) -> Option<u64> {
    let (clock, millis) = text.split_once([',', '.'])?;
    let mut fields = clock.split(':');
    let (Some(h), Some(m), Some(s), None) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return None;
    };
    let digits = |v: &str, min: usize, max: usize| {
        (min..=max).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit())
    };
    if !digits(h, 1, 3) || !digits(m, 2, 2) || !digits(s, 2, 2) || !digits(millis, 3, 3) {
        return None;
    }
    let (h, m, s, ms): (u64, u64, u64, u64) = (
        h.parse().ok()?,
        m.parse().ok()?,
        s.parse().ok()?,
        millis.parse().ok()?,
    );
    if m > 59 || s > 59 {
        return None;
    }
    let total = h * 3_600_000 + m * 60_000 + s * 1000 + ms;
    (total <= MAX_TIME_MS).then_some(total)
}

/// A WebVTT time, `HH:MM:SS.mmm`.
fn vtt_time(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

/// The SRT timing line `start --> end`, with nothing after the end time.
fn timing(line: &str) -> Option<(u64, u64)> {
    let (start, end) = line.split_once("-->")?;
    let (start, end) = (srt_time(start.trim())?, srt_time(end.trim())?);
    (end >= start).then_some((start, end))
}

/// `line` without its `{\...}` override tags; an unclosed one is text.
fn without_overrides(line: &str) -> std::borrow::Cow<'_, str> {
    if !line.contains("{\\") {
        return std::borrow::Cow::Borrowed(line);
    }
    let mut kept = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("{\\") {
        let Some(close) = rest[at..].find('}') else {
            break;
        };
        kept.push_str(&rest[..at]);
        rest = &rest[at + close + 1..];
    }
    kept.push_str(rest);
    std::borrow::Cow::Owned(kept)
}

/// One line of cue text as WebVTT cue text.
fn cue_text(line: &str, out: &mut String) -> Result<(), SubtitleError> {
    if line.contains("-->") {
        return Err(SubtitleError::Malformed("cue text holds a timing arrow"));
    }
    let line = without_overrides(line);
    let mut rest = line.as_ref();
    while let Some(at) = rest.find(['<', '>', '&']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with('<') {
            if let Some(close) = rest.find('>') {
                let tag = rest[1..close].trim().to_ascii_lowercase();
                match tag.as_str() {
                    "i" | "/i" | "b" | "/b" | "u" | "/u" => {
                        out.push('<');
                        out.push_str(&tag);
                        out.push('>');
                        rest = &rest[close + 1..];
                        continue;
                    }
                    "/font" => {
                        rest = &rest[close + 1..];
                        continue;
                    }
                    _ if tag.starts_with("font ") => {
                        rest = &rest[close + 1..];
                        continue;
                    }
                    _ => {}
                }
            }
        }
        out.push_str(match rest.as_bytes()[0] {
            b'<' => "&lt;",
            b'>' => "&gt;",
            _ => "&amp;",
        });
        rest = &rest[1..];
    }
    out.push_str(rest);
    Ok(())
}

/// Convert one SRT track to WebVTT (playback §5.4). An empty track is an
/// empty WebVTT document; anything else must be one well-formed cue per
/// block: an optional number, the timing line, then its text.
pub fn srt_to_webvtt(bytes: &[u8]) -> Result<String, SubtitleError> {
    if bytes.len() > MAX_SUBTITLE_BYTES {
        return Err(SubtitleError::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| SubtitleError::Malformed("not UTF-8"))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.contains('\0') {
        return Err(SubtitleError::Malformed("a NUL byte"));
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::from("WEBVTT\n\n");
    let mut lines = normalized.lines().map(str::trim_end).peekable();
    loop {
        // Blank lines separate blocks.
        while lines.next_if(|line| line.is_empty()).is_some() {}
        let Some(first) = lines.next() else {
            break;
        };
        let timing_line = if !first.is_empty() && first.bytes().all(|b| b.is_ascii_digit()) {
            lines
                .next()
                .ok_or(SubtitleError::Malformed("a cue number without timing"))?
        } else {
            first
        };
        let (start, end) =
            timing(timing_line).ok_or(SubtitleError::Malformed("a cue without valid timing"))?;
        let mut cue = String::new();
        cue.push_str(&vtt_time(start));
        cue.push_str(" --> ");
        cue.push_str(&vtt_time(end));
        cue.push('\n');
        while let Some(line) = lines.next_if(|line| !line.is_empty()) {
            cue_text(line, &mut cue)?;
            cue.push('\n');
        }
        cue.push('\n');
        // A zero-length cue shows nothing: checked, then dropped.
        if end > start {
            out.push_str(&cue);
        }
        if out.len() > MAX_SUBTITLE_BYTES {
            return Err(SubtitleError::TooLarge);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srt_becomes_webvtt_cue_for_cue() {
        let srt = "\u{feff}1\r\n00:00:01,000 --> 00:00:03,500\r\n<i>Hello</i> & <font color=\"red\">you</font>\r\n\r\n2\r\n01:02:03,004 --> 01:02:05,000\r\nTwo\r\nlines < here >\r\n\r\n\r\n00:10:00.000 --> 00:10:01.000\r\nno number\r\n";
        assert_eq!(
            srt_to_webvtt(srt.as_bytes()).expect("converted"),
            "WEBVTT\n\n\
             00:00:01.000 --> 00:00:03.500\n<i>Hello</i> &amp; you\n\n\
             01:02:03.004 --> 01:02:05.000\nTwo\nlines &lt; here &gt;\n\n\
             00:10:00.000 --> 00:10:01.000\nno number\n\n"
        );
        assert_eq!(srt_to_webvtt(b"").expect("empty"), "WEBVTT\n\n");
        assert_eq!(srt_to_webvtt(b"\n\n").expect("blank"), "WEBVTT\n\n");
        // Override tags are dropped, an unclosed brace is text, and a
        // zero-length cue is dropped.
        assert_eq!(
            srt_to_webvtt(
                b"1\n00:00:01,000 --> 00:00:02,000\n{\\an8}Top {\\i1}line{\\i0} {kept\n\n\
                  2\n00:00:03,000 --> 00:00:03,000\nnever shown\n"
            )
            .expect("converted"),
            "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nTop line {kept\n\n"
        );
        // A cue with no text is still a cue.
        assert_eq!(
            srt_to_webvtt(b"1\n00:00:01,000 --> 00:00:02,000\n").expect("empty cue"),
            "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\n\n"
        );
    }

    #[test]
    fn anything_not_srt_or_over_the_bound_is_refused() {
        for bad in [
            &b"1\nnot a timing line\ntext\n"[..],
            b"00:00:02,000 --> 00:00:01,000\nbackwards\n",
            b"00:00:01,000 --> 00:00:02,000 X1:10 X2:20\ntext\n",
            b"00:61:00,000 --> 00:62:00,000\ntext\n",
            b"00:00:01,00 --> 00:00:02,000\ntext\n",
            b"00:00:01,000 --> 00:00:02,000\na --> b\n",
            b"7\n",
            b"\xff\xfe\n",
            b"00:00:01,000 --> 00:00:02,000\n\0\n",
            b"WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nalready vtt\n",
        ] {
            assert!(
                matches!(srt_to_webvtt(bad), Err(SubtitleError::Malformed(_))),
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
        let big = vec![b'\n'; MAX_SUBTITLE_BYTES + 1];
        assert_eq!(srt_to_webvtt(&big), Err(SubtitleError::TooLarge));
        // Escaping can grow the text past the bound: refused, not cut.
        let mut grown = String::new();
        let line = "&".repeat(1000);
        let mut n = 0;
        while grown.len() + 1100 < MAX_SUBTITLE_BYTES {
            grown.push_str(&format!(
                "00:00:{:02},000 --> 00:00:{:02},500\n{line}\n\n",
                n % 60,
                n % 60
            ));
            n += 1;
        }
        assert!(grown.len() <= MAX_SUBTITLE_BYTES);
        assert_eq!(
            srt_to_webvtt(grown.as_bytes()),
            Err(SubtitleError::TooLarge)
        );
    }
}
