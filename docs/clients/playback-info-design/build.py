#!/usr/bin/env python3
"""Renders the agreed Cinema playback-info layouts (Fable + Astra, room R-837FFB16).

Reuses the drawing helpers and sample data of the first Fable generator
(base.py, beside this file) and replaces the structure:
Overview is a list of topics, topic pages hold the Source/Sent comparison,
web and iPad dock the panel, phones use a sheet, televisions use a trailing
inspector. Output: project/ (design-canvas artboards), standalone/ (HTML).
"""
import importlib.util
import json
import os

ROOT = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location(
    "base", os.path.join(ROOT, "base.py"))
base = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(base)

PROJECT = os.path.join(ROOT, "project")
STANDALONE = os.path.join(ROOT, "standalone")

ico, ibtn, kv, vid, stage = base.ico, base.ibtn, base.kv, base.vid, base.stage
PLAT = base.PLAT

EXTRA = r"""
.grab{width:36px;height:4px;border-radius:2px;background:#4a5268;margin:8px auto 0;flex:none}
.hd2{display:flex;align-items:center;justify-content:space-between;gap:.6em;padding:.35em .65em .1em 1.25em;flex:none;min-height:52px}
.hd2 .ttl{font-weight:600;font-size:1.07em;display:flex;align-items:center;gap:.15em}
.hd2 .ttl .ibtn{margin-left:-.8em}
.hd2 .pg{color:#9aa2b4;font-size:.86em}
.st{display:flex;align-items:center;gap:.5em;color:#9aa2b4;font-size:.9em}
.st b{font-weight:500;color:#4ade80}
.st.warn b{color:#fbbf24}
.st.warn .dot{background:#fbbf24}
.topics{display:flex;flex-direction:column}
.trow{display:flex;align-items:center;gap:.9em;padding:.72em 0;border-top:1px solid #2a2f3e;min-height:44px;width:100%}
.trow .tt{flex:1 1 auto;min-width:0;display:block}
.trow .tt b{display:block;font-weight:600;font-size:.98em}
.trow .tt span{display:block;color:#b6bccb;font-size:.9em;margin-top:.18em}
.trow .tt span.was{color:#8bb8ff}
.trow .tt span.wrn{color:#fbbf24}
.trow .chev{width:1.1em;height:1.1em;color:#6b7385;flex:none}
.trow .val{color:#9aa2b4;font-size:.9em;flex:none}
.trow.plain .tt b{font-weight:500}
.cmp td.chg::before{content:"→ "}
.grp{position:relative}
.prov{font-size:.82em;margin-top:.55em}
.strip .sbtn{min-width:32px;min-height:32px;display:grid;place-items:center;color:#9aa2b4;margin:-.3em -.35em -.3em 0}
.strip .sbtn svg{width:1.25em;height:1.25em}
.cap{position:absolute;text-align:center;color:#fff;font-weight:500;text-shadow:0 2px 6px #000,0 0 2px #000;line-height:1.3}
/* ten-foot trailing inspector */
.tvx .pi{border-left:1px solid #2a2f3e}
.tvx .hd2{padding:0;min-height:0}
.tvx .trow.focus{background:#dcdfe6;margin:0 -12px;padding-left:12px;padding-right:12px;width:auto;border-top-color:transparent;border-radius:8px;
  transform:scale(1.05);box-shadow:0 16px 40px rgba(0,0,0,.6);position:relative;z-index:1}
.tvx .trow.focus .tt b{color:#0e0f13}
.tvx .trow.focus .tt span{color:#3b4254}
.tvx .trow.focus .tt span.was{color:#17408a}
.tvx .trow.focus .chev,.tvx .trow.focus .val{color:#3b4254}
.tvx .trow.focus + .trow{border-top-color:transparent}
.gtv .trow.focus{border-radius:12px}
.tvx .grp.focus{background:#14161d;box-shadow:0 0 0 12px #14161d,0 0 0 16px #dcdfe6,0 16px 40px 16px rgba(0,0,0,.6);border-radius:2px;
  transform:scale(1.02);position:relative;z-index:1}
.tvx .hint{color:#9aa2b4;font-size:var(--s);display:flex;gap:32px;white-space:nowrap;flex:none}
.tvx .hint b{color:#e8eaf0;font-weight:600}
"""
# Rules from docs/clients/UI-DESIGN-REFERENCE.md and MARQUEE-DESIGN-CONTRACT.md,
# applied over the two older style blocks:
#   §1.1  three type levels (title --t, body 1em, secondary --s) and two weights (400, 600)
#   §1.5  spacing on the 4-pt scale: 4 8 12 16 24 32 48
#   §2    status is icon plus label plus colour; targets 44 pt (Apple, web panel) and 48 dp (Android)
#   §3    television text never under 23 pt, panel content inside the safe area
#   §6    nothing translucent behind text over video
# Values use the interface face with tabular figures; no second typeface.
REF = r"""
.stage{--s:.8em;--t:1.3em;font-variant-numeric:tabular-nums}
.web{--s:.857em;--t:1.714em}
.eyebrow,.cmp thead th{font-family:inherit;font-size:var(--s);font-weight:600;letter-spacing:.04em}
.pi-name{font-size:1em;margin-top:4px}
.pi-state{font-size:var(--s);margin-top:4px;gap:8px}
.pi-hd{padding:16px 24px 8px}
.pi-acts{margin:-8px -12px 0 0;gap:4px}
.tabs{gap:16px;padding:0 24px}
.tab{font-size:1em;font-weight:400;padding:12px 0}
.tab.on{font-weight:600}
.body{padding:16px 24px 24px;gap:24px}
.verdict{font-size:var(--t);display:flex;align-items:center;gap:8px;letter-spacing:0}
.reason{font-size:1em;margin-top:8px}
.sec>.eyebrow{padding-bottom:8px}
.kv{padding:8px 0;gap:16px}
.kv .k{font-size:1em}
.kv .v{font-family:inherit;font-size:1em}
.kv .v small{font-size:var(--s);margin-top:4px}
.note{font-size:var(--s)}
.cmp th,.cmp td{padding:8px 12px 8px 0}
.cmp thead th{padding:0 12px 8px 0}
.cmp tbody th{font-size:1em}
.cmp td{font-family:inherit;font-size:1em}
.cmp td small{font-size:var(--s);margin-top:4px}
.dg{margin-bottom:24px}
.dg .eyebrow{padding-bottom:8px}
.dr{font-size:1em;padding:4px 0;gap:16px;min-height:32px;align-items:center}
.dr .v{font-family:inherit;font-size:1em}
.tbtn{font-size:1em;font-weight:600;padding:0 16px}
.strip{font-family:inherit;background:#0e0f13;gap:16px;padding:8px 12px}
.strip b{font-weight:600}
.strip .sbtn{margin:-4px -4px -4px 0}
.hd2{padding:4px 8px 0 16px;gap:8px}
.hd2 .ttl{font-size:1em;gap:4px}
.hd2 .ttl .ibtn{margin-left:-12px}
.hd2 .pg{font-size:var(--s)}
.st{font-size:var(--s);gap:8px}
.st b{font-weight:600}
.trow{gap:12px;padding:12px 0}
.trow .tt b{font-size:1em}
.trow .tt span{font-size:var(--s);margin-top:4px;display:flex;align-items:center;gap:4px}
.trow .val{font-size:1em}
.trow.plain .tt b{font-weight:400}
.prov{font-size:var(--s);margin-top:8px}
.phone .hd2{padding:4px 8px 0 16px}
.phone .tabs{gap:16px;padding:0 16px}
.phone .kv{padding:8px 0}
.phone .body{padding:12px 16px 16px;gap:24px}
.phone .cmp th,.phone .cmp td{padding-top:8px;padding-bottom:8px}
.phone .sec>.eyebrow{padding-bottom:8px}
.phone .trow{padding:8px 0}
.android .trow{min-height:48px}
.android .ibtn{min-width:48px;min-height:48px}
.android .tbtn{min-height:48px}
/* status and method icons: fixed glyph, label and colour role */
.si{width:1em;height:1em;flex:none}
.si.ok{color:#4ade80}
.si.warn{color:#fbbf24}
.si.info{color:#8bb8ff}
.si.acc{color:#6ea8fe}
.verdict .si{width:.9em;height:.9em}
.kv .v .si,.strip .si{display:inline-block;vertical-align:-.14em;margin-right:.3em}
.st.warn .si,.pi-state.warn{color:#fbbf24}
/* ten-foot: body 29 pt (tvOS) and 28 px (Android TV); secondary never under 23 pt on tvOS */
.tvx .hd2{padding:0;min-height:0}
.tvx .hd2 .ttl.big{font-size:var(--t)}
.tvx .hd2 .ttl.lbl{font-size:var(--s);color:#9aa2b4}
.tvx .trow{padding:16px 0}
.tvx .kv .k,.tvx .cmp tbody th,.tvx .dr .k{font-size:var(--s)}
.tvx .cmp th,.tvx .cmp td{padding-right:8px}
.tvx .trow.focus .si{color:inherit}
.tvx .dg{margin-bottom:32px}
.tvx .strip{color:#dcdfe6;padding:12px 16px;gap:24px}
.tvx .strip b{color:#dcdfe6}
"""
base.CSS = base.CSS + EXTRA + REF

