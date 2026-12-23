"""Summarize a single Wayland client's WAYLAND_DEBUG=client trace on stdin.

Offline only. Do not log raw messages (titles and other private data). A
feedback object describes a surface commit, not a decoded frame or GPU pass.
"""

from collections import Counter, defaultdict
from dataclasses import dataclass, field
import json
import math
import re
import sys


# Both old (@) and current (#) libwayland object notation. Ignore timestamps
# in the log prefix. Only presented() carries the presentation timestamp.
MESSAGE = re.compile(
    r"^\s*\[[\d.: ]+\]\s*(?:\{[^}]*\}\s*)?(?:->\s*)?"
    r"(wp_presentation(?:_feedback)?|wl_surface|wl_buffer|wl_output|"
    r"zwp_linux_buffer_params_v1)[#@](\d+)\.(\w+)\(([^()]*)\)\s*$")
HW_CLOCK, HW_COMPLETION, ZERO_COPY = 2, 4, 8
IMPLICIT = 0x00ffffffffffffff


def _uints(args, size):
    fields = args.split(", ")
    if len(fields) != size or not all(re.fullmatch(r"[0-9]{1,10}", s) for s in fields):
        return None
    values = tuple(map(int, fields))
    return values if max(values) < 1 << 32 else None


def _layout(args, planes):
    dimensions = _uints(args, 4)
    if (not dimensions or not all(dimensions[:2]) or not planes
            or sorted(planes) != list(range(len(planes)))):
        return None
    return (*dimensions, tuple(planes[i] for i in range(len(planes))))


def _describe(layout, count):
    width, height, fourcc, flags, planes = layout
    return {"width": width, "height": height, "fourcc": fourcc, "flags": flags,
            "presented": count, "planes": [
                {"offset": offset, "stride": stride,
                 "modifier": None if mod == IMPLICIT else f"0x{mod:016x}"}
                for offset, stride, mod in planes]}


class _Buffers:
    """Track only client output buffers. Source layers are upstream of Wayland."""

    def __init__(self):
        self.planes = {}
        self.creating = {}
        self.buffers = {}

    def params(self, obj, method, args):
        if method == "add":
            _, _, fields = args.partition(", ")
            values = _uints(fields, 5)
            planes = self.planes.setdefault(obj, {})
            if planes is None:
                return
            if not values or values[0] in planes or values[0] > 3:
                self.planes[obj] = None
                return
            index, offset, stride, hi, lo = values
            planes[index] = (offset, stride, hi << 32 | lo)
        elif method == "create":
            self.creating[obj] = _layout(args, self.planes.pop(obj, None))
        elif method in ("create_immed", "created"):
            buffer, _, fields = args.partition(", ")
            match = re.fullmatch(r"new id wl_buffer[#@](\d+)", buffer)
            if match:
                self.buffers[int(match[1])] = (self.creating.pop(obj, None) if method == "created"
                                                else _layout(fields, self.planes.pop(obj, None)))
        elif method in ("destroy", "failed"):
            self.planes.pop(obj, None)
            self.creating.pop(obj, None)


@dataclass
class _Commit:
    layout: tuple | None = None
    # Multiple feedback requests can refer to the same commit.
    requested: bool = False
    serial: int | None = None
    done: bool = False


