//! Request and exact finite recipe receipt for the original planning child.
use super::*;
use crate::transcode::adaptive_planning::{
    resolve_worker_recipe, AdaptiveRecipePolicy, ResolvedAdaptiveEncodingRecipe,
};
use crate::transcode::{
    manager_plan, transcode, AttemptRestrictions, DecodeFacts, ResolvedTranscode, SessionRequest,
    TranscodeOptions, TranscodeResourceEstimate, Workload,
};
use plurx_core::adaptive_resources::runtime::planning_probe::{
    PLANNER_RECIPE_REPLY_MAX_BYTES, PLANNER_RECIPE_REQUEST_MAX_BYTES,
};
use plurx_core::domain::MediaFile;
use plurx_core::transcode::{DecodeSourceIdentity, Rational, StreamSelectionProvenance};
use sha2::{Digest, Sha256};

const MAGIC: &[u8; 4] = b"PPW3";
const RECIPE_HEADER: usize = 138;
const PREFIX: usize = 33;
const MAX_ERROR: usize = 1024;

pub(in crate::transcode) struct RecipeRequestFrame {
    authority: [u8; 32],
    facts: Vec<u8>,
    recipe: Vec<u8>,
    movie: manager_plan::FiniteMoviePolicy,
    source: DecodeSourceIdentity,
    stream: u32,
    provenance: StreamSelectionProvenance,
}

impl RecipeRequestFrame {
    pub(in crate::transcode) fn new(
        request: &SessionRequest,
        file: &MediaFile,
        facts: &DecodeFacts,
        options: &TranscodeOptions,
        movie: &manager_plan::MoviePlanPolicy<'_>,
        reorder: bool,
    ) -> Result<Self, String> {
        let source = facts.source_identity().clone();
        let authority = Sha256::digest(uuid::Uuid::new_v4().as_bytes()).into();
        let policy = movie
            .encode_finite_worker(facts)
            .map_err(|error| error.to_string())?;
        let recipe = recipe_input::encode(request, file, options, reorder, &policy)
            .map_err(|error| error.to_string())?;
        let movie =
            manager_plan::FiniteMoviePolicy::decode(&policy).map_err(|error| error.to_string())?;
        Ok(Self {
            facts: facts
                .encode_worker_wire(&authority)
                .map_err(|error| error.to_string())?,
            recipe,
            movie,
            authority,
            source,
            stream: facts.input_video_stream(),
            provenance: facts.selection_provenance(),
        })
    }

    pub(in crate::transcode) fn write(
        &self,
        mut output: impl Write,
        stored: &str,
        held: &str,
        source: CopyVideoProbeSource,
    ) -> io::Result<()> {
        check_lengths(stored.len(), held.len())?;
        let len = RECIPE_HEADER + stored.len() + held.len() + self.facts.len() + self.recipe.len();
        if len > PLANNER_RECIPE_REQUEST_MAX_BYTES {
            return Err(invalid_frame());
        }
        output.write_all(MAGIC)?;
        output.write_all(&(stored.len() as u32).to_le_bytes())?;
        output.write_all(&(held.len() as u32).to_le_bytes())?;
        output.write_all(&[u8::from(source.is_hevc)])?;
        output.write_all(&source.size.to_le_bytes())?;
        output.write_all(&source.mtime.to_le_bytes())?;
        output.write_all(&(self.facts.len() as u32).to_le_bytes())?;
        output.write_all(&(self.recipe.len() as u32).to_le_bytes())?;
        output.write_all(&self.authority)?;
        output.write_all(self.source.as_str().as_bytes())?;
        output.write_all(&self.stream.to_le_bytes())?;
        output.write_all(&[u8::from(
            self.provenance == StreamSelectionProvenance::ExplicitAbsoluteIndex,
        )])?;
        output.write_all(stored.as_bytes())?;
        output.write_all(held.as_bytes())?;
        output.write_all(&self.facts)?;
        output.write_all(&self.recipe)
    }

