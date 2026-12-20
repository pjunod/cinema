"""The desktop's control window while the picture is on the television.

On the television route mpv renders on a leased DRM output, which has no
window and so receives no keyboard or pointer input: the leased connector
has left the desktop seat. The desktop session still owns the keyboard, so
this small window on the desktop forwards each key press to mpv over its IPC
socket with the ``keypress`` command. Every Cinema binding (space, arrows,
enter, menus) then works unchanged on the television's OSD.

The window also:

* inhibits idle and suspend, which mpv on a lease does not, so the laptop
  neither blanks nor sleeps during a film;
* sends ``quit`` to mpv when it is closed, so playback ends and the lease
  helper restores the desktop;
* exits when mpv's socket closes.

Run as ``python3 -I control_window.py --ipc SOCKET [--connector C]``;
``--check`` exits 0 when GTK 4 is available. Needs python3-gi and
gir1.2-gtk-4.0. ``mpv_key`` holds the key translation and needs neither.
"""

import argparse
import json
import socket
import sys

# GDK key names that differ from mpv's (mpv input/keycodes.c).
SPECIAL_KEYS = {
    "space": "SPACE", "Return": "ENTER", "KP_Enter": "KP_ENTER", "Escape": "ESC", "Tab": "TAB",
    "ISO_Left_Tab": "TAB", "BackSpace": "BS", "Delete": "DEL", "Insert": "INS", "Home": "HOME", "End": "END",
    "Page_Up": "PGUP", "Page_Down": "PGDWN", "Left": "LEFT", "Right": "RIGHT", "Up": "UP", "Down": "DOWN",
    "AudioPlay": "PLAYPAUSE", "AudioPause": "PAUSE", "AudioStop": "STOP", "AudioNext": "NEXT", "AudioPrev": "PREV",
    "AudioForward": "FORWARD", "AudioRewind": "REWIND", "AudioRaiseVolume": "VOLUME_UP",
    "AudioLowerVolume": "VOLUME_DOWN", "AudioMute": "MUTE", "Menu": "MENU",
}
SPECIAL_KEYS.update({f"F{n}": f"F{n}" for n in range(1, 25)})
# Printable characters mpv names instead of spelling.
SPECIAL_CHARACTERS = {"#": "SHARP", " ": "SPACE"}
MODIFIER_KEYS = {"Shift_L", "Shift_R", "Control_L", "Control_R", "Alt_L", "Alt_R", "Meta_L", "Meta_R",
                 "Super_L", "Super_R", "ISO_Level3_Shift", "Caps_Lock", "Num_Lock"}


def mpv_key(name, character, ctrl=False, alt=False, shift=False, meta=False):
    """mpv's name for a key press, or None for a key to ignore.

    ``name`` is the GDK key name, ``character`` the Unicode character it
    types ("" when none). A printable character already carries Shift
    ("F", "?"), so Shift is spelled out only for named keys.
    """
    if not name or name in MODIFIER_KEYS:
        return None
    if name in SPECIAL_KEYS:
        key, printable = SPECIAL_KEYS[name], False
    elif character and character.isprintable():
        key, printable = SPECIAL_CHARACTERS.get(character, character), True
    else:
        return None
    prefix = ""
    if ctrl:
        prefix += "Ctrl+"
    if alt:
        prefix += "Alt+"
    if meta:
        prefix += "Meta+"
    if shift and not printable:
        prefix += "Shift+"
    return prefix + key


class Ipc:
    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(path)

    def send(self, *command):
        try:
            self.sock.sendall((json.dumps({"command": list(command)}) + "\n").encode("utf-8"))
            return True
        except OSError:
            return False

    def fileno(self):
        return self.sock.fileno()


def check():
    try:
        import gi  # noqa: PLC0415
        gi.require_version("Gtk", "4.0")
        from gi.repository import Gtk  # noqa: F401, PLC0415
    except (ImportError, ValueError):
        return 1
    return 0


def run(ipc_path, connector):  # pragma: no cover - needs a desktop session
    import gi  # noqa: PLC0415
    gi.require_version("Gtk", "4.0")
    from gi.repository import Gdk, Gio, GLib, Gtk  # noqa: PLC0415

    ipc = Ipc(ipc_path)
    # NON_UNIQUE: a stale instance on the session bus must not take this
    # activation and leave this playback without controls.
    app = Gtk.Application(application_id="org.plurx.Player.TvControls", flags=Gio.ApplicationFlags.NON_UNIQUE)
    state = {"cookie": 0}

    def on_key(_controller, keyval, _keycode, modifiers):
        name = Gdk.keyval_name(keyval)
        code = Gdk.keyval_to_unicode(keyval)
        key = mpv_key(name, chr(code) if code else "",
                      ctrl=bool(modifiers & Gdk.ModifierType.CONTROL_MASK),
                      alt=bool(modifiers & Gdk.ModifierType.ALT_MASK),
                      shift=bool(modifiers & Gdk.ModifierType.SHIFT_MASK),
                      # mpv's Meta is the Super key; GTK sets META_MASK with Alt.
                      meta=bool(modifiers & Gdk.ModifierType.SUPER_MASK))
        if key is None:
            return False
        if not ipc.send("keypress", key):
            app.quit()
        return True

    def on_close(_window):
        ipc.send("quit")
        return False

    def on_socket(_fd, _condition):
        try:
            if ipc.sock.recv(65536):
                return True
        except OSError:
            pass
        app.quit()  # mpv is gone
        return False

    def activate(application):
        window = Gtk.ApplicationWindow(application=application, title="plurx Player · TV")
        window.set_default_size(420, 160)
        where = f" on {connector}" if connector else ""
        label = Gtk.Label(label=f"Playing on the TV{where}.\n\nKeep this window in front to control playback:\n"
                                "space pauses, the arrows move and seek, Enter selects.\n"
                                "Closing it stops playback and returns the TV to the desktop.")
        label.set_justify(Gtk.Justification.CENTER)
        window.set_child(label)
        keys = Gtk.EventControllerKey()
        keys.connect("key-pressed", on_key)
        window.add_controller(keys)
        window.connect("close-request", on_close)
        state["cookie"] = application.inhibit(window, Gtk.ApplicationInhibitFlags.IDLE
                                              | Gtk.ApplicationInhibitFlags.SUSPEND, "Playing on the TV")
        GLib.unix_fd_add_full(GLib.PRIORITY_DEFAULT, ipc.fileno(), GLib.IOCondition.IN | GLib.IOCondition.HUP,
                              on_socket)
        window.present()

    app.connect("activate", activate)
    status = app.run([sys.argv[0]])
    if state["cookie"]:
        app.uninhibit(state["cookie"])
    return status


def main(argv=None):
    parser = argparse.ArgumentParser(prog="plurx-player-tv-controls")
    parser.add_argument("--ipc", help="mpv's IPC socket")
    parser.add_argument("--connector")
    parser.add_argument("--check", action="store_true", help="exit 0 when GTK 4 is available")
    args = parser.parse_args(argv)
    if args.check:
        return check()
    if not args.ipc:
        parser.error("--ipc is required")
    return run(args.ipc, args.connector)


if __name__ == "__main__":
    sys.exit(main())
