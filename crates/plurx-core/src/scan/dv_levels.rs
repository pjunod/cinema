//! Which Dolby Vision display-metadata levels a title carries anywhere, and
//! whether it is a CM v4.0 grade — the "In the file" row of Playback info.
//!
//! A reporter, nothing more. It is recorded by its own background pass into
//! its own probe-document key, never into [`super::dv_title::DvTitleStats`]:
//! that document is hashed into the display-target identity and owned by the
//! title scanner, and a fact that only describes the title must not be able
//! to move either. No playback decision reads this record.
//!
//! The key is an application graft (`plurx_` root key), so an ordinary probe
//! republish replaces the document without it, and the size/mtime fence on
//! the graft refuses a write for a source that changed under the pass.
//!
//! The same pass also builds the title's Level 5 active-area outcome
//! (`super::dv_active_area`). That is stored in its own replicated table,
//! written in the same fenced publication as this graft, and never in the
//! probe document.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

pub const PROBE_FIELD: &str = "plurx_dv_levels_v1";
pub const SCHEMA: u32 = 1;
/// The RPU parser revision a record was read with. Revision 1 (records with
/// no `parser` field) refused any RPU carrying an extension level it had no
/// type for — a CM4+ level such as L15 or L18, or an extended L11 — so such
/// RPUs counted as `unparsed` and added no level. Revision 2 keeps them
/// (`vendor/dolby_vision/PLURX-PATCH.md`, patch 6). Revision 3 reads the same
/// levels and also records the title's Level 5 active-area outcome
/// (`super::dv_active_area`, the `dv_active_area` table) in the same
/// publication, so every record from an earlier revision is read again: see
/// [`needs_read_sql`].
pub const PARSER: u32 = 3;

fn legacy_parser() -> u32 {
    1
}
/// The largest RPU NAL the pass parses; the processing contract bounds an
/// RPU to the same size.
const MAX_RPU_NAL: usize = 4098;

/// The stored record. `Recorded` lists every level seen in at least one
/// parsed RPU; `Unreadable` stops the pass retrying a source it cannot read
/// and still renders as "Unavailable".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum DvLevelsRecord {
    Recorded {
        schema: u32,
        /// Extension-metadata level numbers, ascending, whether or not plurx
        /// has a reading for the level.
        levels: Vec<u8>,
        /// The subset of `levels` seen in a block plurx's parser keeps
        /// verbatim because it has no typed reading for it: an unknown level
        /// number, or a known one in a shape its reading cannot carry (an
        /// extended L11). Ascending. Never interpreted, only reported.
        #[serde(default)]
        untyped: Vec<u8>,
        /// A CM v4.0 grade: some RPU carries CM v4.0 display metadata (L254).
        cm_v40: bool,
        /// RPUs parsed; a recorded title always has at least one.
        rpus: u64,
        /// RPUs the parser refused. They add no level.
        unparsed: u64,
        /// [`PARSER`] when recorded; 1 for a record that predates the field.
        #[serde(default = "legacy_parser")]
        parser: u32,
    },
    Unreadable {
        schema: u32,
        /// [`PARSER`] when recorded; 1 for a record that predates the field.
        #[serde(default = "legacy_parser")]
        parser: u32,
        /// Bounded, for an operator; never shown to a viewer.
        reason: String,
    },
}

/// The title's levels as the reporter uses them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DvTitleLevels {
    pub levels: BTreeSet<u8>,
    /// Levels seen only or also in blocks plurx has no reading for; a subset
    /// of `levels`.
    pub untyped: BTreeSet<u8>,
    pub cm_v40: bool,
}

impl DvLevelsRecord {
    pub fn unreadable(reason: impl Into<String>) -> Self {
        let mut reason: String = reason.into();
        reason.retain(|c| !c.is_control());
        if reason.len() > 256 {
            let mut end = 256;
            while !reason.is_char_boundary(end) {
                end -= 1;
            }
            reason.truncate(end);
        }
        Self::Unreadable {
            schema: SCHEMA,
            parser: PARSER,
            reason,
        }
    }

