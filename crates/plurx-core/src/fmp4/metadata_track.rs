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
//!
//! **After a seek the metadata starts early.** FFmpeg's MP4 demuxer moves every
//! other stream to the keyframe before the one the picture starts at. That
//! lead-in has no picture. It also puts the first picture into a fragment
//! before its own RPU, and, on a rebased timeline, makes the muxer stretch the
//! first sample of every other track over it. A timeline that keeps each
//! track's real start is moved up by the lead-in instead.
//! [`MetadataTrack::accept`] holds the first fragments until the picture's RPU
//! arrives, drops the lead-in, and gives the tracks the times the same copy has
//! without a metadata track.
//!
//! **A fragment may end between a picture and its RPU.** `frag_keyframe` also
//! cuts at a keyframe of the metadata track, which need not be one of the
//! picture's. Such a fragment waits for the next and joins it.

use std::{collections::BTreeMap, ops::Range};

use super::{
    be_u32, build_moof, children, malformed, mp4_box, parse_moof, peek_box, track_id_in_trak,
    visit_length_prefixed_hevc_nals, DolbyVisionRecord, Fmp4Error, Fragment, Init, Plan, Track,
    TrackKind, VideoCodec,
};

const RPU: u8 = 62;
/// End of sequence and end of bitstream: nothing of the picture follows them.
const ENDINGS: [u8; 2] = [36, 37];
/// The fragments that may wait for an RPU. One keyframe group of lead-in needs
/// two.
const MAX_HELD: usize = 32;
/// What FFmpeg's MP4 muxer writes before each unit when it frames them itself.
const MUXED_LENGTH_SIZE: u8 = 4;

#[derive(Debug)]
pub(super) struct MetadataTrack {
    metadata: Track,
    picture: Track,
    /// The tracks left when the metadata track is gone.
    served: Vec<Track>,
    /// Fragments with a picture whose RPU has not arrived.
    held: Vec<Fragment>,
    /// The first picture's RPU was found.
    aligned: bool,
    /// What the lead-in added to every track's times, in seconds.
    lead: Option<Seconds>,
    /// The muxer wrote every track's first sample from zero.
    rebased: bool,
    /// Tracks already served, for a lead that a late track's first sample hides.
    begun: Vec<u32>,
}

/// `ticks / timescale`.
#[derive(Debug, Clone, Copy)]
struct Seconds {
    ticks: i128,
    timescale: i128,
}

impl Seconds {
    fn in_ticks(self, timescale: u32) -> i128 {
        (self.ticks * i128::from(timescale) + self.timescale / 2).div_euclid(self.timescale)
    }

    fn earlier(self, other: Self) -> Self {
        if other.ticks * self.timescale < self.ticks * other.timescale {
            other
        } else {
            self
        }
    }
}

/// One sample with its place on the track's timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Timed {
    sample: super::Sample,
    decode: i128,
    bytes: Vec<u8>,
}

impl Timed {
    fn time(&self) -> i128 {
        self.decode + i128::from(self.sample.cto)
    }

    fn end(&self) -> i128 {
        self.decode + i128::from(self.sample.duration)
    }
}

/// One track's samples in decode order.
type Line = (u32, Vec<Timed>);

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
    let record = track_record(&init.bytes, metadata.id)?;
    Ok(record
        .is_some_and(|record| {
            record.profile == 7 && record.rpu_present && record.el_present && !record.bl_present
        })
        .then_some((picture, metadata)))
}

/// The Dolby Vision record of track `id`. Read here and not with
/// [`super::dolby_vision_record`], which refuses an entry whose `hvcC` is
/// empty.
fn track_record(bytes: &[u8], id: u32) -> Result<Option<DolbyVisionRecord>, Fmp4Error> {
    let within = |body: &Range<usize>, kind: &[u8; 4]| -> Result<_, Fmp4Error> {
        let found = children(&bytes[body.clone()])?.into_iter();
        let mut found = found.filter(|(header, ..)| header.kind() == kind);
        Ok(found
            .next()
            .map(|(_, start, end)| body.start + start..body.start + end))
    };
    let Some(movie) = within(&(0..bytes.len()), b"moov")? else {
        return Ok(None);
    };
    for (header, start, end) in children(&bytes[movie.clone()])? {
        let mut at = movie.start + start..movie.start + end;
        if header.kind() != b"trak" || track_id_in_trak(bytes, at.clone())? != Some(id) {
            continue;
        }
        for kind in [b"mdia", b"minf", b"stbl", b"stsd"] {
            let Some(inner) = within(&at, kind)? else {
                return Ok(None);
            };
            at = inner;
        }
        // stsd: version/flags(4) entry_count(4); a visual entry: 78 bytes.
        if at.len() < 8 {
            return Ok(None);
        }
        let entries = at.start + 8..at.end;
        let [(_, start, end)] = children(&bytes[entries.clone()])?[..] else {
            return Ok(None);
        };
        if end - start < 78 {
            return Ok(None);
        }
        let entry = entries.start + start + 78..entries.start + end;
        for kind in [b"dvcC", b"dvvC"] {
            if let Some(record) = within(&entry, kind)? {
                return DolbyVisionRecord::parse(&bytes[record]).map(Some);
            }
        }
    }
    Ok(None)
}

