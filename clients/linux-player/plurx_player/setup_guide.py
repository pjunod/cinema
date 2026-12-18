"""Zenity UI for the standalone, local Cinema setup guide."""
import html
import json
import math
import os
from pathlib import Path
import subprocess
import tempfile

from . import VERSION
from .setup_check import CHECKS, play
from .trust import default_config_dir


def dialog(*args, input_text=None):
    result = subprocess.run(["zenity", "--title=Cinema · Check this setup", "--width=620", *args],
                            input=input_text, stdin=subprocess.DEVNULL if input_text is None else None,
                            stdout=subprocess.PIPE, text=True, check=False)
    if result.returncode == 0:
        return result.stdout.rstrip("\n")
    if result.returncode != 1:
        raise OSError("Zenity could not open the setup dialog")
    return None


def choose(prompt, labels, cancel="Back"):
    # Return only a known row. Never treat a dialog string as evidence.
    rows = [value for i, label in enumerate(labels) for value in (str(i), label)]
    answer = dialog("--list", "--height=510", "--column=ID", "--column=Action",
                    "--hide-column=1", "--print-column=1", f"--cancel-label={cancel}",
                    f"--text={html.escape(prompt)}", *rows)
    return next((label for i, label in enumerate(labels) if str(i) == answer), None)


def confirm(text, action):
    return dialog("--question", f"--text={html.escape(text)}", f"--ok-label={action}",
                  "--cancel-label=Back") is not None


def measurements(peak, black, gamut, mode):
    peak, black = float(peak), float(black)
    if not (math.isfinite(peak) and math.isfinite(black) and 0 <= black < peak <= 10000):
        raise ValueError
    if gamut not in ("Rec.709", "Display P3", "DCI-P3", "Rec.2020", "Other") or mode not in (
            "Display", "Projector"):
        raise ValueError
    return {"peak_nits": peak, "black_nits": black, "gamut": gamut, "mode": mode}


def save_profile(path, name, values):
    try:
        profiles = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        profiles = {}
    if not isinstance(profiles, dict):
        raise ValueError
    if values is None:
        profiles.pop(name, None)
    else:
        profiles[name] = values
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile("w", dir=path.parent, delete=False, encoding="utf-8") as temp:
        try:
            json.dump(profiles, temp, indent=2, allow_nan=False)
            temp.flush()
            os.replace(temp.name, path)
        finally:
            Path(temp.name).unlink(missing_ok=True)


def profiles(path):
    entries = json.loads(path.read_text(encoding="utf-8")) if path.exists() else {}
    if not isinstance(entries, dict):
        raise ValueError
    names = {"Edit · " + name: name for name in sorted(entries)}
    action = choose("Keep measurements for each display and picture mode under a local nickname. "
                    "These notes do not override playback or change the server claim.",
                    ["Add display", *names])
    if not action:
        return
    if action in names:
        name = names[action]
        current = entries[name]
        if not isinstance(current, dict):
            raise ValueError
        info = (f"{name}\nPeak {current.get('peak_nits')} nits · black {current.get('black_nits')} nits"
                f"\n{current.get('gamut')} · {current.get('mode')}")
        choice = choose(info, ["Replace measurements", "Reset this display"])
        if choice == "Reset this display":
            if confirm(f"Remove only the measurements for {name}?", "Reset"):
                save_profile(path, name, None)
            return
        if not choice:
            return
    else:
        name = (dialog("--entry", "--text=Display and picture mode (for example, Lounge TV HDR)") or "").strip()
        if not name:
            return
        if name in entries or len(name) > 60 or not name.isprintable():
            dialog("--info", "--text=Choose a unique name of up to 60 characters.")
            return
    values = dialog("--forms", "--separator=|", f"--text={html.escape(name)} · enter meter readings",
                    "--add-entry=Peak (nits)", "--add-entry=Black (nits)", "--add-combo=Gamut",
                    "--combo-values=Rec.709|Display P3|DCI-P3|Rec.2020|Other",
                    "--add-combo=Mode", "--combo-values=Display|Projector", "--ok-label=Save")
    if values is not None:
        try:
            fields = values.split("|")
            if len(fields) != 4:
                raise ValueError
            data = measurements(*fields)
        except ValueError:
            dialog("--info", "--text=Select gamut and mode. Enter black ≥ 0 and a higher peak up to 10000 nits.")
            return
        save_profile(path, name, data)


def report(history):
    return (f"Cinema {VERSION} · Linux setup · latest {len(history)} checks\n"
            "Viewer answers are observations. Mode badges cannot prove FEL reconstruction or Atmos rendering. "
            "Only separate analyzer readings describe transmission.\n\n"
            + "\n\n".join(row.summary() for row in history))


def preview(history):
    summary = report(history)
    if dialog("--text-info", "--height=570", "--ok-label=Save a local copy…",
              "--cancel-label=Back", input_text=summary) is None:
        return
    path = dialog("--file-selection", "--save", "--filename=cinema-checks.txt")
    if path:
        try:
            with os.fdopen(os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "w",
                           encoding="utf-8") as file:
                file.write(summary + "\n")
        except FileExistsError:
            dialog("--info", "--text=Choose a new filename. Your existing file was left unchanged.")


def review(result):
    if not result.failure:
        check = result.check
        answer = choose(f"{check.prompt}\n\nWhat did you {'hear' if check.audio else 'see'}?",
                        [check.match, check.miss, "Unsure"], "Skip")
        result.viewer = answer or "unanswered"
    while True:
        actions = ["Retry from the start"]
        if not result.failure:
            actions.append("Record an independent analyzer reading")
        action = choose(result.summary(), actions, "Done")
        if action != "Record an independent analyzer reading":
            return action == "Retry from the start"
        formats = ["PCM", "E-AC-3"] if result.check.audio else ["SDR", "HDR10", "Dolby Vision"]
        signal = choose("Only record an external signal analyzer reading for this run. "
                        "If you have just a receiver or TV badge, leave transmission unmeasured.",
                        ["Unmeasured", *formats])
        if signal:
            result.transmitted = ("unmeasured" if signal == "Unmeasured"
                                  else f"{signal} (viewer-entered analyzer reading)")


def run(binary, runtime_base, deps):
    config = Path(deps.config_dir or default_config_dir())
    history = []
    trace = False
    checks = {check.name: check for check in CHECKS}
    while True:
        toggle = "Stop recording mode changes" if trace else "Record mode changes for future checks"
        action = choose("Choose a local clip. Each check closes automatically. "
                        "Results stay in memory until you quit unless you save a copy.",
                        [*checks, "Display measurements", toggle,
                         f"Review or save results ({len(history)})"], "Close")
        if not action:
            return
        if action == toggle:
            trace = not trace
        elif action in checks:
            check = checks[action]
            while confirm(check.prompt, "Play check"):
                result = play(check, binary, config, runtime_base, deps, trace)
                history = (history + [result])[-8:]
                if not review(result):
                    break
        else:
            try:
                if action == "Display measurements":
                    profiles(config / "display-measurements.json")
                else:
                    preview(history)
            except (OSError, ValueError):
                deps.error("Cinema could not read or save the file. Check its format and folder permissions.")