I_CHEV = '<path d="M9 5l7 7-7 7"></path>'
I_EXPAND = '<path d="M9 5h10v10M19 5L6 18"></path>'
I_PLAY = '<path d="M8 5.5v13l11-6.5z" fill="currentColor"></path>'
I_CLOCK = '<circle cx="12" cy="12" r="8.5"></circle><path d="M12 7.5V12l3 2"></path>'
I_WARN = '<path d="M12 4.5l8.5 15h-17z"></path><path d="M12 10.5v4M12 17v.4"></path>'
I_CHECK = '<circle cx="12" cy="12" r="8.5"></circle><path d="M8.3 12.3l2.6 2.6 4.8-5.4"></path>'
I_SWAP = '<path d="M5 9h13l-3.2-3.2M19 15H6l3.2 3.2"></path>'
I_INFO = '<circle cx="12" cy="12" r="8.5"></circle><path d="M12 11.5v5M12 7.6v.4"></path>'
I_DOWN = '<circle cx="12" cy="12" r="8.5"></circle><path d="M12 7.5v8M8.7 12.4l3.3 3.3 3.3-3.3"></path>'


def si(path, tone=""):
    """A status or method glyph. Status is never colour alone (design reference §2)."""
    return (f'<svg class="si {tone}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" '
            f'stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">{path}</svg>')


