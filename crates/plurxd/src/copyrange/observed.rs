//! Bounded pairing of AV/canonical/packet-clock/inspection output from ONE
//! child. The pure kernel alone decides cuts and verifies every new fragment.
use super::pipes::{CopyPipeEvent, CopyPipeKind};
use crate::{
    copy_analysis::CopyRowInspection,
    copy_normalization::{CopyNormalizationContract, CopyNormalizationError, CopyNormalizers},
};
use plurx_core::{
    fmp4::{self, Fragment, FragmentReader, Init, TrimmedFragment, Unit},
    hevc_configuration::{PacketInspection, RangeInspection, Trace},
    segplan::{
        observed_range::{ObservedRangeAssembler, ObservedUnit},
        packet_clock::SourceFragmentClock,
        ranges::SourceTimestamp,
        verified_copy::{VerifiedCopyKernel, VerifiedCopyPair, VerifiedCopySegment},
        FragmentIndex, TrackDurations,
    },
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};
/// What a copy is charged when it is admitted, before any fragment of it is
/// seen: the verified copy kernel's time-bounded holds, its pending AV and
/// that AV's merge clone at a cut, for one segment of the file's own rate
/// (size over duration, so audio is included). A segment never spans more
/// than 16 s of video and is cut at [`COPY_SEGMENT_MAX_BYTES`] where it can
/// be. The fragment holds join as fragments arrive ([`ObservedCopyMux::need_for`]).
///
/// [`COPY_SEGMENT_MAX_BYTES`]: plurx_core::transcode::COPY_SEGMENT_MAX_BYTES
pub(crate) fn admission_charge(
    file_size: i64,
    duration_ms: Option<i64>,
    audio_bits_per_second: u32,
) -> u64 {
    segment_window(file_size, duration_ms, audio_bits_per_second).saturating_mul(2)
}
/// The longest a segment may span, in seconds: a single fragment longer is
/// `copy_target_exceeded`.
pub(crate) const SEGMENT_STRICT_MAX_SECONDS: u32 = 16;
/// The bytes of one longest segment of the file at its own rate, capped at
/// the segment byte ceiling. A size or duration that cannot describe the
/// file is unknown, and a full segment is assumed: not positive, or a rate
/// below the copy's own audio track's, which the file carries in full (as a
/// file scanned while it was still growing reports).
fn segment_window(file_size: i64, duration_ms: Option<i64>, audio_bits_per_second: u32) -> u64 {
    let segment_max = plurx_core::transcode::COPY_SEGMENT_MAX_BYTES as u64;
    match (
        u64::try_from(file_size).ok().filter(|size| *size > 0),
        duration_ms
            .and_then(|ms| u64::try_from(ms).ok())
            .filter(|ms| *ms > 0),
    ) {
        (Some(size), Some(ms))
            if u128::from(size) * 8 * 1000 / u128::from(ms)
                >= u128::from(audio_bits_per_second) =>
        {
            let sixteen =
                u128::from(size) * u128::from(SEGMENT_STRICT_MAX_SECONDS) * 1000 / u128::from(ms);
            u64::try_from(sixteen).unwrap_or(u64::MAX).min(segment_max)
        }
        _ => segment_max,
    }
}
/// The pairs one child may have in flight on one pipe beyond the other: a
/// protocol bound on skew, not a memory bound.
const MAX_FRAGMENTS: usize = 8;
/// What one held packet inspection costs: the record and its digest string.
const INSPECTION_BYTES: usize = std::mem::size_of::<PacketInspection>() + 64;
/// What one row inspection costs: the record, its configuration digest and
/// its hex mastering-display payload (24 bytes as 48 hex characters).
const ROW_INSPECTION_BYTES: usize = std::mem::size_of::<CopyRowInspection>() + 64 + 48;
pub(crate) const MAX_PACKETS: usize = 131072;

/// Each hold the mux has, in bytes, or in records for inspections. The two
/// inits it keeps are a few kilobytes and not counted.
#[derive(Clone, Copy, Debug, Default)]
struct HeldParts {
    /// Pipe bytes not yet framed and fragments waiting for their pair: an
    /// AV fragment whole, a canonical one as what is kept of it.
    queued: usize,
    /// The AV reader's in-progress fragment.
    av_reader: usize,
    /// The assembler's framing and its fragment waiting for a clock, both
    /// without the canonical slice data it drops as it frames.
    assembler: usize,
    /// The kernel's pending AV before a cut; a cut clones it once more.
    kernel_pending: usize,
    /// Packet inspections held for rows not yet cut.
    inspections: usize,
    /// Row inspections attached to rows awaiting their segment.
    rows: usize,
}
impl HeldParts {
    fn figure(self) -> u64 {
        self.queued
            .saturating_add(self.av_reader)
            .saturating_add(self.assembler)
            .saturating_add(self.kernel_pending.saturating_mul(2))
            .saturating_add(self.inspections.saturating_mul(INSPECTION_BYTES))
            .saturating_add(self.rows.saturating_mul(ROW_INSPECTION_BYTES)) as u64
    }
}

/// Whether `events` carry a cut: a segment whose media the caller holds
/// until it is committed.
pub(crate) fn cuts(events: &[CopyMuxEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, CopyMuxEvent::Segment(_)))
}

pub(crate) struct ObservedCopySegment {
    pub(crate) segment: VerifiedCopySegment,
    pub(crate) row_inspections: Vec<CopyRowInspection>,
}
pub(crate) enum CopyMuxEvent {
    Init {
        canonical: Arc<Init>,
        av: Arc<Init>,
    },
    Origin {
        first_packet: plurx_core::segplan::packet_clock::SourcePacketObservation,
        canonical_dts: u64,
        av_dts: u64,
        timescale: u32,
    },
    Segment(ObservedCopySegment),
    IndexedInit(Init),
    IndexedAv(Vec<u8>),
}

/// The immutable row suffix a planned VOD generation must reproduce.
struct IndexedRows {
    index: Arc<FragmentIndex>,
    target: usize,
    next: Option<usize>,
    pair: Option<VerifiedCopyPair>,
}

pub(crate) struct ObservedCopyMux {
    contract: Arc<CopyNormalizationContract>,
    assembler: ObservedRangeAssembler,
    av_reader: FragmentReader,
    canonical_init: Option<Init>,
    av_init: Option<Init>,
    normalizers: Option<CopyNormalizers>,
    kernel: Option<VerifiedCopyKernel>,
    indexed: Option<IndexedRows>,
    /// Canonical fragments waiting for their AV pair, kept without their
    /// slice data: only the AV twin is ever served.
    canonical: VecDeque<(TrimmedFragment, SourceFragmentClock)>,
    av: VecDeque<Fragment>,
    pending_media: VecDeque<(Vec<u8>, usize)>,
    pending_clock: VecDeque<(Vec<u8>, usize)>,
    queued_bytes: usize,
    queued_fragments: usize,
    trace: Option<Trace>,
    inspected: VecDeque<PacketInspection>,
    inspection: Option<RangeInspection>,
    row_inspections: BTreeMap<u64, CopyRowInspection>,
    tracks: TrackDurations,
    retain_parameter_sets: bool,
    inspect_hevc: bool,
    first_pair: bool,
    media_eof: bool,
    clock_eof: bool,
    av_eof: bool,
    diagnostic_eof: bool,
    media_marked: bool,
    clock_marked: bool,
    failed: bool,
    /// The most this mux has held at once, for the production meter.
    peak_held: Arc<std::sync::atomic::AtomicUsize>,
    /// The largest fragment seen on either pipe.
    largest_fragment: usize,
    /// What this node can hold at all: no single hold may pass it.
    ceiling: usize,
    /// The generated HDR10+ this copy writes into every pair, until a pair
    /// cannot be timed ([`Self::with_hdr10plus`]).
    hdr10plus: Option<Arc<plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration>>,
    /// This copy's charge against the node's copy memory budget, returned
    /// when the last holder (the mux or its drive loop) drops it, however
    /// the copy ends.
    memory: Arc<crate::admission::CopyMemoryPermit>,
}
impl ObservedCopyMux {
    pub(crate) fn new(
        contract: Arc<CopyNormalizationContract>,
        origin: SourceTimestamp,
        canonical_title_start: u64,
        tracks: TrackDurations,
        // The copy's video recipe: whether it keeps its in-band parameter
        // sets, and whether it promotes them into the decoder record.
        video: plurx_core::transcode::CopyVideoOptions,
        inspect_hevc: bool,
        memory: Arc<crate::admission::CopyMemoryPermit>,
    ) -> Result<Self, String> {
        let mut av_reader = FragmentReader::new();
        av_reader.reject_reinitialization();
        // No single hold may exceed what this node can hold at all; the copy
        // as a whole is held to its permit by its drive loop.
        let ceiling = usize::try_from(memory.ceiling()).unwrap_or(usize::MAX);
        Ok(Self {
            contract,
            assembler: ObservedRangeAssembler::new(
                origin,
                canonical_title_start,
                MAX_PACKETS,
                ceiling,
            )
            .map_err(|_| "copy_observation_limit".to_owned())?,
            av_reader,
            canonical_init: None,
            av_init: None,
            normalizers: None,
            kernel: None,
            indexed: None,
            canonical: VecDeque::new(),
            av: VecDeque::new(),
            pending_media: VecDeque::new(),
            pending_clock: VecDeque::new(),
            queued_bytes: 0,
            queued_fragments: 0,
            trace: inspect_hevc.then(|| Trace::for_copy(video.promotes_parameter_sets())),
            inspected: VecDeque::new(),
            inspection: None,
            row_inspections: BTreeMap::new(),
            tracks,
            retain_parameter_sets: video.retains_hevc_parameter_sets(),
            inspect_hevc,
            first_pair: true,
            media_eof: false,
            clock_eof: false,
            av_eof: false,
            diagnostic_eof: false,
            media_marked: false,
            clock_marked: false,
            failed: false,
            peak_held: Arc::default(),
            largest_fragment: 0,
            ceiling,
            memory,
            hdr10plus: None,
        })
    }
    /// Use the exact suffix selected by the existing immutable VOD plan.
    pub(crate) fn expect_index(
        &mut self,
        index: Arc<FragmentIndex>,
        start: usize,
    ) -> Result<(), String> {
        if index.rows.get(start).is_none() {
            return Err("copy_index_missing_landing".into());
        }
        self.indexed = Some(IndexedRows {
            index,
            target: start,
            next: None,
            pair: None,
        });
        Ok(())
    }

