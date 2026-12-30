//! Bounded elementary TrueHD spool preparation under a held background job source.
use super::pipes::{spawn_source_generation, CopyGenerationOwner, CopyPipeEvent, CopyPipeKind};
use crate::{background_jobs::JobFence, prodrun::ProducerSlot, source_input::SourceInput};
use plurx_core::{
    fmp4::{FragmentReader, Unit},
    transcode::truehd::{TrackHeadPts, TrueHdPacketClock, MAX_FRAMECRC_HEAD_BYTES},
};
use std::{io, path::Path, sync::Arc};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

const MAX_INIT_BYTES: usize = 64 * 1024;

pub(crate) struct TrueHdDemux<'a> {
    pub(crate) fence: &'a JobFence,
    pub(crate) source_object_version: &'a str,
    pub(crate) source_path: &'a Path,
    pub(crate) runtime_cache: &'a Path,
    pub(crate) audio_index: u32,
    /// Video ordinal among video streams, following the video copy map.
    pub(crate) video_stream_index: u32,
    pub(crate) max_spool_bytes: u64,
    pub(crate) stop: &'a CancellationToken,
}

pub(crate) struct TrueHdSpoolReceipt {
    pub(crate) bytes: u64,
    pub(crate) framecrc_head: String,
    pub(crate) init: Vec<u8>,
    pub(crate) video_head: TrackHeadPts,
    pub(crate) packet_clock: TrueHdPacketClock,
}

fn invalid(message: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "split TrueHD demux cancelled")
}

