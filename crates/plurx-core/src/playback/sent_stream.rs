//! What the server is sending for one playback session.
//!
//! One optional description shared by every response a player reads while it
//! plays: the HLS session status (`/hls/{session}/status`), the progressive
//! remux status (`/stream/{id}/status`), the Live TV session status and the
//! direct-play decision. Clients draw the "Sent" (or "Planned") column of
//! Playback info from it and from nothing else.
//!
//! Four rules make the description safe to draw:
//!
//! 1. **Keyed to its session.** [`SentStream::session`] names the session the
//!    description belongs to, so a late response from a previous session or
//!    attachment is recognised and discarded rather than drawn against the
//!    current one.
//! 2. **Every value is optional and individually attributed.** Each value is
//!    a [`Reading`]: the value and whether it is the server's plan
//!    ([`Basis::Planned`]) or something it observed in the output it produced
//!    ([`Basis::Sampled`]). No producer reports a sampled value yet, so today
//!    every basis is `planned`.
//! 3. **Unknown is absent.** A producer that does not know a value leaves it
//!    out: it serializes no key. It never puts the source's value in its place.
//! 4. **Equal to the source is a fact, not a copy.** When a track is sent as
//!    the file has it ([`TrackAction::Copy`]), the description says so and
//!    carries none of the values the copy leaves unchanged; the client shows
//!    the source track for those. A copy can still change some values: a
//!    video copy can strip Dolby Vision, convert Profile 7 to 8.1 or refit it,
//!    so a producer that decides the copy's signalling reports the planned
//!    `dynamic_range` and `dolby_vision_profile` for it. Direct play says the
//!    whole file is sent unchanged with [`Packaging::File`] and carries no
//!    track descriptions.
//!
//! The selected audio track's `source_index` and `language` are identity, not
//! properties a copy or an encode changes, so a producer that knows which
//! track it selected reports them for either action. A copy may carry another
//! track of the same program in its place; the index still names the selected
//! one, and `codec` and `channels` then say what is really sent.
use crate::domain::{AudioStream, ObjectAudio};
use serde::{Deserialize, Serialize};

/// Where a value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    /// What the server decided to produce for this session.
    Planned,
    /// What the server observed in the output it produced for this session.
    Sampled,
}

/// One value and its [`Basis`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading<T> {
    pub value: T,
    pub basis: Basis,
}

impl<T> Reading<T> {
    pub fn planned(value: T) -> Self {
        Self {
            value,
            basis: Basis::Planned,
        }
    }

    pub fn sampled(value: T) -> Self {
        Self {
            value,
            basis: Basis::Sampled,
        }
    }
}

/// Which kind of session [`SentSessionKey::id`] names. The kind keeps ids of
/// different session kinds from ever matching each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SentSessionKind {
    /// An HLS session; the id is the session id the client polls status with.
    Hls,
    /// A progressive remux; the id is the `stream=` id the client supplied.
    Progressive,
    /// A Live TV session; the id is the session id the start returned.
    LiveTv,
    /// Direct play of an original file; the id is the decision's `file_id`
    /// written as a decimal string (`"42"`).
    DirectFile,
}

/// The session a description belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentSessionKey {
    pub kind: SentSessionKind,
    pub id: String,
}

/// How the bytes reach the player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Packaging {
    /// The original file, sent unchanged (direct play).
    File,
    /// One continuous fragmented MP4 response (progressive remux).
    Progressive,
    /// HLS playlists and segments.
    Hls,
}

/// The container the sent media is muxed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SentContainer {
    Fmp4,
    Mpegts,
}

/// What the server does to a track on its way to the player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackAction {
    /// Sent as the source has it. Values the copy leaves unchanged are not
    /// repeated; see the module rules.
    Copy,
    /// Encoded by the server.
    Encode,
}

/// An exact frame rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentFrameRate {
    pub numerator: u32,
    pub denominator: u32,
}

impl SentFrameRate {
    /// A rate with a zero term is no rate.
    pub fn new(numerator: u32, denominator: u32) -> Option<Self> {
        (numerator > 0 && denominator > 0).then_some(Self {
            numerator,
            denominator,
        })
    }
}

