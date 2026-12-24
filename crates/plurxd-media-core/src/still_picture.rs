//! The one recipe for a small SDR JPEG or tile cut from a video frame.
//!
//! Chapter thumbnails and scrub preview tiles are shown in SDR user interface
//! on every client, so an HDR or Dolby Vision frame has to be tone-mapped
//! first. The curves are the ones an SDR transcode uses
//! (`plurx_core::transcode`), so a still looks like the picture a viewer on an
//! SDR display gets. The frame is scaled before it is mapped: a curve is per
//! pixel, and mapping 320-pixel frames costs a fraction of mapping 4K ones.

use plurx_core::domain::MediaFile;
use plurx_core::transcode::{dovi_tonemapx_sdr_filter, zscale_tone_map_filter};

/// Width of every still. Height follows the source aspect.
pub const STILL_WIDTH: u32 = 320;

/// Which tone maps this node's ffmpeg can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StillTools {
    /// `zscale` and `tonemap`, the HDR10 and HLG curve.
    pub zscale: bool,
    /// `tonemapx` with `apply_dovi`, proven at boot by the transcoder's probe.
    pub dolby: bool,
}

/// Asked of the binary once per process.
pub async fn tools() -> StillTools {
    static TOOLS: tokio::sync::OnceCell<StillTools> = tokio::sync::OnceCell::const_new();
    *TOOLS
        .get_or_init(|| async {
            let listing = crate::ffmpeg::probe_ffmpeg(&["-hide_banner", "-filters"])
                .await
                .unwrap_or_default();
            StillTools {
                zscale: crate::pipeprobe::declares_filters(&listing, &["zscale", "tonemap"]),
                dolby: crate::ffmpeg::has_dovi_reshape().await,
            }
        })
        .await
}

/// This node has no filter that shows the source in its real colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoRenderer;

/// What the still becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    /// Full-range 4:2:0 for a JPEG. A JPEG carries no matrix and every viewer
    /// decodes it as BT.601, so the planes are converted to that matrix.
    Jpeg,
    /// Packed RGB, for a tile that is copied into a sheet.
    Rgb,
}

/// The `-vf` chain from a decoded source frame to a still of `scale` (the
/// width and height arguments of ffmpeg's `scale`).
///
/// A Dolby Vision source needs its RPU applied. When that renderer is missing
/// only a base layer that is itself HDR10, HLG or SDR can stand in; Profile 5
/// has none and would come out green, so it gets no still at all.
pub fn filter(
    file: &MediaFile,
    scale: &str,
    ending: Ending,
    tools: StillTools,
) -> Result<String, NoRenderer> {
    filter_for(
        &Picture {
            hdr: file.hdr.as_deref(),
            compat: file.dolby_vision.bl_compat_id,
            peak_nits: peak_nits(file),
            high_definition: file.width.is_some_and(|width| width >= 1280)
                || file.height.is_some_and(|height| height >= 720),
        },
        scale,
        ending,
        tools,
    )
}

/// The source facts a still depends on.
#[derive(Clone, Copy, Debug)]
pub struct Picture<'a> {
    /// As [`MediaFile::hdr`].
    pub hdr: Option<&'a str>,
    /// The Dolby Vision base layer compatibility id.
    pub compat: Option<i64>,
    pub peak_nits: u32,
    pub high_definition: bool,
}

