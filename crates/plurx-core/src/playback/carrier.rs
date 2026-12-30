//! Which packager can carry which audio essence unchanged.
//!
//! The audio decision ([`super::audio::resolve_audio`]) says what the client's
//! route can reproduce. Whether the bytes can then reach it unchanged is a
//! property of the packager that writes them and of the sample entry that
//! packager emits, not of a transport name. Every copy predicate reads this one
//! table, so a codec carried by one packager and refused by another is a row
//! here with its reason, never a codec list repeated at a call site.
//!
//! A cell is [`Carriage::Carried`] only where the packager already writes the
//! codec for every client that can reproduce it.
//! [`Carriage::WithSampleEntryClaim`] cells are carried only for a client whose
//! player build names that fMP4 sample entry, because parsing a sample entry is
//! not playing it. Anything else is refused and encodes. Adding or promoting a
//! cell needs a qualification receipt on each player build that will be offered
//! it (`docs/streaming/AUDIO-TRANSPORT-PARITY-PLAN.md`, 3.1).

/// A writer of delivered audio bytes, distinguished by what it can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Packager {
    /// FFmpeg muxing a copied soundtrack beside the video: progressive remux
    /// (MP4/MKV) and the muxed VOD fMP4 copy.
    MuxedRemux,
    /// The rolling HLS copy pipe, which writes its own fMP4 fragments.
    RollingCopyPipe,
    /// The audio-only fMP4 rendition beside a shared video rendition (split
    /// VOD).
    SplitAudioRendition,
    /// Encoded VOD's film-global AAC lattice. It carries no source audio.
    EncodedVod,
}

impl Packager {
    pub const ALL: [Self; 4] = [
        Self::MuxedRemux,
        Self::RollingCopyPipe,
        Self::SplitAudioRendition,
        Self::EncodedVod,
    ];

    /// A short name for reasons and diagnostics.
    pub fn name(self) -> &'static str {
        match self {
            Self::MuxedRemux => "muxed remux",
            Self::RollingCopyPipe => "rolling copy pipe",
            Self::SplitAudioRendition => "split audio rendition",
            Self::EncodedVod => "encoded VOD lattice",
        }
    }
}

/// Whether a packager carries a codec unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carriage {
    /// Carried for every client that can reproduce the codec.
    Carried,
    /// Carried only for a client that names this fMP4 sample entry.
    WithSampleEntryClaim(&'static str),
    /// Not carried; the soundtrack encodes.
    Refused,
}

/// One qualified cell of the carrier table. A (packager, codec) pair that has
/// no cell is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CarrierCell {
    pub packager: Packager,
    /// The source codec name, as the probe spells it.
    pub codec: &'static str,
    pub carriage: Carriage,
}

const fn cell(packager: Packager, codec: &'static str, carriage: Carriage) -> CarrierCell {
    CarrierCell {
        packager,
        codec,
        carriage,
    }
}

use Carriage::{Carried, WithSampleEntryClaim};
use Packager::{MuxedRemux, RollingCopyPipe, SplitAudioRendition};

/// The carrier table. Each row is what the packager carries on `main` today;
/// rows are added only with a qualification receipt.
pub const CARRIER_TABLE: &[CarrierCell] = &[
    cell(MuxedRemux, "aac", Carried),
    cell(MuxedRemux, "ac3", Carried),
    cell(MuxedRemux, "eac3", Carried),
    cell(MuxedRemux, "mp3", Carried),
    cell(MuxedRemux, "flac", Carried),
    cell(MuxedRemux, "alac", Carried),
    cell(MuxedRemux, "truehd", WithSampleEntryClaim("mlpa")),
    cell(MuxedRemux, "dts", WithSampleEntryClaim("mp4a.A9")),
    cell(RollingCopyPipe, "aac", Carried),
    cell(RollingCopyPipe, "ac3", Carried),
    cell(RollingCopyPipe, "eac3", Carried),
    cell(RollingCopyPipe, "mp3", Carried),
    cell(SplitAudioRendition, "aac", Carried),
    cell(SplitAudioRendition, "ac3", Carried),
    cell(SplitAudioRendition, "eac3", Carried),
    // A prepared TrueHD rendition, admitted only for a receiver that passes
    // 48 kHz TrueHD through or a client that states it decodes the source's
    // channel count (`AudioClaim::admits_split_truehd`).
    cell(SplitAudioRendition, "truehd", WithSampleEntryClaim("mlpa")),
];

/// Packagers qualified to carry an *encoded* lossless soundtrack (the ranked
/// fallback's FLAC or ALAC re-encode, brief 3.2 rank 3). A copied cell above
/// does not qualify the encoded one: copying an ALAC source is rare, while a
/// lossless re-encode would reach every TrueHD and DTS-HD MA title, so each
/// cell here needs its own receipt in AUDIO-CARRIER-QUALIFICATION.md. These
/// cells are the only carriage gate on the encode: a packager with no copy
/// cell for the codec still carries a qualified encode, and a cell here
/// admits no source copy.
pub const LOSSLESS_ENCODE_CELLS: &[(Packager, &str, &str, u32)] = &[
    // FLAC beds on the muxed fMP4 remux, the route Apple sessions take:
    // AVPlayer (tvOS 27, Apple TV 4K) receipt in AUDIO-CARRIER-QUALIFICATION.md,
    // effort E-292F8E56AD. Bit-exact against the source decode. The web player
    // in Safari on macOS has its own receipt there (E-7C1CCB6AAD).
    (MuxedRemux, "flac", "7.1", 48_000),
    (MuxedRemux, "flac", "5.1(side)", 48_000),
];