# The playback-method vocabulary of the design reference §4 and the Marquee badge:
# the same word, glyph and colour role as the badge beside the title.
METHOD = {"Direct play": ("Direct Play", I_CHECK, "ok"), "Remux": ("Direct Stream", I_SWAP, "info"),
          "Transcode": ("Transcode", I_WARN, "warn"), "Downloaded": ("Offline", I_DOWN, "ok")}


def state_icon(sc):
    if sc.get("starting"):
        return si(I_CLOCK, "warn")
    if sc.get("warn"):
        return si(I_WARN, "warn")
    return si(I_PLAY, "ok")


# ----------------------------------------------------------------- scenarios

def res_name(res):
    return {"3840×2160": "4K", "1920×1080": "1080p", "1920×1080i": "1080i"}.get(res, res)


def scenario(kind, p):
    """The first generator's sample data plus the summaries the topic rows need."""
    web = p["id"] == "web"
    if kind in ("transcode", "starting", "buffering"):
        sc = base.sc_transcode(p)
        sc["pic"] = sc["screen_line"]
        sc["pic_was"] = f'{res_name(sc["src"]["res"])} {base.short(sc["src"]["rng"])} → {res_name(sc["sent"]["res"])} {base.short(sc["sent"]["rng"]).split(" · ")[0]}'
        sc["aud"] = "English · " + sc["asent_line"]
        sc["aud_was"] = f'{sc["asrc_line"]} → {sc["asent_line"]}'
        sc["subs"] = sc["subs_track"]
        sc["health"] = f'{sc["buf"]:.1f} s buffered · 0 interruptions'
        if kind == "starting":
            sc.update(state="Starting · 4 s", warn=True, reason="Waiting for the first video frame.", starting=True)
        if kind == "buffering":
            sc.update(state="Buffering", warn=True, buf=0.0, stalls="2",
                      health="0.0 s buffered · 2 interruptions", health_warn=True)
    elif kind == "direct":
        sc = base.sc_direct(p)
        sc["pic"], sc["pic_was"] = sc["screen_line"], "Original quality"
        sc["aud"], sc["aud_was"] = "English · " + sc["asrc_line"], None
        sc["subs"] = "Off"
        sc["health"] = f'{sc["buf"]:.1f} s buffered · 0 interruptions'
    elif kind in ("live", "live-nosignal"):
        sc = base.sc_live(p)
        sc["pic"] = "1920×1080 · SDR"
        sc["pic_was"] = "MPEG-2 → H.264" if web else "Original picture, repackaged"
        sc["aud"], sc["aud_was"] = "English · AC-3 5.1", None
        sc["subs"] = "English · CEA-608"
        sc["subs_track"], sc["subs_how"] = "English · CEA-608", f'Drawn over the picture by this {p["dev"]}'
        sc["health"] = f'{sc["buf"]:.1f} s buffered'
        sc["sent"] = dict(res="1920×1080", rng="SDR", codec="H.264 High" if web else "MPEG-2",
                          rate="8.0 Mb/s" if web else "14.8 Mb/s", fps="29.97 fps")
        sc["live_line"] = f'{sc["edge"]} behind live edge · 88% quality'
        if kind == "live-nosignal":
            sc["signal"] = []
            sc["live_line"] = f'{sc["edge"]} behind live edge'
        sc["state"] = "Playing"
        sc["need"] = sc["sent"]["rate"]
    else:
        sc = base.sc_offline(p)
        sc["pic"], sc["pic_was"] = sc["screen_line"], None
        sc["aud"], sc["aud_was"] = "English · " + sc["asrc_line"], None
        sc["subs"] = "Off"
        sc["state"] = "Playing"
    sc["k2"] = kind
    sc["verdict"], sc["vicon"], sc["vtone"] = METHOD[sc["verdict"]]
    if sc["verdict"] == "Transcode" and p["id"] in ("android", "gtv"):
        sc["vicon"], sc["vtone"] = I_INFO, "info"  # Android's badge: Marquee contract §5
    if sc["kind"] == "live":
        sc["cont"], sc["cont_sent"] = "MPEG-TS", "HLS · fMP4"
    elif sc["kind"] == "transcode":
        sc["cont"], sc["cont_sent"] = "Matroska", "HLS · fMP4"
    else:
        sc["cont"] = "Matroska" if p["id"] in ("gtv", "tvos") else "MP4"
    return sc


def pages_for(sc):
    if sc.get("starting"):
        return ["Overview", "Diagnostics"]
    pg = ["Overview", "Picture", "Audio"]
    if sc["kind"] != "offline":
        pg.append("Health")
    if sc["kind"] == "live":
        pg.append("Live")
    pg.append("Diagnostics")
    return pg


TITLE = dict(Overview="Playback info", Picture="Picture", Audio="Audio and subtitles", Health="Playback health",
             Live="Live TV", Diagnostics="Diagnostics")


# ----------------------------------------------------------------- pieces

def grp(title, *rows):
    head = f'<div class="eyebrow">{title}</div>' if title else ""
    return f'<section class="sec grp">{head}{"".join(rows)}</section>'


