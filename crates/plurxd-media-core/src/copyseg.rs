//! The GOP-aware copy segmenter: plurx cuts the segments, not ffmpeg.
//!
//! ffmpeg writes one continuous fragmented MP4 down a pipe (one fragment per
//! GOP, the producer spawns it with [`plurx_core::transcode::copy_pipe_args`]);
//! this task reads that stream, and publishes a segment boundary only in front
//! of a fragment whose first frame is a true random-access point. Everything
//! it writes — `init.mp4`, `segNNNNN.m4s`, `index.m3u8` — has the same names,
//! the same shape and the same tmp-then-rename semantics ffmpeg's HLS muxer
//! gave it, so the serving layer, the segment index, the ahead-window suspend
//! and the GC all carry on unchanged. The playlist is the interface — which
//! is what lets the publish gate hold it back until a cushion of media
//! exists ([`plurx_core::transcode::COPY_PUBLISH_GATE_SECS`]): until the
//! playlist is out, the rest of the daemon agrees nothing has happened.
//!
//! Why bother: every boundary on an open-GOP copy costs exactly one dropped
//! frame, because a player treats a segment's first keyframe as a
//! random-access point and the HEVC spec says to discard the leading pictures
//! there (docs/streaming/STUTTER-4K.md §5.3ter). The cutting is the only part of a copy
//! that plurx can change, so the cutting is what changes.
//!
//! The decision logic is all in [`plurx_core::fmp4`] and is pure. The growing
//! session I/O is retained, and always compiled, so an
//! unavailable VOD prerequisite can use the proven compatibility path while
//! the cluster finishes its index backfill.

use std::path::{Path, PathBuf};

use plurx_core::domain::MediaFile;
#[cfg(test)]
use plurx_core::fmp4::TrackKind;
use plurx_core::fmp4::{self, Init, Published, SegmentCounts};
#[cfg(any(test, feature = "test-support", target_os = "linux"))]
use plurx_core::fmp4::{FragmentReader, Unit};
#[cfg(test)]
use plurx_core::transcode::COPY_SEGMENT_SECONDS;
use tokio::io::AsyncRead;

#[cfg(test)]
use plurx_core::copy_segmenter::hevc_promotion_failure;
pub use plurx_core::copy_segmenter::{CopyPublicationSink, Limits, Outcome, PublishError};
#[cfg(not(feature = "test-support"))]
pub(crate) use plurxd_media::copyseg::NativeSplitInitIds;
#[cfg(feature = "test-support")]
pub use plurxd_media::copyseg::NativeSplitInitIds;
#[cfg(target_os = "linux")]
use plurxd_media::copyseg::RollingCopySourceClock;
#[cfg(test)]
use plurxd_media::copyseg::RollingSplitVideoFacts;
use plurxd_media::copyseg::{
    init_object_name, Hdr10Discontinuities, RollingHlsLayout, RollingSplitAuthor,
};
#[cfg(any(test, target_os = "linux"))]
pub(crate) use plurxd_media::copyseg::{native_fel_windows, NativeSplitAuthor};
pub(crate) use plurxd_media::copyseg::{selected_split_audio, SplitAudioEncode};
pub use plurxd_media::copyseg::{summary, supports};
#[cfg(target_os = "linux")]
pub(crate) use plurxd_media::copyseg::{
    CopyPicturePipe, NativeCraResume, NativeSplitSegment, COPY_PICTURE_LIMIT,
};
use plurxd_telemetry::session_correlation::session_log_id;

/// Everything a session writes, and the playlist it keeps in step.
///
/// The playlist is rewritten whole on every segment rather than appended to,
/// because a reader must never see it half-written: the file is built in
/// memory, written to `index.m3u8.tmp` and renamed over. At 6 s a segment a
/// three-hour film is 1800 lines — rewriting 50 KB per segment costs nothing
/// next to the 50 MB of segment that triggered it.
///
/// The first write is gated: segments land on disk from the start, but
/// `index.m3u8` is withheld until `gate_secs` of media exist, so the first
/// playlist a player loads already holds a cushion and playback starts behind
/// the live edge rather than at it
/// ([`plurx_core::transcode::COPY_PUBLISH_GATE_SECS`]). While the gate is
/// closed nothing downstream knows the segments exist — the segment index,
/// the ahead-window suspend and the GC all read the playlist — and nothing
/// can be served from them, because a client only learns names from the
/// playlist too.
/// Authorizes bytes before this writer puts them on the disk.
///
/// The whole point of the native copy path, for accounting purposes, is that
/// Rust holds the complete slice before it writes it. That makes an exact
/// grant possible here. FFmpeg's own `-f hls` output gets the same boundary
/// from `crate::scratch_put`, which receives its uploads and spends these
/// grants piece by piece.
///
/// `authorize` is called with the exact length of the next temporary file,
/// before it is created. A refusal is backpressure on this writer — not on
/// the child process, whose pipe this task would otherwise keep draining and
/// writing while the child sits suspended.
pub struct WriteGrants {
    ledger: std::sync::Arc<crate::scratch_ledger::ScratchLedger>,
    key: crate::scratch_ledger::ScratchKey,
    /// The configured global ceiling, re-read by the holder so an admin
    /// change takes effect without restarting the session.
    configured: std::sync::Arc<std::sync::atomic::AtomicI64>,
    /// Granted alongside each slice so a session that is writing steadily is
    /// not renegotiating the budget on every segment.
    headroom: i64,
    /// Rung when this allocation becomes starved or stops being starved, so
    /// the manager can hold or resume the producer without waiting for its
    /// next scheduled evaluation.
    starved_signal: Option<std::sync::Arc<tokio::sync::Notify>>,
}

impl WriteGrants {
    pub fn new(
        ledger: std::sync::Arc<crate::scratch_ledger::ScratchLedger>,
        key: crate::scratch_ledger::ScratchKey,
        configured: std::sync::Arc<std::sync::atomic::AtomicI64>,
        headroom: i64,
    ) -> Self {
        Self {
            ledger,
            key,
            configured,
            headroom,
            starved_signal: None,
        }
    }

    /// Ring `signal` whenever this allocation starts or stops waiting on a
    /// refused grant.
    pub fn with_starved_signal(mut self, signal: std::sync::Arc<tokio::sync::Notify>) -> Self {
        self.starved_signal = Some(signal);
        self
    }

    /// Mark this allocation starved until the returned guard is dropped.
    pub(crate) fn starve(&self) -> Starved<'_> {
        if self.ledger.starve(self.key) {
            if let Some(signal) = self.starved_signal.as_ref() {
                signal.notify_one();
            }
        }
        Starved { grants: self }
    }

    /// Authorize bytes an exited producer already handed the kernel. They
    /// are bounded by its socket buffers and still charged; refusing them
    /// could only turn a finished title into a failed one.
    pub(crate) fn authorize_after_exit(
        &self,
        bytes: i64,
    ) -> Option<crate::scratch_ledger::ScratchWrite> {
        self.ledger.authorize_write(self.key, bytes, 0, 0)
    }

    pub(crate) fn authorize(&self, bytes: usize) -> Option<crate::scratch_ledger::ScratchWrite> {
        self.authorize_keeping(bytes, 0)
    }

    /// Authorize an optional write that must leave `keep` bytes of this
    /// allocation's grant for the writer that is not optional.
    pub(crate) fn authorize_keeping(
        &self,
        bytes: usize,
        keep: u64,
    ) -> Option<crate::scratch_ledger::ScratchWrite> {
        self.ledger.authorize_write_keeping(
            self.key,
            i64::try_from(bytes).unwrap_or(i64::MAX),
            i64::try_from(keep).unwrap_or(i64::MAX),
            self.configured.load(std::sync::atomic::Ordering::Relaxed),
            self.headroom,
        )
    }

    /// Retirement has decided nothing more may be written here. A writer
    /// parked waiting for a grant that can never be issued is a stall, and a
    /// stall holds the whole conservative producer charge for as long as it
    /// lasts.
    pub(crate) fn fenced(&self) -> bool {
        self.ledger.writers_fenced(self.key)
    }

    /// Retirement fenced this allocation while the ledger still holds it —
    /// the session ending, as opposed to an allocation that is simply gone.
    pub(crate) fn retired(&self) -> bool {
        self.ledger.retirement_fenced(self.key)
    }

    /// Register one writer against this allocation before it can make a
    /// byte. `None` means retirement already fenced it.
    pub(crate) fn register_writer(&self) -> Option<crate::scratch_ledger::ScratchWriter> {
        self.ledger.register_writer(self.key)
    }
}

/// One writer waiting on a refused grant. Dropping it ends the wait.
pub(crate) struct Starved<'a> {
    grants: &'a WriteGrants,
}

impl Drop for Starved<'_> {
    fn drop(&mut self) {
        if self.grants.ledger.unstarve(self.grants.key) {
            if let Some(signal) = self.grants.starved_signal.as_ref() {
                signal.notify_one();
            }
        }
    }
}

/// How long a writer waits for the budget before a session that has never
/// published gives up.
///
/// Waiting is right: the global budget frees as other sessions retire and as
/// retention prunes, and holding a completed slice in memory for a few
/// seconds is far better than failing a stream somebody is watching. The
/// bound exists for one case only — a cap too small to publish a first
/// playlist, where nobody can ever drain anything and waiting is waiting for
/// nothing. Once the playlist is out, a parked writer is the same thing as
/// the flow controller's own hold, and it waits for as long as the session
/// lives: its idle and startup deadlines already bound that, and retirement
/// fences it awake.
const GRANT_WAIT_BUDGET: std::time::Duration = std::time::Duration::from_secs(120);
const GRANT_WAIT_POLL: std::time::Duration = std::time::Duration::from_millis(250);

/// Headroom on the ordinary copy's measured rate for the rest of its startup.
/// The rate is this title's at this position, so it does not need the 3x that
/// covers a whole-title average; the split's guards recompute it on every
/// pair, and an undecided split yields before an ordinary write waits.
const ORDINARY_NEED_MARGIN: f64 = 2.0;

/// The marker an ordinary write returns instead of waiting for scratch while
/// an undecided split holds some: the split yields first.
const SPLIT_YIELDS: &str = "an undecided native split holds scratch an ordinary write needs";

/// A complete replacement of one ordinary video extent. Retain the typed
/// window proof until a live publication can bind it to its own incarnation.
#[cfg(target_os = "linux")]
pub(crate) struct NativeFelSegment {
    bytes: Vec<u8>,
    proof: NativeFelSegmentProof,
}

#[cfg(target_os = "linux")]
pub(crate) struct NativeFelSegmentProof {
    ordinary_video: [u8; 32],
    shape: plurx_core::transcode::dv_processing::DvDigest,
    receipts: Vec<plurx_core::transcode::dv_processing::DvProcessingReceipt>,
}

#[cfg(target_os = "linux")]
impl NativeFelSegment {
    pub(crate) fn into_parts(self) -> (Vec<u8>, NativeFelSegmentProof) {
        (self.bytes, self.proof)
    }
}

#[cfg(target_os = "linux")]
impl NativeFelSegmentProof {
    pub(crate) fn matches_ordinary(&self, actual: [u8; 32]) -> bool {
        self.ordinary_video == actual
    }

    pub(crate) fn report_for_publication(
        &self,
        bytes: &[u8],
        plan: &plurx_core::transcode::dv_processing::DvProcessingPlan,
        incarnation: &str,
    ) -> Result<plurx_core::transcode::dv_processing::DvEffectiveProcessingReport, String> {
        use plurx_core::transcode::dv_processing::{DvDestination, DvDigest, DvProductionRegistry};
        use sha2::Digest;

        if hex::encode(sha2::Sha256::digest(bytes)) != self.shape.as_str() {
            return Err("packaged FEL bytes changed before publication".into());
        }
        let shape: &DvDigest = &self.shape;
        let mut reports = self.receipts.iter().cloned().map(|mut receipt| {
            receipt
                .bind_publication(incarnation, shape.clone())
                .map_err(|error| error.to_string())?;
            receipt
                .effective_report(&DvProductionRegistry, plan, incarnation, shape)
                .map_err(|error| error.to_string())?
                .filter(|report| {
                    report.fel_contributed()
                        && match plan.destination() {
                            DvDestination::Profile81 => report.profile81_reconstructed(),
                            DvDestination::Hdr10 => {
                                !report.profile81_reconstructed() && !report.sdr_processed()
                            }
                            _ => false,
                        }
                })
                .ok_or_else(|| "native splice did not produce a FEL delivery report".to_owned())
        });
        let report = reports
            .next()
            .ok_or("native splice produced no windows")??;
        for other in reports {
            if other? != report {
                return Err("native splice windows disagree on effective processing".into());
            }
        }
        Ok(report)
    }
}

#[cfg(target_os = "linux")]
impl NativeFelSegment {
    pub(crate) fn package_for_split(
        segment: &NativeSplitSegment,
        author: &NativeSplitAuthor,
        windows: Vec<crate::vodencode::dv_runtime::NativeFelWindow>,
        first_fragment_sequence: u32,
    ) -> Result<NativeFelSegment, String> {
        let ordinary_track = author
            .ordinary_video_init()
            .video()
            .ok_or("ordinary video missing")?;
        Self::package(
            &segment.ordinary,
            ordinary_track,
            &segment.public_video,
            author.video_format(),
            windows,
            first_fragment_sequence,
        )
    }

    pub(crate) fn package(
        ordinary: &fmp4::Fragment,
        ordinary_track: &fmp4::Track,
        output_extent: &fmp4::Fragment,
        format: &fmp4::video_splice::SpliceVideoFormat,
        windows: Vec<crate::vodencode::dv_runtime::NativeFelWindow>,
        first_fragment_sequence: u32,
    ) -> Result<Self, String> {
        let bytes = crate::vodencode::dv_runtime::package_fel_segment(
            &windows,
            ordinary,
            ordinary_track,
            output_extent,
            format,
            first_fragment_sequence,
        )?;
        Self::from_packaged(bytes, output_extent, windows)
    }

    pub(crate) fn package_hdr10(
        ordinary_init: &Init,
        ordinary: &fmp4::Fragment,
        windows: Vec<crate::vodencode::dv_runtime::NativeFelWindow>,
        first_fragment_sequence: u32,
    ) -> Result<(Init, Self), String> {
        let (init, bytes) = crate::vodencode::dv_runtime::package_hdr10_fel_segment(
            &windows,
            ordinary_init,
            ordinary,
            first_fragment_sequence,
        )?;
        Ok((init, Self::from_packaged(bytes, ordinary, windows)?))
    }

    pub(crate) fn package_hdr10_in_band(
        format: &fmp4::video_splice::SpliceVideoFormat,
        ordinary: &fmp4::Fragment,
        windows: Vec<crate::vodencode::dv_runtime::NativeFelWindow>,
        first_fragment_sequence: u32,
    ) -> Result<Self, String> {
        use fmp4::video_splice::{CopyStaticMetadata, SpliceBoundary, VideoSpliceClock};

        // First retain the existing source-picture, encoder-configuration,
        // and timestamp checks. Then seed each verified producer window for
        // the one HEV1 init the Linux player already has open.
        let (producer, staged) = crate::vodencode::dv_runtime::package_hdr10_fel_segment(
            &windows,
            format
                .ordinary_hdr10_init()
                .ok_or("HDR10 splice has no ordinary configuration")?,
            ordinary,
            first_fragment_sequence,
        )?;
        let track = producer
            .video()
            .ok_or("HDR10 splice producer has no video")?;
        if format.init().video().map(|video| video.timescale) != Some(track.timescale) {
            return Err("HDR10 splice changed the issued video clock".into());
        }
        let ordinary_track = format
            .init()
            .video()
            .ok_or("HDR10 splice has no published video")?;
        let static_metadata =
            CopyStaticMetadata::of(ordinary, ordinary_track).map_err(|error| error.to_string())?;
        let rendition = format
            .admit(&producer)
            .map_err(|error| error.to_string())?
            .replacing(&static_metadata);
        let mut reader = FragmentReader::new();
        reader.push(&producer.bytes);
        if !matches!(
            reader.next_unit().map_err(|error| error.to_string())?,
            Some(Unit::Init(_))
        ) {
            return Err("HDR10 splice producer has no initialization".into());
        }
        reader.push(&staged);
        let mut bytes = Vec::new();
        let mut sequence = first_fragment_sequence;
        while let Some(unit) = reader.next_unit().map_err(|error| error.to_string())? {
            let Unit::Fragment(fragment) = unit else {
                return Err("HDR10 splice producer changed initialization".into());
            };
            let extent = fragment
                .track(track.id)
                .ok_or("HDR10 splice producer lost video")?;
            let authored = rendition
                .fragment(
                    &fragment,
                    VideoSpliceClock {
                        input_presentation_anchor: 0,
                        output_presentation_anchor: 0,
                        output_decode_start: extent.base_decode_time,
                    },
                    sequence,
                    SpliceBoundary::ProducerChange,
                )
                .map_err(|error| error.to_string())?;
            bytes.extend_from_slice(&authored.bytes);
            sequence = sequence
                .checked_add(1)
                .ok_or("HDR10 splice fragment sequence overflows")?;
        }
        if bytes.is_empty() || reader.buffered() != 0 {
            return Err("HDR10 splice produced incomplete video".into());
        }
        Self::from_packaged(bytes, ordinary, windows)
    }

