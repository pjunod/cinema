//! Private bounded completed-artifact hints. Decoding never grants authority.
use super::output_measurement::{CompleteOutputObservation, ObservedOutputMember, OutputOrigin};
use super::*;
use plurx_core::output_measurement::{FullOutputMeasurement, WireDuration};
use std::io::{Read, Write};

pub(super) const MANIFEST_NAME: &str = "complete-v1.json";
pub(super) const MAX_MANIFEST: u64 = 4 * 1024 * 1024;
/// The first typed static-software artifact fits one charged scratch IO
/// payload. Static and legacy manifests share the same published size limit;
/// the static admission must charge this whole capacity before entry.
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "Current finite/adaptive production callers are Linux-only; preserve this portable metadata/owner interface for unsupported-platform behavior and fixtures."
    )
)]
pub(super) const STATIC_MANIFEST_LIMIT: usize = MAX_MANIFEST as usize;

/// Requested application workspace for the selected static writer. The
/// complete-output observer already owns its original state; publishing a
/// manifest can simultaneously own the completed observation, its parsed
/// validation copy, and the 4 MiB serialization buffer. This counts those
/// concrete Vec/String requests, not allocator or Tokio private overhead.
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "Current finite/adaptive production callers are Linux-only; preserve this portable metadata/owner interface for unsupported-platform behavior and fixtures."
    )
)]
pub(super) fn projected_static_manifest_workspace_bytes(
    entries: usize,
    playlist_capacity: usize,
    logical_heap_bytes: usize,
) -> Option<usize> {
    if entries == 0 || entries > 8192 || playlist_capacity > STATIC_MANIFEST_LIMIT {
        return None;
    }
    let member_bytes = entries.checked_mul(std::mem::size_of::<ObservedOutputMember>())?;
    let observed_slots = entries.checked_mul(std::mem::size_of::<Option<ObservedOutputMember>>())?;
    let validation_members = entries.checked_mul(std::mem::size_of::<ObservedOutputMember>())?;
    let durations = entries.checked_mul(std::mem::size_of::<WireDuration>())?;
    let reduction = entries.checked_mul(std::mem::size_of::<(WireDuration, Option<u64>)>())?;
    // The caller's playlist, original measurement, completed observation and
    // validation copy can coexist. The constructor's canonical-plan check
    // briefly allocates another playlist while only the caller's copy exists,
    // so four copies still cover its peak. Each carries the playlist and small
    // identity strings. The source
    // version is bounded by the finite request's 4096-byte identity gate.
    let origin_copies =
        4usize.checked_mul(playlist_capacity.checked_add(4096)?.checked_add(64 * 3)?)?;
    STATIC_MANIFEST_LIMIT
        .checked_add(origin_copies)?
        .checked_add(member_bytes)?
        .checked_add(observed_slots)?
        .checked_add(validation_members)?
        .checked_add(durations.checked_mul(2)?)?
        .checked_add(reduction.checked_mul(2)?)?
        // Request logical facts, published manifest, and the retained
        // artifact's audio-delivery clone may coexist during handoff.
        .checked_add(logical_heap_bytes.checked_mul(3)?)?
        .checked_add(4096)? // retained display path cloned from the selected finite output
        .checked_add(std::mem::size_of::<ArtifactManifest>())?
        .checked_add(std::mem::size_of::<CompleteOutputObservation>())?
        // The original static run and its rich retained Arc overlap at R-to-S.
        // Count the requested artifact layout (including its compact policy),
        // with the two strong/weak counters and required alignment padding.
        .checked_add(
            std::alloc::Layout::new::<(usize, usize)>()
                .extend(std::alloc::Layout::new::<
                    super::retained::RetainedVodArtifact,
                >())
                .ok()?
                .0
                .pad_to_align()
                .size(),
        )
}

