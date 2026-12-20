"""The capabilities document plurx Player sends (caps v2).

Field names are crates/plurx-core/src/playback/caps.rs `DeviceCaps`; the
shape follows the Apple template (clients/apple/Sources/Caps.swift) except
where docs/clients/LINUX-PLAYER-PLAN.md section 3.2 says otherwise:

* Native Dolby Vision profiles 5, 7 and 8 are claimed only when the selected
  renderer reports the compiled ``native-dovi-api-1`` capability. Otherwise
  Dolby Vision is converted by the server to the existing HDR10 route.
* ``display`` carries no ``max_nits``: on the preserved route the player maps
  locally at the compositor's target, so the server never display-targets
  this client, and a guessed peak would be an over-claim.
* Audio decoders describe mpv. Every renderer snapshots the active
  PipeWire output route when it requests a playback session, and replaces
  the session when a new route changes this document (playback.py
  ``route_reopen_action``).
* ``audio_sinks`` is the versioned (``audio_sink_version`` 2) claim: mpv
  decodes every listed codec, nothing is offloaded, passthrough is the IEC
  carrier decision, and objects are never claimed because a PipeWire IEC
  carrier says nothing about whether the receiver renders them.
  ``max_channels`` is the output route's channel count; the evidence's
  ``decode_max_channels`` is what mpv decodes whatever that route is, so on
  stereo speakers the server still sends the surround layout and mpv folds
  it, as it does on a direct play.
  ``hls_audio_sinks`` keeps its unversioned shape, which caps.rs requires.
* no subtitle overlays in v1; text subtitles load as sidecar tracks.
"""

PRESENT = ["sdr", "pq", "hlg"]
AUDIO_CODECS = ["aac", "ac3", "eac3", "alac", "mp3", "opus", "flac", "vorbis", "truehd", "dts"]
# Rates mpv's decoder and resampler reproduce on any PipeWire sink.
SAMPLE_RATES_HZ = [32000, 44100, 48000, 88200, 96000, 176400, 192000]
# mpv can fold 7.1 to stereo. A larger PCM device or an IEC carrier
# cannot make MP3 or AC-3 carry more than stereo or 5.1 respectively.
CODEC_CHANNEL_LIMITS = {"mp3": 2, "ac3": 6}
MUXED_AUDIO_ENTRIES = {"truehd": "mlpa", "dts": "mp4a.A9"}
# mpv ad_spdif sends these 48 kHz sources over 192 kHz IEC carriers.
# PipeWire advertises the carrier rate, while the server needs the source rate.
IEC_RATE_FOR_48K = {"eac3": 192000, "truehd": 192000, "dts-hd": 192000}
# PipeWire's generic DTS-HD carrier does not establish the MA profile.
MUXED_AUDIO_CARRIERS = ("truehd", "dts")
# caps.rs `DeviceCaps::AUDIO_SINK_EVIDENCE_VERSION`.
AUDIO_SINK_VERSION = 2
CONTAINERS = ["mkv", "mp4", "webm", "mov", "m4v", "ts", "m4a", "m4b", "mp3", "aac",
              "flac", "ogg", "opus", "wav"]


def control_capabilities(native_dovi=False):
    """The `capabilities` object of a playback-control exchange.

    crates/plurxd-playback/src/playback_control.rs `DynamicCapabilities`. The server
    requires it on an exchange's first sequence and refuses the exchange
    without it, so it is sent on every exchange. No dual-player preparation:
    the launcher drives one mpv.
    """
    return {"platform": "linux", "max_height": 2160, "codecs": ["h264", "hevc", "av1"],
            "dynamic_ranges": ["sdr", "hdr10", "hlg"] + (["dolby_vision"] if native_dovi else []),
            "dual_player_preparation": False}


def device_caps(build, native_dovi=False, split_truehd=False, route=None, dolby_vision_mode=None):
    # Report only encoded formats advertised at the session's start.
    carrier_rates = route.encoded_rates if route else ()
    encoded_48k = {codec for codec, rate in carrier_rates
                   if rate == IEC_RATE_FOR_48K.get(codec, 48000)}
    pcm_channels = min(16, route.pcm_channels or 2) if route else 2
    transports = ["progressive", "hls", "hls-split-av-v1"]
    muxed_audio = {}
    if split_truehd:
        muxed_audio = {
            "hls_audio_sample_entries": list(MUXED_AUDIO_ENTRIES.values()),
            "hls_audio_sinks": [
                {"codec": source, "max_channels": min(8, route.pcm_channels),
                 "passthrough": True, "sample_rates_hz": [48000]}
                for source in MUXED_AUDIO_CARRIERS
                if route and route.pcm_channels and source in encoded_48k
            ],
        }
    return {
        "v": 2,
        "client": {"kind": "linux-player", "build": build[:48],
                   "ua": f"plurx-player/{build} (Linux; mpv)"[:160]},
        "video": [
            {"codec": "hevc", "profiles": ["main", "main10"], "max_height": 2160,
             "present": list(PRESENT), "dv_profiles": [5, 7, 8] if native_dovi else []},
            {"codec": "h264", "profiles": [], "present": list(PRESENT)},
            {"codec": "av1", "profiles": ["main"], "present": list(PRESENT)},
        ],
        "audio": list(AUDIO_CODECS),
        "audio_sinks": [
            {"codec": codec, "max_channels": min(CODEC_CHANNEL_LIMITS.get(codec, 16),
                                                  8 if codec in encoded_48k else pcm_channels),
             "passthrough": codec in encoded_48k,
             "sample_rates_hz": [48000] if codec in encoded_48k else list(SAMPLE_RATES_HZ),
             "evidence": {"decode": True, "offload": False, "passthrough": codec in encoded_48k,
                          "objects": False, "decode_max_channels": CODEC_CHANNEL_LIMITS.get(codec, 8)}}
            for codec in AUDIO_CODECS
        ],
        "audio_sink_version": AUDIO_SINK_VERSION,
        "containers": list(CONTAINERS),
        "transports": transports,
        "progressive_hevc_sample_entries": ["hvc1"],
        "hls_hevc_sample_entries": ["hvc1", "hev1"],
        **({"hls_truehd_sample_entry": "mlpa"} if split_truehd else {}),
        **muxed_audio,
        "subtitle_overlays": [],
        "dv_transport": "hls",
        # "lldv": the player maps Dolby Vision itself for a television that
        # takes low-latency Dolby Vision over HDMI (tv_route.py). Diagnostic
        # for the server (caps.rs DisplayCaps); the claim is unchanged,
        # because the player maps as it does on the desktop.
        "display": {"hdr": True, "dolby_vision": native_dovi,
                    **({"dolby_vision_mode": dolby_vision_mode} if native_dovi and dolby_vision_mode else {})},
    }
