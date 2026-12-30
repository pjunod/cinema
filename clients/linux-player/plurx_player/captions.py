"""Fetch a text caption track for mpv without making mpv, or the player, wait.

The server may have to read the whole film before it can serve a track it has
not served before, which can take minutes. mpv answers nothing else on the
player's control socket while it opens a caption file, so it is only ever given
one that is already on this machine.
"""

import os
import uuid
from concurrent.futures import Future
from threading import Thread

from .api import NotReady

MAX_BYTES = 16 * 1024 * 1024
# One question to the server. It keeps preparing the track after a client gives
# up, so asking again picks up where it has got to.
ASK_TIMEOUT_S = 30


class CaptionFiles:
    def __init__(self, http, mpv, clock, log):
        self.http, self.mpv, self.clock, self.log = http, mpv, clock, log
        self.prefix = f"captions-{uuid.uuid4().hex[:8]}"
        self.files = {}  # source track index -> local file, kept across reloads of the film
        self.refused = set()
        self.job = None
        self.ask_at = {}
        self.stream = 0

    def new_stream(self):
        """Forget refusals, also one still on its way: a new stream may ask again."""
        self.stream += 1
        self.refused.clear()

    def get(self, index, path):
        """The track's local file, or None while it is on its way or when it is refused."""
        self._collect()
        if index not in self.files and index not in self.refused and self.job is None \
                and self.clock() >= self.ask_at.get(index, 0):
            self._start(index, path)
            self._collect()
        return self.files.get(index)

    def _collect(self):
        if self.job is None or not self.job[1].done():
            return
        (index, result, stream), self.job = self.job, None
        try:
            local = result.result()
        except NotReady as wait:
            self.ask_at[index] = self.clock() + wait.retry_after
            return
        except Exception as error:  # every other failure means this track cannot be shown
            self.log(f"captions: {error}")
            local = None
        if local is None:
            if stream == self.stream:
                self.refused.add(index)
        else:
            self.files[index] = local

    def _start(self, index, path):
        result = Future()
        self.job = (index, result, self.stream)

        def run():
            try:
                result.set_result(self._read(index, path))
            except Exception as error:
                result.set_exception(error)

        Thread(target=run, name="captions", daemon=True).start()

    def _read(self, index, path):
        body = self.http.poll_file(path, MAX_BYTES, ASK_TIMEOUT_S)
        if body is None:
            return None
        # The player's own runtime directory, removed when it closes.
        local = os.path.join(os.path.dirname(self.mpv.socket_path), f"{self.prefix}-{index}.vtt")
        with open(local, "wb") as handle:
            handle.write(body)
        return local
