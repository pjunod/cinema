//! Private frames for the selected held-source worker. Construction and
//! reception both validate the fixed binary contract. Authority is supplied
//! separately by the original collector; the worker merely echoes it.

use super::*;

// Version 2 carries `DolbyVisionFacts::in_band_only`, which both digests commit.
const FACTS_VERSION: &[u8; 4] = b"DFW2";
const CATALOG_VERSION: &[u8; 4] = b"DCW2";
const DESCRIPTOR_BOUND: u8 = 1;

fn invalid() -> PlanError {
    PlanError::InvalidFact("worker frame")
}

impl DecodeFacts {
    #[doc(hidden)]
    pub const WORKER_WIRE_MAX_BYTES: usize = 8 * 1024;

    #[doc(hidden)]
    pub fn encode_worker_wire(&self, authority: &[u8; 32]) -> Result<Vec<u8>, PlanError> {
        if self.binding != PlanSourceBinding::DescriptorBound
            || self.worker_digest()? != self.facts_digest
        {
            return Err(invalid());
        }
        let mut out = Writer::new(Self::WORKER_WIRE_MAX_BYTES, FACTS_VERSION);
        out.bytes(self.source_identity.as_str().as_bytes());
        out.bytes(authority);
        out.bytes(self.input_video_stream.to_le_bytes());
        out.byte(tag(&SELECTIONS, self.selection_provenance)?);
        out.byte(DESCRIPTOR_BOUND);
        for value in [
            &self.codec,
            &self.profile,
            &self.pixel_format,
            &self.chroma_sampling,
        ] {
            out.text(value.as_deref(), MAX_FACT_TOKEN_BYTES, true)?;
        }
        out.optional(self.width, |out, value| out.bytes(value.to_le_bytes()));
        out.optional(self.height, |out, value| out.bytes(value.to_le_bytes()));
        out.byte(tag(&RATES, self.frame_rate.provenance)?);
        out.ratio(self.frame_rate.value);
        out.ratio(self.sample_aspect_ratio);
        out.optional(self.rotation_degrees, |out, value| {
            out.bytes(value.to_le_bytes())
        });
        out.boolean(self.normalization_transform_known);
        out.text(self.field_order.as_deref(), MAX_FACT_TOKEN_BYTES, true)?;
        out.byte(tag(&INTERLACE, self.interlace_verdict)?);
        out.boolean(self.hevc_progressive_constraint);
        out.optional(self.bit_depth, Writer::byte);
        for value in [
            &self.color_range,
            &self.color_space,
            &self.color_transfer,
            &self.color_primaries,
        ] {
            out.text(value.as_deref(), MAX_FACT_TOKEN_BYTES, true)?;
        }
        out.metadata(
            self.dynamic_range,
            self.hdr_format.as_deref(),
            self.dolby_vision,
            self.max_cll,
            self.mastering_max_luminance,
        )?;
        out.bytes(self.facts_digest.as_bytes());
        out.finish()
    }

