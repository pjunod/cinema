//! A fragmented init describes no samples: `trun` times every one of them.
//!
//! FFmpeg's `delay_moov` still leaves a PCM track one `stts` run counting the
//! sound it had buffered when it wrote the `moov`. That count follows where
//! the generation started, so two generations of one film would describe
//! themselves differently. Other codecs leave the table empty.

use super::{be_u32, children, shrink_box, BoxAt, Child, Fmp4Error, Init, TrackKind};

/// Empty each track's `stts` where the track's other tables hold no sample.
/// A progressive file, or a table that does describe samples, is untouched.
pub(crate) fn clear_unused_sample_times(init: &mut Init) -> Result<(), Fmp4Error> {
    // Like every other init mutator here: no parsed sound track, nothing to do.
    if !init.tracks.iter().any(|t| t.kind == TrackKind::Audio) {
        return Ok(());
    }
    let bytes = &init.bytes;
    let Some(moov) = child(bytes, 0, bytes.len(), b"moov")? else {
        return Ok(());
    };
    if child(bytes, moov.1, moov.2, b"mvex")?.is_none() {
        return Ok(());
    }
    let mut unused = Vec::new();
    for trak in within(bytes, moov.1, moov.2)? {
        if trak.0.kind() != b"trak" {
            continue;
        }
        let mut path = vec![moov, trak];
        for kind in [b"mdia", b"minf", b"stbl", b"stts"] {
            let (_, start, end) = path[path.len() - 1];
            let Some(next) = child(bytes, start, end, kind)? else {
                break;
            };
            path.push(next);
        }
        let [.., stbl, stts] = path[..] else { continue };
        if stts.0.kind() == b"stts" && holds_no_sample(bytes, stbl)? && count_at(bytes, stts, 4) > 0
        {
            unused.push(path);
        }
    }
    // Last first, so the earlier tracks' offsets still hold.
    for path in unused.into_iter().rev() {
        let (_, start, end) = path[path.len() - 1];
        // What remains is version and flags, then a zero entry count.
        init.bytes.splice(start + 4..end, [0; 4]);
        for (header, payload, _) in path {
            let at = BoxAt {
                start: payload - header.header_len,
                header_len: header.header_len,
            };
            shrink_box(&mut init.bytes, at, end - start - 8)?;
        }
    }
    Ok(())
}

/// `stsz` counts the samples and `stsc`/`stco` place them; all three are empty.
fn holds_no_sample(bytes: &[u8], stbl: Child) -> Result<bool, Fmp4Error> {
    for (kind, count) in [(b"stsz", 8), (b"stsc", 4), (b"stco", 4)] {
        let Some(table) = child(bytes, stbl.1, stbl.2, kind)? else {
            return Ok(false);
        };
        if table.2 - table.1 < count + 4 || count_at(bytes, table, count) != 0 {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The count `offset` bytes into a table, or zero where it has no room for one.
fn count_at(bytes: &[u8], table: Child, offset: usize) -> u32 {
    if table.2 - table.1 < offset + 4 {
        return 0;
    }
    be_u32(bytes, table.1 + offset)
}

fn child(
    bytes: &[u8],
    start: usize,
    end: usize,
    kind: &[u8; 4],
) -> Result<Option<Child>, Fmp4Error> {
    Ok(within(bytes, start, end)?
        .into_iter()
        .find(|found| found.0.kind() == kind))
}

/// The child boxes of `start..end`, at their offsets in `bytes`.
fn within(bytes: &[u8], start: usize, end: usize) -> Result<Vec<Child>, Fmp4Error> {
    Ok(children(&bytes[start..end])?
        .into_iter()
        .map(|(header, from, to)| (header, start + from, start + to))
        .collect())
}

#[cfg(test)]
#[path = "empty_sample_table_tests.rs"]
mod tests;
