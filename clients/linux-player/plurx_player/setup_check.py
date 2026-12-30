"""Local checks use Cinema's renderer, isolated config, route policy and IPC.

Nothing on this path redeems a handoff or changes playback preferences. Only
closed vocabularies and bounded measurements cross into the results preview.
"""
from dataclasses import dataclass, field
from pathlib import Path
import tempfile
import textwrap

from .audio_route import SPDIF_ORDER
from .presentation import native_frame
from .mpv import MINIMUM_MPV, Mpv, MpvError, MpvTooOld, audio_driver_for, pipewire_output, resolve_renderer

MEDIA = Path(__file__).resolve().parent / "checks"
UNKNOWN = "unknown"
ROUTE_CHANGED = "Output changed. Restore or select the intended output and retry from the beginning."


@dataclass(frozen=True)
class Check:
    file: str
    name: str
    prompt: str
    match: str
    miss: str
    advice: str
    audio: bool = False


CHECKS = (
    Check("stereo.flac", "Stereo · FLAC",
          "Start at low volume. After three quiet seconds, listen for left, then right.",
          "Heard left then right", "Missing or swapped sound",
          "Check the selected sound output, mute and left/right balance.", True),
    Check("surround.m4a", "Surround · E-AC-3 5.1",
          "Start at low volume. After three quiet seconds, listen clockwise from front left. "
          "Left, centre, right, right surround, left surround, then low bass. This clip has no Atmos objects.",
          "Heard all six in order", "Missing, mixed or misplaced sound",
          "Check the receiver input and speaker layout. Try stereo to isolate the route.", True),
    Check("six.flac", "Surround · FLAC 5.1",
          "Start at low volume. After three quiet seconds, listen for left, centre, right, "
          "right surround, left surround, then low bass.",
          "Heard all six in order", "Missing, mixed or misplaced sound",
          "Check that the selected output and receiver accept six PCM channels.", True),
    Check("eight.flac", "Surround · FLAC 7.1",
          "Start at low volume. After three quiet seconds, listen for left, centre, right, "
          "right side, right rear, left rear, left side, then low bass.",
          "Heard all eight in order", "Missing, mixed or misplaced sound",
          "Check side and rear speaker assignments and try the six-channel clip.", True),
    Check("levels.mp4", "SDR · black, ramp and clipping",
          "Look for six steps out of black above a smooth ramp and six steps up to white below it.",
          "Saw the steps and smooth ramp", "Merged steps or banding",
          "Match video range at the source and display. Disable dynamic contrast and retry."),
    Check("alignment.mp4", "SDR · colour and alignment",
          "Look for red, green and blue from left to right. Check for square cells and all four white edges.",
          "Saw correct colours and edges", "Tint, distortion or missing edges",
          "Turn off overscan and check the display aspect ratio."),
    Check("peak.mp4", "HDR · PQ grey windows",
          "Look for six distinct windows from 100 through 200, 400, 600, 1000 and 2000 nits in the source. "
          "Tone mapping can merge them. A visual check cannot measure peak luminance.",
          "Saw six windows", "Some windows merged",
          "Check desktop HDR and the display picture mode. Use a meter for actual levels."),
    Check("residual.mp4", "Dolby Vision · full enhancement layer",
          "Look for a bright plus on grey. The base picture is flat. Only the enhancement layer contains "
          "the plus. Ignore the TV mode badge.",
          "Saw the plus", "No plus visible",
          "Check native Profile 7 support and layer composition in Playback info. A DV mode alone is insufficient."),
)


def known(value, choices):
    return value if value in choices else UNKNOWN


def number(value, limit):
    return value if type(value) is int and 0 < value <= limit else UNKNOWN


def advertised(route, native):
    rates = [f"{name} {hz} Hz" for name, hz in route.encoded_rates
             if name in SPDIF_ORDER
             and number(hz, 768000) != UNKNOWN]
    return (f"Default sink PCM channels {number(route.pcm_channels, 64)}, "
            f"IEC carriers {', '.join(rates) or 'unreported'}. "
            f"Native DV build marker {'present' if native else 'unconfirmed'}.")


def properties(mpv, name):
    data = mpv.get(name)
    return data if isinstance(data, dict) else {}


def output(mpv, audio):
    """A player observation never establishes the signal at the other end of the link."""
    if audio:
        ao = known(mpv.get("current-ao"), ("pipewire", "pulse", "alsa", "jack", "null"))
        params = properties(mpv, "audio-out-params")
        fmt = known(params.get("format"), ("u8", "s16", "s32", "float", "double", "s16p", "s32p",
                                           "floatp", "doublep", "spdif-ac3", "spdif-eac3",
                                           "spdif-dts", "spdif-dts-hd", "spdif-truehd"))
        channels = number(params.get("channel-count"), 64)
        rate = number(params.get("samplerate"), 768000)
        if ao == fmt == channels == rate == UNKNOWN:
            return UNKNOWN
        if fmt.startswith("spdif-"):
            return f"{ao} · encoded {fmt} · {channels} carrier channels · {rate} Hz"
        sample = f"PCM {fmt}" if fmt != UNKNOWN else UNKNOWN
        return f"{ao} · {sample} · {channels} output channels · {rate} Hz"
    vo = known(mpv.get("current-vo"), ("gpu-next", "gpu", "null"))
    target = properties(mpv, "video-target-params")
    gamma = known(target.get("gamma"), ("pq", "hlg", "bt.1886", "srgb", "gamma2.2", "gamma2.4"))
    gamut = known(target.get("primaries"), ("bt.709", "bt.2020", "display-p3", "dci-p3"))
    native = properties(mpv, "native-dovi-target-state")
    dv = properties(mpv, "video-params").get("colormatrix") == "dolbyvision"
    details = f"{vo} · target {gamma} {gamut}"
    native = native_frame(native) if dv else {}
    if not native and vo == gamma == gamut == UNKNOWN:
        return UNKNOWN
    if native:
        composed = native.get("enhancement-layer-composed")
        nlq = native.get("enhancement-layer-nlq-active")
        mapped = native.get("physical-mapped")
        if type(mapped) is bool:
            details += " · physical mapping applied" if mapped else " · physical mapping skipped"
        elif native["active"]:
            details += " · native DV active"
        if type(composed) is bool:
            details += " · layer composed" if composed else " · layer composition unconfirmed"
        if composed is True and type(nlq) is bool:
            details += " · residual enabled" if nlq else " · residual disabled"
    return details


