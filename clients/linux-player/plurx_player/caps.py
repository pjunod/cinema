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
* Audio decoders describe mpv. Scoped Cinema also snapshots the active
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
# Layouts up to 7.1 are what mpv decodes and folds to the output for every
# listed codec (TrueHD, DTS-HD MA and FLAC end there).
DECODE_MAX_CHANNELS = 8
MUXED_AUDIO_ENTRIES = {"truehd": "mlpa", "dts": "mp4a.A9"}
# These are source rates, qualified by the matching PipeWire IEC carrier.
MUXED_AUDIO_CARRIERS = (("truehd", "truehd", 192000), ("dts", "dts", 48000),
                        ("dts-hd-ma", "dts-hd", 192000))
# caps.rs `DeviceCaps::AUDIO_SINK_EVIDENCE_VERSION`.
AUDIO_SINK_VERSION = 2
CONTAINERS = ["mkv", "mp4", "webm", "mov", "m4v", "ts", "m4a", "m4b", "mp3", "aac",
              "flac", "ogg", "opus", "wav"]


def control_capabilities(native_dovi=False):
    """The `capabilities` object of a playback-control exchange.

    crates/plurxd/src/playback_control.rs `DynamicCapabilities`. The server
    requires it on an exchange's first sequence and refuses the exchange
    without it, so it is sent on every exchange. No dual-player preparation:
    the launcher drives one mpv.
    """
    return {"platform": "linux", "max_height": 2160, "codecs": ["h264", "hevc", "av1"],
            "dynamic_ranges": ["sdr", "hdr10", "hlg"] + (["dolby_vision"] if native_dovi else []),
            "dual_player_preparation": False}


def device_caps(build, native_dovi=False, split_truehd=False, route=None):
    # Report only encoded formats advertised at the session's start.
    carrier_rates = route.encoded_rates if route else ()
    encoded_48k = {codec for codec, rate in carrier_rates if rate == 48000}
    pcm_channels = 8
    transports = ["progressive", "hls", "hls-split-av-v1"]
    muxed_audio = {}
    if split_truehd:
        pcm_channels = min(16, route.pcm_channels or 2) if route else 2
        # mpv sends 48 kHz TrueHD in an eight-channel IEC carrier at 192 kHz.
        encoded_48k.discard("truehd")
        if ("truehd", 192000) in carrier_rates:
            encoded_48k.add("truehd")
        muxed_audio = {
            "hls_audio_sample_entries": list(MUXED_AUDIO_ENTRIES.values()),
            "hls_audio_sinks": [
                {"codec": source, "max_channels": min(8, route.pcm_channels),
                 "passthrough": True, "sample_rates_hz": [48000]}
                for source, carrier, rate in MUXED_AUDIO_CARRIERS
                if route and route.pcm_channels and (carrier, rate) in carrier_rates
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
            {"codec": codec, "max_channels": 8 if codec in encoded_48k else pcm_channels,
             "passthrough": codec in encoded_48k,
             "sample_rates_hz": [48000] if codec in encoded_48k else list(SAMPLE_RATES_HZ),
             "evidence": {"decode": True, "offload": False, "passthrough": codec in encoded_48k,
                          "objects": False, "decode_max_channels": DECODE_MAX_CHANNELS}}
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
        "display": {"hdr": True, "dolby_vision": native_dovi},
    }
