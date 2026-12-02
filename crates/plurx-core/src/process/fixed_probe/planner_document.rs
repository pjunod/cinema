//! The original planner owns the exact FFprobe output and its parser child.
use std::io::{self, Read, Write};
use std::time::Instant;

use super::*;
use crate::process::fixed_planning_engine::native::RawPlannerMode;
use crate::transcode::StreamSelectionProvenance;

const DOCUMENT: [u8; 4] = *b"RPD1";
const HEVC: [u8; 4] = *b"RPH1";
const HEADER: usize = 113;
const REPORTER_MAX: usize = 4096;
const DOCUMENT_MAX: usize = MAX_SOURCE_DOCUMENT_BYTES + 4096;

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid original probe parser frame",
    )
}

fn selection(tag: u8, index: u32) -> io::Result<ProbeStreamSelection> {
    match tag {
        0 if index == 0 => Ok(ProbeStreamSelection::FirstPlayable),
        1 => Ok(ProbeStreamSelection::LegacyVideoOrdinal(index)),
        2 => Ok(ProbeStreamSelection::Absolute(index)),
        _ => Err(invalid()),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn collect(
    worker: RawProbePlanner,
    projection: ProbeProjection,
    selected: ProbeStreamSelection,
    source: DecodeSourceIdentity,
    catalog: Option<&DecodeCatalogMetadata>,
    reporter: &str,
    stdout: Vec<u8>,
    close: uuid::Uuid,
    deadline: Instant,
) -> Result<CollectedProbe, DecodeFactError> {
    let (magic, mode, reporter, catalog) = match projection {
        ProbeProjection::SourceDocument => {
            (DOCUMENT, RawPlannerMode::SourceDocument, reporter, catalog)
        }
        ProbeProjection::HevcConfiguration(absolute)
            if selected == ProbeStreamSelection::Absolute(absolute) =>
        {
            (HEVC, RawPlannerMode::HevcConfiguration, "", None)
        }
        _ => return Err(DecodeFactError::CacheInvariant),
    };
    if reporter.len() > REPORTER_MAX || stdout.len() > projection.output_limit() {
        return Err(DecodeFactError::OversizedOutput);
    }
    let (tag, index) = match selected {
        ProbeStreamSelection::FirstPlayable => (0, 0),
        ProbeStreamSelection::LegacyVideoOrdinal(index) => (1, index),
        ProbeStreamSelection::Absolute(index) => (2, index),
    };
    let mut authority = Sha256::new();
    authority.update(b"plurx-original-probe-parser-v1");
    authority.update(close.as_bytes());
    authority.update(source.as_str().as_bytes());
    authority.update(magic);
    authority.update([tag]);
    authority.update(index.to_le_bytes());
    let authority: [u8; 32] = authority.finalize().into();
    let catalog = catalog
        .map(DecodeCatalogMetadata::encode_worker_wire)
        .transpose()
        .map_err(|error| DecodeFactError::InvalidFacts(error.to_string()))?
        .unwrap_or_default();
    let source_bytes = source.as_str().as_bytes();
    let reply = worker
        .run(mode, deadline, move |output| {
            output.write_all(&magic)?;
            output.write_all(&authority)?;
            output.write_all(source_bytes)?;
            output.write_all(&[tag])?;
            output.write_all(&index.to_le_bytes())?;
            output.write_all(&(reporter.len() as u16).to_le_bytes())?;
            output.write_all(&(catalog.len() as u16).to_le_bytes())?;
            output.write_all(&(stdout.len() as u32).to_le_bytes())?;
            output.write_all(reporter.as_bytes())?;
            output.write_all(&catalog)?;
            output.write_all(&stdout)
        })
        .await
        .map_err(|error| match error.kind() {
            io::ErrorKind::TimedOut => DecodeFactError::Deadline,
            _ => DecodeFactError::Read(error.to_string()),
        })?;
    let result = read_reply(reply, &source, selected, &authority, mode);
    if result.is_ok() {
        tracing::debug!(
            ?mode,
            "adaptive planning closed the original document parser"
        );
    }
    result
}

fn read_reply(
    mut reply: Vec<u8>,
    source: &DecodeSourceIdentity,
    selected: ProbeStreamSelection,
    authority: &[u8; 32],
    mode: RawPlannerMode,
) -> Result<CollectedProbe, DecodeFactError> {
    let (echo, result) = reply
        .split_at_checked(32)
        .ok_or(DecodeFactError::CacheInvariant)?;
    if echo != authority {
        return Err(DecodeFactError::CacheInvariant);
    }
    let (&status, body) = result
        .split_first()
        .ok_or(DecodeFactError::CacheInvariant)?;
    if body.is_empty() {
        match status {
            1 => {
                return Err(DecodeFactError::InvalidJson(
                    "original FFprobe document could not be parsed".into(),
                ))
            }
            2 => {
                return Err(DecodeFactError::InvalidFacts(
                    "original FFprobe document did not supply usable decoder facts".into(),
                ))
            }
            3 => return Err(DecodeFactError::OversizedOutput),
            _ => {}
        }
    }
    if status != 0 {
        return Err(DecodeFactError::CacheInvariant);
    }
    let (facts, document, verified_hevc_configuration) = match mode {
        RawPlannerMode::SourceDocument => {
            let (len, body) = body
                .split_at_checked(2)
                .ok_or(DecodeFactError::CacheInvariant)?;
            let len =
                u16::from_le_bytes(len.try_into().expect("checked planner frame field length"))
                    as usize;
            let (facts, document) = body
                .split_at_checked(len)
                .ok_or(DecodeFactError::CacheInvariant)?;
            if len > DecodeFacts::WORKER_WIRE_MAX_BYTES || document.len() > DOCUMENT_MAX {
                return Err(DecodeFactError::OversizedOutput);
            }
            let (absolute, provenance) = match selected {
                ProbeStreamSelection::FirstPlayable => {
                    (None, StreamSelectionProvenance::FirstPlayableVideo)
                }
                ProbeStreamSelection::LegacyVideoOrdinal(_) => {
                    (None, StreamSelectionProvenance::ExplicitAbsoluteIndex)
                }
                ProbeStreamSelection::Absolute(absolute) => (
                    Some(absolute),
                    StreamSelectionProvenance::ExplicitAbsoluteIndex,
                ),
            };
            let facts =
                DecodeFacts::decode_worker_wire(facts, source, absolute, provenance, authority)
                    .map_err(|error| DecodeFactError::InvalidFacts(error.to_string()))?;
            let document_len = document.len();
            let offset = reply.len() - document_len;
            reply.copy_within(offset.., 0);
            reply.truncate(document_len);
            let document = String::from_utf8(reply).map_err(|_| DecodeFactError::CacheInvariant)?;
            (Ok(facts), Some(document), None)
        }
        RawPlannerMode::HevcConfiguration => {
            let ProbeStreamSelection::Absolute(absolute) = selected else {
                return Err(DecodeFactError::CacheInvariant);
            };
            let verdict = match body {
                [0] => None,
                [1] => Some(absolute),
                _ => return Err(DecodeFactError::CacheInvariant),
            };
            // The configuration projection cannot supply decoder facts.
            (Err(DecodeFactError::CacheInvariant), None, verdict)
        }
    };
    Ok(CollectedProbe {
        facts,
        document,
        verified_hevc_configuration,
        key: None,
        original_root: None,
    })
}

/// Synchronous daemon bootstrap entered only with a sealed, read-only input.
pub fn run_raw_planner_document_worker(
    mut input: impl Read,
    size: u64,
    mut output: impl Write,
) -> io::Result<()> {
    let mut header = [0; HEADER];
    input.read_exact(&mut header)?;
    let magic: [u8; 4] = header[..4]
        .try_into()
        .expect("checked planner frame field length");
    let authority: &[u8; 32] = header[4..36]
        .try_into()
        .expect("checked planner frame field length");
    let source = std::str::from_utf8(&header[36..100]).map_err(|_| invalid())?;
    let source = DecodeSourceIdentity::from_sha256(source).map_err(|_| invalid())?;
    let selected = selection(
        header[100],
        u32::from_le_bytes(
            header[101..105]
                .try_into()
                .expect("checked planner frame field length"),
        ),
    )?;
    let reporter_len = u16::from_le_bytes(
        header[105..107]
            .try_into()
            .expect("checked planner frame field length"),
    ) as usize;
    let catalog_len = u16::from_le_bytes(
        header[107..109]
            .try_into()
            .expect("checked planner frame field length"),
    ) as usize;
    let raw_len = u32::from_le_bytes(
        header[109..113]
            .try_into()
            .expect("checked planner frame field length"),
    ) as usize;
    if reporter_len > REPORTER_MAX || catalog_len > DecodeCatalogMetadata::WORKER_WIRE_MAX_BYTES {
        return Err(invalid());
    }
    let maximum = match (magic, selected) {
        (DOCUMENT, _) => MAX_SOURCE_DOCUMENT_BYTES,
        (HEVC, ProbeStreamSelection::Absolute(_)) if reporter_len == 0 && catalog_len == 0 => {
            MAX_PROBE_STDOUT_BYTES
        }
        _ => return Err(invalid()),
    };
    if raw_len > maximum || size != (HEADER + reporter_len + catalog_len + raw_len) as u64 {
        return Err(invalid());
    }
    let mut body = vec![0; reporter_len + catalog_len + raw_len];
    input.read_exact(&mut body)?;
    if input.read(&mut [0])? != 0 {
        return Err(invalid());
    }
    let (reporter, rest) = body.split_at(reporter_len);
    let (catalog, raw) = rest.split_at(catalog_len);
    let reporter = std::str::from_utf8(reporter).map_err(|_| invalid())?;
    let catalog = if catalog.is_empty() {
        None
    } else {
        Some(DecodeCatalogMetadata::decode_worker_wire(catalog).map_err(|_| invalid())?)
    };
    let Ok(mut document) = serde_json::from_slice(raw) else {
        return reply(&mut output, authority, 1, &[]);
    };
    if magic == HEVC {
        let ProbeStreamSelection::Absolute(absolute) = selected else {
            return Err(invalid());
        };
        let verdict = u8::from(DecodeFacts::hevc_configuration_is_progressive(
            &document, absolute,
        ));
        return reply(&mut output, authority, 0, &[&[verdict]]);
    }
    let Ok(facts) = parse_document_facts(&document, source, catalog.as_ref(), selected) else {
        return reply(&mut output, authority, 2, &[]);
    };
    let facts = facts.encode_worker_wire(authority).map_err(|_| invalid())?;
    crate::scan::probe::stamp_reporter(&mut document, reporter);
    let document = serde_json::to_vec(&document).map_err(|_| invalid())?;
    if document.len() > DOCUMENT_MAX {
        return reply(&mut output, authority, 3, &[]);
    }
    let len = (facts.len() as u16).to_le_bytes();
    reply(&mut output, authority, 0, &[&len, &facts, &document])
}

fn reply(
    output: &mut impl Write,
    authority: &[u8; 32],
    status: u8,
    parts: &[&[u8]],
) -> io::Result<()> {
    let len = 33 + parts.iter().map(|part| part.len()).sum::<usize>();
    output.write_all(b"RPR1")?;
    output.write_all(&(len as u32).to_le_bytes())?;
    output.write_all(authority)?;
    output.write_all(&[status])?;
    for part in parts {
        output.write_all(part)?;
    }
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(magic: [u8; 4], tag: u8, index: u32, reporter: &str, raw: &[u8]) -> Vec<u8> {
        let mut request = Vec::new();
        request.extend_from_slice(&magic);
        request.extend_from_slice(&[7; 32]);
        request.extend_from_slice("a".repeat(64).as_bytes());
        request.push(tag);
        request.extend_from_slice(&index.to_le_bytes());
        request.extend_from_slice(&(reporter.len() as u16).to_le_bytes());
        request.extend_from_slice(&0u16.to_le_bytes());
        request.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        request.extend_from_slice(reporter.as_bytes());
        request.extend_from_slice(raw);
        request
    }

    #[test]
    fn original_probe_parser_preserves_exact_document_and_selected_facts() {
        let raw = br#"{"streams":[{"index":1,"codec_type":"video","codec_name":"mjpeg",
            "disposition":{"attached_pic":1}},{"index":5,"codec_type":"video",
            "codec_name":"h264","width":1920,"height":1080,"avg_frame_rate":"24/1"}],
            "format":{"duration":"20.00"}}"#;
        let packet = request(DOCUMENT, 2, 5, "FFprobe qualification", raw);
        let mut output = Vec::new();
        run_raw_planner_document_worker(packet.as_slice(), packet.len() as u64, &mut output)
            .expect("valid planner regression fixture");
        assert_eq!(&output[..4], b"RPR1");
        assert_eq!(
            u32::from_le_bytes(
                output[4..8]
                    .try_into()
                    .expect("checked planner frame field length")
            ) as usize,
            output.len() - 8
        );
        let source = DecodeSourceIdentity::from_sha256("a".repeat(64))
            .expect("valid planner regression fixture");
        let actual = read_reply(
            output[8..].to_vec(),
            &source,
            ProbeStreamSelection::Absolute(5),
            &[7; 32],
            RawPlannerMode::SourceDocument,
        )
        .expect("valid planner regression fixture");
        let document = serde_json::from_slice(raw).expect("valid planner regression fixture");
        let selected = ProbeStreamSelection::Absolute(5);
        let expected = ProbeProjection::SourceDocument
            .finish_document(
                parse_document_facts(&document, source.clone(), None, selected),
                document,
                "FFprobe qualification",
            )
            .expect("valid planner regression fixture");
        assert_eq!(actual.document, expected.document);
        assert_eq!(
            actual
                .facts
                .expect("valid planner regression fixture")
                .facts_digest(),
            expected
                .facts
                .expect("valid planner regression fixture")
                .facts_digest()
        );
        assert!(read_reply(
            output[8..].to_vec(),
            &source,
            selected,
            &[8; 32],
            RawPlannerMode::SourceDocument
        )
        .is_err());
        assert!(read_reply(
            output[8..].to_vec(),
            &source,
            ProbeStreamSelection::Absolute(1),
            &[7; 32],
            RawPlannerMode::SourceDocument
        )
        .is_err());

        let mut extra = packet;
        extra.push(0);
        assert!(
            run_raw_planner_document_worker(extra.as_slice(), extra.len() as u64, io::sink())
                .is_err()
        );
    }
}