/// The sent picture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentVideo {
    pub action: Reading<TrackAction>,
    /// ffmpeg codec name: `h264`, `hevc`, `av1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<Reading<String>>,
    /// Encoder profile name as the plan states it, such as `main10` or `high`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<Reading<String>>,
    /// Coded frame width in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<Reading<u32>>,
    /// Coded frame height in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<Reading<u32>>,
    /// `sdr`, `hdr10`, `hlg` or `dolby_vision`, the vocabulary of the
    /// decision's `delivered_dynamic_range`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic_range: Option<Reading<String>>,
    /// Whether the sent picture carries HDR10+ dynamic metadata, the
    /// vocabulary of the decision's `delivered_hdr10plus`: the attribute an
    /// `hdr10` range carries, as `dolby_vision_profile` is for `dolby_vision`.
    /// Absent when no HDR10+ is involved or its carriage is not yet known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr10plus: Option<Reading<super::hdr10plus_rows::Hdr10PlusDelivered>>,
    /// The Dolby Vision profile the sent bytes carry (`5`, `7`, `8`), the
    /// vocabulary of the decision's `delivered_dolby_vision_profile`. Absent
    /// when the picture carries no Dolby Vision or the profile is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dolby_vision_profile: Option<Reading<u8>>,
    /// Target average video bitrate, bits per second. Under a quality-targeted
    /// rate control it is the target the encoder was given, not a measurement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_bps: Option<Reading<u64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<Reading<SentFrameRate>>,
}

impl SentVideo {
    /// A track whose action alone is known.
    pub fn action(action: Reading<TrackAction>) -> Self {
        Self {
            action,
            codec: None,
            profile: None,
            width: None,
            height: None,
            dynamic_range: None,
            hdr10plus: None,
            dolby_vision_profile: None,
            bitrate_bps: None,
            frame_rate: None,
        }
    }

    /// A planned video copy, with the signalling the copy was planned to
    /// send: `dynamic_range` in the decision's vocabulary, the Dolby Vision
    /// profile, if any, that survives the copy, and what it does with HDR10+.
    pub fn planned_copy(
        dynamic_range: &str,
        dolby_vision_profile: Option<u8>,
        hdr10plus: Option<super::hdr10plus_rows::Hdr10PlusDelivered>,
    ) -> Self {
        Self {
            dynamic_range: Some(Reading::planned(dynamic_range.to_owned())),
            hdr10plus: hdr10plus.map(Reading::planned),
            dolby_vision_profile: dolby_vision_profile.map(Reading::planned),
            ..Self::action(Reading::planned(TrackAction::Copy))
        }
    }
}

/// The sent soundtrack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentAudio {
    pub action: Reading<TrackAction>,
    /// Ordinal of the selected source audio stream (ffmpeg `a:N`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_index: Option<Reading<i64>>,
    /// ffmpeg codec name: `aac`, `ac3`, `eac3`, `opus`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<Reading<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<Reading<u32>>,
    /// Target audio bitrate, bits per second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_bps: Option<Reading<u64>>,
    /// The carried track's language tag as the source names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<Reading<String>>,
    /// Object audio the sent track carries, from its probed profile. Absent
    /// when it carries none, as an encode never does, or when that is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_audio: Option<Reading<ObjectAudio>>,
}

impl SentAudio {
    /// A track whose action alone is known.
    pub fn action(action: Reading<TrackAction>) -> Self {
        Self {
            action,
            source_index: None,
            codec: None,
            channels: None,
            bitrate_bps: None,
            language: None,
            object_audio: None,
        }
    }

