"""Every client carries the same diagnostic `code` list plurx-core validates.

The apps bundle no shared JSON at run time, so `scripts/diagnostics-codes
--embed` generates the list into each client's source. A client with an older
list would record a listed code as `unlisted` and refuse a report that names it.
`make paperwork` runs this on every pull request, whichever surface it touches,
and it needs no Node: the generator's exact output is held by
tests/web/diagnostics-wire.test.js.
"""

import json
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LIST = ROOT / "crates/plurx-core/tests/fixtures/diagnostics-codes-v1.json"
FIX = "run `scripts/diagnostics-codes --embed` and commit the result"

# file -> (pattern of the codes, reserved and start cause literals)
COPIES = {
    "crates/plurxd/src/web/core/diagnostics-wire.js": (
        r"const codes = \[(.*?)\];",
        r"const reservedCodes = \[(.*?)\];",
        r"const startCauses = \[(.*?)\];",
    ),
    "clients/apple/Sources/DiagnosticCodes.swift": (
        r"static let codes: Set<String> = \[(.*?)\]",
        r"static let reserved: Set<String> = \[(.*?)\]",
        r"static let startCauses: Set<String> = \[(.*?)\]",
    ),
    "clients/android/app/src/main/java/tv/plurx/app/diagnostics/DiagnosticCodes.kt": (
        r"val codes: Set<String> = setOf\((.*?)\)",
        r"val reserved: Set<String> = setOf\((.*?)\)",
        r"val startCauses: Set<String> = setOf\((.*?)\)",
    ),
}


def literals(text: str, pattern: str) -> list[str]:
    found = re.search(pattern, text, re.S)
    return re.findall(r"""["']([^"']*)["']""", found.group(1)) if found else []


class DiagnosticCodesTest(unittest.TestCase):
    def test_every_client_carries_the_listed_codes(self) -> None:
        listed = json.loads(LIST.read_text())
        for name, (codes, reserved, causes) in COPIES.items():
            with self.subTest(name):
                text = (ROOT / name).read_text()
                self.assertEqual(literals(text, codes), listed["codes"], FIX)
                self.assertEqual(literals(text, reserved), listed["reserved"], FIX)
                self.assertEqual(literals(text, causes), listed["start_causes"], FIX)


if __name__ == "__main__":
    unittest.main()
