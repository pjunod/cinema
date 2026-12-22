//! Folds a Dolby Vision metadata track into the picture it describes.
//!
//! A Profile 7 source can keep its enhancement layer and RPUs in a track of
//! their own. FFmpeg has no filter that joins two streams, so a converting copy
//! of such a source carries the RPUs as a second video track. The reader folds
//! them in as it parses: each picture gets the RPU that presents with it, and
//! the second track is gone from the init and from every fragment. What follows
//! the reader then sees the stream a single-track source gives.
//!
//! A picture without exactly one RPU at its own time is refused. Where a cut
//! stream shows several pictures at one time, each must also decode when its
//! RPU does. Nothing is paired by position.

use std::collections::BTreeMap;

use super::{
    be_u32, build_moof, children, dolby_vision_record, malformed, mp4_box, parse_moof, peek_box,
    track_id_in_trak, track_projection::project_init, visit_length_prefixed_hevc_nals, Fmp4Error,
    Fragment, Init, Plan, Track, TrackKind, VideoCodec,
};

const RPU: u8 = 62;
/// End of sequence and end of bitstream: nothing of the picture follows them.
const ENDINGS: [u8; 2] = [36, 37];

#[derive(Debug)]
pub(super) struct MetadataTrack {
    id: u32,
    picture: Track,
    /// The tracks left when the metadata track is gone.
    served: Vec<Track>,
}

fn refuse<T>(reason: &str) -> Result<T, Fmp4Error> {
    Err(Fmp4Error::Unsupported(reason.into()))
}

/// Whether this init's second video track only describes its first: its record
/// declares a Profile 7 enhancement layer and RPUs, and no base layer.
fn metadata_track(init: &Init) -> Result<Option<(&Track, &Track)>, Fmp4Error> {
    let mut videos = init
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Video);
    let (Some(picture), Some(metadata), None) = (videos.next(), videos.next(), videos.next())
    else {
        return Ok(None);
    };
    if metadata.codec != Some(VideoCodec::Hevc) || !metadata.dolby_vision_config {
        return Ok(None);
    }
    let record = dolby_vision_record(&project_init(init, metadata.id)?)?;
    Ok(record
        .is_some_and(|record| {
            record.profile == 7 && record.rpu_present && record.el_present && !record.bl_present
        })
        .then_some((picture, metadata)))
}

/// Takes the metadata track out of `init`, if it has one.
pub(super) fn detach(init: Init) -> Result<(Init, Option<MetadataTrack>), Fmp4Error> {
    let Some((picture, metadata)) = metadata_track(&init)? else {
        return Ok((init, None));
    };
    if picture.codec != Some(VideoCodec::Hevc)
        || picture.timescale != metadata.timescale
        || !(1..=4).contains(&picture.nal_length_size)
        || !(1..=4).contains(&metadata.nal_length_size)
    {
        return refuse("the Dolby Vision metadata track does not match its picture track");
    }
    let (id, picture) = (metadata.id, picture.clone());
    let bytes = &init.bytes;
    let mut out = Vec::with_capacity(bytes.len());
    for (header, start, end) in children(bytes)? {
        if header.kind() != b"moov" {
            out.extend_from_slice(&bytes[start - header.header_len..end]);
            continue;
        }
        let mut movie = Vec::new();
        for (header, child, child_end) in children(&bytes[start..end])? {
            let (child, child_end) = (start + child, start + child_end);
            let whole = &bytes[child - header.header_len..child_end];
            match header.kind() {
                b"trak" if track_id_in_trak(bytes, child..child_end)? == Some(id) => {}
                b"mvex" => {
                    let body = &bytes[child..child_end];
                    let mut kept = Vec::new();
                    for (entry, at, entry_end) in children(body)? {
                        let theirs = entry.kind() == b"trex"
                            && entry_end - at >= 8
                            && be_u32(body, at + 4) == id;
                        if !theirs {
                            kept.extend_from_slice(&body[at - entry.header_len..entry_end]);
                        }
                    }
                    movie.extend_from_slice(&mp4_box(b"mvex", &kept)?);
                }
                _ => movie.extend_from_slice(whole),
            }
        }
        out.extend_from_slice(&mp4_box(b"moov", &movie)?);
    }
    let mut tracks = init.tracks;
    tracks.retain(|track| track.id != id);
    let served = tracks.clone();
    Ok((
        Init { bytes: out, tracks },
        Some(MetadataTrack {
            id,
            picture,
            served,
        }),
    ))
}

