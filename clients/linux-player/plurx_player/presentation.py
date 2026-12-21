"""One read-only snapshot from a running Cinema player, on explicit request.

Keep the probe out of the launcher and render loop. mpv can answer VO queries
on its video thread. A pass history has no frame IDs or presentation timestamps.
"""

import argparse
import json
import math
import os
from pathlib import Path
import re
import socket
import struct
import time


CONTROLS = "user-data/cinema-controls"
PROPERTIES = (
    CONTROLS, "mpv-version", "hwdec-current", "hwdec-interop", "current-vo",
    "current-gpu-context", "display-names", "display-fps", "display-sync-active",
    "estimated-display-fps", "frame-drop-count", "decoder-frame-drop-count",
    "mistimed-frame-count", "vo-delayed-frame-count", "paused-for-cache", "pause",
    "seeking", "native-dovi-target-state", "native-dovi-import-state", "vo-passes", CONTROLS,
)
LAYER_PATHS = ("hwdec", "upload", "failed", "none")


def _uint(value):
    return value if type(value) is int and value >= 0 else None


def _bool(value):
    return value if type(value) is bool else None


def _rate(value):
    return value if type(value) in (int, float) and 0 < value < math.inf else None


def _label(value):
    if isinstance(value, str) and 0 < len(value) <= 128 and value.isprintable() and "://" not in value:
        return value
    return None


def _pass_times(item):
    """Nearest ranks within one pass only. Keep positions, omit free-form shader descriptions."""
    if not isinstance(item, dict):
        return None
    samples = item.get("samples")
    if (not isinstance(samples, list) or not samples or _uint(item.get("count")) != len(samples)
            or any(_uint(n) is None for n in samples)):
        return None
    ordered = sorted(samples)
    return {"samples": len(samples), "last_ns": _uint(item.get("last")),
            "p95_ns": ordered[math.ceil(0.95 * len(samples)) - 1],
            "p99_ns": ordered[math.ceil(0.99 * len(samples)) - 1]}


def _passes(value):
    return [_pass_times(item) for item in value] if isinstance(value, list) and value else None


def _layer(state, prefix):
    path = state.get(f"{prefix}-path")
    if path not in LAYER_PATHS:
        return None
    present = path != "none"
    mapped = path in ("hwdec", "upload")
    return {"path": path,
            "hwdec": _label(state.get(f"{prefix}-hwdec")) if path == "hwdec" else None,
            # Whether the interop actually mapped the surface; an attached enhancement
            # layer the renderer did not compose is never acquired.
            "acquired": _bool(state.get(f"{prefix}-acquired")) if path == "hwdec" else None,
            "source_format": _label(state.get(f"{prefix}-source-format")) if present else None,
            "source_subformat": _label(state.get(f"{prefix}-source-subformat")) if present else None,
            "mapped_format": _label(state.get(f"{prefix}-mapped-format")) if mapped else None,
            "width": _uint(state.get(f"{prefix}-width")) if mapped else None,
            "height": _uint(state.get(f"{prefix}-height")) if mapped else None}


def renderer_import(state):
    """How each layer of the frame presented by the last successful render
    reached the renderer, and monotonic render counters. A hwdec path is a
    mapping, not proof that no later pass copies the picture; difference
    counters only within one generation."""
    if not isinstance(state, dict) or _uint(state.get("generation")) is None:
        return None
    return {"generation": state["generation"],
            "renders": _uint(state.get("renders")),
            "composed_fresh": _uint(state.get("composed-fresh")),
            "composed_reused": _uint(state.get("composed-reused")),
            "base": _layer(state, "base"),
            "enhancement": _layer(state, "enhancement")}


def native_frame(state):
    """Older renderers only attest composition on an active physical target."""
    if not isinstance(state, dict) or type(state.get("active")) is not bool:
        return {}
    generation = _uint(state.get("generation"))
    if generation is None or generation >= 2**63:
        return {}
    if not state["active"] and state.get("physical-mapped") is not False:
        return {}
    return state