    pub(in crate::transcode) fn accept(
        self,
        frame: Vec<u8>,
        file: &MediaFile,
        facts: &DecodeFacts,
        policy: AdaptiveRecipePolicy,
    ) -> Result<(ResolvedAdaptiveEncodingRecipe, CopyVideoProbeFacts), String> {
        let invalid = || invalid_frame().to_string();
        if frame.len() < PREFIX
            || frame.len() > PLANNER_RECIPE_REPLY_MAX_BYTES
            || frame[..32] != self.authority
        {
            return Err(invalid());
        }
        if matches!(frame[32], 1 | 2) && frame.len() <= PREFIX + MAX_ERROR {
            let error = std::str::from_utf8(&frame[PREFIX..]).map_err(|_| invalid())?;
            if frame[32] == 2 {
                crate::ffmpeg::note_reporter_drift_admission();
            }
            return Err(error.to_owned());
        }
        if frame[32] != 0 {
            return Err(invalid());
        }
        let (timing, body) = frame[PREFIX..]
            .split_at_checked(REPLY_BYTES)
            .ok_or_else(invalid)?;
        let (same_raster, body) = body.split_first().ok_or_else(invalid)?;
        let (plan, options_wire) = body
            .split_at_checked(ResolvedTranscode::WORKER_WIRE_MAX_BYTES)
            .ok_or_else(invalid)?;
        let reply = decode_reply(timing, file.into()).map_err(|_| invalid())?;
        if reply.admitted_on_reporter_drift {
            crate::ffmpeg::note_reporter_drift_admission();
        }
        let timing = reply.result.map_err(ProbeRefusal::into_recipe_error)?;
        let options = recipe_input::decode_options(options_wire).map_err(|_| invalid())?;
        let cadence = match same_raster {
            0 => None,
            1 => Some(
                Rational::new(timing.grid.numerator, timing.grid.denominator)
                    .ok_or_else(invalid)?,
            ),
            _ => return Err(invalid()),
        };
        let (request, capabilities, decode_policy) = self.movie.inputs(file, &options, facts)?;
        let plan = ResolvedTranscode::decode_worker_wire(
            plan,
            &request,
            facts,
            &capabilities,
            &decode_policy,
            &AttemptRestrictions::none(),
            Some((&self.movie.caps, cadence, options.force_idr)),
            &self.authority,
        )
        .map_err(|error| error.to_string())?;
        if (*same_raster == 1) != matches_raster(file, &options, &plan) {
            return Err(invalid());
        }
        let resources =
            TranscodeResourceEstimate::of(&plan, &Workload::of(file, options.target_height));
        Ok((
            ResolvedAdaptiveEncodingRecipe {
                source_clock: timing.source_clock,
                grid: timing.grid,
                plan,
                options,
                resources,
                policy,
            },
            timing.copy_video,
        ))
    }
}

fn matches_raster(file: &MediaFile, options: &TranscodeOptions, plan: &ResolvedTranscode) -> bool {
    let output = plan.output_contract();
    transcode::output_size(file, options.target_height)
        == output
            .effective_width()
            .zip(output.effective_height())
            .map(|(width, height)| (i64::from(width), i64::from(height)))
}

