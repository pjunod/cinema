//! Frozen, zero-origin input to the finite writer's ordinary copy path.
use super::*;
#[cfg(any(target_os = "linux", test))]
use crate::segplan::{SourceIdentity, SEGPLAN_VERSION};
use std::{io, mem::size_of};

/// A sealed V3 AVC index may mark its title-wide HDR scan as complete
/// without carrying any HDR facts. Empty SEI leaves the init unchanged.
pub(crate) fn is_indexed_avc_promotion(promotion: &crate::fmp4::PromotionInputs) -> bool {
    let permitted = crate::fmp4::PromotionInputs {
        indexed_hdr10_metadata: promotion.indexed_hdr10_metadata,
        ..Default::default()
    };
    promotion == &permitted && promotion.requested_heap_bytes() == Some(0)
}

pub(crate) struct IndexedAvc {
    plan: SegmentPlan,
    index: Box<FragmentIndex>,
    policy: CutPolicy,
    limits: GenerationMemoryLimits,
    bound: OrdinaryGenerationMemoryBound,
    video_contract: [u8; 64],
    command_binding: Option<[u8; 32]>,
}

impl IndexedAvc {
    /// Built by the Linux finite indexed command and portable pump tests.
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn new(
        plan: SegmentPlan,
        index: FragmentIndex,
        source_recipe: &SourceIdentity,
        video_contract: [u8; 64],
        policy: CutPolicy,
        limits: GenerationMemoryLimits,
    ) -> io::Result<Self> {
        limits.validate().map_err(io::Error::other)?;
        let digest = |bytes: &[u8], len| {
            bytes.len() == len && bytes.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        };
        if plan.version != SEGPLAN_VERSION
            || index.version != SEGPLAN_VERSION
            || plan.timescale == 0
            || plan.timescale != index.timescale
            || !index.source.matches(source_recipe)
            || !digest(index.source.argv_fingerprint.as_bytes(), 16)
            || !digest(index.init_sha256.as_bytes(), 64)
            || !digest(&video_contract, 64)
            || index.source.argv_fingerprint.capacity() > 16
            || index.init_sha256.capacity() > 64
            || !is_indexed_avc_promotion(&index.promotion)
            || !index.parameter_sets_constant
            || index.dv_refit_origin.is_some()
            || index.dv_refit_proofs.is_some()
            || index.dv_refit_cadence.is_some()
            || u32::try_from(index.rows.capacity()).is_err()
            || u32::try_from(plan.entries.capacity()).is_err()
            || plan.entry(0).is_none_or(|entry| {
                entry.kind != PlanEntryKind::Video
                    || entry.start_ticks != 0
                    || entry_row(&index, entry) != Some(0)
            })
            || policy.max_bytes == 0
            || policy.strict_max_ticks.is_some()
        {
            return Err(invalid("invalid finite indexed AVC plan or source recipe"));
        }
        let mut next_row = 0usize;
        let mut next_start = 0u64;
        let mut audio_tail = false;
        for (entry_index, entry) in plan.entries.iter().enumerate() {
            if usize::try_from(entry.index).ok() != Some(entry_index)
                || entry.duration_ticks == 0
                || entry.start_ticks != next_start
            {
                return Err(invalid("noncontiguous finite indexed AVC plan"));
            }
            next_start = next_start
                .checked_add(entry.duration_ticks)
                .ok_or_else(|| invalid("indexed plan time overflow"))?;
            if entry.kind == PlanEntryKind::Video {
                let end_row = next_row
                    .checked_add(entry.fragments as usize)
                    .ok_or_else(|| invalid("indexed entry row count overflow"))?;
                let rows = index
                    .rows
                    .get(next_row..end_row)
                    .ok_or_else(|| invalid("indexed plan exceeds row inventory"))?;
                if audio_tail
                    || rows.first().is_none_or(|row| row.dts != entry.start_ticks)
                    || rows.iter().any(|row| {
                        row.video_bytes == 0 || row.video_bytes > row.bytes || row.duration == 0
                    })
                    || rows.windows(2).any(|rows| rows[0].dts >= rows[1].dts)
                    || rows.last().is_none_or(|row| row.dts >= next_start)
                    || rows.iter().map(|row| u64::from(row.bytes)).sum::<u64>() > entry.est_bytes
                {
                    return Err(invalid("indexed rows disagree with the finite plan"));
                }
                next_row = end_row;
            } else {
                audio_tail = true;
                if entry.fragments != 0 {
                    return Err(invalid("audio tail has indexed video rows"));
                }
            }
        }
        if next_row != index.rows.len() {
            return Err(invalid("finite plan leaves indexed video rows uncovered"));
        }
        let parser = copy_parser_input_bytes(&plan);
        if limits.reader.buffer_bytes != parser || limits.reader.unit_bytes != parser {
            return Err(invalid(
                "finite indexed parser partition differs from the copy plan",
            ));
        }
        let bound = OrdinaryGenerationMemoryBound::derive(parser, &policy, false);
        // Landing and pending can coexist during transfer. The finite
        // retention partition covers both payloads and the actual heap
        // inventory, including nested fragment metadata.
        let retained_floor = limits
            .retained_fragments
            .checked_mul(2 * size_of::<Fragment>() + size_of::<u32>())
            .and_then(|slots| slots.checked_add(bound.landing))
            .and_then(|bytes| bytes.checked_add(bound.segment))
            .ok_or_else(|| invalid("indexed retention partition overflow"))?;
        if retained_floor > limits.retained_fragment_memory_bytes
            || limits.retained_fragments < LANDING_WINDOW.min(index.rows.len())
        {
            return Err(invalid("finite indexed retention partition is too small"));
        }
        plan.requested_heap_bytes()
            .and_then(|bytes| bytes.checked_add(size_of::<FragmentIndex>()))
            .and_then(|bytes| bytes.checked_add(index.requested_heap_bytes()?))
            .ok_or_else(|| invalid("indexed planning capacity overflow"))?;
        Ok(Self {
            plan,
            index: Box::new(index),
            policy,
            limits,
            bound,
            video_contract,
            command_binding: None,
        })
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn bind_command(
        &mut self,
        source: &SourceIdentity,
        argv_binding: [u8; 32],
    ) -> io::Result<[u8; 32]> {
        use sha2::{Digest, Sha256};

        if self.command_binding.is_some() || !self.index.source.matches(source) {
            return Err(invalid(
                "finite indexed command differs from the frozen index recipe",
            ));
        }

        // Feed the potentially large index directly into the digest without
        // allocating a duplicate serialized index during preparation.
        struct HashWriter<'a>(&'a mut Sha256);
        impl io::Write for HashWriter<'_> {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.update(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut hash = Sha256::new();
        hash.update(b"plurx-finite-indexed-plan-v1");
        hash.update(argv_binding);
        hash.update(self.video_contract);
        hash.update(self.policy.floor_ticks.to_le_bytes());
        hash.update(self.policy.first_floor_ticks.to_le_bytes());
        hash.update((self.policy.max_bytes as u64).to_le_bytes());
        hash.update(self.policy.max_ticks.to_le_bytes());
        serde_json::to_writer(HashWriter(&mut hash), &self.plan).map_err(io::Error::other)?;
        serde_json::to_writer(HashWriter(&mut hash), &self.index).map_err(io::Error::other)?;
        let binding = hash.finalize().into();
        self.command_binding = Some(binding);
        Ok(binding)
    }