def trow(title, line=None, was=None, warn=False, focus=False, val=None, plain=False):
    cls = "trow" + (" focus" if focus else "") + (" plain" if plain else "")
    l1 = f'<span class="{"wrn" if warn else ""}">{si(I_WARN) if warn else ""}{line}</span>' if line else ""
    l2 = f'<span class="was">{was}</span>' if was else ""
    tail = f'<span class="val">{val}</span>' if val else f'<svg class="chev" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">{I_CHEV}</svg>'
    return f'<button class="{cls}"><span class="tt"><b>{title}</b>{l1}{l2}</span>{tail}</button>'


def state_line(sc):
    return (f'<div class="st{" warn" if sc.get("warn") else ""}">{state_icon(sc)}<b>{sc["state"]}</b>'
            f'<span>· {sc["title"]}</span></div>')


def overview(sc, p, mode):
    tv = mode == "tv"
    reason = sc["reason"]
    if mode in ("tv", "sheet", "side") and sc["kind"] == "transcode" and not sc.get("starting"):
        reason = f'This {p["dev"]} can’t play Dolby Vision profile 7 or TrueHD.'
    head = "" if mode == "dock" else state_line(sc)
    v = f'<div>{head}<div class="verdict" style="margin-top:{"4px" if head else "0"}">{si(sc["vicon"], sc["vtone"])}{sc["verdict"]}</div><div class="reason">{reason}</div></div>'
    rows = []
    if sc.get("starting"):
        rows.append(trow("Player picture", "Not reported", focus=tv))
    else:
        rows.append(trow("Player picture", sc["pic"], sc.get("pic_was"), focus=tv))
        rows.append(trow("Audio", sc["aud"], sc.get("aud_was")))
        rows.append(trow("Subtitles", sc["subs"]))
        if sc["kind"] != "offline":
            rows.append(trow("Playback health", sc["health"], warn=sc.get("health_warn", False)))
        if sc["kind"] == "live":
            rows.append(trow("Live edge and reception", sc["live_line"]))
    rows.append(trow("Diagnostics", plain=True))
    if tv:
        rows.append(trow("Stats strip", val="Off", plain=True))
    return v + f'<div class="topics">{"".join(rows)}</div>'


def prov(sc):
    """Says where the second column comes from. A plan is labelled Planned, never Sent."""
    if sc["kind"] in ("transcode", "live"):
        return '<div class="note prov">Sent: reported by the server for this session</div>'
    return ""


def picture(sc, p, mode):
    s = sc["src"]
    w = (22, 34, 44) if mode == "tv" else (26, 34, 40)
    if sc["kind"] in ("transcode", "live") and sc["sent"] != s:
        t = sc["sent"]
        top = base.cmp_table("Source", "Sent", [
            ("Resolution", s["res"], t["res"], s["res"] != t["res"]),
            ("Range", base.short(s["rng"]), base.short(t["rng"]), s["rng"] != t["rng"]),
            ("Codec", s["codec"], t["codec"], s["codec"] != t["codec"]),
            ("Bitrate", s["rate"], t["rate"], s["rate"] != t["rate"]),
            ("Frame rate", s["fps"], t["fps"], s["fps"] != t["fps"]),
            ("Container", sc["cont"], sc["cont_sent"], sc["cont"] != sc["cont_sent"]),
        ], widths=w)
    else:
        top = base.one_table("File, sent unchanged", [
            ("Resolution", s["res"]), ("Range", base.short(s["rng"])), ("Codec", s["codec"]),
            ("Bitrate", s["rate"]), ("Frame rate", s["fps"]), ("Container", sc["cont"])])
    size = sc["pic"].split(" · ")[0]
    rows = [kv("Display size", size), kv("Rendered as", sc.get("rendered", s["rng"]))]
    if p["fps"]:
        rows.append(kv("Measured rate", "23.98 fps"))
    out = [grp(None, top + prov(sc)), grp("Player", *rows)]
    if sc.get("hdr"):
        hdr = [("Mapped for" if k == "Display target" else k, v) for k, v in sc["hdr"]]
        out.append(grp("Dolby Vision", *[kv(k, v) for k, v in hdr]))
    return out


def audio(sc, p, mode):
    a = sc["asrc"]
    if sc["kind"] == "transcode":
        b = sc["asent"]
        top = base.cmp_table("Source", "Sent", [
            ("Codec", a["codec"], b["codec"], a["codec"] != b["codec"]),
            ("Channels", a["ch"], b["ch"], a["ch"] != b["ch"]),
            ("Bitrate", a["rate"], b["rate"], a["rate"] != b["rate"]),
            ("Language", a["lang"], b["lang"], False),
        ], widths=(20, 36, 44) if mode == "tv" else (26, 34, 40))
    else:
        top = base.one_table("Track, sent unchanged", [
            ("Codec", a["codec"]), ("Channels", a["ch"]), ("Bitrate", a["rate"]), ("Language", a["lang"])])
    sel = kv("Selected track", "English · Main mix")
    if p["id"] == "web":
        route = grp("Player", sel, kv("Output channels", "6", "The browser does not report the route"))
    else:
        route = grp("Player", sel, kv("Output route", p["out"], "Reported by the device"))
    if sc.get("subs_track"):
        subs = grp("Subtitles", kv("Track", sc["subs_track"]), kv("Shown by", sc["subs_how"]))
    else:
        subs = grp("Subtitles", kv("Track", "Off"))
    return [grp(None, top + prov(sc)), route, subs]