    /// The planned soundtrack of a typed audio delivery, or `None` when the
    /// delivery sends no audio.
    pub fn planned_from_delivery(
        delivery: &super::audio::AudioDelivery,
        selected_index: Option<i64>,
        streams: &[AudioStream],
    ) -> Option<Self> {
        let mut audio = match &delivery.action {
            super::audio::AudioAction::None => return None,
            super::audio::AudioAction::Copy { .. } => {
                Self::action(Reading::planned(TrackAction::Copy))
            }
            super::audio::AudioAction::Encode {
                codec,
                channels,
                bitrate_kbps,
                ..
            } => Self {
                codec: Some(Reading::planned(codec.clone())),
                channels: (*channels > 0).then(|| Reading::planned(u32::from(*channels))),
                bitrate_bps: (*bitrate_kbps > 0)
                    .then(|| Reading::planned(u64::from(*bitrate_kbps) * 1000)),
                ..Self::action(Reading::planned(TrackAction::Encode))
            },
        };
        audio.set_track(selected_index, delivery.source_index, streams);
        Some(audio)
    }

    /// Record the selected source stream, and what is known of the one that
    /// is `carried`: another track of the same program sent in its place, or
    /// `None` for the selected track itself.
    pub fn set_track(
        &mut self,
        selected: Option<i64>,
        carried: Option<i64>,
        streams: &[AudioStream],
    ) {
        let Some(index) = selected.or(carried).filter(|index| *index >= 0) else {
            return;
        };
        self.source_index = Some(Reading::planned(index));
        let carried = carried.unwrap_or(index);
        let Some(stream) = streams.iter().find(|stream| stream.index == carried) else {
            return;
        };
        self.language = stream
            .language
            .as_deref()
            .map(str::trim)
            .filter(|language| !language.is_empty() && *language != "und")
            .map(|language| Reading::planned(language.to_owned()));
        if self.action.value != TrackAction::Copy {
            return;
        }
        if carried != index {
            self.codec = Some(Reading::planned(stream.codec.clone()));
            self.channels = stream
                .channels
                .and_then(|channels| u32::try_from(channels).ok())
                .filter(|channels| *channels > 0)
                .map(Reading::planned);
        }
        self.object_audio = stream
            .object_audio()
            .filter(|objects| *objects != ObjectAudio::None)
            .map(Reading::planned);
    }
}

/// What the server is sending for one playback session. See the module rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentStream {
    pub session: SentSessionKey,
    /// The attached rendition within an HLS session, when the producer has
    /// one. A new rendition under the same session is a new description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rendition: Option<String>,
    pub packaging: Reading<Packaging>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<Reading<SentContainer>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<SentVideo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<SentAudio>,
}

impl SentStream {
    /// A session whose packaging alone is known.
    pub fn new(kind: SentSessionKind, id: impl Into<String>, packaging: Packaging) -> Self {
        Self {
            session: SentSessionKey {
                kind,
                id: id.into(),
            },
            rendition: None,
            packaging: Reading::planned(packaging),
            container: None,
            video: None,
            audio: None,
        }
    }

    /// Direct play: the original file, sent unchanged.
    pub fn direct_file(file_id: i64) -> Self {
        Self::new(
            SentSessionKind::DirectFile,
            file_id.to_string(),
            Packaging::File,
        )
    }

    /// Whether this description belongs to `session`. A client discards a
    /// description for which this is false.
    pub fn describes(&self, kind: SentSessionKind, id: &str) -> bool {
        self.session.kind == kind && self.session.id == id
    }

