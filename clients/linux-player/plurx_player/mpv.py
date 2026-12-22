"""mpv over its JSON IPC socket.

The socket lives in a private 0700 directory, and the handoff token never
appears on mpv's command line (which `ps` shows to every user): when a
route needs the bearer, it is set over this socket as an HTTP header field.
"""

import json
import os
from pathlib import Path
import queue
import re
import shutil
import socket
import subprocess
import threading
import time

DEFAULT_BINARY = "/usr/bin/mpv"
JELLYFIN_BINARY = "/usr/lib/plurx/cinema-jellyfin/mpv"
# Plan section 4.2: vo=gpu-next on Vulkan, which receives the compositor's
# preferred colour description through Wayland colour management and
# presents PQ, with libplacebo mapping.
VIDEO_ARGS = ["--vo=gpu-next", "--gpu-api=vulkan", "--hwdec=auto-safe",
              "--target-colorspace-hint=yes"]
# A live session's playlist is still growing, which mpv reads as unseekable;
# it is seekable within what it holds, and a seek past that is the
# launcher's to answer with a new session (Playback.on_seek).
SEEK_ARGS = ["--force-seekable=yes"]
# The player only opens plurx URLs from a server the user allowed; mpv's
# ytdl hook would otherwise run yt-dlp on any other URL it is handed.
SAFETY_ARGS = ["--ytdl=no"]
# The dynamic loader honours these before the system's own library paths (or
# injects code outright), so a stray value in the desktop session could make
# mpv load other libraries or anything else. mpv gets an
# environment without them.
LOADER_OVERRIDES = ("LD_LIBRARY_PATH", "LD_PRELOAD", "LD_AUDIT")
CLOSED = "__closed__"
# Seconds a television start may take to open its output (tv_route.py).
TV_OUTPUT_TIMEOUT = 10.0
CINEMA_SCRIPT = Path(__file__).resolve().parent / "scripts" / "cinema.lua"


class MpvError(Exception):
    pass


class MpvClosed(MpvError):
    """mpv's IPC connection has ended: mpv has exited or is exiting."""


class MpvTooOld(MpvError):
    """The renderer is a release without the properties Cinema relies on."""

    def __init__(self, message, release):
        super().__init__(message)
        self.release = release  # (major, minor), never a path


def resolve_binary(explicit=None):
    """Return the explicit override or the first usable default renderer."""
    return _resolve_binary(explicit)[0]


def _resolve_binary(explicit):
    for candidate in (explicit, os.environ.get("PLURX_PLAYER_MPV")):
        if candidate:
            return candidate, None
    if os.access(JELLYFIN_BINARY, os.X_OK):
        version = _probe_version(JELLYFIN_BINARY)
        if version is not None:
            return JELLYFIN_BINARY, version
    if os.access(DEFAULT_BINARY, os.X_OK):
        return DEFAULT_BINARY, None
    return shutil.which("mpv"), None


NATIVE_DOVI_FEATURE = "native-dovi-api-1"

# mpv 0.36 introduced the user-data/ properties that the launcher and the
# Cinema script share. Keep in step with debian/control's Depends.
MINIMUM_MPV = (0, 36)


def mpv_release(version):
    """(major, minor) from mpv's mpv-version, e.g. "mpv 0.35.1" or "mpv v0.40.0-1-gabc"."""
    match = re.search(r"\bv?(\d+)\.(\d+)", version) if isinstance(version, str) else None
    return (int(match.group(1)), int(match.group(2))) if match else None


def loader_environment():
    return {key: value for key, value in os.environ.items() if key not in LOADER_OVERRIDES}


def _probe_version(binary):
    try:
        version = subprocess.run([binary, "--no-config", "--version"],
                                 stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                 text=True, encoding="utf-8", errors="replace",
                                 env=loader_environment(), timeout=3, check=False)
    except (OSError, subprocess.TimeoutExpired):
        return None
    return version.stdout if version.returncode == 0 else None


def _native_dovi_feature(version):
    return any(NATIVE_DOVI_FEATURE in line.partition(":")[2].split()
               for line in (version or "").splitlines()
               if line.startswith("List of enabled features:"))


def pipewire_output(binary):
    """Whether this mpv build lists PipeWire audio output (mpv 0.35+ built with it)."""
    try:
        listing = subprocess.run([binary, "--no-config", "--ao=help"],
                                 stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                 text=True, encoding="utf-8", errors="replace",
                                 env=loader_environment(), timeout=3, check=False)
    except (OSError, subprocess.TimeoutExpired):
        return False
    return listing.returncode == 0 and any(line.split()[:1] == ["pipewire"]
                                           for line in listing.stdout.splitlines()[1:])