@dataclass
class _Surface:
    pending: _Commit = field(default_factory=_Commit)
    serial: int = 0
    submitted: int = 0
    presented: int = 0
    discarded: int = 0
    hardware: int = 0
    zero_copy: int = 0
    intervals: list = field(default_factory=list)
    previous: tuple | None = None
    outputs: set = field(default_factory=set)
    layouts: Counter = field(default_factory=Counter)

    def finish(self, commit, outputs, method, args):
        if commit.serial is None or commit.done:
            return
        # A malformed callback consumes its own feedback object only. Another
        # request for the same commit can still deliver a valid observation.
        if method == "discarded":
            if not args:
                commit.done = True
                self.discarded += 1
            return
        values = _uints(args, 7)
        if not values or values[2] >= 1_000_000_000:
            return
        commit.done = True
        hi, lo, ns, _, _, _, flags = values
        self.presented += 1
        self.outputs.update(obj for obj, _ in outputs)
        self.hardware += bool(flags & HW_COMPLETION)
        self.zero_copy += bool(flags & ZERO_COPY)
        if commit.layout:
            self.layouts[commit.layout] += 1
        # Require both hardware signals and the same sync output. A retrace
        # gap is not a missed deadline (24 fps on 60 Hz, VRR, pause, etc.).
        if not (flags & HW_CLOCK and flags & HW_COMPLETION and outputs):
            self.previous = None
            return
        timestamp = (hi << 32 | lo) * 1_000_000_000 + ns
        if (self.previous and self.previous[0] == outputs and timestamp > self.previous[1]
                and self.previous[2] + 1 == commit.serial):
            self.intervals.append(timestamp - self.previous[1])
        self.previous = outputs, timestamp, commit.serial

    def summary(self):
        intervals = sorted(self.intervals)
        return {
            "feedback_commits": self.submitted, "presented": self.presented,
            "discarded": self.discarded, "unresolved": self.submitted - self.presented - self.discarded,
            "hardware_completions": self.hardware, "zero_copy_presentations": self.zero_copy,
            "sync_output_ids": sorted(self.outputs) or None,
            "hardware_intervals": len(intervals),
            "p95_interval_ns": intervals[math.ceil(.95 * len(intervals)) - 1] if intervals else None,
            "p99_interval_ns": intervals[math.ceil(.99 * len(intervals)) - 1] if intervals else None,
            "output_dmabufs": [_describe(k, v) for k, v in self.layouts.items()] or None,
        }


def summarize(lines):
    buffers = _Buffers()
    surfaces = defaultdict(_Surface)
    completed = []
    feedback = {}
    output_generation = Counter()
    for line in lines:
        message = MESSAGE.match(line)
        if not message:
            continue
        interface, obj, method, args = message.groups()
        obj = int(obj)
        if interface == "zwp_linux_buffer_params_v1":
            buffers.params(obj, method, args)
        elif interface == "wl_buffer" and method == "destroy":
            buffers.buffers.pop(obj, None)
        elif interface == "wp_presentation" and method == "feedback":
            match = re.fullmatch(r"wl_surface[#@](\d+), new id wp_presentation_feedback[#@](\d+)", args)
            if match:
                surface = surfaces[int(match[1])]
                surface.pending.requested = True
                feedback[int(match[2])] = (surface, surface.pending, set())
        elif interface == "wl_surface":
            surface = surfaces[obj]
            if method == "attach":
                match = re.match(r"wl_buffer[#@](\d+),", args)
                surface.pending.layout = buffers.buffers.get(int(match[1])) if match else None
            elif method == "commit":
                surface.serial += 1
                if surface.pending.requested:
                    surface.pending.serial = surface.serial
                    surface.submitted += 1
                surface.pending = _Commit()
            elif method == "destroy":
                completed.append((obj, surfaces.pop(obj)))
        elif interface == "wl_output" and method == "release":
            # Feedback already in flight retains the generation it saw at
            # sync_output, even if presented arrives after this ID is reused.
            output_generation[obj] += 1
        elif interface == "wp_presentation_feedback" and obj in feedback:
            surface, commit, outputs = feedback[obj]
            if method == "sync_output":
                match = re.fullmatch(r"wl_output[#@](\d+)", args)
                if match:
                    output = int(match[1])
                    outputs.add((output, output_generation[output]))
            elif method in ("presented", "discarded"):
                del feedback[obj]
                surface.finish(commit, outputs, method, args)
    completed.extend(surfaces.items())
    return {"surfaces": [dict(surface=obj, **s.summary()) for obj, s in completed if s.submitted] or None,
            "unmeasured": ["missed_deadlines", "decoder_layer_imports", "gpu_frame_time", "composition_count"]}


if __name__ == "__main__":
    print(json.dumps(summarize(sys.stdin)))
