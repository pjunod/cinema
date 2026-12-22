"""plurx-player <url>: the x-scheme-handler for plurx-player:// URLs.

docs/clients/LINUX-PLAYER-PLAN.md section 4.2. In order: parse and trust
the URL, redeem the one-time code, play, and on every way out (normal exit,
SIGTERM/SIGINT/SIGHUP, an exception) release the session and revoke the
handoff token. The token is held in memory only.
"""

import argparse
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass, field
from typing import Callable, Optional

from . import DEVICE_NAME, VERSION
from .api import ApiError, Http, error_text
from .audio_route import RouteMonitor
from .output_chain import output_chain
from .caps import device_caps
from .handoff import HandoffUrlError, normalize_origin, parse_handoff_url
from .mpv import Mpv, MpvClosed, MpvError, audio_driver_for, loader_environment, pipewire_output, resolve_renderer
from .playback import Playback, PlaybackError, Timing
from . import tv_route
from .trust import TrustStore, default_config_dir, ensure_trusted, zenity_confirm, zenity_error

EXIT_OK = 0
EXIT_URL = 2
EXIT_UNTRUSTED = 3
EXIT_REDEEM = 4
EXIT_PLAYBACK = 5
SIGNALS = (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)
# What a window needs from the desktop session. A handler started by
# xdg-desktop-portal (Chrome opens plurx-player:// through the portal) gets
# the portal's environment, which has none of these when the portal started
# before the session imported them.
SESSION_DISPLAY = ("WAYLAND_DISPLAY", "DISPLAY", "XAUTHORITY", "XDG_SESSION_TYPE", "XDG_CURRENT_DESKTOP")


def systemd_user_environment():
    """The user manager's environment, which the desktop session fills in."""
    try:
        result = subprocess.run(["systemctl", "--user", "show-environment"], stdin=subprocess.DEVNULL,
                                capture_output=True, text=True, timeout=5, check=False)
    except (OSError, subprocess.SubprocessError):
        return ""
    return result.stdout if result.returncode == 0 else ""


def adopt_session_display(environ, read_session_environment):
    """Take the session's display variables when this process has no display.

    Only the variables in SESSION_DISPLAY, and only when neither display is
    set: a launcher started inside the session keeps its own. Returns the
    names it set.
    """
    if environ.get("WAYLAND_DISPLAY") or environ.get("DISPLAY"):
        return []
    session = {}
    for line in read_session_environment().splitlines():
        key, sep, value = line.partition("=")
        # systemctl writes a value with special characters as $'...'; no
        # display name or session type needs one.
        if sep and key in SESSION_DISPLAY and value and not value.startswith("$'"):
            session[key] = value
    if not (session.get("WAYLAND_DISPLAY") or session.get("DISPLAY")):
        return []
    # As a set: an XAUTHORITY left over beside no display is not this
    # session's, and must not be paired with its DISPLAY.
    for key in SESSION_DISPLAY:
        environ.pop(key, None)
    adopted = [key for key in SESSION_DISPLAY if key in session]
    for key in adopted:
        environ[key] = session[key]
    return adopted


@dataclass
class Deps:
    """What the tests replace: dialogs, time, and where files go."""
    confirm: Callable[[str], bool] = zenity_confirm
    error: Callable[[str], None] = zenity_error
    clock: Callable[[], float] = time.monotonic
    sleep: Callable[[float], None] = time.sleep
    timing: Timing = field(default_factory=Timing)
    config_dir: Optional[str] = None
    runtime_dir: Optional[str] = None
    install_signals: bool = True
    session_environment: Callable[[], str] = systemd_user_environment
    # The audio output follower (audio_route.RouteMonitor): what the current
    # output accepts decides mpv's local audio-spdif option.
    audio_routes: Callable[[], object] = lambda: RouteMonitor(lambda route: None)
    # The television route (tv_route.py): restore a stale desktop
    # configuration, probe the route, and start the desktop control window.
    tv_restore: Callable = tv_route.restore_stale
    tv_probe: Callable = tv_route.probe
    tv_controls: Callable = lambda ipc, connector, env: subprocess.Popen(
        [*tv_route.CONTROLS, "--ipc", ipc, "--connector", connector], stdin=subprocess.DEVNULL, env=env)
    # What is connected behind mpv's display names (output_chain.output_chain).
    output_chain: Callable[[object], Optional[str]] = output_chain


class Terminated(BaseException):
    """Raised by the signal handler so every finally block runs."""

    def __init__(self, signum):
        super().__init__(signum)
        self.signum = signum