    #[doc(hidden)]
    pub fn decode_worker_wire(
        frame: &[u8],
        expected_source: &DecodeSourceIdentity,
        expected_stream: Option<u32>,
        expected_selection: StreamSelectionProvenance,
        expected_authority: &[u8; 32],
    ) -> Result<Self, PlanError> {
        let mut input = Reader::new(frame, Self::WORKER_WIRE_MAX_BYTES, FACTS_VERSION)?;
        if input.take(64)? != expected_source.as_str().as_bytes()
            || input.take(32)? != expected_authority
        {
            return Err(invalid());
        }
        let input_video_stream = input.u32()?;
        let selection_provenance = input.enumeration(&SELECTIONS)?;
        if expected_stream.is_some_and(|expected| expected != input_video_stream)
            || selection_provenance != expected_selection
            || input.byte()? != DESCRIPTOR_BOUND
        {
            return Err(invalid());
        }
        let codec = input.token()?;
        let profile = input.token()?;
        let pixel_format = input.token()?;
        let chroma_sampling = input.token()?;
        let width = input.optional(Reader::u32)?;
        let height = input.optional(Reader::u32)?;
        let frame_rate = FrameRate {
            provenance: input.enumeration(&RATES)?,
            value: input.ratio()?,
        };
        let sample_aspect_ratio = input.ratio()?;
        let rotation_degrees = input.optional(|input| Ok(i32::from_le_bytes(input.array()?)))?;
        let normalization_transform_known = input.boolean()?;
        let field_order = input.token()?;
        let interlace_verdict = input.enumeration(&INTERLACE)?;
        let hevc_progressive_constraint = input.boolean()?;
        let bit_depth = input.optional(Reader::byte)?;
        let color_range = input.token()?;
        let color_space = input.token()?;
        let color_transfer = input.token()?;
        let color_primaries = input.token()?;
        let metadata = input.metadata()?;
        let reported_digest = input.take(64)?;
        input.finish()?;

        let mut facts = Self {
            input_video_stream,
            selection_provenance,
            codec,
            profile,
            pixel_format,
            chroma_sampling,
            width,
            height,
            frame_rate,
            sample_aspect_ratio,
            rotation_degrees,
            normalization_transform_known,
            field_order,
            interlace_verdict,
            hevc_progressive_constraint,
            bit_depth,
            color_range,
            color_space,
            color_transfer,
            color_primaries,
            dynamic_range: metadata.dynamic_range,
            hdr_format: metadata.hdr_format,
            dolby_vision: metadata.dolby_vision,
            max_cll: metadata.max_cll,
            mastering_max_luminance: metadata.mastering_max_luminance,
            source_identity: expected_source.clone(),
            binding: PlanSourceBinding::DescriptorBound,
            facts_digest: String::new(),
        };
        facts.facts_digest = facts.worker_digest()?;
        if facts.facts_digest.as_bytes() != reported_digest {
            return Err(invalid());
        }
        Ok(facts)
    }

    fn worker_digest(&self) -> Result<String, PlanError> {
        let raw_scan = ScanType::from_field_order(self.field_order());
        if self.width.is_some_and(|width| width < 2)
            || self.height.is_some_and(|height| height < 2)
            || self
                .bit_depth
                .is_some_and(|depth| !(1..=32).contains(&depth))
            || self
                .rotation_degrees
                .is_some_and(|value| !matches!(value, 0 | 90 | 180 | 270))
            || (self.rotation_degrees.is_none() && self.normalization_transform_known)
            || self.frame_rate.value.is_some()
                != matches!(
                    self.frame_rate.provenance,
                    FrameRateProvenance::Average | FrameRateProvenance::Nominal
                )
            || self.chroma_sampling
                != self
                    .pixel_format
                    .as_deref()
                    .and_then(chroma_from_pixel_format)
            || (self.hevc_progressive_constraint
                && (self.codec() != Some("hevc")
                    || raw_scan != ScanType::Unknown
                    || self.field_order().is_some_and(|order| order != "unknown")))
            || (self.interlace_verdict != InterlaceVerdict::NotChecked
                && !matches!(raw_scan, ScanType::Interlaced(_)))
        {
            return Err(invalid());
        }
        if !self.dolby_vision.is_empty() {
            DecodeCatalogMetadata::new(
                self.dynamic_range.map(DynamicRangeClass::name),
                self.hdr_format.as_deref(),
                self.dolby_vision,
            )?;
        }
        let mut digest = self.base_digest()?;
        if self.hevc_progressive_constraint {
            digest = hevc_progressive_digest(&digest);
        }
        if self.interlace_verdict != InterlaceVerdict::NotChecked {
            digest = interlace_digest(&digest, self.interlace_verdict);
        }
        Ok(digest)
    }
}

impl DecodeCatalogMetadata {
    #[doc(hidden)]
    pub const WORKER_WIRE_MAX_BYTES: usize = 1024;

    #[doc(hidden)]
    pub fn encode_worker_wire(&self) -> Result<Vec<u8>, PlanError> {
        let mut out = Writer::new(Self::WORKER_WIRE_MAX_BYTES, CATALOG_VERSION);
        out.metadata(
            self.dynamic_range,
            self.hdr_format.as_deref(),
            self.dolby_vision,
            self.max_cll,
            self.mastering_max_luminance,
        )?;
        out.finish()
    }