    /// Write `generation`'s shot message into each video sample of both
    /// twins of every pair, before the pair is verified: the same message
    /// in the same sample keeps their sizes equal, as the Dolby Vision
    /// conversion does. Each pair is timed from its own packet clock, the
    /// copy's exact source timeline. The recipe must name the scan
    /// (`CopyVideoOptions::with_hdr10plus_generated`), so Analysis never
    /// seals these bytes as the plain copy's.
    pub(crate) fn with_hdr10plus(
        mut self,
        generation: Arc<plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration>,
    ) -> Self {
        self.hdr10plus = Some(generation);
        self
    }
    /// The copy's charge, which its drive loop resizes to [`Self::need_for`].
    pub(crate) fn memory(&self) -> Arc<crate::admission::CopyMemoryPermit> {
        Arc::clone(&self.memory)
    }
    /// Every byte this mux holds now: pipe bytes not yet framed and the
    /// fragments waiting for their pair; the AV reader's in-progress
    /// fragment; the assembler's framing and its fragment waiting for a
    /// clock; the kernel's pending AV and its merge clone at a cut; and the
    /// held packet inspections. A canonical fragment counts as what is kept
    /// of it ([`TrimmedFragment::held_len`]), from its framing on.
    pub(crate) fn held(&self) -> u64 {
        HeldParts {
            queued: self.queued_bytes,
            av_reader: self.av_reader.buffered(),
            assembler: self.assembler.held_bytes(),
            kernel_pending: self
                .kernel
                .as_ref()
                .map_or(0, |kernel| kernel.pending_bytes()),
            inspections: self.inspected.len(),
            rows: self.row_inspections.len(),
        }
        .figure()
    }
    /// What this mux may hold once it accepts `event`: what it holds now,
    /// the event's bytes, and the transient copies its next step can make,
    /// at most two of the largest fragment seen (a reader's copy of a unit
    /// out of its buffer, or the conversion of a popped pair's twins; never
    /// both at once).
    pub(crate) fn need_for(&self, event: &CopyPipeEvent) -> u64 {
        let (kind, bytes) = match event {
            CopyPipeEvent::Data(kind, bytes) => (Some(*kind), bytes.len()),
            _ => (None, 0),
        };
        // The largest fragment this event can complete, counted before it is
        // framed: the AV reader's fragment or the assembler's, with this
        // event's bytes, if larger than any seen.
        let framing = match kind {
            Some(CopyPipeKind::Av) => self.av_reader.buffered().saturating_add(bytes),
            // A canonical chunk, or a clock line that releases the
            // fragment its unframed backlog completes.
            Some(CopyPipeKind::Canonical | CopyPipeKind::Clock) => self
                .assembler
                .held_bytes()
                .saturating_add(self.pending_media_bytes())
                .saturating_add(if kind == Some(CopyPipeKind::Canonical) {
                    bytes
                } else {
                    0
                }),
            _ => 0,
        };
        let largest = self.largest_fragment.max(framing) as u64;
        // Clock text can be smaller than its decoded packet records. The
        // pump can consume pending clock input on any pipe event.
        let incoming_clock = match event {
            CopyPipeEvent::Data(CopyPipeKind::Clock, bytes) => bytes.as_slice(),
            _ => &[],
        };
        let clock_records = self
            .pending_clock
            .iter()
            .map(|(bytes, at)| &bytes[*at..])
            .chain(std::iter::once(incoming_clock))
            .map(|bytes| bytes.iter().filter(|&&byte| byte == b'\n').count())
            .fold(0usize, usize::saturating_add);
        let clock_growth = clock_records.saturating_mul(std::mem::size_of::<
            plurx_core::segplan::packet_clock::SourcePacketObservation,
        >());
        self.held()
            .saturating_add(bytes as u64)
            .saturating_add(clock_growth as u64)
            .saturating_add(largest.saturating_mul(if self.indexed.is_some() { 3 } else { 2 }))
    }
    fn pending_media_bytes(&self) -> usize {
        self.pending_media
            .iter()
            .map(|(bytes, at)| bytes.len().saturating_sub(*at))
            .sum()
    }
    /// Fit this copy's charge to `event`, then feed it: the one step both
    /// drive loops take per event. The caller applies the returned events,
    /// then calls [`Self::after_apply`]. Also returns how long the fit
    /// waited for memory, which `waiting` mirrors while it lasts.
    pub(crate) async fn step(
        &mut self,
        event: CopyPipeEvent,
        stop: &tokio_util::sync::CancellationToken,
        waiting: &super::meter::HoldMirror,
    ) -> Result<(Vec<CopyMuxEvent>, std::time::Duration), String> {
        let waited = self.fit(&event, stop, waiting).await?;
        let events = self.feed(event)?;
        self.covers(&events);
        Ok((events, waited))
    }
    pub(crate) async fn step_indexed(
        &mut self,
        event: CopyPipeEvent,
        stop: &tokio_util::sync::CancellationToken,
    ) -> Result<Vec<CopyMuxEvent>, String> {
        self.step(event, stop, &super::meter::HoldMirror::default())
            .await
            .map(|(events, _)| events)
    }

