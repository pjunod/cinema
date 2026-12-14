"""Read the default PipeWire sink for mpv's local audio-spdif option.

Read ``pw-dump`` once or follow changes with ``pw-dump --monitor``. With no
PipeWire route, the empty codec list makes mpv decode to PCM.
"""

import json
import subprocess
import threading

# PipeWire IEC958 codec names mapped to mpv's audio-spdif values.
CODECS = {
    "AC3": "ac3",
    "EAC3": "eac3",
    "DTS": "dts",
    "DTS-HD": "dts-hd",
    "TrueHD": "truehd",
    "MPEG2-AAC": "aac",
    "MPEG": "mp3",
}
SPDIF_ORDER = ("ac3", "eac3", "dts", "dts-hd", "truehd", "aac", "mp3")
ROG_SPEAKER_SINK = "rog_audio_speaker_sink"


class Route:
    """The default sink's abilities: PCM channels and encoded formats."""

    def __init__(self, sink=None, pcm_channels=None, encoded=(), encoded_rates=(), speaker_atmos_sink=None):
        self.sink = sink
        self.speaker_atmos_sink = speaker_atmos_sink
        self.pcm_channels = pcm_channels
        self.encoded = tuple(c for c in encoded if c in CODECS)
        self.encoded_rates = tuple(sorted(set(encoded_rates)))

    def __eq__(self, other):
        return isinstance(other, Route) and (
            self.sink, self.pcm_channels, self.encoded, self.encoded_rates, self.speaker_atmos_sink
        ) == (
            other.sink, other.pcm_channels, other.encoded, other.encoded_rates, other.speaker_atmos_sink
        )

    def __repr__(self):
        return f"Route({self.sink!r}, {self.pcm_channels!r}, {self.encoded!r})"

    @property
    def mpv_audio_spdif(self):
        """The value for mpv's audio-spdif: empty means decode everything."""
        names = {CODECS[c] for c in self.encoded}
        if "dts-hd" in names:
            names.add("dts")  # mpv's DTS-HD output also carries plain DTS.
        return ",".join(n for n in SPDIF_ORDER if n in names)


NO_ROUTE = Route()


def _props(obj):
    return (obj.get("info") or {}).get("props") or {}


def _choices(value):
    if isinstance(value, dict):
        return list(dict.fromkeys(v for k, v in value.items() if k == "default" or k.startswith("alt")))
    if isinstance(value, list):
        return value
    return [value]


def _carrier_rates(value):
    rates = [rate for rate in _choices(value) if type(rate) is int and rate > 0]
    if isinstance(value, dict):
        minimum, maximum = value.get("min"), value.get("max")
        step = value.get("step", 1)
        if type(minimum) is int and type(maximum) is int and type(step) is int and minimum > 0 and step > 0:
            # Cinema negotiates 48 kHz carriers and 192 kHz HBR carriers.
            rates.extend(rate for rate in (48000, 192000)
                         if minimum <= rate <= maximum and (rate - minimum) % step == 0)
    return rates


def _default_metadata(obj):
    props = obj.get("props") or _props(obj)
    return obj.get("type") == "PipeWire:Interface:Metadata" and props.get("metadata.name") == "default"


def _sink_key(entry):
    return entry.get("subject", 0) == 0 and entry.get("key") == "default.audio.sink"


def default_sink_name(objects):
    for obj in objects:
        if not _default_metadata(obj):
            continue
        for entry in obj.get("metadata") or []:
            if not _sink_key(entry):
                continue
            value = entry.get("value")
            if isinstance(value, str):
                try:
                    value = json.loads(value)
                except ValueError:
                    return value
            return value.get("name") if isinstance(value, dict) else None
    return None


def active_builtin_speakers(objects, props):
    name = props.get("node.name")
    if not isinstance(name, str) or not name.startswith("alsa_output.pci-") or not name.endswith(".analog-stereo"):
        return False
    device, profile_device = props.get("device.id"), props.get("card.profile.device")
    if type(device) is not int or type(profile_device) is not int:
        return False
    for obj in objects:
        if obj.get("type") != "PipeWire:Interface:Device" or obj.get("id") != device:
            continue
        routes = ((obj.get("info") or {}).get("params") or {}).get("Route") or []
        return any(route.get("device") == profile_device and route.get("direction") == "Output"
                   and route.get("name") == "analog-output-speaker" for route in routes)
    return False


