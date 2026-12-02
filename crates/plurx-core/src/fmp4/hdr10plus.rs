//! HDR10+ (SMPTE ST 2094-40) dynamic metadata, carried through a re-encode.
//!
//! An HDR10+ title signals its per-scene tone-mapping metadata as one
//! `user_data_registered_itu_t_t35` SEI message per picture. FFmpeg's encoder
//! wrappers do not hand that frame side data to x265 or to the hardware
//! encoders, so every re-encode used to drop it while copies kept it. This
//! module is the other half of a copy: it reads each source picture's payload
//! out of the source's own samples, and writes it, byte for byte, into the
//! re-encoded picture that presents at the same instant.
//!
//! The payload is never parsed or re-serialised here. Carrying the source
//! bytes is what keeps full precision; a round trip through a decoded model
//! would quantise whatever that model rounds.
//!
//! Recognition follows the registration ST 2094-40 states for its T.35
//! message: country code 0xB5, terminal provider code 0x003C, terminal
//! provider oriented code 0x0001, application identifier 4. Any application
//! version is carried as found.
use super::hdr10_index::{append_framed_nal, encode_sei, sei_messages};
use super::*;
use std::collections::BTreeMap;
use std::sync::Arc;

/// HEVC SEI `payloadType` for `user_data_registered_itu_t_t35`.
const T35_PAYLOAD_TYPE: usize = 4;
/// HEVC prefix and suffix SEI NAL unit types.
const PREFIX_SEI: u8 = 39;
const SUFFIX_SEI: u8 = 40;

/// Whether a T.35 payload is an ST 2094-40 application 4 message.
pub fn is_st2094_40(payload: &[u8]) -> bool {
    payload.len() > 6 && payload[..6] == [0xB5, 0x00, 0x3C, 0x00, 0x01, 0x04]
}

/// The ST 2094-40 payload one length-prefixed HEVC sample carries, if any.
///
/// Two different ST 2094-40 messages on one picture contradict each other,
/// and copying either would be a guess, so that is refused. Repeats of the
/// same bytes are one message.
pub fn sample_st2094_40(sample: &[u8], length_size: u8) -> Result<Option<Vec<u8>>, Fmp4Error> {
    let width = usize::from(length_size);
    let mut nals = Vec::new();
    visit_length_prefixed_hevc_nals(sample, length_size, |framed, kind| {
        if matches!(kind, Some(PREFIX_SEI | SUFFIX_SEI)) {
            nals.push(framed[width..].to_vec());
        }
    })?;
    picture_st2094_40(nals.iter().map(Vec::as_slice))
}

/// [`sample_st2094_40`] for one Annex B access unit (start-code framing, as
/// an MPEG-TS packet or `hevc_mp4toannexb` output carries it).
pub fn annexb_st2094_40(access_unit: &[u8]) -> Result<Option<Vec<u8>>, Fmp4Error> {
    let nals = annexb_nals(access_unit);
    if nals.iter().any(|nal| nal.len() < 2) {
        return malformed("truncated Annex B HEVC NAL header");
    }
    picture_st2094_40(
        nals.into_iter()
            .filter(|nal| matches!((nal[0] >> 1) & 0x3F, PREFIX_SEI | SUFFIX_SEI)),
    )
}