    /// After the events of a step are applied (a cut's segment committed and
    /// dropped), return what the copy no longer holds.
    pub(crate) async fn after_apply(&self, cut: bool) {
        if cut {
            self.settle().await;
        }
    }
    /// The charge covers everything held now and the segments about to be
    /// applied: a step whose charge fell short charged too late or returned
    /// memory too early.
    fn covers(&self, events: &[CopyMuxEvent]) {
        let segments: u64 = events
            .iter()
            .map(|event| match event {
                CopyMuxEvent::Segment(segment) => segment.segment.media.bytes.len() as u64,
                CopyMuxEvent::IndexedInit(init) => init.bytes.len() as u64,
                CopyMuxEvent::IndexedAv(bytes) => bytes.len() as u64,
                _ => 0,
            })
            .sum();
        debug_assert!(
            self.memory.bytes() >= self.held().saturating_add(segments),
            "copy memory charge {} below its hold {} and segments {}",
            self.memory.bytes(),
            self.held(),
            segments
        );
    }
    /// The most this mux has held at once, readable after it is consumed.
    pub(crate) fn peak_held(&self) -> Arc<std::sync::atomic::AtomicUsize> {
        Arc::clone(&self.peak_held)
    }
    /// Fit this copy's charge to what accepting `event` needs, before it is
    /// fed, and return how long that waited. Growth waits (its drive loop
    /// reads no pipe meanwhile, so the child blocks on all of them together)
    /// while the node's total would pass its memory, and a background copy
    /// also waits for the budget ([`crate::admission::CopyMemoryPermit::resize`]),
    /// until there is room or `stop` ends it. More than this node can hold
    /// even alone ends the copy as too large for it.
    ///
    /// `waiting` is set for as long as the growth waits, so the copy's stall
    /// rule judges that wait as its own cause, never as a stuck producer.
    /// Growth granted at once is not a wait and leaves it untouched.
    pub(crate) async fn fit(
        &self,
        event: &CopyPipeEvent,
        stop: &tokio_util::sync::CancellationToken,
        waiting: &super::meter::HoldMirror,
    ) -> Result<std::time::Duration, String> {
        let need = self.need_for(event);
        if need <= self.memory.bytes() {
            return Ok(std::time::Duration::ZERO);
        }
        let refused = |_| "copy_range_input_limit".to_owned();
        let grow = self.memory.resize(need);
        tokio::pin!(grow);
        let first = std::future::poll_fn(|cx| {
            std::task::Poll::Ready(std::future::Future::poll(grow.as_mut(), cx))
        })
        .await;
        if let std::task::Poll::Ready(grown) = first {
            return grown.map(|()| std::time::Duration::ZERO).map_err(refused);
        }
        struct Waiting<'a>(&'a super::meter::HoldMirror);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        waiting.set(true);
        let _waiting = Waiting(waiting);
        let began = tokio::time::Instant::now();
        tokio::select! {biased;
            () = stop.cancelled() => Err("copy_range_cancelled".to_owned()),
            grown = &mut grow => grown.map(|()| began.elapsed()).map_err(refused),
        }
    }
    /// After a cut's segment has been committed and dropped, return what
    /// the copy no longer holds to the pool. Called while the segment is
    /// still alive, it would hand memory still in use to another copy.
    pub(crate) async fn settle(&self) {
        let floor = self
            .held()
            .saturating_add((self.largest_fragment as u64).saturating_mul(2));
        if floor < self.memory.bytes() {
            // Shrinking never waits and never fails.
            let _ = self.memory.resize(floor).await;
        }
    }
    fn note_held(&self) {
        self.peak_held.fetch_max(
            usize::try_from(self.held()).unwrap_or(usize::MAX),
            std::sync::atomic::Ordering::Relaxed,
        );
    }
    /// Errors latch. A returned segment was checked in full; an earlier good
    /// prefix never gives credit to a later fragment or another seek.
    pub(crate) fn feed(&mut self, event: CopyPipeEvent) -> Result<Vec<CopyMuxEvent>, String> {
        if self.failed {
            return Err("copy_range_failed".into());
        }
        let result = self.feed_inner(event);
        if result.is_err() {
            self.failed = true;
        }
        result
    }
    fn feed_inner(&mut self, event: CopyPipeEvent) -> Result<Vec<CopyMuxEvent>, String> {
        match event {
            CopyPipeEvent::Failed(kind, error) => return Err(format!("{error}: {kind:?}")),
            CopyPipeEvent::Data(kind, bytes) => match kind {
                CopyPipeKind::Av => {
                    // Data after its own end is a pipe protocol fault, not a
                    // fact about the source's size.
                    if self.av_eof {
                        return Err("copy_observation_closed".into());
                    }
                    if self.av_reader.buffered().saturating_add(bytes.len()) > self.ceiling {
                        return Err("copy_range_input_limit".into());
                    }
                    self.av_reader.push(&bytes);
                    self.note_held();
                    while let Some(unit) =
                        self.av_reader.next_unit().map_err(av_observation_error)?
                    {
                        match unit {
                            Unit::Init(init) => {
                                if self.av_init.replace(init).is_some() {
                                    return Err("copy_init_contract_changed".into());
                                }
                            }
                            Unit::Fragment(fragment) => {
                                self.hold_fragment(fragment.len())?;
                                self.av.push_back(fragment);
                            }
                            Unit::Trailer => {}
                        }
                    }
                }
                CopyPipeKind::Canonical => {
                    if self.media_eof {
                        return Err("copy_observation_closed".into());
                    }
                    self.hold_bytes(bytes.len())?;
                    self.pending_media.push_back((bytes, 0));
                }
                CopyPipeKind::Clock => {
                    if self.clock_eof {
                        return Err("copy_observation_closed".into());
                    }
                    self.hold_bytes(bytes.len())?;
                    self.pending_clock.push_back((bytes, 0));
                }
                CopyPipeKind::Diagnostic => {
                    if self.diagnostic_eof {
                        return Err("copy_observation_closed".into());
                    }
                    if let Some(trace) = self.trace.as_mut() {
                        let inspected = &mut self.inspected;
                        trace.feed_with_packets(&bytes, |packet| {
                            if inspected.len() <= MAX_PACKETS {
                                inspected.push_back(packet);
                            }
                        });
                        if inspected.len() > MAX_PACKETS {
                            return Err("copy_inspection_limit".into());
                        }
                        // A refused trace emits no more packets, so pairing
                        // would wait on them until the hold overflowed and
                        // name the hold. End here instead. A refusal of the
                        // source's own configuration (the copy contract is
                        // one complete source-extradata VPS/SPS/PPS) is VOD's
                        // typed code; a damaged read or a parser limit is
                        // this attempt's inspection failure.
                        if let Some(reason) = trace.refusal() {
                            tracing::warn!(
                                target: "plurxd::transcode",
                                reason,
                                fault = trace.source_fault().unwrap_or("none"),
                                "Source copy HEVC trace refused"
                            );
                            return Err(if trace.refused_configuration() {
                                "hevc_configuration_unsupported"
                            } else {
                                "copy_hevc_inspection_failed"
                            }
                            .into());
                        }
                    }
                }
            },
            CopyPipeEvent::Eof(kind) => match kind {
                CopyPipeKind::Av => {
                    self.av_eof = true;
                    if self.av_reader.buffered() != 0 || !self.av_reader.saw_trailer() {
                        return Err("copy_av_truncated".into());
                    }
                }
                CopyPipeKind::Canonical => self.media_eof = true,
                CopyPipeKind::Clock => self.clock_eof = true,
                CopyPipeKind::Diagnostic => {
                    self.diagnostic_eof = true;
                    if let Some(trace) = self.trace.take() {
                        let inspected = &mut self.inspected;
                        self.inspection = Some(
                            trace
                                .finish_range(|packet| {
                                    if inspected.len() <= MAX_PACKETS {
                                        inspected.push_back(packet);
                                    }
                                })
                                .map_err(|_| "copy_hevc_inspection_failed".to_owned())?,
                        );
                        if inspected.len() > MAX_PACKETS {
                            return Err("copy_inspection_limit".into());
                        }
                    }
                }
            },
        }
        self.pump_observations()?;
        let mut events = Vec::new();
        self.establish(&mut events)?;
        self.pair(&mut events)?;
        Ok(events)
    }
    fn hold_bytes(&mut self, bytes: usize) -> Result<(), String> {
        self.queued_bytes = self
            .queued_bytes
            .checked_add(bytes)
            .ok_or("copy_range_input_limit")?;
        if self.queued_bytes > self.ceiling {
            return Err("copy_range_input_limit".into());
        }
        self.note_held();
        Ok(())
    }
    fn hold_fragment(&mut self, bytes: usize) -> Result<(), String> {
        self.hold_bytes(bytes)?;
        self.queued_fragments += 1;
        self.largest_fragment = self.largest_fragment.max(bytes);
        // One pipe this far ahead of the other is a protocol fault of the
        // child's outputs, not a fact about the source's size.
        if self.queued_fragments > MAX_FRAGMENTS {
            return Err("copy_observation_skew".into());
        }
        Ok(())
    }
    fn observed(&mut self, event: ObservedUnit) -> Result<(), String> {
        match event {
            ObservedUnit::Init(init) => {
                if self.canonical_init.replace(init).is_some() {
                    return Err("copy_init_contract_changed".into());
                }
            }
            ObservedUnit::Fragment { fragment, clock } => {
                self.hold_fragment(fragment.held_len())?;
                self.canonical.push_back((fragment, clock));
            }
        }
        Ok(())
    }
    fn pump_observations(&mut self) -> Result<(), String> {
        loop {
            let mut progress = false;
            if let Some((bytes, at)) = self.pending_media.front() {
                let fed = self
                    .assembler
                    .feed_media(&bytes[*at..])
                    .map_err(observation_error)?;
                let consumed = fed.consumed;
                progress |= consumed > 0 || fed.event.is_some();
                if let Some((bytes, at)) = self.pending_media.front_mut() {
                    *at += consumed;
                    self.queued_bytes -= consumed;
                    if *at == bytes.len() {
                        self.pending_media.pop_front();
                    }
                }
                if let Some(event) = fed.event {
                    self.observed(event)?;
                }
            }
            if let Some((bytes, at)) = self.pending_clock.front() {
                let fed = self
                    .assembler
                    .feed_clock(&bytes[*at..])
                    .map_err(observation_error)?;
                let consumed = fed.consumed;
                progress |= consumed > 0 || fed.event.is_some();
                if let Some((bytes, at)) = self.pending_clock.front_mut() {
                    *at += consumed;
                    self.queued_bytes -= consumed;
                    if *at == bytes.len() {
                        self.pending_clock.pop_front();
                    }
                }
                if let Some(event) = fed.event {
                    self.observed(event)?;
                }
            }
            if !progress {
                break;
            }
        }
        // A ready held fragment can be released by the last clock line even
        // when there is no following media chunk. Empty feeds drain that event.
        loop {
            let mut event = None;
            if !self.media_marked {
                event = self
                    .assembler
                    .feed_media(&[])
                    .map_err(observation_error)?
                    .event;
            }
            if event.is_none() && !self.clock_marked {
                event = self
                    .assembler
                    .feed_clock(&[])
                    .map_err(observation_error)?
                    .event;
            }
            if let Some(event) = event {
                self.observed(event)?;
            } else {
                break;
            }
        }
        if self.media_eof && self.pending_media.is_empty() && !self.media_marked {
            self.assembler.mark_media_eof().map_err(observation_error)?;
            self.media_marked = true;
        }
        if self.clock_eof && self.pending_clock.is_empty() && !self.clock_marked {
            self.assembler.mark_clock_eof().map_err(observation_error)?;
            self.clock_marked = true;
        }
        Ok(())
    }
    fn establish(&mut self, events: &mut Vec<CopyMuxEvent>) -> Result<(), String> {
        if self.normalizers.is_some() {
            return Ok(());
        }
        if self.canonical_init.is_none() || self.av_init.is_none() {
            return Ok(());
        }
        let raw_av = self.av_init.take().ok_or("copy_init_missing")?;
        let indexed_init = self.indexed.as_ref().map(|_| raw_av.clone());
        let normalizers = self
            .contract
            .begin(
                self.canonical_init.take().ok_or("copy_init_missing")?,
                raw_av,
            )
            .map_err(normalization_error)?;
        let canonical = Arc::new(normalizers.canonical_init().clone());
        let av = Arc::new(normalizers.av_init().clone());
        let scale = canonical.video().ok_or("copy_video_missing")?.timescale;
        if let Some(indexed) = self.indexed.as_mut() {
            if scale != indexed.index.timescale {
                return Err("copy_index_timescale_changed".into());
            }
            indexed.pair = Some(
                VerifiedCopyPair::new((*canonical).clone(), (*av).clone(), self.ceiling)
                    .map_err(|error| format!("copy_index_pair_init:{error:?}"))?,
            );
            events.push(CopyMuxEvent::IndexedInit(
                indexed_init.ok_or("copy_init_missing")?,
            ));
        } else {
            let policy = copy_cut_policy(scale);
            self.kernel = Some(
                VerifiedCopyKernel::new(
                    (*canonical).clone(),
                    (*av).clone(),
                    policy,
                    self.tracks,
                    self.retain_parameter_sets,
                    self.ceiling,
                    self.ceiling,
                )
                .map_err(|error| format!("copy_kernel_init:{error:?}"))?,
            );
            events.push(CopyMuxEvent::Init { canonical, av });
        }
        self.normalizers = Some(normalizers);
        Ok(())
    }
    fn pair(&mut self, events: &mut Vec<CopyMuxEvent>) -> Result<(), String> {
        if self.normalizers.is_none() {
            return Ok(());
        }
        while let Some((canonical, clock)) = self.canonical.front() {
            let Some(av) = self.av.front() else {
                break;
            };
            let normalizers = self.normalizers.as_ref().ok_or("copy_init_missing")?;
            let video = normalizers
                .canonical_init()
                .video()
                .ok_or("copy_video_missing")?;
            let packets = canonical
                .kept()
                .track(video.id)
                .ok_or("copy_video_missing")?
                .sample_count();
            let first_sequence = clock
                .next_packet_sequence
                .checked_sub(packets as u64)
                .ok_or("copy_inspection_sequence")?;
            if self.inspect_hevc && self.inspected.len() < packets {
                break;
            }
            if av
                .track(
                    normalizers
                        .av_init()
                        .video()
                        .ok_or("copy_video_missing")?
                        .id,
                )
                .is_none()
            {
                return Err("copy_companion_video_missing".into());
            }
            let inspection = if self.inspect_hevc {
                Some(inspect_canonical_row(
                    canonical.kept(),
                    normalizers.canonical_init(),
                    clock,
                    first_sequence,
                    self.inspected.iter().take(packets),
                )?)
            } else {
                None
            };
            let (mut canonical, clock) = self.canonical.pop_front().ok_or("copy_pair_missing")?;
            let mut av = self.av.pop_front().ok_or("copy_pair_missing")?;
            self.queued_fragments -= 2;
            self.queued_bytes -= canonical.held_len() + av.len();
            if self.inspect_hevc {
                self.inspected.drain(..packets);
            }
            let normalizers = self.normalizers.as_mut().ok_or("copy_init_missing")?;
            let indexed_row = self
                .indexed
                .as_ref()
                .map(|indexed| match indexed.next {
                    Some(next) => Ok(next),
                    None => indexed.index.rows[..=indexed.target]
                        .binary_search_by_key(&clock.canonical_dts, |row| row.dts)
                        .map_err(|_| "copy_index_missing_landing"),
                })
                .transpose()?;
            let raw_av = self
                .indexed
                .as_ref()
                .zip(indexed_row)
                .filter(|(indexed, row)| *row >= indexed.target)
                .map(|_| av.bytes.clone());
            normalizers
                .normalize_pair(&mut canonical, &mut av)
                .map_err(normalization_error)?;
            if let Some(generation) = self.hdr10plus.clone() {
                if let Err(reason) = write_generated_pair(
                    &generation,
                    &clock,
                    normalizers.canonical_init(),
                    normalizers.av_init(),
                    &mut canonical,
                    &mut av,
                )? {
                    // The range's identity names the scan: plain bytes from
                    // here would be served under it, so the copy fails.
                    return Err(format!("copy_hdr10plus_untimed:{reason}"));
                }
            }
            let av_video = normalizers.av_init().video().ok_or("copy_video_missing")?;
            let av_dts = av
                .track(av_video.id)
                .ok_or("copy_video_missing")?
                .base_decode_time;
            let timescale = av_video.timescale;
            let segments = if let Some((indexed, row)) = self.indexed.as_mut().zip(indexed_row) {
                let expected = indexed.index.rows.get(row).ok_or("copy_index_extra_row")?;
                indexed
                    .pair
                    .as_mut()
                    .ok_or("copy_kernel_missing")?
                    .verify(&canonical, clock, &av, Some(expected))
                    .map_err(|error| format!("copy_index_row:{error:?}"))?;
                indexed.next = Some(row + 1);
                Vec::new()
            } else {
                self.kernel
                    .as_mut()
                    .ok_or("copy_kernel_missing")?
                    .push(&canonical, clock, av, None)
                    .map_err(|error| match error {
                        plurx_core::segplan::verified_copy::VerifiedCopyError::TargetExceeded => {
                            "copy_target_exceeded".to_owned()
                        }
                        other => format!("copy_fragment_verification:{other:?}"),
                    })?
            };
            if let Some(inspection) = inspection {
                if self
                    .row_inspections
                    .insert(inspection.dts, inspection)
                    .is_some()
                {
                    return Err("copy_row_overlap".into());
                }
            }
            if self.first_pair {
                self.first_pair = false;
                events.push(CopyMuxEvent::Origin {
                    first_packet: clock.first_packet,
                    canonical_dts: clock.canonical_dts,
                    av_dts,
                    timescale,
                });
            }
            if let Some(bytes) = raw_av {
                events.push(CopyMuxEvent::IndexedAv(bytes));
            }
            self.outputs(segments, events)?;
        }
        Ok(())
    }
    fn outputs(
        &mut self,
        segments: Vec<VerifiedCopySegment>,
        events: &mut Vec<CopyMuxEvent>,
    ) -> Result<(), String> {
        for segment in segments {
            let mut inspections = Vec::new();
            if self.inspect_hevc {
                for row in &segment.rows {
                    inspections.push(
                        self.row_inspections
                            .remove(&row.dts)
                            .ok_or("copy_inspection_missing")?,
                    );
                }
            }
            events.push(CopyMuxEvent::Segment(ObservedCopySegment {
                segment,
                row_inspections: inspections,
            }));
        }
        Ok(())
    }
    /// Caller must first establish successful actual child exit and all four
    /// joined pipes. This validates observations only, never whole-source proof.
    pub(crate) fn finish(mut self) -> Result<(Vec<CopyMuxEvent>, Option<RangeInspection>), String> {
        self.finish_indexed()
    }

    pub(crate) fn finish_indexed(
        &mut self,
    ) -> Result<(Vec<CopyMuxEvent>, Option<RangeInspection>), String> {
        if self.failed || !self.av_eof || !self.media_eof || !self.clock_eof || !self.diagnostic_eof
        {
            return Err("copy_output_incomplete".into());
        }
        self.pump_observations()?;
        self.assembler.finish().map_err(observation_error)?;
        let mut events = Vec::new();
        self.pair(&mut events)?;
        if !self.canonical.is_empty()
            || !self.pending_media.is_empty()
            || !self.pending_clock.is_empty()
            || !self.inspected.is_empty()
        {
            return Err("copy_pair_incomplete".into());
        }
        let video_id = self
            .normalizers
            .as_ref()
            .ok_or("copy_init_missing")?
            .av_init()
            .video()
            .ok_or("copy_video_missing")?
            .id;
        if let Some(indexed) = self.indexed.as_ref() {
            if indexed.next != Some(indexed.index.rows.len()) {
                return Err("copy_index_early_eof".into());
            }
            while let Some(audio) = self.av.pop_front() {
                if audio.track(video_id).is_some() {
                    return Err("copy_index_extra_row".into());
                }
                events.push(CopyMuxEvent::IndexedAv(audio.bytes));
            }
            return Ok((events, None));
        }
        while let Some(audio) = self.av.pop_front() {
            if audio.track(video_id).is_some() {
                return Err("copy_pair_incomplete".into());
            }
            self.kernel
                .as_mut()
                .ok_or("copy_kernel_missing")?
                .push_audio_only(audio)
                .map_err(|error| format!("copy_audio_tail:{error:?}"))?;
        }
        let segments = self
            .kernel
            .take()
            .ok_or("copy_kernel_missing")?
            .finish()
            .map_err(|error| match error {
                plurx_core::segplan::verified_copy::VerifiedCopyError::TargetExceeded => {
                    "copy_target_exceeded".to_owned()
                }
                other => format!("copy_finish:{other:?}"),
            })?;
        self.outputs(segments, &mut events)?;
        if !self.row_inspections.is_empty() {
            return Err("copy_inspection_incomplete".into());
        }
        Ok((events, self.inspection.take()))
    }
}

