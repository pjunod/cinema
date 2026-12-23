"""Local title preferences. Never persist URLs, names, credentials or mpv track IDs."""
import hashlib
import json
import re

from .cinema import write_json


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()


def title_key(origin, user, item, file, edition, displays, sink, chain):
    viewer = user.get("id") if isinstance(user, dict) else None
    if (not all(type(n) is int and n > 0 for n in (viewer, item, file))
            or not isinstance(origin, str) or not origin or type(edition) is not int or edition < 0
            or not isinstance(sink, str) or not sink
            or not isinstance(chain, str) or not chain
            or not isinstance(displays, list) or not displays
            or not all(isinstance(d, str) and d for d in displays)):
        return None
    return digest([origin, viewer, item, file, edition, sorted(displays), sink, chain])


def track_ref(track):
    """Index plus programme facts, including the full regional/script language tag."""
    language = str(track.get("language") or "").lower().replace("_", "-")
    if not re.fullmatch(r"[a-z]{2,3}(-[a-z0-9]{1,8})*", language):
        language = ""
    return {"index": track["index"], "language": language,
            "identity": digest([track.get(k) for k in ("title", "forced", "downloaded_subtitle_id")])}


def preferred_variant(preferences, tracks):
    """Resolve only explicit, specific mpv language preferences, leaving generic policy to Cinema."""
    if not isinstance(preferences, list):
        return None
    for tag in preferences:
        if not isinstance(tag, str):
            continue
        tag = tag.lower().replace("_", "-")
        if "-" not in tag:
            continue
        matches = [t for t in tracks if type(t.get("index")) is int and track_ref(t)["language"] == tag]
        if matches:
            defaults = [t for t in matches if t.get("default") is True]
            choices = defaults or matches
            return choices[0]["index"] if len(choices) == 1 else None
    return None


def resolve_track(ref, tracks):
    """Never substitute another commentary, language variant or forced track."""
    if ref == -1:
        return -1
    candidates = [track_ref(t) for t in tracks if type(t.get("index")) is int]
    matches = [t["index"] for t in candidates if t["identity"] == ref["identity"]
               and t["language"] == ref["language"]]
    if ref["index"] in matches:
        return ref["index"]
    return matches[0] if len(matches) == 1 and ref["language"] else None


def valid_ref(value):
    return (isinstance(value, dict) and type(value.get("index")) is int and value["index"] >= 0
            and isinstance(value.get("language"), str) and isinstance(value.get("identity"), str)
            and re.fullmatch("[a-f0-9]{64}", value["identity"]))


def valid_choices(data):
    if not isinstance(data, dict):
        return {}
    checks = {
        "quality": lambda v: isinstance(v, str) and (v == "original" or
                                                    re.fullmatch("[1-9][0-9]{0,3}", v) and int(v) <= 2160),
        "brightness": lambda v: v in ("absolute", "relative"),
        "range": lambda v: v == "hdr10plus",
        "audio": valid_ref,
        "subtitle": lambda v: v == -1 or valid_ref(v),
        "zoom": lambda v: type(v) in (int, float) and -2 <= v <= 2,
        "audio_delay": lambda v: type(v) in (int, float) and -60 <= v <= 60,
        "sub_delay": lambda v: type(v) in (int, float) and -60 <= v <= 60,
        "resume": lambda v: type(v) is int and 0 <= v < 2**53,
    }
    return {k: data[k] for k, check in checks.items() if k in data and check(data[k])}


class TitleChoices:
    """One atomic record per scope. A missing identity never becomes a shared key."""
    def __init__(self, directory, key):
        self.path = directory / "titles" / (key + ".json") if key else None
        self.values = {}
        if self.path:
            try:
                self.values = valid_choices(json.loads(self.path.read_text(encoding="utf-8")))
            except (ValueError, OSError):
                pass

    def save(self, **changes):
        values = valid_choices({**self.values, **changes})
        if self.path and values != self.values:
            if values:
                write_json(self.path, values)
            else:
                self.path.unlink(missing_ok=True)
        self.values = values