def audio_driver_for(route, pipewire):
    """mpv's ao for a route: PipeWire when PipeWire reports the route and mpv
    has that output, otherwise empty, which keeps mpv's own driver list.

    The claim's passthrough codecs (audio-spdif) and the speaker path name
    PipeWire sinks. Left to probe, an encoded stream whose PipeWire link was
    late moved to pulse with the same format and skipped mpv's PCM fallback.
    Pinning PipeWire without a route, or into an mpv without it, would be
    silent: mpv does not probe past a one-entry list.
    """
    return "pipewire" if pipewire and route.sink is not None else ""


def native_dovi_capable(binary):
    """Read the compiled renderer contract, even for an explicit override."""
    return _native_dovi_feature(_probe_version(binary))


def resolve_renderer(explicit=None):
    """Select the renderer and use its compatibility probe for Dolby Vision caps."""
    binary, version = _resolve_binary(explicit)
    if binary and version is None:
        version = _probe_version(binary)
    return binary, _native_dovi_feature(version)


class Mpv:
    def __init__(self, binary, socket_path, title="plurx Player", config_dir=None, audio_driver=None,
                 tv_route=None):
        self.binary = binary
        # A tv_route.TvRoute runs mpv under dv-hdmi-lease on the television;
        # the process this object holds is then the lease helper, which
        # stops mpv and restores the desktop when it is stopped.
        self.tv_route = tv_route
        # mpv's first audio output (see audio_driver_for); playback follows
        # the route by setting the ao property afterwards. None or empty
        # lets mpv probe its own list.
        self.audio_driver = audio_driver
        # plurx Player's own mpv configuration directory instead of the
        # user's ~/.config/mpv: a stray vo= or tone-mapping= there would
        # silently defeat the mapping. Cinema supplies the on-screen controls;
        # every option below is on the command line, which
        # wins over anything in this directory.
        self.config_dir = config_dir
        self.socket_path = socket_path
        self.title = title
        self.proc = None
        self._sock = None
        self._send_lock = threading.Lock()
        self._replies = {}
        self._reply_ready = threading.Condition()
        self._next_id = 0
        self._events = queue.Queue()
        self.closed = False

    def args(self):
        # Keep the window alive at EOF: the launcher owns next-episode transitions.
        config = [f"--config-dir={self.config_dir}"] if self.config_dir else []
        audio = [f"--ao={self.audio_driver}"] if self.audio_driver else []
        args = [self.binary, *config, *audio, "--idle=yes", "--keep-open=yes", "--force-window=yes", "--no-terminal",
                f"--input-ipc-server={self.socket_path}", f"--title={self.title}",
                *VIDEO_ARGS, *SEEK_ARGS, *SAFETY_ARGS,
                "--osc=no", f"--script={CINEMA_SCRIPT}"]
        if self.tv_route is not None:
            from .tv_route import wrap
            args = wrap(args, self.tv_route)
        return args

    def start(self, connect_timeout=15.0):
        env = loader_environment()
        self.proc = subprocess.Popen(self.args(), stdin=subprocess.DEVNULL, env=env)
        deadline = time.monotonic() + connect_timeout
        while True:
            if self.proc.poll() is not None:
                raise MpvError(f"mpv exited with status {self.proc.returncode} before it was ready")
            try:
                sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                sock.connect(self.socket_path)
                break
            except OSError:
                sock.close()
                if time.monotonic() > deadline:
                    self.kill()
                    raise MpvError("mpv did not open its IPC socket") from None
                time.sleep(0.02)
        self._sock = sock
        threading.Thread(target=self._read, name="mpv-ipc", daemon=True).start()
        self._require_release()
        if self.tv_route is not None:
            self._require_output()

    def _require_output(self):
        """On the television, a good start is one whose video output opened.

        mpv answers IPC before --force-window=immediate opens the output, and
        exits when it cannot; until then current-vo is empty.
        """
        deadline = time.monotonic() + TV_OUTPUT_TIMEOUT
        while True:
            if self.closed or self.proc.poll() is not None:
                self.kill()
                raise MpvError("mpv could not open the television output")
            if self.get("current-vo"):
                return
            if time.monotonic() > deadline:
                self.kill()
                raise MpvError("mpv did not open the television output in time")
            time.sleep(0.05)

    def _require_release(self):
        """Refuse an mpv without the user-data properties Cinema talks through.

        The package depends on mpv 0.36, but a checkout run or an explicit
        --mpv/PLURX_PLAYER_MPV renderer can still be older: without this, every
        play fails later with "set_property: property not found".
        """
        version = self.get("mpv-version")
        if version is None and (self.closed or self.proc.poll() is not None):
            self.kill()
            raise MpvError(f"mpv exited with status {self.proc.returncode} before it was ready")
        release = mpv_release(version)
        if release is not None and release < MINIMUM_MPV:
            self.kill()
            floor = f"{MINIMUM_MPV[0]}.{MINIMUM_MPV[1]}"
            # The Jellyfin companion runs the system mpv with its own FFmpeg,
            # so only a newer mpv (or pointing --mpv at one) helps.
            raise MpvTooOld(f"{self.binary} is {version}; plurx Player needs mpv {floor} or newer. "
                            f"Install mpv {floor} or newer, or point --mpv or PLURX_PLAYER_MPV at one.",
                            release)

    def _read(self):
        buffer = b""
        try:
            while True:
                chunk = self._sock.recv(65536)
                if not chunk:
                    break
                buffer += chunk
                while b"\n" in buffer:
                    line, buffer = buffer.split(b"\n", 1)
                    if line.strip():
                        self._dispatch(line)
        except OSError:
            pass
        finally:
            with self._reply_ready:
                self.closed = True
                self._reply_ready.notify_all()
            self._events.put({"event": CLOSED})

    def _dispatch(self, line):
        try:
            message = json.loads(line)
        except ValueError:
            return
        if not isinstance(message, dict):
            return
        if "event" in message:
            self._events.put(message)
        elif "request_id" in message:
            with self._reply_ready:
                self._replies[message["request_id"]] = message
                self._reply_ready.notify_all()

    def command(self, *args, timeout=5.0):
        if self.closed or self._sock is None:
            raise MpvClosed("mpv is not running")
        with self._send_lock:
            self._next_id += 1
            request_id = self._next_id
            payload = json.dumps({"command": list(args), "request_id": request_id}) + "\n"
            try:
                self._sock.sendall(payload.encode("utf-8"))
            except OSError as error:
                raise MpvClosed(f"mpv IPC write failed: {error}") from None
        deadline = time.monotonic() + timeout
        with self._reply_ready:
            while request_id not in self._replies:
                remaining = deadline - time.monotonic()
                if self.closed:
                    raise MpvClosed("mpv closed")
                if remaining <= 0:
                    raise MpvError(f"mpv did not answer {args[0]}")
                self._reply_ready.wait(remaining)
            reply = self._replies.pop(request_id)
        if reply.get("error") != "success":
            raise MpvError(f"{args[0]}: {reply.get('error')}")
        return reply.get("data")

    def get(self, name, default=None):
        try:
            value = self.command("get_property", name)
        except MpvError:
            return default
        return default if value is None else value

    def set(self, name, value):
        return self.command("set_property", name, value)

    def events(self):
        drained = []
        while True:
            try:
                drained.append(self._events.get_nowait())
            except queue.Empty:
                return drained

    def osd(self, text, duration_ms):
        try:
            self.command("show-text", text, int(duration_ms))
        except MpvError:
            pass

    def exit_status(self, timeout=5.0):
        """The status of an mpv that is on its way out, or None if it stays."""
        if self.proc is None:
            return None
        try:
            # The lease helper restores the desktop between mpv's exit and its own.
            return self.proc.wait(timeout=timeout + (15 if self.tv_route is not None else 0))
        except subprocess.TimeoutExpired:
            return None

    def quit(self, timeout=5.0):
        if self.proc is None:
            return
        if self._sock is None:
            self.kill()  # never connected: nothing to ask, nothing to wait for
            return
        if self.proc.poll() is None and not self.closed:
            try:
                self.command("quit", timeout=2.0)
            except MpvError:
                pass
        if self.exit_status(timeout) is None:
            self.kill()
        self._close_socket()

    def kill(self):
        if self.proc is not None and self.proc.poll() is None:
            self.proc.terminate()
            try:
                # The lease helper stops mpv (up to 3 s), clears the vendor
                # InfoFrame and restores the desktop before it exits.
                self.proc.wait(timeout=20 if self.tv_route is not None else 3)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        self._close_socket()

    def _close_socket(self):
        if self._sock is not None:
            try:
                # shutdown first: close() alone does not wake the reader's recv().
                self._sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            try:
                self._sock.close()
            except OSError:
                pass