/// Logical delivery facts are separate from the original salted execution.
/// No process digest is stripped and no durable idempotency key is reused.
///
/// Equality is the delivery identity: every field that shapes the bytes or
/// their meaning. `owner_node_id` is recorded but excluded. It names where a
/// candidate's job was dispatched, which does not change one byte of the
/// output. Recovery rebuilds the candidate context from the durable catalog,
/// and that envelope carries no dispatch owner. Comparing it refused every
/// sealed reused output after a restart or reap, so the session stalled
/// instead of resurrecting.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LogicalOutput {
    version: u32,
    file_id: i64,
    kind: SessionKind,
    audio_index: Option<i64>,
    audio_offset_ms: i64,
    subtitle_burn: Option<i64>,
    hdr10: bool,
    copy_video_args: Vec<String>,
    audio_claim: Option<plurx_core::playback::audio::AudioClaim>,
    audio_delivery: Option<plurx_core::playback::audio::AudioDelivery>,
    candidate: Option<LogicalCandidate>,
    owner_node_id: Option<String>,
    production: Option<LogicalProduction>,
    /// How a muxed copy orders its samples. A playlist cannot show it, so a
    /// muxed copy sealed before the field existed reads as `None` and equals no
    /// new one. Video-only copies and encoded output have no order to record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    copy_layout: Option<CopyLayout>,
}

/// Whether sealed output may resume a session it was already issued to. An
/// older muxed layout, recorded or not, is allowed there: the segments locate
/// their own samples, so they play on beside new ones, while a refusal would
/// end the session at the first restart after an upgrade. A new viewer needs
/// equality.
pub(super) fn resumes(sealed: &Option<LogicalOutput>, requested: &Option<LogicalOutput>) -> bool {
    match (sealed, requested) {
        (Some(sealed), Some(requested)) if sealed.copy_layout.is_none() => {
            *sealed == requested.clone().without_soundtrack()
        }
        (Some(sealed), Some(requested))
            if sealed.copy_layout == Some(CopyLayout::AudioFirstV1)
                && requested.copy_layout.is_some() =>
        {
            let mut requested = requested.clone();
            requested.copy_layout = sealed.copy_layout;
            *sealed == requested
        }
        _ => sealed == requested,
    }
}

