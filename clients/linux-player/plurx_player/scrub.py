"""The picture over the seek bar while the viewer scrubs.

The server publishes evenly spaced tiles, many to a JPEG sheet
(docs/server/SCRUB-PREVIEWS.md). mpv draws a picture over the video only from
raw BGRA, so one short run of the same mpv turns a sheet into that. The
controls script then draws one tile straight out of the file.

Nothing here is part of a seek: the controls show the time at once, and the
picture joins it when its sheet is here. One sheet is made at a time, for the
place the viewer is at by then.
"""

import contextlib
import os
import re
import subprocess
from concurrent.futures import Future
from threading import Thread

from .mpv import MpvError, loader_environment

PROPERTY = "user-data/cinema-scrub"
MAX_SHEET_BYTES = 8 << 20
# A sheet is about 6 MB once decoded.
SHEETS_KEPT = 4
RETRY_S = 10.0
# An unfinished set grows while the server works on it.
REFRESH_S = 15.0
DECODE_TIMEOUT_S = 10


def usable(manifest):
    """The manifest's numbers, or None when there is nothing to draw from."""
    if not isinstance(manifest, dict):
        return None
    limits = {"interval_ms": 3_600_000, "tile_width": 4096, "tile_height": 4096, "columns": 16,
              "rows": 16, "tile_count": 100_000, "ready_tiles": 100_000}
    for name, limit in limits.items():
        value = manifest.get(name)
        if not isinstance(value, int) or isinstance(value, bool) or not 0 < value <= limit:
            return None
    if manifest["ready_tiles"] > manifest["tile_count"]:
        return None
    if not re.fullmatch("[0-9a-f]{16}", str(manifest.get("generation"))):
        return None
    return {name: manifest[name] for name in (*limits, "generation")}


def decode(binary, jpeg, raw):
    """One JPEG file to raw BGRA, by the mpv that will draw it."""
    subprocess.run([binary, "--no-config", "--no-terminal", "--audio=no", "--vf=format=bgra",
                    "--ovc=rawvideo", "--of=rawvideo", f"--o={raw}", jpeg],
                   check=True, timeout=DECODE_TIMEOUT_S, stdin=subprocess.DEVNULL,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=loader_environment())


def discard(path):
    """Remove a sheet nobody draws from any more. Never worth an error."""
    if path:
        with contextlib.suppress(OSError):
            os.unlink(path)


class ScrubPreviews:
    def __init__(self, http, mpv, file_id, clock, log):
        self.http, self.mpv, self.clock, self.log = http, mpv, clock, log
        self.base = f"/api/v1/files/{file_id}/scrub-previews"
        self.manifest = None
        self.sheets = {}  # index -> file, least recently wanted first
        self.failed = {}
        self.wanted = None
        self.asked_at = None
        self.job = None  # (what, generation, index, Future)
        self.opened = False
        # Two players of one file in a row share the directory, not the files.
        self.prefix = f"scrub-{os.urandom(4).hex()}"
        self.scrubbing = False  # since the manifest was last asked for

    def open(self):
        """After the first picture. Asking also tells the server someone is watching."""
        if not self.opened:
            self.opened = True
            self._publish()

    def want(self, value):
        """The controls need this sheet for the place the viewer is at. -1 is a
        place without one, and anything else says the viewer let go."""
        try:
            self.wanted = int(value)
        except (TypeError, ValueError):
            self.wanted = None
            return
        self.scrubbing = True
        if self.wanted in self.sheets:
            self.sheets[self.wanted] = self.sheets.pop(self.wanted)

    def observe(self):
        """One pass of the player's loop: take what is finished, start what is due."""
        if not self.opened:
            return
        if self.job is not None:
            if not self.job[-1].done():
                return
            what, generation, index, result = self.job
            self.job = None
            if what == "manifest":
                self._adopt(result.result())
            elif self.manifest and self.manifest["generation"] == generation:
                self._keep(index, result.result())
            else:
                discard(result.result())
        now = self.clock()
        complete = self.manifest and self.manifest["ready_tiles"] >= self.manifest["tile_count"]
        if not complete and (self.asked_at is None or self.scrubbing and now - self.asked_at >= REFRESH_S):
            self.asked_at, self.scrubbing = now, False
            self._start("manifest", None, None, self._read_manifest)
        elif self.manifest and self._due(self.wanted, now):
            generation, index = self.manifest["generation"], self.wanted
            self._start("sheet", generation, index, lambda: self._read_sheet(generation, index))

    def close(self):
        """Take the picture down and remove its files, also one still being made."""
        try:
            self.mpv.set(PROPERTY, {})
        except MpvError:
            pass  # mpv has gone, and the picture with it
        self.opened = False
        for raw in self.sheets.values():
            discard(raw)
        self.sheets = {}
        if self.job is not None and self.job[0] == "sheet":
            self.job[-1].add_done_callback(lambda made: discard(made.result()))
        self.job = None

    def _due(self, index, now):
        if index is None or index in self.sheets:
            return False
        per_sheet = self.manifest["columns"] * self.manifest["rows"]
        if not 0 <= index * per_sheet < self.manifest["ready_tiles"]:
            return False
        return now - self.failed.get(index, now - RETRY_S) >= RETRY_S

    def _start(self, what, generation, index, work):
        result = Future()
        self.job = (what, generation, index, result)

        def run():
            try:
                result.set_result(work())
            except Exception as error:  # a reply cut short is one of many ways; all mean no picture
                self.log(f"scrub preview {what}: {error}")
                result.set_result(None)

        Thread(target=run, name="scrub-preview", daemon=True).start()

    def _read_manifest(self):
        status, body = self.http.request("GET", self.base, timeout=5)
        return usable(body) if status == 200 else None

    def _read_sheet(self, generation, index):
        body = self.http.read_file(f"{self.base}/{generation}/{index}", MAX_SHEET_BYTES)
        if body is None:
            return None
        # The player's own runtime directory, removed when it closes.
        raw = os.path.join(os.path.dirname(self.mpv.socket_path), f"{self.prefix}-{generation}-{index}.bgra")
        jpeg = raw + ".jpg"
        try:
            with open(jpeg, "wb") as handle:
                handle.write(body)
            decode(self.mpv.binary, jpeg, raw)
            size = os.path.getsize(raw)
        except Exception:
            discard(raw)
            raise
        finally:
            discard(jpeg)
        # mpv reads tiles by position in this file, so its size must be the sheet's.
        wide = self.manifest["tile_width"] * self.manifest["columns"]
        high = self.manifest["tile_height"] * self.manifest["rows"]
        if size != wide * high * 4:
            discard(raw)
            return None
        return raw

    def _adopt(self, manifest):
        if manifest is None or manifest == self.manifest:
            return
        if self.manifest and self.manifest["generation"] != manifest["generation"]:
            for raw in self.sheets.values():
                discard(raw)
            self.sheets, self.failed = {}, {}
        self.manifest = manifest
        self._publish()

    def _keep(self, index, raw):
        if raw is None:
            self.failed[index] = self.clock()
            return
        self.sheets[index] = raw
        dropped = self.sheets.pop(next(iter(self.sheets))) if len(self.sheets) > SHEETS_KEPT else None
        self._publish()
        discard(dropped)  # mpv copies a tile when it draws it

    def _publish(self):
        value = dict(self.manifest or {})
        if value:
            value["sheets"] = {str(index): raw for index, raw in self.sheets.items()}
        try:
            self.mpv.set(PROPERTY, value)
        except MpvError as error:
            self.log(f"scrub preview: {error}")