/// Takes the metadata track out of `init`, if it has one.
pub(super) fn detach(init: Init) -> Result<(Init, Option<MetadataTrack>), Fmp4Error> {
    let Some((picture, metadata)) = metadata_track(&init)? else {
        if init.tracks.iter().any(|track| track.empty_hvcc) {
            return malformed("hvcC too short");
        }
        return Ok((init, None));
    };
    let (mut metadata, picture) = (metadata.clone(), picture.clone());
    if metadata.empty_hvcc {
        metadata.nal_length_size = MUXED_LENGTH_SIZE;
    }
    if picture.codec != Some(VideoCodec::Hevc)
        || picture.timescale != metadata.timescale
        || !(1..=4).contains(&picture.nal_length_size)
        || !(1..=4).contains(&metadata.nal_length_size)
    {
        return refuse("the Dolby Vision metadata track does not match its picture track");
    }
    let id = metadata.id;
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
    for track in tracks.iter_mut().filter(|track| track.id == picture.id) {
        track.joined_rpus = true;
    }
    let served = tracks.clone();
    Ok((
        Init { bytes: out, tracks },
        Some(MetadataTrack {
            metadata,
            picture,
            served,
            held: Vec::new(),
            aligned: false,
            lead: None,
            rebased: false,
            begun: Vec::new(),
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
    /// The next fragment with each RPU moved into its picture, or `None` while
    /// a picture still waits for its RPU.
    pub(super) fn accept(&mut self, fragment: Fragment) -> Result<Option<Fragment>, Fmp4Error> {
        self.held.push(fragment);
        if self.held.len() > MAX_HELD {
            return refuse("Dolby Vision metadata never reaches its picture");
        }
        let last = |id: u32| {
            let tracks = self.held.iter().rev().filter_map(|held| held.track(id));
            tracks.filter_map(last_decode).next()
        };
        // The two tracks share a timescale, and FFmpeg writes them in decode
        // order.
        if last(self.metadata.id) < last(self.picture.id) {
            return Ok(None);
        }
        let mut lines = lines(&self.held)?;
        if !self.aligned {
            if !self.align(&mut lines)? {
                return Ok(None);
            }
            self.aligned = true;
        }
        let first = sequence(&self.held[0])?;
        self.held.clear();
        self.join(lines, first).map(Some)
    }

    /// Bytes of the fragments waiting for an RPU.
    pub(super) fn held(&self) -> usize {
        self.held.iter().map(Fragment::len).sum()
    }

    /// A stream that ends while a picture still waits was never paired.
    pub(super) fn finish(&self) -> Result<(), Fmp4Error> {
        if self.held.is_empty() {
            return Ok(());
        }
        refuse("the copy ended before a picture's Dolby Vision metadata")
    }

    /// Finds the first picture's RPU and undoes the lead-in before it.
    /// `false` asks for another fragment.
    ///
    /// The first picture's own times may be stretched, so it is found from its
    /// end, which never is: its RPU is the last to decode before that.
    fn align(&mut self, lines: &mut [Line]) -> Result<bool, Fmp4Error> {
        let line = |id: u32| lines.iter().find(|(track, _)| *track == id);
        let (Some((_, pictures)), Some((_, metadata))) =
            (line(self.picture.id), line(self.metadata.id))
        else {
            return Ok(false);
        };
        let (Some(picture), Some(last)) = (pictures.first(), metadata.last()) else {
            return Ok(false);
        };
        let end = pictures.get(1).map_or(picture.end(), |next| next.decode);
        let own = match metadata.iter().position(|sample| sample.decode == end) {
            Some(0) => return refuse("Dolby Vision metadata starts after its first picture"),
            Some(next) => next - 1,
            None if last.end() == end => metadata.len() - 1,
            None if last.end() < end => return Ok(false),
            None => return refuse("a picture has no Dolby Vision metadata at its own time"),
        };
        if metadata[own].sample.cto != picture.sample.cto {
            return refuse("the first picture and its Dolby Vision metadata present apart");
        }
        let (start, stretched) = (metadata[own].decode, picture.decode);
        let opening = metadata[0].decode;
        for (id, samples) in lines.iter_mut() {
            if *id == self.metadata.id {
                samples.drain(..own);
            } else if *id == self.picture.id {
                samples[0].decode = start;
            }
        }
        self.rebased = start != stretched;
        // The tracks kept their real starts. Only a lead-in that opens the
        // output can have moved them.
        if !self.rebased && !(own > 0 && opening == 0) {
            return Ok(true);
        }
        // A rebased muxer wrote every track from zero: put each first sample
        // back where it belongs. Either way the earliest served sample is where
        // this copy really starts.
        if self.rebased && (stretched != 0 || start < 0) {
            return refuse("the first picture's time does not follow its metadata's");
        }
        let mut lead: Option<Seconds> = None;
        for (id, samples) in lines.iter_mut() {
            let track = self.track(*id)?;
            if self.rebased && *id != self.metadata.id && *id != self.picture.id {
                // Audio packets of one stream last as long as each other.
                if let [first, next, ..] = samples.as_mut_slice() {
                    first.decode = next.decode - i128::from(next.sample.duration);
                }
            }
            if let (true, Some(first)) = (*id != self.metadata.id, samples.first()) {
                let at = Seconds {
                    ticks: first.decode.max(0),
                    timescale: i128::from(track.timescale.max(1)),
                };
                lead = Some(lead.map_or(at, |lead| lead.earlier(at)));
            }
        }
        self.lead = lead;
        Ok(true)
    }

    fn track(&self, id: u32) -> Result<&Track, Fmp4Error> {
        std::iter::once(&self.metadata)
            .chain(&self.served)
            .find(|track| track.id == id)
            .ok_or_else(|| Fmp4Error::Malformed("a fragment names an unknown track".into()))
    }

    fn join(&mut self, lines: Vec<Line>, sequence: u32) -> Result<Fragment, Fmp4Error> {
        let mut rpus: Rpus = BTreeMap::new();
        let mut kept = Vec::new();
        for (id, samples) in lines {
            if id != self.metadata.id {
                kept.push((id, samples));
                continue;
            }
            for sample in samples {
                let rpu = rpu(&sample.bytes, self.metadata.nal_length_size)?;
                rpus.entry(sample.time())
                    .or_default()
                    .push((sample.decode, Some(rpu)));
            }
        }
        for (id, samples) in &mut kept {
            if *id != self.picture.id {
                continue;
            }
            for picture in samples {
                let Some(rpu) = take(&mut rpus, picture) else {
                    return refuse("a picture has no Dolby Vision metadata at its own time");
                };
                picture.bytes = with_rpu(&picture.bytes, self.picture.nal_length_size, &rpu)?;
            }
        }
        if rpus.values().flatten().any(|(_, left)| left.is_some()) {
            return refuse("Dolby Vision metadata presents where no picture does");
        }
        self.write(kept, sequence)
    }

    /// Serializes the tracks, with the lead-in taken off their times.
    fn write(&mut self, lines: Vec<Line>, sequence: u32) -> Result<Fragment, Fmp4Error> {
        let too_large = || Fmp4Error::Unsupported("a joined fragment is too large".into());
        let (mut plans, mut starts) = (Vec::new(), Vec::new());
        let mut payload: Vec<u8> = Vec::new();
        for (id, mut timed) in lines {
            let lead = match self.lead {
                Some(lead) => lead.in_ticks(self.track(id)?.timescale),
                None => 0,
            };
            let first = !self.begun.contains(&id);
            if first {
                self.begun.push(id);
            }
            for (at, sample) in timed.iter_mut().enumerate() {
                sample.decode -= lead;
                // A rebased muxer writes a track's first sample from zero and
                // stretches it to the next; so does this.
                if first && at == 0 && self.rebased {
                    sample.sample.duration =
                        u32::try_from(sample.end()).map_err(|_| too_large())?;
                    sample.decode = 0;
                }
            }
            starts.push(payload.len());
            let base_decode_time = match timed.first() {
                Some(first) => u64::try_from(first.decode)
                    .map_err(|_| Fmp4Error::Unsupported("a sample decodes before zero".into()))?,
                None => 0,
            };
            let mut samples = Vec::with_capacity(timed.len());
            for at in 0..timed.len() {
                let mut sample = timed[at].sample;
                if let Some(next) = timed.get(at + 1) {
                    sample.duration =
                        u32::try_from(next.decode - timed[at].decode).map_err(|_| {
                            Fmp4Error::Unsupported("samples do not decode in order".into())
                        })?;
                }
                sample.size_at = None;
                sample.size = u32::try_from(timed[at].bytes.len()).map_err(|_| too_large())?;
                payload.extend_from_slice(&timed[at].bytes);
                samples.push(sample);
            }
            plans.push(Plan {
                second_run_at: None,
                track_id: id,
                base_decode_time,
                samples,
                slices: Vec::new(),
            });
        }
        let mut slots = Vec::new();
        let mut bytes = build_moof(&plans, sequence, &mut slots);
        let payload_start = bytes.len() + 8;
        for (slot, start) in slots.into_iter().zip(starts) {
            let offset = i32::try_from(payload_start + start).map_err(|_| too_large())?;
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
}

/// The RPUs presenting at each time, each with its decode time, until taken.
type Rpus = BTreeMap<i128, Vec<(i128, Option<Vec<u8>>)>>;

/// Takes a picture's RPU: the only one at its time, or of several the only
/// one that also decodes when it does.
fn take(rpus: &mut Rpus, picture: &Timed) -> Option<Vec<u8>> {
    let here = rpus.get_mut(&picture.time())?;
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

/// When a track's last sample in a fragment decodes.
fn last_decode(track: &super::TrackFragment) -> Option<u64> {
    let last = track.samples().last()?;
    let end = track.samples().fold(track.base_decode_time, |at, sample| {
        at.saturating_add(u64::from(sample.duration))
    });
    Some(end - u64::from(last.duration))
}

/// Every track's samples across consecutive fragments.
fn lines(fragments: &[Fragment]) -> Result<Vec<Line>, Fmp4Error> {
    let mut lines: Vec<Line> = Vec::new();
    for fragment in fragments {
        for track in &fragment.tracks {
            let mut decode = i128::from(track.base_decode_time);
            let mut samples = Vec::with_capacity(track.sample_count());
            for (sample, bytes) in fragment.samples_with_bytes(track.track_id) {
                let bytes = bytes
                    .ok_or_else(|| Fmp4Error::Malformed("a sample lies outside its mdat".into()))?;
                samples.push(Timed {
                    sample: *sample,
                    decode,
                    bytes: bytes.to_vec(),
                });
                decode += i128::from(sample.duration);
            }
            match lines.iter_mut().find(|(id, _)| *id == track.track_id) {
                Some((_, line)) => line.append(&mut samples),
                None => lines.push((track.track_id, samples)),
            }
        }
    }
    Ok(lines)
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
        locate_hvcc, remove_dolby_vision_record, set_dolby_vision_record,
        track_projection::project_init, FragmentReader, Unit,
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

    /// One fragment's tracks: id, first decode time, samples with their bytes.
    type Parts = Vec<(u32, u64, Vec<(super::super::Sample, Vec<u8>)>)>;

    /// The fixture as a two-track copy: base pictures in the fixture's video
    /// track, their RPUs in a last track whose record declares `record`.
    fn split(record: &DolbyVisionRecord, edit: impl Fn(&mut Vec<Parts>)) -> Vec<u8> {
        split_of(joined(), record, edit)
    }

    fn split_of(
        (init, fragments): (Init, Vec<Fragment>),
        record: &DolbyVisionRecord,
        edit: impl Fn(&mut Vec<Parts>),
    ) -> Vec<u8> {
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

        let mut all: Vec<Parts> = Vec::new();
        for fragment in &fragments {
            let (mut parts, mut metadata) = (Parts::new(), Vec::new());
            for track in &fragment.tracks {
                let mut samples = Vec::new();
                for (sample, bytes) in fragment.samples_with_bytes(track.track_id) {
                    let mut bytes = bytes.expect("sample").to_vec();
                    if track.track_id == video.id {
                        let (picture, rpu) = apart(&bytes, video.nal_length_size);
                        metadata.push((*sample, rpu));
                        bytes = picture;
                    }
                    samples.push((*sample, bytes));
                }
                parts.push((track.track_id, track.base_decode_time, samples));
            }
            let start = fragment.track(video.id).expect("video").base_decode_time;
            parts.push((EXTRA, start, metadata));
            all.push(parts);
        }
        edit(&mut all);
        for (number, parts) in all.into_iter().enumerate() {
            let (mut plans, mut runs) = (Vec::new(), Vec::new());
            for (track_id, base_decode_time, samples) in parts {
                let (mut kept, mut run) = (Vec::new(), Vec::new());
                for (mut sample, bytes) in samples {
                    sample.size = bytes.len() as u32;
                    kept.push(sample);
                    run.extend_from_slice(&bytes);
                }
                plans.push(Plan {
                    second_run_at: None,
                    track_id,
                    base_decode_time,
                    samples: kept,
                    slices: Vec::new(),
                });
                runs.push(run);
            }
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

    /// What FFmpeg writes after seeking a two-track MP4: `count` metadata
    /// samples before the first picture, every time moved up behind them, and
    /// each other track's first sample alone in the first fragment, starting
    /// at zero and lasting until its second.
    fn lead_in(all: &mut Vec<Parts>, count: u32, timescales: &[(u32, u32)]) {
        let of = |id: u32| {
            timescales
                .iter()
                .find(|(track, _)| *track == id)
                .expect("track")
                .1
        };
        let metadata = all[0]
            .iter()
            .find(|(id, ..)| *id == EXTRA)
            .expect("metadata");
        let filler = metadata.2[0].clone();
        let lead = u64::from(count * filler.0.duration);
        for (id, base, _) in all.iter_mut().flatten() {
            *base += lead * u64::from(of(*id)) / u64::from(of(EXTRA));
        }
        let mut first = Parts::new();
        for (id, base, samples) in &mut all[0] {
            if *id == EXTRA {
                first.push((EXTRA, 0, vec![filler.clone(); count as usize]));
                continue;
            }
            let mut opening = samples.remove(0);
            *base += u64::from(opening.0.duration);
            opening.0.duration = *base as u32;
            first.push((*id, 0, vec![opening]));
        }
        all.insert(0, first);
    }

    fn scales_of(timescales: &[(u32, u32)], id: u32) -> u32 {
        let found = timescales.iter().find(|(track, _)| *track == id);
        found.expect("track").1
    }

    fn timescales(init: &Init) -> Vec<(u32, u32)> {
        let mut all: Vec<_> = init.tracks.iter().map(|t| (t.id, t.timescale)).collect();
        all.push((EXTRA, init.video().expect("video").timescale));
        all
    }

    #[test]
    fn a_seeked_copy_starts_where_its_picture_does() {
        let (init, original) = joined();
        for count in [1, 24] {
            let seeked = split(&record(false), |all| {
                lead_in(all, count, &timescales(&init))
            });
            let (_, fragments) = units(&seeked).expect("folded");
            assert_eq!(fragments.len(), original.len());
            for (folded, original) in fragments.iter().zip(&original) {
                for track in &original.tracks {
                    assert_eq!(
                        pictures(folded, track.track_id),
                        pictures(original, track.track_id),
                        "{count} pictures of lead-in"
                    );
                }
            }
        }
    }

    /// A rolling copy keeps each track's real start, so its lead-in moves every
    /// track up and stretches none. The picture here starts after the sound, as
    /// it does behind audio kept from before its keyframe.
    #[test]
    fn a_seeked_copy_that_keeps_track_starts_sheds_its_lead_in() {
        const LATE: u64 = 1_000;
        let (init, original) = joined();
        let video = init.video().expect("video").id;
        let scales = timescales(&init);
        let scale = |id: u32| {
            let (_, scale) = scales
                .iter()
                .find(|(track, _)| *track == id)
                .expect("track");
            u64::from(*scale)
        };
        for count in [0, 1, 24] {
            let seeked = split(&record(false), |all| {
                let (_, _, samples) = all[0].iter().find(|(id, ..)| *id == EXTRA).expect("extra");
                let filler = samples[0].clone();
                let lead = u64::from(count * filler.0.duration) + if count > 0 { LATE } else { 0 };
                for (id, base, _) in all.iter_mut().flatten() {
                    // The filler ends where the picture's own metadata starts.
                    *base += lead * scale(*id) / scale(EXTRA);
                    if *id == video || *id == EXTRA {
                        *base += LATE;
                    }
                }
                if count > 0 {
                    let mut run = vec![filler; count as usize];
                    let own = all[0]
                        .iter()
                        .find(|(id, ..)| *id == EXTRA)
                        .expect("extra")
                        .1;
                    let last = run.len() - 1;
                    run[last].0.duration += (own - u64::from(count * run[0].0.duration)) as u32;
                    all.insert(0, vec![(EXTRA, 0, run)]);
                }
            });
            let (_, fragments) = units(&seeked).expect("folded");
            assert_eq!(fragments.len(), original.len());
            for (folded, original) in fragments.iter().zip(&original) {
                for track in &original.tracks {
                    let mut expected = pictures(original, track.track_id);
                    if track.track_id == video {
                        for picture in &mut expected {
                            picture.0 += i128::from(LATE);
                        }
                    }
                    assert_eq!(
                        pictures(folded, track.track_id),
                        expected,
                        "{count} pictures of lead-in, track {}",
                        track.track_id
                    );
                }
            }
        }
    }

    /// A landing GOP shorter than the sound's lag is written together with the
    /// next one. The fold keeps them in one fragment, and the cut that restores
    /// one fragment per GOP leaves every picture with its own RPU.
    #[test]
    fn a_merged_landing_is_folded_and_still_separates_into_its_gops() {
        let (init, original) = joined();
        let video = init.video().expect("video").id;
        let scales = timescales(&init);
        let first = pictures(&original[0], video);
        let gop: u64 = first.iter().map(|picture| u64::from(picture.1)).sum();
        for (count, rebased) in [(0, false), (24, false), (24, true)] {
            let seeked = split(&record(false), |all| {
                all.truncate(1);
                let of = |id: u32| scales_of(&scales, id);
                for (id, base, samples) in &mut all[0] {
                    if *id == video || *id == EXTRA {
                        // The same GOP again: its first sample is a keyframe.
                        samples.extend_from_within(..);
                    } else {
                        // The sound arrives only during the second GOP.
                        *base += gop * u64::from(of(*id)) / u64::from(of(EXTRA));
                    }
                }
                if count > 0 && rebased {
                    lead_in(all, count, &scales);
                } else if count > 0 {
                    let metadata = all[0].iter().find(|(id, ..)| *id == EXTRA);
                    let filler = metadata.expect("metadata").2[0].clone();
                    let lead = u64::from(count * filler.0.duration);
                    for (id, base, _) in &mut all[0] {
                        *base += lead * u64::from(of(*id)) / u64::from(of(EXTRA));
                    }
                    all.insert(0, vec![(EXTRA, 0, vec![filler; count as usize])]);
                }
            });
            let case = format!("{count} pictures of lead-in, rebased {rebased}");
            let (init, mut fragments) = units(&seeked).expect("folded");
            assert_eq!(fragments.len(), 1, "{case}");
            let folded = fragments.remove(0);
            let pieces =
                super::super::split_merged_gops(folded, &init.tracks, video).expect("separated");
            assert_eq!(pieces.len(), 2, "{case}");
            for (piece, start) in pieces.iter().zip([0, i128::from(gop)]) {
                let mut expected = first.clone();
                for picture in &mut expected {
                    picture.0 += start;
                }
                assert_eq!(pictures(piece, video), expected, "{case}");
            }
            for track in original[0].tracks.iter().filter(|t| t.track_id != video) {
                assert!(pieces[0].track(track.track_id).is_none(), "{case}");
                let sound = |fragment: &Fragment| -> Vec<_> {
                    let samples = pictures(fragment, track.track_id).into_iter();
                    samples.map(|sample| (sample.0, sample.4)).collect()
                };
                let shift = i128::from(gop) * i128::from(scales_of(&scales, track.track_id))
                    / i128::from(scales_of(&scales, EXTRA));
                let (served, expected) = (sound(&pieces[1]), sound(&original[0]));
                assert_eq!(served.len(), expected.len(), "{case}");
                for (at, (served, expected)) in served.iter().zip(&expected).enumerate() {
                    assert_eq!(served.1, expected.1, "{case}");
                    // A rebased muxer starts the first sound sample at zero.
                    let start = if rebased && at == 0 {
                        0
                    } else {
                        expected.0 + shift
                    };
                    assert_eq!(served.0, start, "{case}, sound sample {at}");
                }
            }
        }
    }

    #[test]
    fn a_copy_that_never_reaches_its_first_picture_is_refused() {
        let (init, _) = joined();
        let cut = split(&record(false), |all| {
            lead_in(all, 24, &timescales(&init));
            all.truncate(1);
        });
        let mut reader = FragmentReader::new();
        reader.push(&cut);
        reader.push(&mp4_box(b"mfra", &[]).expect("trailer"));
        assert!(matches!(reader.next_unit(), Ok(Some(Unit::Init(_)))));
        let error = reader.next_unit().expect_err("nothing paired");
        assert!(error.to_string().contains("ended before"), "{error}");
    }

    fn marked(init: &Init, joined: bool) -> Vec<Track> {
        let mut tracks = init.tracks.clone();
        for track in tracks.iter_mut().filter(|t| t.kind == TrackKind::Video) {
            track.joined_rpus = joined;
        }
        tracks
    }

    /// Every sample's times, sync flag and bytes.
    fn pictures(fragment: &Fragment, id: u32) -> Vec<(i128, u32, i64, u32, Vec<u8>)> {
        let lines = lines(std::slice::from_ref(fragment)).expect("samples");
        let (_, line) = lines
            .into_iter()
            .find(|(track, _)| *track == id)
            .expect("track");
        assert!(!line.is_empty());
        line.into_iter()
            .map(|timed| {
                let sample = timed.sample;
                (
                    timed.decode,
                    sample.duration,
                    sample.cto,
                    sample.flags,
                    timed.bytes,
                )
            })
            .collect()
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
        assert!(locate_hvcc(&init.bytes).expect("entry").is_some());
        let mut reparsed = FragmentReader::new();
        reparsed.push(&init.bytes);
        let Some(Unit::Init(reparsed)) = reparsed.next_unit().expect("init") else {
            panic!("no init");
        };
        assert_eq!(
            (&reparsed.bytes, &reparsed.tracks),
            (&init.bytes, &marked(&plain, false))
        );
        assert_eq!(init.tracks, marked(&plain, true));

        assert_eq!(fragments.len(), original.len());
        for (folded, original) in fragments.iter().zip(&original) {
            assert!(folded.track(EXTRA).is_none());
            for track in &original.tracks {
                assert_eq!(
                    pictures(folded, track.track_id),
                    pictures(original, track.track_id)
                );
            }
        }
    }

    #[test]
    fn a_fragment_cut_before_its_last_rpu_waits_for_it() {
        let (_, original) = joined();
        // The metadata track's own keyframe ends the fragment early.
        let cut = split(&record(false), |all| {
            let (id, base, samples) = all[0].last_mut().expect("metadata");
            assert_eq!(*id, EXTRA);
            let late = samples.pop().expect("sample");
            let at = samples
                .iter()
                .fold(*base, |at, (sample, _)| at + u64::from(sample.duration));
            match all.get_mut(1) {
                Some(next) => {
                    let (_, base, samples) = next.last_mut().expect("metadata");
                    *base = at;
                    samples.insert(0, late);
                }
                None => all.push(vec![(EXTRA, at, vec![late])]),
            }
        });
        let (init, fragments) = units(&cut).expect("folded");
        let video = init.video().expect("video").id;
        let all = |fragments: &[Fragment]| -> Vec<_> {
            fragments.iter().flat_map(|f| pictures(f, video)).collect()
        };
        assert_eq!(all(&fragments), all(&original));
        assert_eq!(fragments.len(), original.len().max(2) - 1);
    }

    /// A range copy frames its own fragments and drops their slice data; the
    /// RPUs still reach their pictures, whose clock counts them without.
    #[test]
    fn a_measured_range_joins_its_metadata() {
        use crate::segplan::{
            observed_range::{ObservedRangeAssembler, ObservedUnit},
            ranges::SourceTimestamp,
        };
        let source = units(include_bytes!(
            "../../tests/fixtures/dv-runtime/authored.mp4"
        ))
        .expect("fixture");
        let (init, original) = source.clone();
        let video = init.video().expect("video").clone();
        let media = split_of(source, &record(false), |_| {});
        let mut clock = format!("#tb 0: 1/{}\n#media_type 0: video\n", video.timescale);
        for fragment in &original {
            for (decode, duration, cto, _, bytes) in pictures(fragment, video.id) {
                let packet = apart(&bytes, video.nal_length_size).0.len();
                let present = decode + i128::from(cto);
                clock += &format!("0, {decode}, {present}, {duration}, {packet}, 0x00000001\n");
            }
        }
        let origin = SourceTimestamp {
            dts: 0,
            time_base_num: 1,
            time_base_den: video.timescale,
        };
        let mut assembler =
            ObservedRangeAssembler::new(origin, 0, 4096, 1 << 24).expect("assembler");
        assert_eq!(
            assembler
                .feed_clock(clock.as_bytes())
                .expect("clock")
                .consumed,
            clock.len()
        );
        let (mut at, mut rows) = (0, 0);
        while at < media.len() {
            let fed = assembler.feed_media(&media[at..]).expect("media");
            at += fed.consumed;
            if let Some(ObservedUnit::Fragment { fragment, .. }) = fed.event {
                assert_eq!(fragment.kept().tracks.len(), 1);
                assert!(fragment.held_len() < original[rows].len());
                let kept = pictures(fragment.kept(), video.id);
                for (kept, whole) in kept.iter().zip(pictures(&original[rows], video.id)) {
                    assert_eq!(
                        apart(&kept.4, video.nal_length_size).1,
                        apart(&whole.4, video.nal_length_size).1
                    );
                }
                rows += 1;
            }
        }
        assert_eq!(rows, original.len());
    }

    /// `media` with track `id`'s `hvcC` emptied, as FFmpeg writes a filtered
    /// stream whose source keeps its parameter sets in the pictures.
    fn with_empty_hvcc(media: &[u8], id: u32) -> Vec<u8> {
        fn rewrite(bytes: &[u8], id: u32, inside: bool) -> Vec<u8> {
            let mut out = Vec::new();
            for (header, start, end) in children(bytes).expect("boxes") {
                let body = &bytes[start..end];
                let own = header.kind() == b"trak"
                    && track_id_in_trak(bytes, start..end).expect("trak") == Some(id);
                let new = match header.kind() {
                    b"moov" => rewrite(body, id, false),
                    b"trak" if own => rewrite(body, id, true),
                    b"mdia" | b"minf" | b"stbl" if inside => rewrite(body, id, true),
                    b"stsd" if inside => [&body[..8], &rewrite(&body[8..], id, true)].concat(),
                    b"hvc1" | b"hev1" | b"dvh1" | b"dvhe" if inside => {
                        [&body[..78], &rewrite(&body[78..], id, true)].concat()
                    }
                    b"hvcC" if inside => Vec::new(),
                    _ => body.to_vec(),
                };
                out.extend_from_slice(&mp4_box(header.kind(), &new).expect("box"));
            }
            out
        }
        rewrite(media, id, false)
    }

    #[test]
    fn a_metadata_track_with_an_empty_parameter_record_is_folded() {
        let (init, original) = joined();
        let video = init.video().expect("video").clone();
        assert_eq!(video.nal_length_size, MUXED_LENGTH_SIZE);
        let media = with_empty_hvcc(&split(&record(false), |_| {}), EXTRA);
        let (_, fragments) = units(&media).expect("folded");
        assert_eq!(fragments.len(), original.len());
        for (folded, original) in fragments.iter().zip(&original) {
            assert_eq!(pictures(folded, video.id), pictures(original, video.id));
        }
    }

    #[test]
    fn a_picture_track_with_no_parameter_record_is_refused() {
        let (init, _) = joined();
        let video = init.video().expect("video").id;
        let two = split(&record(false), |_| {});
        let one = include_bytes!("../../tests/fixtures/dv-runtime/authored-with-aac.mp4");
        assert!(units(&with_empty_hvcc(&two, video)).is_err());
        let error = units(&with_empty_hvcc(one, video)).expect_err("one track");
        assert!(error.to_string().contains("hvcC too short"), "{error}");
    }

    #[test]
    fn a_second_picture_track_is_left_alone() {
        // This record claims its own base layer: another picture, not metadata.
        let (init, _) = units(&split(&record(true), |_| {})).expect("two tracks");
        assert!(init.track(EXTRA).is_some());
    }

    #[test]
    fn metadata_that_does_not_meet_its_picture_is_refused() {
        let late = split(&record(false), |all| {
            all[0].last_mut().expect("metadata").1 += 1;
        });
        let error = units(&late).expect_err("late metadata");
        assert!(
            error.to_string().contains("no Dolby Vision metadata"),
            "{error}"
        );
        let short = split(&record(false), |all| {
            let samples = &mut all[0].last_mut().expect("metadata").2;
            let (missing, _) = samples.remove(1);
            samples[0].0.duration += missing.duration;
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
