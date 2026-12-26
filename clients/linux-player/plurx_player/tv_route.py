"""Picture output on a television over HDMI with low-latency Dolby Vision.

The display-stack project (rog_hdr_dv, its DV_HDMI.md) provides the tools:

* ``dv-hdmi-lease`` takes the television's connector out of the GNOME
  desktop, leases it to the player through wp_drm_lease_v1, and restores the
  desktop configuration on every exit path. ``status`` lists the connectors
  the compositor offers; ``restore`` applies a configuration a killed run
  left saved.
* ``dv-sink-json`` reads a connector's EDID into the Dolby routes the sink
  accepts and the target a player-led (low-latency) mapping aims for.
* ``dv-vsif`` prints the public low-latency vendor InfoFrame payload.
* ``dv-hdmi-output`` sets the output to YCbCr 4:2:2 on the lease before mpv
  starts, for televisions that take low latency only that way.
* ``dv-hdmi-reset`` clears that InfoFrame and output format on a second
  lease, because the NVIDIA driver keeps both after the player.
* mpv from the same series renders on the lease (``--drm-lease-fd``) and
  attaches the payload (``--drm-vsif-metadata``).

The route is an explicit choice in Cinema's settings and never automatic:
lending a monitor changes the user's desktop. ``probe`` decides whether it
is available and says why not; ``wrap`` turns the desktop mpv command line
into the leased one. The player still maps Dolby Vision itself (the sink's
target replaces the compositor's), so the server sees the same native Dolby
Vision claim as on the desktop, with ``dolby_vision_mode`` "lldv".
"""

from dataclasses import dataclass
import glob
import json
import os
import re
import shlex
import shutil
import subprocess
import sys

LEASE = "dv-hdmi-lease"
SINK = "dv-sink-json"
VSIF = "dv-vsif"
RESET = "dv-hdmi-reset"
OUTPUT = "dv-hdmi-output"
# The output for a sink without low latency over RGB. Depth 10: HDMI carries
# 4:2:2 in 12-bit slots whatever the depth, and the driver refuses 12 unless
# its max_output_color_depth parameter was raised.
YUV422 = ("YCbCr422", "10")
RENDERER_OPTIONS = ("--drm-lease-fd", "--drm-vsif-metadata", "--drm-hdr-metadata")
# dv-hdmi-lease run: 69 when the lease or the configuration was unavailable
# and the desktop was left (or put back) as it was.
LEASE_UNAVAILABLE = 69
EDID_GLOB = "/sys/class/drm/card*-{connector}/edid"
# The desktop's control window (control_window.py): mpv on a lease has no input.
# Run by path with -I, as the launcher itself runs: the module imports nothing
# from the package.
CONTROLS = [sys.executable, "-I", os.path.join(os.path.dirname(os.path.abspath(__file__)), "control_window.py")]
# The desktop route's video arguments (mpv.VIDEO_ARGS) that a DRM output
# cannot use or that the leased route replaces.
DESKTOP_ONLY = ("--vo=", "--gpu-api=", "--gpu-context=", "--target-colorspace-hint")


@dataclass(frozen=True)
class TvRoute:
    connector: str
    max_nits: float
    payload: str
    lease: str
    reset: str
    output: str | None = None  # dv-hdmi-output, for a sink that needs YUV422


@dataclass(frozen=True)
class Probe:
    route: TvRoute | None
    reason: str | None
    connector: str | None = None


def _run(argv, env, timeout=5):
    try:
        done = subprocess.run(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                              text=True, encoding="utf-8", errors="replace", env=env,
                              timeout=timeout, check=False)
    except (OSError, subprocess.TimeoutExpired):
        return None
    return done


def _tool(name, which):
    return which(name)


def restore_stale(env, log, which=shutil.which):
    """Apply a desktop configuration an earlier, killed run left saved.

    Run at every start, whatever the route, so a hard kill never leaves the
    television out of the desktop. Exit 75 keeps the file for the next start.
    """
    lease = _tool(LEASE, which)
    if not lease:
        return
    done = _run([lease, "restore"], env, timeout=15)
    if done is None:
        log("dv-hdmi-lease restore could not run")
    elif done.returncode:
        log(f"dv-hdmi-lease restore exited {done.returncode}; it will try again next time")


def controls_available(env):
    done = _run([*CONTROLS, "--check"], env, timeout=10)
    return done is not None and done.returncode == 0


