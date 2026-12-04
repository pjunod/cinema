//! SYNTHETIC Dolby Vision CM4+ test vectors — not Dolby Vision 2.
//!
//! Rewrites every RPU of a fragmented MP4 Dolby Vision clip so its CM v4.0
//! display metadata also carries stand-in L15, L18, an extended L11 and an
//! unknown level (200), with invented, `SYN`-tagged payloads
//! (`plurx_core::transcode::dv_ext_blocks::synthetic`), and writes a
//! per-frame manifest of every extension block the rewritten RPU carries.
//! The picture, timing and every other NAL unit are copied untouched; only
//! the RPU NALs and the sizes that describe them change.
//!
//! Run through `scripts/generate-dv-synthetic-vectors`, which makes the
//! fragmented input and records hashes. Directly:
//!
//! ```text
//! cargo run -p plurx-core --example dv_synthetic_vectors -- \
//!     <input fMP4> <output fMP4> <manifest.json> <source label>
//! ```

use std::error::Error;

use plurx_core::fmp4::{self, Fmp4Error, FragmentReader, Unit};
use plurx_core::transcode::dv_ext_blocks::{self, synthetic};
use serde_json::json;
use sha2::{Digest, Sha256};

const LABEL: &str = "SYNTHETIC — stand-in CM4+ extension blocks with invented payloads. \
Not Dolby Vision 2, not real metadata; for testing that plurx keeps unknown levels. \
Never present as a real DV2 source.";

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().collect();
    let [_, input, output, manifest, source_label] = args.as_slice() else {
        return Err(
            "usage: dv_synthetic_vectors <input fMP4> <output fMP4> <manifest.json> <source label>"
                .into(),
        );
    };
    let source = std::fs::read(input)?;

    let mut reader = FragmentReader::new();
    reader.push(&source);
    let mut out = Vec::with_capacity(source.len() + source.len() / 8);
    // The same stream as Annex B (parameter sets from `hvcC`, then every
    // sample's NAL units in decode order), for tools that read elementary
    // HEVC: dovi_tool and the C helpers' libdovi controls.
    let mut annex_b = Vec::with_capacity(source.len() + source.len() / 8);
    let mut init = None;
    let mut frames = Vec::new();
    let mut frame: u32 = 0;
    while let Some(unit) = reader.next_unit()? {
        match unit {
            Unit::Init(i) => {
                out.extend_from_slice(&i.bytes);
                for nal in hvcc_parameter_sets(&i.bytes)? {
                    annex_b.extend_from_slice(&[0, 0, 0, 1]);
                    annex_b.extend_from_slice(nal);
                }
                init = Some(i);
            }
            Unit::Fragment(mut fragment) => {
                let init = init.as_ref().ok_or("fragment before init")?;
                let video = init.video().ok_or("no video track")?;
                if !video.dolby_vision_config {
                    return Err("input video track carries no Dolby Vision configuration".into());
                }
                let width = usize::from(video.nal_length_size);
                fmp4::rewrite_timed_video_samples(
                    &mut fragment,
                    &init.tracks,
                    video.id,
                    |sample, time| {
                        let mut rewritten = Vec::with_capacity(sample.len() + 64);
                        let mut rpus = 0;
                        for nal in length_prefixed(sample, width)? {
                            let nal = if nal.len() >= 2 && (nal[0] >> 1) & 0x3f == 62 {
                                rpus += 1;
                                let injected = synthetic::inject_nal(nal, frame).map_err(|e| {
                                    Fmp4Error::Malformed(format!("frame {frame}: {e}"))
                                })?;
                                let blocks =
                                    dv_ext_blocks::ext_blocks_of_nal(&injected).map_err(|e| {
                                        Fmp4Error::Malformed(format!("frame {frame}: {e}"))
                                    })?;
                                frames.push(json!({
                                    "frame": frame,
                                    "decode_time": time.decode,
                                    "presentation_time": time.presentation().to_string(),
                                    "blocks": blocks,
                                }));
                                injected
                            } else {
                                nal.to_vec()
                            };
                            let len = nal.len();
                            rewritten.extend_from_slice(&len.to_be_bytes()[8 - width..]);
                            rewritten.extend_from_slice(&nal);
                            annex_b.extend_from_slice(&[0, 0, 0, 1]);
                            annex_b.extend_from_slice(&nal);
                        }
                        if rpus != 1 {
                            return Err(Fmp4Error::Malformed(format!(
                                "frame {frame} carries {rpus} RPUs; a vector needs exactly one per frame"
                            )));
                        }
                        frame += 1;
                        Ok(rewritten)
                    },
                )?;
                out.extend_from_slice(&fragment.bytes);
            }
            // The random-access index points at pre-rewrite offsets; a
            // fragmented reader does not need it.
            Unit::Trailer => {}
        }
    }
    if frame == 0 {
        return Err("no video samples".into());
    }
    std::fs::write(output, &out)?;
    let annex_b_path = std::path::Path::new(output).with_extension("hevc");
    std::fs::write(&annex_b_path, &annex_b)?;

    let timescale = init.as_ref().and_then(|i| i.video()).map(|v| v.timescale);
    let document = json!({
        "label": LABEL,
        "synthetic": true,
        "generator": "crates/plurx-core/examples/dv_synthetic_vectors.rs via scripts/generate-dv-synthetic-vectors",
        "source": {
            "label": source_label,
            "sha256": hex(&Sha256::digest(&source)),
            "bytes": source.len(),
        },
        "output": {
            "file": std::path::Path::new(output).file_name().map(|n| n.to_string_lossy().into_owned()),
            "sha256": hex(&Sha256::digest(&out)),
            "bytes": out.len(),
        },
        "annex_b": {
            "file": annex_b_path.file_name().map(|n| n.to_string_lossy().into_owned()),
            "sha256": hex(&Sha256::digest(&annex_b)),
            "bytes": annex_b.len(),
        },
        "injected": synthetic::BLOCKS.iter().map(|(level, length)| json!({
            "level": level, "ext_block_length": length,
        })).collect::<Vec<_>>(),
        "unknown_level": synthetic::UNKNOWN_LEVEL,
        "payload_rule": "TAG 'SYN' (53 59 4e), the level byte, the frame index as big-endian u32, then a fill derived from level and frame; see dv_ext_blocks::synthetic::payload",
        "video_timescale": timescale,
        "frames": frames,
    });
    std::fs::write(manifest, serde_json::to_string_pretty(&document)? + "\n")?;
    eprintln!("{frame} frames rewritten -> {output}");
    Ok(())
}

