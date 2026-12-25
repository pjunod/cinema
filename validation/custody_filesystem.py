"""Refuse test scratch that is not on a local disk.

Standard library only, and no `tomllib`: host-mode jobs run this with whatever
Python their host has.
"""
from __future__ import annotations

import subprocess
import sys


def require_custody_filesystem(directory: str) -> None:
    if sys.platform != "linux":
        return
    magic, filesystem = subprocess.check_output(
        ["stat", "-f", "-c", "%t %T", "--", directory], text=True
    ).split()
    # Match the Linux custody storage allowlist and the real-daemon CI fixture.
    if magic not in {"ef53", "58465342", "9123683e", "2fc12fc1"}:
        raise RuntimeError(
            f"CI test scratch requires a local custody filesystem: "
            f"{directory} is {filesystem} (magic {magic})"
        )