    #[doc(hidden)]
    pub fn decode_worker_wire(frame: &[u8]) -> Result<Self, PlanError> {
        let mut input = Reader::new(frame, Self::WORKER_WIRE_MAX_BYTES, CATALOG_VERSION)?;
        let metadata = input.metadata()?;
        input.finish()?;
        let checked = Self::new_with_luminance(
            metadata.dynamic_range.map(DynamicRangeClass::name),
            metadata.hdr_format.as_deref(),
            metadata.dolby_vision,
            metadata.max_cll,
            metadata.mastering_max_luminance,
        )?;
        // A contradictory HDR10+ label could be normalized by the catalog
        // constructor. Accept only the canonical already-normalized fields.
        if checked.dynamic_range != metadata.dynamic_range
            || checked.hdr_format != metadata.hdr_format
        {
            return Err(invalid());
        }
        Ok(checked)
    }
}

const SELECTIONS: [StreamSelectionProvenance; 2] = [
    StreamSelectionProvenance::FirstPlayableVideo,
    StreamSelectionProvenance::ExplicitAbsoluteIndex,
];
const RATES: [FrameRateProvenance; 4] = [
    FrameRateProvenance::Average,
    FrameRateProvenance::Nominal,
    FrameRateProvenance::Variable,
    FrameRateProvenance::Unknown,
];
const INTERLACE: [InterlaceVerdict; 4] = [
    InterlaceVerdict::NotChecked,
    InterlaceVerdict::FlagConfirmed,
    InterlaceVerdict::FlagOverruled,
    InterlaceVerdict::IdetUnavailable,
];
const RANGES: [DynamicRangeClass; 5] = [
    DynamicRangeClass::Sdr,
    DynamicRangeClass::Hdr10,
    DynamicRangeClass::Hdr10Plus,
    DynamicRangeClass::Hlg,
    DynamicRangeClass::DolbyVision,
];

fn tag<T: Eq>(options: &[T], value: T) -> Result<u8, PlanError> {
    options
        .iter()
        .position(|option| *option == value)
        .and_then(|index| u8::try_from(index).ok())
        .ok_or_else(invalid)
}

struct Metadata {
    dynamic_range: Option<DynamicRangeClass>,
    hdr_format: Option<String>,
    dolby_vision: DolbyVisionFacts,
    max_cll: Option<u32>,
    mastering_max_luminance: Option<u32>,
}

struct Writer {
    body: Vec<u8>,
    limit: usize,
}

impl Writer {
    fn new(limit: usize, version: &[u8; 4]) -> Self {
        let mut body = Vec::with_capacity(limit);
        body.extend_from_slice(version);
        Self { body, limit }
    }

    fn finish(self) -> Result<Vec<u8>, PlanError> {
        (self.body.len() <= self.limit)
            .then_some(self.body)
            .ok_or_else(invalid)
    }

    fn bytes(&mut self, value: impl AsRef<[u8]>) {
        self.body.extend_from_slice(value.as_ref());
    }

    fn byte(&mut self, value: u8) {
        self.body.push(value);
    }

    fn boolean(&mut self, value: bool) {
        self.byte(u8::from(value));
    }

    fn optional<T>(&mut self, value: Option<T>, write: impl FnOnce(&mut Self, T)) {
        self.boolean(value.is_some());
        if let Some(value) = value {
            write(self, value);
        }
    }

    fn ratio(&mut self, value: Option<Rational>) {
        self.optional(value, |out, value| {
            out.bytes(value.numerator().to_le_bytes());
            out.bytes(value.denominator().to_le_bytes());
        });
    }

    fn text(
        &mut self,
        value: Option<&str>,
        limit: usize,
        lower_ascii: bool,
    ) -> Result<(), PlanError> {
        let Some(value) = value else {
            self.bytes(0u16.to_le_bytes());
            return Ok(());
        };
        validate_text(value, limit, lower_ascii)?;
        self.bytes(
            u16::try_from(value.len())
                .map_err(|_| invalid())?
                .to_le_bytes(),
        );
        self.bytes(value.as_bytes());
        Ok(())
    }