fn length_prefixed(sample: &[u8], width: usize) -> Result<Vec<&[u8]>, Fmp4Error> {
    if !matches!(width, 1 | 2 | 4) {
        return Err(Fmp4Error::Malformed(format!("NAL length width {width}")));
    }
    let mut nals = Vec::new();
    let mut at = 0;
    while at < sample.len() {
        let prefix = sample
            .get(at..at + width)
            .ok_or_else(|| Fmp4Error::Malformed("NAL length prefix past the sample".into()))?;
        let len = prefix.iter().fold(0usize, |n, b| n << 8 | usize::from(*b));
        at += width;
        nals.push(
            sample
                .get(at..at + len)
                .ok_or_else(|| Fmp4Error::Malformed("NAL past the sample".into()))?,
        );
        at += len;
    }
    Ok(nals)
}

/// The parameter-set NAL units of the first `hvcC` box in an init segment.
fn hvcc_parameter_sets(init: &[u8]) -> Result<Vec<&[u8]>, Box<dyn Error>> {
    let at = init
        .windows(4)
        .position(|w| w == b"hvcC")
        .ok_or("init carries no hvcC")?;
    let size = u32::from_be_bytes(
        init.get(at.checked_sub(4).ok_or("hvcC with no box size")?..at)
            .ok_or("hvcC with no box size")?
            .try_into()?,
    ) as usize;
    let record = init
        .get(at + 4..(at - 4).checked_add(size).ok_or("hvcC size overflows")?)
        .ok_or("hvcC past the init")?;
    let mut cursor = 23; // 22 configuration bytes, then numOfArrays
    let arrays = *record.get(22).ok_or("short hvcC")?;
    let mut nals = Vec::new();
    for _ in 0..arrays {
        let count = u16::from_be_bytes(
            record
                .get(cursor + 1..cursor + 3)
                .ok_or("short hvcC array")?
                .try_into()?,
        );
        cursor += 3;
        for _ in 0..count {
            let len = usize::from(u16::from_be_bytes(
                record
                    .get(cursor..cursor + 2)
                    .ok_or("short hvcC NAL length")?
                    .try_into()?,
            ));
            nals.push(
                record
                    .get(cursor + 2..cursor + 2 + len)
                    .ok_or("hvcC NAL past the record")?,
            );
            cursor += 2 + len;
        }
    }
    Ok(nals)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
