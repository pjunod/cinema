//! Bounded projection of the movie policy used by the Linux software planner.
use super::*;
use plurx_core::transcode::decoder_inventory::OperationalRequestClasses;
use std::io;

const MAX_BYTES: usize = 24 * 1024;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FiniteMovieWire {
    build: Option<String>,
    compatibility: Option<String>,
    named_decoder: Option<String>,
    inventoried: bool,
    qualified: bool,
    request_classes: OperationalRequestClasses,
    avc_proofs: Vec<u8>,
}

pub(in crate::transcode) struct FiniteMoviePolicy {
    wire: FiniteMovieWire,
    pub(in crate::transcode) caps: EncoderCaps,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "unsupported bounded movie planning policy",
    )
}

impl MoviePlanPolicy<'_> {
    pub(in crate::transcode) fn encode_finite_worker(
        &self,
        facts: &DecodeFacts,
    ) -> io::Result<Vec<u8>> {
        let codec = facts.codec().ok_or_else(invalid)?;
        if self.decode.plan_policy() != DecodePlanPolicy::Legacy
            || self.decode.macos_processing().is_some()
            || !facts.dolby_vision().is_empty()
            || self.decoders.len() > 128
            || self.cache_build.is_some_and(|build| build.len() > 128)
        {
            return Err(invalid());
        }
        let backend = transcode::DecodeBackend::Software;
        let measured = self.measured_decoders.implementation(codec, backend);
        let qualified = match self.artifacts {
            MovieArtifactPolicy::Forced(value) => value.enforces_receipt(),
            MovieArtifactPolicy::Published { requested: false } => false,
            MovieArtifactPolicy::Published { requested: true } => match measured {
                Some(decoder) => self
                    .diagnostic_policy
                    .bounded_contract_for(
                        codec,
                        decoder,
                        backend.name(),
                        crate::decoder_health::QUALIFIED_STDERR_MODE,
                    )
                    .ok_or_else(invalid)?,
                None => false,
            },
        };
        let wire = FiniteMovieWire {
            build: self.cache_build.map(str::to_owned),
            compatibility: self.decode.compatibility_value().map(str::to_owned),
            named_decoder: measured.filter(|_| qualified).map(str::to_owned),
            inventoried: self.decoders.iter().any(|name| name == codec),
            qualified,
            request_classes: self
                .measured_decoders
                .operational_request_classes()
                .ok_or_else(invalid)?,
            avc_proofs: self
                .caps
                .encode_finite_worker_avc()
                .map_err(|_| invalid())?,
        };
        let packet = serde_json::to_vec(&wire).map_err(|_| invalid())?;
        if packet.len() > MAX_BYTES {
            return Err(invalid());
        }
        Ok(packet)
    }
}

impl FiniteMoviePolicy {
    pub(in crate::transcode) fn decode(frame: &[u8]) -> io::Result<Self> {
        if frame.len() > MAX_BYTES {
            return Err(invalid());
        }
        let wire: FiniteMovieWire = serde_json::from_slice(frame).map_err(|_| invalid())?;
        if wire.build.as_ref().is_some_and(|build| build.len() > 128)
            || wire
                .compatibility
                .as_ref()
                .is_some_and(|value| value.len() > 128 || value.chars().any(char::is_control))
            || wire
                .named_decoder
                .as_ref()
                .is_some_and(|name| !wire.qualified || !transcode::plan_can_name_decoder(name))
        {
            return Err(invalid());
        }
        let caps =
            EncoderCaps::decode_finite_worker_avc(&wire.avc_proofs).map_err(|_| invalid())?;
        Ok(Self { wire, caps })
    }

    pub(in crate::transcode) fn cache_build(&self) -> Option<&str> {
        self.wire.build.as_deref()
    }

    pub(in crate::transcode) fn inputs(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        facts: &DecodeFacts,
    ) -> Result<(TranscodeRequest, DecodeCapabilities, DecodePolicySnapshot), String> {
        let build = self.cache_build().unwrap_or("unconfigured-ffmpeg");
        let identity = DecodeCapabilitySnapshotIdentity::new(
            hex::encode(Sha256::digest(build.as_bytes())),
            "legacy-unqualified-node".to_owned(),
            None,
        )
        .map_err(|error| error.to_string())?;
        let codec = facts
            .codec()
            .ok_or_else(|| "selected video codec is unknown".to_owned())?;
        let software = self
            .wire
            .inventoried
            .then(|| SoftwareDecoder {
                codec: codec.to_owned(),
                implementation: self.wire.named_decoder.clone(),
            })
            .into_iter()
            .collect();
        let capabilities =
            DecodeCapabilities::new(identity, self.wire.request_classes.capabilities(), software)
                .map_err(|error| error.to_string())?;
        let qualification = if self.wire.qualified {
            ArtifactQualification::HealthQualified
        } else {
            ArtifactQualification::Unqualified
        };
        let policy =
            DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, self.wire.compatibility.as_deref())
                .qualifying_artifacts(qualification);
        let request = TranscodeRequest::new(
            Encoder::Software,
            TranscodeMediaOptions::from_options_with_facts(file, options, facts),
        );
        let request = if options.normalized_geometry {
            request.with_normalized_geometry()
        } else {
            request
        };
        let request = match options.auto_quality_rate_profile {
            Some(profile) => request.with_auto_quality_rate_profile(profile),
            None => request,
        };
        Ok((request, capabilities, policy))
    }
}