    /// Requested capacities retained by this description's variable fields.
    pub fn requested_heap_bytes(&self) -> Option<usize> {
        fn text(value: &Option<Reading<String>>) -> usize {
            value.as_ref().map_or(0, |reading| reading.value.capacity())
        }
        let mut bytes = self.session.id.capacity();
        bytes = bytes.checked_add(self.rendition.as_ref().map_or(0, String::capacity))?;
        if let Some(video) = &self.video {
            for value in [&video.codec, &video.profile, &video.dynamic_range] {
                bytes = bytes.checked_add(text(value))?;
            }
        }
        if let Some(audio) = &self.audio {
            for value in [&audio.codec, &audio.language] {
                bytes = bytes.checked_add(text(value))?;
            }
        }
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::super::audio::{AudioAction, AudioDelivery};
    use super::*;
    use serde_json::json;

    fn delivery(action: AudioAction, source_index: Option<i64>) -> AudioDelivery {
        AudioDelivery {
            action,
            downmix: None,
            reason: "test".into(),
            source_index,
        }
    }

    fn stream(index: i64, codec: &str, profile: Option<&str>, language: &str) -> AudioStream {
        serde_json::from_value(json!({
            "index": index, "codec": codec, "channels": 6, "profile": profile,
            "language": language, "title": "Atmos", "default": false,
        }))
        .expect("audio stream")
    }

    #[test]
    fn unknown_values_serialize_no_key() {
        let mut sent = SentStream::new(SentSessionKind::Hls, "session-1", Packaging::Hls);
        sent.video = Some(SentVideo::action(Reading::planned(TrackAction::Encode)));
        sent.audio = Some(SentAudio::action(Reading::planned(TrackAction::Encode)));
        assert_eq!(
            serde_json::to_value(&sent).expect("serialize"),
            json!({
                "session": {"kind": "hls", "id": "session-1"},
                "packaging": {"value": "hls", "basis": "planned"},
                "video": {"action": {"value": "encode", "basis": "planned"}},
                "audio": {"action": {"value": "encode", "basis": "planned"}},
            })
        );
    }

    #[test]
    fn every_description_carries_its_session_key() {
        for (sent, kind, id) in [
            (
                SentStream::new(SentSessionKind::Hls, "abc", Packaging::Hls),
                "hls",
                "abc",
            ),
            (
                SentStream::new(SentSessionKind::Progressive, "pb-1", Packaging::Progressive),
                "progressive",
                "pb-1",
            ),
            (
                SentStream::new(SentSessionKind::LiveTv, "cap", Packaging::Hls),
                "live_tv",
                "cap",
            ),
            (SentStream::direct_file(42), "direct_file", "42"),
        ] {
            // Nothing else filled in: the key is still there, exactly as given,
            // and the id is a string for every kind, a file id included.
            let value = serde_json::to_value(&sent).expect("serialize");
            assert_eq!(value["session"], json!({"kind": kind, "id": id}));
            let back: SentStream = serde_json::from_value(value).expect("deserialize");
            assert_eq!(back.session, sent.session);
        }
        // A description without its key is not a description.
        assert!(serde_json::from_value::<SentStream>(
            json!({"packaging": {"value": "hls", "basis": "planned"}})
        )
        .is_err());
        let direct = SentStream::direct_file(42);
        assert!(direct.describes(SentSessionKind::DirectFile, "42"));
        // A previous session's late answer, or another kind with the same id,
        // is not this session's description.
        assert!(!direct.describes(SentSessionKind::DirectFile, "41"));
        assert!(!direct.describes(SentSessionKind::Hls, "42"));
    }

    #[test]
    fn direct_play_says_the_file_is_sent_unchanged_and_nothing_else() {
        assert_eq!(
            serde_json::to_value(SentStream::direct_file(7)).expect("serialize"),
            json!({
                "session": {"kind": "direct_file", "id": "7"},
                "packaging": {"value": "file", "basis": "planned"},
            })
        );
    }

    #[test]
    fn a_copied_soundtrack_names_its_track_but_repeats_no_source_values() {
        let audio = SentAudio::planned_from_delivery(
            &delivery(
                AudioAction::Copy {
                    codec: "eac3".into(),
                    channels: 6,
                },
                None,
            ),
            Some(1),
            &[stream(1, "eac3", None, "eng")],
        )
        .expect("copy sends audio");
        assert_eq!(
            serde_json::to_value(&audio).expect("serialize"),
            json!({
                "action": {"value": "copy", "basis": "planned"},
                "source_index": {"value": 1, "basis": "planned"},
                "language": {"value": "eng", "basis": "planned"},
            })
        );
    }

    #[test]
    fn a_sibling_copied_in_place_of_the_selected_track_says_what_is_sent() {
        // The Atmos E-AC-3 of a film whose TrueHD is selected. The index stays
        // the selected track's, or a client would take the description for
        // another track's and drop it.
        let audio = SentAudio::planned_from_delivery(
            &delivery(
                AudioAction::Copy {
                    codec: "eac3".into(),
                    channels: 6,
                },
                Some(1),
            ),
            Some(0),
            &[
                stream(0, "truehd", Some("Dolby TrueHD + Dolby Atmos"), "eng"),
                stream(1, "eac3", Some("Dolby Digital Plus + Dolby Atmos"), "eng"),
            ],
        )
        .expect("copy sends audio");
        assert_eq!(
            serde_json::to_value(&audio).expect("serialize"),
            json!({
                "action": {"value": "copy", "basis": "planned"},
                "source_index": {"value": 0, "basis": "planned"},
                "codec": {"value": "eac3", "basis": "planned"},
                "channels": {"value": 6, "basis": "planned"},
                "language": {"value": "eng", "basis": "planned"},
                "object_audio": {"value": "eac3_joc", "basis": "planned"},
            })
        );
    }

    #[test]
    fn an_encoded_soundtrack_carries_its_planned_format_and_no_objects() {
        let audio = SentAudio::planned_from_delivery(
            &delivery(
                AudioAction::Encode {
                    codec: "aac".into(),
                    channels: 2,
                    layout: None,
                    bitrate_kbps: 256,
                    sample_rate: 48_000,
                },
                Some(3),
            ),
            Some(1),
            &[stream(
                3,
                "truehd",
                Some("Dolby TrueHD + Dolby Atmos"),
                "und",
            )],
        )
        .expect("encode sends audio");
        assert_eq!(audio.codec, Some(Reading::planned("aac".to_owned())));
        assert_eq!(audio.channels, Some(Reading::planned(2)));
        assert_eq!(audio.bitrate_bps, Some(Reading::planned(256_000)));
        assert_eq!(audio.source_index, Some(Reading::planned(1)));
        // `und` is no language.
        assert_eq!(audio.language, None);
        assert_eq!(audio.object_audio, None);
        assert!(
            SentAudio::planned_from_delivery(&delivery(AudioAction::None, None), Some(0), &[],)
                .is_none()
        );
    }

    #[test]
    fn a_copy_reports_the_signalling_it_changes_and_nothing_else() {
        // Profile 7 converted to 8.1 for a client that takes only 8.
        assert_eq!(
            serde_json::to_value(SentVideo::planned_copy("dolby_vision", Some(8), None))
                .expect("serialize"),
            json!({
                "action": {"value": "copy", "basis": "planned"},
                "dynamic_range": {"value": "dolby_vision", "basis": "planned"},
                "dolby_vision_profile": {"value": 8, "basis": "planned"},
            })
        );
        // Dolby Vision stripped to its HDR10 base: no profile survives.
        assert_eq!(
            serde_json::to_value(SentVideo::planned_copy("hdr10", None, None)).expect("serialize"),
            json!({
                "action": {"value": "copy", "basis": "planned"},
                "dynamic_range": {"value": "hdr10", "basis": "planned"},
            })
        );
        // An HDR10+ title copied: the range is HDR10, and its dynamic
        // metadata rides on it unchanged.
        assert_eq!(
            serde_json::to_value(SentVideo::planned_copy(
                "hdr10",
                None,
                Some(super::super::hdr10plus_rows::Hdr10PlusDelivered::Copied)
            ))
            .expect("serialize"),
            json!({
                "action": {"value": "copy", "basis": "planned"},
                "dynamic_range": {"value": "hdr10", "basis": "planned"},
                "hdr10plus": {"value": "copied", "basis": "planned"},
            })
        );
    }

    #[test]
    fn a_description_round_trips_through_a_relay() {
        let mut sent = SentStream::new(SentSessionKind::LiveTv, "cap", Packaging::Hls);
        sent.container = Some(Reading::planned(SentContainer::Mpegts));
        sent.video = Some(SentVideo {
            codec: Some(Reading::planned("h264".into())),
            width: Some(Reading::sampled(1280)),
            height: Some(Reading::sampled(720)),
            frame_rate: SentFrameRate::new(60_000, 1001).map(Reading::planned),
            ..SentVideo::action(Reading::planned(TrackAction::Encode))
        });
        let text = serde_json::to_string(&sent).expect("serialize");
        assert_eq!(
            serde_json::from_str::<SentStream>(&text).expect("deserialize"),
            sent
        );
        assert!(SentFrameRate::new(0, 1).is_none());
    }
}