impl TrueHdDemux<'_> {
    /// The caller holds the source custody and owns a fresh reserved spool
    /// file. All pipe, child and input activity joins before this returns.
    pub(crate) async fn extract(
        self,
        input: SourceInput,
        mut spool: tokio::fs::File,
    ) -> io::Result<TrueHdSpoolReceipt> {
        if input.source_object_version().as_deref() != Some(self.source_object_version) {
            let _ = input.close_and_wait().await;
            return Err(invalid("split TrueHD source changed before demux"));
        }
        // SourceGeneration rewrites this one media input to the held reader.
        let args = vec![
            "-nostdin".into(),
            "-loglevel".into(),
            "error".into(),
            "-copyts".into(),
            "-threads".into(),
            "1".into(),
            "-i".into(),
            self.source_path.to_string_lossy().into_owned(),
            // The clock needs an output of its own. A Matroska source stores
            // milliseconds, so neighbouring 1/1200 s access units often share
            // one. framecrc takes equal times, but a tee does not say that it
            // does, and ffmpeg then moves every later packet.
            "-map".into(),
            format!("0:a:{}", self.audio_index),
            "-map".into(),
            format!("0:v:{}", self.video_stream_index),
            "-c".into(),
            "copy".into(),
            "-f".into(),
            "framecrc".into(),
            "pipe:7".into(),
            // Nothing reads a time from these two: the spool is a raw stream,
            // and only the MP4's init is kept.
            "-map".into(),
            format!("0:a:{}", self.audio_index),
            "-c".into(),
            "copy".into(),
            "-f".into(),
            "tee".into(),
            concat!(
                "[f=truehd]pipe:1|",
                "[f=mp4:movflags=empty_moov+delay_moov+default_base_moof:",
                "frag_duration=1000000:use_editlist=0:strict=experimental]pipe:6",
            )
            .into(),
        ];
        let mut running = spawn_source_generation(
            input,
            self.source_path,
            &args,
            self.runtime_cache,
            CopyGenerationOwner::BackgroundJob { fence: self.fence },
            Arc::new(ProducerSlot::new()),
        )
        .await
        .map_err(io::Error::other)?;
        let observed = async {
            let mut clock = Vec::with_capacity(MAX_FRAMECRC_HEAD_BYTES);
            let mut total = 0_u64;
            let mut packet_clock = TrueHdPacketClock::default();
            let mut partial_clock_line = Vec::new();
            let mut init_reader = FragmentReader::new();
            let mut init = None;
            loop {
                let pipes = running
                    .pipes
                    .as_mut()
                    .ok_or_else(|| io::Error::other("split TrueHD pipe ownership lost"))?;
                let event = pipes
                    .next()
                    .await
                    .ok_or_else(|| io::Error::other("split TrueHD pipe closed before EOF"))?;
                match event {
                    CopyPipeEvent::Data(CopyPipeKind::Av, bytes) => {
                        total = total
                            .checked_add(bytes.len() as u64)
                            .filter(|&size| size <= self.max_spool_bytes)
                            .ok_or_else(|| {
                                invalid("split TrueHD spool exceeded its reserved capacity")
                            })?;
                        spool.write_all(&bytes).await?;
                    }
                    CopyPipeEvent::Data(CopyPipeKind::Clock, bytes) => {
                        let remaining = MAX_FRAMECRC_HEAD_BYTES - clock.len();
                        clock.extend_from_slice(&bytes[..bytes.len().min(remaining)]);
                        for line in bytes.split_inclusive(|&byte| byte == b'\n') {
                            if partial_clock_line.len() + line.len() > 1024 {
                                return Err(invalid(
                                    "split TrueHD framecrc record exceeds its bound",
                                ));
                            }
                            partial_clock_line.extend_from_slice(line);
                            if let Some(complete) = partial_clock_line.strip_suffix(b"\n") {
                                let text = std::str::from_utf8(complete).map_err(invalid)?;
                                packet_clock.observe(text)?;
                                partial_clock_line.clear();
                            }
                        }
                    }
                    // Drain the muxer's projection without retaining its
                    // fragments. The elementary output is the sole spool.
                    CopyPipeEvent::Data(CopyPipeKind::Canonical, bytes) if init.is_none() => {
                        let remaining = MAX_INIT_BYTES.saturating_sub(init_reader.buffered());
                        init_reader.push(&bytes[..bytes.len().min(remaining)]);
                        match init_reader.next_unit().map_err(invalid)? {
                            Some(Unit::Init(found)) => init = Some(found.bytes),
                            Some(_) => return Err(invalid("split TrueHD MP4 started with media")),
                            None if bytes.len() >= remaining => {
                                return Err(invalid("split TrueHD init exceeded its allowance"));
                            }
                            None => {}
                        }
                    }
                    CopyPipeEvent::Failed(_, error) => return Err(io::Error::other(error)),
                    CopyPipeEvent::Eof(_) if pipes.all_eof() => break,
                    CopyPipeEvent::Data(..) | CopyPipeEvent::Eof(_) => {}
                }
            }
            if !partial_clock_line.is_empty() {
                return Err(invalid("split TrueHD framecrc trailer was incomplete"));
            }
            let prefix = String::from_utf8(clock).map_err(invalid)?;
            TrackHeadPts::from_truehd_framecrc(&prefix)?;
            let video_head = TrackHeadPts::video_from_framecrc(&prefix)?;
            if total == 0 {
                return Err(invalid("split TrueHD demux emitted no access units"));
            }
            Ok(TrueHdSpoolReceipt {
                bytes: total,
                framecrc_head: prefix,
                init: init.ok_or_else(|| invalid("split TrueHD demux had no complete init"))?,
                video_head,
                packet_clock,
            })
        };
        let mut result = tokio::select! {
            biased;
            () = self.stop.cancelled() => Err(cancelled()),
            result = observed => result,
        };
        if result.is_ok() {
            let _ = running
                .slot
                .request_registered_completion(&running.registration)
                .await;
            tokio::select! {
                biased;
                () = self.stop.cancelled() => result = Err(cancelled()),
                status = running.registration.wait_child_exit() => {
                    if !status.success() {
                        result = Err(io::Error::other("split TrueHD demux did not reach EOF"));
                    }
                }
            }
        }
        let settled = running.settle(result.is_ok()).await;
        // The cancelled writer may still have an issued filesystem write.
        let flushed = spool.flush().await;
        let receipt = settled.map_err(io::Error::other)?;
        let result = result?;
        flushed?;
        if !receipt.exit_success() {
            return Err(io::Error::other("split TrueHD demux failed to settle"));
        }
        spool.sync_all().await?;
        Ok(result)
    }
}
