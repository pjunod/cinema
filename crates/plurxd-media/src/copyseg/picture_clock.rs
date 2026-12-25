//! Bounded source picture observations for a rolling copy.

use plurx_core::fmp4::{self, Init};

/// Maximum number of picture-clock observations for a copied opening.
pub const COPY_PICTURE_LIMIT: usize = 512;

pub struct NativeCraResume {
    pub source_version: String,
    pub video_index: u32,
    pub media_origin_us: i64,
    pub init_digest: [u8; 32],
    pub fragment_digest: [u8; 32],
    pub pictures: Vec<plurx_core::segplan::packet_clock::SourcePictureObservation>,
}

pub struct CopyPicturePipe {
    version: String,
    attempt: u64,
    absolute_video_index: u32,
    observations:
        tokio::sync::mpsc::Receiver<plurx_core::segplan::packet_clock::SourcePictureObservation>,
}

impl CopyPicturePipe {
    pub fn spawn(
        version: String,
        attempt: u64,
        absolute_video_index: u32,
        pipe: tokio::net::UnixStream,
    ) -> Self {
        use plurx_core::segplan::packet_clock::PictureClockParser;
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
        let (sender, observations) = tokio::sync::mpsc::channel(COPY_PICTURE_LIMIT);
        tokio::spawn(async move {
            let mut pipe = BufReader::new(pipe);
            let mut parser = PictureClockParser::default();
            let mut line = Vec::new();
            loop {
                line.clear();
                // The FFmpeg output is finite, but its descriptor remains
                // open while the main mux runs. Cap each record independently.
                let Ok(size) = (&mut pipe).take(1025).read_until(b'\n', &mut line).await else {
                    break;
                };
                if size == 0 || size > 1024 || line.last() != Some(&b'\n') {
                    break;
                }
                let Some(record) = std::str::from_utf8(&line)
                    .ok()
                    .and_then(|line| parser.push_line(line.trim_end()).ok())
                else {
                    break;
                };
                if let Some(record) = record {
                    if sender.try_send(record).is_err() {
                        break;
                    }
                }
            }
            // A declined splice must never break or block the ordinary mux.
            drop(sender);
            let _ = tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await;
        });
        Self {
            version,
            attempt,
            absolute_video_index,
            observations,
        }
    }

    /// Wait, without a time limit, until the pipe's reader has `count` records.
    #[cfg(all(test, target_os = "linux"))]
    pub(super) async fn received(&self, count: usize) {
        while self.observations.len() < count {
            assert!(!self.observations.is_closed(), "the picture pipe ended");
            tokio::task::yield_now().await;
        }
    }

    pub async fn read_opening(
        &mut self,
        init: &Init,
        fragment: &fmp4::Fragment,
    ) -> Result<Vec<plurx_core::segplan::packet_clock::SourcePictureObservation>, &'static str>
    {
        let count = init
            .video()
            .and_then(|video| fragment.track(video.id))
            .map(|track| track.sample_count())
            .ok_or("resume_clock_no_video_track")?;
        if !(2..=COPY_PICTURE_LIMIT).contains(&count) {
            return Err("resume_clock_sample_count");
        }
        if fragment.len() > plurx_core::transcode::COPY_SEGMENT_MAX_BYTES {
            return Err("resume_clock_fragment_too_large");
        }
        tokio::time::timeout(std::time::Duration::from_millis(50), async {
            let mut observations = Vec::with_capacity(count);
            for _ in 0..count {
                observations.push(
                    self.observations
                        .recv()
                        .await
                        .ok_or("resume_clock_pipe_closed")?,
                );
            }
            Ok::<_, &'static str>(observations)
        })
        .await
        .map_err(|_| "resume_clock_records_late")?
    }

    /// Prove a splice's source-to-copy decode clock from the opening records.
    pub fn bind_split_opening(
        &self,
        init: &Init,
        fragment: &fmp4::Fragment,
        observations: &[plurx_core::segplan::packet_clock::SourcePictureObservation],
        cra: Option<&NativeCraResume>,
    ) -> Result<RollingCopySourceClock, &'static str> {
        let clock = if let Some(cra) = cra {
            use sha2::Digest;
            if self.version != cra.source_version
                || self.absolute_video_index != cra.video_index
                || cra.fragment_digest != <[u8; 32]>::from(sha2::Sha256::digest(&fragment.bytes))
                || cra.pictures != observations
            {
                return Err("native_cra_resume_opening_changed");
            }
            fmp4::video_splice::observe_native_resume_copy_picture_clock(
                fragment,
                init,
                observations,
            )
        } else {
            fmp4::video_splice::observe_copy_picture_clock(fragment, init, observations)
        }
        .map_err(|error| {
            tracing::info!(target: "plurxd::copyseg", %error, samples = observations.len(),
                    "native splice copy clock did not match the copied pictures");
            "resume_clock_mismatch"
        })?;
        Ok(RollingCopySourceClock {
            version: self.version.clone(),
            attempt: self.attempt,
            absolute_video_index: self.absolute_video_index,
            clock,
        })
    }
}

pub struct RollingCopySourceClock {
    pub version: String,
    pub attempt: u64,
    pub absolute_video_index: u32,
    pub clock: fmp4::video_splice::CopiedPictureClock,
}