def tuned_speaker_sink_for_default(objects, props):
    """Recognize the onboard speaker port even when the virtual sink is default."""
    sinks = [_props(node) for node in objects if node.get("type") == "PipeWire:Interface:Node"
             and _props(node).get("media.class") == "Audio/Sink"]
    if not any(sink.get("node.name") == ROG_SPEAKER_SINK for sink in sinks):
        return None
    if props.get("node.name") != ROG_SPEAKER_SINK:
        return ROG_SPEAKER_SINK if active_builtin_speakers(objects, props) else None
    physical = [sink for sink in sinks if active_builtin_speakers(objects, sink)]
    return ROG_SPEAKER_SINK if len(physical) == 1 else None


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
        encoded_rates = []
        for fmt in ((obj.get("info") or {}).get("params") or {}).get("EnumFormat") or []:
            if fmt.get("mediaSubtype") == "raw":
                counts = [c for c in _choices(fmt.get("channels")) if type(c) is int and c > 0]
                if counts:
                    channels = max(channels or 0, max(counts))
            elif fmt.get("mediaSubtype") == "iec958":
                formats = [codec for codec in _choices(fmt.get("iec958Codec")) if codec in CODECS]
                encoded += [codec for codec in formats if codec not in encoded]
                rates = _carrier_rates(fmt.get("rate"))
                encoded_rates.extend((CODECS[codec], rate) for codec in formats for rate in rates)
        return Route(name, channels, encoded, encoded_rates, tuned_speaker_sink_for_default(objects, props))
    return NO_ROUTE


def _snapshot(pw_dump, run, timeout=10):
    proc = run([pw_dump, "--no-colors"], capture_output=True, text=True, timeout=timeout, check=False)
    return json.loads(proc.stdout) if proc.returncode == 0 else []


def read_route(pw_dump="pw-dump", run=subprocess.run):
    """The route now, or NO_ROUTE when PipeWire cannot be read."""
    try:
        return route_from_dump(_snapshot(pw_dump, run))
    except (OSError, subprocess.TimeoutExpired, ValueError, AttributeError, TypeError):
        return NO_ROUTE


def _frames(stream):
    """Decode each monitor array or object once, including pretty-printed dumps."""
    parts = []
    depth = 0
    quoted = escaped = False
    for line in iter(stream.readline, ""):
        start = 0
        for i, char in enumerate(line):
            if escaped:
                escaped = False
            elif quoted and char == "\\":
                escaped = True
            elif char == '"':
                quoted = not quoted
            elif not quoted:
                if char in "[{":
                    depth += 1
                elif char in "]}":
                    depth -= 1
                    if depth == 0:
                        parts.append(line[start:i + 1])
                        yield json.loads("".join(parts))
                        parts.clear()
                        start = i + 1
        if line[start:].strip():
            parts.append(line[start:])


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
        self._stopping = threading.Event()

    def start(self):
        """Read the route now, then follow it. False when it cannot be followed."""
        self._stopping.clear()
        self.current = read_route(self._pw_dump, self._run_once)
        try:
            self._proc = self._popen([self._pw_dump, "--monitor", "--no-colors"],
                                     stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        except OSError:
            self.current = NO_ROUTE
            return False
        self._thread = threading.Thread(target=self._run, name="audio-route", daemon=True)
        self._thread.start()
        return True

    def _publish(self, route):
        if route != self.current:
            self.current = route
            self.on_change(route)

    def _update(self, old, obj):
        merged = _merge(old, obj)
        if old is None or "metadata" not in obj or not _default_metadata(merged):
            return merged
        # Monitor metadata is a delta. Opening a stream can report only its
        # target, and a deletion can arrive as an empty list with no key.
        # Resolve ambiguous updates from the same metadata object's snapshot.
        if not any(map(_sink_key, obj.get("metadata") or [])):
            try:
                snapshot = _snapshot(self._pw_dump, self._run_once, timeout=2)
                merged["metadata"] = next((x.get("metadata") for x in snapshot
                                           if x.get("id") == obj["id"] and _default_metadata(x)), [])
            except (OSError, subprocess.TimeoutExpired, ValueError, AttributeError, TypeError):
                # Fail closed, but keep following subsequent monitor events.
                merged["metadata"] = []
        return merged

    def _run(self):
        state = {}
        try:
            for update in _frames(self._proc.stdout):
                for obj in update if isinstance(update, list) else [update]:
                    if self._stopping.is_set():
                        return
                    if not isinstance(obj, dict) or "id" not in obj:
                        continue
                    if obj.get("info") is None and "metadata" not in obj:
                        state.pop(obj["id"], None)
                    else:
                        state[obj["id"]] = self._update(state.get(obj["id"]), obj)
                # stop() can race a one-shot snapshot. Discard its result
                # and any remaining events buffered by the monitor.
                if self._stopping.is_set():
                    return
                self._publish(route_from_dump(list(state.values())))
        except (OSError, ValueError, AttributeError, TypeError):
            # The last route is no longer trustworthy if monitoring fails.
            pass
        finally:
            self._publish(NO_ROUTE)

    def stop(self):
        self._stopping.set()
        if self._proc is not None and self._proc.poll() is None:
            self._proc.terminate()
            try:
                self._proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self._proc.kill()
                self._proc.wait()
        if self._thread is not None and self._thread.ident is not None:
            self._thread.join(timeout=5)
