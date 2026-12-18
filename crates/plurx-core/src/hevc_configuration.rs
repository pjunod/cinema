//! Fail-closed, bounded analysis of FFmpeg's pre-filter HEVC trace.
//!
//! A proof is issued only by the caller after full-source completion and a
//! successful child exit. Missing/older proofs are never inferred from an
//! empty post-filter observation. The initial contract supports one VPS,
//! SPS and PPS, including identical repetitions, not configuration switches.
use serde::{Deserialize, Serialize};

pub const REVISION: u32 = 1;
/// The generation of the trace reader used for a node-local refusal. It is not part
/// of [`REVISION`], which feeds every HEVC index identity: raising that would
/// re-index every HEVC file. Generation 2 reads trace lines glued onto another
/// thread's message and a promoting copy's in-band sets; generation 1 (absent
/// on stored proofs) dropped the first and refused the second, so its
/// refusals are not facts about the source and are analysed again. Its
/// permits stay valid: it could only refuse wrongly, never permit.
/// Generation 3 also reads the glued type field of a unit whose header was lost.
pub const PARSER: u32 = 3;
const MAX_LINE: usize = 8192;
const MAX_PARAMETER: usize = 65536;
/// What makes a stderr line part of the trace. The index child shares one
/// stderr with everything else FFmpeg prints, so only lines carrying this are
/// evidence; `parse` ignores the rest.
const TRACE_PREFIX: &[u8] = b"[trace_headers @ ";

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
    // trace_headers could not parse a packet, which is then dropped.
    "Error applying bitstream filters",
    // A demux error other than EOF, which ffmpeg otherwise treats as EOF.
    "Error during demuxing",
    "Error retrieving a packet from demuxer",
    "Invalid data found when processing input",
    "Input/output error",
];
/// A line is searched whenever this many bytes are buffered, and again at its
/// end, so a message glued onto a long unterminated trace line is still seen.
const FAULT_CHUNK: usize = 1024;
/// What survives a mid-line search: longer than any marker, so one split
/// across two searches is still whole in the next.
const FAULT_KEEP: usize = 64;

/// Line-oriented, bounded scan of all stderr for [`SOURCE_FAULTS`]. It sees
/// every byte, including after the trace has been refused.
#[derive(Default)]
struct FaultScan {
    line: Vec<u8>,
    fault: Option<&'static str>,
}

impl FaultScan {
    fn search(&mut self) {
        let text = String::from_utf8_lossy(&self.line);
        self.fault = SOURCE_FAULTS.iter().copied().find(|m| text.contains(m));
    }