def health(sc, p, mode):
    dev = [kv("Device buffer", f'{sc["buf"]:.1f} s', "Media ahead of the playhead"),
           kv("Buffering interruptions", sc["stalls"])]
    if p["frames"]:
        dev.append(kv("Dropped frames", sc["dropped"]))
    if sc.get("ttff"):
        dev.append(kv("Started in", sc["ttff"]))
    net = [kv("Download rate", sc["net"], "Player estimate"), kv("Stream bitrate", sc["need"])]
    out = [grp("Player", *dev), grp("Network", *net)]
    if sc["k2"] in ("transcode", "buffering"):
        out.append(grp("Server",
                       kv("State", si(I_PLAY, "acc") + "Running"),
                       kv("Ready on server", "96.0 s" if sc["k2"] == "transcode" else "0.0 s"),
                       kv("Encoder", sc["encoder"]),
                       kv("Encode speed", sc["speed"], "Recent, times real time")))
    elif sc["kind"] == "live":
        out.append(grp("Server", kv("State", si(I_PLAY, "acc") + "Running"), kv("Encoder", sc["encoder"])))
    else:
        out.append('<div class="note">The file is sent as stored. No server conversion is running, so there is no server section.</div>')
    return out


def live(sc, p, mode):
    out = [grp("Live edge", kv("Behind the live edge", sc["edge"], "To the newest media; broadcast delay is unknown"))]
    if sc["signal"]:
        out.append(grp("Reception", *[kv(k, v) for k, v in sc["signal"]]))
    return out


def availability(sc, p):
    rows = [("Source read", "No measurement exists")]
    if sc["k2"] == "live-nosignal":
        rows.append(("Reception", "This tuner reports no signal data"))
    if p["id"] in ("ios", "ipad", "tvos"):
        rows.append(("Dropped frames", "Not exposed by this player"))
    if p["id"] == "web":
        rows.append(("Audio route", "Not reported by the browser"))
    return ("Data availability", rows)


def diagnostics(sc, p, mode):
    elsewhere = ("Player state", "Method", "Stream rate", "Observed download rate", "Frames", "Frame rate",
                 "Encode speed", "Ready on server")
    groups = []
    for t, rows in base.diag_groups(sc, p):
        if t == "Surface":
            continue
        if t == "Server pipeline":
            groups += [("Production", [("Producer", "Running"), ("Production actual", "96.0 s"),
                                       ("Production target", "120 s"), ("Suspend count", "0")]),
                       ("Ready window", [("Published end", "42:48"), ("Fetched end", "41:40")]),
                       ("Requests and delivery", [("HTTP wait", "0 active"), ("Server response rate", "14.6 Mb/s"),
                                                  ("Server responses completed", "1.2 GB"),
                                                  ("Status sample age", "1.1 s")])]
            continue
        groups.append((t, [r for r in rows if r[0] not in elsewhere]))
    groups.append(availability(sc, p))
    out = []
    if mode != "tv":
        icon = base.I_COPY if p["id"] == "web" else base.I_SHARE
        out.append(f'<div><button class="tbtn">{ico(icon)}{p["share"].replace(" to server", "")}</button></div>')
    elif sc["kind"] == "transcode":
        groups = groups[:2]
    body = "".join(base.dgroup(t, r).replace('class="dg"', 'class="dg grp"') for t, r in groups)
    out.append(f'<div>{body}</div>')
    return out


PAGES = dict(Picture=picture, Audio=audio, Health=health, Live=live, Diagnostics=diagnostics)


def tv_paged(sc, page):
    """Television pages never scroll: a page shows whole groups and the rest move to the next page."""
    return sc["kind"] == "transcode" and page in ("Picture", "Diagnostics")


def body_html(sc, p, page, mode):
    if page == "Overview":
        return overview(sc, p, mode)
    parts = PAGES[page](sc, p, mode)
    if mode == "tv" and tv_paged(sc, page) and page != "Diagnostics":
        parts = parts[:2]
    html = "".join(parts)
    if mode == "tv":
        html = html.replace('grp"', 'grp focus"', 1)
    return html


def tabs(sc, active):
    short = dict(Overview="Overview", Picture="Picture", Audio="Audio", Health="Health", Live="Live", Diagnostics="Diagnostics")
    return ('<div class="tabs" role="tablist">' + "".join(
        f'<button class="tab{" on" if t == active else ""}" role="tab" aria-selected="{"true" if t == active else "false"}">{short[t]}</button>'
        for t in pages_for(sc)) + "</div>")