    /// Whether the record is one the pass could have written. A record that
    /// is not is treated as absent, never as "no levels".
    fn well_formed(&self) -> bool {
        match self {
            Self::Recorded {
                schema,
                levels,
                untyped,
                rpus,
                unparsed,
                parser,
                ..
            } => {
                *schema == SCHEMA
                    && *parser >= 1
                    && *rpus > 0
                    && unparsed <= rpus
                    && !levels.is_empty()
                    && levels.windows(2).all(|pair| pair[0] < pair[1])
                    && untyped.windows(2).all(|pair| pair[0] < pair[1])
                    && untyped
                        .iter()
                        .all(|level| levels.binary_search(level).is_ok())
            }
            Self::Unreadable {
                schema,
                parser,
                reason,
            } => *schema == SCHEMA && *parser >= 1 && reason.len() <= 256,
        }
    }

    /// The record in a probe document; `None` when absent, malformed or from
    /// another schema.
    pub fn from_probe_json(document: &str) -> Option<Self> {
        let document: serde_json::Value = serde_json::from_str(document).ok()?;
        Self::from_probe_value(&document)
    }

    pub fn from_probe_value(document: &serde_json::Value) -> Option<Self> {
        let record: Self = serde_json::from_value(document.get(PROBE_FIELD)?.clone()).ok()?;
        record.well_formed().then_some(record)
    }

    /// The levels a recorded title carries; `None` for an unreadable one.
    pub fn title_levels(&self) -> Option<DvTitleLevels> {
        match self {
            Self::Recorded {
                levels,
                untyped,
                cm_v40,
                ..
            } => Some(DvTitleLevels {
                levels: levels.iter().copied().collect(),
                untyped: untyped.iter().copied().collect(),
                cm_v40: *cm_v40,
            }),
            Self::Unreadable { .. } => None,
        }
    }
}

/// The levels job's dedupe key for one source revision, naming the
/// [`PARSER`] revision it reads with. Dedupe covers active jobs only: demand
/// comes from [`needs_read_sql`], so a source whose record is still from an
/// earlier parser is enqueued again after any succeeded job. During a rolling
/// upgrade an older node may run such a job and record its own revision; the
/// record stays selected and is read again once a current node takes it.
pub fn job_key(file_id: i64, size: i64, mtime: i64) -> String {
    format!("dv-levels-v1:{file_id}:{size}:{mtime}:parser{PARSER}")
}

/// An SQLite predicate over the probe-document expression `$probe` (a string
/// literal): the levels pass should read this source. True when there is no
/// record, and when the record is from an earlier [`PARSER`]: revision 3
/// adds the active-area outcome, which no earlier read recorded, so every
/// older record is read again whatever it found.
///
/// The candidate page, the enqueue demand check and both stores' graft fence
/// use this one predicate, so a stale record is replaced under the same
/// fence that keeps a fresh one from being overwritten. A macro so the
/// background-job SQL, a `concat!` constant, can use it; the `3` is pinned
/// to [`PARSER`] by a test.
macro_rules! needs_read_sql {
    ($probe:literal) => {
        concat!(
            "(json_type(",
            $probe,
            ",'$.plurx_dv_levels_v1') IS NULL OR ",
            "COALESCE(json_extract(",
            $probe,
            ",'$.plurx_dv_levels_v1.parser'),1) < 3)"
        )
    };
}
pub(crate) use needs_read_sql;

/// Whether the levels pass reads `file` at all: a probed HEVC Dolby Vision
/// source of profile 5, 7 or 8 with an RPU. The same facts as the candidate
/// page, the enqueue demand check and the publication fence, which test the
/// columns these are loaded from. Anything else never gets a levels record
/// or an active-area outcome.
pub fn reads(file: &crate::domain::MediaFile) -> bool {
    file.probed
        && file.video_codec.as_deref() == Some("hevc")
        && matches!(file.dolby_vision.profile, Some(5 | 7 | 8))
        && file.dolby_vision.rpu_present == Some(true)
}

/// The recorded levels in a probe document, for a reporter; `None` when the
/// pass has not read the title, could not, or the record is malformed.
pub fn title_levels_from_probe(document: Option<&str>) -> Option<DvTitleLevels> {
    DvLevelsRecord::from_probe_json(document?)?.title_levels()
}