/// [`sample_st2094_40`] for one AV1 temporal unit in the low-overhead OBU
/// format MP4, Matroska and FFmpeg packets use.
///
/// AV1 carries ITU-T T.35 messages in a metadata OBU (`OBU_METADATA`,
/// `metadata_type` 4). Its payload is the same T.35 bytes an HEVC SEI
/// message carries, followed by the OBU's trailing bits: a one bit and zero
/// padding. The T.35 bytes are byte-aligned, so the trailing bits begin a
/// byte: the last non-zero byte must be exactly 0x80, and the bytes before it
/// (zeros included) are the message.
pub fn av1_st2094_40(temporal_unit: &[u8]) -> Result<Option<Vec<u8>>, Fmp4Error> {
    const OBU_METADATA: u8 = 5;
    const METADATA_TYPE_ITUT_T35: u64 = 4;
    let mut found: Option<Vec<u8>> = None;
    let mut at = 0;
    while at < temporal_unit.len() {
        let header = temporal_unit[at];
        if header & 0x80 != 0 {
            return malformed("AV1 OBU forbidden bit is set");
        }
        let kind = (header >> 3) & 0x0F;
        let extension = header & 0x04 != 0;
        let has_size = header & 0x02 != 0;
        at += 1 + usize::from(extension);
        let size = if has_size {
            let (size, used) = leb128(&temporal_unit[at.min(temporal_unit.len())..])?;
            at += used;
            usize::try_from(size)
                .map_err(|_| Fmp4Error::Malformed("AV1 OBU size overflows".into()))?
        } else {
            temporal_unit.len().saturating_sub(at)
        };
        let end = at
            .checked_add(size)
            .filter(|end| *end <= temporal_unit.len())
            .ok_or_else(|| Fmp4Error::Malformed("AV1 OBU runs past its temporal unit".into()))?;
        if kind == OBU_METADATA {
            let payload = &temporal_unit[at..end];
            let (metadata_type, used) = leb128(payload)?;
            if metadata_type == METADATA_TYPE_ITUT_T35 {
                let body = &payload[used..];
                let last = body.iter().rposition(|byte| *byte != 0).ok_or_else(|| {
                    Fmp4Error::Malformed("AV1 T.35 metadata has no trailing bits".into())
                })?;
                if body[last] != 0x80 {
                    return malformed("AV1 T.35 metadata does not end on a byte");
                }
                let message = &body[..last];
                if is_st2094_40(message) {
                    match &found {
                        Some(previous) if previous.as_slice() != message => {
                            return malformed(
                                "one temporal unit carries two different ST 2094-40 messages",
                            );
                        }
                        Some(_) => {}
                        None => found = Some(message.to_vec()),
                    }
                }
            }
        }
        at = end;
    }
    Ok(found)
}

/// An AV1 `leb128()` value and the bytes it used.
fn leb128(bytes: &[u8]) -> Result<(u64, usize), Fmp4Error> {
    let mut value = 0u64;
    for (index, byte) in bytes.iter().take(8).enumerate() {
        value |= u64::from(byte & 0x7F) << (7 * index);
        if byte & 0x80 == 0 {
            return Ok((value, index + 1));
        }
    }
    malformed("AV1 leb128 value is truncated or too long")
}

/// NAL units between `00 00 01` start codes, each with the trailing zero
/// bytes of the next start code (`00 00 00 01`) removed.
pub fn annexb_nals(bytes: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= bytes.len() {
        if bytes[i] == 0 && bytes[i + 1] == 0 && bytes[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut nals = Vec::with_capacity(starts.len());
    for (index, &start) in starts.iter().enumerate() {
        let mut end = starts.get(index + 1).map_or(bytes.len(), |next| next - 3);
        while end > start && bytes[end - 1] == 0 {
            end -= 1;
        }
        nals.push(&bytes[start..end]);
    }
    nals
}

fn picture_st2094_40<'a>(
    sei_nals: impl Iterator<Item = &'a [u8]>,
) -> Result<Option<Vec<u8>>, Fmp4Error> {
    let mut found: Option<Vec<u8>> = None;
    for nal in sei_nals {
        for (kind, payload) in sei_messages(nal)? {
            if kind != T35_PAYLOAD_TYPE || !is_st2094_40(&payload) {
                continue;
            }
            match &found {
                Some(previous) if *previous != payload => {
                    return malformed("one picture carries two different ST 2094-40 messages");
                }
                Some(_) => {}
                None => found = Some(payload),
            }
        }
    }
    Ok(found)
}

/// Every source picture of a span, each with the ST 2094-40 payload it
/// carries or none, keyed by presentation time in `time_base` (seconds per
/// tick, as `num/den`).
///
/// A picture without a payload is recorded as such. Between two pictures
/// that carry one it is a real gap in the source; nothing fills it, and the
/// re-encoded picture showing it carries none either.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hdr10PlusTimeline {
    time_base: (u32, u32),
    frames: BTreeMap<i64, Option<Arc<[u8]>>>,
}