class SignalGate:
    """Defers SIGTERM/SIGINT/SIGHUP until the token is inside the guarded region.

    A signal that interrupted the redeem call after the server had issued the
    token, but before the try whose finally revokes it, would leave a live
    token behind. Until arm(), the handler only records the signal; arm()
    runs inside that try, right after the token is stored, and raises then.
    """

    def __init__(self):
        self.armed = False
        self.deferred = None

    def handler(self, signum, _frame):
        if self.armed:
            raise Terminated(signum)
        if self.deferred is None:
            self.deferred = signum

    def arm(self):
        self.armed = True
        if self.deferred is not None:
            raise Terminated(self.deferred)


def log(message):
    print(f"plurx-player: {message}", file=sys.stderr, flush=True)


def parse_args(argv):
    parser = argparse.ArgumentParser(
        prog="plurx-player",
        description="Play a plurx title handed over by the plurx web app (plurx-player://play?...).")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check-setup", action="store_true", help="check speakers and picture using local clips")
    mode.add_argument("url", nargs="?", help="the plurx-player:// URL the web app opened")
    parser.add_argument("--ca", metavar="FILE",
                        help="extra CA certificate for a server with a private certificate; "
                             "remembered for that server")
    parser.add_argument("--mpv", metavar="PATH",
                        help="mpv binary (default: compatible Cinema Jellyfin wrapper when installed, "
                             "then /usr/bin/mpv, then mpv on PATH)")
    parser.add_argument("--version", action="version", version=f"plurx-player {VERSION}")
    return parser.parse_args(argv)


def main(argv=None, deps=None):
    deps = deps or Deps()
    args = parse_args(argv)
    adopted = adopt_session_display(os.environ, deps.session_environment)
    if adopted:
        log(f"no display in this process's environment; using the desktop session's {', '.join(adopted)}")
    if args.check_setup:
        return _with_signals(deps, lambda gate: _check_setup(args, deps, gate))
    return _open_link(args, deps)


def _check_setup(args, deps, gate):
    from . import setup_guide
    gate.arm()
    try:
        setup_guide.run(args.mpv, _runtime_base(deps), deps)
    except (PlaybackError, OSError):
        deps.error("Cinema setup needs Zenity, a desktop session and a writable runtime directory.")
        return EXIT_PLAYBACK
    return EXIT_OK


def _open_link(args, deps):
    try:
        handoff = parse_handoff_url(args.url)
    except HandoffUrlError as error:
        log(f"refused: {error}")
        deps.error(f"plurx Player could not open this link: {error}.")
        return EXIT_URL
    if args.ca and not os.path.isfile(args.ca):
        deps.error(f"plurx Player: no CA file at {args.ca}.")
        return EXIT_URL
    store = TrustStore(deps.config_dir)
    if not ensure_trusted(store, handoff.server, deps.confirm, args.ca):
        log(f"refused: {handoff.server} is not a server you allowed")
        return EXIT_UNTRUSTED
    ca = args.ca or (store.entry(handoff.server) or {}).get("ca")
    http = Http(handoff.server, ca_file=ca, user_agent=f"plurx-player/{VERSION}")
    return _with_signals(deps, lambda gate: _redeem_and_play(args, deps, handoff, http, gate))


def _with_signals(deps, run):
    gate = SignalGate()
    previous = {}
    if deps.install_signals and threading.current_thread() is threading.main_thread():
        previous = {sig: signal.signal(sig, gate.handler) for sig in SIGNALS}
    try:
        code = run(gate)
        if gate.deferred is not None and not gate.armed:
            # Stopped during a redeem that gave no token: nothing to revoke.
            log(f"stopped by signal {gate.deferred}")
            return 128 + gate.deferred
        return code
    except Terminated as terminated:
        log(f"stopped by signal {terminated.signum}")
        return 128 + terminated.signum
    finally:
        for sig, handler in previous.items():
            signal.signal(sig, handler)