@dataclass
class Result:
    check: Check
    advertised: str = UNKNOWN
    player: str = UNKNOWN
    transmitted: str = "unmeasured"
    viewer: str = "unanswered"
    failure: str = ""
    trace: list = field(default_factory=list)
    device_unresolved: bool = False

    def summary(self):
        lines = [self.check.name, f"Advertised — {self.advertised}", f"Player — {self.player}",
                 f"Transmitted — {self.transmitted}", f"Viewer — {self.viewer}"]
        if self.device_unresolved:
            lines.append("Automatic or unavailable audio device · continuity unverified.")
        if self.check.file == "residual.mp4":
            lines.append("Source — Profile 7 with RPU metadata. Display metadata use is unmeasured.")
        if self.failure:
            lines.append(self.failure)
        elif self.viewer == self.check.miss:
            lines.append(self.check.advice)
        if self.trace:
            lines.append("Mode history — " + " → ".join(self.trace))
        return "\n".join(lines)


def observe(mpv, routes, route, result, deps, trace):
    """Reject observed route changes. Never include device identifiers in a result."""
    check = result.check
    mpv.command("observe_property", 1, "eof-reached")
    mpv.set("audio-spdif", route.mpv_audio_spdif)
    mpv.set("start", "0")
    mpv.set("speed", 1.0)
    mpv.set("pause", False)
    if not check.audio:
        mpv.set("fullscreen", True)
    mpv.command("loadfile", str(MEDIA / check.file), "replace")
    started = False
    displays = None
    device = None
    deadline = deps.clock() + 45
    while deps.clock() < deadline and not mpv.closed:
        finished = False
        for event in mpv.events():
            kind = event.get("event")
            if started and kind == "seek":
                return "Playback jumped. Retry without seeking to check the entire clip."
            if kind == "end-file":
                if event.get("reason") != "eof":
                    return "Playback interrupted. Check the selected output and retry."
                finished = True
            if kind == "playback-restart" and not started:
                started = True
                displays = mpv.get("display-names")
                if check.audio:
                    device = mpv.get("audio-device")
                    result.device_unresolved = not isinstance(device, str) or device in ("", "auto")
                    mpv.command("observe_property", 2, "audio-device")
                    mpv.osd(textwrap.fill(check.prompt, 46), 12000)
            if started and check.audio and kind == "property-change" and event.get("name") == "audio-device":
                if event.get("data") != device:
                    return ROUTE_CHANGED
            if kind == "property-change" and event.get("name") == "eof-reached" and event.get("data") is True:
                finished = True
        if (routes.current is not route or (started and mpv.get("display-names") != displays)
                or (started and check.audio and mpv.get("audio-device") != device)):
            return ROUTE_CHANGED
        if started and not finished:
            current = output(mpv, check.audio)
            if trace and current != result.player:
                result.trace = (result.trace + [current])[-6:]
            result.player = current
        if finished and started:
            if result.player == UNKNOWN:
                return "No output samples. Retry from the start."
            return ""
        deps.sleep(0.2)
    return "Check interrupted. Close other players and try again."


def play(check, binary_override, config, runtime_base, deps, trace):
    result = Result(check)
    routes = deps.audio_routes()
    try:
        binary, native = resolve_renderer(binary_override)
        if not binary:
            result.failure = "Install mpv and retry."
            return result
        routes.start()
        route = routes.current
        result.advertised = advertised(route, native)
        with tempfile.TemporaryDirectory(prefix="check-", dir=runtime_base) as directory:
            # The same first driver playback uses, so the check observes its path.
            mpv = Mpv(binary, str(Path(directory) / "ipc"), title=check.name, config_dir=str(config / "mpv"),
                      audio_driver=audio_driver_for(route, pipewire_output(binary)))
            try:
                mpv.start()
                result.failure = observe(mpv, routes, route, result, deps, trace)
            finally:
                mpv.quit()
    except MpvTooOld as error:
        # The version only: the summary can be exported, and a path is private.
        major, minor = error.release
        floor = ".".join(map(str, MINIMUM_MPV))
        result.failure = (f"This mpv is {major}.{minor}; Cinema needs mpv {floor} or newer. "
                          f"Install mpv {floor} or newer, or point --mpv or PLURX_PLAYER_MPV at one.")
    except (OSError, MpvError):
        result.failure = "Cinema could not play this clip. Check mpv and the chosen output, then retry."
    finally:
        routes.stop()
    return result