pub(crate) fn copy_cut_policy(timescale: u32) -> fmp4::CutPolicy {
    fmp4::CutPolicy::new(
        plurx_core::transcode::COPY_SEGMENT_SECONDS,
        plurx_core::transcode::COPY_FIRST_SEGMENT_SECONDS,
        plurx_core::transcode::COPY_SEGMENT_MAX_BYTES,
        plurx_core::transcode::COPY_SEGMENT_MAX_SECS,
        timescale,
    )
    .with_strict_max_seconds(SEGMENT_STRICT_MAX_SECONDS, timescale)
}

/// One canonical row's inspection: its own packets' slice counts and one
/// configuration digest from the header trace, and its own HDR10 SEI facts.
/// `inspected` is exactly the row's packets, in order, the first of them
/// `first_sequence`; `canonical` is the row's fragment before conversion.
/// Playback ranges, Analysis fills and the content-analysis pass's copy
/// ride-along all inspect a row here.
pub(crate) fn inspect_canonical_row<'a>(
    canonical: &Fragment,
    canonical_init: &Init,
    clock: &SourceFragmentClock,
    first_sequence: u64,
    inspected: impl Iterator<Item = &'a PacketInspection>,
) -> Result<CopyRowInspection, String> {
    let mut packets = 0u64;
    let mut slices = 0u64;
    let mut configuration = None;
    for (offset, packet) in inspected.enumerate() {
        if packet.sequence != first_sequence + offset as u64 || packet.slices == 0 {
            return Err("copy_inspection_sequence".into());
        }
        if configuration
            .as_ref()
            .is_some_and(|digest| digest != &packet.configuration_sha256)
        {
            return Err("copy_init_contract_changed".into());
        }
        configuration = Some(packet.configuration_sha256.clone());
        slices = slices
            .checked_add(packet.slices)
            .ok_or("copy_inspection_overflow")?;
        packets += 1;
    }
    // Every sample of the canonical fragment, as the legacy index
    // pass scans it. Legacy scans after Dolby Vision conversion;
    // conversion rewrites only RPU NAL units (type 62), never the
    // prefix SEI that carries 137/144, so before is the same scan.
    // The canonical sample keeps each complete SEI. An unreadable SEI
    // records a row conflict for sealing, while the viewer's copy continues.
    let mut hdr10 = fmp4::Hdr10IndexMetadata::default();
    let hdr10_conflict = hdr10.observe_fragment(canonical, canonical_init).is_err();
    if hdr10_conflict {
        hdr10 = fmp4::Hdr10IndexMetadata::default();
    }
    Ok(CopyRowInspection {
        dts: clock.canonical_dts,
        duration: clock.duration,
        packets,
        slices,
        configuration_sha256: configuration.ok_or("copy_inspection_missing")?,
        hdr10_mastering: hdr10.mastering().map(hex::encode),
        hdr10_light: hdr10.light(),
        hdr10_conflict,
    })
}

