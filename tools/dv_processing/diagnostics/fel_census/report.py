#!/usr/bin/env python3
"""Count current F+ results from an offline, deidentified catalogue export."""

import argparse
from collections import Counter
from datetime import datetime
import json
import re
import sys
from pathlib import Path


MISSING_EL_FIX = "10b01c7fdbfbf86044564dab495600bdb42cc224"
PAIRING_PREFIX = "dv_el_pairing_refused:"
MISSING_EL = "missing enhancement-layer picture in coded AU"
TIMING_MISMATCH = "unmatched or ambiguous BL/EL PTS/duration"
SOURCE_IDENTITY = ("source_size", "source_mtime", "video_index", "probe_revision")
PROFILE_7_KINDS = ("fel", "mel", "missing_el_flag", "unknown_el_kind")
POPULATION = (*PROFILE_7_KINDS, "other", "unknown_profile")
OUTCOMES = (
    "paired", "missing_el", "ambiguous_pairing", "potentially_recoverable",
    "other_refusal", "unmeasured",
)
PAIRING_REFUSALS = ("missing_el", "ambiguous_pairing", "potentially_recoverable")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def token(value, label):
    require(isinstance(value, str) and re.fullmatch(r"[a-z0-9][a-z0-9._-]{0,95}", value),
            f"invalid {label}")
    return value


def digest(value, length, label):
    require(isinstance(value, str) and re.fullmatch(rf"[0-9a-f]{{{length}}}", value),
            f"invalid {label}")
    return value


def instant(value):
    time = datetime.fromisoformat(value.replace("Z", "+00:00"))
    require(time.utcoffset() is not None, "timestamps need an explicit UTC offset")
    return time


def identity(row):
    values = tuple(row[key] for key in SOURCE_IDENTITY)
    require(all(type(v) is int and v >= 0 for v in values), "invalid source identity")
    require(values[2] <= 255 and values[3] > 0, "invalid video index or probe revision")
    return values


def population(file):
    profile = file["profile"]
    require(profile is None or type(profile) is int and profile >= 0, "invalid DV profile")
    if profile is None:
        return "unknown_profile"
    if profile != 7:
        return "other"
    present, kind = file["el_present"], file["el_kind"]
    require(present is None or type(present) is bool, "invalid EL presence")
    require(kind in (None, "fel", "mel"), "invalid settled EL kind")
    if present is False and kind is None:
        return "missing_el_flag"
    if present is True and kind is not None:
        return kind
    return "unknown_el_kind"


def timing_candidate(evidence):
    """Recognize a bounded, complete common epoch with a timing permutation."""
    if evidence is None:
        return False
    token(evidence["window"], "window alias")
    digest(evidence["trace_sha256"], 64, "trace digest")
    if evidence["shared_random_access"] is not True or evidence["complete_epoch"] is not True:
        return False

    tracks = []
    for key in ("bl", "el"):
        track = evidence[key]
        require(isinstance(track, list) and len(track) <= 256, "invalid trace length")
        if not track or len(track) > 33:  # PAIR_LIMIT in fel_pairing/pairing.h
            return False
        for picture in track:
            require(isinstance(picture, list) and len(picture) == 3
                    and all(type(field) is int for field in picture), "invalid trace picture")
            poc, pts, duration = picture
            if not (0 <= poc < 2**31 and pts >= 0 and duration > 0 and pts + duration < 2**63 - 1):
                return False
        by_poc = {poc: (pts, duration) for poc, pts, duration in track}
        if track[0][0] != 0 or len(by_poc) != len(track):
            return False
        tracks.append(by_poc)
    bl, el = tracks
    if bl.keys() != el.keys() or bl == el:
        return False
    # Both layers inherit the same tuple at each coded access unit.
    if any(b[1:] != e[1:] for b, e in zip(evidence["bl"], evidence["el"])):
        return False
    timeline = [bl[poc] for poc in sorted(bl)]
    return all(pts + duration == following[0]
               for (pts, duration), following in zip(timeline, timeline[1:]))