    pub(crate) fn command_binding(&self) -> Option<[u8; 32]> {
        self.command_binding
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn matches_command(&self, binding: [u8; 32]) -> bool {
        self.command_binding == Some(binding)
    }

    pub(crate) fn plan(&self) -> &SegmentPlan {
        &self.plan
    }

    pub(crate) fn limits(&self) -> GenerationMemoryLimits {
        self.limits
    }

    pub(crate) fn requested_heap_bytes(&self) -> Option<usize> {
        self.plan
            .requested_heap_bytes()?
            .checked_add(size_of::<FragmentIndex>())?
            .checked_add(self.index.requested_heap_bytes()?)
    }

    pub(crate) fn with_init(self, init: &Init) -> io::Result<IndexedAvcRun> {
        if init.video().is_none_or(|video| {
            video.codec != Some(crate::fmp4::VideoCodec::H264)
                || video.dolby_vision_config
                || video.timescale != self.index.timescale
        }) || !(crate::fmp4::copy_video_init_contract_sha256(init)
            .is_ok_and(|digest| digest.as_bytes() == self.video_contract)
            || (init
                .tracks
                .iter()
                .any(|track| track.kind == crate::fmp4::TrackKind::Audio)
                && crate::fmp4::copy_video_companion_init_sha256(init)
                    .is_ok_and(|digest| digest.as_bytes() == self.video_contract)))
        {
            return Err(invalid(
                "finite AVC muxer init differs from the indexed video contract",
            ));
        }
        let identity = InitIdentity::establish(init, self.index.promotion.clone())
            .map_err(io::Error::other)?;
        Ok(IndexedAvcRun {
            input: self,
            identity,
        })
    }

    fn into_generation(self, identity: InitIdentity) -> Generation {
        Generation {
            plan: self.plan,
            index: Some(*self.index),
            policy: self.policy,
            start_entry: 0,
            parser_input_bytes: self.bound.parser,
            identity,
            landing_clock: None,
            encoded_audio_anchor: None,
            source_audio: None,
            copied_audio: None,
            encoded_frame_ticks: None,
            encoded_video_origin: None,
            convert_dolby_vision: false,
            dv_refit: None,
            hdr10plus: None,
            hdr10plus_copy: None,
            retain_hevc_parameter_sets: false,
        }
    }
}

/// The checked init identity and its frozen copy recipe travel together.
pub(crate) struct IndexedAvcRun {
    input: IndexedAvc,
    identity: InitIdentity,
}

impl IndexedAvcRun {
    pub(crate) fn identity(&self) -> &InitIdentity {
        &self.identity
    }
}

/// Finite indexed copy uses the same landing, row verification, and sink as
/// ordinary VOD. The typed input carries the exact recipe's separate bound.
pub(crate) async fn run_bounded_indexed_avc<R: AsyncRead + Unpin, S: Sink>(
    src: R,
    checked: IndexedAvcRun,
    sink: &S,
    session_log: &str,
) -> Outcome {
    let IndexedAvcRun { input, identity } = checked;
    let limits = input.limits;
    let bound = input.bound;
    run_inner(
        src,
        input.into_generation(identity),
        sink,
        session_log,
        Some(limits),
        Some(bound),
    )
    .await
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
