"""Identify what is connected behind each display connector, from its EDID.

A connector name and a PipeWire sink name describe this computer's port, not
the equipment on it: a TV plugged in directly and the same TV behind an AV
receiver can have both names in common. The EDID comes from the equipment. An
HDMI repeater also reports its own CEC physical address there, so a receiver
that copies the TV's name can still be told apart.
"""
import os
import re

from .title_choices import digest

DRM = "/sys/class/drm"
HEADER = b"\x00\xff\xff\xff\xff\xff\xff\x00"
HDMI_OUI = b"\x03\x0c\x00"


def edid_identity(edid):
    """The fields that name the equipment, or None for an unusable EDID.

    Picture settings and firmware can rewrite the capability fields of the
    same TV, so those are left out.
    """
    base = edid[:128]
    if len(base) != 128 or not base.startswith(HEADER):
        return None
    # A partial read would lose the physical address and name other equipment.
    # HDMI 2.1 equipment can have more blocks than the base block declares.
    if (len(edid) % 128 or len(edid) < 128 * (1 + base[126])
            or any(sum(edid[at:at + 128]) % 256 for at in range(0, len(edid), 128))):
        return None
    # Name (0xFC) and serial (0xFF) descriptors.
    names = [base[at + 3:at + 18].hex() for at in (54, 72, 90, 108)
             if base[at:at + 3] == b"\x00\x00\x00" and base[at + 3] in (0xFC, 0xFF)]
    return [base[8:18].hex(), names, physical_address(edid)]


def physical_address(edid):
    """The CEC source physical address in a CTA-861 extension's HDMI block."""
    for start in range(128, len(edid), 128):
        block = edid[start:start + 128]
        if block[0] != 0x02:
            continue
        at, end = 4, min(block[2], 127)
        while at < end:
            size = block[at] & 0x1F
            data = block[at + 1:min(at + 1 + size, end)]
            if block[at] >> 5 == 3 and data[:3] == HDMI_OUI and len(data) >= 5:
                return data[3:5].hex()
            at += 1 + size
    return None


def connected_edid(connector, drm):
    """The EDID of the one connected connector with this name.

    mpv repeats the compositor's name for an output. The kernel's HDMI-A-1 is
    HDMI-1 to GNOME; the numbers are the same.
    """
    found = []
    for entry in os.listdir(drm):
        card, _, name = entry.partition("-")
        if not re.fullmatch(r"card\d+", card) or connector not in (name, re.sub("^HDMI-A-", "HDMI-", name)):
            continue
        directory = os.path.join(drm, entry)
        with open(os.path.join(directory, "status"), encoding="ascii") as status:
            if status.read().strip() != "connected":
                continue
        with open(os.path.join(directory, "edid"), "rb") as edid:
            found.append(edid.read())
    # Two GPUs can each have an HDMI-A-1; do not guess between them.
    return found[0] if len(found) == 1 else b""


def output_chain(displays, drm=DRM):
    """A private digest of the equipment on these connectors, or None when any
    of them cannot be identified."""
    if not isinstance(displays, list) or not displays or not all(isinstance(d, str) for d in displays):
        return None
    try:
        chain = [[name, edid_identity(connected_edid(name, drm))] for name in sorted(displays)]
    except (OSError, ValueError):
        return None
    return digest(chain) if all(identity for _, identity in chain) else None
