//! Complete finite AVC segmenter route. Retained source fragments are charged
//! separately by the caller; these limits cover prefix, split and output peaks.
use super::*;
use std::mem::size_of;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FiniteSegmenterLimits {
    pub merge: MergeMemoryLimits,
    pub prefix_memory_bytes: usize,
    pub split_memory_bytes: usize,
    pub published_batch_bytes: usize,
    pub retained_fragments: usize,
}

impl FiniteSegmenterLimits {
    pub fn validate(self) -> Result<(), Fmp4Error> {
        self.merge.validate()?;
        if self.prefix_memory_bytes == 0
            || self.split_memory_bytes == 0
            || self.published_batch_bytes == 0
            || self.retained_fragments == 0
        {
            return Err(Fmp4Error::Unsupported(
                "invalid finite AVC segmenter limits".into(),
            ));
        }
        Ok(())
    }
}

impl Segmenter {
    /// Construct the encoded AVC path before any fragment is admitted. The
    /// pending Vec reservation is fixed for this segmenter's whole lifetime.
    pub fn following_encoded_bounded(
        init: Init,
        policy: CutPolicy,
        start_index: u64,
        starts: Vec<u64>,
        limits: FiniteSegmenterLimits,
    ) -> Result<Self, Fmp4Error> {
        Self::following_finite(init, policy, start_index, starts, limits, true)
    }

    pub(crate) fn following_copy_bounded(
        init: Init,
        policy: CutPolicy,
        start_index: u64,
        starts: Vec<u64>,
        limits: FiniteSegmenterLimits,
    ) -> Result<Self, Fmp4Error> {
        Self::following_finite(init, policy, start_index, starts, limits, false)
    }

    fn following_finite(
        init: Init,
        policy: CutPolicy,
        start_index: u64,
        starts: Vec<u64>,
        limits: FiniteSegmenterLimits,
        encoded: bool,
    ) -> Result<Self, Fmp4Error> {
        limits.validate()?;
        if init
            .video()
            .is_none_or(|video| video.codec != Some(VideoCodec::H264))
            || init.tracks.iter().any(|track| {
                track.kind == TrackKind::Video
                    && (track.codec != Some(VideoCodec::H264) || track.dolby_vision_config)
            })
        {
            return Err(Fmp4Error::Unsupported(
                "finite segmenter requires ordinary AVC".into(),
            ));
        }
        let mut segmenter = if encoded {
            Self::following_encoded(init, policy, start_index, starts)?
        } else {
            Self::following(init, policy, start_index, starts)?
        };
        segmenter.reserve_pending_fragments(limits.retained_fragments)?;
        segmenter.finite_limits = Some(limits);
        Ok(segmenter)
    }