def observations(props):
    sync = _bool(props.get("display-sync-active"))
    outputs = props.get("display-names")
    native = native_frame(props.get("native-dovi-target-state"))
    passes = props.get("vo-passes")
    if not isinstance(passes, dict):
        passes = {}
    composed = _bool(native.get("enhancement-layer-composed"))
    layers = renderer_import(props.get("native-dovi-import-state"))
    counted = bool(layers) and None not in (layers["renders"], layers["composed_fresh"],
                                            layers["composed_reused"])
    return {
        "mpv": _label(props.get("mpv-version")),
        "decoder_api": _label(props.get("hwdec-current")),
        "loaded_interop": _label(props.get("hwdec-interop")),
        "vo": _label(props.get("current-vo")),
        "gpu_context": _label(props.get("current-gpu-context")),
        "outputs": outputs if isinstance(outputs, list) and outputs and all(map(_label, outputs)) else None,
        "display_hz": _rate(props.get("display-fps")),
        "display_sync": sync,
        "estimated_display_hz": _rate(props.get("estimated-display-fps")) if sync else None,
        "vo_drops": _uint(props.get("frame-drop-count")),
        "decoder_drops": _uint(props.get("decoder-frame-drop-count")),
        "sync_mistimed": _uint(props.get("mistimed-frame-count")) if sync else None,
        "estimated_delayed": _uint(props.get("vo-delayed-frame-count")) if sync else None,
        "paused_for_cache": _bool(props.get("paused-for-cache")),
        "paused": _bool(props.get("pause")),
        "seeking": _bool(props.get("seeking")),
        "native_generation": native.get("generation"),
        "physical_mapped": _bool(native.get("physical-mapped")),
        "el_composed": composed,
        "el_nlq_active": _bool(native.get("enhancement-layer-nlq-active")) if composed else None,
        "vo_pass_history": {kind: _passes(passes.get(kind)) for kind in ("fresh", "redraw")},
        "renderer_import": layers,
        # An API, a DRM client, a composition level or a VO delay estimate
        # cannot witness any of these. Require renderer/compositor evidence.
        # A mapping path is not a direct import; only the renderer's counters
        # witness composition.
        "unmeasured": ["decoder_device", "renderer_device", "base_direct_import",
                       "enhancement_direct_import", "plane_layouts", "modifiers",
                       *(() if counted else ("composition_count",)),
                       "flips", "missed_refreshes", "gpu_frame_time",
                       "presented_frame_time", "per_process_power"],
    }


def _drm_client(text):
    fields = {}
    for line in text.splitlines():
        key, _, value = line.partition(":")
        fields[key] = value.strip()
    driver = fields.get("drm-driver", "")
    client = fields.get("drm-client-id", "")
    if not re.fullmatch(r"[\w.-]+", driver) or not re.fullmatch(r"[0-9]+", client):
        return None
    pci = fields.get("drm-pdev")
    if pci is not None and not re.fullmatch(r"[0-9a-fA-F]{4}:[0-9a-fA-F]{2}:[0-9a-fA-F]{2}\.[0-7]", pci):
        return None
    engines, resident = {}, {}
    for key, value in fields.items():
        match = re.fullmatch(r"drm-engine-([\w.-]+)", key)
        if match and re.fullmatch(r"[0-9]+\s+ns", value):
            engines[match[1]] = int(value.split()[0])
        match = re.fullmatch(r"drm-resident-([\w.-]+)", key)
        size = re.fullmatch(r"([0-9]+)(?:\s+(KiB|MiB))?", value)
        if match and size:
            resident[match[1]] = int(size[1]) * {None: 1, "KiB": 1024, "MiB": 1048576}[size[2]]
    return {"driver": driver, "pci": pci, "client": int(client),
            "engine_busy_ns": engines or None, "resident_bytes": resident or None}


def _read_sysfs(path):
    try:
        return path.read_text(encoding="ascii").strip()
    except (OSError, UnicodeError):
        return None


def device_stats(clients, pci_root=Path("/sys/bus/pci/devices")):
    """Power belongs to the whole device. Do not poll sleeping GPUs or sum sensors."""
    devices = []
    for address in sorted({c["pci"] for c in clients or () if c["pci"]}):
        device = pci_root / address
        state = _read_sysfs(device / "power/runtime_status")
        sensors = {}
        if state == "active":
            for path in device.glob("hwmon/hwmon*/power*_*"):
                if not re.fullmatch(r"power[0-9]+_(input|average)", path.name):
                    continue
                value = _read_sysfs(path)
                if value and re.fullmatch(r"[0-9]+", value):
                    sensors[f"{path.parent.name}/{path.name}"] = int(value)
        devices.append({"pci": address, "runtime_status": _label(state),
                        "driver_module_version": _label(_read_sysfs(device / "driver/module/version")),
                        "device_power_uw": sensors or None})
    return devices or None


