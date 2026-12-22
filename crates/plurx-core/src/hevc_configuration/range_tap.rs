//! The live copy's reader of its source tap: [`Scan`] over one range child's
//! packets, one [`PacketInspection`] per packet as it arrives.
//!
//! The range child writes the tap with `frag_every_frame`
//! (`transcode::hevc_range_source_tap_args`), so each fragment is one packet
//! and an inspection is never held back behind a two-second fragment. The
//! reader holds at most one unframed unit, which its owner counts against the
//! copy's memory and bounds with [`RangeTap::feed`]'s `limit`.

use super::{PacketInspection, RangeInspection, Scan};
use crate::fmp4::{self, FragmentReader, Unit};

pub struct RangeTap {
    units: FragmentReader,
    track: Option<u32>,
    scan: Scan,
}

impl RangeTap {
    /// Both as for [`Scan::for_range_copy`].
    pub fn for_copy(promotes_parameter_sets: bool, retains_parameter_sets: bool) -> Self {
        let mut units = FragmentReader::new();
        units.reject_reinitialization();
        Self {
            units,
            track: None,
            scan: Scan::for_range_copy(promotes_parameter_sets, retains_parameter_sets),
        }
    }

    /// The scan's latched refusal. Packets are no longer emitted after it,
    /// so a reader waiting on them must end on this instead.
    pub fn refusal(&self) -> Option<&str> {
        self.scan.refusal()
    }

    /// Whether the refusal is a fact about the source's configuration.
    pub fn refused_configuration(&self) -> bool {
        self.scan.refused_configuration()
    }

    /// Tap bytes read but not yet framed into a unit.
    pub fn buffered(&self) -> usize {
        self.units.buffered()
    }

    /// Feed one chunk of the tap and emit an inspection for every packet it
    /// completes. `Err` means the tap is no evidence: it is malformed, or its
    /// unframed bytes would pass `limit`. A refusal is not an `Err`: see
    /// [`Self::refusal`]. After either, the caller ends the range.
    pub fn feed(
        &mut self,
        chunk: &[u8],
        limit: usize,
        mut emit: impl FnMut(PacketInspection),
    ) -> Result<(), String> {
        if self.units.buffered().saturating_add(chunk.len()) > limit {
            return Err("HEVC source tap unit exceeds the copy's limit".to_owned());
        }
        let tap_error = |error: fmp4::Fmp4Error| format!("HEVC source tap: {error}");
        self.units.push(chunk);
        while let Some(unit) = self.units.next_unit().map_err(tap_error)? {
            match unit {
                Unit::Init(init) => {
                    let video = init.video().ok_or("HEVC source tap has no video track")?;
                    self.track = Some(video.id);
                    let record = fmp4::hevc_configuration_record(&init)
                        .map_err(tap_error)?
                        .ok_or("HEVC source tap has no hvcC")?;
                    self.scan.configuration_record(record);
                }
                Unit::Fragment(fragment) => {
                    let track = self
                        .track
                        .ok_or("HEVC source tap fragment before its init")?;
                    for (_, bytes) in fragment.samples_with_bytes(track) {
                        let bytes = bytes.ok_or("HEVC source tap sample outside its mdat")?;
                        match self.scan.inspect_packet(bytes) {
                            Some(packet) => emit(packet),
                            None if self.scan.refusal().is_some() => return Ok(()),
                            // A packet that passed the scan has all three
                            // sets, so it always has a digest. Never wait
                            // on an inspection that cannot come.
                            None => return Err("HEVC source tap packet has no digest".to_owned()),
                        }
                    }
                }
                Unit::Trailer => {}
            }
        }
        Ok(())
    }

    /// Close the range at the tap's end of stream: its init and every
    /// fragment read, nothing left unframed. A tap that broke off is no
    /// evidence. `frag_every_frame` writes no `mfra`, so a tap cut at a
    /// fragment boundary looks whole here; its owner catches it by count, as
    /// every canonical sample needs one inspection.
    pub fn finish_range(self) -> Result<RangeInspection, String> {
        if self.scan.refusal().is_none() && (self.track.is_none() || self.units.buffered() != 0) {
            return Err("the HEVC source tap ended early".to_owned());
        }
        self.scan.finish_range()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPEATED: &[u8] =
        include_bytes!("../../tests/fixtures/hevc-configuration/x265-repeated-headers.tap.mp4");
    const SPS_CHANGE: &[u8] =
        include_bytes!("../../tests/fixtures/hevc-configuration/x265-sps-change.tap.mp4");

    fn read(
        tap: &mut RangeTap,
        bytes: &[u8],
        chunk: usize,
    ) -> Result<Vec<PacketInspection>, String> {
        let mut emitted = Vec::new();
        for piece in bytes.chunks(chunk) {
            tap.feed(piece, 1 << 20, |packet| emitted.push(packet))?;
            if tap.refusal().is_some() {
                break;
            }
        }
        Ok(emitted)
    }

    #[test]
    fn a_tap_read_in_any_chunking_emits_every_packet_in_order() {
        for chunk in [1, 7, 4096, REPEATED.len()] {
            let mut tap = RangeTap::for_copy(false, false);
            let emitted = read(&mut tap, REPEATED, chunk).expect("tap reads");
            assert_eq!(emitted.len(), 24, "chunk {chunk}");
            assert!(emitted
                .iter()
                .enumerate()
                .all(|(at, packet)| packet.sequence == at as u64 && packet.slices == 1));
            let range = tap.finish_range().expect("range closes");
            assert_eq!((range.packets, range.slices), (24, 24));
        }
    }

    #[test]
    fn a_changed_sps_ends_the_range_as_a_configuration_refusal() {
        let mut tap = RangeTap::for_copy(false, false);
        let emitted = read(&mut tap, SPS_CHANGE, 4096).expect("tap reads");
        assert!(!emitted.is_empty());
        assert!(tap.refused_configuration());
        assert!(tap.finish_range().is_err());
    }

    #[test]
    fn a_short_or_oversized_tap_is_no_evidence() {
        let mut short = RangeTap::for_copy(false, false);
        read(&mut short, &REPEATED[..REPEATED.len() - 9], 4096).expect("prefix reads");
        assert!(!short.refused_configuration());
        assert_eq!(
            short.finish_range().err().as_deref(),
            Some("the HEVC source tap ended early")
        );
        // A box that is not an init: the reader refuses it, or the tap ends
        // with no init read. Either way the range is no evidence.
        let mut garbage = RangeTap::for_copy(false, false);
        let junk = [0, 0, 0, 12, b'm', b'o', b'o', b'f', 0, 0, 0, 0];
        if garbage.feed(&junk, 1 << 20, |_| {}).is_ok() {
            assert_eq!(
                garbage.finish_range().err().as_deref(),
                Some("the HEVC source tap ended early")
            );
        }
        let mut large = RangeTap::for_copy(false, false);
        assert!(large.feed(REPEATED, 64, |_| {}).is_err());
    }
}