    /// Check all final clone and publication partitions before any source
    /// fragment is copied, and retain the original pending run until success.
    pub(super) fn finish_bounded(
        &mut self,
        limits: FiniteSegmenterLimits,
    ) -> Result<Vec<Published>, Fmp4Error> {
        if self.pending.is_empty() {
            return Ok(Vec::new());
        }
        let shape = finish_budget::preflight(self, limits.split_memory_bytes)?;
        let chunks = finish_budget::chunks(self, &shape)?;
        let slots = chunks
            .len()
            .checked_mul(size_of::<Published>())
            .ok_or_else(|| {
                Fmp4Error::Unsupported("finite publication batch size overflows".into())
            })?;
        let mut batch_bytes = slots;
        for fragments in &chunks {
            let preflight = merge_budget::preflight(
                fragments,
                &self.init,
                self.retain_hevc_parameter_sets,
                limits.merge,
                self.payload_order,
            )?;
            batch_bytes = batch_bytes
                .checked_add(preflight.output_bytes)
                .ok_or_else(|| {
                    Fmp4Error::Unsupported("finite publication batch size overflows".into())
                })?;
            if batch_bytes > limits.published_batch_bytes {
                return Err(Fmp4Error::Unsupported(
                    "finite publication batch exceeds its memory partition".into(),
                ));
            }
        }
        let mut published: Vec<Published> = merge_budget::reserve(chunks.len())?;
        for (offset, fragments) in chunks.iter().enumerate() {
            let index = self.next_index + offset as u64;
            let seconds = self.seconds_for(fragments, CutReason::EndOfStream);
            if let Some(strict_ticks) = self.policy.strict_max_ticks {
                let strict_seconds = strict_ticks as f64 / self.video_timescale as f64;
                if !seconds.is_finite() || seconds <= 0.0 || seconds > strict_seconds {
                    return Err(Fmp4Error::Unsupported(format!(
                        "final segment {index} has a truthful EXTINF of {seconds:.6}s, outside the fixed {strict_seconds:.3}s rolling HLS target"
                    )));
                }
            }
            let segment = self.merge_run(fragments, index)?;
            published.push(Published {
                index,
                segment,
                reason: CutReason::EndOfStream,
                seconds,
            });
        }
        self.pending.clear();
        self.pending_bytes = 0;
        self.pending_ticks = 0;
        self.next_index += published.len() as u64;
        self.counts.segments += published.len() as u64;
        self.counts.tfdt_adjustments += published
            .iter()
            .map(|item| item.segment.stats.tfdt_adjustments)
            .sum::<u32>();
        Ok(published)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init() -> Init {
        Init {
            bytes: Vec::new(),
            tracks: vec![Track {
                id: 1,
                kind: TrackKind::Video,
                timescale: 24_000,
                has_edit_list: false,
                codec: Some(VideoCodec::H264),
                dolby_vision_config: false,
                joined_rpus: false,
                empty_hvcc: false,
                nal_length_size: 4,
                default_sample_duration: 0,
                default_sample_size: 0,
                default_sample_flags: 0,
            }],
        }
    }

    fn fragment() -> Fragment {
        Fragment {
            bytes: vec![0; 16],
            mdat_payload: 8..16,
            tracks: vec![TrackFragment {
                track_id: 1,
                base_decode_time: 0,
                runs: vec![Run {
                    version: 0,
                    composition_offsets_present: false,
                    data_offset_at: None,
                    data_offset: 8,
                    samples: vec![Sample {
                        size_at: None,
                        duration: 24_000,
                        size: 8,
                        flags: 0,
                        cto: 0,
                    }],
                }],
            }],
        }
    }

    fn limits() -> FiniteSegmenterLimits {
        FiniteSegmenterLimits {
            merge: MergeMemoryLimits {
                workspace_bytes: 64 * 1024,
                output_bytes: 64 * 1024,
                max_tracks: 2,
                max_samples: 16,
            },
            prefix_memory_bytes: 64 * 1024,
            split_memory_bytes: 64 * 1024,
            published_batch_bytes: 64 * 1024,
            retained_fragments: 2,
        }
    }

    #[test]
    fn bounded_final_avc_publication_matches_legacy_bytes() {
        let policy = CutPolicy::new(1, 1, 64 * 1024, 24_000, 24_000);
        let mut legacy = Segmenter::following_encoded(init(), policy, 0, vec![0]).unwrap();
        let mut bounded =
            Segmenter::following_encoded_bounded(init(), policy, 0, vec![0], limits()).unwrap();
        legacy.pending.push(fragment());
        bounded.pending.push(fragment());
        assert_eq!(bounded.finish().unwrap(), legacy.finish().unwrap());
    }

    #[test]
    fn insufficient_split_partition_refuses_before_cloning_or_consuming_pending() {
        let policy = CutPolicy::new(1, 1, 64 * 1024, 24_000, 24_000);
        let mut narrow = limits();
        narrow.split_memory_bytes = 1;
        let mut bounded =
            Segmenter::following_encoded_bounded(init(), policy, 0, vec![0], narrow).unwrap();
        bounded.pending.push(fragment());
        let original = bounded.pending.clone();
        assert!(matches!(bounded.finish(), Err(Fmp4Error::Unsupported(_))));
        assert_eq!(bounded.pending, original);
    }
    fn muxed_init() -> Init {
        let mut init = init();
        let mut audio = init.tracks[0].clone();
        audio.id = 2;
        audio.kind = TrackKind::Audio;
        audio.timescale = 48_000;
        audio.codec = None;
        audio.nal_length_size = 0;
        init.tracks.push(audio);
        init
    }

    fn boundary_fragment() -> Fragment {
        let mut incoming = fragment();
        incoming.tracks[0].base_decode_time = 24_000;
        incoming.bytes.resize(32, 0);
        incoming.mdat_payload = 8..32;
        incoming.tracks.push(TrackFragment {
            track_id: 2,
            base_decode_time: 46_080,
            runs: vec![Run {
                version: 0,
                composition_offsets_present: false,
                data_offset_at: None,
                data_offset: 16,
                samples: vec![
                    Sample {
                        size_at: None,
                        duration: 1_024,
                        size: 4,
                        flags: 0,
                        cto: 0,
                    };
                    4
                ],
            }],
        });
        incoming
    }

    /// Awkward shapes still place every sample once, where its track says, and
    /// the bounded writer's size budget agrees with what is written: a gap
    /// between fragments, two soundtracks, one of them missing from a fragment,
    /// a segment that opens on no keyframe, and a track the init does not name.
    #[test]
    fn interleaving_places_every_sample_of_an_uneven_segment() {
        const OTHER_PICTURE: u32 = 0x0001_0000;
        let mut init = muxed_init();
        let mut second = init.tracks[1].clone();
        second.id = 3;
        init.tracks.push(second);
        // (track, decode time, sample duration, sample flags)
        let source = |tracks: &[(u32, u64, u32, &[u32])], tag: u8| {
            let mut bytes = vec![0; 8];
            let tracks = tracks
                .iter()
                .map(|(id, at, duration, flags)| {
                    let data_offset = bytes.len();
                    let samples = flags.iter().enumerate().map(|(index, flags)| {
                        bytes.extend([tag + *id as u8 * 16 + index as u8; 3]);
                        Sample {
                            size_at: None,
                            duration: *duration,
                            size: 3,
                            flags: *flags,
                            cto: 0,
                        }
                    });
                    let samples = samples.collect();
                    TrackFragment {
                        track_id: *id,
                        base_decode_time: *at,
                        runs: vec![Run {
                            version: 0,
                            composition_offsets_present: false,
                            data_offset_at: None,
                            data_offset,
                            samples,
                        }],
                    }
                })
                .collect();
            Fragment {
                mdat_payload: 8..bytes.len(),
                bytes,
                tracks,
            }
        };
        let mut fragments = vec![
            // A keyframe soon after the start, then a long wait for the next.
            source(
                &[
                    (
                        1,
                        0,
                        6_000,
                        &[OTHER_PICTURE, 0, OTHER_PICTURE, OTHER_PICTURE],
                    ),
                    (2, 0, 12_000, &[0; 4]),
                    (3, 0, 24_000, &[0; 2]),
                ],
                0,
            ),
            // Half a second is missing here, and so is the second soundtrack.
            source(
                &[
                    (1, 36_000, 12_000, &[0, OTHER_PICTURE]),
                    (2, 72_000, 12_000, &[0; 4]),
                ],
                128,
            ),
        ];
        let merge = |fragments: &[Fragment], bounded: bool| {
            let limits = MergeMemoryLimits {
                max_tracks: 3,
                ..limits().merge
            };
            let order = PayloadOrder::SoundAtKeyframes;
            let limits = bounded.then_some(limits);
            merge_retaining_inner(fragments, &init, 1, false, limits, None, order)
        };
        let check = |fragments: &[Fragment], segment: &Segment, order: &[(u32, usize)]| {
            let bytes = &segment.bytes;
            let moof = bytes.windows(4).position(|w| w == b"moof").unwrap() - 4;
            let mdat = bytes.windows(4).position(|w| w == b"mdat").unwrap() + 4;
            let tracks = parse_moof(&bytes[moof..mdat - 8], 8, &init.tracks).unwrap();
            let mut covered = vec![0u8; bytes.len()];
            for track in &tracks {
                let mut written = Vec::new();
                for run in &track.runs {
                    let range = moof + run.data_offset..moof + run.data_offset + run.byte_len();
                    covered[range.clone()]
                        .iter_mut()
                        .for_each(|count| *count += 1);
                    written.extend_from_slice(&bytes[range]);
                }
                let read = fragments
                    .iter()
                    .filter_map(|f| Some((f, f.track(track.track_id)?)));
                let read = read.flat_map(|(fragment, track)| {
                    let run = &track.runs[0];
                    fragment.bytes[run.data_offset..run.data_offset + run.byte_len()].to_vec()
                });
                assert_eq!(
                    written,
                    read.collect::<Vec<_>>(),
                    "track {}",
                    track.track_id
                );
            }
            assert!(covered[mdat..].iter().all(|count| *count == 1));
            let mut runs: Vec<_> = tracks
                .iter()
                .flat_map(|track| track.runs.iter().map(|run| (track.track_id, run)))
                .collect();
            runs.sort_by_key(|(_, run)| run.data_offset);
            let runs: Vec<_> = runs.iter().map(|(id, r)| (*id, r.samples.len())).collect();
            assert_eq!(runs, order);
        };
        let written = merge(&fragments, false).expect("ordinary writer");
        assert_eq!(written, merge(&fragments, true).expect("bounded writer"));
        // Three groups of a picture, its sound and a rest. The first has no
        // rest: the keyframe right behind its picture opens the second.
        let first = [(1, 1), (2, 1), (3, 1)];
        let second = [(1, 1), (2, 3), (3, 1), (1, 2)];
        let third = [(1, 1), (2, 4), (1, 1)];
        check(
            &fragments,
            &written,
            &[&first[..], &second, &third].concat(),
        );

        fragments[0].tracks[2].track_id = 9;
        assert!(merge(&fragments, true).is_err());
        let carried = merge(&fragments, false).expect("unnamed track");
        let order = [&first[..2], &second[..2], &second[3..], &third, &[(9, 2)]];
        check(&fragments, &carried, &order.concat());
    }

    #[test]
    fn final_copy_keeps_short_audio_only_when_no_tail_is_planned() {
        let policy = CutPolicy::new(1, 1, 64 * 1024, 2, 24_000);
        let publish = |bounded: bool, policy: CutPolicy, extra: u32, entries: u64| {
            let mut segmenter = if bounded {
                Segmenter::following_copy_bounded(muxed_init(), policy, 0, vec![0], limits())
            } else {
                Segmenter::following(muxed_init(), policy, 0, vec![0])
            }
            .expect("indexed AVC");
            let mut av = boundary_fragment();
            for track in &mut av.tracks {
                track.base_decode_time = 0;
            }
            for (sample, duration) in av.tracks[1].runs[0]
                .samples
                .iter_mut()
                .zip([16_000, 16_000, 16_000, extra])
            {
                sample.duration = duration;
            }
            assert!(segmenter.push(av).expect("buffer").is_none());
            segmenter.finish_copy_video(entries, 1).expect("publish")
        };
        for (policy, extra, entries, count) in [
            (policy, 1_024, 1, 1),
            (policy, 2_400, 1, 1),
            (policy, 2_401, 1, 2),
            (policy, 1_024, 2, 2),
            (policy.with_strict_max_seconds(2, 24_000), 1_024, 1, 2),
            (CutPolicy::new(1, 1, 64 * 1024, 1, 24_000), 1_024, 1, 2),
        ] {
            let output = publish(false, policy, extra, entries);
            assert_eq!(output, publish(true, policy, extra, entries));
            assert_eq!(output.len(), count);
            if count == 1 {
                assert!((output[0].seconds - (1.0 + f64::from(extra) / 48_000.0)).abs() < 1e-9);
            }
        }
    }

    /// Every merge that publishes a copy sends each keyframe, then its sound,
    /// then its other pictures. It moves only bytes: the timing and samples
    /// each track declares are unchanged. Here the second keyframe comes too
    /// soon after the first to start a group, and the third does start one.
    #[test]
    fn every_copy_merge_path_sends_sound_at_each_keyframe() {
        let policy = CutPolicy::new(1, 1, 64 * 1024, 24, 24_000);
        let mut source = boundary_fragment();
        for track in &mut source.tracks {
            track.base_decode_time = 0;
        }
        let pictures = &mut source.tracks[0].runs[0].samples;
        let whole = pictures[0];
        *pictures = [(5, 0), (2, 1_000), (1, -500)]
            .map(|(size, cto)| Sample {
                size,
                cto,
                duration: whole.duration / 3,
                ..whole
            })
            .to_vec();
        for sample in &mut source.tracks[1].runs[0].samples {
            sample.duration = 12_000;
        }
        source.bytes[8..32].copy_from_slice(&[
            1, 1, 1, 1, 1, 3, 3, 4, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
        ]);
        let publish = |segmenter: Segmenter, interleave: bool| {
            let mut segmenter = segmenter.sound_at_keyframes(interleave);
            assert!(segmenter.push(source.clone()).expect("buffer").is_none());
            let mut published = segmenter.finish().expect("publish");
            assert_eq!(published.len(), 1);
            published.remove(0).segment.bytes
        };
        let ordinary = || Segmenter::following(muxed_init(), policy, 0, vec![0]).unwrap();
        let bounded = || {
            Segmenter::following_copy_bounded(muxed_init(), policy, 0, vec![0], limits()).unwrap()
        };
        let rolling = || {
            Segmenter::new_copy_bounded(muxed_init(), policy, Vec::with_capacity(2), 4096, 4096)
                .unwrap()
        };
        let interleaved = publish(ordinary(), true);
        assert_eq!(interleaved, publish(bounded(), true));
        assert_eq!(interleaved, publish(rolling(), true));
        let plain = publish(ordinary(), false);

        assert!(interleaved.ends_with(&[[1; 5].as_slice(), &[2; 12], &[3, 3, 4], &[2; 4]].concat()));
        assert!(plain.ends_with(&[[1; 5].as_slice(), &[3, 3, 4], &[2; 16]].concat()));
        let budget = merge_budget::copy_output_bytes(
            &[],
            &source,
            &muxed_init(),
            PayloadOrder::SoundAtKeyframes,
        );
        assert_eq!(budget.unwrap(), interleaved.len());
        let read = |bytes: &[u8], runs: [usize; 2]| {
            let moof = bytes.windows(4).position(|w| w == b"moof").expect("moof") - 4;
            let mdat = bytes.len() - 24;
            let tracks = parse_moof(&bytes[moof..mdat - 8], 8, &muxed_init().tracks).unwrap();
            let samples = |id: u32, runs: usize| {
                let track = tracks.iter().find(|t| t.track_id == id).expect("track");
                assert_eq!(track.runs.len(), runs);
                let timing: Vec<_> = track
                    .samples()
                    .map(|s| (s.duration, s.size, s.flags, s.cto))
                    .collect();
                let payload: Vec<u8> = track
                    .runs
                    .iter()
                    .flat_map(|run| {
                        let start = moof + run.data_offset;
                        bytes[start..start + run.byte_len()].to_vec()
                    })
                    .collect();
                (track.base_decode_time, timing, payload)
            };
            (samples(1, runs[0]), samples(2, runs[1]))
        };
        assert_eq!(read(&interleaved, [3, 2]), read(&plain, [1, 1]));

        // One picture is one group, with nothing behind its sound.
        source.tracks[0].runs[0].samples = vec![whole];
        let segment = merge_retaining_inner(
            &[source],
            &muxed_init(),
            1,
            false,
            Some(limits().merge),
            None,
            PayloadOrder::SoundAtKeyframes,
        )
        .unwrap();
        let moof = segment.bytes.windows(4).position(|w| w == b"moof").unwrap() - 4;
        let end = segment.bytes.len() - 32;
        let tracks = parse_moof(&segment.bytes[moof..end], 8, &muxed_init().tracks).unwrap();
        assert!(tracks.iter().all(|track| track.runs.len() == 1));
    }

    #[test]
    fn bounded_encoded_audio_prefix_matches_legacy_at_planned_avc_cut() {
        let policy = CutPolicy::new(1, 1, 64 * 1024, 24, 24_000);
        let mut finite_limits = limits();
        finite_limits.retained_fragments = 3; // prior + AAC prefix + incoming
        let mut legacy =
            Segmenter::following_encoded(muxed_init(), policy, 0, vec![0, 24_000]).unwrap();
        let mut bounded = Segmenter::following_encoded_bounded(
            muxed_init(),
            policy,
            0,
            vec![0, 24_000],
            finite_limits,
        )
        .unwrap();
        assert!(legacy.push(fragment()).unwrap().is_none());
        assert!(bounded.push(fragment()).unwrap().is_none());
        let shape = super::super::prefix_budget::preflight(
            &boundary_fragment(),
            bounded.init(),
            24_000,
            24_000,
            finite_limits.prefix_memory_bytes,
        )
        .unwrap();
        assert_eq!(shape.samples, 2);
        assert_eq!(shape.bytes, 8);
        let first_legacy = legacy.push(boundary_fragment()).unwrap().unwrap();
        let first_bounded = bounded.push(boundary_fragment()).unwrap().unwrap();
        assert_eq!(first_bounded, first_legacy);
        assert_eq!(first_bounded.index, 0);
        assert_eq!(bounded.pending[0].track(2).unwrap().sample_count(), 2);
        assert_eq!(bounded.finish().unwrap(), legacy.finish().unwrap());
    }

    #[test]
    fn too_small_prefix_partition_refuses_before_draining_aac() {
        let policy = CutPolicy::new(1, 1, 64 * 1024, 24, 24_000);
        let mut finite_limits = limits();
        finite_limits.retained_fragments = 3;
        finite_limits.prefix_memory_bytes = 1;
        let mut bounded = Segmenter::following_encoded_bounded(
            muxed_init(),
            policy,
            0,
            vec![0, 24_000],
            finite_limits,
        )
        .unwrap();
        assert!(bounded.push(fragment()).unwrap().is_none());
        let pending_before = bounded.pending.clone();
        let pending_bytes_before = bounded.pending_bytes;
        let incoming = boundary_fragment();
        let incoming_before = incoming.clone();
        assert!(matches!(
            super::super::prefix_budget::preflight(&incoming, bounded.init(), 24_000, 24_000, 1,),
            Err(Fmp4Error::Unsupported(_))
        ));
        assert_eq!(incoming, incoming_before);
        assert!(matches!(
            bounded.push(incoming),
            Err(Fmp4Error::Unsupported(_))
        ));
        assert_eq!(bounded.pending, pending_before);
        assert_eq!(bounded.pending_bytes, pending_bytes_before);
        assert_eq!(bounded.next_index, 0);
    }
}