fn normalization_error(error: CopyNormalizationError) -> String {
    match error {
        CopyNormalizationError::ContractChanged | CopyNormalizationError::ParameterSetsChanged => {
            "copy_init_contract_changed".into()
        }
        other => other.to_string(),
    }
}

fn av_observation_error(error: fmp4::Fmp4Error) -> String {
    if error.unsupported_kind() == Some(fmp4::Fmp4UnsupportedKind::InitContractChanged) {
        "copy_init_contract_changed".into()
    } else {
        "copy_av_invalid".into()
    }
}
fn observation_error(error: plurx_core::segplan::observed_range::ObservationError) -> String {
    use plurx_core::segplan::observed_range::ObservationError;
    match error {
        ObservationError::InitContractChanged => "copy_init_contract_changed".into(),
        ObservationError::Clock => "copy_clock_unknown".into(),
        _ => "copy_canonical_observation_failed".into(),
    }
}

/// Write the generated message into both twins of one pair. `Ok(Err(_))`:
/// the pair cannot be timed or written and was left as it was (the caller
/// fails the copy, whose identity names the scan). `Err(_)`: the canonical
/// twin was written but the AV twin refused, so the pair no longer matches.
fn write_generated_pair(
    generation: &plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration,
    clock: &SourceFragmentClock,
    canonical_init: &Init,
    av_init: &Init,
    canonical: &mut TrimmedFragment,
    av: &mut Fragment,
) -> Result<Result<(), &'static str>, String> {
    let source_time_base = (
        clock.first_packet.time_base_num,
        clock.first_packet.time_base_den,
    );
    if source_time_base != generation.time_base {
        return Ok(Err("hdr10plus_scan_time_base"));
    }
    let timed = |init: &Init, fragment: &Fragment| {
        let video = init.video()?;
        Some(plurx_core::transcode::dv_refit_serve::SourceClock {
            track_timescale: video.timescale,
            track_ticks: i128::from(fragment.track(video.id)?.base_decode_time),
            source_pts: clock.first_packet.dts,
            source_time_base,
        })
    };
    let (Some(canonical_clock), Some(av_clock)) =
        (timed(canonical_init, canonical.kept()), timed(av_init, av))
    else {
        return Ok(Err("hdr10plus_no_video_track"));
    };
    let payload = |clock: plurx_core::transcode::dv_refit_serve::SourceClock| {
        move |time: fmp4::SampleTime| {
            let pts = clock
                .source_pts(time.presentation())
                .map_err(|error| fmp4::Fmp4Error::Unsupported(error.to_string()))?;
            Ok(crate::hdr10plus_copy_serving::payload_at(generation, pts))
        }
    };
    if fmp4::write_st2094_40_fragment(
        canonical.kept_mut(),
        canonical_init,
        payload(canonical_clock),
    )
    .is_err()
    {
        return Ok(Err("hdr10plus_write_refused"));
    }
    fmp4::write_st2094_40_fragment(av, av_init, payload(av_clock))
        .map(|_| Ok(()))
        .map_err(|error| format!("copy_hdr10plus_pair:{error}"))
}

#[cfg(test)]
mod hold_tests {
    use super::{admission_charge, CopyMuxEvent, ObservedCopyMux};
    use crate::copyrange::meter::HoldMirror;
    /// A copy's audio track rate, as the recipe reserves for AAC.
    const AUDIO: u32 = 256_000;
    use crate::admission::{CopyMemoryPool, CopyPriority};
    use crate::copyrange::pipes::{CopyPipeEvent, CopyPipeKind};
    use plurx_core::fmp4::{FragmentReader, Unit};
    use std::sync::Arc;

    const AUTHORED: &[u8] =
        include_bytes!("../../../plurx-core/tests/fixtures/dv-runtime/authored.mp4");

    /// The fixture's init bytes and its one fragment's bytes.
    fn authored() -> (
        Vec<u8>,
        Vec<u8>,
        plurx_core::fmp4::Init,
        plurx_core::fmp4::Fragment,
    ) {
        let mut reader = FragmentReader::new();
        reader.push(AUTHORED);
        let (mut init, mut fragment) = (None, None);
        while let Some(unit) = reader.next_unit().expect("authored MP4 parses") {
            match unit {
                Unit::Init(value) => init = Some(value),
                Unit::Fragment(value) => fragment = Some(value),
                Unit::Trailer => {}
            }
        }
        let (init, fragment) = (init.expect("init"), fragment.expect("fragment"));
        (init.bytes.clone(), fragment.bytes.clone(), init, fragment)
    }

    async fn mux() -> ObservedCopyMux {
        let pool = CopyMemoryPool::new(1 << 30);
        let memory = pool
            .acquire(1, CopyPriority::Live, tokio::time::Instant::now())
            .await
            .expect("memory");
        mux_with(Arc::new(memory)).await
    }