def current_refits(rows, file_ids, captured_at):
    current = {}
    superseded = 0
    for row in rows:
        file_id = row["file_id"]
        require(file_id in file_ids, "refit row outside catalogue scope")
        created = instant(row["created_at"])
        require(created <= captured_at, "refit row is newer than the snapshot")
        if row["superseded_at"] is not None:
            require(created <= instant(row["superseded_at"]) <= captured_at,
                    "invalid refit supersession time")
            superseded += 1
            continue
        require(file_id not in current, "multiple active refit rows for one file")
        current[file_id] = row
    return current, superseded


def measurement(file, row, target):
    if target is None:
        return "unmeasured", "refit_export_unavailable"
    if row is None:
        return "unmeasured", "no_exported_active_refit"
    if file["refit_source"] is None:
        return "unmeasured", "source_identity_unavailable"
    if identity(file["refit_source"]) != identity(row):
        return "unmeasured", "stale_source_identity"
    if (row["helper_identity"], row["fit_version"]) != (target["helper_identity"], target["fit_version"]):
        return "unmeasured", "stale_refit_identity"
    if row["producer_sha256"] is None:
        return "unmeasured", "producer_unverified"
    if row["producer_sha256"] != target["producer_sha256"]:
        return "unmeasured", "stale_producer"

    verdict, reason, frames = row["verdict"], row["reason"], row["frames"]
    require(type(frames) is int and frames >= 0, "invalid refit frame count")
    if verdict in ("fitted", "identity"):
        return ("paired", None) if frames > 0 else ("unmeasured", "zero_refit_frames")
    require(verdict == "refused" and isinstance(reason, str) and reason.strip() and frames == 0,
            "invalid refit refusal")
    if not reason.startswith(PAIRING_PREFIX):
        return "other_refusal", None
    detail = reason[len(PAIRING_PREFIX):].strip()
    if detail == MISSING_EL and target["missing_el_typed"]:
        return "missing_el", None
    if detail == TIMING_MISMATCH and timing_candidate(row.get("timing_evidence")):
        return "potentially_recoverable", None
    return "ambiguous_pairing", None