    fn feed(&mut self, bytes: &[u8]) {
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

/// Streaming search of one line for anything that could be trace output:
/// the [`TRACE_PREFIX`], or a trace field's ` = <integer>`. FFmpeg omits the
/// prefix on a message that follows an unterminated one, so a field glued onto
/// a foreign line has only its value to show for itself. The tee banner
/// escapes every space and the progress line writes `q=-1.0`, so neither
/// carries the field form.
#[derive(Clone, Copy, Default)]
struct Evidence {
    prefix: usize,
    field: usize,
}

impl Evidence {
    /// Advance by one byte; true once either signature has been seen.
    fn advance(&mut self, byte: u8) -> bool {
        // `[` occurs only at the start of the prefix, so a mismatch can
        // restart only on `[` itself.
        self.prefix = if byte == TRACE_PREFIX[self.prefix] {
            self.prefix + 1
        } else if byte == TRACE_PREFIX[0] {
            1
        } else {
            0
        };
        let field_value = self.field == 3 && (byte.is_ascii_digit() || byte == b'-');
        self.field = match (self.field, byte) {
            (_, _) if field_value => 0,
            (1, b'=') | (3, b'=') => 2,
            (2, b' ') => 3,
            (_, b' ') => 1,
            _ => 0,
        };
        field_value || self.prefix == TRACE_PREFIX.len()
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

#[derive(Default)]
pub struct Trace {
    line: Vec<u8>,
    allow_authored_rpu_notice: bool,
    sets: [Option<Vec<u8>>; 3],
    ids: [Option<i64>; 3],
    parents: [Option<i64>; 3],
    section: Option<usize>,
    fields: Vec<u8>,
    id: Option<i64>,
    parent: Option<i64>,
    ended: bool,
    slice: bool,
    slice_reference: bool,
    slices: u64,
    packets: u64,
    packet_slices: u64,
    configuration_sha256: Option<String>,
    closed_packet: Option<PacketInspection>,
    /// Discarding the rest of an over-long line that is not trace output.
    skipping: bool,
    /// Search state across the bytes of the current over-long line, so trace
    /// content anywhere in it still fails closed.
    evidence: Evidence,
    refusal: Option<String>,
    faults: FaultScan,
    /// A copy whose filter builds its decoder configuration from the first
    /// packet's in-band parameter sets ([`Trace::for_copy`]).
    in_band_first: bool,
    /// The bit position of the last field of the current unit. Positions rise
    /// within a unit, so a fall means a unit header was lost.
    position: Option<i64>,
    /// Whether a unit header opened the fields that follow. A field straight
    /// after `Packet:` or `Extradata` belongs to a unit whose header was lost.
    unit_open: bool,
    /// The `forbidden_zero_bit` that opened a unit whose header line was lost,
    /// held until its `nal_unit_type` names the unit.
    inferring: Option<String>,
    /// The unit's type was recovered from a prefix-less bit-one field.
    inferred_glued_nal_type: bool,
    /// Whether the current parameter set took a field recovered from a
    /// prefix-less line. Text the file controls (a title in the header dump)
    /// can take that form, so a change it alone could cause is not a fact
    /// about the source's configuration.
    recovered: bool,
}

impl Trace {
    /// Inspect an M7-authored clip whose Dolby Vision RPU payloads are
    /// verified independently of FFmpeg's decoder-configuration trace.
    pub fn for_m7_authored_clip() -> Self {
        Self {
            allow_authored_rpu_notice: true,
            ..Self::default()
        }
    }

    /// The trace of a copy. A copy that promotes its parameter sets
    /// (`hevc_mp4toannexb,extract_extradata`) writes the decoder configuration
    /// the first packet carries in band, so its source may have no parameter
    /// sets in extradata: they must then arrive in a packet before its first
    /// slice, and every later repetition must still be identical. Any other
    /// copy ships the source's own record, which must be complete.
    pub fn for_copy(promotes_parameter_sets: bool) -> Self {
        Self {
            in_band_first: promotes_parameter_sets,
            ..Self::default()
        }
    }

    /// The first FFmpeg message showing the pass read a damaged source, if
    /// any. Independent of the trace verdict: the caller refuses the index.
    pub fn source_fault(&self) -> Option<&'static str> {
        self.faults.fault
    }

    /// The latched refusal, once any line refused the trace. Packets are no
    /// longer emitted after it, so a streaming reader that waits for them
    /// must end on this instead.
    pub fn refusal(&self) -> Option<&str> {
        self.refusal.as_deref()
    }

    /// Whether the latched refusal is a fact about the source's HEVC
    /// configuration, which another read would meet again, read from an
    /// undamaged stream. A damaged read, a truncated stream or a parser
    /// limit is not one.
    pub fn refused_configuration(&self) -> bool {
        self.faults.fault.is_none()
            && self
                .refusal
                .as_deref()
                .is_some_and(|reason| CONFIGURATION_REFUSALS.contains(&reason))
    }

    fn reject(&mut self, reason: &str) {
        if self.refusal.is_none() {
            self.refusal = Some(reason.to_owned());
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.feed_with_packets(bytes, |_| {});
    }

    /// Emits a packet only after the following packet header closes all of its
    /// slice/parameter sections. No unbounded event queue is retained.
    pub fn feed_with_packets(&mut self, bytes: &[u8], mut emit: impl FnMut(PacketInspection)) {
        self.faults.feed(bytes);
        // A rejection is terminal: keep draining stderr, but bound parsing work.
        if self.refusal.is_some() {
            return;
        }
        for &byte in bytes {
            // FFmpeg ends its progress line with `\r`; it is a line of its own,
            // not a prefix of whatever is printed next.
            if byte == b'\n' || byte == b'\r' {
                if self.skipping {
                    self.skipping = false;
                    self.evidence = Evidence::default();
                    continue;
                }
                let line = std::mem::take(&mut self.line);
                match std::str::from_utf8(&line) {
                    Ok(line) => {
                        self.parse(line);
                        if let Some(packet) = self.closed_packet.take() {
                            emit(packet);
                        }
                    }
                    Err(_) => self.reject("invalid trace encoding"),
                }
            } else if self.skipping {
                if self.evidence.advance(byte) {
                    self.reject("trace line exceeds the parser limit");
                    return;
                }
            } else if self.line.len() < MAX_LINE {
                self.line.push(byte);
            } else {
                // The bound protects parsing work, and only trace lines are
                // parsed. An over-long line that could carry trace output is
                // still refused; any other one -- FFmpeg's own output banner names
                // every tee slave, one per subtitle track -- is not evidence
                // either way, so it is dropped unbuffered instead of refusing
                // the source.
                let mut evidence = Evidence::default();
                let found = self
                    .line
                    .iter()
                    .chain(std::iter::once(&byte))
                    .any(|&byte| evidence.advance(byte));
                if found {
                    self.reject("trace line exceeds the parser limit");
                    return;
                }
                self.line.clear();
                self.skipping = true;
                self.evidence = evidence;
            }
        }
    }

    fn end_section(&mut self) {
        if self.inferred_glued_nal_type && self.position.is_some_and(|position| position < 13) {
            self.reject("incomplete inferred trace NAL header");
        }
        if self.slice && !self.slice_reference {
            self.reject("slice has no parsed PPS reference");
        }
        self.slice = false;
        self.slice_reference = false;
        if let Some(kind) = self.section.take() {
            if self.id.is_none() || !self.ended || (kind > 0 && self.parent.is_none()) {
                self.reject("incomplete parameter-set trace");
            } else if let Some(previous) = &self.sets[kind] {
                if previous != &self.fields {
                    self.reject(if self.recovered {
                        "a glued trace line changed a parameter set"
                    } else {
                        PARAMETER_SETS_CHANGE
                    });
                }
            } else {
                self.sets[kind] = Some(std::mem::take(&mut self.fields));
                self.ids[kind] = self.id;
                self.parents[kind] = self.parent;
            }
        }
        self.fields.clear();
        self.id = None;
        self.parent = None;
        self.ended = false;
        self.recovered = false;
    }

    fn parse(&mut self, line: &str) {
        let Some((_, line)) = line.split_once("[trace_headers @ ") else {
            self.parse_unprefixed(line);
            return;
        };
        let Some((_, line)) = line.split_once("] ") else {
            self.reject("unrecognized trace prefix");
            return;
        };
        let line = line.trim();
        if self.allow_authored_rpu_notice
            && line
                .strip_prefix("Decomposition unimplemented for unit ")
                .and_then(|unit| unit.strip_suffix(" (type 62)."))
                .is_some_and(|unit| {
                    !unit.is_empty() && unit.bytes().all(|byte| byte.is_ascii_digit())
                })
        {
            return;
        }
        if !line.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            self.header(line);
            return;
        }
        self.field(line);
    }

    /// A unit header, `Packet:` or `Extradata` line.
    fn header(&mut self, line: &str) {
        if self.inferring.take().is_some() {
            self.reject("trace unit header lost");
        }
        {
            self.end_section();
            self.position = None;
            self.inferred_glued_nal_type = false;
            self.unit_open = !line.starts_with("Packet:") && line != "Extradata";
            if line.starts_with("Packet:") {
                if !self.in_band_first && self.sets.iter().any(Option::is_none) {
                    self.reject(MISSING_EXTRADATA_CONFIGURATION);
                }
                self.close_packet();
                self.packets += 1;
                self.packet_slices = 0;
            } else if !matches!(
                line,
                "Extradata"
                    | "Video Parameter Set"
                    | "Sequence Parameter Set"
                    | "Picture Parameter Set"
                    | "Slice Segment Header"
                    | "Access Unit Delimiter"
                    | "Prefix Supplemental Enhancement Information"
                    | "Suffix Supplemental Enhancement Information"
                    | "Active Parameter Sets"
                    | "Buffering Period"
                    | "Picture Timing"
                    | "Mastering Display Colour Volume"
                    | "Content Light Level Information"
                    | "User Data Unregistered"
                    | "User Data Registered ITU-T T.35"
                    | "Decoded Picture Hash"
                    | "Recovery Point"
                    | "Filler Data"
                    | "End of Sequence"
                    | "End of Bitstream"
            ) {
                self.reject("unrecognized or failed HEVC trace section");
            }
            self.section = match line {
                "Video Parameter Set" => Some(0),
                "Sequence Parameter Set" => Some(1),
                "Picture Parameter Set" => Some(2),
                _ => None,
            };
            self.slice = line == "Slice Segment Header";
        }
    }

    /// A trace line printed straight after another thread's unterminated
    /// message (FFmpeg's output header dump, written in pieces once a late
    /// audio encoder opens) loses its prefix and is glued onto that message.
    /// Dropped, it made the next repetition of an unchanged parameter set
    /// read as a change (Avatar 6751, 2026-11-27). A `Packet:` line or a
    /// trace field the line ends with, in their exact forms, is taken as that
    /// line; a lost unit header is rebuilt from the unit's own first fields
    /// (see [`Trace::field`]). Any other trace field inside a parameter set or
    /// slice fails the inspection, never the source's configuration. A line
    /// with neither form is not trace output.
    fn parse_unprefixed(&mut self, line: &str) {
        if let Some(packet) = glued_packet(line) {
            self.header(packet);
            return;
        }
        let mut evidence = Evidence::default();
        if !line.bytes().any(|byte| evidence.advance(byte)) {
            return;
        }
        let inside = self.section.is_some() || self.slice || self.inferring.is_some();
        if let Some((position, field)) = glued_field(line) {
            let nal_type =
                position == 1 && field.split_ascii_whitespace().nth(1) == Some("nal_unit_type");
            let infers_unit = nal_type && self.inferring.is_some();
            // The held bit-zero field opens this unit, even while position
            // still belongs to the previous unit. A second type must reach
            // field() too, including in a unit with no inspected payload.
            if position == 0
                || self.position.is_some_and(|last| position > last)
                || nal_type && (self.inferred_glued_nal_type || infers_unit)
            {
                self.field(field);
                self.inferred_glued_nal_type |= infers_unit;
                self.recovered |= self.section.is_some();
                return;
            }
        }
        if inside {
            self.reject("trace line lost its prefix");
        }
    }

    fn field(&mut self, line: &str) {
        let mut parts = line.split_whitespace();
        let Ok(position) = parts.next().unwrap_or_default().parse::<i64>() else {
            self.reject("malformed trace field");
            return;
        };
        if self.inferred_glued_nal_type
            && self.inferring.is_none()
            && position == 1
            && parts.clone().next() == Some("nal_unit_type")
        {
            self.reject("duplicate type in a trace unit with a lost header");
            return;
        }
        if let Some(first) = self.inferring.take() {
            // The unit whose header was lost names itself in its second field.
            let unit = match (position, parts.clone().next(), line.rsplit_once(" = ")) {
                (1, Some("nal_unit_type"), Some((_, value))) => match value.parse::<i64>() {
                    Ok(32) => Some("Video Parameter Set"),
                    Ok(33) => Some("Sequence Parameter Set"),
                    Ok(34) => Some("Picture Parameter Set"),
                    Ok(0..=9 | 16..=21) => Some("Slice Segment Header"),
                    Ok(35) => Some("Access Unit Delimiter"),
                    Ok(36) => Some("End of Sequence"),
                    Ok(37) => Some("End of Bitstream"),
                    Ok(38) => Some("Filler Data"),
                    Ok(39) => Some("Prefix Supplemental Enhancement Information"),
                    Ok(40) => Some("Suffix Supplemental Enhancement Information"),
                    _ => None,
                },
                _ => None,
            };
            let Some(unit) = unit else {
                self.reject("trace unit header lost");
                return;
            };
            self.header(unit);
            self.field(&first);
        } else if !self.unit_open || self.position.is_some_and(|last| position < last) {
            // Every unit opens with its NAL header at bit zero.
            if position == 0 && parts.clone().next() == Some("forbidden_zero_bit") {
                self.inferring = Some(line.to_owned());
            } else {
                self.reject("trace unit header lost");
            }
            return;
        }
        let Some(name) = parts.next() else {
            self.reject("malformed trace field");
            return;
        };
        if self.inferred_glued_nal_type {
            let expected = match self.position {
                Some(1) => Some((7, "nuh_layer_id")),
                Some(7) => Some((13, "nuh_temporal_id_plus1")),
                _ => None,
            };
            if expected.is_some_and(|field| field != (position, name)) {
                self.reject("incomplete inferred trace NAL header");
                return;
            }
        }
        self.position = Some(position);
        let Some((_, value)) = line.rsplit_once(" = ") else {
            self.reject("malformed trace value");
            return;
        };
        let Ok(value) = value.parse::<i64>() else {
            self.reject("invalid trace value");
            return;
        };
        if (self.section.is_some() || self.slice) && name == "nuh_layer_id" && value != 0 {
            self.reject(MULTILAYER_CONFIGURATION);
        }
        if let Some(kind) = self.section {
            if self.fields.len() + name.len() + 32 > MAX_PARAMETER {
                self.reject("parameter set exceeds the parser limit");
                return;
            }
            self.fields.extend_from_slice(name.as_bytes());
            self.fields.push(0);
            self.fields.extend_from_slice(&value.to_le_bytes());
            match (kind, name) {
                (0, "vps_video_parameter_set_id")
                | (1, "sps_seq_parameter_set_id")
                | (2, "pps_pic_parameter_set_id") => self.id = Some(value),
                (1, "sps_video_parameter_set_id") | (2, "pps_seq_parameter_set_id") => {
                    self.parent = Some(value)
                }
                (_, "rbsp_stop_one_bit") if value == 1 => self.ended = true,
                _ => (),
            }
        }
        if self.slice && name == "slice_pic_parameter_set_id" {
            if self.sets.iter().any(Option::is_none)
                || self.ids[2] != Some(value)
                || self.parents[2] != self.ids[1]
                || self.parents[1] != self.ids[0]
            {
                self.reject(UNPROVED_SLICE_CONFIGURATION);
            }
            self.slice_reference = true;
            self.slices += 1;
            self.packet_slices += 1;
        }
    }

    /// The digest of the decoder configuration, once all of it is known: at
    /// the first packet for a complete record, or once the first packet's
    /// in-band parameter sets have been read for a promoting copy.
    fn seal_configuration(&mut self) {
        if self.configuration_sha256.is_none()
            && self.refusal.is_none()
            && self.sets.iter().all(Option::is_some)
        {
            use sha2::{Digest, Sha256};
            let mut digest = Sha256::new();
            digest.update(b"plurx.hevc-inspected-configuration.v1\0");
            for fields in self.sets.iter().flatten() {
                digest.update((fields.len() as u64).to_be_bytes());
                digest.update(fields);
            }
            self.configuration_sha256 = Some(format!("{:x}", digest.finalize()));
        }
    }

    fn close_packet(&mut self) {
        self.seal_configuration();
        if self.packets == 0 {
            return;
        }
        if self.packet_slices == 0 {
            self.reject("video packet has no inspected slices");
        }
        if self.refusal.is_none() {
            if let Some(configuration_sha256) = &self.configuration_sha256 {
                self.closed_packet = Some(PacketInspection {
                    sequence: self.packets - 1,
                    slices: self.packet_slices,
                    configuration_sha256: configuration_sha256.clone(),
                });
            }
        }
    }

    fn finish_input(&mut self) {
        if !self.line.is_empty() || self.skipping {
            self.reject("truncated trace line");
        }
        if self.inferring.take().is_some() {
            self.reject("trace unit header lost");
        }
        self.end_section();
        if self.slices == 0
            || self.packets == 0
            || self.packet_slices == 0
            || self.sets.iter().any(Option::is_none)
        {
            self.reject("no complete pre-filter HEVC configuration scan");
        }
        self.close_packet();
    }

    /// Close a drained range. The caller still checks successful child exit
    /// and matches packet sequence/clock/sample coverage. This method cannot
    /// mint a full-source proof, even when the range child exited at EOF.
    pub fn finish_range(
        mut self,
        mut emit: impl FnMut(PacketInspection),
    ) -> Result<RangeInspection, String> {
        self.finish_input();
        if let Some(reason) = self.refusal {
            return Err(reason);
        }
        if let Some(packet) = self.closed_packet.take() {
            emit(packet);
        }
        Ok(RangeInspection {
            packets: self.packets,
            slices: self.slices,
            configuration_sha256: self
                .configuration_sha256
                .ok_or_else(|| "missing inspected configuration".to_owned())?,
        })
    }

    pub fn finish(mut self, source_object_version: String, stream_index: u32) -> Proof {
        self.finish_input();
        let parser = if self.refusal.is_some() { PARSER } else { 0 };
        Proof {
            revision: REVISION,
            source_object_version,
            stream_index,
            source_node_id: String::new(),
            source_sha256: None,
            slices: self.slices,
            refusal: self.refusal,
            parser,
        }
    }
}

/// The `Packet:` line a prefix-less line ends with, in the form
/// `trace_headers` writes it: `Packet: <n> bytes` and then, each optional
/// and in this order, `, key frame`, `, corrupt`, `, pts <t>` or `, no pts`,
/// `, dts <t>` or `, no dts`, `, duration <d>` (left out when zero), and `.`.
fn glued_packet(line: &str) -> Option<&str> {
    let at = line.rfind("Packet: ")?;
    let packet = line[at..].trim_end();
    let (bytes, mut rest) = packet
        .strip_prefix("Packet: ")?
        .strip_suffix('.')?
        .split_once(" bytes")?;
    bytes.parse::<u64>().ok()?;
    for (fixed, numbered) in [
        (Some("key frame"), None),
        (Some("corrupt"), None),
        (Some("no pts"), Some("pts ")),
        (Some("no dts"), Some("dts ")),
        (None, Some("duration ")),
    ] {
        let Some(piece) = rest.strip_prefix(", ") else {
            break;
        };
        let (head, tail) = piece.split_at(piece.find(", ").unwrap_or(piece.len()));
        let taken = fixed == Some(head)
            || numbered.is_some_and(|name| {
                head.strip_prefix(name)
                    .is_some_and(|value| value.parse::<i64>().is_ok())
            });
        if taken {
            rest = tail;
        }
    }
    rest.is_empty().then_some(packet)
}

/// The one trace field a prefix-less line ends with, and its bit position.
/// CBS writes every field as `%-10d  %s%*s = %d`: the position fills the
/// twelve columns before the field name, digits then spaces, and the name,
/// bits and value follow as whole tokens. Those twelve columns find where the
/// field starts even when the foreign text it is glued onto ends in digits
/// (`IMDB : tt1757678` then `2448        scaling_list_delta_coeff…`).
fn glued_field(line: &str) -> Option<(i64, &str)> {
    const POSITION_COLUMNS: usize = 12;
    let line = line.trim_end();
    let tokens: Vec<(usize, &str)> = line
        .split_ascii_whitespace()
        .map(|token| (token.as_ptr() as usize - line.as_ptr() as usize, token))
        .collect();
    let [.., (name_at, name), (_, bits), (_, "="), (_, value)] = tokens[..] else {
        return None;
    };
    let identifier = name
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'[' | b']'));
    if !identifier
        || bits.is_empty()
        || !bits.bytes().all(|byte| matches!(byte, b'0' | b'1'))
        || value.parse::<i64>().is_err()
    {
        return None;
    }
    let start = name_at.checked_sub(POSITION_COLUMNS)?;
    let columns = line.get(start..name_at)?;
    let digits = columns.bytes().take_while(u8::is_ascii_digit).count();
    // `%-10d` then two spaces: at least one digit, at least two spaces.
    if digits == 0
        || digits > POSITION_COLUMNS - 2
        || !columns.bytes().skip(digits).all(|byte| byte == b' ')
    {
        return None;
    }
    let position = columns[..digits].parse::<i64>().ok()?;
    Some((position, &line[start..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn line(s: &str) -> String {
        format!("[trace_headers @ 0x1] {s}\n")
    }
    fn fixture() -> String {
        [
            "Extradata",
            "Video Parameter Set",
            "0 vps_video_parameter_set_id 0 = 0",
            "4 rbsp_stop_one_bit 1 = 1",
            "Sequence Parameter Set",
            "0 sps_video_parameter_set_id 0 = 0",
            "4 sps_seq_parameter_set_id 0 = 0",
            "8 rbsp_stop_one_bit 1 = 1",
            "Picture Parameter Set",
            "0 pps_pic_parameter_set_id 0 = 0",
            "4 pps_seq_parameter_set_id 0 = 0",
            "8 pps_cb_qp_offset 0 = -6",
            "16 rbsp_stop_one_bit 1 = 1",
            "Packet: 100 bytes, key frame",
            "Slice Segment Header",
            "0 slice_pic_parameter_set_id 0 = 0",
        ]
        .map(line)
        .concat()
    }
    #[test]
    fn range_events_close_packets_in_order_across_arbitrary_stderr_chunks() {
        let input = fixture()
            + &line("Packet: 80 bytes")
            + &line("Slice Segment Header")
            + &line("0 slice_pic_parameter_set_id 0 = 0");
        let mut trace = Trace::default();
        let mut packets = Vec::new();
        for chunk in input.as_bytes().chunks(7) {
            trace.feed_with_packets(chunk, |packet| packets.push(packet));
        }
        assert_eq!(packets.len(), 1, "last packet is still open");
        let range = trace
            .finish_range(|packet| packets.push(packet))
            .expect("range inspected");
        assert_eq!(range.packets, 2);
        assert_eq!(range.slices, 2);
        assert_eq!(
            packets.iter().map(|p| p.sequence).collect::<Vec<_>>(),
            vec![0, 1]
        );
        assert!(packets
            .iter()
            .all(|p| p.slices == 1 && p.configuration_sha256 == range.configuration_sha256));
        assert_eq!(range.configuration_sha256.len(), 64);
    }

    #[test]
    fn m7_authored_trace_ignores_only_the_exact_rpu_decomposition_notice() {
        let notice = line("Decomposition unimplemented for unit 7 (type 62).");
        let input = fixture();
        let with_notice = input.replace(
            &line("4 rbsp_stop_one_bit 1 = 1"),
            &(notice.clone() + &line("4 rbsp_stop_one_bit 1 = 1")),
        ) + &notice;
        let inspect = |mut trace: Trace, input: &str| {
            let mut packets = Vec::new();
            trace.feed_with_packets(input.as_bytes(), |packet| packets.push(packet));
            trace
                .finish_range(|packet| packets.push(packet))
                .map(|range| (range, packets))
        };
        assert_eq!(
            inspect(Trace::for_m7_authored_clip(), &with_notice).expect("authored trace"),
            inspect(Trace::default(), &input).expect("baseline trace")
        );
        assert!(inspect(Trace::default(), &with_notice).is_err());
        for refusal in [
            "Decomposition unimplemented for unit 7 (type 63).",
            "Decomposition unimplemented for unit  (type 62).",
            "Decomposition unimplemented for unit 7 (type 62). extra text",
            "Failed to read unit 7 (type 62).",
        ] {
            assert!(inspect(
                Trace::for_m7_authored_clip(),
                &(with_notice.clone() + &line(refusal))
            )
            .is_err());
        }
    }

    #[test]
    fn missing_or_changed_late_inspection_never_emits_that_packet() {
        for suffix in [
            line("Packet: 80 bytes"),
            fixture().replace("pps_cb_qp_offset 0 = -6", "pps_cb_qp_offset 0 = -1"),
        ] {
            let mut trace = Trace::default();
            let mut packets = Vec::new();
            trace.feed_with_packets(fixture().as_bytes(), |packet| packets.push(packet));
            trace.feed_with_packets(suffix.as_bytes(), |packet| packets.push(packet));
            assert!(trace.finish_range(|packet| packets.push(packet)).is_err());
            assert!(packets.iter().all(|p| p.sequence == 0));
        }
    }

    #[test]
    fn stable_repeats_are_proved_but_updates_and_distinct_ids_are_refused() {
        for change in [
            None,
            Some(("= -6", "= -1")),
            Some((
                "pps_pic_parameter_set_id 0 = 0",
                "pps_pic_parameter_set_id 0 = 1",
            )),
        ] {
            let mut trace = Trace::default();
            trace.feed(fixture().as_bytes());
            let next = match change {
                Some((a, b)) => fixture().replace(a, b),
                None => fixture(),
            };
            // A split anywhere in stderr must not change the verdict.
            for chunk in next.as_bytes().chunks(7) {
                trace.feed(chunk);
            }
            let proof = trace.finish("source".into(), 0);
            assert_eq!(proof.permits("source"), change.is_none());
            assert!(!proof.permits("replaced-source"));
        }
    }
    /// A shared index pass writes several outputs from one demuxer and
    /// traces only the first. The other outputs' log lines, the muxers'
    /// banners and the progress line land between the trace's fields, and
    /// must not change the proof.
    #[test]
    fn other_outputs_lines_between_trace_fields_do_not_change_the_proof() {
        let mut clean = Trace::default();
        clean.feed(fixture().as_bytes());
        let clean = clean.finish("source".into(), 0);
        assert!(clean.permits("source"));
        let noisy: String = fixture()
            .lines()
            .flat_map(|line| {
                [
                    format!("{line}\n"),
                    "[out#1/mp4 @ 0x2] video:1kB audio:0kB subtitle:0kB\n".to_owned(),
                    "[hevc_mp4toannexb @ 0x3] packet processed\n".to_owned(),
                    "frame=   10 fps=0.0 q=-1.0 size=       1kB time=00:00:00.41 speed=N/A\r"
                        .to_owned(),
                ]
            })
            .collect();
        let mut trace = Trace::default();
        for chunk in noisy.as_bytes().chunks(5) {
            trace.feed(chunk);
        }
        assert_eq!(trace.finish("source".into(), 0), clean);
    }

    /// The mutation the shared pass's argv rules out: a trace on every
    /// output interleaves two traces into one parser, which must refuse
    /// rather than prove whichever it happened to assemble.
    #[test]
    fn two_traces_interleaved_into_one_stderr_are_refused() {
        let first = fixture();
        let second = first.replace("@ 0x1]", "@ 0x2]");
        let interleaved: String = first
            .lines()
            .zip(second.lines())
            .flat_map(|(a, b)| [format!("{a}\n"), format!("{b}\n")])
            .collect();
        let mut trace = Trace::default();
        trace.feed(interleaved.as_bytes());
        assert!(!trace.finish("source".into(), 0).permits("source"));
    }

    #[test]
    fn peer_proof_requires_full_digest_and_preserves_refusals() {
        let mut trace = Trace::default();
        trace.feed(fixture().as_bytes());
        let mut proof = trace.finish("peer-object".into(), 0);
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
    #[test]
    fn trace_errors_and_oversized_lines_fail_closed() {
        for bad in [
            line("Invalid NAL unit, skipping"),
            // What `trace_headers` logs when a unit will not parse; with
            // `-xerror` gone from the index argv this is what refuses it.
            line("Failed to read unit 0 (type 33)."),
            line("0 unrecognized field"),
            "x".repeat(MAX_LINE + 1),
        ] {
            let mut trace = Trace::default();
            trace.feed(fixture().as_bytes());
            trace.feed(bad.as_bytes());
            trace.feed(fixture().as_bytes());
            assert!(!trace.finish("source".into(), 0).permits("source"));
        }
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
                let mut trace = Trace::default();
                trace.feed(fixture().as_bytes());
                trace.feed(&text.as_bytes()[..split.min(text.len())]);
                trace.feed(&text.as_bytes()[split.min(text.len())..]);
                assert!(trace.source_fault().is_some(), "{text}");
            }
        }
        // A fault glued onto a long unterminated line is still found, even
        // when it straddles the mid-line search boundary.
        for pad in [FAULT_CHUNK - 5, FAULT_CHUNK + 40, 5 * FAULT_CHUNK + 3] {
            let mut trace = Trace::default();
            trace.feed(fixture().as_bytes());
            trace.feed("x".repeat(pad).as_bytes());
            trace.feed(b"Packet corrupt (stream = 0, dts = 1).\n");
            assert!(trace.source_fault().is_some(), "pad {pad}");
        }
        let mut trace = Trace::default();
        trace.feed(fixture().as_bytes());
        trace.feed(
            b"[mp4 @ 0x1] Non-monotonic DTS in output stream 0:0; previous: 2000, current: 672; changing to 2001.\n",
        );
        assert!(trace.source_fault().is_none());
    }
    /// The index pass's stderr also carries FFmpeg's own output banner, and
    /// with one tee slave per PGS track that single line outgrows `MAX_LINE`
    /// (29 tracks under a 79-byte cache root printed 9,300 bytes). It is not
    /// trace output, so it must neither refuse the proof nor hide trace
    /// content that shares its line.
    #[test]
    fn oversized_lines_refuse_only_when_they_carry_trace_output() {
        let tee = format!(
            "Output #1, tee, to '{}[f=null]-':\n",
            "[select=0:f=sup:onfail=ignore]/cache/.stage-0/s0.sup|".repeat(MAX_LINE / 40)
        );
        let progress =
            "frame=  240 fps= 48 q=-1.0 size=N/A time=00:00:10.01 bitrate=N/A speed=2x    \r"
                .repeat(MAX_LINE / 40);
        for (foreign, chunk) in [
            (tee.as_str(), 7),
            (tee.as_str(), 4096),
            (progress.as_str(), 13),
        ] {
            let mut trace = Trace::default();
            let bytes = [fixture().as_str(), foreign, fixture().as_str()].concat();
            for part in bytes.as_bytes().chunks(chunk) {
                trace.feed(part);
            }
            assert!(trace.finish("source".into(), 0).permits("source"));
        }
        let long_value = line(&format!("0 pps_cb_qp_offset 0 = {}", "9".repeat(MAX_LINE)));
        let straddling = format!("{}{}", "y".repeat(MAX_LINE - 5), line("Extradata"));
        let buried = format!("{}{}", "z".repeat(MAX_LINE * 2), line("Extradata"));
        // A `[` that does not start the prefix must not hide the one that does.
        let restarted = format!("{}[{}", "z".repeat(MAX_LINE * 2), line("Extradata"));
        // FFmpeg drops the prefix after an unterminated message, so a field
        // can arrive glued to a foreign line with only its value to show.
        let glued = format!(
            "{}0 vps_video_parameter_set_id 0 = 1\n",
            "v".repeat(MAX_LINE)
        );
        let glued_negative = format!("{}8 pps_cb_qp_offset 0 = -1\n", "v".repeat(MAX_LINE * 2));
        for (bad, chunk) in [
            (long_value, 4096),
            (straddling.clone(), 7),
            (straddling, MAX_LINE * 4),
            (buried.clone(), 7),
            (buried, MAX_LINE * 4),
            (restarted, 7),
            (glued, 7),
            (glued_negative, 4096),
            ("w".repeat(MAX_LINE * 2), 13),
        ] {
            let mut trace = Trace::default();
            trace.feed(fixture().as_bytes());
            for part in bad.as_bytes().chunks(chunk) {
                trace.feed(part);
            }
            assert!(
                !trace.finish("source".into(), 0).permits("source"),
                "{}",
                &bad[..40]
            );
        }
    }
    #[test]
    fn absent_truncated_and_unresolved_are_not_proof() {
        for bytes in [
            String::new(),
            fixture().trim_end().into(),
            fixture().replace(
                "slice_pic_parameter_set_id 0 = 0",
                "slice_pic_parameter_set_id 0 = 2",
            ),
        ] {
            let mut trace = Trace::default();
            trace.feed(bytes.as_bytes());
            assert!(!trace.finish("source".into(), 0).permits("source"));
        }
    }

    /// One CBS trace field as FFmpeg writes it: `%-10d  %s%*s = %d`.
    fn cbs(position: u32, name: &str, bits: &str, value: i64) -> String {
        format!(
            "{position:<10}  {name}{bits:>width$} = {value}",
            width = 60 - name.len()
        )
    }
    fn nal(kind: &str, nal_unit_type: i64, fields: &[(u32, &str, &str, i64)]) -> Vec<String> {
        let mut unit = vec![
            line(kind),
            line(&cbs(0, "forbidden_zero_bit", "0", 0)),
            line(&cbs(1, "nal_unit_type", "100000", nal_unit_type)),
        ];
        unit.extend(fields.iter().map(|(p, n, b, v)| line(&cbs(*p, n, b, *v))));
        unit
    }
    fn vps() -> Vec<String> {
        nal(
            "Video Parameter Set",
            32,
            &[
                (16, "vps_video_parameter_set_id", "0000", 0),
                (20, "rbsp_stop_one_bit", "1", 1),
            ],
        )
    }
    fn sps() -> Vec<String> {
        nal(
            "Sequence Parameter Set",
            33,
            &[
                (16, "sps_video_parameter_set_id", "0000", 0),
                (20, "sps_seq_parameter_set_id", "1", 0),
                (2742, "scaling_list_delta_coeff[2][0][54]", "0001100", 6),
                (
                    2749,
                    "scaling_list_delta_coeff[2][0][55]",
                    "0000010000",
                    -16,
                ),
                (2800, "rbsp_stop_one_bit", "1", 1),
            ],
        )
    }
    fn pps(cb_qp_offset: i64) -> Vec<String> {
        nal(
            "Picture Parameter Set",
            34,
            &[
                (16, "pps_pic_parameter_set_id", "1", 0),
                (17, "pps_seq_parameter_set_id", "1", 0),
                (18, "pps_cb_qp_offset", "0001101", cb_qp_offset),
                (25, "rbsp_stop_one_bit", "1", 1),
            ],
        )
    }
    fn slice() -> Vec<String> {
        nal(
            "Slice Segment Header",
            19,
            &[
                (16, "first_slice_segment_in_pic_flag", "1", 1),
                (18, "slice_pic_parameter_set_id", "1", 0),
            ],
        )
    }
    /// A packet whose parameter sets travel in band, as a 4K remux's
    /// keyframes and a WEB-DL's first packet carry them.
    fn keyframe(cb_qp_offset: i64) -> Vec<String> {
        let mut packet = vec![line(
            "Packet: 529679 bytes, key frame, pts -963, dts -1005, duration 41.",
        )];
        for unit in [vps(), sps(), pps(cb_qp_offset), slice(), slice()] {
            packet.extend(unit);
        }
        packet
    }
    fn record() -> Vec<String> {
        let mut record = vec![line("Extradata")];
        for unit in [vps(), sps(), pps(-6)] {
            record.extend(unit);
        }
        record
    }
    fn range(trace: &mut Trace, lines: &[String]) -> Result<RangeInspection, String> {
        let input = lines.concat();
        for chunk in input.as_bytes().chunks(5) {
            trace.feed(chunk);
        }
        std::mem::take(trace).finish_range(|_| {})
    }
    /// What a line becomes when FFmpeg prints it straight after another
    /// thread's unterminated message: no prefix, glued onto that message.
    fn glue(lines: &mut [String], at: usize, onto: &str) {
        let bare = lines[at].split_once("] ").expect("trace line").1.to_owned();
        lines[at] = format!("{onto}{bare}");
    }
    fn find(lines: &[String], text: &str, nth: usize) -> usize {
        lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.contains(text))
            .nth(nth)
            .expect("fixture line")
            .0
    }

    /// Avatar 6751 (2026-11-27): the live copy transcodes its audio, and
    /// FFmpeg writes that output's header once the encoder opens, in pieces,
    /// from another thread. A trace field printed between two pieces lost its
    /// prefix, was dropped, and the next repetition of the unchanged SPS read
    /// as a change: the title was refused as an unsafe configuration. A field
    /// glued onto a foreign message is read as itself, wherever its digits
    /// start.
    #[test]
    fn a_trace_field_glued_onto_another_message_is_read_as_itself() {
        let clean = [record(), keyframe(-6), keyframe(-6)].concat();
        let expected = range(&mut Trace::default(), &clean).expect("clean range");
        for onto in [
            "    title           : ",
            "    IMDB            : tt1757678",
            "  Stream #0:1(eng)",
        ] {
            let mut glued = clean.clone();
            let at = find(&glued, "scaling_list_delta_coeff[2][0][54]", 2);
            glue(&mut glued, at, onto);
            let inspected = range(&mut Trace::default(), &glued).expect("glued field read");
            assert_eq!(inspected, expected, "{onto}");
        }
    }

    /// 3 Body Problem 1421 (2026-11-27): a slice header line and a field of
    /// its NAL header were glued onto the header dump. A unit whose header
    /// line was lost names itself in its `nal_unit_type`, and is read as
    /// that unit: an in-band parameter set that changed behind a lost header
    /// is still refused.
    #[test]
    fn a_unit_header_glued_onto_another_message_is_rebuilt_from_its_unit_type() {
        let clean = [record(), keyframe(-6), keyframe(-6)].concat();
        let expected = range(&mut Trace::default(), &clean).expect("clean range");
        let mut glued = clean.clone();
        let at = find(&glued, "Slice Segment Header", 3);
        glue(&mut glued, at, "      _STATISTICS_WRITING_APP: ");
        glue(&mut glued, at + 1, "      _STATISTICS_TAGS: ");
        assert_eq!(range(&mut Trace::default(), &glued), Ok(expected));

        let changed = [record(), keyframe(-6), keyframe(-1)].concat();
        for lost in [false, true] {
            let mut lines = changed.clone();
            if lost {
                let at = find(&lines, "Picture Parameter Set", 2);
                glue(&mut lines, at, "    encoder         : ");
            }
            assert_eq!(
                range(&mut Trace::default(), &lines),
                Err(PARAMETER_SETS_CHANGE.to_owned()),
                "lost header {lost}"
            );
        }
    }

    /// A prefix-less trace field that cannot be read exactly fails this
    /// inspection, never the source: another read meets no such line.
    #[test]
    fn an_unreadable_glued_field_fails_the_inspection_not_the_source() {
        let mut lines = [record(), keyframe(-6)].concat();
        let at = find(&lines, "scaling_list_delta_coeff[2][0][55]", 1);
        lines[at] =
            "    title : x2749 scaling_list_delta_coeff[2][0][55] 0000010000 = -16\n".into();
        let mut trace = Trace::default();
        trace.feed(lines.concat().as_bytes());
        assert_eq!(trace.refusal(), Some("trace line lost its prefix"));
        assert!(!trace.refused_configuration());

        let mut lines = [record(), keyframe(-6)].concat();
        let at = find(&lines, "Sequence Parameter Set", 1);
        lines.remove(at);
        lines.remove(at);
        let mut trace = Trace::default();
        trace.feed(lines.concat().as_bytes());
        assert_eq!(trace.refusal(), Some("trace unit header lost"));
        assert!(!trace.refused_configuration());
    }

    #[test]
    fn glued_nal_type_completes_a_unit_with_a_glued_header() {
        let mut packet = keyframe(-6);
        packet.splice(
            1..1,
            nal(
                "Access Unit Delimiter",
                35,
                &[
                    (7, "nuh_layer_id", "000000", 0),
                    (13, "nuh_temporal_id_plus1", "001", 1),
                ],
            ),
        );
        let mut lines = [record(), packet].concat();
        let expected = range(&mut Trace::default(), &lines).expect("clean trace");
        let header = find(&lines, "Access Unit Delimiter", 0);
        lines[header + 2] = line(&cbs(1, "nal_unit_type", "100011", 35));
        glue(
            &mut lines,
            header,
            "      DURATION        : 02:12:44.631000000",
        );
        glue(&mut lines, header + 2, "      NUMBER_OF_FRAMES: 1657");
        assert_eq!(range(&mut Trace::default(), &lines), Ok(expected));

        lines[header + 2] = format!(
            "      NUMBER_OF_FRAMES: 1657{}\n",
            cbs(1, "nuh_layer_id", "000000", 0),
        );
        assert_eq!(
            range(&mut Trace::default(), &lines),
            Err("trace line lost its prefix".to_owned()),
        );
    }

    #[test]
    fn a_glued_unit_type_cannot_hide_a_changed_parameter_set() {
        let clean = [record(), keyframe(-1)].concat();
        assert_eq!(
            range(&mut Trace::default(), &clean),
            Err(PARAMETER_SETS_CHANGE.to_owned()),
        );
        for glue_real_type in [false, true] {
            let mut lines = clean.clone();
            let header = find(&lines, "Picture Parameter Set", 1);
            glue(
                &mut lines,
                header,
                "      DURATION        : 02:12:44.631000000",
            );
            if glue_real_type {
                glue(&mut lines, header + 2, "      NUMBER_OF_FRAMES: 1657");
            }
            lines.insert(
                header + 2,
                format!(
                    "      NUMBER_OF_FRAMES: 1657{}\n",
                    cbs(1, "nal_unit_type", "100011", 35),
                ),
            );
            let mut trace = Trace::default();
            trace.feed(lines.concat().as_bytes());
            assert_eq!(
                trace.refusal(),
                Some("duplicate type in a trace unit with a lost header"),
            );
            assert!(!trace.refused_configuration());

            lines.insert(header + 3, line("Access Unit Delimiter"));
            let mut trace = Trace::default();
            trace.feed(lines.concat().as_bytes());
            assert_eq!(
                trace.refusal(),
                Some("incomplete inferred trace NAL header")
            );
            assert!(!trace.refused_configuration());
        }
    }

    /// The record and a keyframe, every unit carrying the whole NAL header
    /// FFmpeg prints, with the given layer on the keyframe's first slice.
    fn trace_with_headers(slice_layer: i64) -> Vec<String> {
        let mut lines = [record(), keyframe(-6)].concat();
        let headers: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.contains("nal_unit_type"))
            .map(|(at, _)| at)
            .collect();
        let first_slice = find(&lines, "Slice Segment Header", 0) + 2;
        for at in headers.into_iter().rev() {
            let layer = if at == first_slice { slice_layer } else { 0 };
            lines.splice(
                at + 1..at + 1,
                [
                    line(&cbs(7, "nuh_layer_id", "000000", layer)),
                    line(&cbs(13, "nuh_temporal_id_plus1", "001", 1)),
                ],
            );
        }
        lines
    }

    /// Glues `unit`'s header onto a subtitle tag value and its genuine type
    /// onto the next tag, as the Gran Turismo remux printed them.
    fn glue_header_and_type(lines: &mut [String], unit: &str, nth: usize) {
        let header = find(lines, unit, nth);
        glue(lines, header, "      DURATION        : 02:12:44.631000000");
        glue(lines, header + 2, "      NUMBER_OF_FRAMES: 1657");
    }

    /// The recovered type rebuilds a parameter set and a slice as well as a
    /// delimiter: an unchanged SPS repeat and a slice read as the clean trace.
    #[test]
    fn a_recovered_type_rebuilds_a_parameter_set_and_a_slice() {
        let clean = trace_with_headers(0);
        let expected = range(&mut Trace::default(), &clean).expect("clean trace");
        for (unit, nth) in [
            ("Video Parameter Set", 1),
            ("Sequence Parameter Set", 1),
            ("Slice Segment Header", 0),
            ("Slice Segment Header", 1),
        ] {
            let mut lines = clean.clone();
            glue_header_and_type(&mut lines, unit, nth);
            assert_eq!(
                range(&mut Trace::default(), &lines),
                Ok(expected.clone()),
                "{unit} {nth}"
            );
        }
    }

    /// After a recovered type the remaining NAL header must follow exactly:
    /// a different field at bit 7 fails the inspection, never the source.
    #[test]
    fn a_recovered_type_needs_the_layer_field_next() {
        let mut lines = trace_with_headers(0);
        glue_header_and_type(&mut lines, "Sequence Parameter Set", 1);
        let layer = find(&lines, "nuh_layer_id", 4);
        lines[layer] = line(&cbs(7, "nuh_reserved_zero_6bits", "000000", 0));
        let mut trace = Trace::default();
        trace.feed(lines.concat().as_bytes());
        assert_eq!(
            trace.refusal(),
            Some("incomplete inferred trace NAL header")
        );
        assert!(!trace.refused_configuration());
    }

    /// A multilayer slice is still refused as a configuration when its
    /// header and type were glued and recovered.
    #[test]
    fn a_recovered_slice_still_refuses_a_second_layer() {
        let clean = trace_with_headers(1);
        assert_eq!(
            range(&mut Trace::default(), &clean),
            Err(MULTILAYER_CONFIGURATION.to_owned()),
        );
        let mut lines = clean;
        glue_header_and_type(&mut lines, "Slice Segment Header", 0);
        assert_eq!(
            range(&mut Trace::default(), &lines),
            Err(MULTILAYER_CONFIGURATION.to_owned()),
        );
    }

    /// A `Packet:` line glued onto a foreign message still opens its packet.
    #[test]
    fn a_packet_line_glued_onto_another_message_still_opens_its_packet() {
        let clean = [record(), keyframe(-6), keyframe(-6)].concat();
        let expected = range(&mut Trace::default(), &clean).expect("clean range");
        let mut glued = clean.clone();
        let at = find(&glued, "Packet:", 1);
        glue(
            &mut glued,
            at,
            "frame=   41 fps=0.0 q=-1.0 size=N/A time=00:00:01.70 bitrate=N/A    ",
        );
        let glued_range = range(&mut Trace::default(), &glued).expect("glued packet read");
        assert_eq!(glued_range, expected);
        assert_eq!(glued_range.packets, 2);
    }

    /// 3 Body Problem 1421 (2026-11-27): a WEB-DL whose Matroska record
    /// carries no parameter sets, copied with `hevc_mp4toannexb,
    /// extract_extradata`, which writes the decoder configuration the first
    /// packet carries. Such a copy takes its sets from that packet, before
    /// its first slice, and refuses any later change. Any other copy ships
    /// the source's own record and still needs it complete.
    #[test]
    fn a_promoting_copy_takes_its_parameter_sets_from_the_first_packet() {
        let empty = vec![line("Extradata")];
        let web = [empty.clone(), keyframe(-6), keyframe(-6)].concat();
        let promoted = range(&mut Trace::for_copy(true), &web).expect("promoting copy");
        assert_eq!(promoted.packets, 2);
        let mut emitted = Vec::new();
        let mut trace = Trace::for_copy(true);
        trace.feed_with_packets(web.concat().as_bytes(), |packet| emitted.push(packet));
        trace
            .finish_range(|packet| emitted.push(packet))
            .expect("range");
        assert_eq!(
            emitted.iter().map(|p| p.sequence).collect::<Vec<_>>(),
            vec![0, 1]
        );

        let mut plain = Trace::default();
        plain.feed(web.concat().as_bytes());
        assert_eq!(plain.refusal(), Some(MISSING_EXTRADATA_CONFIGURATION));
        assert!(plain.refused_configuration());

        let changed = [empty.clone(), keyframe(-6), keyframe(-1)].concat();
        assert_eq!(
            range(&mut Trace::for_copy(true), &changed),
            Err(PARAMETER_SETS_CHANGE.to_owned())
        );
        let mut early = [
            empty,
            vec![line(
                "Packet: 100 bytes, key frame, pts 0, dts 0, duration 41.",
            )],
        ]
        .concat();
        early.extend(slice());
        early.extend(keyframe(-6));
        assert_eq!(
            range(&mut Trace::for_copy(true), &early),
            Err(UNPROVED_SLICE_CONFIGURATION.to_owned())
        );
    }

    /// Every form `trace_headers` writes a packet line in is read when glued;
    /// a near miss is not a packet.
    #[test]
    fn a_glued_packet_line_is_read_only_in_the_forms_trace_headers_writes() {
        for packet in [
            "Packet: 529679 bytes, key frame, pts -963, dts -1005, duration 41.",
            "Packet: 4096 bytes, pts 0, dts 0.",
            "Packet: 10 bytes, key frame, no pts, no dts.",
            "Packet: 10 bytes, key frame, corrupt, pts 3, dts 1, duration 41.",
            "Packet: 10 bytes.",
        ] {
            let glued = format!("    title           : {packet}");
            assert_eq!(glued_packet(&glued), Some(packet), "{packet}");
        }
        for near in [
            "Packet: 10 bytes, pts x, dts 0.",
            "Packet: 10 bytes, dts 0, pts 0.",
            "Packet: 10 bytes, pts 0, dts 0, duration 41",
            "Packet: ten bytes.",
            "Packet: 10 bytes, pts 0, dts 0, duration 41. and more",
        ] {
            assert_eq!(glued_packet(&format!("x {near}")), None, "{near}");
        }
    }

    /// A glued field is taken only where it can stand: later in its unit
    /// than the field before it. One that is not fails the inspection.
    #[test]
    fn a_glued_field_out_of_order_fails_the_inspection() {
        let mut lines = [record(), keyframe(-6)].concat();
        let at = find(&lines, "scaling_list_delta_coeff[2][0][55]", 1);
        lines[at] = format!(
            "    title           : {}\n",
            cbs(
                2742,
                "scaling_list_delta_coeff[2][0][55]",
                "0000010000",
                -16
            )
        );
        let mut trace = Trace::default();
        trace.feed(lines.concat().as_bytes());
        assert_eq!(trace.refusal(), Some("trace line lost its prefix"));
        assert!(!trace.refused_configuration());
    }

    /// Text the file controls can take a trace field's form in the header
    /// dump. A change that a recovered field alone accounts for fails the
    /// inspection, not the source; a change without one is still the source's.
    #[test]
    fn a_change_a_glued_line_accounts_for_is_not_the_sources_configuration() {
        let mut lines = [record(), keyframe(-6)].concat();
        let at = find(&lines, "rbsp_stop_one_bit", 4);
        lines.insert(
            at,
            format!(
                "    title           : {}\n",
                cbs(2790, "forged_field", "1", 1)
            ),
        );
        let mut trace = Trace::default();
        trace.feed(lines.concat().as_bytes());
        assert_eq!(
            trace.refusal(),
            Some("a glued trace line changed a parameter set")
        );
        assert!(!trace.refused_configuration());
    }

    /// A promoting copy whose source record is complete still refuses first
    /// in-band sets that differ from it.
    #[test]
    fn a_promoting_copy_refuses_in_band_sets_that_differ_from_its_record() {
        let lines = [record(), keyframe(-1)].concat();
        assert_eq!(
            range(&mut Trace::for_copy(true), &lines),
            Err(PARAMETER_SETS_CHANGE.to_owned())
        );
    }

    /// The 118 index refusals stored on the Source node before #1996 were
    /// written by a reader that dropped glued lines and refused promoting
    /// copies. Such a refusal is not current, so the title is analysed again;
    /// a permit from the same reader stays valid, since it could only refuse
    /// wrongly. A stored proof without the field keeps its exact bytes.
    #[test]
    fn a_refusal_from_an_older_reader_is_analysed_again() {
        let stored = r#"{"revision":1,"source_object_version":"object","source_node_id":"node","source_sha256":null,"stream_index":0,"slices":10,"refusal":"source extradata lacks a complete decoder configuration"}"#;
        let old: Proof = serde_json::from_str(stored).expect("stored proof");
        assert_eq!(old.parser, 0);
        assert_eq!(serde_json::to_string(&old).expect("proof"), stored);
        assert!(!old.current_on_node("object", "node"));
        assert_eq!(old.current_refusal(), None);

        let mut trace = Trace::default();
        trace.feed(fixture().as_bytes());
        let mut permit = trace.finish("object".into(), 0);
        permit.source_node_id = "node".into();
        assert_eq!(permit.parser, 0);
        assert!(permit.current_on_node("object", "node"));
        assert!(permit.permits_on_node("object", "node"));

        let mut trace = Trace::default();
        trace.feed(record().concat().as_bytes());
        trace.feed(line("Packet: 10 bytes, key frame, pts 0, dts 0, duration 41.").as_bytes());
        let mut proof = trace.finish("object".into(), 0);
        proof.source_node_id = "node".into();
        assert_eq!(proof.parser, PARSER);
        assert!(proof.refusal.is_some(), "a packet with no slice is refused");
        assert!(proof.current_on_node("object", "node"));
        assert_eq!(proof.current_refusal(), proof.refusal.as_deref());
    }
}