    async fn mux_with(memory: Arc<crate::admission::CopyMemoryPermit>) -> ObservedCopyMux {
        let (_, _, init, fragment) = authored();
        mux_of(&init, &fragment, memory)
    }

    /// A mux for the copy whose head is `init` and `fragment`.
    fn mux_of(
        init: &plurx_core::fmp4::Init,
        fragment: &plurx_core::fmp4::Fragment,
        memory: Arc<crate::admission::CopyMemoryPermit>,
    ) -> ObservedCopyMux {
        let mut file = crate::copy_normalization::tests::non_dolby_file();
        file.size = AUTHORED.len() as i64;
        let contract = Arc::new(
            crate::copy_normalization::CopyNormalizationContract::from_head(
                &file,
                plurx_core::transcode::CopyVideoOptions::new(false, false),
                init,
                fragment,
            )
            .expect("contract"),
        );
        ObservedCopyMux::new(
            contract,
            plurx_core::segplan::ranges::SourceTimestamp {
                dts: 0,
                time_base_num: 1,
                time_base_den: 1000,
            },
            0,
            plurx_core::segplan::TrackDurations {
                video_ms: 125,
                audio_ms: 0,
                audio_bits_per_second: 0,
            },
            plurx_core::transcode::CopyVideoOptions::new(false, false),
            false,
            memory,
        )
        .expect("mux")
    }

    /// A copy is admitted for one segment of the file's own rate, twice
    /// (the kernel's pending AV and its merge clone), never more than two
    /// byte-capped segments, and two full segments when the rate is unknown.
    #[test]
    fn a_copy_is_admitted_for_its_files_rate() {
        let segment_max = plurx_core::transcode::COPY_SEGMENT_MAX_BYTES as u64;
        // 1 MB/s: 16 MB per 16 s.
        assert_eq!(
            admission_charge(100_000_000, Some(100_000), AUDIO),
            32_000_000
        );
        // 70 MB/s (a 4K remux): capped at the segment byte ceiling.
        assert_eq!(
            admission_charge(7_000_000_000, Some(100_000), AUDIO),
            2 * segment_max
        );
        assert_eq!(admission_charge(100, None, AUDIO), 2 * segment_max);
        assert_eq!(admission_charge(100, Some(0), AUDIO), 2 * segment_max);
    }

    /// The held figure counts every hold the mux has: here the AV pipe's
    /// framed fragment waiting for its pair, then what is kept of the
    /// canonical fragment being framed. What accepting the next event needs
    /// adds its bytes and two of the largest fragment seen, for the
    /// transient copies.
    #[tokio::test]
    async fn the_held_figure_counts_every_hold() {
        let (init, fragment, _, framed) = authored();
        let mut mux = mux().await;
        assert_eq!(mux.held(), 0);
        mux.feed(CopyPipeEvent::Data(CopyPipeKind::Av, init.clone()))
            .expect("AV init");
        mux.feed(CopyPipeEvent::Data(CopyPipeKind::Av, fragment.clone()))
            .expect("AV fragment");
        assert_eq!(mux.held(), framed.len() as u64, "the unpaired AV fragment");
        let half = fragment[..fragment.len() / 2].to_vec();
        let next = CopyPipeEvent::Data(CopyPipeKind::Canonical, half.clone());
        assert_eq!(
            mux.need_for(&next),
            framed.len() as u64 + half.len() as u64 + 2 * framed.len() as u64
        );
        let events = mux
            .feed(CopyPipeEvent::Data(CopyPipeKind::Canonical, init))
            .expect("canonical init");
        assert!(events
            .iter()
            .all(|event| !matches!(event, CopyMuxEvent::Segment(_))));
        mux.feed(next).expect("half a canonical fragment");
        assert!(
            mux.held() > framed.len() as u64 && mux.held() <= (framed.len() + half.len()) as u64,
            "what is kept of the canonical fragment being framed is held too"
        );
    }

    #[tokio::test]
    async fn indexed_copy_releases_only_the_raw_av_pair_with_the_exact_seeked_row() {
        use plurx_core::segplan::{FragmentIndex, IndexRow, SourceIdentity};

        let (init_bytes, fragment_bytes, init, fragment) = authored();
        let video = init.video().expect("video");
        let wanted = u64::from(video.timescale) * 2;
        let make_clock = || {
            let mut clock = format!("#tb 0: 1/{}\n#media_type 0: video\n", video.timescale);
            let mut dts = i64::try_from(wanted).expect("fixture timestamp");
            for sample in fragment.track(video.id).expect("video").samples() {
                clock.push_str(&format!(
                    "0, {dts}, {}, {}, {}, 0x00000000\n",
                    dts + sample.cto,
                    sample.duration,
                    sample.size,
                ));
                dts += i64::from(sample.duration);
            }
            clock.into_bytes()
        };
        let mut expected = IndexRow::from_fragment(&fragment, &init).expect("canonical row");
        expected.dts = wanted;
        for wrong in [false, true] {
            let mut row = expected.clone();
            if wrong {
                row.video_bytes += 1;
            }
            let mut mux = mux().await;
            mux.expect_index(
                Arc::new(FragmentIndex::new(
                    video.timescale,
                    vec![row],
                    "fixture",
                    SourceIdentity::new(1, 1, "fixture"),
                )),
                0,
            )
            .expect("the existing plan starts at this row");
            for (pipe, bytes) in [
                (CopyPipeKind::Av, init_bytes.clone()),
                (CopyPipeKind::Canonical, init_bytes.clone()),
                (CopyPipeKind::Av, fragment_bytes.clone()),
                (CopyPipeKind::Canonical, fragment_bytes.clone()),
            ] {
                let events = mux
                    .feed(CopyPipeEvent::Data(pipe, bytes))
                    .expect("pair inputs");
                assert!(events
                    .iter()
                    .all(|event| !matches!(event, CopyMuxEvent::IndexedAv(_))));
            }
            let events = mux.feed(CopyPipeEvent::Data(CopyPipeKind::Clock, make_clock()));
            if wrong {
                assert_eq!(
                    events.err().as_deref(),
                    Some("copy_index_row:ExpectedRowMismatch")
                );
                continue;
            }
            let events = events.expect("the exact row");
            assert!(matches!(events.as_slice(), [
                CopyMuxEvent::Origin { canonical_dts, .. },
                CopyMuxEvent::IndexedAv(bytes),
            ] if *canonical_dts == wanted && bytes == &fragment_bytes));
        }
    }

    /// A real HEVC copy, fed as both twins with its own packet clock, comes
    /// out verified with every published sample carrying its own source
    /// picture's generated HDR10+ shot message: the twins stay size-equal.
    #[tokio::test]
    async fn every_relayed_sample_carries_its_pictures_generated_hdr10plus() {
        // The source clock equal to the copy's, and two seconds ahead of it,
        // as a seeked copy's packet clock is.
        for seconds in [0, 2] {
            relayed_samples_carry_generated_hdr10plus(seconds).await;
        }
    }