/// The RPU unit of a metadata sample.
fn rpu(sample: &[u8], length_size: u8) -> Result<Vec<u8>, Fmp4Error> {
    let mut found: Vec<Vec<u8>> = Vec::new();
    visit_length_prefixed_hevc_nals(sample, length_size, |framed, kind| {
        if kind == Some(RPU) {
            found.push(framed[usize::from(length_size)..].to_vec());
        }
    })?;
    match <[Vec<u8>; 1]>::try_from(found) {
        Ok([rpu]) => Ok(rpu),
        Err(_) => refuse("a Dolby Vision metadata sample does not hold exactly one RPU"),
    }
}

/// `sample` with `rpu` as the last unit of its picture.
fn with_rpu(sample: &[u8], length_size: u8, rpu: &[u8]) -> Result<Vec<u8>, Fmp4Error> {
    let width = usize::from(length_size);
    let (mut at, mut insert, mut own) = (0usize, None, false);
    visit_length_prefixed_hevc_nals(sample, length_size, |framed, kind| {
        own |= kind == Some(RPU);
        if insert.is_none() && kind.is_some_and(|kind| ENDINGS.contains(&kind)) {
            insert = Some(at);
        }
        at += framed.len();
    })?;
    if own {
        return refuse("a picture already carries an RPU beside its metadata track");
    }
    let length = u32::try_from(rpu.len())
        .ok()
        .filter(|length| width == 4 || *length >> (8 * width) == 0)
        .ok_or_else(|| Fmp4Error::Unsupported("an RPU exceeds the NAL length field".into()))?;
    let insert = insert.unwrap_or(sample.len());
    let mut out = Vec::with_capacity(sample.len() + width + rpu.len());
    out.extend_from_slice(&sample[..insert]);
    out.extend_from_slice(&length.to_be_bytes()[4 - width..]);
    out.extend_from_slice(rpu);
    out.extend_from_slice(&sample[insert..]);
    Ok(out)
}

impl MetadataTrack {
    /// The fragment with each RPU moved into its picture.
    pub(super) fn fold(
        &self,
        fragment: Fragment,
        metadata_length_size: u8,
    ) -> Result<Fragment, Fmp4Error> {
        let mut rpus: Rpus = BTreeMap::new();
        for sample in timed_samples(&fragment, self.id)? {
            rpus.entry(sample.time).or_default().push((
                sample.decode,
                Some(rpu(sample.bytes, metadata_length_size)?),
            ));
        }
        if rpus.is_empty() && fragment.track(self.picture.id).is_none() {
            return Ok(fragment);
        }

        let mut plans = Vec::new();
        let mut payload: Vec<u8> = Vec::with_capacity(fragment.bytes.len());
        let mut starts = Vec::new();
        for track in fragment
            .tracks
            .iter()
            .filter(|track| track.track_id != self.id)
        {
            starts.push(payload.len());
            let mut samples: Vec<super::Sample> = track.samples().copied().collect();
            for (sample, timed) in samples
                .iter_mut()
                .zip(timed_samples(&fragment, track.track_id)?)
            {
                sample.size_at = None;
                if track.track_id != self.picture.id {
                    payload.extend_from_slice(timed.bytes);
                    continue;
                }
                let Some(rpu) = take(&mut rpus, &timed) else {
                    return refuse("a picture has no Dolby Vision metadata at its own time");
                };
                let joined = with_rpu(timed.bytes, self.picture.nal_length_size, &rpu)?;
                sample.size = u32::try_from(joined.len())
                    .map_err(|_| Fmp4Error::Unsupported("a joined picture is too large".into()))?;
                payload.extend_from_slice(&joined);
            }
            plans.push(Plan {
                track_id: track.track_id,
                base_decode_time: track.base_decode_time,
                samples,
                slices: Vec::new(),
            });
        }
        if rpus.values().flatten().any(|(_, left)| left.is_some()) {
            return refuse("Dolby Vision metadata presents where no picture does");
        }

        let mut slots = Vec::new();
        let mut bytes = build_moof(&plans, sequence(&fragment)?, &mut slots);
        let payload_start = bytes.len() + 8;
        for (slot, start) in slots.into_iter().zip(starts) {
            let offset = i32::try_from(payload_start + start)
                .map_err(|_| Fmp4Error::Unsupported("a joined fragment is too large".into()))?;
            bytes[slot..slot + 4].copy_from_slice(&offset.to_be_bytes());
        }
        let tracks = parse_moof(&bytes, 8, &self.served)?;
        bytes.extend_from_slice(&mp4_box(b"mdat", &payload)?);
        Ok(Fragment {
            mdat_payload: payload_start..bytes.len(),
            bytes,
            tracks,
        })
    }