    fn from_packaged(
        bytes: Vec<u8>,
        ordinary: &fmp4::Fragment,
        windows: Vec<crate::vodencode::dv_runtime::NativeFelWindow>,
    ) -> Result<Self, String> {
        use plurx_core::transcode::dv_processing::DvDigest;
        use sha2::Digest;
        let shape = DvDigest::new(hex::encode(sha2::Sha256::digest(&bytes)))
            .map_err(|error| error.to_string())?;
        Ok(NativeFelSegment {
            bytes,
            proof: NativeFelSegmentProof {
                ordinary_video: sha2::Sha256::digest(&ordinary.bytes).into(),
                shape,
                receipts: windows.into_iter().map(|window| window.receipt).collect(),
            },
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
fn rolling_profile81_opening() -> (Init, Published) {
    use fmp4::DolbyVisionRecord;

    let mut reader = FragmentReader::new();
    reader.push(include_bytes!(
        "../../plurx-core/tests/fixtures/dv-runtime/rolling-hdr10-with-aac.mp4"
    ));
    let Some(Unit::Init(mut init)) = reader.next_unit().expect("fixture init") else {
        panic!("missing fixture init");
    };
    let record = DolbyVisionRecord::new(8, 6, false, true, true, 1).expect("Profile 8.1");
    fmp4::set_dolby_vision_record(&mut init, &record).expect("author DV init");
    let Some(Unit::Fragment(fragment)) = reader.next_unit().expect("fixture fragment") else {
        panic!("missing fixture fragment");
    };
    let segment =
        fmp4::merge_retaining(&[fragment], &init, 1, true).expect("write fixture segment");
    (
        init,
        Published {
            index: 0,
            segment,
            reason: fmp4::CutReason::EndOfStream,
            seconds: 1.0,
        },
    )
}

#[cfg(feature = "test-support")]
pub(crate) async fn write_native_fel_opening_for_http_test(
    dir: &std::path::Path,
    inventory: std::sync::Arc<NativeSplitInventory>,
) -> NativeSplitInitIds {
    let (init, opening) = rolling_profile81_opening();
    let mut writer = SessionDir::new(dir.to_owned(), 0, 16, None);
    writer.split_inventory = Some(std::sync::Arc::clone(&inventory));
    writer
        .write_init(&init)
        .await
        .expect("stage native FEL init");
    writer
        .write_segment(&opening)
        .await
        .expect("publish native FEL opening");
    assert!(
        inventory.primary_video(),
        "writer owns the primary video paths"
    );
    inventory
        .active_ids()
        .expect("sealed split identities")
        .clone()
}

#[cfg(test)]
#[test]
fn native_fel_split_preserves_the_negotiated_eac3_soundtrack() {
    let mut reader = FragmentReader::new();
    reader.push(&plurx_core::testfixtures::rolling_hdr10_with_eac3());
    let Some(Unit::Init(mut init)) = reader.next_unit().expect("E-AC-3 fixture init") else {
        panic!("missing fixture init");
    };
    let record = fmp4::DolbyVisionRecord::new(8, 6, false, true, true, 1).expect("Profile 8.1");
    fmp4::set_dolby_vision_record(&mut init, &record).expect("author fixture DV init");
    let Some(Unit::Fragment(fragment)) = reader.next_unit().expect("E-AC-3 fixture media") else {
        panic!("missing fixture media");
    };
    let opening = fmp4::merge_retaining(std::slice::from_ref(&fragment), &init, 1, true)
        .expect("join the fixture tracks");

    assert!(
        NativeSplitAuthor::new(init.clone()).is_err(),
        "AAC-only route"
    );
    assert!(NativeSplitAuthor::with_selected_audio(
        init.clone(),
        SplitAudioEncode::Eac3 { channels: 2 }
    )
    .is_err());
    let entry = init
        .bytes
        .windows(4)
        .position(|tag| tag == b"ec-3")
        .expect("E-AC-3 entry");
    let dec3 = init
        .bytes
        .windows(4)
        .position(|tag| tag == b"dec3")
        .expect("decoder configuration");
    let mut wrong_entry_rate = init.clone();
    wrong_entry_rate.bytes[entry + 28..entry + 32]
        .copy_from_slice(&(44_100_u32 << 16).to_be_bytes());
    assert!(NativeSplitAuthor::with_selected_audio(
        wrong_entry_rate,
        SplitAudioEncode::Eac3 { channels: 6 }
    )
    .is_err());
    let mut wrong_decoder_rate = init.clone();
    wrong_decoder_rate.bytes[dec3 + 6] |= 1 << 6;
    assert!(NativeSplitAuthor::with_selected_audio(
        wrong_decoder_rate,
        SplitAudioEncode::Eac3 { channels: 6 }
    )
    .is_err());
    let mut author =
        NativeSplitAuthor::with_selected_audio(init, SplitAudioEncode::Eac3 { channels: 6 })
            .expect("admit the selected encode");
    let ids = NativeSplitInitIds::of(&author).expect("publish verified split codecs");
    assert_eq!((ids.audio_codec, ids.audio_channels), ("ec-3", 6));

    let projected = author
        .segment(&opening.bytes, 1)
        .expect("project the same E-AC-3 packets");
    let audio = &projected.audio.tracks[0];
    assert_eq!(
        audio.base_decode_time,
        fragment
            .track(audio.track_id)
            .expect("original audio")
            .base_decode_time
    );
    assert!(
        projected
            .audio
            .samples_with_bytes(audio.track_id)
            .into_iter()
            .map(|(sample, bytes)| (sample.duration, bytes))
            .eq(fragment
                .samples_with_bytes(audio.track_id)
                .into_iter()
                .map(|(sample, bytes)| (sample.duration, bytes))),
        "split playback must preserve the selected audio packets and times"
    );
}

#[cfg(test)]
#[test]
fn native_fel_split_preserves_the_negotiated_flac_soundtrack() {
    // 24-bit and 16-bit: the encoder follows the source.
    for (sample_format, depth) in [("s32", 24), ("s16", 16)] {
        assert_flac_split(sample_format, depth);
    }
}

#[cfg(test)]
#[test]
fn only_the_native_splice_splits_flac() {
    use plurx_core::playback::audio::{AudioAction, AudioDelivery};

    let split = |codec: &str, channels, layout: &str, native_splice| {
        let delivery = AudioDelivery {
            action: AudioAction::Encode {
                codec: codec.into(),
                channels,
                layout: Some(layout.into()),
                bitrate_kbps: 640,
                sample_rate: 48_000,
            },
            downmix: None,
            reason: String::new(),
            source_index: None,
        };
        selected_split_audio(&delivery, native_splice)
    };
    for (channels, layout) in [(8, "7.1"), (6, "5.1(side)")] {
        assert_eq!(split("flac", channels, layout, false), None, "{layout}");
        assert_eq!(
            split("flac", channels, layout, true),
            Some(SplitAudioEncode::Flac {
                channels: u16::from(channels)
            })
        );
    }
    let eac3 = Some(SplitAudioEncode::Eac3 { channels: 6 });
    for native_splice in [false, true] {
        assert_eq!(split("eac3", 6, "5.1(side)", native_splice), eac3);
        assert_eq!(
            split("aac", 2, "stereo", native_splice),
            Some(SplitAudioEncode::Aac)
        );
    }

    // The live object render, whose shape alone names it.
    for native_splice in [false, true] {
        assert_eq!(
            split("pcm_s24le", 12, "7.1.4", native_splice),
            native_splice.then_some(SplitAudioEncode::Pcm { channels: 12 })
        );
        assert_eq!(split("pcm_s24le", 8, "7.1", native_splice), None);
    }

    // Without the splice the author is left with AAC, and refuses this init, so
    // the start keeps its muxed layout.
    let mut reader = FragmentReader::new();
    reader.push(&plurx_core::testfixtures::rolling_hdr10_with_flac("s32"));
    let Some(Unit::Init(init)) = reader.next_unit().expect("FLAC fixture init") else {
        panic!("missing fixture init");
    };
    assert!(plurxd_media::copyseg::project_split_tracks(
        init.clone(),
        SplitAudioEncode::Flac { channels: 8 }
    )
    .is_ok());
    assert!(
        plurxd_media::copyseg::project_split_tracks(init, SplitAudioEncode::default()).is_err()
    );
}

#[cfg(test)]
fn assert_flac_split(sample_format: &str, depth: u8) {
    let mut reader = FragmentReader::new();
    reader.push(&plurx_core::testfixtures::rolling_hdr10_with_flac(
        sample_format,
    ));
    let Some(Unit::Init(mut init)) = reader.next_unit().expect("FLAC fixture init") else {
        panic!("missing fixture init");
    };
    let record = fmp4::DolbyVisionRecord::new(8, 6, false, true, true, 1).expect("Profile 8.1");
    fmp4::set_dolby_vision_record(&mut init, &record).expect("author fixture DV init");
    let Some(Unit::Fragment(fragment)) = reader.next_unit().expect("FLAC fixture media") else {
        panic!("missing fixture media");
    };
    let opening = fmp4::merge_retaining(std::slice::from_ref(&fragment), &init, 1, true)
        .expect("join the fixture tracks");
    let flac = |channels| SplitAudioEncode::Flac { channels };
    let mut author = NativeSplitAuthor::with_selected_audio(init.clone(), flac(8))
        .expect("admit the selected encode");
    for other in [
        SplitAudioEncode::Aac,
        SplitAudioEncode::Eac3 { channels: 8 },
        flac(6),
    ] {
        assert!(
            NativeSplitAuthor::with_selected_audio(init.clone(), other).is_err(),
            "{other:?} is not the selected encode"
        );
    }
    // STREAMINFO: 20 bits of rate, 3 of channels - 1, 5 of bits - 1.
    let config = init
        .bytes
        .windows(4)
        .position(|tag| tag == b"dfLa")
        .expect("decoder configuration");
    let format = config + 4 + 4 + 4 + 10;
    let bits = (init.bytes[format + 2] & 1) << 4 | init.bytes[format + 3] >> 4;
    assert_eq!(bits + 1, depth, "the fixture is the depth it names");
    for (at, mask, what) in [
        (format, 0x01, "another rate"),
        (format + 2, 0x02, "another channel count"),
        (format + 3, 0x80, "another sample depth"),
        (config + 8, 0x01, "no leading STREAMINFO"),
    ] {
        let mut wrong = init.clone();
        wrong.bytes[at] ^= mask;
        let refused = NativeSplitAuthor::with_selected_audio(wrong, flac(8))
            .err()
            .expect(what);
        assert!(refused.to_string().contains("FLAC"), "{what}: {refused}");
    }

    let ids = NativeSplitInitIds::of(&author).expect("publish verified split codecs");
    assert_eq!((ids.audio_codec, ids.audio_channels), ("fLaC", 8));
    let projected = author
        .segment(&opening.bytes, 1)
        .expect("project the same FLAC packets");
    let audio = &projected.audio.tracks[0];
    assert_eq!(
        audio.base_decode_time,
        fragment
            .track(audio.track_id)
            .expect("original audio")
            .base_decode_time
    );
    assert!(
        projected
            .audio
            .samples_with_bytes(audio.track_id)
            .into_iter()
            .map(|(sample, bytes)| (sample.duration, bytes))
            .eq(fragment
                .samples_with_bytes(audio.track_id)
                .into_iter()
                .map(|(sample, bytes)| (sample.duration, bytes))),
        "split playback must preserve the selected audio packets and times"
    );
}

#[cfg(test)]
#[test]
fn linux_hdr10_split_keeps_one_hev1_init_and_continuous_eac3() {
    let mut reader = FragmentReader::new();
    reader.push(&plurx_core::testfixtures::rolling_hdr10_with_eac3());
    let Some(Unit::Init(init)) = reader.next_unit().expect("HDR10 fixture init") else {
        panic!("missing fixture init");
    };
    let Some(Unit::Fragment(fragment)) = reader.next_unit().expect("HDR10 fixture media") else {
        panic!("missing fixture media");
    };
    let opening = fmp4::merge_retaining(std::slice::from_ref(&fragment), &init, 1, true)
        .expect("join fixture media");
    let mut author = RollingSplitAuthor::new_unprocessed(
        init.clone(),
        SplitAudioEncode::Eac3 { channels: 6 },
        true,
    )
    .expect("author the Linux in-band presentation");
    let ids = author.init_ids().expect("verify the issued initialization");
    let facts = ids
        .video_facts
        .expect("verify the clear HDR10 sample entry");
    assert!(facts.codec.starts_with("hev1."));
    assert!(facts.supplemental_codecs.is_none());
    assert_eq!((ids.audio_codec, ids.audio_channels), ("ec-3", 6));

    let segment = author
        .segment(&opening.bytes, 1)
        .expect("split ordinary video");
    let output = author.inits().0.video().expect("public video");
    let authored = segment.video.track(output.id).expect("video extent");
    let source_video = init.video().expect("source video");
    let ordinary = fragment.track(source_video.id).expect("ordinary extent");
    assert_eq!(authored.base_decode_time, ordinary.base_decode_time);
    assert!(segment
        .video
        .samples_with_bytes(output.id)
        .into_iter()
        .map(|(sample, bytes)| ((sample.duration, sample.cto), bytes))
        .eq(fragment
            .samples_with_bytes(source_video.id)
            .into_iter()
            .map(|(sample, bytes)| ((sample.duration, sample.cto), bytes))));
    let audio = &segment.audio.tracks[0];
    let input_audio = fragment.track(audio.track_id).expect("source soundtrack");
    assert_eq!(audio.base_decode_time, input_audio.base_decode_time);
    assert!(segment
        .audio
        .samples_with_bytes(audio.track_id)
        .into_iter()
        .map(|(sample, bytes)| (sample.duration, bytes))
        .eq(fragment
            .samples_with_bytes(audio.track_id)
            .into_iter()
            .map(|(sample, bytes)| (sample.duration, bytes))));
}

#[cfg(test)]
#[test]
fn rolling_hdr10_split_preserves_the_negotiated_eac3_soundtrack() {
    use plurx_core::transcode::split_master::VideoRange;

    let mut reader = FragmentReader::new();
    reader.push(&plurx_core::testfixtures::rolling_hdr10_with_eac3());
    let Some(Unit::Init(init)) = reader.next_unit().expect("E-AC-3 fixture init") else {
        panic!("missing fixture init");
    };
    let Some(Unit::Fragment(fragment)) = reader.next_unit().expect("E-AC-3 fixture media") else {
        panic!("missing fixture media");
    };
    let opening = fmp4::merge_retaining(std::slice::from_ref(&fragment), &init, 1, true)
        .expect("join the fixture tracks");

    let source_video =
        fmp4::copy_video_sample_entry_facts(&init).expect("source video sample entry");
    assert!(RollingSplitAuthor::new(init.clone(), true, SplitAudioEncode::Aac).is_err());
    assert!(
        RollingSplitAuthor::new(init.clone(), true, SplitAudioEncode::Eac3 { channels: 2 })
            .is_err()
    );
    let mut author = RollingSplitAuthor::new(init, true, SplitAudioEncode::Eac3 { channels: 6 })
        .expect("selected E-AC-3 encode");
    let (video_init, _, audio_facts) = author.inits();
    let video_facts = RollingSplitVideoFacts::of(video_init).expect("verified video sample entry");
    assert_eq!(video_facts.range, VideoRange::Pq);
    assert_eq!(
        video_facts.codec.split('.').next().map(str::as_bytes),
        Some(source_video.sample_entry.as_slice())
    );
    assert_eq!((audio_facts.codec, audio_facts.channels), ("ec-3", 6));

    let projected = author
        .segment(&opening.bytes, 1)
        .expect("split HDR10 media");
    for media in [&projected.audio, &projected.video] {
        let track = &media.tracks[0];
        let source = fragment.track(track.track_id).expect("original track");
        assert_eq!(track.base_decode_time, source.base_decode_time);
        assert!(media
            .samples_with_bytes(track.track_id)
            .into_iter()
            .map(|(sample, bytes)| (sample.duration, bytes))
            .eq(fragment
                .samples_with_bytes(track.track_id)
                .into_iter()
                .map(|(sample, bytes)| (sample.duration, bytes))));
    }
}

#[cfg(test)]
#[tokio::test]
async fn rolling_native_split_muxes_the_opening_before_publication_on_refusal() {
    let (init, opening) = rolling_profile81_opening();
    let root = crate::test_tempdir().expect("split writer directory");
    let split =
        std::sync::Arc::new(NativeSplitInventory::with_budget(0, u64::MAX).with_writer_layout());
    let mut writer = SessionDir::new(root.path().to_owned(), 2, 16, None);
    writer.split_inventory = Some(std::sync::Arc::clone(&split));
    writer.write_init(&init).await.expect("stage init");
    writer.write_segment(&opening).await.expect("stage opening");
    assert!(
        !split.allows_scalar(),
        "unexpected opening refusal: {:?}",
        split.decline_reason()
    );
    assert!(split.active_ids().is_none());
    assert!(!root.path().join("index.m3u8").exists());

    // Decline during the private opening, with one whole pair already staged.
    // Entry 1 repeats its decode origin, which breaks the split proof.
    let second = Published {
        index: 1,
        ..opening.clone()
    };
    writer
        .write_segment(&second)
        .await
        .expect("replay muxed opening");
    assert!(split.allows_scalar());
    assert!(split.active_ids().is_none());
    assert!(root.path().join("index.m3u8").exists());
    assert!(!root.path().join("split-audio.mp4").exists());
    assert_eq!(
        tokio::fs::read(root.path().join("init.mp4"))
            .await
            .expect("muxed initialization"),
        init.bytes
    );
    for published in [opening, second] {
        assert_eq!(
            tokio::fs::read(root.path().join(published.name()))
                .await
                .expect("replayed muxed segment"),
            published.segment.bytes,
        );
    }
}

#[cfg(test)]
#[tokio::test]
async fn rolling_split_reproduces_issued_children_in_a_new_sequence_epoch() {
    let (mut init, mut opening) = rolling_profile81_opening();
    fmp4::remove_dolby_vision_record(&mut init).expect("plain HDR10 init");
    let root = crate::test_tempdir().expect("rolling split directory");
    let inventory = std::sync::Arc::new(
        NativeSplitInventory::with_budget(0, u64::MAX)
            .with_audio_index(Some(2))
            .with_unprocessed_projection(),
    );
    let mut writer = SessionDir::new(root.path().to_owned(), 0, 16, None);
    writer.split_inventory = Some(std::sync::Arc::clone(&inventory));
    writer.write_init(&init).await.expect("initial pair");
    writer
        .write_segment(&opening)
        .await
        .expect("first epoch media");
    let layout = inventory
        .seal_for_activation()
        .expect("issued layout")
        .expect("fMP4 layout");
    let RollingHlsLayout::SplitV1 { video, audio, .. } = &layout else {
        panic!("split required")
    };

    let next = crate::test_tempdir().expect("second owner directory");
    let resumed = std::sync::Arc::new(
        NativeSplitInventory::with_budget(0, u64::MAX)
            .with_audio_index(Some(2))
            .with_unprocessed_projection()
            .with_expected_layout(Some(layout.clone())),
    );
    let mut writer = SessionDir::new(next.path().to_owned(), 0, 16, None);
    // The epoch is deliberately outside the range of a BMFF sequence number
    // multiplied by the child fragment stride.
    opening.index = 1_000_000_000;
    writer.first_media_sequence = opening.index;
    writer.init_name = "init-e2.mp4".to_owned();
    writer.split_inventory = Some(std::sync::Arc::clone(&resumed));
    writer
        .write_init(&init)
        .await
        .expect("reproduce role inits");
    writer
        .write_segment(&opening)
        .await
        .expect("reproduce paired media");
    assert_eq!(
        resumed
            .seal_for_activation()
            .expect("committed epoch layout"),
        Some(layout.clone())
    );
    let playlist = tokio::fs::read_to_string(next.path().join("index.m3u8"))
        .await
        .expect("epoch playlist");
    assert!(playlist.contains("#EXT-X-MEDIA-SEQUENCE:1000000000"));
    assert!(playlist.contains("init-e2.mp4"));
    assert!(playlist.contains(&opening.name()));
    assert_eq!(
        resumed
            .active_ids()
            .expect("active video rendition")
            .for_role("video"),
        Some(video.as_str())
    );
    assert_eq!(
        resumed
            .active_ids()
            .expect("active audio rendition")
            .for_role("audio"),
        Some(audio.as_str())
    );
    assert!(!next.path().join("init.mp4").exists());
    assert!(!next.path().join("split-video.mp4").exists());

    let refused = crate::test_tempdir().expect("mismatched owner directory");
    let mut writer = SessionDir::new(refused.path().to_owned(), 0, 16, None);
    writer.split_inventory = Some(std::sync::Arc::new(
        NativeSplitInventory::with_budget(0, u64::MAX)
            .with_unprocessed_projection()
            .with_expected_layout(Some(RollingHlsLayout::SplitV1 {
                video: "0".repeat(64),
                audio: audio.clone(),
                audio_index: 2,
            })),
    ));
    assert!(writer.write_init(&init).await.is_err());
    assert!(!refused.path().join("index.m3u8").exists());
}

/// A server upgraded to the shared picture constraints must still take over a
/// Dolby Vision session whose viewer opened the earlier initialization.
#[cfg(test)]
#[tokio::test]
async fn native_split_takeover_keeps_the_init_issued_before_shared_constraints() {
    use sha2::Digest;

    let (mut init, opening) = rolling_profile81_opening();
    let config = init
        .bytes
        .windows(4)
        .position(|kind| kind == b"hvcC")
        .expect("fixture hvcC")
        + 4;
    // A UHD copy also declares non-packed pictures.
    init.bytes[config + 6] = 0xb0;
    let current = NativeSplitAuthor::new(init.clone()).expect("current author");
    let audio = hex::encode(sha2::Sha256::digest(&current.audio_init().bytes));
    let earlier = fmp4::video_splice::SpliceVideoFormat::with_ordinary_constraints(
        current.ordinary_video_init(),
        48_000,
    )
    .expect("earlier format");
    assert_ne!(
        earlier.init().bytes,
        current.video_format().init().bytes,
        "the fixture must declare the constraint the shared init drops"
    );
    let layout_of = |bytes: &[u8]| RollingHlsLayout::SplitV1 {
        video: hex::encode(sha2::Sha256::digest(bytes)),
        audio: audio.clone(),
        audio_index: 2,
    };

    for issued in [&earlier.init().bytes, &current.video_format().init().bytes] {
        let layout = layout_of(issued);
        let root = crate::test_tempdir().expect("next owner directory");
        let inventory = std::sync::Arc::new(
            NativeSplitInventory::with_budget(0, u64::MAX)
                .with_audio_index(Some(2))
                .with_expected_layout(Some(layout.clone())),
        );
        let mut writer = SessionDir::new(root.path().to_owned(), 0, 16, None);
        writer.split_inventory = Some(std::sync::Arc::clone(&inventory));
        writer.write_init(&init).await.expect("issued init");
        writer.write_segment(&opening).await.expect("issued media");
        assert_eq!(
            &tokio::fs::read(root.path().join("init.mp4"))
                .await
                .expect("published init"),
            issued,
        );
        assert_eq!(
            inventory.seal_for_activation().expect("same layout"),
            Some(layout)
        );
    }

    let refused = crate::test_tempdir().expect("mismatched owner directory");
    let mut writer = SessionDir::new(refused.path().to_owned(), 0, 16, None);
    writer.split_inventory = Some(std::sync::Arc::new(
        NativeSplitInventory::with_budget(0, u64::MAX)
            .with_audio_index(Some(2))
            .with_expected_layout(Some(layout_of(b"another init"))),
    ));
    assert!(writer.write_init(&init).await.is_err());
}

#[cfg(all(test, target_os = "linux"))]
#[tokio::test]
async fn native_fel_exact_successor_wakes_flow_before_render_finishes() {
    use futures_util::FutureExt;

    let split = NativeSplitInventory::default();
    split.seed_for_http_test(1);
    split.choose(Some((0, 0))).expect("active split");
    let control = crate::playback_control::RollingControlHandle::spawn_for_test("split-return");
    let attempt = control.current_producer_attempt();
    let start = control.request_flow();
    let ticket_after = |handled| control.next_flow_request(handled).now_or_never();
    let request = split
        .request_fel_return(&control, attempt, 2)
        .expect("request exact successor");
    assert_eq!(ticket_after(start), Some(start + 1));
    assert_eq!(split.unstaged_fel_return(attempt), Some(2));
    assert_eq!(split.unstaged_fel_return(attempt + 1), None);
    assert!(split.request_fel_return(&control, attempt, 3).is_none());

    let entry = NativeSplitEntry {
        bytes: 1,
        audio_ticks: 48_000,
        first_source_frame: 1,
        samples: 1,
        ordinary_video: Some([7; 32]),
    };
    split.record_split_segment(1, entry);
    assert_eq!(split.unstaged_fel_return(attempt), Some(2));
    split.record_split_segment(2, entry);
    assert_eq!(ticket_after(start + 1), Some(start + 2));
    assert_eq!(split.unstaged_fel_return(attempt), None);
    // The splice can still be rendering after the ordinary writer has stopped.
    drop(request);

    let cancelled = split
        .request_fel_return(&control, attempt, 3)
        .expect("request following successor");
    assert_eq!(ticket_after(start + 2), Some(start + 3));
    drop(cancelled);
    assert_eq!(ticket_after(start + 3), Some(start + 4));
    assert_eq!(split.unstaged_fel_return(attempt), None);
}

#[cfg(all(test, target_os = "linux"))]
#[tokio::test]
async fn native_fel_reads_verified_split_video_without_muxed_media() {
    use fmp4::video_splice::CopyStaticMetadata;
    let (init, published) = rolling_profile81_opening();

    let mut author = NativeSplitAuthor::new(init.clone()).expect("verified native configuration");
    let expected = author
        .segment(&published.segment.bytes, 0)
        .expect("verified native segment");

    let root = crate::test_tempdir().expect("split writer directory");
    let split = std::sync::Arc::new(NativeSplitInventory::with_budget(0, u64::MAX));
    let mut writer = SessionDir::new(root.path().to_owned(), 0, 16, None);
    writer.split_inventory = Some(std::sync::Arc::clone(&split));
    writer.write_init(&init).await.expect("stage role inits");
    writer
        .write_segment(&published)
        .await
        .expect("publish paired role media");
    assert!(split.primary_video());
    assert!(!root.path().join("split-video.mp4").exists());

    let format = split
        .committed_video_format()
        .expect("committed video format");
    let video = split
        .open_splice_video(root.path(), 0, &format)
        .await
        .expect("verified video");
    let track = format.init().video().expect("projected video track");
    assert_eq!(video.bytes, expected.public_video.bytes);
    assert_eq!(
        CopyStaticMetadata::of(&video, track).expect("projected metadata"),
        CopyStaticMetadata::of(
            &expected.ordinary,
            author
                .ordinary_video_init()
                .video()
                .expect("original video")
        )
        .expect("ordinary metadata"),
    );
    assert_eq!(
        tokio::fs::read(root.path().join("init.mp4"))
            .await
            .expect("video init"),
        format.init().bytes,
    );
    let path =
        root.path()
            .join(split.child_object("video", Some(&fmp4::segment_name(0)), "init.mp4"));
    tokio::fs::write(path, b"corrupted")
        .await
        .expect("alter test fragment");
    assert!(split
        .open_splice_video(root.path(), 0, &format)
        .await
        .is_err());
}

#[cfg(all(test, target_os = "linux"))]
#[tokio::test]
async fn rolling_opening_shares_split_and_hdr10plus_observations() {
    use crate::hdr10plus_rolling::{RollingGeneratedHdr10Plus, RollingHdr10PlusState};
    use plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration;
    use plurx_core::transcode::hdr10plus_scan::{GeneratedShot, HDR10PLUS_GENERATION_VERSION};
    use std::sync::Arc;
    use tokio::io::AsyncWriteExt;

    for (bytes, hashes, time_base, can_splice) in [
        (
            include_bytes!("../../plurx-core/tests/fixtures/dv-runtime/authored-with-aac.mp4")
                .as_slice(),
            include_bytes!(
                "../../plurx-core/tests/fixtures/dv-runtime/authored-with-aac.framehash"
            )
            .as_slice(),
            (1, 24_000),
            true,
        ),
        (
            include_bytes!("../../plurx-core/tests/fixtures/dv-runtime/native-cra-resume.mp4")
                .as_slice(),
            include_bytes!(
                "../../plurx-core/tests/fixtures/dv-runtime/native-cra-resume.framehash"
            )
            .as_slice(),
            (1, 1_000),
            false,
        ),
    ] {
        let mut reader = FragmentReader::new();
        reader.push(bytes);
        let Some(Unit::Init(init)) = reader.next_unit().expect("fixture init") else {
            panic!("missing fixture init");
        };
        let Some(Unit::Fragment(mut fragment)) = reader.next_unit().expect("fixture fragment")
        else {
            panic!("missing fixture fragment");
        };
        let root = crate::test_tempdir().expect("rolling split directory");
        let split =
            Arc::new(NativeSplitInventory::with_budget(0, u64::MAX).with_unprocessed_projection());
        let mut writer = SessionDir::new(root.path().to_owned(), 0, 16, None);
        writer.split_inventory = Some(Arc::clone(&split));
        let payload = plurx_core::testfixtures::st2094_40(1);
        let generation = Arc::new(Hdr10PlusGeneration {
            file_id: 1,
            size: 1,
            mtime: 1,
            version: HDR10PLUS_GENERATION_VERSION.into(),
            digest: String::new(),
            time_base,
            shots: vec![GeneratedShot {
                first_pts: 0,
                end_pts: 100_000,
                payload: payload.clone(),
            }],
            failure: None,
        });
        let (report, state) = crate::hdr10plus_rolling::report();
        writer.hdr10plus = Some(crate::hdr10plus_rolling::RollingHdr10Plus::Generated(
            RollingGeneratedHdr10Plus::new(generation, report),
        ));
        let (read, mut write) = tokio::net::UnixStream::pair().expect("fixture picture pipe");
        let clock = CopyPicturePipe::spawn("fixture-source".into(), 12, 3, read);
        write.write_all(hashes).await.expect("send opening clock");
        // A busy host may read them later than the writer waits in production,
        // which is another test's subject.
        let video = init.video().expect("video track").id;
        let pictures = fragment.track(video).expect("video run").sample_count();
        clock.received(pictures).await;
        writer.picture_clock = Some(clock);

        // The producer keeps its descriptor open for the rest of the film.
        writer
            .observe_first_fragment(&init, &fragment)
            .await
            .expect("observe before EOF");
        assert_eq!(split.source_clock.get().is_some(), can_splice);
        assert!(writer.split_inventory.is_some());
        if let Some(witness) = split.source_clock.get() {
            assert_eq!(witness.version, "fixture-source");
            assert_eq!(witness.attempt, 12);
            assert_eq!(witness.absolute_video_index, 3);
        }
        writer.rewrite_fragment(&init, &mut fragment).await;
        writer
            .hdr10plus
            .as_mut()
            .expect("HDR10+ writer")
            .published();
        assert_eq!(*state.borrow(), RollingHdr10PlusState::Carrying);
        let video = init.video().expect("video track");
        for (_, sample) in fragment.samples_with_bytes(video.id) {
            let metadata =
                fmp4::sample_st2094_40(sample.expect("sample"), 4).expect("metadata parses");
            assert_eq!(metadata.as_deref(), Some(payload.as_ref()));
        }
        drop(write);
    }
}

#[cfg(all(test, target_os = "linux"))]
#[tokio::test]
async fn native_copy_picture_clock_names_why_it_could_not_bind() {
    let mut reader = FragmentReader::new();
    reader.push(include_bytes!(
        "../../plurx-core/tests/fixtures/dv-runtime/authored-with-aac.mp4"
    ));
    let Some(Unit::Init(init)) = reader.next_unit().expect("fixture init") else {
        panic!("missing fixture init");
    };
    let Some(Unit::Fragment(fragment)) = reader.next_unit().expect("fixture fragment") else {
        panic!("missing fixture fragment");
    };
    // The side output ends before one record per copied picture arrived.
    let (read, write) = tokio::net::UnixStream::pair().expect("fixture picture pipe");
    drop(write);
    let mut clock = CopyPicturePipe::spawn("fixture-source".into(), 12, 3, read);
    assert_eq!(
        clock.read_opening(&init, &fragment).await.err(),
        Some("resume_clock_pipe_closed")
    );
    // An open side output that never writes is late, not closed.
    let (read, _write) = tokio::net::UnixStream::pair().expect("fixture picture pipe");
    let mut clock = CopyPicturePipe::spawn("fixture-source".into(), 12, 3, read);
    assert_eq!(
        clock.read_opening(&init, &fragment).await.err(),
        Some("resume_clock_records_late")
    );
    // The writer's decline is the layout's recorded reason, once, and it does
    // not decide the layout: the resumed split still owns its FEL processing
    // until the master chooses, so no hidden successor can start meanwhile.
    let split = NativeSplitInventory::with_budget(100, u64::MAX).require_resume_clock();
    split.decline_unselected("resume_clock_records_late", Some("s-fixture"));
    split.decline_unselected("enhancement_layer_not_full", Some("s-fixture"));
    assert_eq!(split.decline_reason(), Some("resume_clock_records_late"));
    assert!(split.owns_fel_processing(), "the layout is still undecided");
    assert!(split.choose(Some((0, 0))).is_none());
    assert_eq!(split.decline_reason(), Some("resume_clock_records_late"));
    assert!(
        !split.owns_fel_processing(),
        "the master chose the ordinary mux"
    );
}

#[cfg(all(test, target_os = "linux"))]
#[tokio::test]
async fn required_cra_resume_does_not_publish_muxed_media_on_opening_refusal() {
    use sha2::Digest;

    let (init, opening) = rolling_profile81_opening();
    let root = crate::test_tempdir().expect("unpublished Resume directory");
    let split = std::sync::Arc::new(
        NativeSplitInventory::with_budget(0, u64::MAX)
            .with_writer_layout()
            .require_resume_clock()
            .with_native_cra_resume(Some(NativeCraResume {
                source_version: "expected-held-source".into(),
                video_index: 0,
                media_origin_us: 1_685_625,
                init_digest: sha2::Sha256::digest(&init.bytes).into(),
                fragment_digest: sha2::Sha256::digest(&opening.segment.bytes).into(),
                pictures: Vec::new(),
            })),
    );
    let mut writer = SessionDir::new(root.path().to_owned(), 0, 16, None);
    writer.split_inventory = Some(std::sync::Arc::clone(&split));
    assert_eq!(writer.validate_opening_init(&init), Ok(()));
    let mut changed = init.clone();
    changed.bytes.push(0);
    assert_eq!(
        writer.validate_opening_init(&changed),
        Err("native_cra_resume_init_changed")
    );
    let mut fragments = FragmentReader::new();
    fragments.push(&init.bytes);
    fragments.push(&opening.segment.bytes);
    assert!(matches!(
        fragments.next_unit().expect("parse fixture initialization"),
        Some(Unit::Init(_))
    ));
    let Some(Unit::Fragment(fragment)) = fragments.next_unit().expect("parse fixture media") else {
        panic!("fixture media fragment");
    };
    assert_eq!(
        writer.observe_first_fragment(&init, &fragment).await,
        Err("resume_clock_pipe_missing")
    );
    assert!(!split.allows_scalar());
    assert!(split.seal_for_activation().is_err());
    assert!(split
        .retire_reader_for_muxed_retry(RollingMuxedRetry::Fragmented)
        .await
        .is_err());
    assert!(std::fs::read_dir(root.path())
        .expect("read unpublished Resume directory")
        .next()
        .is_none());
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RollingMuxedRetry {
    Fragmented,
    TransportStream,
}

#[derive(Default)]
pub(crate) struct NativeSplitInventory {
    /// The ordinary copy's startup sizing: three times the title's average
    /// rate over the startup window. It is an admission estimate, not bytes
    /// the copy needs, so it is only the fallback before any media has landed
    /// and the cap on what the measured need may ask for.
    ordinary_startup_estimate: u64,
    /// Media seconds the ordinary copy writes before its first served
    /// snapshot: the startup runway plus one segment.
    startup_secs: f64,
    /// The session's scratch ceiling. Both copies of the staged window must
    /// fit under it, or the split could never be served beside the ordinary
    /// copy it mirrors.
    session_ceiling: u64,
    /// The source audio stream the copy carries, for the master's NAME,
    /// LANGUAGE and stable rendition id.
    audio_index: Option<i64>,
    split_audio: SplitAudioEncode,
    project_unprocessed: bool,
    prefer_hdr10_in_band: bool,
    init_ids: std::sync::OnceLock<NativeSplitInitIds>,
    #[cfg(target_os = "linux")]
    video_format: std::sync::OnceLock<std::sync::Arc<fmp4::video_splice::SpliceVideoFormat>>,
    writer_owns_layout: std::sync::atomic::AtomicBool,
    primary_video: std::sync::atomic::AtomicBool,
    retry_muxed: std::sync::OnceLock<RollingMuxedRetry>,
    expected_layout: Option<RollingHlsLayout>,
    sealed_layout: std::sync::OnceLock<RollingHlsLayout>,
    writer_cancellation: tokio_util::sync::CancellationToken,
    writer_completion: std::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    chosen: std::sync::OnceLock<bool>,
    /// Why the layout settled on the ordinary mux, set by the decision itself.
    declined: std::sync::OnceLock<&'static str>,
    reported_presentation: std::sync::atomic::AtomicBool,
    pub(crate) changed: tokio::sync::Notify,
    #[cfg(target_os = "linux")]
    fel_return: std::sync::Mutex<Option<PendingNativeFelReturn>>,
    #[cfg(target_os = "linux")]
    fel_tail_attempt: std::sync::Mutex<Option<u64>>,
    rendered_fel: std::sync::Mutex<std::collections::BTreeMap<u64, NativeSplitFelReport>>,
    hdr10_discontinuities: std::sync::Mutex<Hdr10Discontinuities>,
    #[cfg(target_os = "linux")]
    compare_prepared_head: bool,
    #[cfg(target_os = "linux")]
    resume_clock_required: bool,
    #[cfg(target_os = "linux")]
    native_cra_resume: Option<NativeCraResume>,
    #[cfg(target_os = "linux")]
    native_cra_refusal: std::sync::OnceLock<&'static str>,
    #[cfg(target_os = "linux")]
    pub(crate) source_clock: std::sync::OnceLock<RollingCopySourceClock>,
    #[cfg(target_os = "linux")]
    prepared_head: std::sync::Mutex<PreparedNativeFelHead>,
    #[cfg(target_os = "linux")]
    first_snapshot_grace: std::sync::OnceLock<std::time::Instant>,
    #[cfg(target_os = "linux")]
    published_head: std::sync::OnceLock<(u64, u64)>,
    segments: std::sync::Mutex<std::collections::BTreeMap<u64, NativeSplitEntry>>,
}

#[cfg(target_os = "linux")]
#[derive(Default)]
enum PreparedNativeFelHead {
    #[default]
    Declined,
    Pending,
    Ready(u64, Vec<PreparedNativeFelObject>),
}

#[cfg(target_os = "linux")]
pub(crate) struct PreparedNativeFelObject {
    pub(crate) object: String,
    pub(crate) bytes: i64,
    pub(crate) report: plurx_core::transcode::dv_processing::DvEffectiveProcessingReport,
}

struct NativeSplitFelReport {
    bytes: i64,
    attempt: u64,
    object: String,
    incarnation_id: String,
    delivered: bool,
    video_init: Option<String>,
    report: plurx_core::transcode::dv_processing::DvEffectiveProcessingReport,
}

#[derive(Clone, Copy)]
pub(crate) struct NativeSplitEntry {
    bytes: i64,
    pub(crate) audio_ticks: u64,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) first_source_frame: u64,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) samples: u64,
    #[cfg(target_os = "linux")]
    ordinary_video: Option<[u8; 32]>,
}

#[cfg(target_os = "linux")]
struct PendingNativeFelReturn {
    attempt: u64,
    successor: u64,
    control: crate::playback_control::RollingControlHandle,
}

#[cfg(target_os = "linux")]
pub(crate) struct NativeFelReturnStage<'a> {
    split: &'a NativeSplitInventory,
    attempt: u64,
    successor: u64,
}

#[cfg(target_os = "linux")]
pub(crate) struct NativeFelTail<'a> {
    split: &'a NativeSplitInventory,
    attempt: u64,
}

#[cfg(target_os = "linux")]
impl Drop for NativeFelTail<'_> {
    fn drop(&mut self) {
        let mut owner = self.split.fel_tail_attempt.lock().expect("split FEL tail");
        if *owner == Some(self.attempt) {
            *owner = None;
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for NativeFelReturnStage<'_> {
    fn drop(&mut self) {
        self.split
            .clear_fel_return(self.successor, Some(self.attempt));
    }
}

impl NativeSplitInventory {
    pub(crate) fn with_budget(ordinary_startup_estimate: u64, session_ceiling: u64) -> Self {
        Self {
            ordinary_startup_estimate,
            session_ceiling,
            ..Self::default()
        }
    }

    /// Name the source audio stream the copy carries.
    pub(crate) fn with_audio_index(mut self, audio_index: Option<i64>) -> Self {
        self.audio_index = audio_index;
        self
    }

    pub(crate) fn with_split_audio(mut self, audio: SplitAudioEncode) -> Self {
        self.split_audio = audio;
        self
    }

    /// The previously issued presentation this writer must reproduce.
    pub(crate) fn with_expected_layout(mut self, layout: Option<RollingHlsLayout>) -> Self {
        self.expected_layout = layout;
        self
    }

    pub(crate) fn sealed_layout(&self) -> Option<RollingHlsLayout> {
        self.sealed_layout.get().cloned()
    }

    pub(crate) fn seal_for_activation(&self) -> Result<Option<RollingHlsLayout>, String> {
        if self.retry_muxed.get() == Some(&RollingMuxedRetry::TransportStream) {
            if self.requires_split() {
                return Err("rolling writer could not reproduce its split Resume".into());
            }
            return Ok(None);
        }
        let layout = if let Some(ids) = self.active_ids() {
            RollingHlsLayout::SplitV1 {
                video: ids.video.clone(),
                audio: ids.audio.clone(),
                audio_index: self
                    .audio_index
                    .ok_or("rolling split did not bind its source audio")?,
            }
        } else if self.allows_scalar() {
            RollingHlsLayout::FragmentedMuxedV1
        } else {
            return Err("rolling writer has not selected a presentation".into());
        };
        if self
            .expected_layout
            .as_ref()
            .is_some_and(|expected| *expected != layout)
        {
            return Err("rolling owner could not reproduce the issued rendition".into());
        }
        let sealed = self.sealed_layout.get_or_init(|| layout.clone());
        if *sealed != layout {
            return Err("rolling writer changed an issued presentation".into());
        }
        Ok(Some(layout))
    }

    /// The source audio stream the copy carries.
    pub(crate) fn audio_index(&self) -> Option<i64> {
        self.audio_index
    }

    /// The media seconds the ordinary copy writes before its first served
    /// snapshot, against which its remaining need is measured.
    pub(crate) fn with_startup_secs(mut self, startup_secs: f64) -> Self {
        self.startup_secs = if startup_secs.is_finite() {
            startup_secs.max(0.0)
        } else {
            0.0
        };
        self
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn require_resume_clock(mut self) -> Self {
        self.resume_clock_required = true;
        self
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn with_native_cra_resume(mut self, resume: Option<NativeCraResume>) -> Self {
        self.native_cra_resume = resume;
        self
    }

    #[cfg(target_os = "linux")]
    fn refuse_native_cra(&self, reason: &'static str) -> bool {
        if self.native_cra_resume.is_none() {
            return false;
        }
        let _ = self.native_cra_refusal.set(reason);
        true
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn native_cra_refused(&self) -> bool {
        self.native_cra_refusal.get().is_some()
    }

    fn requires_split(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.native_cra_resume.is_some() {
            return true;
        }
        self.expected_layout
            .as_ref()
            .is_some_and(RollingHlsLayout::split)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn compare_prepared_head(mut self) -> Self {
        self.compare_prepared_head = true;
        self.prepared_head = std::sync::Mutex::new(PreparedNativeFelHead::Pending);
        self
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn committed_video_format(
        &self,
    ) -> Option<std::sync::Arc<fmp4::video_splice::SpliceVideoFormat>> {
        self.active_ids()?;
        self.video_format.get().cloned()
    }

    /// Verify the committed single-track object independently of open files
    /// for the ordinary mux or the other role.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) async fn open_splice_video(
        &self,
        dir: &std::path::Path,
        index: u64,
        format: &fmp4::video_splice::SpliceVideoFormat,
    ) -> Result<fmp4::Fragment, String> {
        self.open_splice_video_with_init(dir, index, format.init())
            .await
    }

    #[cfg(target_os = "linux")]
    pub(crate) async fn open_splice_video_with_init(
        &self,
        dir: &std::path::Path,
        index: u64,
        init: &Init,
    ) -> Result<fmp4::Fragment, String> {
        use sha2::Digest;
        let ids = self
            .active_ids()
            .ok_or("native split layout is not active")?;
        let digest = self
            .observed_video(index, ids)
            .ok_or("native split video has no committed digest")?;
        let path =
            dir.join(self.child_object("video", Some(&fmp4::segment_name(index)), "init.mp4"));
        let bytes = tokio::fs::read(path)
            .await
            .map_err(|error| error.to_string())?;
        if <[u8; 32]>::from(sha2::Sha256::digest(&bytes)) != digest {
            return Err("native split video differs from its committed digest".into());
        }
        let mut reader = FragmentReader::new();
        reader.push(&init.bytes);
        let Some(Unit::Init(_)) = reader.next_unit().map_err(|error| error.to_string())? else {
            return Err("native split format lacks its init".into());
        };
        reader.push(&bytes);
        match reader.next_unit().map_err(|error| error.to_string())? {
            Some(Unit::Fragment(fragment))
                if reader.buffered() == 0 && fragment.tracks.len() == 1 =>
            {
                Ok(fragment)
            }
            _ => Err("native split video is not one complete video fragment".into()),
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) async fn open_ordinary_hdr10_init(
        &self,
        dir: &std::path::Path,
        ordinary_name: &str,
    ) -> Result<Init, String> {
        use sha2::Digest;
        let ids = self.active_ids().ok_or("rolling split is not active")?;
        let object = self.child_object("video", None, ordinary_name);
        let bytes = tokio::fs::read(dir.join(object))
            .await
            .map_err(|error| error.to_string())?;
        if hex::encode(sha2::Sha256::digest(&bytes)) != ids.video {
            return Err("rolling HDR10 init differs from the published video identity".into());
        }
        let mut reader = FragmentReader::new();
        reader.push(&bytes);
        match reader.next_unit().map_err(|error| error.to_string())? {
            Some(Unit::Init(init)) if reader.buffered() == 0 => Ok(init),
            _ => Err("rolling HDR10 child has no complete initialization".into()),
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn observed_video(&self, index: u64, init: &NativeSplitInitIds) -> Option<[u8; 32]> {
        if self.init_ids.get()?.video != init.video {
            return None;
        }
        self.segments
            .lock()
            .expect("split inventory")
            .get(&index)?
            .ordinary_video
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn request_fel_return<'a>(
        &'a self,
        control: &crate::playback_control::RollingControlHandle,
        attempt: u64,
        successor: u64,
    ) -> Option<NativeFelReturnStage<'a>> {
        let mut pending = self.fel_return.lock().expect("split FEL return");
        let ids = self.active_ids()?;
        if control.current_producer_attempt() != attempt
            || pending
                .as_ref()
                .is_some_and(|request| request.attempt == attempt)
            || self.observed_video(successor, ids).is_some()
        {
            return None;
        }
        *pending = Some(PendingNativeFelReturn {
            attempt,
            successor,
            control: control.clone(),
        });
        control.request_flow();
        Some(NativeFelReturnStage {
            split: self,
            attempt,
            successor,
        })
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn unstaged_fel_return(&self, attempt: u64) -> Option<u64> {
        let pending = self.fel_return.lock().expect("split FEL return");
        let request = pending.as_ref()?;
        let ids = self.active_ids()?;
        (request.attempt == attempt && self.observed_video(request.successor, ids).is_none())
            .then_some(request.successor)
    }

    #[cfg(target_os = "linux")]
    fn clear_fel_return(&self, successor: u64, attempt: Option<u64>) {
        let mut pending = self.fel_return.lock().expect("split FEL return");
        if let Some(request) = pending.take_if(|request| {
            request.successor == successor
                && attempt.is_none_or(|attempt| request.attempt == attempt)
        }) {
            request.control.request_flow();
        }
    }

    fn record_split_segment(&self, index: u64, entry: NativeSplitEntry) {
        self.segments
            .lock()
            .expect("split inventory")
            .insert(index, entry);
        #[cfg(target_os = "linux")]
        if entry.ordinary_video.is_some() {
            self.clear_fel_return(index, None);
        }
        self.changed.notify_waiters();
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn defer_first_snapshot_for_prepared_head(&self, now: std::time::Instant) -> bool {
        if !matches!(
            *self.prepared_head.lock().expect("prepared FEL head"),
            PreparedNativeFelHead::Pending,
        ) {
            return false;
        }
        // Only a cache hit starts this grace, when ordinary media is already
        // ready. The normal deadline still owns the start and cannot be reset.
        let deadline = self
            .first_snapshot_grace
            .get_or_init(|| now + std::time::Duration::from_millis(600));
        now < *deadline
    }

    /// A warm start's prepared FEL head is still being staged.
    #[cfg(target_os = "linux")]
    pub(crate) fn prepared_head_pending(&self) -> bool {
        matches!(
            *self.prepared_head.lock().expect("prepared FEL head"),
            PreparedNativeFelHead::Pending,
        )
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn decline_prepared_head(&self) {
        *self.prepared_head.lock().expect("prepared FEL head") = PreparedNativeFelHead::Declined;
        self.changed.notify_waiters();
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn stage_prepared_head(
        &self,
        attempt: u64,
        objects: Vec<PreparedNativeFelObject>,
    ) -> Result<(), Vec<PreparedNativeFelObject>> {
        let mut state = self.prepared_head.lock().expect("prepared FEL head");
        if !matches!(*state, PreparedNativeFelHead::Pending) || objects.is_empty() {
            return Err(objects);
        }
        *state = PreparedNativeFelHead::Ready(attempt, objects);
        drop(state);
        self.changed.notify_waiters();
        Ok(())
    }

    /// Called once under the first publication lock after actor acceptance.
    #[cfg(target_os = "linux")]
    pub(crate) fn publish_prepared_head(
        &self,
        attempt: u64,
        first: i64,
        last: i64,
        incarnation: Option<&str>,
    ) -> Vec<PreparedNativeFelObject> {
        let prepared = std::mem::take(&mut *self.prepared_head.lock().expect("prepared FEL head"));
        let PreparedNativeFelHead::Ready(staged_attempt, staged) = prepared else {
            return Vec::new();
        };
        let Some(incarnation) = incarnation.filter(|_| {
            staged_attempt == attempt
                && first == 0
                && usize::try_from(last).is_ok_and(|last| last < staged.len())
        }) else {
            return staged;
        };
        let mut entries = self.rendered_fel.lock().expect("split FEL inventory");
        let last = staged.len() as u64 - 1;
        if !entries.is_empty() || self.published_head.set((attempt, last)).is_err() {
            return staged;
        }
        entries.extend(staged.into_iter().enumerate().map(|(index, entry)| {
            (
                index as u64,
                NativeSplitFelReport {
                    bytes: entry.bytes,
                    attempt,
                    object: entry.object,
                    incarnation_id: incarnation.to_owned(),
                    delivered: false,
                    video_init: None,
                    report: entry.report,
                },
            )
        }));
        Vec::new()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn prepared_head_frontier(&self, attempt: u64) -> Option<u64> {
        self.published_head
            .get()
            .filter(|(owner, _)| *owner == attempt)
            .map(|(_, last)| *last)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn seed_for_http_test(&self, count: u64) -> NativeSplitInitIds {
        let ids = NativeSplitInitIds {
            video: "a".repeat(64),
            audio: "b".repeat(64),
            audio_codec: "mp4a.40.2",
            audio_channels: 2,
            video_facts: None,
        };
        self.init_ids
            .set(ids.clone())
            .expect("test split initialization");
        self.segments
            .lock()
            .expect("test split inventory")
            .extend((0..count).map(|index| {
                (
                    index,
                    NativeSplitEntry {
                        bytes: 1,
                        audio_ticks: 192_000,
                        first_source_frame: 0,
                        samples: 0,
                        #[cfg(target_os = "linux")]
                        ordinary_video: None,
                    },
                )
            }));
        ids
    }

    pub(crate) fn choose(&self, range: Option<(u64, u64)>) -> Option<NativeSplitInitIds> {
        let enabled = self.chosen.get_or_init(|| {
            let reason = if self.init_ids.get().is_none() {
                "split_init_unavailable"
            } else if let Some((first, last)) = range {
                if self.window(first, last).is_some() {
                    return true;
                }
                "served_range_not_staged"
            } else {
                "no_served_range"
            };
            let _ = self.declined.set(reason);
            false
        });
        if *enabled {
            self.init_ids.get().cloned()
        } else {
            None
        }
    }

    /// Settle the layout where the writer cannot wait for the master: keep a
    /// split the master already chose, otherwise decline it for `reason`. The
    /// first decision is final either way. Returns whether this call declined.
    fn settle(&self, reason: &'static str) -> (Option<NativeSplitInitIds>, bool) {
        let mut decided_here = false;
        let enabled = *self.chosen.get_or_init(|| {
            decided_here = true;
            let _ = self.declined.set(reason);
            false
        });
        let ids = enabled.then(|| self.init_ids.get().cloned()).flatten();
        (ids, decided_here)
    }

    /// The writer is abandoning the split before the master chose a layout:
    /// record why, once, so the layout line and this log name the cause. The
    /// layout itself stays undecided, so a resumed split keeps owning its FEL
    /// processing until the master chooses, exactly as before.
    #[cfg(target_os = "linux")]
    pub(crate) fn decline_unselected(&self, reason: &'static str, session: Option<&str>) {
        if self.chosen.get() == Some(&true) {
            return;
        }
        if self.declined.set(reason).is_ok() {
            tracing::info!(
                target: "plurxd::copyseg",
                session = ?session,
                reason,
                "native split layout declined before selection"
            );
        }
    }

    /// The reason the ordinary mux was selected, once that is decided.
    pub(crate) fn decline_reason(&self) -> Option<&'static str> {
        self.declined.get().copied()
    }

    /// Whether this session's FEL upgrade belongs to the native splice rather
    /// than to a prepared successor. A prepared or resumed native start owns
    /// it while the master has not yet chosen a layout, so no successor starts
    /// beside a splice that may still be selected. Once the master settles on
    /// the ordinary mux the splice can never run, and the successor is the
    /// session's only route to FEL: keeping ownership then would decline every
    /// upgrade and strand the viewer without FEL.
    pub(crate) fn owns_fel_processing(&self) -> bool {
        if self.project_unprocessed {
            return false;
        }
        #[cfg(target_os = "linux")]
        if self.chosen.get().is_none() && (self.compare_prepared_head || self.resume_clock_required)
        {
            return true;
        }
        self.active_ids().is_some()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn owns_hdr10_picture_upgrade(&self) -> bool {
        use plurx_core::transcode::split_master::VideoRange;
        self.project_unprocessed
            && self.active_ids().is_some_and(|ids| {
                ids.video_facts.as_ref().is_some_and(|video| {
                    video.range == VideoRange::Pq
                        && (video.codec.starts_with("hvc1.")
                            || self
                                .committed_video_format()
                                .is_some_and(|format| format.is_clear_hdr10()))
                })
            })
    }

    pub(crate) fn writer_owns_layout(&self) -> bool {
        self.writer_owns_layout
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn with_writer_layout(self) -> Self {
        self.writer_owns_layout
            .store(true, std::sync::atomic::Ordering::Release);
        self
    }

    pub(crate) fn with_hdr10_in_band(mut self, requested: bool) -> Self {
        self.prefer_hdr10_in_band = requested;
        self
    }

    pub(crate) fn with_unprocessed_projection(mut self) -> Self {
        self.project_unprocessed = true;
        self.with_writer_layout()
    }

    pub(crate) fn allows_scalar(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.native_cra_resume.is_some() {
            return false;
        }
        !self.writer_owns_layout()
            || self.retry_muxed.get().is_some()
            || self.chosen.get() == Some(&false)
    }

    pub(crate) fn register_reader(
        &self,
    ) -> (
        tokio_util::sync::CancellationToken,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (complete, completion) = tokio::sync::oneshot::channel();
        *self
            .writer_completion
            .lock()
            .expect("rolling reader completion") = Some(completion);
        (self.writer_cancellation.clone(), complete)
    }

    pub(crate) async fn retire_reader_for_muxed_retry(
        &self,
        output: RollingMuxedRetry,
    ) -> Result<(), String> {
        if self.sealed_layout.get().is_some()
            || self.expected_layout.is_some()
            || self.requires_split()
        {
            return Err("a producer retry cannot replace an issued rolling generation".into());
        }
        self.writer_cancellation.cancel();
        let completion = self
            .writer_completion
            .lock()
            .expect("rolling reader completion")
            .take();
        if let Some(completion) = completion {
            tokio::time::timeout(std::time::Duration::from_secs(15), completion)
                .await
                .map_err(|_| "the superseded rolling reader did not release scratch".to_owned())?
                .ok();
        }
        let _ = self.retry_muxed.set(output);
        Ok(())
    }

    pub(crate) fn primary_video(&self) -> bool {
        self.active_ids().is_some()
            && self
                .primary_video
                .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn child_object(
        &self,
        role: &str,
        media_name: Option<&str>,
        init_name: &str,
    ) -> String {
        if role == "video" && self.primary_video() {
            return media_name.unwrap_or(init_name).to_owned();
        }
        match media_name {
            Some(name) => format!("split-{role}-{name}"),
            None => format!("split-{role}.mp4"),
        }
    }

    pub(crate) fn active_ids(&self) -> Option<&NativeSplitInitIds> {
        if self.chosen.get() == Some(&true) && self.retry_muxed.get().is_none() {
            self.init_ids.get()
        } else {
            None
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn candidates(&self, after: u64) -> Vec<(u64, NativeSplitEntry)> {
        self.segments
            .lock()
            .expect("split inventory")
            .range((std::ops::Bound::Excluded(after), std::ops::Bound::Unbounded))
            .map(|(index, entry)| (*index, *entry))
            .collect()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn arm_fel_tail(&self, attempt: u64) -> Option<NativeFelTail<'_>> {
        let mut owner = self.fel_tail_attempt.lock().expect("split FEL tail");
        if *owner == Some(attempt) {
            return None;
        }
        *owner = Some(attempt);
        Some(NativeFelTail {
            split: self,
            attempt,
        })
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn owns_fel_tail(&self, attempt: u64) -> bool {
        *self.fel_tail_attempt.lock().expect("split FEL tail") == Some(attempt)
    }

    /// Leave at most the last two unsealed cuts to the incumbent. Every cut
    /// up to this frontier already has an exact-attempt enhanced object.
    #[cfg(target_os = "linux")]
    pub(crate) fn fel_tail_frontier(&self, attempt: u64, served: i64, last: i64) -> Option<i64> {
        if !self.owns_fel_tail(attempt) {
            return None;
        }
        let served = u64::try_from(served).ok()?;
        let last = u64::try_from(last).ok()?;
        if served >= last {
            return None;
        }
        let enhanced = self.rendered_fel.lock().expect("split FEL inventory");
        let mut next = served;
        for (&index, entry) in enhanced.range(served..=last) {
            if index != next
                || entry.attempt != attempt
                || !entry.report.profile81_reconstructed()
                || !entry.report.fel_contributed()
            {
                break;
            }
            next = index + 1;
        }
        let frontier = next.checked_sub(1)?;
        (frontier >= served && (1..=2).contains(&(last - frontier)))
            .then(|| i64::try_from(frontier).expect("frontier within playlist index"))
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn commit_fel(
        &self,
        index: u64,
        attempt: u64,
        incarnation_id: String,
        prepared: PreparedNativeFelObject,
        video_init: Option<String>,
    ) -> bool {
        let mut entries = self.rendered_fel.lock().expect("split FEL inventory");
        let std::collections::btree_map::Entry::Vacant(entry) = entries.entry(index) else {
            return false;
        };
        let hdr10 = video_init.is_some();
        entry.insert(NativeSplitFelReport {
            bytes: prepared.bytes,
            attempt,
            object: prepared.object,
            incarnation_id,
            delivered: false,
            video_init,
            report: prepared.report,
        });
        if hdr10 {
            let id = |sequence| {
                entries
                    .get(&sequence)
                    .filter(|entry| entry.attempt == attempt)
                    .and_then(|entry| entry.video_init.as_deref())
            };
            let mut discontinuities = self
                .hdr10_discontinuities
                .lock()
                .expect("HDR10 video discontinuities");
            discontinuities.set(index, index.checked_sub(1).and_then(id) != id(index));
            if let Some(next) = index.checked_add(1) {
                discontinuities.set(next, id(index) != id(next));
            }
        }
        true
    }

    pub(crate) fn hdr10_discontinuities(
        &self,
        first: u64,
        last: u64,
    ) -> Option<(u64, std::collections::BTreeSet<u64>)> {
        self.hdr10_discontinuities
            .lock()
            .expect("HDR10 video discontinuities")
            .window(first, last)
    }

    pub(crate) fn advance_hdr10_discontinuities(&self, first: u64) {
        self.hdr10_discontinuities
            .lock()
            .expect("HDR10 video discontinuities")
            .advance(first);
    }

    pub(crate) fn fel_object(&self, index: u64, attempt: u64) -> Option<String> {
        let entries = self.rendered_fel.lock().expect("split FEL inventory");
        let entry = entries.get(&index)?;
        (entry.attempt == attempt).then(|| entry.object.clone())
    }

    pub(crate) fn fel_video_init(&self, index: u64, attempt: u64) -> Option<String> {
        let entries = self.rendered_fel.lock().expect("split FEL inventory");
        let entry = entries
            .get(&index)
            .filter(|entry| entry.attempt == attempt)?;
        entry.video_init.clone()
    }

    pub(crate) fn owns_fel_video_init(&self, init: &str, attempt: u64) -> bool {
        self.rendered_fel
            .lock()
            .expect("split FEL inventory")
            .values()
            .any(|entry| entry.attempt == attempt && entry.video_init.as_deref() == Some(init))
    }

    pub(crate) fn mark_fel_delivered(&self, index: u64, attempt: u64) {
        let mut entries = self.rendered_fel.lock().expect("split FEL inventory");
        if let Some(entry) = entries
            .get_mut(&index)
            .filter(|entry| entry.attempt == attempt)
        {
            entry.delivered = true;
        }
    }

    pub(crate) fn first_fel_presentation(&self) -> bool {
        !self
            .reported_presentation
            .swap(true, std::sync::atomic::Ordering::AcqRel)
    }

    pub(crate) fn fel_at(
        &self,
        index: u64,
        attempt: u64,
        incarnation: &str,
    ) -> Option<plurx_core::transcode::dv_processing::DvEffectiveProcessingReport> {
        let entries = self.rendered_fel.lock().expect("split FEL inventory");
        let entry = entries.get(&index)?;
        (entry.delivered && entry.attempt == attempt && entry.incarnation_id == incarnation)
            .then(|| entry.report.clone())
    }

    pub(crate) fn bytes(&self) -> i64 {
        let segments = self.segments.lock().expect("split inventory");
        let fel = self.rendered_fel.lock().expect("split FEL inventory");
        segments
            .values()
            .map(|entry| entry.bytes)
            .chain(fel.values().map(|entry| entry.bytes))
            .fold(0i64, i64::saturating_add)
    }

    pub(crate) fn remove(&self, index: u64) {
        self.segments
            .lock()
            .expect("split inventory")
            .remove(&index);
        self.rendered_fel
            .lock()
            .expect("split FEL inventory")
            .remove(&index);
    }

    pub(crate) fn window(&self, first: u64, last: u64) -> Option<Vec<NativeSplitEntry>> {
        let entries = self.segments.lock().expect("split inventory");
        (first..=last)
            .map(|index| entries.get(&index).copied())
            .collect()
    }
}

/// The original opening bytes stay private until the writer can choose a
/// presentation. Normal rolling starts decide on their first segment.
fn publish_as_io(error: PublishError) -> std::io::Error {
    match error {
        PublishError::Io(error) => error,
        PublishError::Contract(reason) => std::io::Error::other(reason),
    }
}

/// Split assets are private until the rolling response owner selects the
/// layout. Each segment is added only after its two immutable objects land.
struct PendingNativeSplit {
    muxed_init: Init,
    input: Vec<Published>,
    input_bytes: usize,
}

const MAX_NATIVE_SPLIT_OPENING_BYTES: usize = 128 * 1024 * 1024;

struct SessionDir {
    dir: PathBuf,
    first_media_sequence: u64,
    init_name: String,
    split_inventory: Option<std::sync::Arc<NativeSplitInventory>>,
    split_author: Option<RollingSplitAuthor>,
    #[cfg(target_os = "linux")]
    picture_clock: Option<CopyPicturePipe>,
    /// The HDR10+ this copy or re-encode writes into each fragment before it
    /// is segmented (E-3EDECE2CA6).
    hdr10plus: Option<crate::hdr10plus_rolling::RollingHdr10Plus>,
    split_first_index: Option<u64>,
    pending_native_split: Option<PendingNativeSplit>,
    exclusive_native_split: bool,
    split_staged_bytes: u64,
    /// Bytes of the ordinary copy's init and media this writer has landed.
    /// Playlists are rewritten in place and failed writes land nothing, so
    /// neither counts; both err toward a larger reserve.
    ordinary_bytes: std::sync::atomic::AtomicU64,
    /// The largest ordinary media object landed so far.
    largest_ordinary: std::sync::atomic::AtomicU64,
    /// Media seconds of the ordinary segments this writer has landed,
    /// counted as each lands, so they cover the same media as
    /// `ordinary_bytes` when the split pair after it is weighed.
    ordinary_secs: f64,
    /// A split the master declined has had its staged objects removed.
    split_discarded: bool,
    /// The `#EXTINF`/URI pairs, without the immutable header.
    entries: String,
    /// Media written so far, summed from every published segment's real
    /// duration — what the publish gate measures.
    published_secs: f64,
    /// See `fmp4::picture_lead_line`.
    picture_lead_ms: u32,
    /// Withhold `index.m3u8` until this many seconds of media exist.
    gate_secs: u32,
    /// Fixed before the first response and enforced on every segment.
    target_duration: u32,
    /// The playlist is on disk — the moment a player could be holding this
    /// timeline, and so the moment the legacy fallback stops being safe.
    started: bool,
    optional_write: bool,
    /// Diagnostic identity and monotonic writer origin; no publication authority.
    diagnostic_session: Option<String>,
    writer_started_at: std::time::Instant,
    /// Authorizes every byte this writer creates, when the session was
    /// admitted with a growing reservation. `None` keeps the historical
    /// behaviour for a session that reserved its whole ceiling up front.
    grants: Option<WriteGrants>,
    measurement:
        Option<std::sync::Arc<std::sync::Mutex<crate::rolling_output::RollingOutputMeasurement>>>,
    retained: Option<std::sync::Arc<crate::vodserve::retained::RollingCollection>>,
}

#[cfg(target_os = "linux")]
pub(crate) async fn write_native_split_fel(
    directory: PathBuf,
    grants: WriteGrants,
    object: &str,
    bytes: &[u8],
) -> Result<(), String> {
    let mut writer = SessionDir::new(directory, 0, 1, Some(grants));
    // This optional writer must never wait for growth capacity while it
    // holds an unpublished render target. The incumbent keeps its grant.
    writer.optional_write = true;
    writer
        .publish_file(object, bytes)
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

impl SessionDir {
    /// Did this session's lifecycle end under the writer?
    ///
    /// Teardown removes the directory, but retirement fences the scratch
    /// allocation first, and a writer parked on a grant is woken by that
    /// fence while the directory still exists. A viewer's DELETE lands
    /// exactly there, so the fence is the same session ending — cancellation,
    /// not a write fault — and a missing file in a live, unfenced directory
    /// still is one. An allocation the ledger no longer holds is not a
    /// retirement: only the directory itself going says the session ended.
    async fn torn_down(&self) -> bool {
        self.grants.as_ref().is_some_and(WriteGrants::retired)
            || session_directory_gone(&self.dir).await
    }

    fn new(
        dir: PathBuf,
        gate_secs: u32,
        target_duration: u32,
        grants: Option<WriteGrants>,
    ) -> SessionDir {
        SessionDir {
            dir,
            first_media_sequence: 0,
            init_name: "init.mp4".to_owned(),
            split_inventory: None,
            split_author: None,
            #[cfg(target_os = "linux")]
            picture_clock: None,
            hdr10plus: None,
            split_first_index: None,
            pending_native_split: None,
            exclusive_native_split: false,
            split_staged_bytes: 0,
            ordinary_bytes: std::sync::atomic::AtomicU64::new(0),
            largest_ordinary: std::sync::atomic::AtomicU64::new(0),
            ordinary_secs: 0.0,
            split_discarded: false,
            entries: String::new(),
            published_secs: 0.0,
            picture_lead_ms: 0,
            gate_secs,
            target_duration: target_duration.max(1),
            started: false,
            optional_write: false,
            diagnostic_session: None,
            writer_started_at: std::time::Instant::now(),
            grants,
            measurement: None,
            retained: None,
        }
    }

    fn playlist(&self, end: bool) -> String {
        let mut out = if self.first_media_sequence == 0 && self.init_name == "init.mp4" {
            fmp4::playlist_header(self.target_duration)
        } else {
            format!(
                "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:{}\n#EXT-X-PLAYLIST-TYPE:EVENT\n#EXT-X-MAP:URI=\"{}\"\n",
                self.target_duration, self.first_media_sequence, self.init_name,
            )
        };
        out.push_str(&fmp4::picture_lead_line(self.picture_lead_ms));
        out.push_str(&self.entries);
        if end {
            out.push_str("#EXT-X-ENDLIST\n");
        }
        out
    }

    /// tmp + rename, the semantics the whole daemon assumes: a segment or a
    /// playlist is either absent or complete, never partial.
    ///
    /// Every byte this session materializes passes through here — the init
    /// object, each media segment, and each playlist rewrite — so this is the
    /// exact boundary at which a grant can precede a write rather than
    /// discover one. The temporary file and the final name overlap during the
    /// rename, and a playlist rewrite overlaps its predecessor, so the grant
    /// asks for the slice twice over rather than pretending the rename is
    /// free.
    ///
    /// A media object is digested exactly once, on the blocking pool beside
    /// its write (the owned copy `tokio::fs::write` would make anyway), and
    /// the one committed object is shared by output measurement and the
    /// retained collector. A segment can be 64 MiB: hashing it on an async
    /// worker, twice, stalled every body that worker was pumping.
    async fn publish_file(
        &self,
        name: &str,
        bytes: &[u8],
    ) -> std::io::Result<Option<crate::rolling_output::CommittedObject>> {
        let mut playback_write =
            crate::playback_cache::reserve(&self.dir, bytes.len().saturating_mul(2) as u64).await?;
        let authorized = self
            .authorize_write(name, bytes.len().saturating_mul(2))
            .await?;
        let tmp = self.dir.join(format!("{name}.tmp"));
        let measured = name != "index.m3u8"
            && !name.starts_with("split-")
            && (self.measurement.is_some() || self.retained.is_some());
        let written = async {
            let owned = bytes.to_vec();
            let target = tmp.clone();
            let landed_bytes = bytes.len();
            let (digest, held_reservation) =
                blocking_reserved_write(playback_write.take(), move || {
                    use sha2::Digest;
                    let written = std::fs::write(&target, &owned).map(|()| {
                        measured.then(|| -> [u8; 32] { sha2::Sha256::digest(&owned).into() })
                    });
                    // This worker survives cancellation of the awaiting producer.
                    // It must retain and settle both allocation authorities itself.
                    if let Some(authorized) = authorized {
                        authorized.landed(i64::try_from(landed_bytes).unwrap_or(i64::MAX));
                    }
                    written
                })
                .await?;
            playback_write = held_reservation;
            let digest = digest?;
            tokio::fs::rename(&tmp, self.dir.join(name)).await?;
            if !name.starts_with("split-") && name != "index.m3u8" {
                self.ordinary_bytes
                    .fetch_add(landed_bytes as u64, std::sync::atomic::Ordering::Relaxed);
                self.largest_ordinary
                    .fetch_max(landed_bytes as u64, std::sync::atomic::Ordering::Relaxed);
            }
            Ok::<_, std::io::Error>(digest.map(|digest| crate::rolling_output::CommittedObject {
                bytes: bytes.len() as u64,
                digest,
            }))
        }
        .await;
        // The reservation is held until the rename settles and is then
        // converted into bytes the ledger knows about, so the window between
        // the write and the next directory walk is charged rather than free.
        // A failed write returns the reservation and charges the temporary
        // file's own length, which cleanup owns.
        if let Some(write) = playback_write {
            // Failed writes may have left a temporary member; conservatively
            // retain its charge until the next physical inventory.
            write.commit(bytes.len() as u64);
        }
        if let Ok(Some(object)) = &written {
            if let Some(collector) = self
                .retained
                .as_ref()
                .filter(|_| !self.exclusive_native_split)
            {
                collector.capture(self.dir.join(name), name, object.clone());
            }
        }
        written
    }

    /// Count one landed ordinary media segment's seconds, beside the bytes
    /// `publish_file` already counted for it.
    fn land_ordinary_media(&mut self, seconds: f64) {
        if seconds.is_finite() && seconds > 0.0 {
            self.ordinary_secs += seconds;
        }
    }

    /// The ordinary copy's measured rate, in bytes per media second, once a
    /// segment has landed.
    fn ordinary_rate(&self) -> Option<f64> {
        (self.ordinary_secs > 0.0).then(|| {
            self.ordinary_bytes
                .load(std::sync::atomic::Ordering::Relaxed) as f64
                / self.ordinary_secs
        })
    }

    /// The bytes the ordinary copy still has to land to reach its first
    /// served snapshot, measured from what it has landed on this title at
    /// this position.
    ///
    /// - Before any segment lands, the startup estimate.
    /// - Otherwise the measured rate over the remaining startup seconds,
    ///   doubled for a peak the opening has not shown, and never less than
    ///   the next write: an ordinary write is authorized at twice its size
    ///   until its rename settles, and the next segment is assumed as large
    ///   as the largest so far.
    /// - Otherwise never more than the estimate.
    fn ordinary_need(&self, inventory: &NativeSplitInventory) -> u64 {
        let estimate = inventory.ordinary_startup_estimate;
        let Some(rate) = self.ordinary_rate() else {
            return estimate;
        };
        let remaining = (inventory.startup_secs - self.ordinary_secs).max(0.0);
        let measured = (rate * remaining * ORDINARY_NEED_MARGIN).min(u64::MAX as f64) as u64;
        let next = self
            .largest_ordinary
            .load(std::sync::atomic::Ordering::Relaxed)
            .saturating_mul(2);
        // The next write's authorization is what a refusal before the gate
        // would fail the start over, so it wins over the estimate's cap.
        measured.min(estimate).max(next)
    }

    /// A warm start's prepared FEL head is staged whole beside both copies,
    /// and none of it has landed: a full startup window at the measured rate.
    #[cfg(target_os = "linux")]
    fn head_need(&self, inventory: &NativeSplitInventory) -> u64 {
        let estimate = inventory.ordinary_startup_estimate;
        let Some(rate) = self.ordinary_rate() else {
            return estimate;
        };
        let window = (rate * inventory.startup_secs * ORDINARY_NEED_MARGIN).min(u64::MAX as f64);
        (window as u64).min(estimate)
    }

    /// What an optional split write must leave of the allocation's grant
    /// unused: the ordinary copy's measured need, and while a warm start's
    /// prepared FEL head is still being staged, that head's own window.
    fn ordinary_reserve(&self) -> u64 {
        let Some(inventory) = self.split_inventory.as_ref() else {
            return 0;
        };
        #[allow(unused_mut)]
        let mut reserve = self.ordinary_need(inventory);
        #[cfg(target_os = "linux")]
        if inventory.prepared_head_pending() {
            reserve = reserve.saturating_add(self.head_need(inventory));
        }
        reserve
    }

    /// Whether an undecided split holds scratch an ordinary write may need.
    fn undecided_split_holds_scratch(&self) -> bool {
        !self.optional_write
            && self.split_staged_bytes > 0
            && self
                .split_inventory
                .as_ref()
                .is_some_and(|inventory| inventory.chosen.get().is_none())
    }

    /// Wait until the budget authorizes this write, the session goes away, or
    /// the bounded wait expires.
    async fn authorize_write(
        &self,
        name: &str,
        bytes: usize,
    ) -> std::io::Result<Option<crate::scratch_ledger::ScratchWrite>> {
        let Some(grants) = self.grants.as_ref() else {
            return Ok(None);
        };
        if self.optional_write {
            // An undecided split never waits and never spends what the
            // ordinary copy still needs to reach its startup: it is paid for
            // by growth on top of that remainder, or it does not write.
            if let Some(authorized) = grants.authorize_keeping(
                bytes,
                if self.exclusive_native_split {
                    0
                } else {
                    self.ordinary_reserve()
                },
            ) {
                return Ok(Some(authorized));
            }
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "native FEL write has no capacity",
            ));
        }
        if let Some(authorized) = grants.authorize(bytes) {
            return Ok(Some(authorized));
        }
        // The optional copy yields before the required one waits: the caller
        // declines the undecided split, removes what it staged, and retries.
        if self.undecided_split_holds_scratch() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                SPLIT_YIELDS,
            ));
        }
        // Only a session that has never published can wait forever for
        // nothing, so only that one gets a deadline. Measured in polls, so
        // the bound is the same on a paused test clock as on a real one.
        // While it waits the allocation is starved, which the flow
        // controller turns into a hold: ffmpeg is blocked on the pipe
        // meanwhile, and its progress deadline must not read that as a stall.
        let _starved = grants.starve();
        let mut waited = std::time::Duration::ZERO;
        loop {
            if !self.started && waited >= GRANT_WAIT_BUDGET {
                // Prefixed with the daemon's existing insufficient-capacity
                // marker, the one `publication_cycle` keys on, so this reads
                // as what it is rather than as a producer fault. The typed
                // classification a copy reader can carry is still
                // `ReaderFailed` — recorded as a limitation rather than
                // papered over.
                return Err(std::io::Error::other(format!(
                    "rolling_insufficient_capacity: {name} needs {bytes} bytes before this \
                     session can publish anything, and the global budget did not free any in {}s",
                    GRANT_WAIT_BUDGET.as_secs()
                )));
            }
            tokio::time::sleep(GRANT_WAIT_POLL).await;
            waited += GRANT_WAIT_POLL;
            // Retirement fenced this allocation while we waited. No grant can
            // ever be issued now, and holding the writer registered would
            // keep the whole conservative producer charge alive for the rest
            // of the wait -- exactly the capacity the fence exists to return.
            if grants.fenced() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "the copy session was retired while waiting for scratch capacity",
                ));
            }
            // Teardown removed the directory under us: this is the session
            // ending, and the caller already treats that as cancellation.
            if session_directory_gone(&self.dir).await {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "the copy session directory was removed while waiting for scratch capacity",
                ));
            }
            if let Some(authorized) = grants.authorize(bytes) {
                tracing::debug!(
                    object = name,
                    bytes,
                    waited_ms = waited.as_millis(),
                    "copy writer resumed after the scratch budget authorized its next object"
                );
                return Ok(Some(authorized));
            }
        }
    }

    async fn publish_split_files(&mut self, files: &[(String, &[u8])]) -> std::io::Result<bool> {
        let inventory = self
            .split_inventory
            .as_ref()
            .expect("split writer has inventory");
        let mut active = inventory.active_ids().is_some();
        if inventory.chosen.get() == Some(&false) {
            return Ok(false);
        }
        let (payload, largest) = files
            .iter()
            .fold((0u64, 0u64), |(total, largest), (_, bytes)| {
                let size = bytes.len() as u64;
                (total.saturating_add(size), largest.max(size))
            });
        // The ordinary copy's startup is protected at the ledger, where each
        // optional write must leave its measured need unused
        // (`ordinary_reserve`). What is checked here is whether both copies of
        // the window, and what the ordinary copy still has to land, fit under
        // the session's ceiling: a split staged beyond it could never be served
        // beside the ordinary copy it mirrors. `largest` is the write in
        // flight, charged twice until its rename settles.
        let (landed, need) = if self.exclusive_native_split {
            (0, 0)
        } else {
            (
                self.ordinary_bytes
                    .load(std::sync::atomic::Ordering::Relaxed),
                self.ordinary_need(inventory),
            )
        };
        if !active
            && self
                .split_staged_bytes
                .saturating_add(payload)
                .saturating_add(largest)
                .saturating_add(landed)
                .saturating_add(need)
                > inventory.session_ceiling
        {
            let (ids, declined_here) = inventory.settle("startup_budget_exceeded");
            active = ids.is_some();
            if !active {
                if declined_here {
                    tracing::info!(
                        target: "plurxd::copyseg",
                        staged_bytes = self.split_staged_bytes,
                        payload_bytes = payload,
                        largest_bytes = largest,
                        ordinary_bytes = landed,
                        ordinary_need_bytes = need,
                        session_ceiling = inventory.session_ceiling,
                        "native split opening would exceed the session's scratch ceiling"
                    );
                }
                return Ok(false);
            }
        }
        self.optional_write = !active;
        for (name, bytes) in files {
            let mut result = self.publish_file(name, bytes).await;
            if self.optional_write
                && result
                    .as_ref()
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::WouldBlock)
                && inventory.settle("optional_write_blocked").0.is_some()
            {
                // The master selected the split while this write was
                // optional. No bytes landed, so this member now waits for
                // the same required grant as the rest of the published layout.
                self.optional_write = false;
                result = self.publish_file(name, bytes).await;
            }
            if let Err(error) = result {
                self.optional_write = false;
                let (ids, declined_here) = inventory.settle("split_stage_failed");
                if active || ids.is_some() {
                    return Err(error);
                }
                if declined_here || inventory.decline_reason() == Some("optional_write_blocked") {
                    tracing::info!(
                        target: "plurxd::copyseg",
                        %error,
                        reason = inventory.decline_reason(),
                        "native split layout declined before selection: it could not stage its first media"
                    );
                }
                return Ok(false);
            }
        }
        self.optional_write = false;
        self.split_staged_bytes = self.split_staged_bytes.saturating_add(payload);
        Ok(true)
    }

    async fn write_init(&mut self, init: &Init) -> std::io::Result<()> {
        if let Some(inventory) = self.split_inventory.as_ref().map(std::sync::Arc::clone) {
            if matches!(
                inventory.expected_layout,
                Some(RollingHlsLayout::FragmentedMuxedV1)
            ) {
                inventory.settle("issued_fragmented_mux");
                return self.write_muxed_init(init).await;
            }
            inventory
                .writer_owns_layout
                .store(true, std::sync::atomic::Ordering::Release);
            let in_band = inventory.project_unprocessed
                && (inventory.prefer_hdr10_in_band || inventory.requires_split());
            // Reconstruct the in-band format on a takeover only when its
            // video init exactly matches the previously issued identity.
            let in_band_author = in_band
                .then(|| {
                    RollingSplitAuthor::new_unprocessed(init.clone(), inventory.split_audio, true)
                        .and_then(|author| Ok((author.init_ids()?, author)))
                        .ok()
                        .filter(|(ids, _)| match &inventory.expected_layout {
                            Some(RollingHlsLayout::SplitV1 { video, .. }) => video == &ids.video,
                            _ => true,
                        })
                })
                .flatten();
            let author = in_band_author.map_or_else(
                || {
                    RollingSplitAuthor::new_for_issued(
                        init.clone(),
                        inventory.project_unprocessed,
                        inventory.split_audio,
                        match &inventory.expected_layout {
                            Some(RollingHlsLayout::SplitV1 { video, .. }) => Some(video.as_str()),
                            _ => None,
                        },
                    )
                },
                Ok,
            );
            match author {
                Ok((ids, author)) => {
                    if let Some(RollingHlsLayout::SplitV1 {
                        video,
                        audio,
                        audio_index,
                    }) = &inventory.expected_layout
                    {
                        if video != &ids.video
                            || audio != &ids.audio
                            || Some(*audio_index) != inventory.audio_index
                        {
                            return Err(std::io::Error::other(
                                "rolling initialization differs from the issued rendition",
                            ));
                        }
                    }
                    self.exclusive_native_split = true;
                    self.pending_native_split = Some(PendingNativeSplit {
                        muxed_init: init.clone(),
                        input: Vec::new(),
                        input_bytes: 0,
                    });
                    let (video, audio, _) = author.inits();
                    let items = [
                        ("split-audio.mp4".to_owned(), audio.bytes.as_slice()),
                        (self.init_name.clone(), video.bytes.as_slice()),
                    ];
                    if self.publish_split_files(&items).await? {
                        if inventory.init_ids.set(ids.clone()).is_err()
                            && inventory.init_ids.get() != Some(&ids)
                        {
                            return Err(std::io::Error::other(
                                "split copy changed its initialization",
                            ));
                        }
                        #[cfg(target_os = "linux")]
                        if let Some(format) = author.video_format() {
                            let _ = inventory.video_format.set(std::sync::Arc::clone(format));
                        }
                        self.split_author = Some(author);
                        return Ok(());
                    }
                    self.fallback_native_split().await.map_err(publish_as_io)?;
                    return Ok(());
                }
                Err(error) => {
                    #[cfg(target_os = "linux")]
                    inventory.refuse_native_cra("native_cra_resume_init_unsplittable");
                    if inventory.requires_split() {
                        return Err(std::io::Error::other(error));
                    }
                    inventory.settle("split_init_unsplittable");
                    tracing::info!(
                        target: "plurxd::copyseg",
                        %error,
                        "native split layout declined: the copy initialization cannot be split"
                    );
                }
            }
        }
        self.write_muxed_init(init).await
    }

    async fn write_muxed_init(&mut self, init: &Init) -> std::io::Result<()> {
        let name = self.init_name.clone();
        let committed = self.publish_ordinary(&name, &init.bytes).await?;
        self.observe_object(&name, committed, None);
        Ok(())
    }

    async fn fallback_native_split(&mut self) -> Result<(), PublishError> {
        #[cfg(target_os = "linux")]
        if self.split_inventory.as_ref().is_some_and(|inventory| {
            inventory.refuse_native_cra("native_cra_resume_split_staging_refused")
        }) {
            return Err(PublishError::Contract(
                "unissued CRA Resume cannot keep its split layout".into(),
            ));
        }
        if self
            .split_inventory
            .as_ref()
            .is_some_and(|inventory| inventory.requires_split())
        {
            return Err(PublishError::Contract(
                "issued split rendition cannot fall back".into(),
            ));
        }
        let startup = self.pending_native_split.take().ok_or_else(|| {
            PublishError::Contract("committed native split cannot switch to muxed".into())
        })?;
        self.discard_declined_split().await;
        for name in
            std::iter::once(self.init_name.clone()).chain(startup.input.iter().map(Published::name))
        {
            match tokio::fs::remove_file(self.dir.join(name)).await {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(PublishError::Io(error)),
            }
        }
        self.exclusive_native_split = false;
        self.entries.clear();
        self.published_secs = 0.0;
        self.ordinary_secs = 0.0;
        self.ordinary_bytes
            .store(0, std::sync::atomic::Ordering::Relaxed);
        self.largest_ordinary
            .store(0, std::sync::atomic::Ordering::Relaxed);
        self.write_muxed_init(&startup.muxed_init).await?;
        for published in startup.input {
            self.write_muxed_segment(&published).await?;
        }
        Ok(())
    }

    fn commit_native_split(&mut self) -> bool {
        let Some(startup) = self.pending_native_split.as_ref() else {
            return self.exclusive_native_split;
        };
        let Some(inventory) = self.split_inventory.as_ref() else {
            return false;
        };
        let range = startup
            .input
            .first()
            .zip(startup.input.last())
            .map(|(first, last)| (first.index, last.index));
        inventory
            .primary_video
            .store(true, std::sync::atomic::Ordering::Release);
        if inventory.choose(range).is_none() {
            return false;
        }
        self.pending_native_split = None;
        true
    }

    /// Once the master has settled on the ordinary mux, nothing can ever
    /// serve the staged split objects (`segment_publication` requires the
    /// split's active ids), so remove them rather than leave a second copy of
    /// the window in scratch until retention prunes each segment.
    async fn discard_declined_split(&mut self) {
        if self.split_discarded
            || self
                .split_inventory
                .as_ref()
                .is_none_or(|inventory| inventory.chosen.get() != Some(&false))
        {
            return;
        }
        self.split_discarded = true;
        self.split_author = None;
        self.split_staged_bytes = 0;
        if let Some(inventory) = self.split_inventory.as_ref() {
            // Retention charges `bytes()` as live: forget the staged media so
            // the ledger stops counting what is about to be deleted. Rendered
            // FEL belongs to its processing and stays.
            inventory.segments.lock().expect("split inventory").clear();
        }
        let Ok(mut entries) = tokio::fs::read_dir(&self.dir).await else {
            return;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.starts_with("split-audio") || name.starts_with("split-video") {
                if let Err(error) = tokio::fs::remove_file(entry.path()).await {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        tracing::warn!(
                            target: "plurxd::copyseg",
                            %error,
                            object = name,
                            "a declined split object remains in scratch until retention"
                        );
                    }
                }
            }
        }
        // The ledger keeps charging what the split wrote until the session's
        // next walk subsumes it, as it does for anything retention unlinks: a
        // walk of our own could race that one and leave a newer write
        // uncharged.
    }

    /// Publish an object of the ordinary copy. If its grant is refused while
    /// an undecided split holds scratch, the split yields first: it is
    /// declined, its staged objects are removed, and the write is retried,
    /// waiting for capacity only then, as it always has.
    async fn publish_ordinary(
        &mut self,
        name: &str,
        bytes: &[u8],
    ) -> std::io::Result<Option<crate::rolling_output::CommittedObject>> {
        match self.publish_file(name, bytes).await {
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    && error.to_string() == SPLIT_YIELDS =>
            {
                if let Some(inventory) = self.split_inventory.as_ref() {
                    let (_, declined_here) = inventory.settle("ordinary_write_starved");
                    if declined_here {
                        tracing::info!(
                            target: "plurxd::copyseg",
                            object = name,
                            bytes = bytes.len(),
                            staged_bytes = self.split_staged_bytes,
                            "native split layout declined before selection: the ordinary copy needs the scratch it holds"
                        );
                    }
                }
                self.discard_declined_split().await;
                self.publish_file(name, bytes).await
            }
            other => other,
        }
    }

    async fn write_split_segment(
        &mut self,
        published: &Published,
    ) -> Result<Option<f64>, PublishError> {
        let Some(author) = self.split_author.as_mut() else {
            return Ok(None);
        };
        let first = *self.split_first_index.get_or_insert(published.index);
        let sequence = published
            .index
            .checked_sub(first)
            .and_then(|index| u32::try_from(index).ok())
            .and_then(|index| index.checked_mul(256))
            .ok_or_else(|| PublishError::Contract("split fragment sequence overflow".into()))?;
        let media = match author.segment(&published.segment.bytes, sequence) {
            Ok(media) => media,
            Err(error) => {
                self.split_author = None;
                if let Some(inventory) = self.split_inventory.as_ref() {
                    if inventory.active_ids().is_some() {
                        return Err(PublishError::Contract(format!(
                            "committed split layout lost its next media: {error}"
                        )));
                    }
                    let (_, declined_here) = inventory.settle("segment_packaging_failed");
                    if declined_here {
                        tracing::info!(
                            target: "plurxd::copyseg",
                            %error,
                            segment = published.index,
                            "native split layout declined before selection: a copy segment cannot be split"
                        );
                    }
                }
                return Ok(None);
            }
        };
        let video_clock = author.inits().0.tracks[0].timescale;
        let video_seconds = media.video.tracks[0].duration() as f64 / f64::from(video_clock);
        let audio_seconds = media.audio.tracks[0].duration() as f64 / 48_000.0;
        if ![video_seconds, audio_seconds].into_iter().all(|seconds| {
            seconds.is_finite() && seconds > 0.0 && seconds <= f64::from(self.target_duration)
        }) {
            self.split_author = None;
            let inventory = self.split_inventory.as_ref().expect("split inventory");
            if inventory.settle("split_track_duration_refused").0.is_some() {
                return Err(PublishError::Contract(
                    "committed split contains an invalid duration".into(),
                ));
            }
            return Ok(None);
        }
        let name = published.name();
        let items = [
            (format!("split-audio-{name}"), media.audio.bytes.as_slice()),
            (
                if self.exclusive_native_split {
                    name
                } else {
                    format!("split-video-{name}")
                },
                media.video.bytes.as_slice(),
            ),
        ];
        if !self.publish_split_files(&items).await? {
            self.split_author = None;
            return Ok(None);
        }
        let inventory = self
            .split_inventory
            .as_ref()
            .expect("split writer has inventory");
        inventory.record_split_segment(
            published.index,
            NativeSplitEntry {
                bytes: (media.audio.bytes.len()
                    + if self.exclusive_native_split {
                        0
                    } else {
                        media.video.bytes.len()
                    }) as i64,
                audio_ticks: media.audio.tracks[0].duration(),
                first_source_frame: media.first_source_frame,
                samples: media.samples,
                #[cfg(target_os = "linux")]
                ordinary_video: Some({
                    use sha2::Digest;
                    sha2::Sha256::digest(&media.video.bytes).into()
                }),
            },
        );
        Ok(Some(video_seconds))
    }

    async fn write_segment(&mut self, published: &Published) -> Result<(), PublishError> {
        if !published.seconds.is_finite()
            || published.seconds <= 0.0
            || published.seconds > f64::from(self.target_duration)
        {
            return Err(PublishError::Contract(format!(
                "segment {} has a truthful EXTINF of {:.6}s, outside the fixed {}s rolling HLS target",
                published.name(),
                published.seconds,
                self.target_duration,
            )));
        }
        if self.exclusive_native_split {
            if let Some(startup) = self.pending_native_split.as_mut() {
                let size = published.segment.bytes.len();
                if startup.input_bytes.saturating_add(size) > MAX_NATIVE_SPLIT_OPENING_BYTES {
                    self.split_inventory
                        .as_ref()
                        .expect("split inventory")
                        .settle("opening_window_too_large");
                    self.fallback_native_split().await?;
                    return self.write_muxed_segment(published).await;
                }
                startup.input_bytes = startup.input_bytes.saturating_add(size);
                startup.input.push(published.clone());
            }
            let Some(video_seconds) = self.write_split_segment(published).await? else {
                return self.fallback_native_split().await;
            };
            self.append_playlist_entry(published, video_seconds);
            if self.published_secs >= f64::from(self.gate_secs) {
                if self.commit_native_split() {
                    self.publish_playlist().await?;
                } else {
                    self.fallback_native_split().await?;
                }
            }
            return Ok(());
        }
        self.write_muxed_segment(published).await
    }

    async fn write_muxed_segment(&mut self, published: &Published) -> Result<(), PublishError> {
        let name = published.name();
        let committed = self
            .publish_ordinary(&name, &published.segment.bytes)
            .await?;
        self.land_ordinary_media(published.seconds);
        // Ordinary cuts are timed by video. At EOF the mux may continue
        // after video ends, so the last cuts cannot qualify a retained seek.
        let video_index = (published.segment.video_ticks > 0
            && published.reason != fmp4::CutReason::EndOfStream)
            .then_some(published.index);
        self.observe_object(&name, committed, video_index);
        self.discard_declined_split().await;
        self.write_split_segment(published).await?;
        if self.published_secs == 0.0 {
            tracing::info!(
                target: "plurxd::transcode",
                session = ?self.diagnostic_session,
                phase = "copy_writer_first_complete_segment",
                elapsed_ms = self.writer_started_at.elapsed().as_millis() as u64,
                duration_seconds = published.seconds,
                "playback startup phase completed"
            );
        }
        self.append_playlist_entry(published, published.seconds);
        if !self.started && self.published_secs < f64::from(self.gate_secs) {
            return Ok(());
        }
        self.publish_playlist().await
    }

    fn append_playlist_entry(&mut self, published: &Published, seconds: f64) {
        self.entries
            .push_str(&fmp4::playlist_entry(seconds, &published.name()));
        self.published_secs += seconds;
    }

    async fn publish_playlist(&mut self) -> Result<(), PublishError> {
        let first_playlist = !self.started;
        self.started = true;
        let text = self.playlist(false);
        self.publish_ordinary("index.m3u8", text.as_bytes())
            .await
            .map_err(PublishError::Io)?;
        if first_playlist {
            tracing::info!(
                target: "plurxd::transcode",
                session = ?self.diagnostic_session,
                phase = "copy_writer_gate_open",
                elapsed_ms = self.writer_started_at.elapsed().as_millis() as u64,
                media_seconds = self.published_secs,
                "playback startup phase completed"
            );
        }
        Ok(())
    }

    async fn write_endlist(&mut self) -> std::io::Result<()> {
        if self.pending_native_split.is_some() && !self.commit_native_split() {
            self.fallback_native_split().await.map_err(publish_as_io)?;
        }
        if self.entries.is_empty() {
            return Ok(());
        }
        self.discard_declined_split().await;
        // End of stream opens the gate no matter how few segments exist: a
        // film shorter than the cushion still has to play, and a complete
        // playlist with its ENDLIST is a *better* first read than a live one
        // — the client sees VOD from the start.
        self.started = true;
        let text = self.playlist(true);
        self.publish_ordinary("index.m3u8", text.as_bytes())
            .await
            .map(|_| ())
    }

    fn observe_object(
        &self,
        name: &str,
        committed: Option<crate::rolling_output::CommittedObject>,
        video_index: Option<u64>,
    ) {
        let (Some(measurement), Some(committed)) = (&self.measurement, committed) else {
            return;
        };
        if let Ok(mut measurement) = measurement.lock() {
            measurement.committed(name, committed);
            if let Some(index) = video_index {
                measurement.extend_video_prefix(index);
            }
        }
    }
}

/// Did this write fail because the session was torn down under us?
///
/// Every teardown path removes the session directory (`Session::discard_dir`),
/// and the reader can still be finalizing when it does — a viewer who presses
/// stop, or a player that supersedes its own session, races the last segment
/// out of existence. That is a session ending normally, not a fault, and
/// logging it at ERROR taught the log to cry wolf on the most ordinary event
/// there is. Observed within an hour of the first deploy.
fn session_gone(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound
}

/// A missing object is lifecycle cancellation only when teardown removed the
/// session directory itself. A missing temp/final file inside a live directory
/// is a producer write failure and must stay visible to the actor.
async fn session_directory_gone(dir: &Path) -> bool {
    matches!(
        tokio::fs::metadata(dir).await,
        Err(ref error) if session_gone(error)
    )
}

impl CopyPublicationSink for SessionDir {
    fn set_picture_lead(&mut self, lead_ms: u32) {
        self.picture_lead_ms = lead_ms;
    }

    fn first_media_sequence(&self) -> u64 {
        self.first_media_sequence
    }

    #[cfg(target_os = "linux")]
    fn validate_opening_init(&self, init: &Init) -> Result<(), &'static str> {
        use sha2::Digest;
        if let Some(split) = self.split_inventory.as_ref() {
            if split.native_cra_resume.as_ref().is_some_and(|resume| {
                resume.init_digest != <[u8; 32]>::from(sha2::Sha256::digest(&init.bytes))
            }) {
                let reason = "native_cra_resume_init_changed";
                split.refuse_native_cra(reason);
                return Err(reason);
            }
        }
        Ok(())
    }

    async fn observe_first_fragment(
        &mut self,
        init: &Init,
        fragment: &fmp4::Fragment,
    ) -> Result<(), &'static str> {
        let needs_hdr10plus_clock = self
            .hdr10plus
            .as_ref()
            .is_some_and(|writer| writer.needs_clock());
        #[cfg(target_os = "linux")]
        let split = self.split_inventory.as_ref().filter(|split| {
            split.resume_clock_required
                || (split.project_unprocessed && self.picture_clock.is_some())
        });
        #[cfg(target_os = "linux")]
        let opening = {
            if split.is_none() && !needs_hdr10plus_clock {
                return Ok(());
            }
            match self.picture_clock.take() {
                Some(mut pipe) => Some(
                    pipe.read_opening(init, fragment)
                        .await
                        .map(|records| (pipe, records)),
                ),
                None => None,
            }
        };
        #[cfg(target_os = "linux")]
        if let Some(split) = split {
            let clock = opening
                .as_ref()
                .map_or(Err("resume_clock_pipe_missing"), |opening| {
                    opening.as_ref().map_err(|reason| *reason)
                })
                .and_then(|(pipe, records)| {
                    pipe.bind_split_opening(
                        init,
                        fragment,
                        records,
                        split.native_cra_resume.as_ref(),
                    )
                });
            match clock {
                Ok(clock) => {
                    if let (Some(resume), Some(opening)) =
                        (split.native_cra_resume.as_ref(), clock.clock.cra_opening())
                    {
                        tracing::info!(
                            target: "plurxd::copyseg",
                            session = self.diagnostic_session.as_deref(),
                            producer_attempt = clock.attempt,
                            rasl_pictures = opening.rasl_pictures,
                            media_origin_us = resume.media_origin_us,
                            "native CRA Resume matched the prepublication audio and video opening"
                        );
                    }
                    let _ = split.source_clock.set(clock);
                }
                Err(reason) if split.resume_clock_required => {
                    if split.refuse_native_cra(reason) {
                        return Err(reason);
                    }
                    split.decline_unselected(reason, self.diagnostic_session.as_deref());
                    if split.writer_owns_layout() {
                        split.settle(reason);
                    }
                    self.split_inventory = None;
                }
                Err(reason) => {
                    tracing::debug!(
                        target: "plurxd::copyseg", reason, session = self.diagnostic_session.as_deref(),
                        "rolling split opened without a picture splice clock"
                    );
                }
            }
        }
        if needs_hdr10plus_clock {
            // Reuse a proved decode clock. A copy that cannot splice can still
            // time HDR10+ on the same records, without consuming the pipe twice.
            #[cfg(target_os = "linux")]
            let bound = match self
                .split_inventory
                .as_ref()
                .and_then(|split| split.source_clock.get())
            {
                Some(resume) => Ok(resume.clock.clone()),
                None => opening
                    .unwrap_or(Err("hdr10plus_clock_pipe_missing"))
                    .and_then(|(_, records)| {
                        fmp4::video_splice::observe_copy_picture_timing(fragment, init, &records)
                            .map_err(|_| "resume_clock_mismatch")
                    }),
            };
            #[cfg(not(target_os = "linux"))]
            let bound: Result<fmp4::video_splice::CopiedPictureClock, &'static str> = {
                let _ = (init, fragment);
                Err("hdr10plus_clock_unavailable_here")
            };
            let writer = self.hdr10plus.as_mut().expect("checked above");
            match bound {
                Ok(clock) => writer.bind(clock),
                Err(reason) => writer.stop(reason),
            }
        }
        Ok(())
    }

    fn rewrites_fragments(&self) -> bool {
        self.hdr10plus.is_some()
    }

    async fn rewrite_fragment(&mut self, init: &Init, fragment: &mut fmp4::Fragment) {
        if let Some(writer) = self.hdr10plus.as_mut() {
            writer.write(fragment, init).await;
        }
    }

    #[cfg(target_os = "linux")]
    fn observe_dv_enhancement_layer(
        &mut self,
        layer: plurx_core::transcode::dvconvert::EnhancementLayer,
    ) -> Result<(), &'static str> {
        if layer != plurx_core::transcode::dvconvert::EnhancementLayer::Full {
            if let Some(split) = self.split_inventory.as_ref() {
                let reason = "native_cra_resume_requires_full_enhancement_layer";
                if split.refuse_native_cra(reason) {
                    return Err(reason);
                }
                split.decline_unselected(
                    "enhancement_layer_not_full",
                    self.diagnostic_session.as_deref(),
                );
                if split.writer_owns_layout() {
                    split.settle("enhancement_layer_not_full");
                }
            }
            self.split_inventory = None;
        }
        Ok(())
    }

    async fn torn_down(&self) -> bool {
        SessionDir::torn_down(self).await
    }

    async fn write_init(&mut self, init: &Init) -> std::io::Result<()> {
        SessionDir::write_init(self, init).await
    }

    async fn write_segment(&mut self, published: &Published) -> Result<(), PublishError> {
        let written = SessionDir::write_segment(self, published).await;
        // Carriage is claimed only once a segment carrying it has landed.
        if written.is_ok() {
            if let Some(writer) = self.hdr10plus.as_mut() {
                writer.published();
            }
        }
        written
    }

    async fn write_endlist(&mut self) -> std::io::Result<()> {
        SessionDir::write_endlist(self).await
    }

    fn started(&self) -> bool {
        self.started
    }

    async fn verify_endlist(&self) -> std::io::Result<bool> {
        Ok(tokio::fs::read_to_string(self.dir.join("index.m3u8"))
            .await?
            .ends_with("#EXT-X-ENDLIST\n"))
    }
}

/// Read `src` to exhaustion, publishing segments into `dir`.
///
/// Generic over the source so the tests can drive a whole session from a byte
/// slice: everything this does between the pipe and the disk is worth testing,
/// and none of it needs a real child process to be worth testing.
#[cfg(test)]
pub async fn run<R: AsyncRead + Unpin>(
    src: R,
    dir: PathBuf,
    session_id: &str,
    limits: Limits,
    // The source and the options the pipe's argv was built from, not a bool
    // derived from them by the caller.
    //
    // The bool was the whole defect twice over. As a call-site argument it
    // could be written `false` with every test green; moved into the caller's
    // body it could still be written `false` with every test green, because
    // nothing reaches that caller — it spawns a real ffmpeg child. Here it is
    // one line inside the function this module's end-to-end test drives, so
    // the answer is finally observed rather than trusted.
    source: &MediaFile,
    video: plurx_core::transcode::CopyVideoOptions,
    // Authorizes each object before it is written, for a session admitted
    // with a growing reservation. `None` is the historical behaviour.
    grants: Option<WriteGrants>,
) -> Outcome {
    run_observed(src, dir, session_id, limits, source, video, grants, None).await
}

#[allow(clippy::too_many_arguments)] // the same writer plus optional metadata observer
#[cfg(test)]
pub(crate) async fn run_observed<R: AsyncRead + Unpin>(
    src: R,
    dir: PathBuf,
    session_id: &str,
    limits: Limits,
    source: &MediaFile,
    video: plurx_core::transcode::CopyVideoOptions,
    grants: Option<WriteGrants>,
    measurement: Option<
        std::sync::Arc<std::sync::Mutex<crate::rolling_output::RollingOutputMeasurement>>,
    >,
) -> Outcome {
    run_observed_retained(
        src,
        dir,
        session_id,
        limits,
        source,
        video,
        true,
        grants,
        measurement,
        None,
        None,
        #[cfg(target_os = "linux")]
        None,
        None,
        None,
        None,
        None,
    )
    .await
}

/// [`run`], for a pipe that may begin at a seek.
#[cfg(all(test, target_os = "linux"))]
pub(crate) async fn run_from<R: AsyncRead + Unpin>(
    src: R,
    dir: PathBuf,
    session_id: &str,
    limits: Limits,
    source: &MediaFile,
    video: plurx_core::transcode::CopyVideoOptions,
    from_film_start: bool,
) -> Outcome {
    run_observed_retained(
        src,
        dir,
        session_id,
        limits,
        source,
        video,
        from_film_start,
        None,
        None,
        None,
        None,
        #[cfg(target_os = "linux")]
        None,
        None,
        None,
        None,
        None,
    )
    .await
}

/// Ownership generation coordinates for a resumed rolling copy writer.
pub(crate) struct CopyWriterEpoch {
    pub(crate) media_sequence: i64,
    pub(crate) owner_epoch: i64,
}

#[allow(clippy::too_many_arguments)] // existing writer plus private optional retained owner
pub(crate) async fn run_observed_retained<R: AsyncRead + Unpin>(
    src: R,
    dir: PathBuf,
    session_id: &str,
    limits: Limits,
    source: &MediaFile,
    video: plurx_core::transcode::CopyVideoOptions,
    from_film_start: bool,
    grants: Option<WriteGrants>,
    measurement: Option<
        std::sync::Arc<std::sync::Mutex<crate::rolling_output::RollingOutputMeasurement>>,
    >,
    retained: Option<std::sync::Arc<crate::vodserve::retained::RollingCollection>>,
    split_inventory: Option<std::sync::Arc<NativeSplitInventory>>,
    #[cfg(target_os = "linux")] picture_clock: Option<CopyPicturePipe>,
    hdr10plus: Option<crate::hdr10plus_rolling::RollingHdr10Plus>,
    epoch: Option<CopyWriterEpoch>,
    film_zero_seconds: Option<u32>,
    cancellation: Option<&tokio_util::sync::CancellationToken>,
) -> Outcome {
    match tokio::fs::metadata(&dir).await {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Outcome::ReaderFailed {
                reason: "the copy session scratch path is not a directory".into(),
                counts: SegmentCounts::default(),
            };
        }
        Err(error) => {
            return Outcome::ReaderFailed {
                reason: format!("opening the copy session directory: {error}"),
                counts: SegmentCounts::default(),
            };
        }
    }
    let mut out = SessionDir::new(dir, limits.publish_gate_secs, limits.target_seconds, grants);
    if let Some(epoch) = epoch {
        let Ok(first_media_sequence) = u64::try_from(epoch.media_sequence) else {
            return Outcome::Unsupported(
                "rolling fragment epoch has an invalid media sequence".into(),
            );
        };
        out.first_media_sequence = first_media_sequence;
        out.init_name = init_object_name(Some(epoch.owner_epoch));
    }
    out.measurement = measurement;
    out.retained = retained;
    out.split_inventory = split_inventory;
    let diagnostic_session = session_log_id(session_id);
    out.diagnostic_session = Some(diagnostic_session.clone());
    #[cfg(target_os = "linux")]
    {
        out.picture_clock = picture_clock;
    }
    out.hdr10plus = hdr10plus;
    plurx_core::copy_segmenter::run_copy_pipe(
        src,
        &mut out,
        &diagnostic_session,
        limits,
        source,
        video,
        from_film_start,
        film_zero_seconds,
        cancellation,
    )
    .await
}

#[cfg(test)]
pub(crate) use plurx_core::vod_generation::sanitize_stale_dolby_brand;

/// A cancelled async caller cannot cancel a blocking filesystem write. Move
/// its grant into the worker and return it only after the filesystem settles;
/// dropping an abandoned result then forces a fresh physical inventory.
async fn blocking_reserved_write<T: Send + 'static>(
    reservation: Option<crate::playback_cache::CacheReservation>,
    write: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> std::io::Result<(
    std::io::Result<T>,
    Option<crate::playback_cache::CacheReservation>,
)> {
    tokio::task::spawn_blocking(move || (write(), reservation))
        .await
        .map_err(std::io::Error::other)
}

/// Assert that a muxed copy's fragment sends its sound in groups, each right
/// behind a keyframe, and count the groups.
#[cfg(test)]
pub(crate) fn sound_groups_at_keyframes(
    fragment: &plurx_core::fmp4::Fragment,
    video: u32,
    audio: u32,
) -> usize {
    let mut runs: Vec<_> = fragment
        .tracks
        .iter()
        .flat_map(|track| track.runs.iter().map(move |run| (track.track_id, run)))
        .collect();
    runs.sort_by_key(|(_, run)| run.data_offset);
    assert_eq!(runs[0].0, video, "a picture opens the payload");
    assert_eq!(runs[0].1.data_offset, fragment.mdat_payload.start);
    let mut groups = 0;
    for pair in runs.windows(2) {
        if pair[1].0 == audio {
            let (track, keyframe) = pair[0];
            assert_eq!(track, video, "sound follows a picture");
            assert_eq!(keyframe.samples.len(), 1, "sound follows one picture");
            assert!(keyframe.samples[0].is_sync(), "that picture is a keyframe");
            groups += 1;
        }
    }
    groups
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_fel_private_windows_fill_from_the_proved_rolling_cut() {
        let grid = plurx_core::transcode::VodFrameGrid::new(24_000, 1_001)
            .expect("exact movie frame grid");
        let local = super::native_fel_windows(13, 144, grid, Some(3_072))
            .expect("144 pictures at a non-grid rolling cut");
        assert_eq!(
            local
                .iter()
                .map(|entry| (entry.index, entry.start_ticks, entry.duration_ticks))
                .collect::<Vec<_>>(),
            [
                (3_072, 13 * 1_001, 48 * 1_001),
                (3_073, 61 * 1_001, 48 * 1_001),
                (3_074, 109 * 1_001, 48 * 1_001),
            ],
        );
        assert_eq!(
            local.last().map(|entry| entry.end_ticks()),
            Some(157 * 1_001)
        );

        let film_grid = super::native_fel_windows(13, 144, grid, None)
            .expect("same pictures on the existing film grid");
        assert_eq!(
            film_grid
                .iter()
                .map(|entry| entry.duration_ticks)
                .collect::<Vec<_>>(),
            [35 * 1_001, 48 * 1_001, 48 * 1_001, 13 * 1_001],
        );
    }

    #[test]
    fn profile81_resume_windows_fit_one_helper_from_the_ordinary_cut() {
        let grid = plurx_core::transcode::VodFrameGrid::new(24_000, 1_001)
            .expect("exact movie frame grid");
        let first = 1_884 * 48 + 26;
        let entries = super::native_fel_windows(first, 154, grid, Some(19 * 256))
            .expect("ordinary Resume segment");
        assert_eq!(entries[0].start_ticks, first * 1_001);
        assert_eq!(entries[3].end_ticks(), (first + 154) * 1_001);
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.duration_ticks / 1_001)
                .collect::<Vec<_>>(),
            [48, 48, 48, 10],
        );
    }

    #[test]
    fn hdr10_discontinuity_sequence_survives_a_sliding_video_window() {
        let mut clock = super::Hdr10Discontinuities::default();
        clock.set(5, true);
        clock.set(6, true);
        // The next unpublished segment uses the same prepared init, so the
        // return to the ordinary map moves from segment 6 to segment 7.
        clock.set(6, false);
        clock.set(7, true);
        assert_eq!(clock.window(4, 8), Some((0, [5, 7].into())));
        assert_eq!(clock.window(6, 8), Some((1, [7].into())));
        assert_eq!(clock.window(4, 8), Some((0, [5, 7].into())));
        clock.advance(6);
        assert_eq!(clock.window(6, 8), Some((1, [7].into())));
        clock.advance(8);
        assert_eq!(clock.window(8, 9), Some((2, Default::default())));
        assert!(clock.window(7, 8).is_none());
    }

    #[test]
    fn split_layout_records_why_it_settled_on_the_ordinary_mux() {
        let uninitialized = super::NativeSplitInventory::with_budget(100, u64::MAX);
        assert!(uninitialized.decline_reason().is_none());
        assert!(uninitialized.choose(Some((0, 3))).is_none());
        assert_eq!(
            uninitialized.decline_reason(),
            Some("split_init_unavailable")
        );

        let unstaged = super::NativeSplitInventory::with_budget(100, u64::MAX);
        unstaged.seed_for_http_test(2);
        // The served window runs past what the split layout has staged.
        assert!(unstaged.choose(Some((0, 3))).is_none());
        assert_eq!(unstaged.decline_reason(), Some("served_range_not_staged"));

        let budget = super::NativeSplitInventory::with_budget(100, u64::MAX);
        assert_eq!(budget.settle("startup_budget_exceeded"), (None, true));
        // The first decision is final: later callers neither change the
        // layout nor overwrite the reason.
        assert_eq!(budget.settle("split_stage_failed"), (None, false));
        assert!(budget.choose(Some((0, 0))).is_none());
        assert_eq!(budget.decline_reason(), Some("startup_budget_exceeded"));

        let selected = super::NativeSplitInventory::with_budget(100, u64::MAX);
        let ids = selected.seed_for_http_test(4);
        assert_eq!(selected.choose(Some((0, 3))), Some(ids.clone()));
        assert_eq!(
            selected.settle("startup_budget_exceeded"),
            (Some(ids), false)
        );
        assert!(selected.decline_reason().is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn prepared_native_fel_leaves_the_successor_open_once_the_split_is_lost() {
        let unprepared = super::NativeSplitInventory::with_budget(100, u64::MAX);
        assert!(unprepared.choose(None).is_none());
        assert!(!unprepared.owns_fel_processing());

        let prepared =
            super::NativeSplitInventory::with_budget(100, u64::MAX).compare_prepared_head();
        prepared.decline_prepared_head();
        // Undecided: the splice may still be chosen, so no successor yet.
        assert!(prepared.owns_fel_processing());
        assert!(prepared.choose(None).is_none());
        // The master chose the ordinary mux: the splice can never run, so the
        // upgrade must be free to stage a successor instead of declining.
        assert!(!prepared.owns_fel_processing());

        // A chosen split keeps ownership.
        let selected =
            super::NativeSplitInventory::with_budget(100, u64::MAX).compare_prepared_head();
        let ids = selected.seed_for_http_test(2);
        assert_eq!(selected.choose(Some((0, 1))), Some(ids));
        assert!(selected.owns_fel_processing());

        // A writer that cannot split the copy's initialization settles the
        // layout with that cause before the master asks.
        let unsplittable =
            super::NativeSplitInventory::with_budget(100, u64::MAX).compare_prepared_head();
        assert_eq!(unsplittable.settle("split_init_unsplittable"), (None, true));
        assert!(unsplittable.choose(Some((0, 1))).is_none());
        assert_eq!(
            unsplittable.decline_reason(),
            Some("split_init_unsplittable")
        );
        assert!(!unsplittable.owns_fel_processing());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn prepared_fel_defers_first_snapshot_once_and_falls_back() {
        let now = std::time::Instant::now();
        let ordinary = super::NativeSplitInventory::with_budget(100, u64::MAX);
        assert!(!ordinary.defer_first_snapshot_for_prepared_head(now));

        let warm = super::NativeSplitInventory::with_budget(100, u64::MAX).compare_prepared_head();
        assert!(warm.defer_first_snapshot_for_prepared_head(now));
        assert!(warm
            .defer_first_snapshot_for_prepared_head(now + std::time::Duration::from_millis(599)));
        assert!(!warm
            .defer_first_snapshot_for_prepared_head(now + std::time::Duration::from_millis(600)));
        assert!(warm.publish_prepared_head(1, 0, 12, None).is_empty());
        assert!(!warm.defer_first_snapshot_for_prepared_head(now));
        assert!(warm.prepared_head_frontier(1).is_none());

        let warm = super::NativeSplitInventory::with_budget(100, u64::MAX).compare_prepared_head();
        warm.decline_prepared_head();
        assert!(!warm.defer_first_snapshot_for_prepared_head(now));
    }

    use super::*;
    use plurx_core::fmp4::{CutReason, Track, VideoCodec};
    use plurx_core::testfixtures::pipe;
    use std::path::Path;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::io::ReadBuf;

    #[tokio::test]
    async fn shared_playback_budget_refuses_copy_before_writing_and_recovers_after_cleanup() {
        let temporary = crate::test_tempdir().expect("temporary");
        let root = std::fs::canonicalize(temporary.path()).expect("root");
        let live = root.join("rolling");
        std::fs::create_dir(&live).expect("live");
        let other = root.join("stored-subtitle");
        std::fs::write(&other, vec![1u8; 48 * 1024]).expect("existing cache");
        let store: std::sync::Arc<dyn plurx_core::store::Store> =
            std::sync::Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let budget = crate::playback_cache::authority_budget_fixture(store, vec![root.clone()]);
        budget.configure_for_test(64 * 1024);
        let writer = SessionDir::new(live.clone(), 0, 4, None);
        let error = writer
            .publish_file("seg00000.m4s", &vec![2u8; 16 * 1024])
            .await
            .expect_err("other namespace consumes capacity");
        assert_eq!(error.kind(), std::io::ErrorKind::StorageFull);
        assert!(!live.join("seg00000.m4s").exists());
        assert!(!live.join("seg00000.m4s.tmp").exists());
        let eviction = crate::playback_cache::begin_eviction(&other).expect("fence");
        std::fs::remove_file(&other).expect("cleanup");
        drop(eviction);
        writer
            .publish_file("seg00000.m4s", &vec![2u8; 16 * 1024])
            .await
            .expect("recovered capacity");
        assert_eq!(
            std::fs::metadata(live.join("seg00000.m4s"))
                .expect("segment")
                .len(),
            16 * 1024
        );
    }

    #[tokio::test]
    async fn cancelled_blocking_copy_holds_budget_until_disk_write_settles() {
        let temporary = crate::test_tempdir().expect("temporary");
        let root = std::fs::canonicalize(temporary.path()).expect("root");
        let store: std::sync::Arc<dyn plurx_core::store::Store> =
            std::sync::Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let budget = crate::playback_cache::authority_budget_fixture(store, vec![root.clone()]);
        budget.configure_for_test(16 * 1024);
        let baseline = budget.used_bytes().await.expect("initial inventory");
        budget.configure_for_test(baseline + 16 * 1024);
        let output = root.join("segment.tmp");
        let reservation = crate::playback_cache::reserve(&output, 16 * 1024)
            .await
            .expect("grant");
        let (started, waiting) = tokio::sync::oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let target = output.clone();
        let writer = tokio::spawn(blocking_reserved_write(reservation, move || {
            started.send(()).expect("started");
            blocked.recv().expect("release");
            std::fs::write(target, vec![7u8; 16 * 1024])
        }));
        waiting.await.expect("worker running");
        writer.abort();
        assert!(writer.await.expect_err("cancelled").is_cancelled());
        assert!(crate::playback_cache::is_pinned(&output));
        assert!(crate::playback_cache::reserve(&root.join("competing"), 1)
            .await
            .is_err());
        release.send(()).expect("finish blocking write");
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while crate::playback_cache::is_pinned(&output) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("worker settled");
        assert_eq!(
            std::fs::metadata(&output).expect("written").len(),
            16 * 1024
        );
        assert!(
            crate::playback_cache::reserve(&root.join("after-settlement"), 1)
                .await
                .is_err(),
            "abandoned output remains physically charged"
        );
    }

    struct BrokenPipe;

    impl AsyncRead for BrokenPipe {
        fn poll_read(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            _buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Poll::Ready(Err(std::io::Error::other("fixture read failure")))
        }
    }

    struct TeardownPipe {
        dir: PathBuf,
    }

    impl AsyncRead for TeardownPipe {
        fn poll_read(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            _buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            let _ = std::fs::remove_dir_all(&self.dir);
            Poll::Ready(Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "fixture teardown",
            )))
        }
    }

    /// Long enough to reach a ceiling from a 12 s fixture. The floor is 3 s
    /// rather than the shipped 6 s for the same reason: the property under
    /// test is which keyframe a cut lands on, not what the constant is. The
    /// publish gate is 0 — playlist from the first segment, the pre-gate
    /// behaviour — because these tests observe cut placement, not
    /// publication; the gate has its own tests.
    fn brisk() -> Limits {
        Limits {
            floor_seconds: 3,
            first_floor_seconds: 1,
            max_bytes: 48_000_000,
            max_seconds: 15,
            target_seconds: 16,
            publish_gate_secs: 0,
        }
    }

    #[test]
    fn rolling_session_header_is_fixed_before_any_segment() {
        let session = SessionDir::new(PathBuf::from("unused"), 12, 16, None);
        let first = session.playlist(false);
        let later = session.playlist(true);
        assert!(first.contains("#EXT-X-TARGETDURATION:16\n"), "{first}");
        assert!(later.contains("#EXT-X-TARGETDURATION:16\n"), "{later}");
    }

    #[tokio::test]
    async fn rolling_session_refuses_an_oversized_extinf_before_writing_bytes() {
        let directory = crate::test_tempdir().expect("session directory");
        let mut session = SessionDir::new(directory.path().to_path_buf(), 0, 16, None);
        let published = Published {
            index: 0,
            segment: fmp4::Segment {
                bytes: vec![1, 2, 3],
                stats: fmp4::MergeStats::default(),
                video_ticks: 1,
            },
            reason: CutReason::TimeCeiling,
            seconds: 16.000_001,
        };

        let error = session
            .write_segment(&published)
            .await
            .expect_err("oversized segment");
        assert!(matches!(error, PublishError::Contract(_)));
        assert!(!directory.path().join(published.name()).exists());
        assert!(!directory.path().join("index.m3u8").exists());
    }

    async fn session(kind: &str, limits: Limits) -> (tempfile::TempDir, Outcome) {
        let dir = crate::test_tempdir().expect("tempdir");
        let feed = pipe(kind);
        let outcome = run(
            &feed[..],
            dir.path().to_path_buf(),
            "test",
            limits,
            &plain().0,
            plain().1,
            None,
        )
        .await;
        (dir, outcome)
    }

    /// The rolling session asks for the copy's sample order itself, so this
    /// reads the order off the segments it published.
    #[tokio::test]
    async fn a_rolling_copy_publishes_its_sound_at_each_keyframe() {
        let limits = Limits {
            floor_seconds: 3,
            first_floor_seconds: 1,
            max_bytes: 48_000_000,
            max_seconds: 15,
            target_seconds: 16,
            publish_gate_secs: 0,
        };
        let (dir, outcome) = session("clean-cra", limits).await;
        let Outcome::Completed(counts) = outcome else {
            panic!("{outcome:?}");
        };
        let init = std::fs::read(dir.path().join("init.mp4")).expect("init");
        let (mut both, mut groups) = (0, 0);
        for index in 0..counts.segments {
            let mut reader = FragmentReader::new();
            reader.push(&init);
            reader.push(
                &std::fs::read(dir.path().join(format!("seg{index:05}.m4s"))).expect("segment"),
            );
            let Some(fmp4::Unit::Init(init)) = reader.next_unit().expect("init parses") else {
                panic!("init");
            };
            let audio = init
                .tracks
                .iter()
                .find(|track| track.kind == TrackKind::Audio)
                .expect("the fixture has sound")
                .id;
            let video = init.video().expect("video").id;
            let Some(fmp4::Unit::Fragment(fragment)) = reader.next_unit().expect("segment parses")
            else {
                panic!("fragment");
            };
            if let (Some(audio), Some(video)) = (fragment.track(audio), fragment.track(video)) {
                both += 1;
                groups += sound_groups_at_keyframes(&fragment, video.track_id, audio.track_id);
            }
        }
        assert!(both >= 2 && groups > both, "{counts:?} {groups} groups");
    }

    #[test]
    fn shared_structural_hevc_refusal_uses_the_bounded_legacy_retry() {
        let outcome = hevc_promotion_failure(
            fmp4::Fmp4Error::MultipleHevcSampleEntries { count: 2 },
            Ok(fmp4::HevcSampleEntryLayout::Multiple { count: 2 }),
        );
        assert!(matches!(outcome, Outcome::Unsupported(_)));

        let invalid = fmp4::Fmp4Error::Unsupported(
            "the out-of-band HEVC decoder configuration has no complete VPS/SPS/PPS set".into(),
        );
        let outcome = hevc_promotion_failure(
            fmp4::Fmp4Error::MultipleHevcSampleEntries { count: 2 },
            Err(invalid),
        );
        assert!(matches!(outcome, Outcome::InvalidHevcConfiguration(_)));
    }

    fn replace_hvcc_array_type(bytes: &mut [u8], from: u8, to: u8) {
        let at = hvcc_array_at(bytes, from);
        bytes[at] = (bytes[at] & 0xc0) | to;
    }

    fn clear_hvcc_array_completeness(bytes: &mut [u8], kind: u8) {
        let at = hvcc_array_at(bytes, kind);
        bytes[at] &= 0x7f;
    }

    fn hvcc_array_at(bytes: &[u8], from: u8) -> usize {
        let kind_at = bytes
            .windows(4)
            .position(|window| window == b"hvcC")
            .expect("hvcC box");
        let payload = kind_at + 4;
        let arrays = usize::from(bytes[payload + 22]);
        let mut pos = payload + 23;
        for _ in 0..arrays {
            let array_kind = bytes[pos] & 0x3f;
            let count = u16::from_be_bytes([bytes[pos + 1], bytes[pos + 2]]) as usize;
            if array_kind == from {
                return pos;
            }
            pos += 3;
            for _ in 0..count {
                let len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
                pos += 2 + len;
            }
        }
        panic!("hvcC carried no type-{from} array");
    }

    fn playlist(dir: &Path) -> String {
        std::fs::read_to_string(dir.join("index.m3u8")).unwrap_or_default()
    }

    fn segment_files(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("session dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn init_with_dolby_brand(dolby_vision_config: bool) -> Init {
        // The exact `ftyp` shape jellyfin-ffmpeg 7.1 writes after
        // dovi_rpu=strip=1: ordinary ISO brands plus the stale dby1 claim.
        let bytes = Vec::from(&b"\0\0\0\x20ftypiso5\0\0\x02\0iso5iso6dby1mp41"[..]);
        assert_eq!(bytes.len(), 32);
        Init {
            bytes,
            tracks: vec![Track {
                id: 1,
                kind: TrackKind::Video,
                timescale: 24_000,
                has_edit_list: false,
                codec: Some(VideoCodec::Hevc),
                dolby_vision_config,
                joined_rpus: false,
                empty_hvcc: false,
                nal_length_size: 4,
                default_sample_duration: 0,
                default_sample_size: 0,
                default_sample_flags: 0,
            }],
        }
    }

    /// The recovery path removes the record too.
    ///
    /// This path builds its served init itself rather than through
    /// `fmp4::promote_from`, so the removal the VOD path gets from its stored
    /// promotion inputs has to be asked for here separately — and it is the
    /// path a freshly added file takes, which is exactly when a forced-Original
    /// Dolby Vision play is most likely.
    ///
    /// Both halves in one assertion, because the removal owns both: it deletes
    /// the record and rewrites the `dby1` brand in the same call. It has to —
    /// the sanitizer below it declines on an entry that still carries a
    /// record, which is the state the removal is called in, and `dby1` over an
    /// entry with none is the contradictory init AVPlayer refuses outright.
    #[test]
    fn the_recovery_path_removes_a_stale_dolby_vision_record_and_its_brand() {
        let feed = plurx_core::testfixtures::pipe("open-gop");
        let mut reader = FragmentReader::new();
        reader.push(&feed);
        let Some(Unit::Init(mut init)) = reader.next_unit().expect("parses") else {
            panic!("the fixture opens with an init");
        };
        let record = plurx_core::fmp4::DolbyVisionRecord::new(7, 6, true, true, false, 0)
            .expect("the record a stripping muxer copies out of a P7 source");
        assert!(fmp4::set_dolby_vision_record(&mut init, &record).expect("insert"));
        init.bytes[8..12].copy_from_slice(b"dby1");

        // The production sequence. The sanitizer is a no-op after the removal
        // and runs for the sessions that do not strip; it is here so this
        // reproduces the order `run` uses rather than a tidier one.
        assert!(fmp4::remove_dolby_vision_record(&mut init).expect("remove"));
        sanitize_stale_dolby_brand(&mut init);

        assert!(
            !init.bytes.windows(4).any(|f| f == b"dvcC" || f == b"dvvC"),
            "the record survived the recovery path"
        );
        assert!(
            !init.bytes.windows(4).any(|f| f == b"dby1"),
            "the brand survived, which AVPlayer refuses over an entry with no record"
        );
    }

    /// …and the wire that asks for it, driven through `run` to the file a
    /// client actually fetches.
    ///
    /// The test above proves the two calls do the right thing. This proves the
    /// session makes them: with the flag threaded but unconsumed — one word at
    /// the `transcode.rs` call site, or the branch here deleted — every other
    /// assertion in this module still passes, and a forced-Original Profile 7
    /// title ships an `init.mp4` declaring an enhancement layer it does not
    /// have.
    #[tokio::test]
    async fn a_stripping_session_writes_an_init_with_no_dolby_vision_claim() {
        let feed = with_a_stale_dolby_vision_record(&plurx_core::testfixtures::pipe("clean-cra"));
        let served = |(source, video): (MediaFile, plurx_core::transcode::CopyVideoOptions)| {
            let feed = feed.clone();
            async move {
                let dir = tempfile::tempdir().expect("scratch");
                let outcome = run(
                    &feed[..],
                    dir.path().to_path_buf(),
                    "test",
                    brisk(),
                    &source,
                    video,
                    None,
                )
                .await;
                assert!(
                    matches!(outcome, Outcome::Completed(_)),
                    "the session must finish to write an init: {outcome:?}"
                );
                std::fs::read(dir.path().join("init.mp4")).expect("init.mp4")
            }
        };

        // The control: without the ask, the record the muxer wrote is served
        // as-is. Without this the assertion below could pass because the
        // fixture never carried a record at all.
        let kept = served(plain()).await;
        assert!(
            kept.windows(4).any(|f| f == b"dvcC" || f == b"dvvC"),
            "the fixture must carry a record for this test to mean anything"
        );

        let stripped = served(half_stripping()).await;
        assert!(
            !stripped.windows(4).any(|f| f == b"dvcC" || f == b"dvvC"),
            "the session served an init still declaring Dolby Vision"
        );
        assert!(
            !stripped.windows(4).any(|f| f == b"dby1"),
            "…and one still branding it, which AVPlayer refuses outright"
        );
    }

    /// A fresh live-HLS recovery session performs the same post-mux RPU
    /// rewrite as a VOD generation instead of silently narrowing to HDR10.
    /// Both the served init and the segment bytes have to move together: a
    /// Profile 8 record over Profile 7 RPUs is less playable than either
    /// honest presentation.
    #[tokio::test]
    async fn a_converting_session_serves_profile_eight_init_and_rpus() {
        let feed =
            with_a_stale_dolby_vision_record(&plurx_core::testfixtures::with_dolby_vision_rpus(
                &plurx_core::testfixtures::pipe("clean-cra"),
            ));
        let (source, video) = converting();
        let dir = tempfile::tempdir().expect("scratch");
        let outcome = run(
            &feed[..],
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &source,
            video,
            None,
        )
        .await;
        assert!(
            matches!(outcome, Outcome::Completed(_)),
            "the converting session must finish: {outcome:?}"
        );

        let init_bytes = std::fs::read(dir.path().join("init.mp4")).expect("init.mp4");
        let mut init_reader = FragmentReader::new();
        init_reader.push(&init_bytes);
        let Some(Unit::Init(init)) = init_reader.next_unit().expect("served init parses") else {
            panic!("the served init is an initialization unit");
        };
        let record = fmp4::dolby_vision_record(&init)
            .expect("record parses")
            .expect("converted init carries Dolby Vision");
        assert_eq!(record.profile, 8);
        assert!(!record.el_present);
        assert_eq!(record.bl_signal_compatibility_id, 1);

        let first_segment = segment_files(dir.path())
            .into_iter()
            .find(|name| name.ends_with(".m4s"))
            .expect("a media segment");
        let segment_bytes = std::fs::read(dir.path().join(first_segment)).expect("segment");
        let mut segment_reader = FragmentReader::new();
        segment_reader.push(&init_bytes);
        segment_reader.push(&segment_bytes);
        assert!(
            matches!(
                segment_reader.next_unit().expect("combined init parses"),
                Some(Unit::Init(_))
            ),
            "the combined feed opens with its served init"
        );
        let Some(Unit::Fragment(mut fragment)) =
            segment_reader.next_unit().expect("segment parses")
        else {
            panic!("the media segment opens with a fragment");
        };
        let refused = crate::dvpipe::Converter::for_init(&init)
            .expect("served init describes the video")
            .convert(&mut fragment)
            .expect_err("already converted RPUs refuse a second conversion");
        assert!(
            refused.to_string().contains('8'),
            "the segment's RPUs must already declare Profile 8: {refused}"
        );
    }

    /// The served session — `init.mp4` then every media segment in playlist
    /// order — as one fragmented stream.
    fn served_stream(dir: &Path) -> Vec<u8> {
        let mut bytes = std::fs::read(dir.join("init.mp4")).expect("init.mp4");
        let playlist = std::fs::read_to_string(dir.join("index.m3u8")).expect("index.m3u8");
        let segments: Vec<&str> = playlist
            .lines()
            .filter(|line| line.ends_with(".m4s"))
            .collect();
        assert!(!segments.is_empty(), "a media segment");
        for name in segments {
            bytes.extend(std::fs::read(dir.join(name)).expect("segment"));
        }
        bytes
    }

    /// HLS copy, Dolby Vision preserved: every served sample's RPU carries
    /// the source's extension blocks — the SYNTHETIC vector's L15, L18,
    /// extended L11 and level 200 included — identical and in order.
    #[tokio::test]
    async fn an_hls_copy_session_keeps_every_extension_block() {
        let source = plurx_core::testfixtures::synthetic_dv_vector("p81");
        let dir = tempfile::tempdir().expect("scratch");
        let outcome = run(
            &source[..],
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &hevc_source(Some("dolby_vision")),
            plurx_core::transcode::CopyVideoOptions::new(true, true),
            None,
        )
        .await;
        assert!(matches!(outcome, Outcome::Completed(_)), "{outcome:?}");
        let frames = plurx_core::testfixtures::assert_dv_blocks_kept(
            "HLS copy",
            &source,
            &served_stream(dir.path()),
            Some(0),
            plurx_core::testfixtures::BlockKeeping::Every,
        );
        assert_eq!(
            frames,
            plurx_core::transcode::dv_ext_blocks::fmp4_frame_blocks(&source)
                .expect("source")
                .len(),
            "every source frame is served"
        );
    }

    /// Every video NAL unit of one fragmented stream, in order.
    fn video_nals(stream: &[u8]) -> Vec<Vec<u8>> {
        let mut reader = FragmentReader::new();
        reader.push(stream);
        let mut video = None;
        let mut nals = Vec::new();
        while let Some(unit) = reader.next_unit().expect("stream parses") {
            match unit {
                Unit::Init(init) => video = init.video().map(|track| track.id),
                Unit::Fragment(fragment) => {
                    let track = fragment
                        .track(video.expect("init first"))
                        .expect("video track");
                    for run in &track.runs {
                        let mut at = run.data_offset;
                        for sample in &run.samples {
                            let end = at + sample.size as usize;
                            while at < end {
                                let length = u32::from_be_bytes(
                                    fragment.bytes[at..at + 4].try_into().expect("length"),
                                ) as usize;
                                nals.push(fragment.bytes[at + 4..at + 4 + length].to_vec());
                                at += 4 + length;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        nals
    }

    /// A stripping rolling copy drops the Dolby Vision layers here, not in an
    /// FFmpeg filter: every other unit is served unchanged and in order.
    #[tokio::test]
    async fn a_stripping_rolling_copy_drops_only_the_dolby_vision_layers() {
        let kind = |nal: &Vec<u8>| (nal[0] >> 1) & 63;
        let source = plurx_core::testfixtures::synthetic_dv_vector("p7-fel");
        let media = hevc_source(Some("dolby_vision"));
        let video =
            plurxd_media::copyseg::rolling_copy_video_options(&media, None, true, false, false);
        assert_eq!(video.dolby_vision_types_dropped_after_mux(&media), [62, 63]);
        let dir = tempfile::tempdir().expect("scratch");
        let outcome = run(
            &source[..],
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &media,
            video,
            None,
        )
        .await;
        assert!(matches!(outcome, Outcome::Completed(_)), "{outcome:?}");

        let before = video_nals(&source);
        assert!(
            before.iter().any(|nal| kind(nal) == 62),
            "the source must carry a layer for this test to mean anything"
        );
        let after = video_nals(&served_stream(dir.path()));
        assert!(after.iter().all(|nal| !matches!(kind(nal), 62 | 63)));
        // Parameter sets apart, which the segmenter may add to a bare keyframe.
        let rest = |nals: Vec<Vec<u8>>| -> Vec<Vec<u8>> {
            nals.into_iter()
                .filter(|nal| !matches!(kind(nal), 32..=34 | 62 | 63))
                .collect()
        };
        assert_eq!(rest(after), rest(before));
    }

    /// A converting rolling copy drops the enhancement layer here too, and
    /// serves what it served when FFmpeg dropped it.
    #[tokio::test]
    async fn a_converting_rolling_copy_drops_the_enhancement_layer_itself() {
        let kind = |nal: &Vec<u8>| (nal[0] >> 1) & 63;
        let source = plurx_core::testfixtures::synthetic_dv_vector("p7-fel");
        let (media, in_ffmpeg) = converting();
        let video =
            plurxd_media::copyseg::rolling_copy_video_options(&media, None, true, true, true);
        assert_eq!(video.dolby_vision_types_dropped_after_mux(&media), [63]);

        // Give every picture an enhancement unit, whatever the fixture holds.
        let mut reader = FragmentReader::new();
        reader.push(&source);
        let (mut with_layer, mut without) = (Vec::new(), Vec::new());
        let mut track = None;
        while let Some(unit) = reader.next_unit().expect("fixture parses") {
            match unit {
                Unit::Init(init) => {
                    with_layer.extend_from_slice(&init.bytes);
                    without.extend_from_slice(&init.bytes);
                    let video = init.video().expect("video");
                    track = Some((init.tracks.clone(), video.id, video.nal_length_size));
                }
                Unit::Fragment(mut fragment) => {
                    let (tracks, id, prefix) = track.as_ref().expect("init first");
                    fmp4::drop_dolby_vision_layers(
                        &mut fragment,
                        tracks,
                        *id,
                        *prefix,
                        &[63],
                        true,
                    )
                    .expect("clean fixture");
                    without.extend_from_slice(&fragment.bytes);
                    fmp4::rewrite_video_samples(&mut fragment, tracks, *id, |sample| {
                        let mut sample = sample.to_vec();
                        sample.extend_from_slice(&[0, 0, 0, 5, 0x7e, 0x01, 1, 2, 3]);
                        Ok(sample)
                    })
                    .expect("add the layer");
                    with_layer.extend_from_slice(&fragment.bytes);
                }
                _ => {}
            }
        }
        assert!(video_nals(&with_layer).iter().any(|nal| kind(nal) == 63));

        let mut served = Vec::new();
        for (feed, video) in [
            (&with_layer, video),
            (&without, in_ffmpeg.with_parameter_set_retention(true)),
        ] {
            let dir = tempfile::tempdir().expect("scratch");
            let outcome = run(
                &feed[..],
                dir.path().to_path_buf(),
                "test",
                brisk(),
                &media,
                video,
                None,
            )
            .await;
            assert!(matches!(outcome, Outcome::Completed(_)), "{outcome:?}");
            served.push(served_stream(dir.path()));
        }
        let nals = video_nals(&served[0]);
        assert!(nals.iter().all(|nal| kind(nal) != 63));
        assert!(nals.iter().any(|nal| kind(nal) == 62), "the RPUs stay");
        assert!(served[0] == served[1], "the served copy is unchanged");
    }

    /// FFmpeg's strip filter discards a picture it cannot parse and carries on,
    /// so the segmenter must not end the film over one either.
    #[tokio::test]
    async fn a_damaged_picture_does_not_end_a_stripped_dolby_vision_copy() {
        let kind = |nal: &Vec<u8>| (nal[0] >> 1) & 63;
        let source = plurx_core::testfixtures::synthetic_dv_vector("p7-fel");
        let media = hevc_source(Some("dolby_vision"));
        let units = video_nals(&source);
        let layers: Vec<usize> = (0..units.len())
            .filter(|&n| kind(&units[n]) == 62)
            .collect();
        assert!(layers.len() > 4, "the source needs several pictures");
        let (hit, next) = (layers[2], layers[3]);
        // Each picture ends with its RPU, so the unit after one opens a picture.
        let overrun = |unit: usize| {
            let mut framed = (units[unit].len() as u32).to_be_bytes().to_vec();
            framed.extend_from_slice(&units[unit]);
            let at: Vec<usize> = source
                .windows(framed.len())
                .enumerate()
                .filter_map(|(at, bytes)| (bytes == framed).then_some(at))
                .collect();
            // Equal units repeat in the fixture; pick this one by its turn.
            let equal = |units: &[Vec<u8>], of: &Vec<u8>| units.iter().filter(|u| *u == of).count();
            assert_eq!(
                at.len(),
                equal(&units, &units[unit]),
                "every match is a unit"
            );
            let turn = equal(&units[..unit], &units[unit]);
            let mut damaged = source.to_vec();
            damaged[at[turn]] = 0x7f;
            damaged
        };
        let rest = |nals: &[Vec<u8>]| -> Vec<Vec<u8>> {
            nals.iter()
                .filter(|nal| !matches!(kind(nal), 32..=34 | 62 | 63))
                .cloned()
                .collect()
        };
        let mut emptied = rest(&units[..=hit]);
        emptied.push(vec![0x46, 0x01, 0x50]);
        emptied.extend(rest(&units[next + 1..]));
        for (what, damaged, expected) in [
            ("a damaged layer costs nothing", overrun(hit), rest(&units)),
            (
                "a damaged opening unit costs one picture",
                overrun(hit + 1),
                emptied,
            ),
        ] {
            let video =
                plurxd_media::copyseg::rolling_copy_video_options(&media, None, true, false, false);
            let dir = tempfile::tempdir().expect("scratch");
            let outcome = run(
                &damaged[..],
                dir.path().to_path_buf(),
                "test",
                brisk(),
                &media,
                video,
                None,
            )
            .await;
            assert!(
                matches!(outcome, Outcome::Completed(_)),
                "{what}: {outcome:?}"
            );
            let served = video_nals(&served_stream(dir.path()));
            assert!(
                served.iter().all(|nal| !matches!(kind(nal), 62 | 63)),
                "{what}"
            );
            assert!(rest(&served) == expected, "{what}");
        }
    }

    /// A converting HLS session (Profile 7 FEL → 8.1) keeps the blocks it
    /// has no reading for in every served RPU.
    #[tokio::test]
    async fn a_converting_hls_session_keeps_unread_extension_blocks() {
        let source = plurx_core::testfixtures::synthetic_dv_vector("p7-fel");
        let (media, video) = converting();
        let dir = tempfile::tempdir().expect("scratch");
        let outcome = run(
            &source[..],
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &media,
            video,
            None,
        )
        .await;
        assert!(matches!(outcome, Outcome::Completed(_)), "{outcome:?}");
        let frames = plurx_core::testfixtures::assert_dv_blocks_kept(
            "HLS copy, converted to 8.1",
            &source,
            &served_stream(dir.path()),
            Some(0),
            plurx_core::testfixtures::BlockKeeping::Unread,
        );
        assert_eq!(
            frames,
            plurx_core::transcode::dv_ext_blocks::fmp4_frame_blocks(&source)
                .expect("source")
                .len()
        );
    }

    /// The brand also goes when the record was never ours to remove.
    ///
    /// The other half of the same contradiction, and it needs its own session
    /// because the removal and the sanitizer cover for each other otherwise:
    /// deleting either one alone leaves the test above green, because whichever
    /// still runs rewrites the brand. This is the case only the sanitizer
    /// reaches — a session that does NOT strip, on an ffmpeg whose own
    /// `dovi_rpu` filter emptied the sample entry while movenc had already
    /// written `dby1` from the source's side data.
    #[tokio::test]
    async fn a_session_that_strips_nothing_still_drops_a_brand_with_no_record() {
        let feed = with_a_dolby_brand_and_no_record(&plurx_core::testfixtures::pipe("clean-cra"));
        let dir = tempfile::tempdir().expect("scratch");
        let outcome = run(
            &feed[..],
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &plain().0,
            plain().1,
            None,
        )
        .await;
        assert!(
            matches!(outcome, Outcome::Completed(_)),
            "the session must finish to write an init: {outcome:?}"
        );
        let init = std::fs::read(dir.path().join("init.mp4")).expect("init.mp4");
        assert!(
            !init.windows(4).any(|f| f == b"dby1"),
            "a Dolby Vision brand over a sample entry with no record is the \
             contradictory init AVPlayer refuses outright"
        );
    }

    /// A pipe whose init carries the Profile 7 record a stripping muxer copies
    /// out of the source container, plus the `dby1` brand movenc writes beside
    /// it. Exactly the shape `filter_units` leaves on an ffmpeg without
    /// `dovi_rpu`: the layers gone from every sample, the claim still in the
    /// sample entry.
    fn with_a_stale_dolby_vision_record(feed: &[u8]) -> Vec<u8> {
        let mut reader = FragmentReader::new();
        reader.push(feed);
        let Some(Unit::Init(mut init)) = reader.next_unit().expect("parses") else {
            panic!("the fixture opens with an init");
        };
        let record = plurx_core::fmp4::DolbyVisionRecord::new(7, 6, true, true, false, 0)
            .expect("a describable record");
        assert!(fmp4::set_dolby_vision_record(&mut init, &record).expect("insert"));
        init.bytes[8..12].copy_from_slice(b"dby1");
        let mut out = init.bytes.clone();
        out.extend_from_slice(&feed[init_len(feed)..]);
        out
    }

    /// A pipe whose init carries the `dby1` brand and no record — what
    /// ffmpeg's own `dovi_rpu=strip=1` leaves, because it empties the sample
    /// entry while movenc has already written the brand from the source's
    /// side data.
    fn with_a_dolby_brand_and_no_record(feed: &[u8]) -> Vec<u8> {
        let mut out = feed.to_vec();
        assert_eq!(&out[4..8], b"ftyp", "the fixture opens with an ftyp");
        out[8..12].copy_from_slice(b"dby1");
        out
    }

    /// How many bytes of `feed` the initialization segment occupies.
    fn init_len(feed: &[u8]) -> usize {
        let mut at = 0;
        while at + 8 <= feed.len() {
            let size = u32::from_be_bytes(feed[at..at + 4].try_into().expect("size")) as usize;
            let kind = &feed[at + 4..at + 8];
            at += size;
            if kind == b"moov" {
                return at;
            }
        }
        panic!("the fixture has no moov");
    }

    /// A source and options that ask for nothing: an ordinary HDR10 HEVC copy.
    /// What most of this module's sessions are.
    fn plain() -> (MediaFile, plurx_core::transcode::CopyVideoOptions) {
        (
            hevc_source(None),
            plurx_core::transcode::CopyVideoOptions::new(true, false),
        )
    }

    /// …and the one shape that asks for the record to go: a Dolby Vision
    /// source, stripped, on an ffmpeg with no `dovi_rpu`.
    fn half_stripping() -> (MediaFile, plurx_core::transcode::CopyVideoOptions) {
        (
            hevc_source(Some("dolby_vision")),
            plurx_core::transcode::CopyVideoOptions::new(false, false),
        )
    }

    fn converting() -> (MediaFile, plurx_core::transcode::CopyVideoOptions) {
        let mut source = hevc_source(Some("dolby_vision"));
        source.dolby_vision = plurx_core::domain::DolbyVisionFacts {
            profile: Some(7),
            level: Some(6),
            bl_compat_id: Some(1),
            ..Default::default()
        };
        (
            source,
            plurx_core::transcode::CopyVideoOptions::new(true, true)
                .with_dolby_vision_conversion(true),
        )
    }

    fn hevc_source(hdr: Option<&str>) -> MediaFile {
        MediaFile {
            audio_equivalence: Vec::new(),
            downloaded_subtitles: Vec::new(),
            id: 1,
            item_id: 1,
            path: "/library/film.mkv".into(),
            size: 1,
            mtime: 1,
            duration_ms: Some(12_000),
            container: Some("mkv".into()),
            video_codec: Some("hevc".into()),
            video_codec_tag: None,
            field_order: None,
            video_profile: Some("Main 10".into()),
            width: Some(3840),
            height: Some(2160),
            bit_depth: Some(10),
            hdr: hdr.map(str::to_owned),
            hdr_format: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            hdr10plus_authored: None,
            bitrate: Some(1_000_000),
            audio_streams: vec![],
            subtitle_streams: vec![],
            scanned_at: 1,
            audio_offset_ms: 0,
            probed: true,
            dolby_vision: Default::default(),
        }
    }

    #[test]
    fn stripped_dolby_vision_init_drops_the_stale_dby1_brand() {
        let mut init = init_with_dolby_brand(false);
        assert!(sanitize_stale_dolby_brand(&mut init));
        assert!(!init.bytes.windows(4).any(|fourcc| fourcc == b"dby1"));
        assert_eq!(&init.bytes[24..28], b"iso6");
    }

    #[test]
    fn preserved_dolby_vision_init_keeps_its_dby1_brand() {
        let mut init = init_with_dolby_brand(true);
        assert!(!sanitize_stale_dolby_brand(&mut init));
        assert!(init.bytes.windows(4).any(|fourcc| fourcc == b"dby1"));
    }

    #[tokio::test]
    async fn emitted_hvc1_refuses_an_incomplete_decoder_configuration_without_a_probe_hint() {
        let mut feed = pipe("closed-gop");
        // The fixture pipe has removed in-band parameter sets. Leave hvcC
        // structurally valid but turn its PPS into a duplicate SPS so no
        // hidden sample data can complete the configuration.
        replace_hvcc_array_type(&mut feed, 34, 33);
        let dir = crate::test_tempdir().expect("tempdir");
        let outcome = run(
            &feed[..],
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &plain().0,
            plain().1,
            None,
        )
        .await;
        let Outcome::InvalidHevcConfiguration(reason) = outcome else {
            panic!("an incomplete emitted hvcC was not terminal: {outcome:?}");
        };
        assert!(reason.contains("complete VPS/SPS/PPS"), "{reason}");
        assert!(!dir.path().join("init.mp4").exists());
        assert!(!dir.path().join("index.m3u8").exists());
    }

    /// FFmpeg tags a preserved Profile 5 copy `dvh1` and leaves every
    /// `array_completeness` flag clear, whatever the source's header said.
    #[tokio::test]
    async fn dvh1_with_parameter_sets_only_in_the_header_publishes_until_contradicted() {
        // The fixture pipe carries its parameter sets only in hvcC.
        let mut feed = pipe("closed-gop");
        let tag = feed
            .windows(4)
            .position(|window| window == b"hvc1" || window == b"hev1")
            .expect("HEVC sample entry");
        // `ftyp` never carries these brands here; the entry is the first match.
        assert!(tag > 32, "matched a brand, not the sample entry");
        feed[tag..tag + 4].copy_from_slice(b"dvh1");
        for kind in 32..=34 {
            clear_hvcc_array_completeness(&mut feed, kind);
        }
        let mut reader = fmp4::FragmentReader::new();
        reader.push(&feed);
        let mut init = None;
        let mut fragments = Vec::new();
        while let Some(unit) = reader.next_unit().expect("fixture parses") {
            match unit {
                fmp4::Unit::Init(parsed) => init = Some(parsed),
                fmp4::Unit::Fragment(fragment) => fragments.push(fragment),
                _ => {}
            }
        }
        let init = init.expect("fixture init");
        assert!(fmp4::validate_hevc_sample_entries(&init).is_err());
        let mut source = hevc_source(Some("dolby_vision"));
        source.dolby_vision.profile = Some(5);
        let options = plurx_core::transcode::CopyVideoOptions::new(true, true)
            .with_parameter_set_retention(true);

        for contradicted in [false, true] {
            let mut pieces = fragments.clone();
            if contradicted {
                let video = init.video().expect("video").id;
                fmp4::rewrite_video_samples(
                    pieces.last_mut().expect("fragments"),
                    &init.tracks,
                    video,
                    |sample| {
                        let mut sample = sample.to_vec();
                        sample.extend_from_slice(&[0, 0, 0, 3, 0x44, 1, 0xff]);
                        Ok(sample)
                    },
                )
                .expect("inject a different PPS");
            }
            let mut input = init.bytes.clone();
            for fragment in &pieces {
                input.extend_from_slice(&fragment.bytes);
            }
            let dir = crate::test_tempdir().expect("tempdir");
            let outcome = run(
                &input[..],
                dir.path().to_path_buf(),
                "test",
                brisk(),
                &source,
                options,
                None,
            )
            .await;
            if contradicted {
                let Outcome::InvalidHevcConfiguration(reason) = outcome else {
                    panic!("a contradicted dvh1 copy was not terminal: {outcome:?}");
                };
                // The per-sample guard's own refusal, not the init check's.
                assert!(
                    reason.contains("contradicts its decoder configuration"),
                    "{reason}"
                );
                assert!(!playlist(dir.path()).contains("#EXT-X-ENDLIST"));
                continue;
            }
            let Outcome::Completed(counts) = outcome else {
                panic!("a header-only dvh1 copy did not publish: {outcome:?}");
            };
            assert!(counts.segments > 0);
            let mut served = fmp4::FragmentReader::new();
            served.push(&std::fs::read(dir.path().join("init.mp4")).expect("init.mp4"));
            let Some(fmp4::Unit::Init(served)) = served.next_unit().expect("init parses") else {
                panic!("init.mp4 is not an init");
            };
            assert_eq!(
                fmp4::validate_hevc_sample_entries(&served).expect("publishable"),
                fmp4::HevcSampleEntryLayout::Single
            );
            assert!(playlist(dir.path()).contains("#EXT-X-ENDLIST"));
        }
    }

    #[tokio::test]
    async fn validated_multi_entry_hevc_feed_requests_fallback_before_publication() {
        let feed = plurx_core::testfixtures::pipe_with_distinct_hevc_sample_entries("closed-gop");
        let dir = crate::test_tempdir().expect("tempdir");
        let outcome = run(
            &feed[..],
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &plain().0,
            plain().1,
            None,
        )
        .await;
        let Outcome::Unsupported(reason) = outcome else {
            panic!("a validated multi-entry init did not request fallback: {outcome:?}");
        };
        assert!(reason.contains("2 HEVC sample entries"), "{reason}");
        assert!(!dir.path().join("init.mp4").exists());
        assert!(!dir.path().join("index.m3u8").exists());
    }

    /// Opt-in, end to end on a real jellyfin-ffmpeg 8 copy pipe (production
    /// arguments, `extract_extradata` in the chain): the repeated sample
    /// description is collapsed and the session publishes a one-description
    /// init instead of asking for the fallback.
    /// `PLURX_FFMPEG8_MULTI_STSD_PIPE=<file.mp4>`.
    #[tokio::test]
    #[ignore = "needs a captured ffmpeg 8 copy pipe"]
    async fn captured_ffmpeg8_copy_pipe_publishes_one_description() {
        let path = std::env::var("PLURX_FFMPEG8_MULTI_STSD_PIPE").expect("set the capture path");
        let feed = std::fs::read(path).expect("reading the capture");
        let dir = crate::test_tempdir().expect("tempdir");
        let outcome = run(
            &feed[..],
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &plain().0,
            plain().1,
            None,
        )
        .await;
        let Outcome::Completed(counts) = outcome else {
            panic!("the ffmpeg 8 pipe did not publish: {outcome:?}");
        };
        assert!(counts.segments >= 2, "{counts:?}");
        let init = std::fs::read(dir.path().join("init.mp4")).expect("init.mp4");
        let mut reader = fmp4::FragmentReader::new();
        reader.push(&init);
        let Some(fmp4::Unit::Init(init)) = reader.next_unit().expect("init parses") else {
            panic!("init.mp4 is not an init");
        };
        assert_eq!(
            fmp4::validate_hevc_sample_entries(&init).expect("valid"),
            fmp4::HevcSampleEntryLayout::Single
        );
    }

    #[tokio::test]
    #[ignore = "needs a private FFmpeg dvh1 capture; PLURX_DVH1_CAPTURE"]
    async fn captured_dvh1_rolling_options_publish_and_reject_unproven_samples() {
        let feed = std::fs::read(std::env::var("PLURX_DVH1_CAPTURE").expect("capture path"))
            .expect("capture");
        let (mut source, _) = plain();
        source.video_codec = Some("hevc".into());
        source.hdr = Some("dolby_vision".into());
        source.dolby_vision.profile = Some(5);
        let options = plurxd_media::copyseg::rolling_copy_video_options(
            &source,
            Some(r#"{"streams":[{"codec_type":"video","codec_name":"hevc","extradata_size":23}]}"#),
            true,
            true,
            false,
        );
        assert!(options.retains_hevc_parameter_sets());
        assert!(options.promotes_parameter_sets());
        let mut reader = fmp4::FragmentReader::new();
        reader.push(&feed);
        let mut original_init = None;
        let mut fragments = Vec::new();
        while let Some(unit) = reader.next_unit().expect("capture parses") {
            match unit {
                fmp4::Unit::Init(init) => original_init = Some(init),
                fmp4::Unit::Fragment(f) => fragments.push(f),
                _ => {}
            }
        }
        let original_init = original_init.expect("init");
        let video = original_init.video().expect("video").id;
        assert!(fragments.len() >= 3, "capture needs three GOPs");
        fn payloads(fragments: &[fmp4::Fragment], id: u32, hevc: bool) -> Vec<Vec<u8>> {
            let mut result = Vec::new();
            for f in fragments {
                for track in f.tracks.iter().filter(|track| track.track_id == id) {
                    for run in &track.runs {
                        let mut at = run.data_offset;
                        for sample in &run.samples {
                            let end = at + sample.size as usize;
                            if hevc {
                                while at < end {
                                    let len = u32::from_be_bytes(
                                        f.bytes[at..at + 4].try_into().expect("length"),
                                    ) as usize;
                                    let nal = &f.bytes[at + 4..at + 4 + len];
                                    if !matches!((nal[0] >> 1) & 63, 32..=34) {
                                        result.push(nal.to_vec());
                                    }
                                    at += 4 + len;
                                }
                            } else {
                                result.push(f.bytes[at..end].to_vec());
                            }
                            at = end;
                        }
                    }
                }
            }
            result
        }

        for fault in [
            "none",
            "first-nonkey",
            "later-pps",
            "later-malformed",
            "second-init",
        ] {
            let mut pieces = fragments.clone();
            if fault != "none" && fault != "second-init" {
                let index = if fault == "first-nonkey" {
                    0
                } else {
                    pieces.len() - 1
                };
                let mut sample = 0;
                fmp4::rewrite_video_samples(
                    &mut pieces[index],
                    &original_init.tracks,
                    video,
                    |bytes| {
                        sample += 1;
                        let mut bytes = bytes.to_vec();
                        if sample == 2 {
                            if fault == "later-malformed" {
                                bytes.push(0);
                            } else {
                                bytes.extend_from_slice(&[0, 0, 0, 3, 0x44, 1, 0xff]);
                                bytes.extend_from_slice(&[
                                    0, 0, 0, 6, 0x4e, 1, 0xde, 0xad, 0xbe, 0xef,
                                ]);
                            }
                        }
                        Ok(bytes)
                    },
                )
                .expect("fault injection");
                assert!(sample >= 2);
            }
            let mut input = original_init.bytes.clone();
            for (index, fragment) in pieces.iter().enumerate() {
                if fault == "second-init" && index == 1 {
                    input.extend_from_slice(&original_init.bytes);
                }
                input.extend_from_slice(&fragment.bytes);
            }
            let dir = crate::test_tempdir().expect("scratch");
            let outcome = run(
                &input[..],
                dir.path().to_path_buf(),
                "test",
                brisk(),
                &source,
                options,
                None,
            )
            .await;
            let mut published_fragments = Vec::new();
            if let Ok(bytes) = std::fs::read(dir.path().join("init.mp4")) {
                let mut served = fmp4::FragmentReader::new();
                served.push(&bytes);
                let Some(fmp4::Unit::Init(served_init)) = served.next_unit().expect("served init")
                else {
                    panic!("init");
                };
                for name in std::fs::read_to_string(dir.path().join("index.m3u8"))
                    .unwrap_or_default()
                    .lines()
                    .filter(|line| !line.starts_with('#') && !line.is_empty())
                {
                    served.push(&std::fs::read(dir.path().join(name)).expect("published segment"));
                    while let Some(unit) = served.next_unit().expect("published fragment") {
                        if let fmp4::Unit::Fragment(fragment) = unit {
                            fmp4::validate_rolling_dvh1_fragment(&served_init, &fragment)
                                .expect("no contradictory media was published");
                            for track in fragment
                                .tracks
                                .iter()
                                .filter(|track| track.track_id == video)
                            {
                                for run in &track.runs {
                                    let mut pos = run.data_offset;
                                    for sample in &run.samples {
                                        let end = pos + sample.size as usize;
                                        while pos < end {
                                            let len = u32::from_be_bytes(
                                                fragment.bytes[pos..pos + 4]
                                                    .try_into()
                                                    .expect("length"),
                                            )
                                                as usize;
                                            assert!(
                                                !matches!(
                                                    (fragment.bytes[pos + 4] >> 1) & 63,
                                                    32..=34
                                                ),
                                                "served dvh1 must be out-of-band"
                                            );
                                            pos += 4 + len;
                                        }
                                    }
                                }
                            }
                            published_fragments.push(fragment);
                        }
                    }
                }
            }
            if fault == "none" {
                let Outcome::Completed(counts) = outcome else {
                    panic!("{outcome:?}");
                };
                assert!(counts.segments > 0);
                let pictures = payloads(&fragments, video, true);
                assert!(
                    pictures.iter().any(|nal| (nal[0] >> 1) & 63 == 62),
                    "actual P5 RPU"
                );
                assert_eq!(
                    payloads(&published_fragments, video, true),
                    pictures,
                    "RPU and picture bytes unchanged"
                );
                for track in original_init
                    .tracks
                    .iter()
                    .filter(|track| track.kind == TrackKind::Audio)
                {
                    assert_eq!(
                        payloads(&published_fragments, track.id, false),
                        payloads(&fragments, track.id, false),
                        "audio unchanged"
                    );
                }

                let mut reader = fmp4::FragmentReader::new();
                reader.push(&std::fs::read(dir.path().join("init.mp4")).expect("init"));
                let Some(fmp4::Unit::Init(init)) = reader.next_unit().expect("init parses") else {
                    panic!("init");
                };
                fmp4::validate_hevc_decoder_configuration(&init).expect("valid repaired init");
                assert_eq!(
                    fmp4::dolby_vision_record(&init)
                        .expect("DV")
                        .expect("DV")
                        .profile,
                    5
                );
                assert!(playlist(dir.path()).contains("#EXT-X-ENDLIST"));
            } else {
                assert!(
                    matches!(outcome, Outcome::InvalidHevcConfiguration(_)),
                    "{fault}: {outcome:?}"
                );
                let playlist =
                    std::fs::read_to_string(dir.path().join("index.m3u8")).unwrap_or_default();
                assert!(!playlist.contains("#EXT-X-ENDLIST"));
                let published = payloads(&published_fragments, video, true);
                let fault_index = if fault == "first-nonkey" {
                    0
                } else if fault == "second-init" {
                    1
                } else {
                    fragments.len() - 1
                };
                let safe_prefix = payloads(&fragments[..fault_index], video, true);
                assert!(
                    published.len() <= safe_prefix.len(),
                    "no payload from the faulting fragment"
                );
                assert_eq!(
                    published,
                    safe_prefix[..published.len()],
                    "published media is an unchanged safe prefix"
                );
                assert!(
                    !published
                        .iter()
                        .any(|nal| nal.as_slice() == [0x4e, 1, 0xde, 0xad, 0xbe, 0xef]),
                    "fault fragment was never published"
                );
                if fault == "first-nonkey" {
                    assert!(!dir.path().join("init.mp4").exists());
                }
                if fault.starts_with("later-") {
                    assert!(
                        playlist.contains("#EXTINF"),
                        "must fail after prior publication"
                    );
                }
            }
        }
    }

    /// The whole point, end to end: given a source that offers clean cut
    /// points, every boundary lands on one.
    #[tokio::test]
    async fn a_session_on_a_source_with_clean_points_publishes_only_clean_cuts() {
        let (dir, outcome) = session("clean-cra", brisk()).await;
        let Outcome::Completed(counts) = outcome else {
            panic!("the segmenter did not run: {outcome:?}");
        };
        assert!(counts.segments >= 2, "{counts:?}");
        assert_eq!(
            counts.ceiling_cuts, 0,
            "a ceiling cut with clean points available"
        );
        assert_eq!(counts.unparseable, 0);
        // Every cut but the last (which ended because the film did) is clean.
        assert_eq!(counts.clean_cuts, counts.segments - 1);

        let text = playlist(dir.path());
        assert!(text.ends_with("#EXT-X-ENDLIST\n"), "{text}");
        assert_eq!(
            text.matches(".m4s\n").count() as u64,
            counts.segments,
            "the playlist and the counts disagree"
        );
        for i in 0..counts.segments {
            assert!(dir.path().join(format!("seg{i:05}.m4s")).exists());
        }
        assert!(dir.path().join("init.mp4").exists());
    }

    /// And the honest half: a source with no clean point still makes progress,
    /// and the counts say what it cost.
    #[tokio::test]
    async fn a_source_with_no_clean_points_cuts_at_the_ceiling_and_says_so() {
        let limits = Limits {
            floor_seconds: 3,
            first_floor_seconds: 1,
            max_bytes: 300_000,
            max_seconds: 15,
            target_seconds: 16,
            publish_gate_secs: 0,
        };
        let (dir, outcome) = session("open-gop", limits).await;
        let Outcome::Completed(counts) = outcome else {
            panic!("the segmenter did not run: {outcome:?}");
        };
        assert!(counts.ceiling_cuts >= 1, "{counts:?}");
        assert_eq!(counts.clean_cuts, 0, "there was no clean point to find");
        let line = summary(&counts);
        assert!(
            line.contains(&format!("ceiling cuts {}", counts.ceiling_cuts)),
            "the log line hides the cuts that still cost a frame: {line}"
        );
        assert!(playlist(dir.path()).ends_with("#EXT-X-ENDLIST\n"));
    }

    /// The playlist is the interface to everything downstream — the session's
    /// segment index, the ahead-window suspend, the GC, perf-report. Feed it
    /// to the parser the producer uses on real cached parts.
    #[tokio::test]
    async fn the_playlist_matches_the_template_and_produce_can_parse_it() {
        let (dir, outcome) = session("clean-cra", brisk()).await;
        let Outcome::Completed(counts) = outcome else {
            panic!("{outcome:?}");
        };
        let text = playlist(dir.path());

        for tag in [
            "#EXTM3U\n",
            "#EXT-X-VERSION:7\n",
            "#EXT-X-MEDIA-SEQUENCE:0\n",
            "#EXT-X-PLAYLIST-TYPE:EVENT\n",
            "#EXT-X-MAP:URI=\"init.mp4\"\n",
        ] {
            assert!(text.contains(tag), "playlist is missing {tag}: {text}");
        }
        assert!(
            !text.contains("INDEPENDENT-SEGMENTS"),
            "a claim a ceiling cut makes false"
        );

        // TARGETDURATION is fixed before the first response. It covers every
        // segment rather than following the longest segment published so far,
        // because a target that grows under a client holding an earlier
        // snapshot violates the rolling-presentation contract.
        let longest = text
            .lines()
            .filter_map(|l| l.strip_prefix("#EXTINF:"))
            .filter_map(|l| l.split(',').next()?.parse::<f64>().ok())
            .fold(0.0f64, f64::max);
        let declared: u32 = text
            .lines()
            .find_map(|l| l.strip_prefix("#EXT-X-TARGETDURATION:"))
            .and_then(|v| v.trim().parse().ok())
            .expect("a target duration");
        assert_eq!(declared, brisk().target_seconds);
        assert!(
            longest <= f64::from(declared),
            "TARGETDURATION {declared} does not cover a {longest:.3}s segment"
        );

        let part = crate::produce::Part::from_playlist(&text);
        assert_eq!(part.segments.len() as u64, counts.segments);
        assert_eq!(part.durations_ms.len() as u64, counts.segments);
        let total: i64 = part.durations_ms.iter().sum();
        assert!(
            (11_900..=12_100).contains(&total),
            "produce read {total}ms out of a 12 s fixture"
        );
    }

    /// The startup stall, as a test. A player's runway when it loads a live
    /// playlist is the first segment and nothing else; its next chance to see
    /// a second one is one TARGETDURATION away. So the first segment must be
    /// short and the tag must be honest, or the picture stops the moment
    /// segment zero runs out — which is exactly what Safari did, 5631 ms at
    /// 9.2 s, on a server 55 seconds ahead.
    #[tokio::test]
    async fn the_first_segment_is_short_and_the_playlist_says_so() {
        let (dir, outcome) = session("clean-cra", Limits::default()).await;
        let Outcome::Completed(counts) = outcome else {
            panic!("{outcome:?}");
        };
        assert!(counts.segments >= 2, "{counts:?}");
        let text = playlist(dir.path());
        let extinf: Vec<f64> = text
            .lines()
            .filter_map(|l| l.strip_prefix("#EXTINF:"))
            .filter_map(|l| l.split(',').next()?.parse::<f64>().ok())
            .collect();
        let declared: u32 = text
            .lines()
            .find_map(|l| l.strip_prefix("#EXT-X-TARGETDURATION:"))
            .and_then(|v| v.trim().parse().ok())
            .expect("a target duration");

        // Short enough that the first reload arrives before it runs out.
        assert!(
            extinf[0] < declared as f64,
            "the first segment is {}s against a {declared}s reload interval — \
             the player runs dry before it can learn segment 1 exists",
            extinf[0]
        );
        // And short in absolute terms: this is the whole startup buffer.
        assert!(extinf[0] <= 4.0, "first segment {}s", extinf[0]);
        // The shipped floor still governs everything after it.
        for (i, d) in extinf.iter().enumerate().skip(1).take(extinf.len() - 2) {
            assert!(
                *d >= COPY_SEGMENT_SECONDS as f64,
                "segment {i} is {d}s, under the {COPY_SEGMENT_SECONDS}s floor"
            );
        }
    }

    /// A killed session — the pipe stops mid-fragment. What is on disk has to
    /// be exactly what was complete: no `.tmp` residue for the serving layer
    /// to trip over, and no ENDLIST claiming a film that ends early.
    #[tokio::test]
    async fn a_killed_session_leaves_no_tmp_files_and_no_endlist() {
        let dir = crate::test_tempdir().expect("tempdir");
        let feed = pipe("clean-cra");
        // Two thirds of the stream, which lands inside a fragment.
        let cut = feed.len() * 2 / 3;
        let outcome = run(
            &feed[..cut],
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &plain().0,
            plain().1,
            None,
        )
        .await;
        let Outcome::ReaderFailed { counts, .. } = outcome else {
            panic!("{outcome:?}");
        };
        assert!(counts.segments >= 1);

        let names = segment_files(dir.path());
        assert!(
            !names.iter().any(|n| n.ends_with(".tmp")),
            "left a partial file behind: {names:?}"
        );
        let text = playlist(dir.path());
        assert!(!text.contains("ENDLIST"), "claimed the film ended: {text}");
        assert_eq!(text.matches(".m4s\n").count() as u64, counts.segments);
    }

    /// The publish gate: segments land on disk from the start, but the
    /// playlist does not exist until the cushion does. A session killed
    /// before the gate fills leaves segment files and NO playlist — the
    /// player was never told anything, which is the property the whole gate
    /// stands on (a client that can't see the live edge can't start at it).
    #[tokio::test]
    async fn the_publish_gate_holds_the_playlist_while_segments_land() {
        let dir = crate::test_tempdir().expect("tempdir");
        let feed = pipe("clean-cra");
        // Mid-fragment, so nothing mistakes this for end of stream — EOF is
        // the one thing allowed to open the gate early.
        let cut = feed.len() * 2 / 3;
        let mut limits = brisk();
        limits.publish_gate_secs = 999;
        let outcome = run(
            &feed[..cut],
            dir.path().to_path_buf(),
            "test",
            limits,
            &plain().0,
            plain().1,
            None,
        )
        .await;
        let Outcome::ReaderFailed { counts, .. } = outcome else {
            panic!("{outcome:?}");
        };
        assert!(counts.segments >= 1, "{counts:?}");
        assert!(
            !dir.path().join("index.m3u8").exists(),
            "the gate published a playlist {} segments into a 999 s hold",
            counts.segments
        );
        // The work itself was not held back — only the announcement.
        assert!(dir.path().join("init.mp4").exists());
        for i in 0..counts.segments {
            assert!(dir.path().join(format!("seg{i:05}.m4s")).exists());
        }
    }

    /// And the gate opening mid-stream: once the cushion of media exists, the
    /// first playlist published lists all of it, and every later segment
    /// republishes as before. Same truncated feed as above, a gate the
    /// fixture can actually fill.
    #[tokio::test]
    async fn the_gate_opens_mid_stream_and_the_first_playlist_lists_the_cushion() {
        let dir = crate::test_tempdir().expect("tempdir");
        let feed = pipe("clean-cra");
        let cut = feed.len() * 2 / 3;
        let mut limits = brisk();
        limits.publish_gate_secs = 4;
        let outcome = run(
            &feed[..cut],
            dir.path().to_path_buf(),
            "test",
            limits,
            &plain().0,
            plain().1,
            None,
        )
        .await;
        let Outcome::ReaderFailed { counts, .. } = outcome else {
            panic!("{outcome:?}");
        };
        assert!(
            counts.segments >= 2,
            "the fixture no longer cuts two segments by two thirds in — \
             re-derive this test's cut point: {counts:?}"
        );
        let text = playlist(dir.path());
        assert_eq!(
            text.matches(".m4s\n").count() as u64,
            counts.segments,
            "once open, the playlist must keep step with every segment: {text}"
        );
        let listed: f64 = text
            .lines()
            .filter_map(|l| l.strip_prefix("#EXTINF:"))
            .filter_map(|l| l.split(',').next()?.parse::<f64>().ok())
            .sum();
        assert!(
            listed >= 4.0,
            "the gate opened at {listed:.3}s of media against a 4 s line"
        );
        assert!(!text.contains("ENDLIST"), "{text}");
    }

    /// End of stream overrides the gate: a film shorter than the cushion
    /// publishes whole — ENDLIST and all — the moment it finishes. The first
    /// playlist a player loads is simply VOD.
    #[tokio::test]
    async fn a_film_shorter_than_the_gate_still_publishes_whole_at_eof() {
        let mut limits = brisk();
        limits.publish_gate_secs = 999;
        let (dir, outcome) = session("clean-cra", limits).await;
        let Outcome::Completed(counts) = outcome else {
            panic!("{outcome:?}");
        };
        assert!(counts.segments >= 2, "{counts:?}");
        let text = playlist(dir.path());
        assert!(
            text.ends_with("#EXT-X-ENDLIST\n"),
            "a finished film must say so however few segments it has: {text}"
        );
        assert_eq!(text.matches(".m4s\n").count() as u64, counts.segments);
    }

    /// EOF may be where the reader first proves a structural incompatibility:
    /// final tail splitting rejects a sample longer than the HLS ceiling. A
    /// local playlist can already exist by then, but only the actor knows
    /// whether any response was admitted, so the reader must preserve the
    /// typed Unsupported fact rather than inventing publication policy.
    #[tokio::test]
    async fn an_unsupported_final_tail_stays_typed_after_local_playlist_creation() {
        let mut limits = brisk();
        limits.max_seconds = 0;
        let (dir, outcome) = session("clean-cra", limits).await;
        let Outcome::Unsupported(reason) = outcome else {
            panic!("the EOF structural failure lost its typed outcome: {outcome:?}");
        };
        assert!(reason.contains("sample longer than"), "{reason}");
        assert!(
            dir.path().join("index.m3u8").exists(),
            "the fixture must prove local playlist creation cannot decide fallback"
        );
    }

    /// Malformed bytes are a failed reader, not evidence that the legal stream
    /// shape is unsupported and eligible for the one legacy retry.
    #[tokio::test]
    async fn an_unparseable_moov_is_reader_failure_not_fallback() {
        let dir = crate::test_tempdir().expect("tempdir");
        let mut feed = pipe("open-gop");
        // Corrupt the moov's first child box size. The box walk then runs past
        // its parent, which is the malformed case, not the truncated one.
        let head = 28 + 8; // past ftyp and the moov header
        feed[head..head + 4].copy_from_slice(&0xffff_ffffu32.to_be_bytes());
        let outcome = run(
            &feed[..],
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &plain().0,
            plain().1,
            None,
        )
        .await;
        assert!(
            matches!(outcome, Outcome::ReaderFailed { .. }),
            "a broken moov minted a fallback request: {outcome:?}"
        );
        assert!(!dir.path().join("index.m3u8").exists());
    }

    /// A chapter track in the init is the shape that broke Safari. Even with
    /// `-map_chapters -1` shutting it off at the source, a stream that somehow
    /// arrives carrying one must go to the legacy muxer rather than to a
    /// player: that output is known to be playable, and this one is known not
    /// to be.
    #[tokio::test]
    async fn a_track_this_path_never_asked_for_takes_the_fallback() {
        let src = plurx_core::testfixtures::source_with_chapters();
        // The pipe command WITHOUT the chapter strip — what shipped, and what
        // Safari refused.
        let out = std::process::Command::new(plurx_core::testfixtures::ffmpeg())
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&src)
            .args(["-map", "0:v:0", "-map", "0:a:0?", "-sn", "-c:v", "copy"])
            .args([
                "-tag:v",
                "hvc1",
                "-bsf:v",
                "filter_units=remove_types=32-34",
            ])
            .args([
                "-c:a",
                "aac",
                "-b:a",
                "256k",
                "-avoid_negative_ts",
                "make_zero",
            ])
            .args([
                "-movflags",
                "frag_keyframe+empty_moov+default_base_moof+delay_moov",
            ])
            .args(["-f", "mp4", "pipe:1"])
            .output()
            .expect("ffmpeg");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );

        let dir = crate::test_tempdir().expect("tempdir");
        let outcome = run(
            &out.stdout[..],
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &plain().0,
            plain().1,
            None,
        )
        .await;
        match outcome {
            Outcome::Unsupported(reason) => {
                assert!(reason.contains("never asked for"), "{reason}");
            }
            other => panic!("a chapter track was served to a player: {other:?}"),
        }
        assert!(!dir.path().join("index.m3u8").exists());
    }

    /// Nothing at all down the pipe is producer/read failure, not a structural
    /// capability decision from parsed media.
    #[tokio::test]
    async fn an_empty_pipe_is_reader_failure_not_fallback() {
        let dir = crate::test_tempdir().expect("tempdir");
        let outcome = run(
            &[][..],
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &plain().0,
            plain().1,
            None,
        )
        .await;
        assert!(
            matches!(outcome, Outcome::ReaderFailed { .. }),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn a_supported_reader_failure_is_not_a_fallback_request() {
        let dir = crate::test_tempdir().expect("tempdir");
        let outcome = run(
            BrokenPipe,
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &plain().0,
            plain().1,
            None,
        )
        .await;
        let Outcome::ReaderFailed { reason, counts } = outcome else {
            panic!("a pipe read error was not classified as reader failure: {outcome:?}");
        };
        assert!(reason.contains("fixture read failure"), "{reason}");
        assert_eq!(counts, SegmentCounts::default());
    }

    #[tokio::test]
    async fn missing_scratch_at_start_is_reader_failure_not_cancellation() {
        let feed = pipe("clean-cra");
        let dir = crate::test_tempdir().expect("tempdir");
        let path = dir.path().to_path_buf();
        std::fs::remove_dir_all(&path).expect("remove fixture session directory");
        let outcome = run(
            &feed[..],
            path,
            "test",
            brisk(),
            &plain().0,
            plain().1,
            None,
        )
        .await;
        assert!(
            matches!(outcome, Outcome::ReaderFailed { .. }),
            "a directory that never existed masqueraded as teardown: {outcome:?}"
        );
    }

    #[tokio::test]
    async fn a_file_at_the_scratch_path_is_reader_failure_not_cancellation() {
        let feed = pipe("clean-cra");
        let parent = crate::test_tempdir().expect("tempdir");
        let path = parent.path().join("not-a-directory");
        std::fs::write(&path, b"fixture").expect("write fixture file");
        let outcome = run(
            &feed[..],
            path,
            "test",
            brisk(),
            &plain().0,
            plain().1,
            None,
        )
        .await;
        let Outcome::ReaderFailed { reason, .. } = outcome else {
            panic!("a non-directory scratch path became cancellation: {outcome:?}");
        };
        assert!(reason.contains("not a directory"), "{reason}");
    }

    #[tokio::test]
    async fn scratch_removed_after_reader_start_is_cancellation() {
        let dir = crate::test_tempdir().expect("tempdir");
        let outcome = run(
            TeardownPipe {
                dir: dir.path().to_path_buf(),
            },
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &plain().0,
            plain().1,
            None,
        )
        .await;
        assert!(
            matches!(outcome, Outcome::Cancelled(_)),
            "session teardown became producer failure: {outcome:?}"
        );
    }

    /// Lab F8 (2026-10-11): a viewer's DELETE fences the session's scratch
    /// allocation, and a writer parked on a grant wakes to "retired while
    /// waiting for scratch capacity" before teardown removes the directory.
    /// That was logged as `copy segmenter reader failed` at ERROR on every
    /// ordinary release of a rolling session.
    #[tokio::test(start_paused = true)]
    async fn retirement_while_waiting_for_scratch_is_cancellation() {
        let starved = |retire: bool| {
            let ledger = crate::scratch_ledger::ScratchLedger::new();
            let permit = ledger.reserve(1_000, 1_000).expect("admission");
            let grants = WriteGrants::new(
                std::sync::Arc::clone(&ledger),
                permit.key(),
                std::sync::Arc::new(std::sync::atomic::AtomicI64::new(1_000)),
                0,
            );
            if retire {
                ledger.begin_retirement(permit.key()).expect("a live key");
            }
            (grants, permit)
        };
        let feed = pipe("clean-cra");

        let dir = crate::test_tempdir().expect("tempdir");
        let (grants, _permit) = starved(true);
        let outcome = run(
            &feed[..],
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &plain().0,
            plain().1,
            Some(grants),
        )
        .await;
        assert!(
            matches!(outcome, Outcome::Cancelled(_)),
            "retirement during a grant wait became producer failure: {outcome:?}"
        );

        // The same starved writer with nobody retiring it is a real failure:
        // the session could never publish, and that stays loud.
        let dir = crate::test_tempdir().expect("tempdir");
        let (grants, _permit) = starved(false);
        let outcome = run(
            &feed[..],
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &plain().0,
            plain().1,
            Some(grants),
        )
        .await;
        let Outcome::ReaderFailed { reason, .. } = outcome else {
            panic!("an unretired starved writer must stay a reader failure: {outcome:?}");
        };
        assert!(reason.contains("rolling_insufficient_capacity"), "{reason}");

        // An allocation the ledger no longer holds, under a live directory:
        // the writer stops waiting, but nothing says the session ended, so the
        // failure stays a loud reader failure rather than a quiet cancellation.
        let dir = crate::test_tempdir().expect("tempdir");
        let (grants, permit) = starved(false);
        drop(permit);
        let outcome = run(
            &feed[..],
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &plain().0,
            plain().1,
            Some(grants),
        )
        .await;
        assert!(
            matches!(outcome, Outcome::ReaderFailed { .. }),
            "a collected allocation under a live directory became cancellation: {outcome:?}"
        );
    }

    /// The pipe arrives in whatever pieces the kernel felt like, and a
    /// SIGSTOPped ffmpeg can leave minutes between them. Feeding the same
    /// bytes through a source that hands over a trickle at a time has to
    /// produce the identical session.
    #[tokio::test]
    async fn a_trickling_pipe_produces_the_same_session() {
        let (whole, whole_outcome) = session("clean-cra", brisk()).await;
        let dir = crate::test_tempdir().expect("tempdir");
        let feed = pipe("clean-cra");
        let trickle = tokio::io::BufReader::with_capacity(1, &feed[..]);
        let outcome = run(
            trickle,
            dir.path().to_path_buf(),
            "test",
            brisk(),
            &plain().0,
            plain().1,
            None,
        )
        .await;
        assert_eq!(outcome, whole_outcome);
        assert_eq!(playlist(dir.path()), playlist(whole.path()));
        assert_eq!(segment_files(dir.path()), segment_files(whole.path()));
    }

    /// The whole path, once, against a live ffmpeg: the real
    /// `copy_pipe_args`, a real child process, its real stdout, this reader,
    /// and real files on disk — and what comes out decodes frame for frame
    /// like the source.
    ///
    /// Every other test here feeds `run()` a byte slice, which is right for
    /// the disk semantics but proves nothing about the arguments or about
    /// reading from a pipe that arrives at ffmpeg's pace. This is the one that
    /// would notice if `copy_pipe_args` stopped producing a stream this reader
    /// can follow — the exact failure that would silently put every copy
    /// session on the legacy fallback with only a log line to say so.
    #[tokio::test]
    async fn a_live_ffmpeg_pipe_produces_a_session_that_decodes_like_the_source() {
        use plurx_core::domain::MediaFile;
        use plurx_core::transcode::{copy_pipe_args, Pacing};

        let src = plurx_core::testfixtures::source("clean-cra");
        let file = MediaFile {
            audio_equivalence: Vec::new(),
            downloaded_subtitles: Vec::new(),
            id: 1,
            item_id: 1,
            path: src.clone(),
            size: 1,
            mtime: 1,
            duration_ms: Some(12_000),
            container: Some("mkv".into()),
            video_codec: Some("hevc".into()),
            video_codec_tag: None,
            field_order: None,
            video_profile: Some("Main".into()),
            width: Some(640),
            height: Some(360),
            bit_depth: Some(8),
            hdr: None,
            hdr_format: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            hdr10plus_authored: None,
            bitrate: Some(1_000_000),
            audio_streams: vec![],
            subtitle_streams: vec![],
            scanned_at: 1,
            audio_offset_ms: 0,
            probed: true,
            dolby_vision: Default::default(),
        };
        // Unpaced: the pacing flags are the daemon's business and a 12 s
        // fixture read at 2× would just make the test slow.
        let args = copy_pipe_args(&file, 0.0, None, true, Pacing::unpaced(), false);
        let mut child = tokio::process::Command::new(plurx_core::testfixtures::ffmpeg())
            .args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawning ffmpeg");
        let stdout = child.stdout.take().expect("stdout pipe");

        let dir = crate::test_tempdir().expect("tempdir");
        let limits = Limits {
            floor_seconds: 3,
            first_floor_seconds: 1,
            max_bytes: 48_000_000,
            max_seconds: 15,
            target_seconds: 16,
            publish_gate_secs: 0,
        };
        let outcome = run(
            stdout,
            dir.path().to_path_buf(),
            "live",
            limits,
            &plain().0,
            plain().1,
            None,
        )
        .await;
        let _ = child.wait().await;

        let Outcome::Completed(counts) = outcome else {
            panic!("a live ffmpeg pipe was not readable: {outcome:?}");
        };
        assert!(counts.segments >= 2, "{counts:?}");
        assert_eq!(counts.unparseable, 0, "{counts:?}");
        assert_eq!(
            counts.ceiling_cuts, 0,
            "a clean source cut dirty: {counts:?}"
        );
        let text = playlist(dir.path());
        assert!(text.ends_with("#EXT-X-ENDLIST\n"), "{text}");

        // init + every segment, concatenated, against the source. framemd5
        // hashes each frame WITH its pts and duration, so a reordered,
        // retimed or dropped frame all fail here.
        let mut cat = std::fs::read(dir.path().join("init.mp4")).expect("init.mp4");
        for i in 0..counts.segments {
            let seg = dir.path().join(format!("seg{i:05}.m4s"));
            cat.extend_from_slice(&std::fs::read(&seg).expect("segment"));
        }
        let candidate = dir.path().join("candidate.mp4");
        std::fs::write(&candidate, &cat).expect("candidate");

        let framemd5 = |path: &Path, stream: &str| {
            let out = plurx_core::testfixtures::run(
                std::process::Command::new(plurx_core::testfixtures::ffmpeg())
                    .args(["-v", "error", "-i"])
                    .arg(path)
                    .args(["-map", stream, "-f", "framemd5", "-"]),
            );
            String::from_utf8_lossy(&out)
                .lines()
                .filter(|l| !l.starts_with('#'))
                .collect::<Vec<_>>()
                .join("\n")
        };
        // Materialize the reference through the cached path, then compare.
        let _ = plurx_core::testfixtures::pipe("clean-cra");
        let reference = plurx_core::testfixtures::pipe_path("clean-cra");
        for stream in ["0:v:0", "0:a:0"] {
            assert_eq!(
                framemd5(&candidate, stream),
                framemd5(&reference, stream),
                "{stream} decodes differently after a live session"
            );
        }
    }

    #[test]
    fn only_codecs_whose_keyframes_can_be_read_are_attempted() {
        assert!(supports(Some("hevc")));
        assert!(supports(Some("h265")));
        assert!(supports(Some("h264")));
        assert!(!supports(Some("vp9")));
        assert!(!supports(Some("av1")));
        assert!(!supports(None));
    }

    /// The reason string reaches the log, so it has to say something.
    #[test]
    fn the_summary_names_every_count() {
        let counts = SegmentCounts {
            fragments: 40,
            segments: 7,
            clean_cuts: 5,
            ceiling_cuts: 1,
            unparseable: 0,
            tfdt_adjustments: 0,
        };
        let s = summary(&counts);
        for want in [
            "segments 7",
            "clean cuts 5",
            "ceiling cuts 1",
            "fragments 40",
            "unparseable 0",
        ] {
            assert!(s.contains(want), "{s}");
        }
    }

    /// `CutReason` is what the counts are made of; a rename that silently
    /// changed a label would change what perf-report reads.
    #[test]
    fn cut_reasons_keep_their_labels() {
        assert_eq!(CutReason::Clean.label(), "clean");
        assert_eq!(CutReason::ByteCeiling.label(), "byte-ceiling");
        assert_eq!(CutReason::TimeCeiling.label(), "time-ceiling");
        assert_eq!(CutReason::EndOfStream.label(), "eof");
    }
}

#[cfg(test)]
mod grant_wait_tests {
    use super::*;
    use std::sync::atomic::AtomicI64;
    use std::sync::Arc;

    fn starved(dir: PathBuf, started: bool) -> (SessionDir, crate::scratch_ledger::ScratchPermit) {
        let ledger = crate::scratch_ledger::ScratchLedger::new();
        let permit = ledger.reserve(1_000, 1_000).expect("admission");
        let grants = WriteGrants::new(
            Arc::clone(&ledger),
            permit.key(),
            Arc::new(AtomicI64::new(1_000)),
            0,
        );
        let mut session = SessionDir::new(dir, 0, 16, Some(grants));
        session.started = started;
        (session, permit)
    }

    /// The bounded wait exists for a session with no playlist, which nobody
    /// can ever drain. It was applied the other way round: a session that
    /// had published was failed after 120 s of an ordinary hold, and one that
    /// never could publish waited forever.
    #[tokio::test(start_paused = true)]
    async fn scratch_charge_grant_wait_gives_up_only_before_first_publication() {
        let root = tempfile::tempdir().expect("tempdir");
        let (never, _never_permit) = starved(root.path().to_path_buf(), false);
        // Bounded, so the inverted deadline fails this test rather than
        // hanging it: with the deadline on the wrong side, this waits forever.
        let Ok(Err(error)) = tokio::time::timeout(
            GRANT_WAIT_BUDGET * 2,
            never.authorize_write("seg00000.m4s", 5_000),
        )
        .await
        else {
            panic!("a session that cannot publish stops waiting");
        };
        assert!(
            error
                .to_string()
                .starts_with("rolling_insufficient_capacity:"),
            "{error}"
        );

        let (published, _published_permit) = starved(root.path().to_path_buf(), true);
        let waiting = tokio::time::timeout(
            GRANT_WAIT_BUDGET * 3,
            published.authorize_write("seg00001.m4s", 5_000),
        )
        .await;
        assert!(
            waiting.is_err(),
            "a published session waits out a hold for as long as it lives"
        );
    }
}

#[cfg(test)]
mod split_reserve_tests {
    use super::*;
    use std::sync::atomic::AtomicI64;
    use std::sync::Arc;

    // The 2026-11-27 production 4K Resume, scaled down 1000x: a 2123.4 MB
    // startup estimate under a 2214.6 MB session ceiling, a 24.0 MB first
    // segment, a 45.7 MB second, and about 254 MB per copy for segments 0..8.
    const ESTIMATE: u64 = 2_123_374;
    const CEILING: u64 = 2_214_593;
    const STARTUP_SECS: f64 = 64.0;

    fn inventory(estimate: u64, ceiling: u64) -> Arc<NativeSplitInventory> {
        Arc::new(
            NativeSplitInventory::with_budget(estimate, ceiling).with_startup_secs(STARTUP_SECS),
        )
    }

    fn writer(
        dir: PathBuf,
        permit_bytes: i64,
        configured: i64,
        inventory: &Arc<NativeSplitInventory>,
    ) -> (SessionDir, crate::scratch_ledger::ScratchPermit) {
        let ledger = crate::scratch_ledger::ScratchLedger::new();
        let permit = ledger.reserve(permit_bytes, configured).expect("admission");
        let grants = WriteGrants::new(
            Arc::clone(&ledger),
            permit.key(),
            Arc::new(AtomicI64::new(configured)),
            0,
        );
        let mut session = SessionDir::new(dir, 0, 16, Some(grants));
        session.split_inventory = Some(Arc::clone(inventory));
        (session, permit)
    }

    /// Land one ordinary segment of `secs` media, then stage its split pair,
    /// as `write_segment` does. Returns whether the split pair was staged.
    async fn segment(session: &mut SessionDir, index: usize, bytes: usize, secs: f64) -> bool {
        let media = vec![0u8; bytes];
        session
            .publish_ordinary(&format!("seg{index:05}.m4s"), &media)
            .await
            .expect("the ordinary copy is never refused here");
        session.land_ordinary_media(secs);
        let (audio, video) = media.split_at(bytes / 8);
        session
            .publish_split_files(&[
                (format!("split-audio-seg{index:05}.m4s"), audio),
                (format!("split-video-seg{index:05}.m4s"), video),
            ])
            .await
            .expect("an optional split write never fails the copy")
    }

    fn split_objects(dir: &std::path::Path) -> usize {
        std::fs::read_dir(dir)
            .expect("session dir")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("split-"))
            .count()
    }

    /// The startup estimate alone nearly fills the session's ceiling on a 4K
    /// remux. Charged as if it were bytes, it left the split 91 MB and the
    /// split declined at segment 1. Measured from what the ordinary copy has
    /// landed, both copies of the served window fit.
    #[tokio::test]
    async fn a_split_stages_the_served_window_when_the_startup_estimate_fills_the_ceiling() {
        let root = tempfile::tempdir().expect("tempdir");
        let inventory = inventory(ESTIMATE, CEILING);
        let (mut session, _permit) = writer(
            root.path().to_path_buf(),
            ESTIMATE as i64,
            10_000_000,
            &inventory,
        );
        let mut copy = 0;
        for index in 0..9 {
            let (bytes, secs) = match index {
                0 => (24_008, 4.888),
                1 => (45_735, 5.0),
                _ => (26_324, 6.0),
            };
            copy += bytes;
            assert!(
                segment(&mut session, index, bytes, secs).await,
                "segment {index} staged its split pair"
            );
        }
        assert!((250_000..260_000).contains(&copy), "about 254 MB per copy");
        assert_eq!(inventory.decline_reason(), None);
        assert!(inventory.chosen.get().is_none(), "the master still decides");
    }

    /// The need is the measured rate over the remaining startup seconds with
    /// its margin, never below the next write and never above the estimate,
    /// and the segment just landed counts in both bytes and seconds.
    #[tokio::test]
    async fn the_ordinary_need_is_measured_from_landed_media() {
        let root = tempfile::tempdir().expect("tempdir");
        for (estimate, startup, expected) in [
            // 1000 B/s over the remaining 60 s, doubled.
            (1_000_000, STARTUP_SECS, 120_000),
            // Capped at the estimate.
            (50_000, STARTUP_SECS, 50_000),
            // Nothing left to measure: the next write, at twice its size.
            (1_000_000, 4.0, 8_000),
        ] {
            let inventory = Arc::new(
                NativeSplitInventory::with_budget(estimate, u64::MAX).with_startup_secs(startup),
            );
            let (mut session, _permit) =
                writer(root.path().to_path_buf(), 1_000_000, 10_000_000, &inventory);
            session
                .publish_ordinary("seg00000.m4s", &[0u8; 4_000])
                .await
                .expect("ordinary");
            session.land_ordinary_media(4.0);
            assert_eq!(
                session.ordinary_need(&inventory),
                expected,
                "{estimate} {startup}"
            );
        }
    }

    #[tokio::test]
    async fn before_any_segment_the_ordinary_need_is_the_startup_estimate() {
        let root = tempfile::tempdir().expect("tempdir");
        let inventory = inventory(ESTIMATE, CEILING);
        let (session, _permit) = writer(root.path().to_path_buf(), 1_000, 1_000, &inventory);
        assert_eq!(session.ordinary_need(&inventory), ESTIMATE);
        assert_eq!(session.ordinary_reserve(), ESTIMATE);
    }

    /// A peak reel after a quiet opening raises the measured need: the next
    /// pair no longer fits beside it, the split declines, and what it staged
    /// leaves scratch.
    #[tokio::test]
    async fn a_peak_reel_declines_the_undecided_split_and_removes_it() {
        let root = tempfile::tempdir().expect("tempdir");
        let inventory = inventory(1_000_000, 200_000);
        let (mut session, _permit) =
            writer(root.path().to_path_buf(), 1_000_000, 10_000_000, &inventory);
        assert!(segment(&mut session, 0, 1_000, 4.0).await);
        // 16_000 B over 8 s is 2000 B/s: 224_000 for the remaining 56 s.
        assert!(!segment(&mut session, 1, 15_000, 4.0).await);
        assert_eq!(inventory.decline_reason(), Some("startup_budget_exceeded"));
        session.discard_declined_split().await;
        assert_eq!(split_objects(root.path()), 0);
        assert!(root.path().join("seg00001.m4s").exists());
    }

    /// When the ordinary copy's grant is refused while an undecided split
    /// holds scratch, the split yields: it is declined and removed, and the
    /// ordinary write lands once the session's walk sees the space it
    /// returned, rather than the split keeping it.
    #[tokio::test]
    async fn an_undecided_split_yields_before_an_ordinary_write_waits() {
        let root = tempfile::tempdir().expect("tempdir");
        let inventory = inventory(2_000, u64::MAX);
        // A 10_000-byte grant and no room to grow.
        let (mut session, permit) = writer(root.path().to_path_buf(), 10_000, 10_000, &inventory);
        assert!(segment(&mut session, 0, 1_000, 4.0).await);
        assert_eq!(split_objects(root.path()), 2);
        // The session's periodic walk, standing in for its 30 s sample.
        let ledger = Arc::clone(permit.ledger());
        let key = permit.key();
        let dir = root.path().to_path_buf();
        let walk = tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                if split_objects(&dir) > 0 {
                    continue;
                }
                let before = ledger.written_of(key);
                let bytes = std::fs::read_dir(&dir)
                    .expect("session dir")
                    .filter_map(Result::ok)
                    .filter_map(|entry| entry.metadata().ok())
                    .filter(std::fs::Metadata::is_file)
                    .map(|metadata| metadata.len() as i64)
                    .sum();
                ledger.observe_walk(key, bytes, before);
                return;
            }
        });
        // 4_200 bytes, authorized at twice that, exceed the 8_000 left while
        // the split's 1_000 are still charged.
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            session.publish_ordinary("seg00001.m4s", &[0u8; 4_200]),
        )
        .await
        .expect("the ordinary write lands after the walk")
        .expect("the ordinary write lands");
        walk.await.expect("walk");
        assert_eq!(inventory.decline_reason(), Some("ordinary_write_starved"));
        assert_eq!(split_objects(root.path()), 0);
        assert!(session.split_author.is_none());
    }

    /// Once the master chose the split, both copies are required: a refused
    /// ordinary grant waits as it always has, and nothing is discarded.
    #[tokio::test]
    async fn a_selected_split_is_never_discarded_for_capacity() {
        let root = tempfile::tempdir().expect("tempdir");
        let inventory = inventory(2_000, u64::MAX);
        let (mut session, _permit) = writer(root.path().to_path_buf(), 10_000, 10_000, &inventory);
        assert!(segment(&mut session, 0, 1_000, 4.0).await);
        let _ = inventory.chosen.set(true);
        let waited = tokio::time::timeout(
            std::time::Duration::from_millis(600),
            session.publish_ordinary("seg00001.m4s", &[0u8; 4_200]),
        )
        .await;
        assert!(waited.is_err(), "the required write waits for capacity");
        assert_eq!(split_objects(root.path()), 2);
        assert_eq!(inventory.decline_reason(), None);
    }

    /// Before the first playlist, the ordinary copy's next write is
    /// authorized at twice its size, and a refusal then fails the start. The
    /// split leaves room for that write even when the estimate is smaller.
    #[tokio::test]
    async fn the_next_ordinary_write_wins_over_a_small_estimate() {
        let root = tempfile::tempdir().expect("tempdir");
        let inventory = inventory(10, u64::MAX);
        let (mut session, _permit) = writer(root.path().to_path_buf(), 4_000, 4_000, &inventory);
        session.gate_secs = 3600;
        // 1_000 landed of a 4_000 grant leaves 3_000. The split pair, written
        // at twice its 1_000 bytes, does not fit beside the 2_000 the next
        // ordinary write needs, and the budget cannot grow.
        assert!(!segment(&mut session, 0, 1_000, 1.0).await);
        assert_eq!(inventory.decline_reason(), Some("optional_write_blocked"));
        session
            .publish_ordinary("seg00001.m4s", &[0u8; 1_000])
            .await
            .expect("the next ordinary write still fits");
    }

    /// Under a session ceiling below two startups, before any media lands,
    /// both copies must fit beneath it beside the estimate.
    #[tokio::test]
    async fn a_capped_session_declines_where_both_copies_exceed_its_ceiling() {
        let root = tempfile::tempdir().expect("tempdir");
        for (video, staged) in [(40usize, true), (60, false)] {
            let inventory = inventory(100, 250);
            let (mut session, _permit) =
                writer(root.path().to_path_buf(), 10_000, 100_000, &inventory);
            let audio = vec![0u8; 50];
            let video_bytes = vec![0u8; video];
            // 50 + video staged, the larger again in flight, plus the 100-byte
            // estimate, against the 250-byte ceiling.
            let result = session
                .publish_split_files(&[
                    ("split-audio-seg00000.m4s".to_owned(), audio.as_slice()),
                    (
                        "split-video-seg00000.m4s".to_owned(),
                        video_bytes.as_slice(),
                    ),
                ])
                .await
                .expect("optional");
            assert_eq!(result, staged, "video {video}");
            if !staged {
                assert_eq!(inventory.decline_reason(), Some("startup_budget_exceeded"));
            }
        }
    }

    /// A split the master declined can never be served, so its staged
    /// objects leave scratch at once, and the ordinary copy's stay.
    #[tokio::test]
    async fn a_declined_split_removes_its_staged_objects() {
        let root = tempfile::tempdir().expect("tempdir");
        let inventory = inventory(ESTIMATE, u64::MAX);
        let (mut session, _permit) =
            writer(root.path().to_path_buf(), 1_000_000, 10_000_000, &inventory);
        assert!(segment(&mut session, 0, 24_008, 4.888).await);
        assert!(
            inventory.choose(None).is_none(),
            "the master settles on the mux"
        );
        session.discard_declined_split().await;
        assert!(root.path().join("seg00000.m4s").exists());
        assert_eq!(split_objects(root.path()), 0);
        assert!(session.split_author.is_none());
        assert_eq!(
            inventory.bytes(),
            0,
            "retention no longer charges the deleted media as live"
        );
    }

    /// A warm start's prepared FEL head is staged whole beside both copies.
    /// While it is pending the split leaves a measured window for it.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_warm_split_leaves_a_measured_window_for_the_prepared_head() {
        let root = tempfile::tempdir().expect("tempdir");
        for pending in [true, false] {
            let inventory =
                NativeSplitInventory::with_budget(4_000, u64::MAX).with_startup_secs(STARTUP_SECS);
            let inventory = Arc::new(if pending {
                inventory.compare_prepared_head()
            } else {
                inventory
            });
            // No room to grow: the 16_000 left after the first segment pays
            // for the pair beside the 8_000 next write, but not beside the
            // head's 4_000 window too.
            let (mut session, _permit) =
                writer(root.path().to_path_buf(), 20_000, 20_000, &inventory);
            session.started = true;
            let staged = segment(&mut session, 0, 4_000, 4.0).await;
            assert_eq!(staged, !pending, "pending head {pending}");
        }
    }
}

#[cfg(test)]
mod starvation_tests {
    use super::*;
    use std::sync::atomic::AtomicI64;
    use std::sync::Arc;

    /// A writer waiting on a refused grant has blocked its producer on a
    /// write. The allocation has to read as starved for exactly as long as
    /// any writer waits, and the manager has to hear both edges, or the
    /// producer is either never held (its progress deadline reads the wait
    /// as a stall) or never resumed.
    #[tokio::test]
    async fn scratch_charge_a_starved_writer_rings_the_hold_signal_on_both_edges() {
        let ledger = crate::scratch_ledger::ScratchLedger::new();
        let permit = ledger.reserve(1_000, 1_000).expect("admission");
        let key = permit.key();
        let signal = Arc::new(tokio::sync::Notify::new());
        let grants = WriteGrants::new(Arc::clone(&ledger), key, Arc::new(AtomicI64::new(1_000)), 0)
            .with_starved_signal(Arc::clone(&signal));
        let ring = || tokio::time::timeout(std::time::Duration::from_secs(1), signal.notified());

        let first = grants.starve();
        assert!(ledger.starved(key));
        ring().await.expect("becoming starved rings");
        let second = grants.starve();
        drop(first);
        assert!(ledger.starved(key), "one writer is still waiting");
        drop(second);
        assert!(!ledger.starved(key));
        ring().await.expect("the last waiter leaving rings");
        drop(permit);
    }
}
