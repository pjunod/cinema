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
* Audio claims describe mpv's decoders. PipeWire route changes affect only
  local output, so these claims remain stable for the playback session.
* no subtitle overlays in v1; text subtitles load as sidecar tracks.
"""

PRESENT = ["sdr", "pq", "hlg"]
AUDIO_CODECS = ["aac", "ac3", "eac3", "alac", "mp3", "opus", "flac", "vorbis", "truehd", "dts"]
# Rates mpv's decoder and resampler reproduce on any PipeWire sink.
SAMPLE_RATES_HZ = [32000, 44100, 48000, 88200, 96000, 176400, 192000]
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
    # A local decoder capability survives route changes. Report passthrough
    # only for the rate and codec actually advertised at this session's start.
    encoded_48k = {codec for codec, rate in route.encoded_rates if rate == 48000} if route else set()
    transports = ["progressive", "hls"]
    if split_truehd:
        transports.append("hls-split-av-v1")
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
            {"codec": codec, "max_channels": 8, "passthrough": codec in encoded_48k,
             "sample_rates_hz": [48000] if codec in encoded_48k else list(SAMPLE_RATES_HZ)}
            for codec in AUDIO_CODECS
        ],
        "containers": list(CONTAINERS),
        "transports": transports,
        "progressive_hevc_sample_entries": ["hvc1"],
        "hls_hevc_sample_entries": ["hvc1", "hev1"],
        **({"hls_truehd_sample_entry": "mlpa"} if split_truehd else {}),
        "subtitle_overlays": [],
        "dv_transport": "hls",
        "display": {"hdr": True, "dolby_vision": native_dovi},
    }