    pub(super) fn id(&self) -> u32 {
        self.id
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Timed<'a> {
    /// Presentation time, in track ticks.
    time: i128,
    decode: i128,
    bytes: &'a [u8],
}

/// The RPUs presenting at each time, each with its decode time, until taken.
type Rpus = BTreeMap<i128, Vec<(i128, Option<Vec<u8>>)>>;

/// Takes a picture's RPU: the only one at its time, or of several the only
/// one that also decodes when it does.
fn take(rpus: &mut Rpus, picture: &Timed<'_>) -> Option<Vec<u8>> {
    let here = rpus.get_mut(&picture.time)?;
    let alone = here.len() == 1;
    let mut own = here
        .iter_mut()
        .filter(|(decode, _)| alone || *decode == picture.decode);
    let (_, rpu) = own.next()?;
    if own.next().is_some() {
        return None;
    }
    rpu.take()
}

/// One track's samples in decode order.
fn timed_samples(fragment: &Fragment, id: u32) -> Result<Vec<Timed<'_>>, Fmp4Error> {
    let Some(track) = fragment.track(id) else {
        return Ok(Vec::new());
    };
    let mut decode = i128::from(track.base_decode_time);
    fragment
        .samples_with_bytes(id)
        .into_iter()
        .map(|(sample, bytes)| {
            let timed = Timed {
                time: decode + i128::from(sample.cto),
                decode,
                bytes: bytes
                    .ok_or_else(|| Fmp4Error::Malformed("a sample lies outside its mdat".into()))?,
            };
            decode += i128::from(sample.duration);
            Ok(timed)
        })
        .collect()
}

fn sequence(fragment: &Fragment) -> Result<u32, Fmp4Error> {
    let Some(moof) = peek_box(&fragment.bytes, 0)? else {
        return malformed("fragment has no moof");
    };
    let body = &fragment.bytes[moof.header_len..moof.size];
    for (header, start, end) in children(body)? {
        if header.kind() == b"mfhd" && end - start >= 8 {
            return Ok(be_u32(body, start + 4));
        }
    }
    malformed("moof has no mfhd")
}

#[cfg(test)]
mod tests {
    use super::super::{
        locate_hvcc, remove_dolby_vision_record, set_dolby_vision_record, DolbyVisionRecord,
        FragmentReader, Unit,
    };
    use super::*;

    const EXTRA: u32 = 9;