def panel(sc, p, page, style, px, mode, thumb=None, pinned=False):
    pin = ibtn(base.I_PIN, "Keep a stats strip on screen", on=pinned)
    close = ibtn(base.I_CLOSE, "Close playback info")
    th = f'<i class="thumb" style="top:{thumb[0]}px;height:{thumb[1]}px"></i>' if thumb else ""
    if mode == "dock":
        head = base.header(sc, p, pin + close) + tabs(sc, page)
        head = head.replace('<i class="dot"></i>', state_icon(sc))
        if sc.get("warn"):
            head = head.replace('<div class="pi-state">', '<div class="pi-state warn">')
    else:
        grab = '<div class="grab"></div>' if mode == "sheet" else ""
        if page == "Overview":
            head = f'{grab}<div class="hd2"><span class="ttl">Playback info</span><div class="pi-acts" style="margin:0">{pin}{close}</div></div>'
        else:
            head = (f'{grab}<div class="hd2"><span class="ttl">{ibtn(base.I_BACK, "Overview")}{TITLE[page]}</span>'
                    f'<div class="pi-acts" style="margin:0">{close}</div></div>')
    return (f'<aside class="pi" aria-label="Playback info" style="{style};font-size:{px}px">{head}'
            f'<div class="body">{body_html(sc, p, page, mode)}</div>{th}</aside>')


def strip(sc, p, style, px, buttons=True):
    parts = [f'<b>{si(sc["vicon"], sc["vtone"])}{sc["verdict"]}</b>', f'<span>{sc["pic"]}</span>', f'<span>Buffer <b>{sc["buf"]:.1f} s</b></span>',
             f'<span>{sc["aud"].replace("English · ", "")}</span>']
    if sc.get("net"):
        parts.append(f'<span>{sc["net"]}</span>')
    if buttons:
        parts.append(f'<button class="sbtn" aria-label="Open playback info">{ico(I_EXPAND)}</button>'
                     f'<button class="sbtn" aria-label="Hide stats strip">{ico(base.I_CLOSE)}</button>')
    return f'<div class="strip" style="{style};font-size:{px}px" aria-label="Playback stats">{"".join(parts)}</div>'


# ----------------------------------------------------------------- boards

def web_board(page, sc, thumb=None):
    p = PLAT["web"]
    W, H, PW = 1440, 810, 456
    vw = W - PW
    vh = round(vw * 9 / 16)
    vy = (H - vh) // 2
    inner = vid(0, vy, vw, vh) + base.chrome_top(sc["title"], 16, 8, vw - 32, 15)
    if sc["kind"] != "live":
        inner += base.timeline(20, H - 62, vw - 40, 14)
    inner += panel(sc, p, page, f"left:{vw}px;top:0;width:{PW}px;height:{H}px;border-left:1px solid #2a2f3e", 14,
                   "dock", thumb=thumb)
    return stage(W, H, inner, "web")


def web_strip_board():
    p = PLAT["web"]
    sc = scenario("direct", p)
    W, H = 1440, 810
    inner = vid(0, 0, W, H) + base.chrome_top(sc["title"], 16, 8, W - 32, 15, info_on=False)
    inner += strip(sc, p, "left:24px;top:72px", 13)
    inner += base.timeline(20, H - 62, W - 40, 14, pos="12:40", pct=10, buf=16)
    return stage(W, H, inner, "web")


def phone_sheet(plat, page, sc, W, H, safe_top, px=None, thumb=None):
    px = px or (17 if plat == "ios" else 16)  # iOS Body, Material bodyLarge
    p = PLAT[plat]
    vh = round(W * 9 / 16)
    top = safe_top + vh
    radius = "14px 14px 0 0" if plat == "ios" else "24px 24px 0 0"
    inner = vid(0, safe_top, W, vh)
    inner += panel(sc, p, page, f"left:0;top:{top}px;width:{W}px;height:{H - top}px;border-radius:{radius};"
                                f"border-top:1px solid #2a2f3e", px, "sheet", thumb=thumb)
    return stage(W, H, inner, "phone " + plat)