/// Folds every RPU of a title into the level set.
#[derive(Debug, Default)]
pub struct DvLevelsAccumulator {
    levels: BTreeSet<u8>,
    untyped: BTreeSet<u8>,
    cm_v40: bool,
    rpus: u64,
    unparsed: u64,
}

impl DvLevelsAccumulator {
    /// One HEVC NAL unit, header included. Anything other than an RPU
    /// (UNSPEC62) is ignored.
    pub fn observe_nal(&mut self, nal: &[u8]) {
        if nal.len() < 3 || (nal[0] >> 1) & 0x3f != 62 {
            return;
        }
        if nal.len() > MAX_RPU_NAL {
            self.rpus += 1;
            self.unparsed += 1;
            return;
        }
        self.rpus += 1;
        match dolby_vision::rpu::dovi_rpu::DoviRpu::parse_unspec62_nalu(nal) {
            Ok(rpu) => {
                if let Some(dm) = rpu.vdr_dm_data.as_ref() {
                    use dolby_vision::rpu::extension_metadata::blocks::ExtMetadataBlock;
                    use dolby_vision::rpu::extension_metadata::DmData;
                    use dolby_vision::rpu::extension_metadata::WithExtMetadataBlocks;
                    for data in [dm.cmv29_metadata.as_ref(), dm.cmv40_metadata.as_ref()]
                        .into_iter()
                        .flatten()
                    {
                        let blocks = match data {
                            DmData::V29(meta) => meta.blocks_ref(),
                            DmData::V40(meta) => {
                                self.cm_v40 = true;
                                meta.blocks_ref()
                            }
                        };
                        for block in blocks {
                            // The raw level number, known or not; a block the
                            // parser kept verbatim is also listed as untyped.
                            self.levels.insert(block.level());
                            if matches!(block, ExtMetadataBlock::Reserved(_)) {
                                self.untyped.insert(block.level());
                            }
                        }
                    }
                }
            }
            Err(_) => self.unparsed += 1,
        }
    }

    /// The record for a source read to its end. A title with no parsed RPU
    /// carrying display metadata has nothing to report, and says why.
    pub fn finish(self) -> DvLevelsRecord {
        if self.levels.is_empty() {
            return DvLevelsRecord::unreadable(if self.rpus == 0 {
                "no Dolby Vision RPU in the selected video stream"
            } else {
                "no parsable Dolby Vision display metadata in any RPU"
            });
        }
        DvLevelsRecord::Recorded {
            schema: SCHEMA,
            levels: self.levels.into_iter().collect(),
            untyped: self.untyped.into_iter().collect(),
            cm_v40: self.cm_v40,
            rpus: self.rpus,
            unparsed: self.unparsed,
            parser: PARSER,
        }
    }
}

/// Splits an Annex B byte stream into NAL units as it arrives, holding at
/// most one partial NAL between reads.
#[derive(Debug, Default)]
pub struct AnnexBSplitter {
    pending: Vec<u8>,
    /// The pending buffer holds a NAL whose start code has been seen.
    started: bool,
    /// Stream offset of `pending[0]`.
    consumed: u64,
    /// Stream offset of the pending NAL's first byte, after its start code.
    nal_start: u64,
}

impl AnnexBSplitter {
    /// Feeds bytes; calls `nal` for every NAL unit completed by them. A NAL
    /// longer than `max_held` is dropped as it streams (an RPU never is one),
    /// so a huge slice cannot grow the buffer without bound.
    pub fn push(&mut self, bytes: &[u8], max_held: usize, nal: &mut impl FnMut(&[u8])) {
        self.push_at(bytes, max_held, &mut |unit, _| nal(unit));
    }