impl Hdr10PlusTimeline {
    pub fn new(time_base: (u32, u32)) -> Self {
        Self {
            time_base,
            frames: BTreeMap::new(),
        }
    }

    pub fn time_base(&self) -> (u32, u32) {
        self.time_base
    }

    /// Record that a picture presents at `pts`, keeping any payload already
    /// recorded for it.
    pub fn picture(&mut self, pts: i64) {
        self.frames.entry(pts).or_insert(None);
    }

    /// Record a picture's payload. A second, different payload for the same
    /// instant is refused for the reason [`sample_st2094_40`] refuses two on
    /// one picture.
    pub fn insert(&mut self, pts: i64, payload: &[u8]) -> Result<(), Fmp4Error> {
        match self.frames.get_mut(&pts) {
            Some(Some(previous)) if **previous != *payload => {
                malformed("two different ST 2094-40 messages present at one instant")
            }
            Some(Some(_)) => Ok(()),
            Some(slot @ None) => {
                *slot = Some(Arc::from(payload));
                Ok(())
            }
            None => {
                self.frames.insert(pts, Some(Arc::from(payload)));
                Ok(())
            }
        }
    }

    /// Add another span's pictures. Overlapping spans must agree on every
    /// picture they share.
    pub fn extend(&mut self, other: Hdr10PlusTimeline) -> Result<(), Fmp4Error> {
        if other.time_base != self.time_base && !other.frames.is_empty() {
            if self.frames.is_empty() {
                self.time_base = other.time_base;
            } else {
                return malformed("HDR10+ spans disagree on their time base");
            }
        }
        for (pts, payload) in other.frames {
            match payload {
                Some(payload) => self.insert(pts, &payload)?,
                None => self.picture(pts),
            }
        }
        Ok(())
    }

    /// Forget pictures presenting before `pts`.
    /// Forget pictures that can no longer be shown from `pts` on: those
    /// before it, except the latest one, which is still showing at `pts`
    /// (a picture held longer than the lead, in variable-rate content).
    pub fn forget_before(&mut self, pts: i64) {
        let keep = self
            .frames
            .range(..=pts)
            .next_back()
            .map_or(pts, |(at, _)| *at);
        self.frames = self.frames.split_off(&keep);
    }

    /// The latest picture recorded, if any.
    pub fn last(&self) -> Option<i64> {
        self.frames.keys().next_back().copied()
    }

    /// The searchable form of what has been recorded so far.
    pub fn frozen(&self) -> Hdr10PlusFrames {
        self.clone().freeze()
    }

    /// The finished, searchable form.
    pub fn freeze(self) -> Hdr10PlusFrames {
        let (pts, payloads) = self.frames.into_iter().unzip();
        Hdr10PlusFrames {
            time_base: self.time_base,
            pts,
            payloads,
        }
    }
}

/// A frozen [`Hdr10PlusTimeline`]: pictures in presentation order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hdr10PlusFrames {
    time_base: (u32, u32),
    pts: Vec<i64>,
    payloads: Vec<Option<Arc<[u8]>>>,
}

impl Hdr10PlusFrames {
    pub fn time_base(&self) -> (u32, u32) {
        self.time_base
    }

    /// Pictures recorded, with or without a payload.
    pub fn pictures(&self) -> usize {
        self.pts.len()
    }

    /// Pictures that carry a payload.
    pub fn carrying(&self) -> usize {
        self.payloads
            .iter()
            .filter(|payload| payload.is_some())
            .count()
    }

    /// The latest recorded picture, if any.
    pub fn last_pts(&self) -> Option<i64> {
        self.pts.last().copied()
    }

    /// The first recorded picture at or after `pts`.
    pub fn first_at_or_after(&self, pts: i64) -> Option<i64> {
        self.pts
            .get(self.pts.partition_point(|at| *at < pts))
            .copied()
    }