def phone_side(plat, page, sc, W=844, H=390, PW=364, px=17, thumb=None):
    p = PLAT[plat]
    vw = W - PW
    vh = round(vw * 9 / 16)
    inner = vid(0, (H - vh) // 2, vw, vh)
    inner += panel(sc, p, page, f"left:{vw}px;top:0;width:{PW}px;height:{H}px;border-left:1px solid #2a2f3e", px,
                   "side", thumb=thumb)
    return stage(W, H, inner, "phone " + plat)


def ipad_board(page, sc):
    p = PLAT["ipad"]
    W, H, PW = 1180, 820, 440
    vw = W - PW
    vh = round(vw * 9 / 16)
    vy = (H - vh) // 2
    inner = vid(0, vy, vw, vh) + base.chrome_top(sc["title"], 16, 24, vw - 32, 16)
    inner += base.timeline(20, H - 70, vw - 40, 14)
    inner += panel(sc, p, page, f"left:{vw}px;top:0;width:{PW}px;height:{H}px;border-left:1px solid #2a2f3e", 17, "dock")
    return stage(W, H, inner, "pad")


# Safe area and body size: tvOS 60 pt top and bottom, 80 pt sides, body 29 pt;
# Android TV 27 dp and 48 dp (54 px and 96 px at 1080p), body about 28 px.
# The trailing padding is the safe area plus 28 pt, which is what a focused row grows by.
TV_SAFE = {"tvos": ("60px 108px 60px 40px", 29), "gtv": ("54px 124px 54px 40px", 28)}


def tv_board(plat, page, sc, caption=None):
    p = PLAT[plat]
    W, H, PW = 1920, 1080, 768
    x = W - PW
    pages = pages_for(sc)
    inner = vid(0, 0, W, H)
    if caption:
        inner += f'<div class="cap" style="left:96px;width:{x - 192}px;bottom:84px;font-size:40px">{caption}</div>'
    if page == "Overview":
        head = '<div class="hd2"><span class="ttl lbl">Playback info</span></div>'
        hint = '<span><b>▲ ▼</b> Move</span><span><b>Select</b> Open</span><span><b>Back</b> Close</span>'
    else:
        n = pages.index(page) + 1
        more = ' · page 1 of 2' if tv_paged(sc, page) else ""
        head = f'<div class="hd2"><span class="ttl big">{TITLE[page]}</span><span class="pg">{n} of {len(pages)}{more}</span></div>'
        hint = '<span><b>◀ ▶</b> Topic</span><span><b>▲ ▼</b> Section</span><span><b>Back</b> Close</span>'
    body = f'<div class="body" style="padding:24px 0 0;gap:32px">{body_html(sc, p, page, "tv")}</div>'
    foot = f'<div class="hint">{hint}</div>'
    cls = "tvx gtv" if plat == "gtv" else "tvx"
    pnl = (f'<aside class="pi" aria-label="Playback info" style="left:{x}px;top:0;width:{PW}px;height:{H}px;'
           f'padding:{TV_SAFE[plat][0]};font-size:{TV_SAFE[plat][1]}px">{head}{body}{foot}</aside>')
    return stage(W, H, inner + pnl, cls)


def tv_strip_board(plat):
    p = PLAT[plat]
    sc = scenario("transcode", p)
    W, H = 1920, 1080
    inner = vid(0, 0, W, H) + strip(sc, p, "left:96px;top:60px", 23, buttons=False)
    return stage(W, H, inner, "tvx")


# The Marquee trial palette (docs/clients/MARQUEE-DESIGN-CONTRACT.md §2), keyed by the
# default-palette value each role is drawn with here. A board marked palette="marquee"
# is the same markup with only these values swapped, which is the point: the design
# names roles, and a palette decides the colours.
MARQUEE = {"#2a2f3e": "#2D3039", "#222733": "#2D3039", "#e8eaf0": "#EEEFF2", "#9aa2b4": "#B0B3BC",
           "#b6bccb": "#B0B3BC", "#6ea8fe": "#E8B04A", "#8bb8ff": "#6CA8F0", "#4ade80": "#4CC38A",
           "#fbbf24": "#F0B429", "#14161d": "#16181D", "#6b7385": "#8A8E99"}


def recolour(html, board):
    if board.get("palette") != "marquee":
        return html
    for a, b_ in MARQUEE.items():
        html = html.replace(a, b_)
    return html


def boards():
    b = []

    def add(name, title, w, h, html, row, palette=None):
        b.append(dict(name=name, title=title, w=w, h=h, html=html, row=row, palette=palette))

    web = PLAT["web"]
    add("Main", "Web · Overview · transcode", 1440, 810, web_board("Overview", scenario("transcode", web)), "web")
    add("WebPicture", "Web · Picture · transcode", 1440, 810, web_board("Picture", scenario("transcode", web)), "web")
    add("WebHealth", "Web · Playback health · transcode", 1440, 810, web_board("Health", scenario("transcode", web)), "web")
    add("WebLive", "Web · Live TV page", 1440, 810, web_board("Live", scenario("live", web)), "web")
    add("WebDiagnostics", "Web · Diagnostics · transcode", 1440, 810,
        web_board("Diagnostics", scenario("transcode", web), thumb=(150, 380)), "web")
    add("WebStarting", "Web · Overview · starting", 1440, 810, web_board("Overview", scenario("starting", web)), "web")
    add("WebStrip", "Web · stats strip · direct play", 1440, 810, web_strip_board(), "web")
    add("WebOverviewMarquee", "Web · Overview · Marquee palette", 1440, 810,
        web_board("Overview", scenario("transcode", web)), "web", palette="marquee")

    ios = PLAT["ios"]
    add("IPhoneOverview", "iPhone · Overview · transcode", 390, 844,
        phone_sheet("ios", "Overview", scenario("transcode", ios), 390, 844, 47), "iphone")
    add("IPhoneOverviewDirect", "iPhone · Overview · direct play", 390, 844,
        phone_sheet("ios", "Overview", scenario("direct", ios), 390, 844, 47), "iphone")
    add("IPhoneOverviewBuffering", "iPhone · Overview · buffering", 390, 844,
        phone_sheet("ios", "Overview", scenario("buffering", ios), 390, 844, 47), "iphone")
    add("IPhoneAudio", "iPhone · Audio and subtitles · transcode", 390, 844,
        phone_sheet("ios", "Audio", scenario("transcode", ios), 390, 844, 47, thumb=(72, 380)), "iphone")
    add("IPhoneLandscapeHealth", "iPhone landscape · Playback health · transcode", 844, 390,
        phone_side("ios", "Health", scenario("transcode", ios), thumb=(70, 190)), "iphone")

    an = PLAT["android"]
    add("AndroidOverview", "Android phone · Overview · transcode", 412, 915,
        phone_sheet("android", "Overview", scenario("transcode", an), 412, 915, 40), "android")
    add("AndroidPicture", "Android phone · Picture · transcode", 412, 915,
        phone_sheet("android", "Picture", scenario("transcode", an), 412, 915, 40, thumb=(76, 430)), "android")
    add("AndroidOverviewDownloaded", "Android phone · Overview · downloaded", 412, 915,
        phone_sheet("android", "Overview", scenario("offline", an), 412, 915, 40), "android")
    add("AndroidDiagnostics", "Android phone · Diagnostics · direct play", 412, 915,
        phone_sheet("android", "Diagnostics", scenario("direct", an), 412, 915, 40), "android")

    ipad = PLAT["ipad"]
    add("IPadOverview", "iPad · Overview · transcode", 1180, 820, ipad_board("Overview", scenario("transcode", ipad)), "ipad")
    add("IPadPicture", "iPad · Picture · transcode", 1180, 820, ipad_board("Picture", scenario("transcode", ipad)), "ipad")

    tv = PLAT["tvos"]
    add("AppleTVOverview", "Apple TV · Overview · transcode", 1920, 1080,
        tv_board("tvos", "Overview", scenario("transcode", tv), caption="We sail at first light."), "appletv")
    add("AppleTVPicture", "Apple TV · Picture · transcode", 1920, 1080, tv_board("tvos", "Picture", scenario("transcode", tv)), "appletv")
    add("AppleTVHealth", "Apple TV · Playback health · transcode", 1920, 1080, tv_board("tvos", "Health", scenario("transcode", tv)), "appletv")
    add("AppleTVDiagnostics", "Apple TV · Diagnostics · transcode", 1920, 1080, tv_board("tvos", "Diagnostics", scenario("transcode", tv)), "appletv")
    add("AppleTVStrip", "Apple TV · stats strip", 1920, 1080, tv_strip_board("tvos"), "appletv")
    add("AppleTVOverviewMarquee", "Apple TV · Overview · Marquee palette", 1920, 1080,
        tv_board("tvos", "Overview", scenario("transcode", tv), caption="We sail at first light."), "appletv",
        palette="marquee")

    g = PLAT["gtv"]
    add("GoogleTVOverview", "Google TV · Overview · direct play", 1920, 1080, tv_board("gtv", "Overview", scenario("direct", g)), "googletv")
    add("GoogleTVAudio", "Google TV · Audio and subtitles · transcode", 1920, 1080, tv_board("gtv", "Audio", scenario("transcode", g)), "googletv")
    add("GoogleTVLive", "Google TV · Live TV page · no tuner data", 1920, 1080, tv_board("gtv", "Live", scenario("live-nosignal", g)), "googletv")
    add("GoogleTVDiagnostics", "Google TV · Diagnostics · direct play", 1920, 1080, tv_board("gtv", "Diagnostics", scenario("direct", g)), "googletv")
    return b


def main():
    os.makedirs(PROJECT, exist_ok=True)
    os.makedirs(STANDALONE, exist_ok=True)
    bs = boards()
    canvas = {"v": 3, "createdOnFiles": {"v": 1, "at": "2026-12-12T22:00:00Z"},
              "title": "Cinema playback info: agreed proposal", "launch": {"view": "canvas"}, "pages": [],
              "boards": {}, "order": [], "notes": {}, "designSystems": []}
    y = 0
    for key, label in base.ROWS:
        row = [x for x in bs if x["row"] == key]
        x0 = 0
        rowh = max(x["h"] for x in row)
        roww = sum(x["w"] for x in row) + 80 * (len(row) - 1)
        canvas["notes"][f"t-{key}"] = {"x": 0, "y": y - 240, "text": label, "kind": "title1", "maxW": roww}
        for bd in row:
            path = f'{bd["name"]}.dc.html'
            canvas["boards"][path] = {"x": x0, "y": y, "w": bd["w"], "h": bd["h"], "title": bd["title"]}
            canvas["order"].append(path)
            with open(os.path.join(PROJECT, path), "w") as f:
                f.write(recolour(base.dc_html(bd), bd))
            with open(os.path.join(STANDALONE, f'{bd["name"]}.html'), "w") as f:
                f.write(recolour(base.plain_html(bd), bd))
            x0 += bd["w"] + 80
        y += rowh + 480
    with open(os.path.join(PROJECT, "canvas.json"), "w") as f:
        json.dump(canvas, f, indent=1)
    idx = ['<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Cinema playback info: agreed proposal</title>',
           base.FONTS, f"<style>{base.CSS}</style>",
           '<style>body{background:#16181d;color:#e8eaf0;font-family:Inter,system-ui,sans-serif;padding:32px}'
           'h1{font-size:28px}h2{font-size:20px;margin:48px 0 8px}h3{font-size:14px;color:#9aa2b4;font-weight:500;margin:24px 0 8px}'
           '.fit{overflow:auto;border:1px solid #2a2f3e;display:inline-block;max-width:100%}</style></head><body>',
           "<h1>Cinema playback info: agreed proposal</h1>"]
    for key, label in base.ROWS:
        idx.append(f"<h2>{label}</h2>")
        for bd in [x for x in bs if x["row"] == key and not x["palette"]]:
            idx.append(f'<h3>{bd["title"]}</h3><div class="fit">{bd["html"]}</div>')
    idx.append("</body></html>")
    with open(os.path.join(STANDALONE, "index.html"), "w") as f:
        f.write("\n".join(idx))
    print(f"{len(bs)} boards")
    for bd in bs:
        print(f'{bd["name"]}\t{bd["w"]}x{bd["h"]}')


if __name__ == "__main__":
    main()