/// Whether sealed output has the playlist a request expects. A muxed copy with
/// an older layout rounded its durations differently, so there the cuts must
/// agree to within that rounding.
pub(super) fn same_playlist(
    sealed: (&Option<LogicalOutput>, &[u8]),
    requested: (&Option<LogicalOutput>, &[u8]),
) -> bool {
    let layout = |logical: &Option<LogicalOutput>| logical.as_ref().and_then(|l| l.copy_layout);
    if sealed.1 == requested.1 {
        return true;
    }
    if layout(requested.0).is_none() || layout(sealed.0) == layout(requested.0) {
        return false;
    }
    let (Ok(sealed), Ok(requested)) = (
        std::str::from_utf8(sealed.1),
        std::str::from_utf8(requested.1),
    ) else {
        return false;
    };
    let micros = |line: &str| {
        let value = line.strip_prefix("#EXTINF:")?.strip_suffix(',')?;
        Some((value.parse::<f64>().ok()? * 1e6).round() as i64)
    };
    sealed.lines().count() == requested.lines().count()
        && sealed.lines().zip(requested.lines()).all(|(old, new)| {
            old == new
                || micros(old)
                    .zip(micros(new))
                    .is_some_and(|(old, new)| old.abs_diff(new) <= 3)
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum CopyLayout {
    /// Sealed by older servers. mpv lost a segment's sound after a seek.
    AudioFirstV1,
    SoundAtKeyframesV1,
}

impl PartialEq for LogicalOutput {
    fn eq(&self, other: &Self) -> bool {
        // Destructure so a new field cannot be added without deciding here
        // whether it is part of the delivery identity.
        let Self {
            version,
            file_id,
            kind,
            audio_index,
            audio_offset_ms,
            subtitle_burn,
            hdr10,
            copy_video_args,
            audio_claim,
            audio_delivery,
            candidate,
            owner_node_id: _,
            production,
            copy_layout,
        } = self;
        *version == other.version
            && *file_id == other.file_id
            && *kind == other.kind
            && *audio_index == other.audio_index
            && *audio_offset_ms == other.audio_offset_ms
            && *subtitle_burn == other.subtitle_burn
            && *hdr10 == other.hdr10
            && *copy_video_args == other.copy_video_args
            && *audio_claim == other.audio_claim
            && plurx_core::playback::audio::AudioDelivery::same_bytes_opt(
                audio_delivery.as_ref(),
                other.audio_delivery.as_ref(),
            )
            && *candidate == other.candidate
            && *production == other.production
            && *copy_layout == other.copy_layout
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct LogicalCandidate {
    id: plurx_core::playback::candidate::CandidateId,
    digest: [u8; 32],
    geometry: bool,
    grade: plurx_core::transcode::OutputGrade,
    profile: Option<LogicalProfile>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum LogicalProfile {
    H264Sdr1440P30V1,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct LogicalProduction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dv_processing: Option<String>,
    plan: String,
    executable: String,
    build: String,
    subtitle: Option<String>,
    args: Vec<String>,
}

impl LogicalProduction {
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive production callers are Linux-only; preserve this portable metadata/owner interface for unsupported-platform behavior and fixtures."
        )
    )]
    fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = self
            .plan
            .capacity()
            .checked_add(self.executable.capacity())?
            .checked_add(self.build.capacity())?
            .checked_add(self.dv_processing.as_ref().map_or(0, String::capacity))?
            .checked_add(self.subtitle.as_ref().map_or(0, String::capacity))?
            .checked_add(
                self.args
                    .capacity()
                    .checked_mul(std::mem::size_of::<String>())?,
            )?;
        for arg in &self.args {
            bytes = bytes.checked_add(arg.capacity())?;
        }
        Some(bytes)
    }
}

impl LogicalOutput {
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive production callers are Linux-only; preserve this portable metadata/owner interface for unsupported-platform behavior and fixtures."
        )
    )]
    pub(super) fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = self
            .copy_video_args
            .capacity()
            .checked_mul(std::mem::size_of::<String>())?;
        for argument in &self.copy_video_args {
            bytes = bytes.checked_add(argument.capacity())?;
        }
        if let Some(value) = &self.owner_node_id {
            bytes = bytes.checked_add(value.capacity())?;
        }
        if let Some(claim) = &self.audio_claim {
            bytes = bytes.checked_add(claim.requested_heap_bytes()?)?;
        }
        if let Some(audio) = &self.audio_delivery {
            bytes = bytes.checked_add(audio.requested_heap_bytes()?)?;
        }
        if let Some(production) = &self.production {
            bytes = bytes.checked_add(production.requested_heap_bytes()?)?;
        }
        Some(bytes)
    }

    /// Audio resolved for this incoming request before a shared rendition can
    /// replace its recipe. An ordinary encoded request carries a claim, not a
    /// final delivery; recheck that claim against the selected source/route.
    pub(super) fn encoded_audio_for_request(
        &self,
        request: &SessionRequest,
        file: &MediaFile,
    ) -> Option<&plurx_core::playback::audio::AudioDelivery> {
        if !matches!(request.kind, SessionKind::Transcode { .. })
            || self.kind != request.kind
            || self.file_id != request.file_id
            || self.file_id != file.id
            || self.audio_index != request.audio_index
            || self.audio_offset_ms != request.audio_offset_ms
            || self.audio_offset_ms != file.audio_offset_ms
            || self.audio_claim != request.audio_claim
        {
            return None;
        }
        let audio = self.audio_delivery.as_ref()?;
        if !audio.is_encoded_vod_compatible() {
            return None;
        }
        if let Some(retained) = request.audio_delivery.as_ref() {
            return (retained.is_encoded_vod_compatible()
                && retained.byte_identity() == audio.byte_identity())
            .then_some(audio);
        }
        let claim = request.audio_claim.as_ref()?;
        if !claim.valid_snapshot() {
            return None;
        }
        let selected = request.audio_index.map_or_else(
            || file.audio_streams.first(),
            |index| {
                file.audio_streams
                    .iter()
                    .find(|stream| stream.index == index)
            },
        );
        let resolved = plurx_core::playback::audio::resolve_program_audio(
            &file.audio_streams,
            &file.audio_equivalence,
            selected,
            &claim.profile(),
            plurx_core::playback::audio::AudioRoute::EncodedVod,
            request.audio_offset_ms,
        );
        (resolved.is_encoded_vod_compatible() && resolved.byte_identity() == audio.byte_identity())
            .then_some(audio)
    }
    /// Debug-only equality projection. Never expose paths, encoder arguments,
    /// source identities or audio claims from this private matching contract.
    pub(super) fn comparison(&self, requested: &Self) -> serde_json::Value {
        let mut fields = serde_json::Map::new();
        macro_rules! compare {
            ($($field:ident),+ $(,)?) => {$(
                fields.insert(stringify!($field).into(), (self.$field == requested.$field).into());
            )+};
        }
        compare!(
            version,
            file_id,
            kind,
            audio_index,
            audio_offset_ms,
            subtitle_burn,
            hdr10,
            copy_video_args,
            audio_claim,
            audio_delivery,
            candidate,
            owner_node_id,
            production,
            copy_layout
        );
        if let Some((actual, requested)) = self.candidate.as_ref().zip(requested.candidate.as_ref())
        {
            fields.insert(
                "candidate_fields".into(),
                serde_json::json!({
                    "id": actual.id == requested.id,
                    "digest": actual.digest == requested.digest,
                    "geometry": actual.geometry == requested.geometry,
                    "grade": actual.grade == requested.grade,
                    "profile": actual.profile == requested.profile,
                }),
            );
        }
        if let Some((actual, requested)) =
            self.production.as_ref().zip(requested.production.as_ref())
        {
            let differing_positions: Vec<usize> = (0..actual.args.len().max(requested.args.len()))
                .filter(|&index| actual.args.get(index) != requested.args.get(index))
                .take(32)
                .collect();
            fields.insert(
                "production_fields".into(),
                serde_json::json!({
                    "plan": actual.plan == requested.plan,
                    "executable": actual.executable == requested.executable,
                    "build": actual.build == requested.build,
                    "subtitle": actual.subtitle == requested.subtitle,
                    "args": actual.args == requested.args,
                    "actual_arg_count": actual.args.len(),
                    "requested_arg_count": requested.args.len(),
                    "differing_arg_positions_first32": differing_positions,
                }),
            );
        }
        serde_json::Value::Object(fields)
    }
    /// The shared video of a split copy. It holds one track, so it has no
    /// sample order, and output sealed before the field existed still matches.
    pub(super) fn without_soundtrack(mut self) -> Self {
        self.copy_layout = None;
        self
    }

    pub(super) fn resolve(
        request: &SessionRequest,
        encoding: Option<&crate::vodencode::Encoding>,
        file: &MediaFile,
        video: CopyVideoOptions,
    ) -> Self {
        Self {
            version: 1,
            file_id: request.file_id,
            kind: request.kind,
            audio_index: request.audio_index,
            audio_offset_ms: request.audio_offset_ms,
            subtitle_burn: request.subtitle_burn,
            hdr10: request.hdr10,
            copy_video_args: if encoding.is_none() {
                plurx_core::transcode::copy_video_args(file, video)
            } else {
                Vec::new()
            },
            audio_claim: request.audio_claim.clone(),
            audio_delivery: encoding
                .and_then(|e| e.options.audio.clone())
                .or_else(|| request.audio_delivery.clone()),
            candidate: request
                .candidate_context
                .as_ref()
                .map(|c| LogicalCandidate {
                    id: c.candidate_id,
                    digest: c.recipe_digest,
                    geometry: c.normalized_geometry,
                    grade: c.grade,
                    profile: c.profile.map(|profile| match profile {
                        plurx_core::transcode::AutoQualityRateProfile::H264Sdr1440P30V1 => {
                            LogicalProfile::H264Sdr1440P30V1
                        }
                    }),
                }),
            owner_node_id: request
                .candidate_context
                .as_ref()
                .and_then(|c| c.owner_node_id.clone()),
            copy_layout: encoding.is_none().then_some(CopyLayout::SoundAtKeyframesV1),
            production: encoding.map(|e| LogicalProduction {
                dv_processing: match &e.dv_processing {
                    plurx_core::transcode::dv_processing::DvSelection::Selected(plan) => {
                        Some(plan.semantic_digest().as_str().to_owned())
                    }
                    plurx_core::transcode::dv_processing::DvSelection::KeepExisting(_) => None,
                },
                plan: e.plan.plan_digest().to_owned(),
                executable: e.executable.digest.clone(),
                build: e.ffmpeg_build.clone(),
                subtitle: e.subtitle_digest.clone(),
                args: {
                    let end = e.grid.duration_ticks(file.duration_ms.unwrap_or(0));
                    e.args(file, 0.0, end as f64 / f64::from(e.grid.numerator))
                },
            }),
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ArtifactManifest {
    version: u32,
    pub(super) id: String,
    pub(super) origin: OutputOrigin,
    pub(super) logical: LogicalOutput,
    init_bytes: u64,
    members: Vec<ObservedOutputMember>,
}

impl ArtifactManifest {
    /// Build the historical manifest shape from the original finite pump's
    /// post-publication observations. No second hard-link directory is made.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive production callers are Linux-only; preserve this portable metadata/owner interface for unsupported-platform behavior and fixtures."
        )
    )]
    pub(super) fn from_finite_observation(
        id: uuid::Uuid,
        observation: CompleteOutputObservation,
        logical: LogicalOutput,
        init_bytes: u64,
    ) -> Self {
        Self {
            version: 1,
            id: id.to_string(),
            origin: observation.preimage,
            logical,
            init_bytes,
            members: observation.members,
        }
    }

    /// Serialize into one pre-reserved buffer that cannot grow beyond the
    /// static scratch plan's IO bound. Its digest is the same historical
    /// complete-v1 JSON seal used by Store output identity.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive production callers are Linux-only; preserve this portable metadata/owner interface for unsupported-platform behavior and fixtures."
        )
    )]
    pub(super) fn encode_finite_bounded(&self) -> io::Result<(Vec<u8>, [u8; 32])> {
        self.observation()?;
        struct Bounded(Vec<u8>);
        impl Write for Bounded {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if bytes.len() > STATIC_MANIFEST_LIMIT - self.0.len() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                self.0.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(STATIC_MANIFEST_LIMIT)
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        if bytes.capacity() > STATIC_MANIFEST_LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut writer = Bounded(bytes);
        serde_json::to_writer(&mut writer, self).map_err(io::Error::other)?;
        if writer.0.is_empty() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let seal = Sha256::digest(&writer.0).into();
        Ok((writer.0, seal))
    }

    /// Canonical typed metadata seals every actual member digest/length and
    /// logical fact. The execution origin alone does not bind those bytes.
    pub(super) fn seal(&self) -> io::Result<[u8; 32]> {
        self.observation()?;
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        if bytes.len() as u64 > MAX_MANIFEST {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Sha256::digest(bytes).into())
    }
    pub(super) fn from_artifact(
        artifact: &super::retained::RetainedVodArtifact,
        logical: LogicalOutput,
    ) -> Self {
        Self {
            version: 1,
            id: artifact.id.to_string(),
            origin: artifact.observation.preimage.clone(),
            logical,
            init_bytes: artifact.init_bytes,
            members: artifact.observation.members.clone(),
        }
    }

    pub(super) fn observation(&self) -> io::Result<CompleteOutputObservation> {
        if self.version != 1
            || self.logical.version != 1
            || uuid::Uuid::parse_str(&self.id).is_err()
            || self.init_bytes == 0
            || self.members.is_empty()
            || self.members.len() > 8192
            || self.origin.playlist.len() > MAX_MANIFEST as usize
            || self.origin.source_version.is_empty()
            || self.origin.recipe_key.len() != 64
            || !valid_digest(&self.origin.recipe_key)
            || !valid_digest(&self.origin.served_init)
            || !valid_digest(&self.origin.muxer_init)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let playlist =
            std::str::from_utf8(&self.origin.playlist).map_err(|_| io::ErrorKind::InvalidData)?;
        if !playlist.ends_with("#EXT-X-ENDLIST\n") {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut targets = playlist
            .lines()
            .filter_map(|line| line.strip_prefix("#EXT-X-TARGETDURATION:"));
        let target = targets
            .next()
            .filter(|_| targets.next().is_none())
            .and_then(|value| value.parse::<u64>().ok())
            .ok_or(io::ErrorKind::InvalidData)?;
        let mut durations = Vec::new();
        durations
            .try_reserve_exact(self.members.len())
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        if durations.capacity() > self.members.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        for value in playlist
            .lines()
            .filter_map(|line| line.strip_prefix("#EXTINF:"))
        {
            if durations.len() == self.members.len() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            durations.push(
                WireDuration::parse(value.strip_suffix(',').ok_or(io::ErrorKind::InvalidData)?)
                    .ok_or(io::ErrorKind::InvalidData)?,
            );
        }
        if durations.len() != self.members.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut names = playlist
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'));
        if (0..self.members.len())
            .any(|index| names.next() != Some(segment_name(index as u64).as_str()))
            || names.next().is_some()
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let origin = self.origin.identity();
        let mut reducer = FullOutputMeasurement::new(origin, target, &durations);
        for (i, member) in self.members.iter().enumerate() {
            reducer.observe(origin, i, member.bytes);
        }
        let rates = reducer
            .rates(true)
            .map_err(|_| io::ErrorKind::InvalidData)?;
        Ok(CompleteOutputObservation {
            preimage: self.origin.clone(),
            rates,
            epoch: self.origin.epoch,
            served_init: self.origin.served_init.clone(),
            members: self.members.clone(),
        })
    }

    pub(super) fn charge(&self) -> io::Result<u64> {
        self.observation()?
            .rates
            .wire_bytes
            .checked_add(self.init_bytes)
            .and_then(|bytes| bytes.checked_add(MAX_MANIFEST))
            .ok_or_else(|| io::ErrorKind::InvalidData.into())
    }

    pub(super) fn matches_request(
        &self,
        rendition: &Rendition,
        incoming_logical: &Option<LogicalOutput>,
    ) -> bool {
        incoming_logical.as_ref() == Some(&self.logical)
            && rendition.source.as_ref().is_some_and(|s| {
                s.unchanged_in_place() && s.object_version() == self.origin.source_version
            })
            && same_playlist(
                (incoming_logical, &self.origin.playlist),
                (&rendition.recipe.retained_logical, &rendition.playlist),
            )
    }
    #[cfg(test)]
    pub(super) fn matches(&self, rendition: &Rendition) -> bool {
        self.matches_request(rendition, &rendition.recipe.retained_logical)
    }

    pub(super) fn read(directory: &Path) -> io::Result<Self> {
        let metadata = std::fs::symlink_metadata(directory)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let path = directory.join(MANIFEST_NAME);
        let mut file = open_regular(&path)?;
        let len = file.metadata()?.len();
        if len == 0 || len > MAX_MANIFEST {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = Vec::with_capacity(len as usize);
        (&mut file).take(MAX_MANIFEST + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != len {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let value: Self = serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
        if directory.file_name().and_then(|n| n.to_str()) != Some(value.id.to_string().as_str()) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        value.observation()?;
        Ok(value)
    }

    pub(super) fn commit(&self, directory: &Path) -> io::Result<()> {
        self.observation()?;
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        if bytes.len() as u64 > MAX_MANIFEST {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let temporary = directory.join(".complete.tmp");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        std::fs::rename(temporary, directory.join(MANIFEST_NAME))?;
        #[cfg(unix)]
        std::fs::File::open(directory)?.sync_all()?;
        Ok(())
    }

    pub(super) fn validate_files(&self, directory: &Path, deadline: Instant) -> io::Result<()> {
        self.observation()?;
        verify_file(
            &directory.join(INIT_NAME),
            self.init_bytes,
            &self.origin.served_init,
            deadline,
        )?;
        for (index, member) in self.members.iter().enumerate() {
            verify_file(
                &directory.join(segment_name(index as u64)),
                member.bytes,
                &hex::encode(member.digest),
                deadline,
            )?;
        }
        Ok(())
    }

    pub(super) fn into_artifact(
        self,
        directory: PathBuf,
    ) -> io::Result<super::retained::RetainedVodArtifact> {
        let observation = self.observation()?;
        let charge = self.charge()?;
        let seal = self.seal()?;
        Ok(super::retained::RetainedVodArtifact {
            private_preparation_origin: std::sync::OnceLock::new(),
            id: uuid::Uuid::parse_str(&self.id).map_err(|_| io::ErrorKind::InvalidData)?,
            observation,
            directory,
            #[cfg(target_os = "linux")]
            finite_output: None,
            #[cfg(target_os = "linux")]
            static_policy: None,
            charge,
            init_bytes: self.init_bytes,
            repair: Mutex::new(()),
            recipe_key: self.origin.recipe_key,
            source_version: self.origin.source_version,
            candidate: None,
            audio_delivery: self.logical.audio_delivery.clone(),
            durable: true,
            logical: Some(self.logical),
            validated: AtomicBool::new(false),
            sealed_identity: std::sync::OnceLock::from(seal),
        })
    }

    /// Construct Store-facing facts from the SAME retained S selector after
    /// the core's known R-to-S transfer. The pathname is display identity;
    /// all selected reads use its counted native reader cells.
    #[cfg(target_os = "linux")]
    pub(super) fn into_finite_artifact(
        self,
        output: plurx_core::adaptive_resources::runtime::finite_vod::FiniteOutput,
    ) -> io::Result<super::retained::RetainedVodArtifact> {
        let observation = self.observation()?;
        let charge = self.charge()?;
        let seal = self.seal()?;
        Ok(super::retained::RetainedVodArtifact {
            private_preparation_origin: std::sync::OnceLock::new(),
            id: uuid::Uuid::parse_str(&self.id).map_err(|_| io::ErrorKind::InvalidData)?,
            observation,
            directory: output.path().to_path_buf(),
            finite_output: Some(output),
            static_policy: None,
            charge,
            init_bytes: self.init_bytes,
            repair: Mutex::new(()),
            recipe_key: self.origin.recipe_key,
            source_version: self.origin.source_version,
            candidate: None,
            audio_delivery: self.logical.audio_delivery.clone(),
            durable: true,
            logical: Some(self.logical),
            validated: AtomicBool::new(false),
            sealed_identity: std::sync::OnceLock::from(seal),
        })
    }
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn open_regular(path: &Path) -> io::Result<std::fs::File> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

fn verify_file(path: &Path, expected: u64, digest: &str, deadline: Instant) -> io::Result<()> {
    let mut file = open_regular(path)?;
    let before = file.metadata()?;
    if before.len() != expected {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 65_536];
    let mut bytes = 0_u64;
    loop {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        bytes = bytes
            .checked_add(read as u64)
            .ok_or(io::ErrorKind::InvalidData)?;
        if bytes > expected {
            return Err(io::ErrorKind::InvalidData.into());
        }
        hash.update(&buffer[..read]);
    }
    let after = file.metadata()?;
    if bytes != expected
        || hex::encode(hash.finalize()) != digest
        || before.len() != after.len()
        || before.modified()? != after.modified()?
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}