    /// The recorded picture nearest `pts`, with its payload.
    pub fn nearest(&self, pts: i64) -> Option<(i64, Option<&Arc<[u8]>>)> {
        let after = self.pts.partition_point(|at| *at < pts);
        let index = match (after.checked_sub(1), self.pts.get(after)) {
            (Some(before), Some(next)) if next - pts < pts - self.pts[before] => after,
            (Some(before), _) => before,
            (None, Some(_)) => after,
            (None, None) => return None,
        };
        Some((self.pts[index], self.payloads[index].as_ref()))
    }

    /// The payload of the picture presenting exactly at `pts`, or of the
    /// latest one before it no more than `hold` ticks earlier.
    pub fn presenting_at(&self, pts: i64, hold: i64) -> Option<&Arc<[u8]>> {
        let index = self.pts.partition_point(|at| *at <= pts).checked_sub(1)?;
        (pts - self.pts[index] <= hold)
            .then(|| self.payloads[index].as_ref())
            .flatten()
    }

    /// The payload of the source picture FFmpeg's `fps` filter (default
    /// `round=near`) emits as output frame `index` of a `rate` grid, after a
    /// `trim` that kept only pictures at or after `first` (in this
    /// timeline's ticks).
    ///
    /// The filter rounds each input picture's time to the nearest output
    /// frame, half away from zero, and emits for each output frame the latest
    /// input picture rounded at or before it. Output frames before the first
    /// kept picture repeat that picture. `None` when the chosen picture
    /// carries no payload, or when no picture at or after `first` was
    /// recorded.
    pub fn for_rate_grid(&self, index: i64, rate: (u32, u32), first: i64) -> Option<&Arc<[u8]>> {
        self.for_shifted_rate_grid(index, rate, first, 0)
    }

    /// [`Self::for_rate_grid`] for a filter that saw every picture `shift`
    /// ticks earlier than this timeline records it: FFmpeg subtracts the
    /// file's start time and the seek from every timestamp before the `fps`
    /// filter when it does not copy timestamps.
    pub fn for_shifted_rate_grid(
        &self,
        index: i64,
        rate: (u32, u32),
        first: i64,
        shift: i64,
    ) -> Option<&Arc<[u8]>> {
        let start = self.pts.partition_point(|at| *at < first);
        let kept = &self.pts[start..];
        if kept.is_empty() || rate.0 == 0 || rate.1 == 0 {
            return None;
        }
        let (tb_num, tb_den) = (i128::from(self.time_base.0), i128::from(self.time_base.1));
        let (rate_num, rate_den) = (i128::from(rate.0), i128::from(rate.1));
        let rounded = |pts: i64| -> i128 {
            // pts · tb · rate, rounded to nearest with halves away from zero.
            let numerator = i128::from(pts) * tb_num * rate_num;
            let denominator = tb_den * rate_den;
            let doubled = 2 * numerator;
            if doubled >= 0 {
                (doubled + denominator) / (2 * denominator)
            } else {
                (doubled - denominator) / (2 * denominator)
            }
        };
        let chosen = kept
            .partition_point(|pts| rounded(*pts - shift) <= i128::from(index))
            .saturating_sub(1);
        self.payloads[start + chosen].as_ref()
    }
}

/// What one fragment's write did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hdr10PlusWritten {
    /// Pictures that now carry the source's payload.
    pub carried: u64,
    /// Pictures for which the source had none at that instant.
    pub uncovered: u64,
    /// Encoder-written ST 2094-40 messages removed.
    pub replaced: u64,
}