/// Each receipt covers one codec, speaker map and sample rate.
pub fn carries_lossless_encode(packager: Packager, codec: &str, layout: &str, rate: u32) -> bool {
    LOSSLESS_ENCODE_CELLS.contains(&(packager, codec, layout, rate))
}

/// Packagers qualified to carry the server's object render
/// (`plurx-object-render`: TrueHD Atmos objects rendered to channel PCM),
/// keyed by its codec, speaker map and rate. This is a receipt about
/// different bytes from both the copy table and
/// [`LOSSLESS_ENCODE_CELLS`]: the PCM is produced outside FFmpeg and fed to
/// the packager as its own input, so each cell needs its own receipt in
/// AUDIO-CARRIER-QUALIFICATION.md. The rank also needs the player's
/// declared `object_render_layouts`.
pub const OBJECT_RENDER_CELLS: &[(Packager, &str, &str, u32)] = &[
    // 7.1.4 ipcm on the muxed fMP4 remux, the route Apple sessions take:
    // AVPlayer (tvOS 27, Apple TV 4K to Sonos Arc) receipt in
    // AUDIO-CARRIER-QUALIFICATION.md, effort E-292F8E56AD. Safari on macOS has
    // its own receipt there (E-7C1CCB6AAD).
    (MuxedRemux, "pcm_s24le", "7.1.4", 48_000),
];

/// Each receipt covers one codec, speaker map and sample rate. The render
/// reaches the producer as an inherited pipe, which only Unix hosts wire.
pub fn carries_object_render(packager: Packager, codec: &str, layout: &str, rate: u32) -> bool {
    cfg!(unix) && OBJECT_RENDER_CELLS.contains(&(packager, codec, layout, rate))
}

/// How `packager` carries `codec` (any case, surrounding space ignored).
pub fn carriage(packager: Packager, codec: &str) -> Carriage {
    let codec = codec.trim();
    CARRIER_TABLE
        .iter()
        .find(|cell| cell.packager == packager && cell.codec.eq_ignore_ascii_case(codec))
        .map_or(Carriage::Refused, |cell| cell.carriage)
}

/// The reason a copy that the client could reproduce does not reach it, for
/// diagnostics. `None` when the packager carries the codec for everyone.
pub fn refusal_reason(packager: Packager, codec: &str) -> Option<String> {
    let codec = codec.trim().to_ascii_lowercase();
    match carriage(packager, &codec) {
        Carriage::Carried => None,
        Carriage::WithSampleEntryClaim(entry) => Some(format!(
            "the {} carries {codec} only for a player that claims the {entry} sample entry",
            packager.name()
        )),
        Carriage::Refused => Some(format!(
            "the {} has no qualified carrier for {codec}",
            packager.name()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_has_one_cell_per_packager_and_codec() {
        for (index, cell) in CARRIER_TABLE.iter().enumerate() {
            assert_eq!(cell.codec, cell.codec.to_ascii_lowercase());
            assert!(
                CARRIER_TABLE[index + 1..]
                    .iter()
                    .all(|other| (other.packager, other.codec) != (cell.packager, cell.codec)),
                "duplicate cell {cell:?}"
            );
        }
        assert!(CARRIER_TABLE
            .iter()
            .all(|cell| cell.packager != Packager::EncodedVod));
    }

    /// The table took over four codec lists that lived at their call sites.
    /// It must answer exactly as they did until a receipt changes a cell.
    #[test]
    fn the_table_reproduces_the_copy_lists_it_replaced() {
        let carried = |packager| -> Vec<&str> {
            let mut codecs: Vec<_> = CARRIER_TABLE
                .iter()
                .filter(|cell| cell.packager == packager && cell.carriage == Carried)
                .map(|cell| cell.codec)
                .collect();
            codecs.sort_unstable();
            codecs
        };
        assert_eq!(
            carried(MuxedRemux),
            ["aac", "ac3", "alac", "eac3", "flac", "mp3"]
        );
        assert_eq!(carried(RollingCopyPipe), ["aac", "ac3", "eac3", "mp3"]);
        assert_eq!(carried(SplitAudioRendition), ["aac", "ac3", "eac3"]);
        assert!(carried(Packager::EncodedVod).is_empty());
        assert_eq!(
            carriage(MuxedRemux, " TrueHD "),
            WithSampleEntryClaim("mlpa")
        );
        assert_eq!(carriage(MuxedRemux, "DTS"), WithSampleEntryClaim("mp4a.A9"));
        assert_eq!(
            carriage(SplitAudioRendition, "truehd"),
            WithSampleEntryClaim("mlpa")
        );
        assert_eq!(carriage(SplitAudioRendition, "dts"), Carriage::Refused);
        assert_eq!(carriage(RollingCopyPipe, "truehd"), Carriage::Refused);
        assert_eq!(carriage(MuxedRemux, ""), Carriage::Refused);
    }

    #[test]
    fn a_refusal_names_the_packager_and_what_it_lacks() {
        assert_eq!(refusal_reason(RollingCopyPipe, "AAC"), None);
        assert_eq!(
            refusal_reason(RollingCopyPipe, "FLAC").as_deref(),
            Some("the rolling copy pipe has no qualified carrier for flac")
        );
        assert_eq!(
            refusal_reason(MuxedRemux, "truehd").as_deref(),
            Some("the muxed remux carries truehd only for a player that claims the mlpa sample entry")
        );
    }
}