def process_stats(proc):
    """Linux DRM fdinfo is optional. Never sum clients, engines or shared regions."""
    result = {"rss_kib": None, "drm_clients": None}
    if proc is None:
        return result
    try:
        status = (proc / "status").read_text(errors="replace")
        rss = re.search(r"^VmRSS:\s+(\d+) kB$", status, re.MULTILINE)
        if rss:
            result["rss_kib"] = int(rss[1])
        clients = {}
        for fd in (proc / "fd").iterdir():
            try:
                if not str(fd.readlink()).startswith("/dev/dri/"):
                    continue
                record = _drm_client((proc / "fdinfo" / fd.name).read_text(errors="replace"))
            except OSError:  # A descriptor can close during enumeration.
                continue
            if record:
                clients[(record["pci"], record["client"])] = record
        result["drm_clients"] = list(clients.values()) or None
    except OSError:
        pass
    return result


def _read_properties(sock, stream, properties, start):
    pending = dict(enumerate(properties, start))
    sock.sendall(b"".join(
        (json.dumps({"command": ["get_property", name], "request_id": i}) + "\n").encode()
        for i, name in pending.items()))
    props = {}
    # Bound the response including interleaved events on a busy socket.
    remaining = 1024 * 1024
    while pending:
        line = stream.readline(remaining)
        remaining -= len(line)
        if not line.endswith(b"\n"):
            raise ValueError("incomplete mpv reply")
        reply = json.loads(line)
        if not isinstance(reply, dict):
            raise ValueError("invalid mpv reply")
        if "event" in reply:
            if reply["event"] in ("start-file", "end-file", "seek", "video-reconfig", "shutdown"):
                raise ValueError("playback changed during snapshot")
            continue
        index = _uint(reply.get("request_id"))
        if index not in pending:
            raise ValueError("unexpected mpv reply")
        name = pending.pop(index)
        props[name] = reply.get("data") if reply.get("error") == "success" else None
    return props


def _sample(sock, stream, proc):
    # Bracket Linux process and sensor reads as well as the mpv observations.
    # If auto-hide fires during either, it is a mixed sample.
    props = _read_properties(sock, stream, PROPERTIES[:-1], 1)
    result = observations(props)
    result.update(process_stats(proc))
    result["kernel_release"] = os.uname().release if proc else None
    result["devices"] = device_stats(result.get("drm_clients"))
    before = props[CONTROLS]
    after = _read_properties(sock, stream, [CONTROLS], len(PROPERTIES))[CONTROLS]
    stable = (isinstance(before, dict) and isinstance(after, dict)
              and _uint(before.get("transition")) is not None
              and before["transition"] == _uint(after.get("transition"))
              and before.get("shown") is after.get("shown"))
    result["controls_shown"] = _bool(before.get("shown")) if stable else None
    return result


def snapshot(path):
    # One independent, short-lived IPC connection. No launcher event backlog,
    # subscriptions, log capture or polling when this command isn't running.
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.settimeout(3)
        sock.connect(path)
        proc = None
        if hasattr(socket, "SO_PEERCRED"):
            pid, _, _ = struct.unpack("iII", sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
            proc = Path("/proc") / str(pid)
        started = time.monotonic_ns()
        with sock.makefile("rb") as stream:
            result = _sample(sock, stream, proc)
        result["sample_start_ns"] = started
        result["sample_duration_ns"] = time.monotonic_ns() - started
        return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("socket", help="private mpv.sock of the running Cinema instance")
    args = parser.parse_args()
    try:
        print(json.dumps(snapshot(args.socket), allow_nan=False))
    except (OSError, ValueError) as error:
        parser.exit(1, f"Presentation snapshot unavailable ({type(error).__name__}).\n")


if __name__ == "__main__":
    main()