def _redeem_and_play(args, deps, handoff, http, gate):
    try:
        status, redeemed = http.request("POST", "/api/v1/playback-handoffs/redeem",
                                        {"code": handoff.code, "device": DEVICE_NAME}, auth=False)
    except ApiError as error:
        deps.error(f"plurx Player could not reach {handoff.server}: {error}")
        return EXIT_REDEEM
    if status == 410:
        deps.error("This plurx Player link has expired or was already used. Press Play in plurx again.")
        return EXIT_REDEEM
    if status != 200 or not isinstance(redeemed, dict) or not isinstance(redeemed.get("token"), str) \
            or not redeemed["token"]:
        deps.error(f"plurx refused the handoff: {error_text(redeemed, f'HTTP {status}')}")
        return EXIT_REDEEM
    runtime = mpv = playback = controls = None
    failure = None
    routes = None
    try:
        # Stored inside the region whose finally revokes it; a signal that
        # arrived while redeeming is raised by arm(), after this line.
        http.token = redeemed.pop("token")
        gate.arm()
        _check_redeemed(redeemed, handoff.server)
        binary, native_dovi = resolve_renderer(args.mpv)
        if not binary:
            raise PlaybackError("mpv is not installed")
        # Only the fixed companion launcher has verified split TrueHD carriage
        # with the scoped Jellyfin runtime. The ordinary split transport
        # also supports mpv builds without that TrueHD sample entry.
        split_truehd = scoped_cinema(binary)

        env = loader_environment()
        # Whatever the route: a killed earlier run may have left the
        # television out of the desktop.
        deps.tv_restore(env, log)
        from .cinema import Preferences
        preferences = Preferences(deps.config_dir or default_config_dir())
        picture, tv = _picture(deps, binary, native_dovi, env, preferences)

        def caps_for(route):
            return device_caps(VERSION, native_dovi=native_dovi, split_truehd=split_truehd,
                               route=route, dolby_vision_mode="lldv" if picture["active"] == "tv" else None)

        routes = deps.audio_routes()
        # Reads the output once, then follows it. mpv opens audio on the
        # route's driver first; playback re-applies it on each route change.
        routes.start()
        pipewire = pipewire_output(binary)
        audio_driver = audio_driver_for(routes.current, pipewire)
        runtime = tempfile.mkdtemp(prefix=RUNTIME_PREFIX, dir=_runtime_base(deps))
        socket_path = os.path.join(runtime, SOCKET_NAME)

        def renderer(route):
            return Mpv(binary, socket_path, config_dir=os.path.join(deps.config_dir or default_config_dir(), "mpv"),
                       audio_driver=audio_driver, tv_route=route)
        mpv = renderer(tv)
        try:
            mpv.start()
        except MpvError as error:
            if tv is None:
                raise
            # The lease helper has already put the desktop back. Caps go out
            # only after this, so the server never chooses for a television
            # that is not in use.
            log(f"television route failed, using the desktop: {error}")
            picture.update(active="desktop", fallback="The TV output could not be started")
            tv = None
            try:
                os.unlink(socket_path)  # the stopped renderer's socket
            except FileNotFoundError:
                pass
            mpv = renderer(None)
            mpv.start()
        if tv is not None:
            try:
                controls = deps.tv_controls(socket_path, tv.connector, env)
            except OSError as error:
                log(f"TV control window failed: {error}")
            # Without the window, playback on the television has no input:
            # stop it rather than leave a film running that cannot be paused.
            _watch_controls(controls, mpv)
        while True:
            # All renderers follow PipeWire. Only the qualified renderer
            # advertises the extra HLS sample entries.
            playback = Playback(http, mpv, redeemed, caps_for(routes.current), deps.clock, deps.sleep,
                                deps.timing, log, preferences, picture=picture,
                                pipewire_output=pipewire, audio_driver=audio_driver,
                                output_chain=deps.output_chain,
                                routes=routes, caps_for=caps_for)
            code = playback.run()
            audio_driver = playback.audio_driver
            if playback.next_handoff is None or mpv.closed:
                break
            redeemed = playback.next_handoff
            playback.finish()
            playback.title.prepare_next()
    except (PlaybackError, MpvError) as error:
        if isinstance(error, MpvClosed) and mpv.exit_status() == 0:
            # The viewer closed the player, or the TV control window ended,
            # while a command was on its way to mpv. That is a stop, exactly
            # as when playback's loop sees mpv close; a crash has a status.
            log(f"mpv closed: {error}")
            code = 0
        else:
            if playback is not None and playback.failure is None:
                playback.failure = str(error)
            log(str(error))
            failure, code = f"plurx Player: {error}", EXIT_PLAYBACK
    except Exception as error:
        if playback is not None and playback.failure is None:
            playback.failure = f"plurx Player crashed: {type(error).__name__}"
        raise
    finally:
        try:
            if routes is not None:
                routes.stop()
        finally:
            _teardown(http, playback, mpv, runtime, deps)
            _stop_controls(controls)
    # After the release: a dialog waits for the viewer, and the session and
    # token must not wait with it.
    if failure:
        deps.error(failure)
    return code