    async fn relayed_samples_carry_generated_hdr10plus(offset_seconds: i64) {
        use plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration;
        use plurx_core::testfixtures;
        use plurx_core::transcode::hdr10plus_scan::GeneratedShot;

        let stream = testfixtures::video_only_pipe("closed-gop");
        let mut reader = FragmentReader::new();
        reader.push(&stream);
        let (mut init, mut fragments) = (None, Vec::new());
        while let Some(unit) = reader.next_unit().expect("the fixture parses") {
            match unit {
                Unit::Init(value) => init = Some(value),
                Unit::Fragment(fragment) => fragments.push(fragment),
                Unit::Trailer => {}
            }
        }
        let init = init.expect("init");
        let video = init.video().expect("video").clone();
        let ticks = i64::from(video.timescale);
        let offset = offset_seconds * ticks;
        // Three shots on the source clock (time base 1/timescale).
        let shot = |first_pts, end_pts, tag| GeneratedShot {
            first_pts,
            end_pts,
            payload: testfixtures::st2094_40(tag),
        };
        let generation = Arc::new(Hdr10PlusGeneration {
            file_id: 1,
            size: 1,
            mtime: 1,
            version: plurx_core::transcode::hdr10plus_scan::HDR10PLUS_GENERATION_VERSION.into(),
            digest: String::new(),
            time_base: (1, video.timescale),
            shots: vec![
                shot(-ticks, 3 * ticks, 1),
                shot(3 * ticks, 7 * ticks, 2),
                shot(7 * ticks, 100 * ticks, 3),
            ],
            failure: None,
        });
        let pool = CopyMemoryPool::new(1 << 30);
        let memory = pool
            .acquire(1 << 29, CopyPriority::Live, tokio::time::Instant::now())
            .await
            .expect("memory");
        let mut mux =
            mux_of(&init, &fragments[0], Arc::new(memory)).with_hdr10plus(Arc::clone(&generation));
        let mut events = Vec::new();
        for kind in [CopyPipeKind::Canonical, CopyPipeKind::Av] {
            events.extend(
                mux.feed(CopyPipeEvent::Data(kind, init.bytes.clone()))
                    .expect("init"),
            );
        }
        let mut header = Some(format!(
            "#tb 0: 1/{}\n#media_type 0: video\n",
            video.timescale
        ));
        for fragment in &fragments {
            let track = fragment.track(video.id).expect("video");
            let mut clock = header.take().unwrap_or_default();
            let mut dts = track.base_decode_time as i64;
            for sample in track.samples() {
                clock.push_str(&format!(
                    "0, {}, {}, {}, {}, 0x00000000\n",
                    dts + offset,
                    dts + offset + sample.cto,
                    sample.duration,
                    sample.size
                ));
                dts += i64::from(sample.duration);
            }
            for event in [
                CopyPipeEvent::Data(CopyPipeKind::Canonical, fragment.bytes.clone()),
                CopyPipeEvent::Data(CopyPipeKind::Clock, clock.into_bytes()),
                CopyPipeEvent::Data(CopyPipeKind::Av, fragment.bytes.clone()),
            ] {
                events.extend(mux.feed(event).expect("a pair"));
            }
        }
        // The stream's own trailer, after its last fragment.
        let consumed = init.bytes.len() + fragments.iter().map(|f| f.bytes.len()).sum::<usize>();
        let trailer = stream[consumed..].to_vec();
        for kind in [CopyPipeKind::Canonical, CopyPipeKind::Av] {
            events.extend(
                mux.feed(CopyPipeEvent::Data(kind, trailer.clone()))
                    .expect("trailer"),
            );
        }
        for kind in [
            CopyPipeKind::Canonical,
            CopyPipeKind::Av,
            CopyPipeKind::Clock,
            CopyPipeKind::Diagnostic,
        ] {
            events.extend(mux.feed(CopyPipeEvent::Eof(kind)).expect("eof"));
        }
        let mut published = Vec::new();
        for event in events {
            if let CopyMuxEvent::Segment(segment) = event {
                published.extend(segment.segment.media.bytes);
            }
        }
        assert!(!published.is_empty(), "the copy published segments");
        let mut reader = FragmentReader::new();
        reader.push(&init.bytes);
        reader.push(&published);
        let mut shots = std::collections::BTreeSet::new();
        let mut samples = 0;
        while let Some(unit) = reader.next_unit().expect("published parses") {
            let Unit::Fragment(fragment) = unit else {
                continue;
            };
            let track = fragment.track(video.id).expect("video");
            let mut dts = track.base_decode_time as i64;
            for ((sample, bytes), _) in fragment
                .samples_with_bytes(video.id)
                .into_iter()
                .zip(track.samples())
            {
                let pts = dts + sample.cto + offset;
                let message = plurx_core::fmp4::sample_st2094_40(bytes.expect("sample"), 4)
                    .expect("parses")
                    .expect("every sample carries a message");
                let expected = crate::hdr10plus_copy_serving::payload_at(&generation, pts)
                    .expect("inside a shot");
                assert_eq!(&message[..], &expected[..], "sample at {pts}");
                shots.insert(expected.to_vec());
                dts += i64::from(sample.duration);
                samples += 1;
            }
        }
        assert!(samples > 0);
        assert_eq!(shots.len(), 3, "the copy crosses both cuts");
    }

    /// The fragment with the most bytes across the Dolby Vision fixtures: a
    /// video-only copy with a Profile 7 RPU after every sample's slices.
    fn largest_dolby_fragment() -> (plurx_core::fmp4::Init, plurx_core::fmp4::Fragment) {
        use plurx_core::testfixtures;
        let mut largest = None;
        for kind in ["closed-gop", "open-gop", "clean-cra"] {
            let stream = testfixtures::with_dolby_vision_rpus(&testfixtures::video_only_pipe(kind));
            let mut reader = FragmentReader::new();
            reader.push(&stream);
            let mut init = None;
            while let Some(unit) = reader.next_unit().expect("the fixture parses") {
                match unit {
                    Unit::Init(value) => init = Some(value),
                    Unit::Fragment(fragment) => {
                        let size = fragment.len();
                        if largest.as_ref().is_none_or(
                            |(_, held): &(_, plurx_core::fmp4::Fragment)| held.len() < size,
                        ) {
                            largest = Some((init.clone().expect("init"), fragment));
                        }
                    }
                    Unit::Trailer => {}
                }
            }
        }
        largest.expect("a fragment")
    }

    /// A canonical fragment is held as what is kept of it, without its slice
    /// data: while it is framed, while it waits for its clock, and while it
    /// waits for its AV pair. On the largest Dolby Vision fixture fragment
    /// that is under a tenth of the fragment.
    #[tokio::test]
    async fn a_canonical_fragment_is_held_without_its_slice_data() {
        let (init, whole) = largest_dolby_fragment();
        let kept = plurx_core::testfixtures::trimmed(&init, &whole, usize::MAX).held_len() as u64;
        assert!(kept * 10 < whole.len() as u64, "{kept} of {}", whole.len());
        let pool = CopyMemoryPool::new(1 << 30);
        let memory = pool
            .acquire(1 << 29, CopyPriority::Live, tokio::time::Instant::now())
            .await
            .expect("memory");
        let mut mux = mux_of(&init, &whole, Arc::new(memory));
        mux.feed(CopyPipeEvent::Data(
            CopyPipeKind::Canonical,
            init.bytes.clone(),
        ))
        .expect("canonical init");
        assert_eq!(mux.held(), 0);
        for chunk in whole.bytes.chunks(4096) {
            mux.feed(CopyPipeEvent::Data(CopyPipeKind::Canonical, chunk.to_vec()))
                .expect("canonical chunk");
            assert!(mux.held() <= kept + 8, "held {} while framing", mux.held());
        }
        assert_eq!(mux.held(), kept, "framed, waiting for its clock");
        assert_eq!(mux.largest_fragment, 0);

        let video = init.video().expect("video");
        let mut clock = format!("#tb 0: 1/{}\n#media_type 0: video\n", video.timescale);
        let mut dts = 0i64;
        for sample in whole.track(video.id).expect("video").samples() {
            clock.push_str(&format!(
                "0, {}, {}, {}, {}, 0x00000000\n",
                dts,
                dts + sample.cto,
                sample.duration,
                sample.size
            ));
            dts += i64::from(sample.duration);
        }
        mux.feed(CopyPipeEvent::Data(CopyPipeKind::Clock, clock.into_bytes()))
            .expect("its clock");
        assert_eq!(mux.canonical.len(), 1, "released to wait for its AV pair");
        assert_eq!(mux.held(), kept, "waiting for its AV pair");
        assert_eq!(mux.largest_fragment as u64, kept);
    }