def quality_menu(decision, available, saved, multiple_editions):
    choices = [dict(row) for row in available]
    candidates = decision.get("quality_candidates")
    for candidate in candidates if isinstance(candidates, list) else []:
        if not isinstance(candidate, dict) or candidate.get("route") != "encode":
            continue
        height = candidate.get("target_height")
        if type(height) is int and 0 < height <= 2160 and not any(c["id"] == str(height) for c in choices):
            choices.append({"id": str(height), "label": f"{height}p", "reason": "Decoder support unconfirmed"})
    if saved and not any(c["id"] == saved for c in choices):
        choices.append({"id": saved, "label": f"{saved}p", "reason": "No longer offered"})
    if multiple_editions:
        for choice in choices:
            if choice["id"] != "auto":
                choice["reason"] = "Keep direct playback for editions"
    return choices


def output_menu(native, tracks, default, selected):
    reason = None
    if not native or default not in ("absolute", "relative"):
        reason = "Needs Cinema’s DV renderer"
    elif not any(t.get("type") == "video" and t.get("selected") and
                 t.get("dolby-vision-profile") in (5, 7, 8) for t in tracks):
        reason = "No active Dolby Vision track"
    if reason:
        selected = "auto"
    return [
        {"id": name, "label": label, "selected": selected == name,
         "reason": None if name == "auto" else reason}
        for name, label in (("auto", "Automatic mapping"), ("relative", "DV · Desktop"),
                            ("absolute", "DV · Absolute"))
    ]


def range_menu(decision, renderer, mode):
    """Dolby Vision or the title's own HDR10+ on its HDR10 base.

    Offered only for a Dolby Vision title the server checked
    (`source.hdr10plus_authored`); the live decision, not the saved choice,
    says which one plays. ``renderer`` is whether mpv can drop Dolby Vision
    metadata, which only a direct play needs.
    """
    decision = decision if isinstance(decision, dict) else {}
    source = decision.get("source") if isinstance(decision.get("source"), dict) else {}
    if source.get("hdr") != "dolby_vision" or source.get("dv_profile") not in (7, 8):
        return []
    authored = source.get("hdr10plus_authored")
    reason = None
    if authored is None:
        reason = "Not checked yet"
    elif authored is not True:
        reason = "No HDR10+ of its own"
    elif mode == "transcode":
        reason = "Original quality only"
    elif mode == "direct" and not renderer:
        reason = "Needs Cinema’s DV renderer"
    playing = decision.get("delivered_hdr10plus") == "copied" and decision.get("delivered_dynamic_range") == "hdr10"
    return [{"id": "auto", "label": "Dolby Vision", "selected": not playing, "choice": "range"},
            {"id": "hdr10plus", "label": "HDR10+ (authored)", "selected": playing,
             "choice": "range", "reason": reason}]


def embedded_ids(kind, tracks, decision):
    """Map actual local IDs to stream indexes only for one-to-one catalogues."""
    local = [t.get("id") for t in tracks if t.get("type") == kind and not t.get("external")]
    sources = decision.get("audio" if kind == "audio" else "subtitles") or []
    indexes = [t.get("index") for t in sources if t.get("source", "embedded") == "embedded"]
    if (len(local) != len(indexes) or not all(type(n) is int for n in local + indexes)
            or len(set(local)) != len(local) or len(set(indexes)) != len(indexes)):
        return {}
    return dict(zip(local, indexes))


def source_index(kind, mpv_id, tracks, decision, direct, split_group, attachments):
    """Translate a local pick only with a known delivery-to-source mapping."""
    if kind == "sub" and mpv_id == -1:
        return -1
    selected = next((t for t in tracks if t.get("type") == kind and t.get("id") == mpv_id), None)
    if selected is None:
        return None
    if selected.get("external"):
        return attachments.get(mpv_id) if kind == "sub" else None
    if kind == "audio" and split_group:
        return split_group.names.get(selected.get("title"))
    if direct:
        return embedded_ids(kind, tracks, decision).get(mpv_id)
    return None