def report(snapshot, fresh_after):
    require(type(snapshot["version"]) is int and snapshot["version"] == 1,
            "unsupported census export version")
    captured_at = instant(snapshot["captured_at"])
    scope = token(snapshot["scope"], "scope alias")
    complete = snapshot["catalog_complete"]
    require(type(complete) is bool, "invalid catalogue completeness")
    fresh = captured_at >= fresh_after

    files = {}
    for file in snapshot["files"]:
        file_id = token(file["file_id"], "file alias")
        require(file_id not in files, "duplicate catalogue file alias")
        if file["title_id"] is not None:
            token(file["title_id"], "title alias")
        files[file_id] = file

    refit = snapshot["refit"]
    target, rows, superseded, refit_complete = None, {}, None, None
    if refit is not None:
        refit_complete = refit["complete"]
        require(type(refit_complete) is bool, "invalid refit export completeness")
        fields = ("helper_identity", "fit_version", "producer_sha256",
                  "missing_el_typed", "missing_el_evidence_sha256")
        target = {key: refit["target"][key] for key in fields}
        digest(target["helper_identity"], 64, "helper identity")
        token(target["fit_version"], "fit version")
        digest(target["producer_sha256"], 64, "target producer digest")
        require(type(target["missing_el_typed"]) is bool, "invalid missing-EL capability")
        if target["missing_el_typed"]:
            digest(target["missing_el_evidence_sha256"], 64, "missing-EL proof digest")
        else:
            require(target["missing_el_evidence_sha256"] is None, "unexpected missing-EL proof")
        rows, superseded = current_refits(refit["rows"], files, captured_at)

    inventory = Counter(dict.fromkeys(POPULATION, 0))
    outcomes = Counter(dict.fromkeys(OUTCOMES, 0))
    unmeasured = Counter()
    p7_titles, fel_titles, unmeasured_titles = set(), set(), set()
    p7_without_title = 0
    included_refits = 0
    candidates, unmeasured_files = [], []
    for file_id, file in sorted(files.items()):
        kind = population(file)
        inventory[kind] += 1
        title_id = file["title_id"]
        if file["profile"] == 7:
            if title_id is None:
                p7_without_title += 1
            else:
                p7_titles.add(title_id)
        if kind != "fel":
            continue
        included_refits += file_id in rows
        outcome, gap = measurement(file, rows.get(file_id), target)
        outcomes[outcome] += 1
        if title_id is not None:
            fel_titles.add(title_id)
        if gap:
            unmeasured[gap] += 1
            unmeasured_files.append({"file_id": file_id, "title_id": title_id, "reason": gap})
            if title_id is not None:
                unmeasured_titles.add(title_id)
        if outcome == "potentially_recoverable":
            witness = rows[file_id]["timing_evidence"]
            candidates.append({
                "file_id": file_id, "title_id": title_id,
                "window": witness["window"], "trace_sha256": witness["trace_sha256"],
            })

    measured = inventory["fel"] - outcomes["unmeasured"]
    refusals = sum(outcomes[key] for key in PAIRING_REFUSALS)
    # A non-pairing refusal can stop the helper before later pictures are examined.
    pairing_assessed = measured - outcomes["other_refusal"]
    missing_el_typed = target is not None and target["missing_el_typed"]
    trustworthy = (
        fresh and complete and refit_complete is True and missing_el_typed
        and pairing_assessed == inventory["fel"]
        and not inventory["unknown_profile"] and not inventory["unknown_el_kind"]
    )
    return {
        "version": 1,
        "snapshot": {
            "scope": scope, "captured_at": captured_at.isoformat(),
            "fresh_after": fresh_after.isoformat(), "catalog_complete": complete,
            "fresh": fresh, "refit_export_available": refit is not None,
            "refit_export_complete": refit_complete,
        },
        "population": {
            "files": len(files), "profile_7_files": sum(inventory[k] for k in PROFILE_7_KINDS),
            "files_by_kind": dict(inventory),
            "profile_7_titles": len(p7_titles) if not p7_without_title else None,
            "known_profile_7_title_aliases": len(p7_titles),
            "profile_7_files_without_title_alias": p7_without_title,
        },
        "pairing": {
            "refit_target": target, "missing_el_fix": MISSING_EL_FIX,
            "missing_el_typing": ("unavailable" if target is None else
                                  "verified" if missing_el_typed else "missing"),
            "refit_measurement": {"measured": measured, "settled_fel_files": inventory["fel"]},
            "known_fel_title_aliases": len(fel_titles),
            "known_titles_with_unmeasured_fel": len(unmeasured_titles),
            "outcomes": dict(outcomes), "unmeasured_reasons": dict(unmeasured),
            "unmeasured_files": unmeasured_files,
            "superseded_rows_excluded": superseded,
            "active_non_fel_rows_excluded": len(rows) - included_refits if target else None,
            "observed_refusals": {"refused": refusals, "pairing_assessed": pairing_assessed},
            "complete_for_scope": trustworthy,
            "scope_refusal_rate": (
                refusals / pairing_assessed if trustworthy and pairing_assessed else None
            ),
            "candidates": candidates,
        },
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("export", type=Path, help="offline census JSON")
    parser.add_argument("--fresh-after", required=True, help="ISO 8601 freshness cutoff with offset")
    args = parser.parse_args()
    try:
        with args.export.open(encoding="utf-8") as source:
            result = report(json.load(source), instant(args.fresh_after))
    except (OSError, ValueError, TypeError, KeyError, AttributeError) as exc:
        print(f"census: {exc}", file=sys.stderr)
        return 2
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
