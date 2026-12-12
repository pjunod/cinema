#!/usr/bin/env python3
"""Checks field-homes.json against the playback-info fixture: every field has exactly one home."""
import json
import sys

fixture = json.load(open(sys.argv[1]))
ids = [f["id"] for f in fixture["fields"]]
doc = json.load(open(sys.argv[2] if len(sys.argv) > 2 else "field-homes.json"))
placed = [i for v in doc["homes"].values() for i in v]
dup = sorted({i for i in placed if placed.count(i) > 1})
missing = sorted(set(ids) - set(placed))
unknown = sorted(set(placed) - set(ids))
refs = [i for v in doc["summary"].values() for i in v] + list(doc["folded"]) + list(doc["folded"].values())
bad_refs = sorted(set(refs) - set(ids))
print(f"fixture fields {len(ids)} · placed {len(placed)} · duplicates {dup} · missing {missing} · "
      f"unknown {unknown} · bad references {bad_refs}")
sys.exit(1 if dup or missing or unknown or bad_refs else 0)