/// [`filter`] from the facts alone.
pub fn filter_for(
    picture: &Picture<'_>,
    scale: &str,
    ending: Ending,
    tools: StillTools,
) -> Result<String, NoRenderer> {
    let dolby = picture.hdr == Some("dolby_vision");
    let map = match picture.hdr {
        None => None,
        Some("dolby_vision") if tools.dolby => Some(dovi_tonemapx_sdr_filter()),
        Some(kind) => {
            let transfer = match (dolby, picture.compat) {
                (false, _) if kind == "hlg" => Some("arib-std-b67"),
                (false, _) | (true, Some(1 | 6)) => Some("smpte2084"),
                (true, Some(4)) => Some("arib-std-b67"),
                // An SDR base layer needs no curve.
                (true, Some(2)) => None,
                (true, _) => return Err(NoRenderer),
            };
            match transfer {
                None => None,
                Some(transfer) if tools.zscale => {
                    Some(zscale_tone_map_filter(transfer, picture.peak_nits))
                }
                Some(_) => return Err(NoRenderer),
            }
        }
    };
    // Every curve above ends in BT.709, and so is HD video. The matrix is
    // named because swscale reads an untagged frame as BT.601, whatever its
    // size; standard-definition video is left to that default and its tags.
    let from = if map.is_some() || picture.high_definition {
        "in_color_matrix=bt709:"
    } else {
        ""
    };
    let map = map.map(|map| format!(",{map}")).unwrap_or_default();
    let end = match ending {
        Ending::Jpeg => {
            format!("scale={from}out_color_matrix=bt601:out_range=pc,format=yuvj420p")
        }
        Ending::Rgb => format!("scale={from}out_range=pc,format=rgb24"),
    };
    Ok(format!("scale={scale}:flags=lanczos{map},{end}"))
}

/// The stated peak, by the transcoder's own precedence.
fn peak_nits(file: &MediaFile) -> u32 {
    file.max_cll
        .or(file.mastering_max_luminance)
        .and_then(|nits| u32::try_from(nits).ok())
        .filter(|nits| *nits > 0)
        .unwrap_or(1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: StillTools = StillTools {
        zscale: true,
        dolby: true,
    };

    fn file(hdr: Option<&str>, compat: Option<i64>, high_definition: bool) -> Picture<'_> {
        Picture {
            hdr,
            compat,
            peak_nits: 1000,
            high_definition,
        }
    }

    fn jpeg(file: &Picture<'_>, tools: StillTools) -> Result<String, NoRenderer> {
        filter_for(file, "320:-2", Ending::Jpeg, tools)
    }

    #[test]
    fn a_dolby_vision_still_applies_the_rpu() {
        for compat in [None, Some(0), Some(1), Some(4)] {
            let chain = jpeg(&file(Some("dolby_vision"), compat, true), ALL).expect("chain");
            assert!(chain.contains("apply_dovi=1"), "{chain}");
        }
    }

    #[test]
    fn without_the_dolby_renderer_only_a_viewable_base_layer_stands_in() {
        let tools = StillTools {
            zscale: true,
            dolby: false,
        };
        let dolby = |compat| jpeg(&file(Some("dolby_vision"), compat, true), tools);
        assert_eq!(dolby(Some(0)), Err(NoRenderer), "Profile 5 would be green");
        assert_eq!(dolby(None), Err(NoRenderer));
        assert!(dolby(Some(1))
            .expect("HDR10 base")
            .contains("tin=smpte2084"));
        assert!(dolby(Some(4))
            .expect("HLG base")
            .contains("tin=arib-std-b67"));
        assert!(!dolby(Some(2)).expect("SDR base").contains("tonemap"));
    }

    #[test]
    fn hdr_is_mapped_or_refused_and_never_shown_flat() {
        assert!(jpeg(&file(Some("hdr10"), None, true), ALL)
            .expect("HDR10")
            .contains("tin=smpte2084"));
        assert!(jpeg(&file(Some("hlg"), None, true), ALL)
            .expect("HLG")
            .contains("tin=arib-std-b67"));
        let none = StillTools {
            zscale: false,
            dolby: false,
        };
        assert_eq!(
            jpeg(&file(Some("hdr10"), None, true), none),
            Err(NoRenderer)
        );
    }

    #[test]
    fn a_jpeg_is_converted_to_the_matrix_its_viewers_assume() {
        let high = jpeg(&file(None, None, true), ALL).expect("HD");
        assert!(
            high.contains("in_color_matrix=bt709:out_color_matrix=bt601:out_range=pc"),
            "{high}"
        );
        let standard = jpeg(&file(None, None, false), ALL).expect("SD");
        assert!(!standard.contains("in_color_matrix"), "{standard}");
        let rgb = filter_for(&file(None, None, true), "320:-2", Ending::Rgb, ALL).expect("RGB");
        assert!(rgb.ends_with("format=rgb24"), "{rgb}");
        assert!(rgb.contains("in_color_matrix=bt709"), "{rgb}");
    }
}
