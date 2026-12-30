"""Keep Google Play offering the Android app to Google TV devices.

Play filters by required hardware features, including ones it implies from
the merged manifest. A portrait-locked library activity (the Play Services
code scanner) implies android.hardware.screen.portrait, which Google TVs do
not advertise, so the app must declare every such feature not required.
"""

from __future__ import annotations

from pathlib import Path
import unittest
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "clients/android/app/src/main/AndroidManifest.xml"
ANDROID = "{http://schemas.android.com/apk/res/android}"

# Features a Google TV (leanback_only, landscape only, no touchscreen) lacks
# but the app or its libraries imply.
OPTIONAL_ON_TV = (
    "android.hardware.touchscreen",
    "android.software.leanback",
    "android.hardware.screen.portrait",
)


class AndroidTvPlayCompatibility(unittest.TestCase):
    def test_features_google_tvs_lack_are_declared_not_required(self) -> None:
        declared = {
            feature.get(ANDROID + "name"): feature.get(ANDROID + "required")
            for feature in ET.parse(MANIFEST).getroot().iter("uses-feature")
        }
        for name in OPTIONAL_ON_TV:
            with self.subTest(feature=name):
                self.assertEqual(declared.get(name), "false", f"{name} must be uses-feature required=false")


if __name__ == "__main__":
    unittest.main()