    /// Before an event is fed, the copy's charge is fitted to what it needs:
    /// a live copy grows at once; a background copy that does not fit waits
    /// (no pipe is read meanwhile), and its phase's stop ends that wait.
    #[tokio::test(start_paused = true)]
    async fn an_event_is_fed_only_once_its_memory_is_charged() {
        let (init, _, _, _) = authored();
        let event = CopyPipeEvent::Data(CopyPipeKind::Av, init.clone());
        let stop = tokio_util::sync::CancellationToken::new();
        let live = mux().await;
        live.fit(&event, &stop, &HoldMirror::default())
            .await
            .expect("a live copy grows at once");
        assert!(live.memory().bytes() >= init.len() as u64);

        let pool = CopyMemoryPool::with_ceiling(100, 1 << 40);
        let fill = pool
            .acquire(1, CopyPriority::Background, tokio::time::Instant::now())
            .await
            .expect("an empty pool grants");
        let _viewer = pool
            .acquire(99, CopyPriority::Live, tokio::time::Instant::now())
            .await
            .expect("the viewer fits");
        let background = mux_with(Arc::new(fill)).await;
        let stopping = stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            stopping.cancel();
        });
        let began = tokio::time::Instant::now();
        // Bounded: a wait that ignored its stop would hang here.
        assert_eq!(
            tokio::time::timeout(
                std::time::Duration::from_secs(30),
                background.fit(&event, &stop, &HoldMirror::default())
            )
            .await
            .expect("the stop ends the wait"),
            Err("copy_range_cancelled".to_owned()),
            "it waited for memory until its phase stopped"
        );
        assert_eq!(began.elapsed(), std::time::Duration::from_secs(5));
    }

    /// A live copy whose growth would pass the node's total waits for
    /// another copy to end. The wait is mirrored for exactly as long as it
    /// lasts (so the stall rule can excuse it) and its length is returned;
    /// growth granted at once leaves the mirror untouched.
    #[tokio::test(start_paused = true)]
    async fn a_live_wait_at_the_node_total_is_mirrored_and_timed() {
        let (init, _, _, _) = authored();
        let event = CopyPipeEvent::Data(CopyPipeKind::Av, init.clone());
        let stop = tokio_util::sync::CancellationToken::new();
        let waiting = HoldMirror::default();
        let quiet = mux().await;
        assert_eq!(
            quiet.fit(&event, &stop, &waiting).await,
            Ok(std::time::Duration::ZERO)
        );
        let untouched = waiting.mark();
        assert!(!waiting.held_since(untouched), "granted at once is no wait");

        let ceiling = 1 << 20;
        let pool = CopyMemoryPool::with_ceiling(1 << 30, ceiling);
        let other = pool
            .acquire(ceiling - 1, CopyPriority::Live, tokio::time::Instant::now())
            .await
            .expect("the other copy");
        let live = mux_with(Arc::new(
            pool.acquire(1, CopyPriority::Live, tokio::time::Instant::now())
                .await
                .expect("an over-budget live arrival within the node"),
        ))
        .await;
        let mark = waiting.mark();
        let ending = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(7)).await;
            drop(other);
        });
        let fitting = live.fit(&event, &stop, &waiting);
        tokio::pin!(fitting);
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), &mut fitting)
                .await
                .is_err(),
            "the node's total cannot take it yet"
        );
        assert!(waiting.is_held(), "mirrored while it waits");
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(30), fitting)
                .await
                .expect("the other copy's ending relieves it"),
            Ok(std::time::Duration::from_secs(7))
        );
        assert!(!waiting.is_held(), "cleared once granted");
        assert!(waiting.held_since(mark), "a wait since the mark is visible");
        ending.await.expect("ending");
    }

    /// After a cut, the charge returns to what the copy still holds; a fit
    /// that would pass the node's memory ends the copy as too large.
    #[tokio::test]
    async fn a_charge_settles_and_never_passes_the_node() {
        let (init, _, _, _) = authored();
        let pool = CopyMemoryPool::with_ceiling(1 << 30, 1 << 20);
        let memory = Arc::new(
            pool.acquire(1 << 19, CopyPriority::Live, tokio::time::Instant::now())
                .await
                .expect("memory"),
        );
        let mux = mux_with(Arc::clone(&memory)).await;
        mux.settle().await;
        assert!(memory.bytes() < 1 << 19, "an idle mux keeps only its floor");
        let huge = CopyPipeEvent::Data(CopyPipeKind::Av, vec![0; 2 << 20]);
        let stop = tokio_util::sync::CancellationToken::new();
        assert_eq!(
            mux.fit(&huge, &stop, &HoldMirror::default()).await,
            Err("copy_range_input_limit".to_owned())
        );
        let small = CopyPipeEvent::Data(CopyPipeKind::Av, init);
        mux.fit(&small, &stop, &HoldMirror::default())
            .await
            .expect("within the node");
    }

    /// The held figure is every hold: dropping any term from it fails here.
    #[test]
    fn the_held_figure_sums_every_hold() {
        let one = |part: &str| {
            let mut parts = super::HeldParts::default();
            match part {
                "queued" => parts.queued = 1000,
                "av_reader" => parts.av_reader = 1000,
                "assembler" => parts.assembler = 1000,
                "kernel" => parts.kernel_pending = 1000,
                "inspections" => parts.inspections = 10,
                "rows" => parts.rows = 10,
                _ => unreachable!(),
            }
            parts.figure()
        };
        assert_eq!(one("queued"), 1000);
        assert_eq!(one("av_reader"), 1000);
        assert_eq!(one("assembler"), 1000);
        assert_eq!(one("kernel"), 2000, "the pending AV and its merge clone");
        assert_eq!(one("inspections"), 10 * super::INSPECTION_BYTES as u64);
        assert_eq!(one("rows"), 10 * super::ROW_INSPECTION_BYTES as u64);
    }

    /// Before a fragment is framed, the transient copies it will cost are
    /// already charged: the event that completes a larger fragment than any
    /// seen needs two of it.
    #[tokio::test]
    async fn a_larger_fragment_is_charged_before_it_is_framed() {
        let (init, fragment, _, _) = authored();
        let mut mux = mux().await;
        mux.feed(CopyPipeEvent::Data(CopyPipeKind::Av, init))
            .expect("AV init");
        let event = CopyPipeEvent::Data(CopyPipeKind::Av, fragment.clone());
        assert!(mux.need_for(&event) >= 3 * fragment.len() as u64);
    }

    /// A clock line can release the framed fragment and frame the next from
    /// the canonical backlog: that backlog is charged as framing before the
    /// clock is fed.
    #[tokio::test]
    async fn a_clock_is_charged_for_the_backlog_it_releases() {
        let (init, fragment, _, _) = authored();
        let mut mux = mux().await;
        for bytes in [init, fragment.clone(), fragment.clone()] {
            mux.feed(CopyPipeEvent::Data(CopyPipeKind::Canonical, bytes))
                .expect("canonical");
        }
        let clock = CopyPipeEvent::Data(CopyPipeKind::Clock, Vec::new());
        // What is kept of the framed fragment, and the unframed one whole.
        let backlog = (mux.assembler.held_bytes() + fragment.len()) as u64;
        assert!(mux.assembler.held_bytes() > 0);
        assert!(
            mux.need_for(&clock) >= mux.held() + 2 * backlog,
            "two fragments' backlog: {} over {}",
            mux.need_for(&clock),
            mux.held()
        );
    }

    /// A zero or implausible size is not a rate: such a file is admitted as
    /// unknown, for two full segments.
    #[test]
    fn an_unknown_or_implausible_size_is_not_a_zero_charge() {
        let full = 2 * plurx_core::transcode::COPY_SEGMENT_MAX_BYTES as u64;
        assert_eq!(admission_charge(0, Some(100_000), AUDIO), full);
        assert_eq!(admission_charge(-5, Some(100_000), AUDIO), full);
        // 100 bytes over 100 s, as a file scanned while still growing reports.
        assert_eq!(admission_charge(100, Some(100_000), AUDIO), full);
        // The floor is the copy's own audio rate: 500 kb/s is a rate beside
        // 256 kb/s audio, and below the 640 kb/s audio a passthrough carries.
        let rate = 500_000 / 8 * 100;
        assert!(admission_charge(rate, Some(100_000), 256_000) < full);
        assert_eq!(admission_charge(rate, Some(100_000), 640_000), full);
    }

    /// One pipe far ahead of the other is the child's protocol fault, named
    /// as such, never "too large".
    #[tokio::test]
    async fn skew_between_pipes_has_its_own_code() {
        let (init, fragment, _, _) = authored();
        let mut mux = mux().await;
        mux.feed(CopyPipeEvent::Data(CopyPipeKind::Av, init))
            .expect("AV init");
        let mut refused = None;
        for _ in 0..16 {
            if let Err(error) = mux.feed(CopyPipeEvent::Data(CopyPipeKind::Av, fragment.clone())) {
                refused = Some(error);
                break;
            }
        }
        assert_eq!(refused.as_deref(), Some("copy_observation_skew"));
    }

    /// 3 Body Problem S01E01 (file 1421, 2026-11-23): its `hvcC` carries no
    /// parameter sets (FFmpeg: "No parameter sets in the extradata"), so the
    /// trace refuses at the first packet and emits none after. The mux waited
    /// for them, queued nine unpaired fragments in 0.12 s of a real capture
    /// and named its hold, `copy_range_input_limit`. The refusal is the
    /// source's own and must end the copy as itself, at once.
    #[tokio::test]
    async fn a_refused_hevc_trace_ends_the_copy_as_unsupported_configuration() {
        let mut mux = mux().await;
        mux.inspect_hevc = true;
        mux.trace = Some(plurx_core::hevc_configuration::Trace::default());
        let trace = b"[trace_headers @ 0x1] Extradata\n\
[hevc_mp4toannexb @ 0x2] No parameter sets in the extradata\n\
[trace_headers @ 0x1] Packet: 2143 bytes, key frame, pts 0, dts 0, duration 41.\n"
            .to_vec();
        assert_eq!(
            mux.feed(CopyPipeEvent::Data(CopyPipeKind::Diagnostic, trace))
                .err()
                .as_deref(),
            Some("hevc_configuration_unsupported")
        );
    }

    /// A trace that refused for a damaged read is this attempt's inspection
    /// failure, never a verdict on the source's configuration.
    #[tokio::test]
    async fn a_damaged_hevc_trace_is_an_inspection_failure_not_a_configuration() {
        let mut mux = mux().await;
        mux.inspect_hevc = true;
        mux.trace = Some(plurx_core::hevc_configuration::Trace::default());
        let trace = b"[trace_headers @ 0x1] Failed to read unit 0 (type 33).\n".to_vec();
        assert_eq!(
            mux.feed(CopyPipeEvent::Data(CopyPipeKind::Diagnostic, trace))
                .err()
                .as_deref(),
            Some("copy_hevc_inspection_failed")
        );
    }
}
