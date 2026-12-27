//! Fail-closed, bounded proof of a source's HEVC decoder configuration.
//!
//! A proof is issued only by the caller after full-source completion and a
//! successful child exit. Missing/older proofs are never inferred from an
//! empty post-filter observation. The contract supports one VPS, SPS and
//! PPS, including identical repetitions, not configuration switches.
//!
//! The index pass proves it with [`Scan`], from the source's own packets
//! (`docs/streaming/HEVC-PACKET-CONFIGURATION-PROOF.md`), and the live copy's
//! range children inspect theirs with [`RangeTap`], and the M7 clip check
//! scans its clip's own bytes. Nothing reads FFmpeg's `trace_headers` log
//! any more, on any platform.
use serde::{Deserialize, Serialize};

mod range_tap;
mod scan;
pub use range_tap::RangeTap;
pub use scan::Scan;

/// The proof's evidence regime, part of every HEVC index identity. Revision 3
/// requires a packet scan on every platform. Revision 2 was shared by Unix
/// packet scans and Windows stderr traces, with no reader provenance on
/// portable proofs. Older indexes must be rebuilt before they can be admitted.
pub const REVISION: u32 = 3;
/// The generation of the reader used for a node-local refusal. It is not part
/// of [`REVISION`]. A refusal from an older generation is not a fact about the
/// source and is analysed again; generation 3 is [`Scan`]. Permits are never
/// stamped: a reader could only refuse wrongly, never permit.
pub const PARSER: u32 = 3;

/// Refusals that state a fact about the source's own HEVC configuration:
/// every read of the same object meets them again. Every other refusal is a
/// damaged read, a truncated stream or a parser limit.
const MISSING_EXTRADATA_CONFIGURATION: &str =
    "source extradata lacks a complete decoder configuration";
const PARAMETER_SETS_CHANGE: &str = "HEVC parameter sets change; immutable copy is unsafe";
const MULTILAYER_CONFIGURATION: &str = "multilayer HEVC configuration is not qualified for copy";
const UNPROVED_SLICE_CONFIGURATION: &str = "slice references an unproved decoder configuration";
const CONFIGURATION_REFUSALS: [&str; 4] = [
    MISSING_EXTRADATA_CONFIGURATION,
    PARAMETER_SETS_CHANGE,
    MULTILAYER_CONFIGURATION,
    UNPROVED_SLICE_CONFIGURATION,
];

/// FFmpeg messages that mean the pass read a damaged source and went on.
/// `-xerror` used to turn each of them into a non-zero exit; the index argv no
/// longer carries it, because the same flag also made the mp4 muxer's
/// correctable `Non-monotonic DTS` fatal. Without it a truncated or corrupt
/// packet is dropped and the pass exits 0 with a short but well-formed
/// index, so these are matched explicitly. None of them is a muxer message.
///
/// Wording by FFmpeg release (packaging's floor is 5.1; the fleet runs newer):
/// the mov demuxer's `Packet corrupt` is in `mov.c` and does not change; the
/// CLI's `corrupt input packet in stream N` is in every release (5.1 prefixes
/// the input url); a bitstream-filter failure reads `Error applying bitstream
/// filters to an output packet` (5.1/6.0) or `... to a packet` (6.1+), both
/// matched by the shared prefix; a non-EOF demux error reads `Error during
/// demuxing` or `Error retrieving a packet from demuxer` (7+) and, through
/// `print_error` up to 6.x, only `<input>: <strerror>`, so the two
/// `AVERROR_INVALIDDATA`/`EIO` strerror texts are matched as well. Checked
/// against 6.1 on a truncated fragmented MP4; the older wording is from the
/// release sources and is not exercised here.
const SOURCE_FAULTS: &[&str] = &[
    // Demuxer flagged the packet (truncated fragment, "partial file").
    "corrupt input packet",
    "Packet corrupt",
    // A bitstream filter could not take a packet, which is then dropped.
    "Error applying bitstream filters",
    // A demux error other than EOF, which ffmpeg otherwise treats as EOF.
    "Error during demuxing",
    "Error retrieving a packet from demuxer",
    "Invalid data found when processing input",
    "Input/output error",
];
/// What `filter_units` logs, at error level, for a NAL unit whose own header
/// does not parse, and which it then leaves out. The packet arrived, so this
/// is the video's content: every read of the same bytes says it again. The
/// line quotes the `Invalid data found` text as its reason, which alone is
/// ambiguous between a read and its content.
const CONTENT_FAULT: &str = "Failed to parse header of NALU";
const AMBIGUOUS_FAULT: &str = "Invalid data found when processing input";
/// The faults that end a live copy's range: the source's video read was
/// damaged or a packet was dropped before the tap or the canonical output.
/// The two strerror texts of [`SOURCE_FAULTS`] are left out: a live copy
/// also decodes audio to transcode it, and a decoder prints them for one bad
/// audio frame of a good source.
const READ_FAULTS: &[&str] = &[
    "corrupt input packet",
    "Packet corrupt",
    "Error applying bitstream filters",
    "Error during demuxing",
    "Error retrieving a packet from demuxer",
];
/// A line is searched whenever this many bytes are buffered, and again at its
/// end, so a message glued onto a long unterminated line is still seen.
const FAULT_CHUNK: usize = 1024;
/// What survives a mid-line search: longer than any marker, so one split
/// across two searches is still whole in the next.
const FAULT_KEEP: usize = 64;