    fn metadata(
        &mut self,
        dynamic_range: Option<DynamicRangeClass>,
        hdr_format: Option<&str>,
        dolby: DolbyVisionFacts,
        max_cll: Option<u32>,
        mastering_max_luminance: Option<u32>,
    ) -> Result<(), PlanError> {
        let range = dynamic_range.map(|value| tag(&RANGES, value)).transpose()?;
        self.optional(range, Self::byte);
        self.text(hdr_format, MAX_METADATA_TEXT_BYTES, false)?;
        for value in [dolby.profile, dolby.level, dolby.bl_compat_id] {
            self.optional(value, |out, value| out.bytes(value.to_le_bytes()));
        }
        self.optional(dolby.el_present, Self::boolean);
        self.optional(dolby.rpu_present, Self::boolean);
        self.boolean(dolby.in_band_only);
        self.optional(max_cll, |out, value| out.bytes(value.to_le_bytes()));
        self.optional(mastering_max_luminance, |out, value| {
            out.bytes(value.to_le_bytes())
        });
        Ok(())
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn new(frame: &'a [u8], limit: usize, version: &[u8; 4]) -> Result<Self, PlanError> {
        if frame.len() > limit {
            return Err(invalid());
        }
        frame.strip_prefix(version).map(Self).ok_or_else(invalid)
    }

    fn finish(self) -> Result<(), PlanError> {
        self.0.is_empty().then_some(()).ok_or_else(invalid)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], PlanError> {
        let (data, rest) = self.0.split_at_checked(len).ok_or_else(invalid)?;
        self.0 = rest;
        Ok(data)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], PlanError> {
        self.take(N)?.try_into().map_err(|_| invalid())
    }

    fn byte(&mut self) -> Result<u8, PlanError> {
        Ok(self.array::<1>()?[0])
    }

    fn u32(&mut self) -> Result<u32, PlanError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn i64(&mut self) -> Result<i64, PlanError> {
        Ok(i64::from_le_bytes(self.array()?))
    }

    fn boolean(&mut self) -> Result<bool, PlanError> {
        self.enumeration(&[false, true])
    }

    fn enumeration<T: Copy>(&mut self, values: &[T]) -> Result<T, PlanError> {
        values
            .get(usize::from(self.byte()?))
            .copied()
            .ok_or_else(invalid)
    }

    fn optional<T>(
        &mut self,
        read: impl FnOnce(&mut Self) -> Result<T, PlanError>,
    ) -> Result<Option<T>, PlanError> {
        self.boolean()?.then(|| read(self)).transpose()
    }

    fn ratio(&mut self) -> Result<Option<Rational>, PlanError> {
        self.optional(|input| {
            let numerator = input.u32()?;
            let denominator = input.u32()?;
            Rational::new(numerator, denominator)
                .filter(|ratio| {
                    ratio.numerator() == numerator && ratio.denominator() == denominator
                })
                .ok_or_else(invalid)
        })
    }

    fn token(&mut self) -> Result<Option<String>, PlanError> {
        self.text(MAX_FACT_TOKEN_BYTES, true)
    }

    fn text(&mut self, limit: usize, lower_ascii: bool) -> Result<Option<String>, PlanError> {
        let length = usize::from(u16::from_le_bytes(self.array()?));
        if length == 0 {
            return Ok(None);
        }
        if length > limit {
            return Err(invalid());
        }
        let value = std::str::from_utf8(self.take(length)?).map_err(|_| invalid())?;
        validate_text(value, limit, lower_ascii)?;
        Ok(Some(value.to_owned()))
    }

    fn metadata(&mut self) -> Result<Metadata, PlanError> {
        Ok(Metadata {
            dynamic_range: self.optional(|input| input.enumeration(&RANGES))?,
            hdr_format: self.text(MAX_METADATA_TEXT_BYTES, false)?,
            dolby_vision: DolbyVisionFacts {
                profile: self.optional(Self::i64)?,
                level: self.optional(Self::i64)?,
                bl_compat_id: self.optional(Self::i64)?,
                el_present: self.optional(Self::boolean)?,
                rpu_present: self.optional(Self::boolean)?,
                // Committed by the catalog and facts digests, so it must
                // cross: a stream found only in its own pictures would
                // otherwise reach the worker as a different source.
                in_band_only: self.boolean()?,
            },
            max_cll: self.optional(Self::u32)?,
            mastering_max_luminance: self.optional(Self::u32)?,
        })
    }
}

fn validate_text(value: &str, limit: usize, lower_ascii: bool) -> Result<(), PlanError> {
    if value.is_empty()
        || value.len() > limit
        || value != value.trim()
        || value.chars().any(char::is_control)
        || (lower_ascii && value.bytes().any(|byte| byte.is_ascii_uppercase()))
    {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const AUTHORITY: [u8; 32] = [0x57; 32];

    fn identity(byte: char) -> DecodeSourceIdentity {
        DecodeSourceIdentity::from_sha256(byte.to_string().repeat(64)).expect("source identity")
    }

    fn fixture(field_order: &str) -> Value {
        json!({
            "streams": [{
                "index": 3, "codec_type": "video", "codec_name": "hevc", "profile": "Main 10",
                "pix_fmt": "yuv420p10le", "width": 3840, "height": 2160,
                "avg_frame_rate": "24000/1001", "sample_aspect_ratio": "4:3",
                "field_order": field_order, "color_transfer": "smpte2084"
            }],
            "plurx_hevc_scan_v1": {"stream_index": 3, "progressive_frame_only": true}
        })
    }

    #[test]
    fn decode_worker_wire_preserves_descriptor_bound_refinements() {
        let source = identity('a');
        let catalog = DecodeCatalogMetadata::new_with_luminance(
            Some("hdr10"),
            Some("SMPTE ST 2094 HDR10+"),
            DolbyVisionFacts::default(),
            Some(1000),
            Some(1200),
        )
        .expect("HDR10+ metadata");
        let catalog_wire = catalog.encode_worker_wire().expect("catalog frame");
        assert_eq!(
            DecodeCatalogMetadata::decode_worker_wire(&catalog_wire).expect("same catalog"),
            catalog
        );
        let hevc = fixture("unknown");
        let base =
            DecodeFacts::from_ffprobe_json_at_with_catalog(&hevc, source.clone(), 3, &catalog)
                .expect("selected held metadata");
        assert!(base.encode_worker_wire(&AUTHORITY).is_err());
        let hevc = base.with_stored_hevc_scan(&hevc).descriptor_bound();
        let interlace = DecodeFacts::from_ffprobe_json(&fixture("tt"), source.clone())
            .expect("first playable held metadata")
            .with_interlace_verdict(InterlaceVerdict::FlagOverruled)
            .descriptor_bound();
        assert!(hevc.hevc_progressive_constraint);
        assert_eq!(
            interlace.interlace_verdict(),
            InterlaceVerdict::FlagOverruled
        );
        for facts in [hevc, interlace] {
            let frame = facts.encode_worker_wire(&AUTHORITY).expect("facts frame");
            let decoded = DecodeFacts::decode_worker_wire(
                &frame,
                &source,
                Some(3),
                facts.selection_provenance(),
                &AUTHORITY,
            )
            .expect("same held facts");
            assert_eq!(facts, decoded);
        }
    }

    /// A Dolby Vision stream found only in its own pictures keeps that fact
    /// through both frames, so the worker's digest matches the parent's.
    #[test]
    fn decode_worker_wire_keeps_in_band_only_dolby_vision() {
        let source = identity('a');
        let catalog = DecodeCatalogMetadata::new_with_luminance(
            Some("dolby_vision"),
            Some("Dolby Vision · Profile 8 (HDR10-compatible)"),
            DolbyVisionFacts {
                profile: Some(8),
                rpu_present: Some(true),
                in_band_only: true,
                ..Default::default()
            },
            None,
            None,
        )
        .expect("sampled Profile 8 metadata");
        let catalog_wire = catalog.encode_worker_wire().expect("catalog frame");
        assert_eq!(
            DecodeCatalogMetadata::decode_worker_wire(&catalog_wire).expect("same catalog"),
            catalog
        );
        let hevc = fixture("unknown");
        let facts =
            DecodeFacts::from_ffprobe_json_at_with_catalog(&hevc, source.clone(), 3, &catalog)
                .expect("selected held metadata")
                .with_stored_hevc_scan(&hevc)
                .descriptor_bound();
        assert!(facts.dolby_vision().in_band_only);
        let frame = facts.encode_worker_wire(&AUTHORITY).expect("facts frame");
        let decoded = DecodeFacts::decode_worker_wire(
            &frame,
            &source,
            Some(3),
            facts.selection_provenance(),
            &AUTHORITY,
        )
        .expect("same held facts");
        assert_eq!(facts, decoded);
    }

    #[test]
    fn decode_worker_wire_refuses_foreign_and_malformed_frames() {
        let source = identity('a');
        let selection = StreamSelectionProvenance::ExplicitAbsoluteIndex;
        let facts = DecodeFacts::from_ffprobe_json_at(&fixture("unknown"), source.clone(), 3)
            .expect("selected held metadata")
            .descriptor_bound();
        let frame = facts.encode_worker_wire(&AUTHORITY).expect("facts frame");
        let decode = |frame: &[u8]| {
            DecodeFacts::decode_worker_wire(frame, &source, Some(3), selection, &AUTHORITY)
        };
        assert!(DecodeFacts::decode_worker_wire(
            &frame,
            &identity('b'),
            Some(3),
            selection,
            &AUTHORITY
        )
        .is_err());
        assert!(
            DecodeFacts::decode_worker_wire(&frame, &source, Some(2), selection, &AUTHORITY)
                .is_err()
        );
        assert!(
            DecodeFacts::decode_worker_wire(&frame, &source, None, selection, &[0; 32]).is_err()
        );
        assert!(DecodeFacts::decode_worker_wire(
            &frame,
            &source,
            None,
            StreamSelectionProvenance::FirstPlayableVideo,
            &AUTHORITY
        )
        .is_err());

        let selection_offset = FACTS_VERSION.len() + 64 + 32 + 4;
        let binding_offset = selection_offset + 1;
        let mut cursor = Reader(&frame[binding_offset + 1..]);
        for _ in 0..4 {
            cursor.token().expect("fixture tokens");
        }
        cursor.optional(Reader::u32).expect("width");
        cursor.optional(Reader::u32).expect("height");
        cursor.enumeration(&RATES).expect("rate provenance");
        let rate_denominator_offset = frame.len() - cursor.0.len() + 1 + 4;
        for offset in [
            0,
            selection_offset,
            binding_offset,
            rate_denominator_offset,
            frame.len() - 1,
        ] {
            let mut corrupt = frame.clone();
            corrupt[offset] = u8::MAX;
            assert!(decode(&corrupt).is_err(), "corrupt offset {offset}");
        }
        let mut invalid_ratio = frame.clone();
        invalid_ratio[rate_denominator_offset..rate_denominator_offset + 4].fill(0);
        assert!(decode(&invalid_ratio).is_err());
        assert!(decode(&frame[..frame.len() - 1]).is_err());
        let mut trailing = frame;
        trailing.push(0);
        assert!(decode(&trailing).is_err());
        assert!(decode(&vec![0; DecodeFacts::WORKER_WIRE_MAX_BYTES + 1]).is_err());

        let catalog = DecodeCatalogMetadata::new(
            Some("hdr10plus"),
            Some("HDR10+"),
            DolbyVisionFacts::default(),
        )
        .expect("catalog");
        let mut frame = catalog.encode_worker_wire().expect("catalog frame");
        // Change the range tag to the coarser HDR10, keeping the richer label.
        frame[CATALOG_VERSION.len() + 1] = 1;
        assert!(DecodeCatalogMetadata::decode_worker_wire(&frame).is_err());
    }
}