/// Write the source's ST 2094-40 payload into every video sample of one
/// re-encoded fragment.
///
/// `payload_for` names each sample's payload from its own [`SampleTime`];
/// the caller owns the clock from output ticks to the source timeline. Any
/// ST 2094-40 message the encoder wrote is removed first, whatever the
/// encoder believed it was describing: the source's message is the one that
/// describes this picture. Other SEI messages, coded pictures and audio are
/// untouched, and a refusal leaves the fragment exactly as it was
/// ([`rewrite_timed_video_samples`]).
pub fn write_st2094_40_fragment<F>(
    fragment: &mut Fragment,
    init: &Init,
    mut payload_for: F,
) -> Result<Hdr10PlusWritten, Fmp4Error>
where
    F: FnMut(SampleTime) -> Result<Option<Arc<[u8]>>, Fmp4Error>,
{
    let video = hevc_track(init)?;
    let length_size = video.nal_length_size;
    let mut tally = Hdr10PlusWritten::default();
    rewrite_timed_video_samples(fragment, &init.tracks, video.id, |sample, time| {
        let payload = payload_for(time)?;
        let (bytes, replaced) = write_sample(sample, length_size, payload.as_deref())?;
        // Folded inside the closure: the rewrite collects every edit before
        // applying any, and a later refusal discards this tally with it.
        tally.replaced += replaced;
        match payload {
            Some(_) => tally.carried += 1,
            None => tally.uncovered += 1,
        }
        Ok(bytes)
    })?;
    Ok(tally)
}

fn hevc_track(init: &Init) -> Result<&Track, Fmp4Error> {
    let video = init
        .video()
        .ok_or_else(|| Fmp4Error::Malformed("HDR10+ stream has no video".into()))?;
    if video.codec != Some(VideoCodec::Hevc) {
        return Err(Fmp4Error::Unsupported(
            "HDR10+ carriage is implemented for HEVC samples only".into(),
        ));
    }
    if !matches!(video.nal_length_size, 1 | 2 | 4) {
        return malformed("HDR10+ stream has no usable hvcC NAL length size");
    }
    Ok(video)
}

/// One sample with encoder ST 2094-40 messages removed and `payload`, when
/// given, inserted as a prefix SEI immediately before the first coded slice.
fn write_sample(
    sample: &[u8],
    length_size: u8,
    payload: Option<&[u8]>,
) -> Result<(Vec<u8>, u64), Fmp4Error> {
    let width = usize::from(length_size);
    let mut spans = Vec::new();
    let mut offset = 0;
    visit_length_prefixed_hevc_nals(sample, length_size, |framed, kind| {
        spans.push((kind, offset + width..offset + framed.len()));
        offset += framed.len();
    })?;
    let nals: Vec<(Option<u8>, &[u8])> = spans
        .into_iter()
        .map(|(kind, range)| (kind, &sample[range]))
        .collect();
    if nals.iter().any(|(kind, _)| kind.is_none()) {
        return malformed("truncated HEVC NAL header");
    }
    let first_vcl = nals
        .iter()
        .position(|(kind, _)| kind.is_some_and(|k| k < 32))
        .ok_or_else(|| Fmp4Error::Malformed("HEVC sample has no picture".into()))?;
    let mut result = Vec::with_capacity(sample.len() + payload.map_or(0, |p| p.len() + 16));
    let mut replaced = 0;
    for (index, (kind, nal)) in nals.into_iter().enumerate() {
        if index == first_vcl {
            if let Some(payload) = payload {
                // The picture's layer and temporal IDs; only the type changes.
                let header = [(nal[0] & 0x81) | (PREFIX_SEI << 1), nal[1]];
                let message = [(T35_PAYLOAD_TYPE, payload.to_vec())];
                append_framed_nal(&mut result, &encode_sei(&header, &message), length_size)?;
            }
        }
        if matches!(kind, Some(PREFIX_SEI | SUFFIX_SEI)) {
            let messages = sei_messages(nal)?;
            let before = messages.len();
            let retained: Vec<_> = messages
                .into_iter()
                .filter(|(kind, payload)| !(*kind == T35_PAYLOAD_TYPE && is_st2094_40(payload)))
                .collect();
            if retained.len() != before {
                replaced += (before - retained.len()) as u64;
                if !retained.is_empty() {
                    append_framed_nal(&mut result, &encode_sei(&nal[..2], &retained), length_size)?;
                }
                continue;
            }
        }
        append_framed_nal(&mut result, nal, length_size)?;
    }
    Ok((result, replaced))
}

#[cfg(test)]
#[path = "hdr10plus_tests.rs"]
mod tests;