    /// [`Self::push`], also giving each NAL's stream offset (its first byte
    /// after the start code), so a caller can tell which packet it was in.
    pub fn push_at(&mut self, bytes: &[u8], max_held: usize, nal: &mut impl FnMut(&[u8], u64)) {
        if bytes.is_empty() {
            return;
        }
        // A start code may straddle the previous read and this one.
        let mut search = self.pending.len().saturating_sub(3);
        self.pending.extend_from_slice(bytes);
        while let Some(offset) = find_start_code(&self.pending[search..]) {
            let code_at = search + offset;
            if self.started {
                emit(&self.pending[..code_at], self.nal_start, nal);
            }
            self.drop_front(code_at + 3);
            self.nal_start = self.consumed;
            self.started = true;
            search = 0;
        }
        if !self.started {
            // Garbage before the first start code: keep only a possible
            // partial start code.
            let keep = self.pending.len().min(2);
            self.drop_front(self.pending.len() - keep);
        } else if self.pending.len() > max_held {
            // Not an RPU; keep the tail that may begin the next start code.
            self.drop_front(self.pending.len() - 2);
            self.started = false;
        }
    }

    /// The final NAL at end of stream.
    pub fn finish(self, nal: &mut impl FnMut(&[u8])) {
        self.finish_at(&mut |unit, _| nal(unit));
    }

    /// [`Self::finish`] with the NAL's stream offset.
    pub fn finish_at(self, nal: &mut impl FnMut(&[u8], u64)) {
        if self.started {
            emit(&self.pending, self.nal_start, nal);
        }
    }

    fn drop_front(&mut self, count: usize) {
        self.pending.drain(..count);
        self.consumed += count as u64;
    }
}

fn find_start_code(bytes: &[u8]) -> Option<usize> {
    bytes.windows(3).position(|window| window == [0, 0, 1])
}