pub(super) fn run(mut input: impl Read, len: u64, mut output: impl Write) -> io::Result<()> {
    let mut header = [0; RECIPE_HEADER];
    input.read_exact(&mut header)?;
    if &header[..4] != MAGIC || header[12] > 1 {
        return Err(invalid_frame());
    }
    let number = |offset| {
        u32::from_le_bytes(
            header[offset..offset + 4]
                .try_into()
                .expect("checked planner frame field length"),
        ) as usize
    };
    let stored_len = number(4);
    let held_len = number(8);
    let facts_len = number(29);
    let recipe_len = number(33);
    check_lengths(stored_len, held_len)?;
    if facts_len > DecodeFacts::WORKER_WIRE_MAX_BYTES
        || recipe_len > recipe_input::MAX_BYTES
        || len > PLANNER_RECIPE_REQUEST_MAX_BYTES as u64
        || len != (RECIPE_HEADER + stored_len + held_len + facts_len + recipe_len) as u64
    {
        return Err(invalid_frame());
    }
    let source = CopyVideoProbeSource {
        is_hevc: header[12] == 1,
        size: i64::from_le_bytes(
            header[13..21]
                .try_into()
                .expect("checked planner frame field length"),
        ),
        mtime: i64::from_le_bytes(
            header[21..29]
                .try_into()
                .expect("checked planner frame field length"),
        ),
    };
    let authority: &[u8; 32] = header[37..69]
        .try_into()
        .expect("checked planner frame field length");
    let source_identity = DecodeSourceIdentity::from_sha256(
        std::str::from_utf8(&header[69..133]).map_err(|_| invalid_frame())?,
    )
    .map_err(|_| invalid_frame())?;
    let stream = u32::from_le_bytes(
        header[133..137]
            .try_into()
            .expect("checked planner frame field length"),
    );
    let provenance = match header[137] {
        0 => StreamSelectionProvenance::FirstPlayableVideo,
        1 => StreamSelectionProvenance::ExplicitAbsoluteIndex,
        _ => return Err(invalid_frame()),
    };
    let mut bytes = vec![0; stored_len + held_len + facts_len + recipe_len];
    input.read_exact(&mut bytes)?;
    if input.read(&mut [0])? != 0 {
        return Err(invalid_frame());
    }
    let (stored, rest) = bytes.split_at(stored_len);
    let (held, rest) = rest.split_at(held_len);
    let (facts, recipe) = rest.split_at(facts_len);
    let facts = DecodeFacts::decode_worker_wire(
        facts,
        &source_identity,
        Some(stream),
        provenance,
        authority,
    )
    .map_err(|_| invalid_frame())?;
    let recipe = recipe_input::decode(recipe)?;
    if CopyVideoProbeSource::from(&recipe.file) != source {
        return Err(invalid_frame());
    }
    let stored = std::str::from_utf8(stored).map_err(|_| invalid_frame())?;
    let held = std::str::from_utf8(held).map_err(|_| invalid_frame())?;
    let probe = plan_probe(stored, held, source);
    let timing = match probe.result {
        Ok(timing) => timing,
        Err(error) => {
            return rejected(
                &mut output,
                authority,
                probe.admitted_on_reporter_drift,
                error.into_recipe_error(),
            )
        }
    };
    let source_raster = transcode::output_size(&recipe.file, recipe.options.target_height);
    let recipe = match resolve_worker_recipe(recipe, &facts, (timing.source_clock, timing.grid)) {
        Ok(recipe) => recipe,
        Err(error) => {
            return rejected(
                &mut output,
                authority,
                probe.admitted_on_reporter_drift,
                error,
            )
        }
    };
    let presentation = recipe.plan.output_contract();
    let same_raster = u8::from(
        source_raster
            == presentation
                .effective_width()
                .zip(presentation.effective_height())
                .map(|(width, height)| (i64::from(width), i64::from(height))),
    );
    let timing = encode_reply(ProbeReply {
        admitted_on_reporter_drift: probe.admitted_on_reporter_drift,
        result: Ok(ProbeFacts {
            grid: recipe.grid,
            ..timing
        }),
    });
    let plan = recipe
        .plan
        .encode_worker_wire(authority)
        .map_err(|_| invalid_frame())?;
    let options = recipe_input::encode_options(&recipe.options)?;
    write_reply(
        &mut output,
        authority,
        0,
        &[&timing, &[same_raster], &plan, &options],
    )
}

fn rejected(
    output: &mut impl Write,
    authority: &[u8; 32],
    admitted_on_reporter_drift: bool,
    mut error: String,
) -> io::Result<()> {
    error.truncate(error.floor_char_boundary(MAX_ERROR));
    write_reply(
        output,
        authority,
        1 + u8::from(admitted_on_reporter_drift),
        &[error.as_bytes()],
    )
}

fn write_reply(
    output: &mut impl Write,
    authority: &[u8; 32],
    status: u8,
    parts: &[&[u8]],
) -> io::Result<()> {
    let size = PREFIX + parts.iter().map(|part| part.len()).sum::<usize>();
    if size > PLANNER_RECIPE_REPLY_MAX_BYTES {
        return Err(invalid_frame());
    }
    output.write_all(b"RCP1")?;
    output.write_all(&(size as u32).to_le_bytes())?;
    output.write_all(authority)?;
    output.write_all(&[status])?;
    for part in parts {
        output.write_all(part)?;
    }
    output.flush()
}