def _picture(deps, binary, native_dovi, env, preferences):
    """The picture output state for Cinema's settings, and the route to use."""
    if not native_dovi:
        found = tv_route.Probe(None, "This mpv does not map Dolby Vision itself")
    else:
        try:
            found = deps.tv_probe(binary, env, preferences.tv_connector)
        except Exception as error:  # noqa: BLE001 (a probe failure only hides the option)
            found = tv_route.Probe(None, f"The TV check failed: {type(error).__name__}")
    chosen = preferences.picture_output == "tv"
    use = found.route if chosen else None
    picture = {"active": "tv" if use else "desktop", "connector": found.connector, "reason": found.reason,
               "fallback": found.reason if chosen and use is None else None}
    if chosen and use is None:
        log(f"television route chosen but unavailable: {found.reason}")
    return picture, use


def _watch_controls(controls, mpv):
    def watch():
        if controls is not None:
            controls.wait()
        if not mpv.closed and mpv.proc is not None and mpv.proc.poll() is None:
            log("the TV control window closed; stopping playback on the TV")
            try:
                mpv.command("quit", timeout=2.0)
            except MpvError:
                pass
    threading.Thread(target=watch, name="tv-controls", daemon=True).start()


def _stop_controls(controls):
    if controls is None or controls.poll() is not None:
        return
    controls.terminate()
    try:
        controls.wait(timeout=3)
    except subprocess.TimeoutExpired:
        controls.kill()
        controls.wait()


SCOPED_MPV = "/usr/lib/plurx/cinema-jellyfin/mpv"


def scoped_cinema(binary):
    """Only the fixed companion launcher has verified split TrueHD carriage."""
    return os.path.abspath(binary) == SCOPED_MPV


def _check_redeemed(redeemed, server):
    canonical = redeemed.get("origin")
    if canonical is not None:
        try:
            same = normalize_origin(canonical) == server
        except (HandoffUrlError, TypeError):
            same = False
        if not same:
            raise PlaybackError(f"the server answered as {canonical!r}, not {server}")
    file_id = redeemed.get("file_id")
    if not isinstance(file_id, int) or isinstance(file_id, bool) or file_id <= 0:
        raise PlaybackError("the server's handoff named no file")


# mpv binds its IPC socket at <base>/plurx-player-XXXXXXXX/mpv.sock, and a
# Linux AF_UNIX path holds at most 107 bytes (103 on macOS, where developers
# run the tests). A deep TMPDIR (a CI workspace, a sandboxed session) would
# otherwise make mpv exit before it is ready.
SOCKET_NAME = "mpv.sock"
RUNTIME_PREFIX = "plurx-player-"
SUN_PATH_MAX = 103 if sys.platform == "darwin" else 107
_MKDTEMP_SUFFIX = 8


def socket_fits(base):
    path = os.path.join(os.path.abspath(base), RUNTIME_PREFIX + "x" * _MKDTEMP_SUFFIX, SOCKET_NAME)
    return len(os.fsencode(path)) <= SUN_PATH_MAX


def _runtime_base(deps):
    """The first private-capable directory whose socket path mpv can bind."""
    for base in (deps.runtime_dir, os.environ.get("XDG_RUNTIME_DIR"), tempfile.gettempdir(), "/tmp"):
        if base and os.path.isdir(base) and socket_fits(base):
            return base
    raise PlaybackError("no runtime directory is short enough for mpv's control socket")


def _teardown(http, playback, mpv, runtime, deps):
    """Release everything; a second signal must not interrupt the release."""
    masked = {}
    if deps.install_signals and threading.current_thread() is threading.main_thread():
        masked = {sig: signal.signal(sig, signal.SIG_IGN) for sig in SIGNALS}
    try:
        if playback is not None:
            playback.finish()
        try:
            status, body = http.request("DELETE", "/api/v1/playback-handoffs/self", timeout=5)
            if status not in (200, 204, 401, 404, 410):
                log(f"handoff revoke answered {status}: {error_text(body, '')}")
        except ApiError as error:
            log(f"handoff revoke failed: {error}")
        http.token = None
        if mpv is not None:
            mpv.quit()
        if runtime:
            shutil.rmtree(runtime, ignore_errors=True)
    finally:
        for sig, handler in masked.items():
            signal.signal(sig, handler)