/// Line-oriented, bounded scan of the child's stderr for [`SOURCE_FAULTS`].
/// It sees every byte. This is the only thing the index pass still reads
/// from FFmpeg's log: a substring search, so another thread's output glued
/// onto a line cannot hide a marker, and a hit can only fail a read, never
/// admit one.
#[derive(Debug)]
pub struct SourceFaults {
    line: Vec<u8>,
    fault: Option<&'static str>,
    content: Option<&'static str>,
    markers: &'static [&'static str],
}

impl Default for SourceFaults {
    fn default() -> Self {
        Self {
            line: Vec::new(),
            fault: None,
            content: None,
            markers: SOURCE_FAULTS,
        }
    }
}

impl SourceFaults {
    /// The scan of a live copy's range child: only [`READ_FAULTS`], the
    /// markers of a damaged or dropped video packet.
    pub fn for_live_copy() -> Self {
        Self {
            markers: READ_FAULTS,
            ..Self::default()
        }
    }

    /// The first FFmpeg message showing the pass read a damaged source.
    pub fn fault(&self) -> Option<&'static str> {
        self.fault.or(self.content)
    }

    /// The fault, when all the pass reported is content its video filter
    /// could not parse: no read or demux error, which could be why. The
    /// damage is then the file's own.
    pub fn content_fault(&self) -> Option<&'static str> {
        self.content.filter(|_| self.fault.is_none())
    }

    fn search(&mut self) {
        let text = String::from_utf8_lossy(&self.line);
        let content = text.contains(CONTENT_FAULT);
        self.fault = self
            .markers
            .iter()
            .copied()
            .find(|m| text.contains(m) && !(content && *m == AMBIGUOUS_FAULT));
        // Only the index pass's scan reads content: a live copy's leaves both
        // texts out.
        if content && self.markers.contains(&AMBIGUOUS_FAULT) {
            self.content = Some(CONTENT_FAULT);
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        if self.fault.is_some() {
            return;
        }
        for &byte in bytes {
            if byte == b'\n' || byte == b'\r' {
                self.search();
                self.line.clear();
            } else {
                self.line.push(byte);
                if self.line.len() >= FAULT_CHUNK {
                    self.search();
                    let keep = self.line.len() - FAULT_KEEP;
                    self.line.drain(..keep);
                }
            }
            if self.fault.is_some() {
                return;
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proof {
    pub revision: u32,
    pub source_object_version: String,
    /// Local stamps are meaningful only in their issuing node's namespace.
    #[serde(default)]
    pub source_node_id: String,
    /// Whole-source attestation, never the sampled source-cache digest.
    #[serde(default)]
    pub source_sha256: Option<String>,
    pub stream_index: u32,
    pub slices: u64,
    /// None means verified; a reason means this complete scan refused copy.
    pub refusal: Option<String>,
    /// The reader generation for a node-local refusal ([`PARSER`]).
    /// Zero preserves the stored form of permits and unstamped refusals.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub parser: u32,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

impl Proof {
    /// Requested heap capacity retained by this attestation, excluding its
    /// inline value.
    pub fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = self.source_object_version.capacity();
        bytes = bytes.checked_add(self.source_node_id.capacity())?;
        if let Some(digest) = &self.source_sha256 {
            bytes = bytes.checked_add(digest.capacity())?;
        }
        if let Some(refusal) = &self.refusal {
            bytes = bytes.checked_add(refusal.capacity())?;
        }
        Some(bytes)
    }

    /// Called only after authenticated blob/pipeline verification and a
    /// local full-source attestation using this proof revision's regime.
    pub fn bind_equivalent_source(&mut self, digest: &str, node: &str, object: &str) -> bool {
        if self.revision != REVISION
            || digest.len() != 64
            || !digest.bytes().all(|b| b.is_ascii_hexdigit())
            || self.source_sha256.as_deref() != Some(digest)
            || node.is_empty()
            || object.is_empty()
        {
            return false;
        }
        self.source_node_id = node.to_owned();
        self.source_object_version = object.to_owned();
        true
    }

    /// A current refusal is reusable for the same source, node and reader.
    pub fn current_on_node(&self, object: &str, node: &str) -> bool {
        !self.refusal_needs_reanalysis()
            && self.revision == REVISION
            && !object.is_empty()
            && !node.is_empty()
            && self.source_node_id == node
            && self.source_object_version == object
    }

    /// This proof's refusal, when the reader that wrote it can be trusted to
    /// have refused: a refusal from an older [`PARSER`] is not a fact about
    /// the source.
    pub fn current_refusal(&self) -> Option<&str> {
        self.refusal
            .as_deref()
            .filter(|_| !self.refusal_needs_reanalysis())
    }

    pub fn refusal_needs_reanalysis(&self) -> bool {
        self.refusal.is_some() && (self.parser < PARSER || self.revision != REVISION)
    }

    pub fn permits_on_node(&self, object: &str, node: &str) -> bool {
        self.current_on_node(object, node) && self.permits(object)
    }

    pub fn permits(&self, object_version: &str) -> bool {
        self.revision == REVISION
            && !object_version.is_empty()
            && self.source_object_version == object_version
            && self.slices > 0
            && self.refusal.is_none()
    }
}

/// One closed, inspected source packet. This is range-local evidence, never
/// a whole-source [`Proof`] or authorization to read or publish media.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PacketInspection {
    pub sequence: u64,
    pub slices: u64,
    pub configuration_sha256: String,
}

/// Inspection of the packets actually drained from one range child. A seeked
/// range can return this successfully without inspecting any preceding bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RangeInspection {
    pub packets: u64,
    pub slices: u64,
    pub configuration_sha256: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A complete permit for `object`, as the source tap's scan writes one.
    fn permit(object: &str) -> Proof {
        Proof {
            revision: REVISION,
            source_object_version: object.into(),
            source_node_id: String::new(),
            source_sha256: None,
            stream_index: 0,
            slices: 24,
            refusal: None,
            parser: 0,
        }
    }

    #[test]
    fn peer_proof_requires_full_digest_and_preserves_refusals() {
        let mut proof = permit("peer-object");
        proof.source_node_id = "peer".into();
        assert!(!proof.permits_on_node("peer-object", "local"));
        let digest = "a".repeat(64);
        assert!(!proof.bind_equivalent_source(&digest, "local", "local-object"));
        proof.source_sha256 = Some(digest.clone());
        assert!(!proof.bind_equivalent_source(&"b".repeat(64), "local", "local-object"));
        assert!(proof.bind_equivalent_source(&digest, "local", "local-object"));
        assert!(proof.permits_on_node("local-object", "local"));
        proof.refusal = Some("changed PPS".into());
        assert!(proof.bind_equivalent_source(&digest, "another", "another-object"));
        assert!(!proof.permits_on_node("another-object", "another"));
    }

    /// With `-xerror` gone, a damaged source is caught by message, and the
    /// muxer's correctable DTS warning is not mistaken for one.
    #[test]
    fn damaged_source_messages_are_faults_and_muxer_dts_is_not() {
        for text in [
            "[mov,mp4,m4a,3gp,3g2,mj2 @ 0x1] Packet corrupt (stream = 0, dts = 75328).\n",
            "[in#0/mov,mp4 @ 0x1] corrupt input packet in stream 0\n",
            "[vost#0:0/copy @ 0x1] Error applying bitstream filters to a packet\n",
            "[in#0/matroska @ 0x1] Error during demuxing: Invalid data\n",
            "in.mkv: Invalid data found when processing input\n",
            "in.mkv: Input/output error\n",
            "[out#0 @ 0x1] Error applying bitstream filters to an output packet for stream #0:0\n",
        ] {
            for split in [text.len(), 7] {
                let mut faults = SourceFaults::default();
                faults.feed(b"[hevc @ 0x1] an unrelated line\n");
                faults.feed(&text.as_bytes()[..split.min(text.len())]);
                faults.feed(&text.as_bytes()[split.min(text.len())..]);
                assert!(faults.fault().is_some(), "{text}");
            }
        }
        // A fault glued onto a long unterminated line is still found, even
        // when it straddles the mid-line search boundary.
        for pad in [FAULT_CHUNK - 5, FAULT_CHUNK + 40, 5 * FAULT_CHUNK + 3] {
            let mut faults = SourceFaults::default();
            faults.feed("x".repeat(pad).as_bytes());
            faults.feed(b"Packet corrupt (stream = 0, dts = 1).\n");
            assert!(faults.fault().is_some(), "pad {pad}");
        }
        let mut faults = SourceFaults::default();
        faults.feed(
            b"[mp4 @ 0x1] Non-monotonic DTS in output stream 0:0; previous: 2000, current: 672; changing to 2001.\n",
        );
        assert!(faults.fault().is_none());
        assert!(faults.content_fault().is_none());
    }

    /// Content the video filter could not parse is told from a damaged read,
    /// and any read or demux error in the same pass wins, in either order.
    #[test]
    fn unparsed_video_content_is_a_fault_of_the_file_unless_a_read_failed_too() {
        let unparsed = "[filter_units @ 0x5fee869bce80] Failed to parse header of NALU (type 16): \"Invalid data found when processing input\". Skipping NALU.\n";
        let scan = |texts: &[&str]| {
            let mut faults = SourceFaults::default();
            for text in texts {
                faults.feed(text.as_bytes());
            }
            faults
        };
        let faults = scan(&[unparsed, "frame= 1 fps=0\r", unparsed]);
        assert!(faults.fault().is_some());
        assert!(faults.content_fault().is_some());
        for read in [
            "in.mkv: Input/output error\n",
            "in.mkv: Invalid data found when processing input\n",
            "[in#0/matroska @ 0x1] Error during demuxing: Invalid data\n",
            "[in#0/mov,mp4 @ 0x1] corrupt input packet in stream 0\n",
        ] {
            for texts in [[unparsed, read], [read, unparsed]] {
                let faults = scan(&texts);
                assert!(faults.fault().is_some(), "{texts:?}");
                assert!(faults.content_fault().is_none(), "{texts:?}");
            }
        }
        // Another thread's read error glued onto the line still wins.
        let glued = unparsed.replace(". Skipping", ". in.mkv: Input/output error Skipping");
        assert!(scan(&[&glued]).content_fault().is_none());
        // A live copy's scan keeps leaving both texts out.
        let mut live = SourceFaults::for_live_copy();
        live.feed(unparsed.as_bytes());
        assert!(live.fault().is_none());
    }

    /// A node-local refusal written by an older reader is analysed again,
    /// never trusted wrongly. A stored proof without the field keeps its
    /// exact bytes.
    #[test]
    fn a_refusal_from_an_older_reader_is_analysed_again() {
        let stored = r#"{"revision":1,"source_object_version":"object","source_node_id":"node","source_sha256":null,"stream_index":0,"slices":10,"refusal":"source extradata lacks a complete decoder configuration"}"#;
        let old: Proof = serde_json::from_str(stored).expect("stored proof");
        assert_eq!(old.parser, 0);
        assert_eq!(serde_json::to_string(&old).expect("proof"), stored);
        assert!(!old.current_on_node("object", "node"));
        assert_eq!(old.current_refusal(), None);

        let mut permit = permit("object");
        permit.source_node_id = "node".into();
        assert!(permit.current_on_node("object", "node"));
        assert!(permit.permits_on_node("object", "node"));

        let mut proof = Scan::for_copy(false).finish("object".into(), 0);
        proof.source_node_id = "node".into();
        assert_eq!(proof.parser, PARSER);
        assert!(proof.refusal.is_some(), "a scan with no slice is refused");
        assert!(proof.current_on_node("object", "node"));
        assert_eq!(proof.current_refusal(), proof.refusal.as_deref());
    }
}
