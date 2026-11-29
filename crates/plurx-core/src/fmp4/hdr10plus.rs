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
    let mut found: Option<Vec<u8>> = None;
    let mut error = None;
    visit_length_prefixed_hevc_nals(sample, length_size, |framed, kind| {
        if error.is_some() || !matches!(kind, Some(PREFIX_SEI | SUFFIX_SEI)) {
            return;
        }
        match sei_messages(&framed[width..]) {
            Ok(messages) => {
                for (kind, payload) in messages {
                    if kind != T35_PAYLOAD_TYPE || !is_st2094_40(&payload) {
                        continue;
                    }
                    match &found {
                        Some(previous) if *previous != payload => {
                            error = Some(Fmp4Error::Malformed(
                                "one picture carries two different ST 2094-40 messages".into(),
                            ));
                        }
                        Some(_) => {}
                        None => found = Some(payload),
                    }
                }
            }
            Err(err) => error = Some(err),
        }
    })?;
    match error {
        Some(error) => Err(error),
        None => Ok(found),
    }
}

/// Every source picture's ST 2094-40 payload, keyed by its presentation time
/// in `time_base` (seconds per tick, as `num/den`).
///
/// Only pictures that carry a payload are present. A picture with none
/// between two that do is a real gap in the source, not a hole to fill.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hdr10PlusTimeline {
    time_base: (u32, u32),
    frames: BTreeMap<i64, Arc<[u8]>>,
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

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Record one picture. A second, different payload for the same instant
    /// is refused for the reason [`sample_st2094_40`] refuses one per picture.
    pub fn insert(&mut self, pts: i64, payload: &[u8]) -> Result<(), Fmp4Error> {
        match self.frames.get(&pts) {
            Some(previous) if **previous != *payload => {
                malformed("two different ST 2094-40 messages present at one instant")
            }
            Some(_) => Ok(()),
            None => {
                self.frames.insert(pts, Arc::from(payload));
                Ok(())
            }
        }
    }

    /// Record every payload in one source fragment, each at its sample's
    /// presentation time mapped through `source_pts`.
    pub fn observe_fragment<F>(
        &mut self,
        fragment: &Fragment,
        init: &Init,
        mut source_pts: F,
    ) -> Result<usize, Fmp4Error>
    where
        F: FnMut(SampleTime) -> Result<i64, Fmp4Error>,
    {
        let video = hevc_track(init)?;
        let Some(track) = fragment.track(video.id) else {
            return Ok(0);
        };
        let mut decode = track.base_decode_time;
        let mut seen = 0;
        for (sample, bytes) in fragment.samples_with_bytes(video.id) {
            let bytes = bytes.ok_or_else(|| {
                Fmp4Error::Malformed("source sample lies outside its mdat".into())
            })?;
            let time = SampleTime {
                decode,
                cto: sample.cto,
            };
            decode = decode
                .checked_add(u64::from(sample.duration))
                .ok_or_else(|| Fmp4Error::Malformed("source decode time overflows".into()))?;
            if let Some(payload) = sample_st2094_40(bytes, video.nal_length_size)? {
                self.insert(source_pts(time)?, &payload)?;
                seen += 1;
            }
        }
        Ok(seen)
    }

    /// The payload of the source picture presenting at `pts`.
    ///
    /// A re-encode that keeps the source frame rate presents each picture at
    /// its source instant, so an exact match is the normal case. Under a rate
    /// change the output picture shows whichever source picture was on screen
    /// at its instant: the latest one at or before it, provided that picture
    /// is no more than `hold` ticks earlier. Past that the source had no
    /// picture there, and nothing is invented.
    pub fn presenting_at(&self, pts: i64, hold: i64) -> Option<&Arc<[u8]>> {
        let (at, payload) = self.frames.range(..=pts).next_back()?;
        (pts - at <= hold).then_some(payload)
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