def probe(binary, env, preferred=None, which=shutil.which, edid_glob=EDID_GLOB, controls=controls_available):
    """The television route, or why there is none (one sentence for the menu)."""
    tools = {name: _tool(name, which) for name in (LEASE, SINK, VSIF, RESET)}
    missing = [name for name, path in tools.items() if not path]
    if missing:
        return Probe(None, "The display tools are not installed (" + ", ".join(missing) + ")")
    if not controls(env):
        return Probe(None, "The TV control window needs GTK 4 for Python (python3-gi, gir1.2-gtk-4.0)")
    listing = _run([binary, "--no-config", "--list-options"], env)
    if listing is None or listing.returncode or not all(option in listing.stdout for option in RENDERER_OPTIONS):
        return Probe(None, "This mpv cannot drive a leased television output")
    status = _run([tools[LEASE], "status"], env)
    try:
        report = json.loads(status.stdout) if status and status.returncode == 0 else None
    except ValueError:
        report = None
    if not isinstance(report, dict):
        return Probe(None, "The desktop's lease service did not answer")
    # Mutter offers a connector over wp_drm_lease_v1 only once a
    # configuration marks it for lease, which `dv-hdmi-lease run` does itself.
    # Before that, the candidates are the connected monitors in the desktop
    # that are not its only one; a lease device must merely exist.
    if report.get("lease_error") or not isinstance(report.get("lease_devices"), list) \
            or not report["lease_devices"]:
        return Probe(None, "The desktop offers no DRM lease (GNOME 48 or later is needed)")
    monitors = report.get("monitors")
    if not isinstance(monitors, dict):
        return Probe(None, "The desktop's monitor configuration could not be read")
    desktop = sorted(name for name, m in monitors.items()
                     if isinstance(m, dict) and (m.get("desktop") or m.get("for_lease")))
    offered = [name for name in desktop if len(desktop) > 1 and not name.startswith(("eDP", "LVDS", "DSI"))]
    if not offered:
        return Probe(None, "No external display is connected beside the desktop's own screen")
    candidates = [preferred] if preferred in offered else offered
    reason = None
    for connector in candidates:
        found = _sink(tools[SINK], connector, env, edid_glob)
        if isinstance(found, str):
            reason = reason or found
            continue
        max_nits, rgb = found
        output = None
        if not rgb:
            output = _tool(OUTPUT, which)
            why = _no_yuv422(output, connector, env)
            if why:
                reason = reason or why
                continue
        payload = _run([tools[VSIF], "lldv"], env)
        if payload is None or payload.returncode or not payload.stdout.strip():
            return Probe(None, "The Dolby Vision signalling tool failed", connector)
        return Probe(TvRoute(connector, max_nits, payload.stdout.strip(), tools[LEASE], tools[RESET], output),
                     None, connector)
    return Probe(None, reason, candidates[0])


def kernel_connector(connector):
    """The kernel's name for GNOME's connector: HDMI-1 is HDMI-A-1, with the
    same number (as output_chain.connected_edid has it)."""
    return re.sub(r"^HDMI-(?=\d)", "HDMI-A-", connector)


def _no_yuv422(tool, connector, env):
    """Why the driver cannot be set to YCbCr 4:2:2 on the connector, or None."""
    need = f"The display on {connector} takes low-latency Dolby Vision only as YCbCr 4:2:2, which needs "
    if not tool:
        return need + f"newer display tools ({OUTPUT})"
    done = _run([tool, "--check", kernel_connector(connector), *YUV422], env)
    if done is None or done.returncode:
        return need + "a newer NVIDIA driver"
    return None


def _sink(tool, connector, env, edid_glob):
    """The sink's maximum target luminance and whether it takes low latency
    over RGB, or a reason it cannot be used."""
    paths = []
    for path in glob.glob(edid_glob.format(connector=kernel_connector(connector))):
        try:
            # The kernel's edid attribute reports size 0 whatever it holds: read it.
            with open(path, "rb") as handle:
                if handle.read(128):
                    paths.append(path)
        except OSError:
            pass
    if not paths:
        return f"{connector} reports no EDID"
    if len(paths) > 1:  # two GPUs can each have an HDMI-A-1
        return f"More than one graphics card has a display on {connector}"
    done = _run([tool, paths[0]], env)
    try:
        sink = json.loads(done.stdout) if done is not None else None
    except ValueError:
        sink = None
    if not isinstance(sink, dict) or sink.get("status") != 1:
        return f"The display on {connector} does not advertise Dolby Vision"
    if not sink.get("low_latency"):
        return f"The display on {connector} accepts only TV-led Dolby Vision, which is not built yet"
    peak = sink.get("max_nits")
    if not isinstance(peak, (int, float)) or isinstance(peak, bool) or not 0 < peak <= 10000:
        return f"The display on {connector} states no usable peak luminance"
    return float(peak), bool(sink.get("low_latency_444"))


def wrap(args, route):
    """The desktop mpv command line, leased to the television.

    mpv renders with gpu-next on OpenGL over the lease's DRM descriptor
    (dv-hdmi-lease replaces {lease_fd}), sends the low-latency vendor
    InfoFrame and no HDR10 InfoFrame, and maps to the sink's target. IPC,
    the Cinema script and the OSD are unchanged: the OSD draws into the same
    output.
    """
    binary, rest = args[0], [a for a in args[1:] if not a.startswith(DESKTOP_ONLY)]
    # immediate: mpv opens the output at start and exits when it cannot,
    # instead of idling with no picture on a leased, black television.
    rest = [a for a in rest if not a.startswith("--force-window")] + ["--force-window=immediate"]
    video = ["--vo=gpu-next", "--gpu-api=opengl", "--gpu-context=drm", "--drm-lease-fd={lease_fd}",
             "--drm-format=xrgb2101010", f"--drm-vsif-metadata={route.payload}", "--drm-hdr-metadata=no",
             "--target-prim=bt.2020", "--target-trc=pq", f"--target-peak={route.max_nits:g}"]
    # dv-hdmi-output becomes mpv, and exits 69 (LEASE_UNAVAILABLE) if it cannot.
    output = [route.output, "{lease_fd}", *YUV422] if route.output else []
    return [route.lease, "run", "--connector", route.connector,
            "--reset-command", f"{shlex.quote(route.reset)} {{lease_fd}}", "--", *output, binary, *video, *rest]
