"""What the current audio output accepts, read from the PipeWire graph.

The player claims passthrough, and gives mpv ``audio-spdif``, for exactly
the encoded formats the current default sink accepts. Two measured facts
make that a correctness rule rather than a preference
(rog_audio docs/MEDIA_AUDIO.md, section 14.3):

* WirePlumber links an encoded stream to another sink that accepts it when
  the default sink does not, so asking for more than the route takes would
  move the sound to a different device than the one the viewer chose.
* mpv on PipeWire does not fall back to decoding when no sink accepts the
  stream: playback is silent and the file ends.

Reads only: ``pw-dump`` once, or ``pw-dump --monitor`` to follow changes.
Without PipeWire the answer is "no encoded formats", which keeps the
decode-everything claims the player made before.
"""

import json
import subprocess
import threading

# PipeWire IEC958 codec names -> (plurx codec, mpv --audio-spdif name).
CODECS = {
    "AC3": ("ac3", "ac3"),
    "EAC3": ("eac3", "eac3"),
    "DTS": ("dts", "dts"),
    # DTS-HD passes DTS-HD MA and DTS:X; plurx names every DTS track "dts".
    "DTS-HD": ("dts", "dts-hd"),
    "TrueHD": ("truehd", "truehd"),
}
SPDIF_ORDER = ("ac3", "eac3", "dts", "dts-hd", "truehd")
# IEC 61937 frame rates a sink takes for each family (the server checks a
# source's rate against them; encoded audio is 32-48 kHz at the source).
PASSTHROUGH_RATES_HZ = [32000, 44100, 48000]


class Route:
    """The default sink's abilities: PCM channels and encoded formats."""

    def __init__(self, sink=None, pcm_channels=None, encoded=()):
        self.sink = sink
        self.pcm_channels = pcm_channels
        self.encoded = tuple(c for c in encoded if c in CODECS)

    def __eq__(self, other):
        return isinstance(other, Route) and (self.sink, self.pcm_channels, self.encoded) == \
            (other.sink, other.pcm_channels, other.encoded)

    def __repr__(self):
        return f"Route({self.sink!r}, {self.pcm_channels!r}, {self.encoded!r})"

    @property
    def passthrough_codecs(self):
        """plurx codec names the route can take as bitstreams."""
        return sorted({CODECS[c][0] for c in self.encoded})

    @property
    def mpv_audio_spdif(self):
        """The value for mpv's audio-spdif: empty means decode everything."""
        names = {CODECS[c][1] for c in self.encoded}
        if "dts-hd" in names:
            names.add("dts")  # mpv's DTS-HD output also carries plain DTS.
        return ",".join(n for n in SPDIF_ORDER if n in names)

    @property
    def passthrough_channels(self):
        """Channels a bitstream route carries: 8 for HBR codecs, else 2."""
        return 8 if {"TrueHD", "DTS-HD"} & set(self.encoded) else 2


NO_ROUTE = Route()


def _props(obj):
    return (obj.get("info") or {}).get("props") or {}


def _choices(value):
    if isinstance(value, dict):
        return list(dict.fromkeys(v for k, v in value.items() if k == "default" or k.startswith("alt")))
    if isinstance(value, list):
        return value
    return [value]


def default_sink_name(objects):
    for obj in objects:
        props = obj.get("props") or _props(obj)
        if obj.get("type") != "PipeWire:Interface:Metadata" or props.get("metadata.name") != "default":
            continue
        for entry in obj.get("metadata") or []:
            if entry.get("key") != "default.audio.sink":
                continue
            value = entry.get("value")
            if isinstance(value, str):
                try:
                    value = json.loads(value)
                except ValueError:
                    return value
            return value.get("name") if isinstance(value, dict) else None
    return None


def route_from_dump(objects):
    """The current default sink's Route from a list of pw-dump objects."""
    name = default_sink_name(objects)
    for obj in objects:
        props = _props(obj)
        if obj.get("type") != "PipeWire:Interface:Node" or props.get("media.class") != "Audio/Sink" \
                or props.get("node.name") != name:
            continue
        channels = None
        encoded = []
        for fmt in ((obj.get("info") or {}).get("params") or {}).get("EnumFormat") or []:
            if fmt.get("mediaSubtype") == "raw" and channels is None:
                counts = [c for c in _choices(fmt.get("channels")) if isinstance(c, int)]
                channels = max(counts) if counts else None
            elif fmt.get("mediaSubtype") == "iec958":
                encoded += [c for c in _choices(fmt.get("iec958Codec")) if c != "PCM" and c not in encoded]
        return Route(name, channels, encoded)
    return NO_ROUTE


def read_route(pw_dump="pw-dump", run=subprocess.run):
    """The route now; NO_ROUTE when PipeWire cannot be read."""
    try:
        proc = run([pw_dump, "--no-colors"], capture_output=True, text=True, timeout=10, check=False)
    except (OSError, subprocess.TimeoutExpired):
        return NO_ROUTE
    if proc.returncode != 0:
        return NO_ROUTE
    try:
        return route_from_dump(json.loads(proc.stdout))
    except (ValueError, AttributeError, TypeError):
        return NO_ROUTE


def _merge(old, new):
    """pw-dump --monitor sends only changed fields of an object."""
    if old is None:
        return new
    merged = dict(old)
    for key, value in new.items():
        if key == "info" and isinstance(value, dict) and isinstance(old.get("info"), dict):
            info = dict(old["info"])
            for k, v in value.items():
                if k == "params" and isinstance(v, dict) and isinstance(info.get("params"), dict):
                    info["params"] = {**info["params"], **v}
                else:
                    info[k] = v
            merged["info"] = info
        else:
            merged[key] = value
    return merged


class RouteMonitor:
    """Follows the route with ``pw-dump --monitor`` and reports changes.

    ``on_change(route)`` runs on the monitor's thread for every new answer.
    ``current`` is always the latest answer.
    """

    def __init__(self, on_change, pw_dump="pw-dump", popen=subprocess.Popen, run=subprocess.run):
        self.on_change = on_change
        self.current = NO_ROUTE
        self._pw_dump = pw_dump
        self._popen = popen
        self._run_once = run
        self._proc = None
        self._thread = None

    def start(self):
        """Read the route now, then follow it. False when it cannot be followed."""
        self.current = read_route(self._pw_dump, self._run_once)
        try:
            self._proc = self._popen([self._pw_dump, "--monitor", "--no-colors"],
                                     stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        except OSError:
            return False
        self._thread = threading.Thread(target=self._run, name="audio-route", daemon=True)
        self._thread.start()
        return True

    def _run(self):
        decoder = json.JSONDecoder()
        state = {}
        buffer = ""
        for line in iter(self._proc.stdout.readline, ""):
            buffer += line
            while True:
                text = buffer.lstrip()
                if not text:
                    buffer = ""
                    break
                try:
                    update, end = decoder.raw_decode(text)
                except ValueError:
                    break
                buffer = text[end:]
                for obj in update if isinstance(update, list) else [update]:
                    if not isinstance(obj, dict) or "id" not in obj:
                        continue
                    if obj.get("info") is None and "metadata" not in obj:
                        state.pop(obj["id"], None)
                    else:
                        state[obj["id"]] = _merge(state.get(obj["id"]), obj)
                route = route_from_dump(list(state.values()))
                if route != self.current:
                    self.current = route
                    self.on_change(route)

    def stop(self):
        if self._proc is not None and self._proc.poll() is None:
            self._proc.terminate()
            try:
                self._proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self._proc.kill()
                self._proc.wait()
        if self._thread is not None:
            self._thread.join(timeout=5)