/// A four-byte start code leaves a trailing zero on the previous NAL, and
/// trailing zero bytes are never part of a NAL's payload.
fn emit(bytes: &[u8], start: u64, nal: &mut impl FnMut(&[u8], u64)) {
    let end = bytes
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(0, |i| i + 1);
    if end > 0 {
        nal(&bytes[..end], start);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dolby_vision::rpu::dovi_rpu::DoviRpu;
    use dolby_vision::rpu::extension_metadata::blocks::{
        ExtMetadataBlock, ExtMetadataBlockLevel2, ExtMetadataBlockLevel8,
    };
    use dolby_vision::rpu::extension_metadata::{CmV40DmData, DmData};

    const FIXTURE: &[u8] = include_bytes!("../../tests/fixtures/dv-runtime/p8-piecewise.nal");

    fn rpu(cm4: bool, extra: Vec<ExtMetadataBlock>) -> Vec<u8> {
        let mut rpu = DoviRpu::parse_unspec62_nalu(FIXTURE).expect("fixture");
        let dm = rpu.vdr_dm_data.as_mut().expect("display metadata");
        dm.remove_metadata_level(2);
        dm.remove_metadata_level(8);
        dm.remove_metadata_level(10);
        dm.cmv40_metadata = cm4.then(|| DmData::V40(CmV40DmData::new_with_l254_402()));
        for block in extra {
            dm.add_metadata_block(block).expect("block");
        }
        rpu.modified = true;
        rpu.write_hevc_unspec62_nalu().expect("RPU")
    }

    fn levels_of(nal: &[u8]) -> BTreeSet<u8> {
        let rpu = DoviRpu::parse_unspec62_nalu(nal).expect("parses");
        let dm = rpu.vdr_dm_data.expect("dm");
        (0..=255u8)
            .filter(|level| dm.get_block(*level).is_some())
            .collect()
    }

    fn annexb(nals: &[&[u8]]) -> Vec<u8> {
        let mut out = vec![0, 0, 0, 1, 0x40, 0x01, 0xaa]; // a VPS-shaped NAL first
        for nal in nals {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(nal);
        }
        out
    }

    #[test]
    fn nal_offsets_survive_any_read_split() {
        let first = rpu(false, vec![]);
        let second = rpu(true, vec![]);
        let stream = annexb(&[&first, &second]);
        // VPS-shaped NAL at 4, then each RPU after its four-byte start code.
        let expected = vec![4u64, 11, 11 + first.len() as u64 + 4];
        for chunk in [1usize, 2, 3, 7, stream.len()] {
            let mut splitter = AnnexBSplitter::default();
            let mut seen = Vec::new();
            for piece in stream.chunks(chunk) {
                splitter.push_at(piece, 1 << 20, &mut |nal, at| seen.push((at, nal.len())));
            }
            splitter.finish_at(&mut |nal, at| seen.push((at, nal.len())));
            let offsets: Vec<u64> = seen.iter().map(|(at, _)| *at).collect();
            assert_eq!(offsets, expected, "chunk {chunk}");
            assert_eq!(seen[1].1, first.len());
            assert_eq!(seen[2].1, second.len());
        }
    }

    #[test]
    fn the_union_of_every_rpu_is_recorded_with_its_cm_version() {
        let cm29 = rpu(
            false,
            vec![ExtMetadataBlock::Level2(ExtMetadataBlockLevel2 {
                target_max_pq: 2081,
                ..Default::default()
            })],
        );
        let cm40 = rpu(
            true,
            vec![ExtMetadataBlock::Level8(ExtMetadataBlockLevel8 {
                length: 13,
                target_display_index: 1,
                ..Default::default()
            })],
        );
        let mut accumulator = DvLevelsAccumulator::default();
        let mut splitter = AnnexBSplitter::default();
        let stream = annexb(&[&cm29, &cm40]);
        // One byte at a time: start codes split across reads still split.
        for byte in &stream {
            splitter.push(std::slice::from_ref(byte), 1 << 20, &mut |nal| {
                accumulator.observe_nal(nal)
            });
        }
        splitter.finish(&mut |nal| accumulator.observe_nal(nal));
        let mut expected = levels_of(&cm29);
        expected.extend(levels_of(&cm40));
        assert!(expected.contains(&2) && expected.contains(&8) && expected.contains(&254));
        let record = accumulator.finish();
        assert_eq!(
            record,
            DvLevelsRecord::Recorded {
                schema: SCHEMA,
                levels: expected.iter().copied().collect(),
                untyped: vec![],
                cm_v40: true,
                rpus: 2,
                unparsed: 0,
                parser: PARSER,
            }
        );
        let document = serde_json::json!({ PROBE_FIELD: record });
        assert_eq!(
            DvLevelsRecord::from_probe_json(&document.to_string()),
            Some(record.clone())
        );
        assert_eq!(
            record.title_levels(),
            Some(DvTitleLevels {
                levels: expected,
                untyped: BTreeSet::new(),
                cm_v40: true
            })
        );
    }

    #[test]
    fn a_cm29_title_is_not_v40_and_a_title_without_rpus_is_unreadable() {
        let mut accumulator = DvLevelsAccumulator::default();
        AnnexBSplitter::default().push(&annexb(&[&rpu(false, vec![])]), 1 << 20, &mut |nal| {
            accumulator.observe_nal(nal)
        });
        // The last NAL is only completed by finish; push alone parsed none.
        assert!(matches!(
            accumulator.finish(),
            DvLevelsRecord::Unreadable { .. }
        ));

        let mut accumulator = DvLevelsAccumulator::default();
        let mut splitter = AnnexBSplitter::default();
        splitter.push(&annexb(&[&rpu(false, vec![])]), 1 << 20, &mut |nal| {
            accumulator.observe_nal(nal)
        });
        splitter.finish(&mut |nal| accumulator.observe_nal(nal));
        let DvLevelsRecord::Recorded { cm_v40, levels, .. } = accumulator.finish() else {
            panic!("recorded");
        };
        assert!(!cm_v40 && !levels.contains(&254));

        let mut accumulator = DvLevelsAccumulator::default();
        accumulator.observe_nal(&[0x7c, 0x01, 0xff, 0xff]);
        assert_eq!(
            accumulator.finish(),
            DvLevelsRecord::Unreadable {
                schema: SCHEMA,
                parser: PARSER,
                reason: "no parsable Dolby Vision display metadata in any RPU".into()
            }
        );
    }

    #[test]
    fn an_oversized_nal_is_dropped_without_holding_it() {
        let rpu = rpu(false, vec![]);
        let mut stream = vec![0, 0, 1, 0x26, 0x01];
        stream.extend(std::iter::repeat_n(0x55, 10_000));
        stream.extend_from_slice(&[0, 0, 1]);
        stream.extend_from_slice(&rpu);
        let mut seen = Vec::new();
        let mut splitter = AnnexBSplitter::default();
        for chunk in stream.chunks(512) {
            splitter.push(chunk, 4096, &mut |nal| seen.push(nal.to_vec()));
            assert!(splitter.pending.len() <= 4096 + 512);
        }
        splitter.finish(&mut |nal| seen.push(nal.to_vec()));
        assert_eq!(seen, vec![rpu]);
    }

    /// Levels plurx has no reading for — synthetic L15, L18, an extended L11
    /// and level 200 — are recorded by number, listed as untyped, and leave
    /// the known levels exactly as they were. Before PLURX-PATCH 6 every such
    /// RPU counted as unparsed and added nothing.
    #[test]
    fn unknown_levels_are_recorded_by_number_beside_the_known_ones() {
        use crate::transcode::dv_ext_blocks::synthetic;
        let plain = rpu(true, vec![]);
        let mut known = DvLevelsAccumulator::default();
        known.observe_nal(&plain);
        let DvLevelsRecord::Recorded {
            levels: before,
            untyped,
            ..
        } = known.finish()
        else {
            panic!("recorded");
        };
        assert!(untyped.is_empty());

        let mut accumulator = DvLevelsAccumulator::default();
        for frame in 0..3 {
            accumulator.observe_nal(&synthetic::inject_nal(&plain, frame).expect("inject"));
        }
        let record = accumulator.finish();
        let DvLevelsRecord::Recorded {
            levels,
            untyped,
            rpus,
            unparsed,
            parser,
            cm_v40,
            ..
        } = record.clone()
        else {
            panic!("recorded");
        };
        assert_eq!((rpus, unparsed, parser, cm_v40), (3, 0, PARSER, true));
        assert_eq!(untyped, vec![11, 15, 18, synthetic::UNKNOWN_LEVEL]);
        let mut want: BTreeSet<u8> = before.iter().copied().collect();
        want.extend([11, 15, 18, synthetic::UNKNOWN_LEVEL]);
        assert_eq!(levels, want.into_iter().collect::<Vec<_>>());

        // It survives the probe document and reaches the reporter.
        let document = serde_json::json!({ PROBE_FIELD: record });
        let read = DvLevelsRecord::from_probe_value(&document).expect("well formed");
        assert_eq!(read, record);
        let title = read.title_levels().expect("levels");
        assert!(title.untyped.contains(&15) && title.levels.contains(&200));
    }

    /// The same, over the checked-in SYNTHETIC vectors' own RPUs.
    #[test]
    fn the_synthetic_vectors_record_their_unknown_levels() {
        for name in ["p81", "p7-fel"] {
            let path = format!(
                "{}/tests/fixtures/dv-synthetic/SYNTHETIC-cm4plus-{name}.mp4",
                env!("CARGO_MANIFEST_DIR")
            );
            let bytes = std::fs::read(path).expect("vector");
            let mut reader = crate::fmp4::FragmentReader::new();
            reader.push(&bytes);
            let mut init = None;
            let mut accumulator = DvLevelsAccumulator::default();
            while let Some(unit) = reader.next_unit().expect("fMP4") {
                match unit {
                    crate::fmp4::Unit::Init(i) => init = Some(i),
                    crate::fmp4::Unit::Fragment(f) => {
                        let init = init.as_ref().expect("init");
                        let video = init.video().expect("video");
                        let width = usize::from(video.nal_length_size);
                        for (_, sample) in f.samples_with_bytes(video.id) {
                            let mut sample = sample.expect("in mdat");
                            while sample.len() > width {
                                let len = sample[..width]
                                    .iter()
                                    .fold(0usize, |n, b| n << 8 | usize::from(*b));
                                accumulator.observe_nal(&sample[width..width + len]);
                                sample = &sample[width + len..];
                            }
                        }
                    }
                    crate::fmp4::Unit::Trailer => {}
                }
            }
            let DvLevelsRecord::Recorded {
                untyped, unparsed, ..
            } = accumulator.finish()
            else {
                panic!("{name}: recorded");
            };
            assert_eq!(unparsed, 0, "{name}");
            assert_eq!(untyped, vec![11, 15, 18, 200], "{name}");
        }
    }

    /// The SQL predicate's revision is [`PARSER`], and it selects every
    /// record from an earlier revision and none from the current one.
    #[test]
    fn the_reread_predicate_selects_every_record_from_an_earlier_parser() {
        let predicate = needs_read_sql!("doc");
        assert!(predicate.contains(&format!("< {PARSER})")), "{predicate}");
        assert!(predicate.contains(PROBE_FIELD));
        let conn = rusqlite::Connection::open_in_memory().expect("sqlite");
        let selects = |doc: serde_json::Value| -> bool {
            conn.query_row(
                &format!("SELECT {predicate} FROM (SELECT ?1 AS doc)"),
                [doc.to_string()],
                |row| row.get::<_, bool>(0),
            )
            .expect("query")
        };
        let v1_clean = serde_json::json!({"outcome":"recorded","schema":1,"levels":[1],"cm_v40":false,"rpus":4,"unparsed":0});
        let v1_refused = serde_json::json!({"outcome":"recorded","schema":1,"levels":[1],"cm_v40":false,"rpus":4,"unparsed":2});
        let v1_unreadable = serde_json::json!({"outcome":"unreadable","schema":1,"reason":"no parsable Dolby Vision display metadata in any RPU"});
        let revision = |record: &serde_json::Value, parser: u32| {
            let mut record = record.clone();
            record["parser"] = parser.into();
            serde_json::json!({ PROBE_FIELD: record })
        };
        assert!(selects(serde_json::json!({})));
        for record in [&v1_clean, &v1_refused, &v1_unreadable] {
            assert!(
                selects(serde_json::json!({ PROBE_FIELD: record })),
                "{record}"
            );
            assert!(selects(revision(record, 2)), "{record}");
            assert!(!selects(revision(record, PARSER)), "{record}");
        }
    }

    /// A record from before the `parser` and `untyped` fields still reads,
    /// as parser revision 1 with nothing untyped.
    #[test]
    fn a_record_from_before_the_parser_field_reads_as_revision_one() {
        let old = serde_json::json!({ PROBE_FIELD: {"outcome":"recorded","schema":1,"levels":[1,2,254],"cm_v40":true,"rpus":3,"unparsed":1}});
        let Some(DvLevelsRecord::Recorded {
            parser, untyped, ..
        }) = DvLevelsRecord::from_probe_value(&old)
        else {
            panic!("reads");
        };
        assert_eq!((parser, untyped), (1, vec![]));
    }

    #[test]
    fn malformed_or_foreign_records_read_as_absent() {
        for value in [
            serde_json::json!({"outcome":"recorded","schema":1,"levels":[],"cm_v40":false,"rpus":1,"unparsed":0}),
            serde_json::json!({"outcome":"recorded","schema":1,"levels":[2,1],"cm_v40":false,"rpus":1,"unparsed":0}),
            serde_json::json!({"outcome":"recorded","schema":2,"levels":[1],"cm_v40":false,"rpus":1,"unparsed":0}),
            serde_json::json!({"outcome":"recorded","schema":1,"levels":[1],"cm_v40":false,"rpus":0,"unparsed":0}),
            serde_json::json!({"outcome":"recorded","schema":1,"levels":[1],"cm_v40":false,"rpus":1,"unparsed":0,"extra":1}),
            // untyped must be an ascending subset of levels
            serde_json::json!({"outcome":"recorded","schema":1,"levels":[1,15],"untyped":[18],"cm_v40":true,"rpus":1,"unparsed":0,"parser":2}),
            serde_json::json!({"outcome":"recorded","schema":1,"levels":[1,15,18],"untyped":[18,15],"cm_v40":true,"rpus":1,"unparsed":0,"parser":2}),
        ] {
            let document = serde_json::json!({ PROBE_FIELD: value });
            assert_eq!(DvLevelsRecord::from_probe_value(&document), None, "{value}");
        }
        assert_eq!(DvLevelsRecord::from_probe_json("{}"), None);
        let unreadable = DvLevelsRecord::unreadable("x".repeat(300) + "\n");
        assert!(unreadable.well_formed());
        assert_eq!(unreadable.title_levels(), None);
    }
}