    fn units(bytes: &[u8]) -> Result<(Init, Vec<Fragment>), Fmp4Error> {
        let mut reader = FragmentReader::new();
        reader.push(bytes);
        let (mut init, mut fragments) = (None, Vec::new());
        while let Some(unit) = reader.next_unit()? {
            match unit {
                Unit::Init(found) => init = Some(found),
                Unit::Fragment(fragment) => fragments.push(fragment),
                Unit::Trailer => {}
            }
        }
        Ok((init.expect("init"), fragments))
    }

    fn joined() -> (Init, Vec<Fragment>) {
        units(include_bytes!(
            "../../tests/fixtures/dv-runtime/authored-with-aac.mp4"
        ))
        .expect("fixture")
    }

    /// The sample without its RPU, and a sample of that RPU alone.
    fn apart(sample: &[u8], length_size: u8) -> (Vec<u8>, Vec<u8>) {
        let (mut base, mut metadata) = (Vec::new(), Vec::new());
        visit_length_prefixed_hevc_nals(sample, length_size, |framed, kind| {
            if kind == Some(RPU) {
                metadata.extend_from_slice(framed);
            } else {
                base.extend_from_slice(framed);
            }
        })
        .expect("units");
        (base, metadata)
    }

    fn whole<'a>(bytes: &'a [u8], kind: &[u8; 4]) -> &'a [u8] {
        let (header, start, end) = children(bytes)
            .expect("boxes")
            .into_iter()
            .find(|(header, ..)| header.kind() == kind)
            .expect("box");
        &bytes[start - header.header_len..end]
    }

    /// The fixture as a two-track copy: base pictures in the fixture's video
    /// track, their RPUs in a last track whose record declares `record`.
    fn split(record: &DolbyVisionRecord, edit: impl Fn(&mut Vec<Plan>)) -> Vec<u8> {
        let (init, fragments) = joined();
        let video = init.video().expect("video").clone();
        let mut extra = project_init(&init, video.id).expect("video alone");
        set_dolby_vision_record(&mut extra, record).expect("record");
        let movie = &whole(&extra.bytes, b"moov")[8..];
        let mut trak = whole(movie, b"trak").to_vec();
        let mut trex = whole(&whole(movie, b"mvex")[8..], b"trex").to_vec();
        let id = if trak[16] == 1 { 36 } else { 28 };
        trak[id..id + 4].copy_from_slice(&EXTRA.to_be_bytes());
        trex[12..16].copy_from_slice(&EXTRA.to_be_bytes());

        let mut base = init;
        remove_dolby_vision_record(&mut base).expect("plain base");
        let mut movie = Vec::new();
        let body = &whole(&base.bytes, b"moov")[8..];
        for (header, start, end) in children(body).expect("moov") {
            if header.kind() == b"mvex" {
                movie.extend_from_slice(&trak);
                movie.extend_from_slice(
                    &mp4_box(b"mvex", &[&body[start..end], &trex].concat()).expect("mvex"),
                );
            } else {
                movie.extend_from_slice(&body[start - header.header_len..end]);
            }
        }
        let mut out = whole(&base.bytes, b"ftyp").to_vec();
        out.extend_from_slice(&mp4_box(b"moov", &movie).expect("moov"));

        for (number, fragment) in fragments.iter().enumerate() {
            let (mut plans, mut runs, mut metadata) = (Vec::new(), Vec::new(), Vec::new());
            let mut metadata_samples = Vec::new();
            for track in &fragment.tracks {
                let mut samples = Vec::new();
                let mut run = Vec::new();
                for (sample, bytes) in fragment.samples_with_bytes(track.track_id) {
                    let mut sample = *sample;
                    let mut bytes = bytes.expect("sample").to_vec();
                    if track.track_id == video.id {
                        let (picture, rpu) = apart(&bytes, video.nal_length_size);
                        let mut extra = sample;
                        extra.size = rpu.len() as u32;
                        metadata_samples.push(extra);
                        metadata.extend_from_slice(&rpu);
                        bytes = picture;
                    }
                    sample.size = bytes.len() as u32;
                    samples.push(sample);
                    run.extend_from_slice(&bytes);
                }
                plans.push(Plan {
                    track_id: track.track_id,
                    base_decode_time: track.base_decode_time,
                    samples,
                    slices: Vec::new(),
                });
                runs.push(run);
            }
            plans.push(Plan {
                track_id: EXTRA,
                base_decode_time: fragment.track(video.id).expect("video").base_decode_time,
                samples: metadata_samples,
                slices: Vec::new(),
            });
            runs.push(metadata);
            edit(&mut plans);
            let mut slots = Vec::new();
            let mut moof = build_moof(&plans, number as u32 + 1, &mut slots);
            let mut at = moof.len() + 8;
            for (slot, run) in slots.into_iter().zip(&runs) {
                moof[slot..slot + 4].copy_from_slice(&(at as i32).to_be_bytes());
                at += run.len();
            }
            out.extend_from_slice(&moof);
            out.extend_from_slice(&mp4_box(b"mdat", &runs.concat()).expect("mdat"));
        }
        out
    }

    fn record(bl_present: bool) -> DolbyVisionRecord {
        DolbyVisionRecord::new(7, 6, true, true, bl_present, 6).expect("record")
    }

    #[test]
    fn a_metadata_track_is_folded_back_into_its_picture() {
        let (original_init, original) = joined();
        let (init, fragments) = units(&split(&record(false), |_| {})).expect("folded");
        // One picture track and the sound; no trace of the third track.
        assert_eq!(init.tracks.len(), original_init.tracks.len());
        assert!(init.track(EXTRA).is_none());
        let mut plain = original_init.clone();
        remove_dolby_vision_record(&mut plain).expect("plain");
        assert_eq!(init.tracks, plain.tracks);
        assert!(locate_hvcc(&init.bytes).expect("entry").is_some());
        let mut reparsed = FragmentReader::new();
        reparsed.push(&init.bytes);
        assert_eq!(
            reparsed.next_unit().expect("init"),
            Some(Unit::Init(init.clone()))
        );

        assert_eq!(fragments.len(), original.len());
        for (folded, original) in fragments.iter().zip(&original) {
            assert!(folded.track(EXTRA).is_none());
            for track in &original.tracks {
                let expected = timed_samples(original, track.track_id).expect("samples");
                assert!(!expected.is_empty());
                assert_eq!(
                    timed_samples(folded, track.track_id).expect("samples"),
                    expected
                );
            }
        }
    }

    #[test]
    fn a_second_picture_track_is_left_alone() {
        // This record claims its own base layer: another picture, not metadata.
        let (init, _) = units(&split(&record(true), |_| {})).expect("two tracks");
        assert!(init.track(EXTRA).is_some());
    }

    #[test]
    fn metadata_that_does_not_meet_its_picture_is_refused() {
        let late = split(&record(false), |plans| {
            plans.last_mut().expect("metadata").base_decode_time += 1;
        });
        let error = units(&late).expect_err("late metadata");
        assert!(
            error.to_string().contains("no Dolby Vision metadata"),
            "{error}"
        );
        let short = split(&record(false), |plans| {
            plans.last_mut().expect("metadata").samples.pop();
        });
        let error = units(&short).expect_err("missing metadata");
        assert!(
            error.to_string().contains("no Dolby Vision metadata"),
            "{error}"
        );
    }

    #[test]
    fn an_rpu_goes_before_the_end_of_its_sequence() {
        let unit = |kind: u8| vec![0, 0, 0, 3, kind << 1, 1, 0xaa];
        let sample = [unit(1), unit(36)].concat();
        let rpu = &unit(62)[4..];
        assert_eq!(
            with_rpu(&sample, 4, rpu).expect("joined"),
            [unit(1), unit(62), unit(36)].concat()
        );
        assert!(with_rpu(&[unit(1), unit(62)].concat(), 4, rpu).is_err());
    }
}
