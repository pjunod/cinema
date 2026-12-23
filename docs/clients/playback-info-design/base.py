#!/usr/bin/env python3
"""Renders the proposed Cinema playback-info layouts.

One information structure (Overview, Picture, Sound, Delivery, Diagnostics)
is rendered into six surfaces. Output:
  project/      design-canvas artboards (*.dc.html) and canvas.json
  standalone/   one plain HTML file per board, plus index.html (a gallery)
"""
import json
import os
import sys

ROOT = os.path.dirname(os.path.abspath(__file__))
PROJECT = os.path.join(ROOT, "project")
STANDALONE = os.path.join(ROOT, "standalone")

FONTS = ('<link rel="stylesheet" href="https://fonts.googleapis.com/css2?'
         'family=Inter:wght@400;500;600&amp;family=JetBrains+Mono:wght@400;500&amp;display=swap">')

CSS = r"""
body{margin:0}
.stage{position:relative;overflow:hidden;background:#000;color:#e8eaf0;box-sizing:border-box;
  font-family:Inter,system-ui,-apple-system,"Segoe UI",Roboto,sans-serif;line-height:1.35}
.stage *{box-sizing:border-box}
.stage :where(button){font:inherit;color:inherit;background:none;border:0;padding:0;margin:0;cursor:pointer;text-align:left}
.stage a{color:inherit;text-decoration:none}
.mono{font-family:"JetBrains Mono",ui-monospace,SFMono-Regular,Menlo,monospace;font-variant-numeric:tabular-nums}
.vid{position:absolute;overflow:hidden;background:#07080b}
.vid svg{display:block;width:100%;height:100%}
.pi{position:absolute;display:flex;flex-direction:column;background:#0e0f13;min-height:0}
.pi-hd{display:flex;align-items:flex-start;justify-content:space-between;gap:1em;padding:1.1em 1.4em .45em;flex:none}
.eyebrow{font-family:"JetBrains Mono",ui-monospace,Menlo,monospace;font-weight:500;font-size:.72em;
  letter-spacing:.08em;text-transform:uppercase;color:#9aa2b4;line-height:1.25}
.pi-name{font-weight:600;font-size:1.07em;margin-top:.4em}
.pi-state{display:flex;align-items:center;gap:.5em;color:#9aa2b4;font-size:.86em;margin-top:.3em}
.dot{width:.55em;height:.55em;border-radius:50%;background:#4ade80;flex:none}
.pi-acts{display:flex;gap:.2em;flex:none;margin:-.35em -.6em 0 0}
.ibtn{min-width:44px;min-height:44px;display:grid;place-items:center;color:#9aa2b4;border-radius:8px}
.ibtn svg{width:1.45em;height:1.45em}
.ibtn.on{color:#6ea8fe}
.tabs{display:flex;gap:1.45em;padding:0 1.4em;border-bottom:1px solid #2a2f3e;flex:none}
.tab{padding:.85em 0 .75em;color:#9aa2b4;font-weight:500;font-size:.93em;border-bottom:2px solid transparent;
  margin-bottom:-1px;min-height:44px;white-space:nowrap}
.tab.on{color:#e8eaf0;border-bottom-color:#6ea8fe}
.body{padding:1.25em 1.4em 1.4em;display:flex;flex-direction:column;gap:1.45em;min-height:0;flex:1 1 auto}
.verdict{font-size:1.55em;font-weight:600;letter-spacing:-.01em;line-height:1.2}
.reason{color:#9aa2b4;font-size:.93em;margin-top:.45em;text-wrap:pretty}
.sec{display:flex;flex-direction:column;min-width:0}
.sec>.eyebrow{padding-bottom:.7em}
.kv{display:flex;justify-content:space-between;align-items:baseline;gap:1.2em;padding:.55em 0;border-top:1px solid #2a2f3e}
.kv .k{color:#9aa2b4;font-size:.93em;flex:none}
.kv .v{font-family:"JetBrains Mono",ui-monospace,Menlo,monospace;font-variant-numeric:tabular-nums;font-size:.88em;
  text-align:right;min-width:0}
.kv .v small{display:block;font-family:Inter,system-ui,sans-serif;color:#9aa2b4;font-size:.95em;margin-top:.2em}
.chg{color:#8bb8ff}
.dim{color:#9aa2b4}
.note{color:#9aa2b4;font-size:.9em;text-wrap:pretty}
.cmp{width:100%;border-collapse:separate;border-spacing:0}
.cmp th,.cmp td{text-align:left;font-weight:400;vertical-align:baseline;padding:.55em .9em .55em 0;border-top:1px solid #2a2f3e}
.cmp thead th{border-top:0;padding:0 .9em .7em 0;font-family:"JetBrains Mono",ui-monospace,Menlo,monospace;font-weight:500;
  font-size:.72em;letter-spacing:.08em;text-transform:uppercase;color:#9aa2b4}
.cmp tbody th{color:#9aa2b4;font-size:.93em}
.cmp td{font-family:"JetBrains Mono",ui-monospace,Menlo,monospace;font-variant-numeric:tabular-nums;font-size:.88em}
.cmp td small{display:block;font-family:Inter,system-ui,sans-serif;color:#9aa2b4;font-size:.95em;margin-top:.15em}
.cmp th:last-child,.cmp td:last-child{padding-right:0}
.health{display:grid;grid-template-columns:repeat(4,minmax(0,1fr));gap:1em 1.2em;border-top:1px solid #2a2f3e;padding-top:.9em}
.health.two{grid-template-columns:repeat(2,minmax(0,1fr))}
.health.three{grid-template-columns:repeat(3,minmax(0,1fr))}
.met .k{color:#9aa2b4;font-size:.82em}
.met .v{font-family:"JetBrains Mono",ui-monospace,Menlo,monospace;font-variant-numeric:tabular-nums;font-size:1.22em;
  font-weight:500;margin-top:.15em;white-space:nowrap}
.met .n{color:#9aa2b4;font-size:.8em;margin-top:.15em}
.buf{display:flex;flex-direction:column;gap:.7em}
.buf-track{position:relative;height:.6em;background:#1e2230}
.buf-srv{position:absolute;left:0;top:0;bottom:0;background:#34507f}
.buf-dev{position:absolute;left:0;top:0;bottom:0;background:#6ea8fe}
.buf-leg{display:flex;flex-wrap:wrap;gap:.5em 1.6em;font-size:.86em;color:#9aa2b4}
.buf-leg span{display:flex;align-items:center;gap:.5em;white-space:nowrap}
.buf-leg b{font-family:"JetBrains Mono",ui-monospace,Menlo,monospace;font-weight:500;color:#e8eaf0}
.sw{width:.75em;height:.75em;flex:none}
.cols{display:flex;gap:2.2em;min-height:0}
.cols>*{flex:1 1 0;min-width:0}
.dg{display:flex;flex-direction:column;margin-bottom:1.3em}
.dg .eyebrow{padding-bottom:.55em}
.dr{display:flex;justify-content:space-between;align-items:baseline;gap:1em;padding:.36em 0;border-top:1px solid #222733;font-size:.84em}
.dr .k{color:#9aa2b4;flex:none}
.dr .v{font-family:"JetBrains Mono",ui-monospace,Menlo,monospace;font-variant-numeric:tabular-nums;text-align:right;min-width:0;font-size:.96em}
.tbtn{display:inline-flex;align-items:center;gap:.5em;min-height:44px;padding:0 1em;border:1px solid #3a4154;color:#e8eaf0;
  font-size:.9em;font-weight:500;border-radius:8px}
.tbtn svg{width:1.2em;height:1.2em}
.strip{position:absolute;display:flex;align-items:center;gap:1.2em;background:rgba(14,15,19,.88);border:1px solid #2a2f3e;
  padding:.6em .95em;font-family:"JetBrains Mono",ui-monospace,Menlo,monospace;font-variant-numeric:tabular-nums;white-space:nowrap}
.strip span{color:#9aa2b4}
.strip b{font-weight:500;color:#e8eaf0}
.chrome-top{position:absolute;display:flex;align-items:center;justify-content:space-between;color:#e8eaf0}
.chrome-title{display:flex;align-items:center;gap:.7em;font-weight:600}
.chrome-btns{display:flex;gap:.25em}
.tl{position:absolute;display:flex;align-items:center;gap:1em;color:#cfd4e0;font-size:.86em}
.tl-bar{flex:1 1 auto;height:4px;background:#3a4154;position:relative}
.tl-bar i{position:absolute;left:0;top:0;bottom:0;background:#e8eaf0}
.tl-bar u{position:absolute;left:0;top:0;bottom:0;background:#6b7385}
.pi{overflow:hidden}
.thumb{position:absolute;right:3px;width:3px;background:#4a5268;border-radius:2px}
.phone .pi-hd{padding:.35em 1.25em 0;align-items:center}
.phone .tabs{gap:1.05em;padding:0 1.25em}
.phone .kv{padding:.47em 0}
.phone .body{padding:1.1em 1.25em 1.2em;gap:1.2em}
.phone .cmp th,.phone .cmp td{padding-top:.47em;padding-bottom:.47em}
.phone .sec>.eyebrow{padding-bottom:.6em}
/* ten-foot */
.tv .pi{border-top:1px solid #2a2f3e;background:#0e0f13}
.tv .tvbar{display:flex;align-items:center;justify-content:space-between;gap:2em;flex:none}
.tv .tabs{gap:.35em;border-bottom:0;padding:0}
.tv .tab{padding:.42em 1.05em;border-radius:.45em;border-bottom:0;margin:0;font-size:1em;min-height:0;color:#b6bccb}
.tv .tab.on{background:#e8eaf0;color:#0e0f13;font-weight:600}
.gtv .tab{border-radius:999px}
.gtv .tab.on{box-shadow:0 0 0 3px rgba(232,234,240,.28)}
.tv .eyebrow{font-size:.78em}
.tv .kv{padding:.36em 0}
.tv .cmp th,.tv .cmp td{padding-top:.36em;padding-bottom:.36em}
.tv .cmp thead th{font-size:.78em;padding-bottom:.6em}
.tv .hint{color:#9aa2b4;font-size:.82em;display:flex;gap:1.6em;white-space:nowrap}
.tv .hint b{color:#e8eaf0;font-weight:500}
.tv .dr{font-size:.86em;padding:.3em 0}
.tv .dg{margin-bottom:1em}
"""


# ----------------------------------------------------------------- icons

def ico(path, label=None):
    aria = f'role="img" aria-label="{label}"' if label else 'aria-hidden="true"'
    return (f'<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" '
            f'stroke-linecap="round" stroke-linejoin="round" {aria}>{path}</svg>')


I_CLOSE = '<path d="M6 6l12 12M18 6L6 18"></path>'
I_PIN = '<rect x="3" y="5" width="18" height="6" rx="1"></rect><path d="M7 15h10M9 19h6"></path>'
I_COPY = '<rect x="9" y="9" width="11" height="11" rx="1.5"></rect><path d="M5 15V5.5A1.5 1.5 0 016.5 4H15"></path>'
I_INFO = '<circle cx="12" cy="12" r="9"></circle><path d="M12 11v6M12 7.5v.5"></path>'
I_BACK = '<path d="M15 5l-7 7 7 7"></path>'
I_TRACKS = '<rect x="3" y="6" width="18" height="12" rx="2"></rect><path d="M7 13h4M13 13h4"></path>'
I_GEAR = '<circle cx="12" cy="12" r="3"></circle><path d="M12 3v3M12 18v3M3 12h3M18 12h3M5.6 5.6l2.1 2.1M16.3 16.3l2.1 2.1M18.4 5.6l-2.1 2.1M7.7 16.3l-2.1 2.1"></path>'
I_PAUSE = '<path d="M8 5v14M16 5v14"></path>'
I_SHARE = '<path d="M12 15V4M8 8l4-4 4 4M5 13v6h14v-6"></path>'


def ibtn(icon, label, on=False):
    return f'<button class="ibtn{" on" if on else ""}" aria-label="{label}">{ico(icon)}</button>'


# ----------------------------------------------------------------- picture

def scene():
    return ('<svg viewBox="0 0 1600 900" preserveAspectRatio="xMidYMid slice" aria-hidden="true">'
            '<rect width="1600" height="900" fill="#0c1322"></rect>'
            '<circle cx="1210" cy="230" r="64" fill="#cfd3de"></circle>'
            '<path d="M0 560L240 480 470 545 760 455 1040 535 1330 470 1600 525V900H0Z" fill="#141d31"></path>'
            '<rect y="640" width="1600" height="260" fill="#0a101c"></rect>'
            '<path d="M470 640h470l-46 64H520z" fill="#1d2942"></path>'
            '<rect x="570" y="588" width="250" height="52" fill="#25345a"></rect>'
            '<rect x="640" y="556" width="90" height="32" fill="#25345a"></rect>'
            '<rect x="594" y="604" width="26" height="14" fill="#e9c477"></rect>'
            '<rect x="636" y="604" width="26" height="14" fill="#e9c477"></rect>'
            '<rect x="678" y="604" width="26" height="14" fill="#e9c477"></rect>'
            '<rect x="762" y="604" width="26" height="14" fill="#e9c477"></rect>'
            '<rect x="1150" y="668" width="120" height="4" fill="#59627a"></rect>'
            '<rect x="1176" y="690" width="70" height="4" fill="#465069"></rect>'
            '<rect x="1192" y="712" width="38" height="4" fill="#3a4359"></rect>'
            '</svg>')


def vid(x, y, w, h):
    return f'<div class="vid" style="left:{x}px;top:{y}px;width:{w}px;height:{h}px">{scene()}</div>'


# ----------------------------------------------------------------- parts

def kv(k, v, small=None, cls=""):
    s = f"<small>{small}</small>" if small else ""
    c = f' {cls}' if cls else ""
    return f'<div class="kv"><span class="k">{k}</span><span class="v{c}">{v}{s}</span></div>'


def sec(title, *rows):
    return f'<section class="sec"><div class="eyebrow">{title}</div>{"".join(rows)}</section>'


def cmp_table(c1, c2, rows, widths=(30, 35, 35)):
    """rows: (label, source, sent, changed). Unchanged sent values are dimmed."""
    out = ['<table class="cmp"><thead><tr>'
           f'<th scope="col" style="width:{widths[0]}%"><br></th>'
           f'<th scope="col" style="width:{widths[1]}%">{c1}</th>'
           f'<th scope="col" style="width:{widths[2]}%">{c2}</th></tr></thead><tbody>']
    for label, a, b, changed in rows:
        out.append(f'<tr><th scope="row">{label}</th><td>{a}</td>'
                   f'<td class="{"chg" if changed else "dim"}">{b}</td></tr>')
    out.append("</tbody></table>")
    return "".join(out)


def one_table(c1, rows, widths=(38, 62)):
    out = ['<table class="cmp"><thead><tr>'
           f'<th scope="col" style="width:{widths[0]}%"><br></th>'
           f'<th scope="col" style="width:{widths[1]}%">{c1}</th></tr></thead><tbody>']
    for label, a in rows:
        out.append(f'<tr><th scope="row">{label}</th><td>{a}</td></tr>')
    out.append("</tbody></table>")
    return "".join(out)


def path_table(heads, rows, widths=(13, 29, 29, 29)):
    """Wide signal path. rows: (label, [(main, small, changed) x3])."""
    out = ['<table class="cmp"><thead><tr>'
           f'<th scope="col" style="width:{widths[0]}%"><br></th>']
    for i, h in enumerate(heads):
        out.append(f'<th scope="col" style="width:{widths[i + 1]}%">{h}</th>')
    out.append("</tr></thead><tbody>")
    for label, cells in rows:
        out.append(f'<tr><th scope="row">{label}</th>')
        for main, small, changed in cells:
            s = f"<small>{small}</small>" if small else ""
            out.append(f'<td class="{"chg" if changed else ""}">{main}{s}</td>')
        out.append("</tr>")
    out.append("</tbody></table>")
    return "".join(out)


def met(k, v, n=None):
    nn = f'<div class="n">{n}</div>' if n else ""
    return f'<div class="met"><div class="k">{k}</div><div class="v">{v}</div>{nn}</div>'


def health(mets, cols=4):
    cls = {4: "", 3: " three", 2: " two"}[cols]
    return f'<div class="health{cls}">{"".join(mets)}</div>'


def bufbar(dev_s, srv_s, target_s, dev_lbl):
    dp = round(100 * dev_s / target_s)
    sp = round(100 * srv_s / target_s)
    leg = [f'<span><i class="sw" style="background:#6ea8fe"></i>{dev_lbl} <b>{dev_s:.1f} s</b></span>']
    if srv_s:
        leg.append(f'<span><i class="sw" style="background:#34507f"></i>Ready on server <b>{srv_s:.1f} s</b></span>')
        leg.append(f'<span><i class="sw" style="background:#1e2230"></i>Server target <b>{target_s:.0f} s</b></span>')
    srv = f'<div class="buf-srv" style="width:{sp}%"></div>' if srv_s else ""
    return (f'<div class="buf"><div class="eyebrow">Ahead of the playhead</div>'
            f'<div class="buf-track">{srv}<div class="buf-dev" style="width:{dp}%"></div></div>'
            f'<div class="buf-leg">{"".join(leg)}</div></div>')


def dgroup(title, rows):
    r = "".join(f'<div class="dr"><span class="k">{k}</span><span class="v">{v}</span></div>' for k, v in rows)
    return f'<div class="dg"><div class="eyebrow">{title}</div>{r}</div>'


TABS = ["Overview", "Picture", "Sound", "Delivery", "Diagnostics"]


def tabs(active, hide=()):
    return ('<div class="tabs" role="tablist">' + "".join(
        f'<button class="tab{" on" if t == active else ""}" role="tab" aria-selected="{"true" if t == active else "false"}">{t}</button>'
        for t in TABS if t not in hide) + "</div>")


def header(sc, p, acts, compact=False):
    if compact:
        return (f'<div class="pi-hd"><div style="display:flex;align-items:center;gap:1em">'
                f'<span class="eyebrow">Playback info</span>'
                f'<span class="pi-state" style="margin:0"><i class="dot"></i>{sc["state"]}</span></div>'
                f'<div class="pi-acts" style="margin-top:0">{acts}</div></div>')
    return (f'<div class="pi-hd"><div><div class="eyebrow">Playback info</div>'
            f'<div class="pi-name">{sc["title"]}</div>'
            f'<div class="pi-state"><i class="dot"></i>{sc["state"]}</div></div>'
            f'<div class="pi-acts">{acts}</div></div>')


# ----------------------------------------------------------------- platforms

PLAT = {
    "web": dict(id="web", dev="browser", Dev="This browser", screen="In this browser", out="Browser output · 6 ch",
                frames=True, fps=True, engine="hls.js", share="Copy report"),
    "ios": dict(id="ios", dev="iPhone", Dev="This iPhone", screen="On this iPhone", out="Bluetooth · 2 ch · Spatial",
                frames=False, fps=False, engine="Apple AVPlayer", share="Share report"),
    "ipad": dict(id="ipad", dev="iPad", Dev="This iPad", screen="On this iPad", out="Speaker · 2 ch · Spatial",
                 frames=False, fps=False, engine="Apple AVPlayer", share="Share report"),
    "tvos": dict(id="tvos", dev="Apple TV", Dev="This Apple TV", screen="On this Apple TV", out="HDMI · 8 ch · Spatial",
                 frames=False, fps=False, engine="Apple AVPlayer", share="Send report to server"),
    "android": dict(id="android", dev="phone", Dev="This phone", screen="On this phone", out="Speaker · 2 ch",
                    frames=True, fps=False, engine="Android Media3", share="Share report"),
    "gtv": dict(id="gtv", dev="TV", Dev="This TV", screen="On this TV", out="HDMI · 8 ch",
                frames=True, fps=False, engine="Android Media3", share="Send report to server"),
}


# ----------------------------------------------------------------- scenarios

def sc_transcode(p):
    web = p["id"] == "web"
    d = dict(kind="transcode", title="The Night Ferry", state="Playing", verdict="Transcode")
    if web:
        d["reason"] = "Converted on the server: this browser can’t play HEVC Dolby Vision or TrueHD."
        sent = dict(res="1920×1080", rng="SDR · tone-mapped", codec="H.264 High", rate="10.0 Mb/s", fps="23.976 fps")
        d["sent_line"] = "1920×1080 · SDR · H.264"
        d["screen_line"] = "1920×1080 · SDR"
        d["rendered"] = "SDR"
        asent = dict(codec="AAC", ch="5.1", rate="384 kb/s", lang="English")
        d["asent_line"] = "AAC 5.1"
        d["subs_line"] = "English · burned in by the server"
        d["subs_how"] = "Burned into the picture by the server"
        d["encoder"] = "h264_nvenc"
        d["need"] = "10.0 Mb/s"
        d["hdr"] = [("In the file", "Profile 7 · FEL · CM v4.0"),
                    ("Applied by server", "Tone-mapped to SDR"),
                    ("Display target", "203 nits (SDR)")]
    else:
        d["reason"] = (f"Converted on the server: this {p['dev']} can’t play Dolby Vision profile 7 or TrueHD. "
                       f"Quality is set to 1080p.")
        sent = dict(res="1920×1080", rng="Dolby Vision · profile 8.1", codec="HEVC Main 10", rate="14.0 Mb/s",
                    fps="23.976 fps")
        d["sent_line"] = "1920×1080 · Dolby Vision 8.1 · HEVC"
        d["screen_line"] = "1920×1080 · Dolby Vision"
        d["rendered"] = "Dolby Vision"
        asent = dict(codec="E-AC-3 · Atmos", ch="5.1", rate="768 kb/s", lang="English")
        d["asent_line"] = "E-AC-3 5.1 · Atmos"
        d["subs_line"] = f"English · drawn by this {p['dev']}"
        d["subs_how"] = f"Drawn over the picture by this {p['dev']}"
        d["encoder"] = "hevc_nvenc"
        d["need"] = "14.0 Mb/s"
        d["hdr"] = [("In the file", "Profile 7 · FEL · CM v4.0"),
                    ("Applied by server", "FEL composed · profile 8.1"),
                    ("Left for display", "L1 · L2 · L6 · L8"),
                    ("Display target", "1000 nits · your setting")]
    d["src"] = dict(res="3840×2160", rng="Dolby Vision · profile 7", codec="HEVC Main 10", rate="61.4 Mb/s",
                    fps="23.976 fps")
    d["sent"] = sent
    d["src_line"] = "3840×2160 · Dolby Vision 7 · HEVC"
    d["asrc"] = dict(codec="TrueHD · Atmos", ch="7.1", rate="4.1 Mb/s", lang="English")
    d["asent"] = asent
    d["asrc_line"] = "TrueHD 7.1 · Atmos"
    d["subs_track"] = "English · PGS"
    d["buf"], d["srv_ready"], d["target"] = 28.4, 96.0, 120.0
    d["net"] = "86 Mb/s"
    d["net_note"] = "6× what the stream needs"
    d["stalls"] = "0"
    d["dropped"] = "3 / 41 220"
    d["ttff"] = "1.4 s"
    d["speed"] = "3.20×"
    return d


def sc_direct(p):
    tv = p["id"] in ("gtv", "tvos")
    d = dict(kind="direct", title="The Night Ferry", state="Playing", verdict="Direct play",
             reason=f"The original file is sent as stored. Nothing is converted for this {p['dev']}.")
    if tv:
        d["src"] = dict(res="3840×2160", rng="Dolby Vision · profile 8.1", codec="HEVC Main 10", rate="24.1 Mb/s",
                        fps="23.976 fps")
        d["src_line"] = "3840×2160 · Dolby Vision 8.1 · HEVC"
        d["screen_line"] = "3840×2160 · Dolby Vision"
        d["rendered"] = "Dolby Vision"
        d["asrc"] = dict(codec="E-AC-3 · Atmos", ch="5.1", rate="768 kb/s", lang="English")
        d["asrc_line"] = "E-AC-3 5.1 · Atmos"
        d["need"] = "24.1 Mb/s"
        d["net"], d["net_note"] = "212 Mb/s", "8× what the file needs"
        d["hdr"] = [("In the file", "Profile 8.1 · CM v4.0"),
                    ("Left for display", "L1 · L2 · L6 · L8")]
    else:
        d["src"] = dict(res="1920×1080", rng="SDR", codec="H.264 High", rate="8.2 Mb/s", fps="23.976 fps")
        d["src_line"] = "1920×1080 · SDR · H.264"
        d["screen_line"] = "1920×1080 · SDR"
        d["rendered"] = "SDR"
        d["asrc"] = dict(codec="AAC", ch="5.1", rate="384 kb/s", lang="English")
        d["asrc_line"] = "AAC 5.1"
        d["need"] = "8.2 Mb/s"
        d["net"], d["net_note"] = "64 Mb/s", "7× what the file needs"
        d["hdr"] = []
    d["subs_line"] = None
    d["buf"], d["srv_ready"], d["target"] = 41.2, 0, 60.0
    d["stalls"] = "0"
    d["dropped"] = "0 / 12 004"
    d["ttff"] = "0.6 s"
    return d


def sc_live(p):
    web = p["id"] == "web"
    d = dict(kind="live", title="7.1 KNRR · Evening News", state="Playing · Live TV")
    d["src"] = dict(res="1920×1080i", rng="SDR", codec="MPEG-2", rate="14.8 Mb/s", fps="29.97 fps")
    d["asrc"] = dict(codec="AC-3", ch="5.1", rate="384 kb/s", lang="English")
    if web:
        d["verdict"] = "Transcode"
        d["reason"] = "Video is converted on the server: this browser can’t play MPEG-2 video."
        d["encoder"] = "h264_nvenc"
    else:
        d["verdict"] = "Remux"
        d["reason"] = f"Video and audio are untouched; the broadcast is only repackaged for this {p['dev']}."
        d["encoder"] = "copy"
    d["buf"], d["srv_ready"], d["target"] = 5.8, 0, 12.0
    d["net"], d["net_note"] = "74 Mb/s", "5× what the stream needs"
    d["stalls"] = "0"
    d["dropped"] = "0 / 9 870"
    d["ttff"] = "2.1 s"
    d["edge"] = "6.2 s"
    d["signal"] = [("Strength", "92%"), ("Quality", "88%"), ("Symbol quality", "100%")]
    return d


def sc_offline(p):
    d = dict(kind="offline", title="The Night Ferry", state="Playing · Downloaded", verdict="Downloaded",
             reason=f"Playing the copy saved on this {p['dev']}. No server or network is involved.")
    d["src"] = dict(res="1920×1080", rng="HDR10", codec="HEVC Main 10", rate="6.0 Mb/s", fps="23.976 fps")
    d["asrc"] = dict(codec="E-AC-3", ch="5.1", rate="640 kb/s", lang="English")
    d["src_line"] = "1920×1080 · HDR10 · HEVC"
    d["screen_line"] = "1920×1080 · HDR10"
    d["asrc_line"] = "E-AC-3 5.1"
    d["buf"], d["srv_ready"], d["target"] = 50.0, 0, 50.0
    d["stalls"] = "0"
    d["dropped"] = "0 / 28 311"
    return d


# ----------------------------------------------------------------- tab bodies (narrow)

def health_mets(sc, p):
    if sc["kind"] == "offline":
        return []
    return [met("Buffer", f'{sc["buf"]:.1f} s'),
            met("Network", sc["net"], sc["net_note"].split(" what")[0] + " needed"),
            met("Stalls", sc["stalls"])]


def overview_narrow(sc, p):
    v = f'<div><div class="verdict">{sc["verdict"]}</div><div class="reason">{sc["reason"]}</div></div>'
    if sc["kind"] == "transcode":
        pic = sec("Picture",
                  kv("Source", sc["src_line"]),
                  kv("Sent", sc["sent_line"], cls="chg"),
                  kv("On screen", sc["screen_line"]))
        snd_rows = [kv("Source", sc["asrc_line"]), kv("Sent", sc["asent_line"], cls="chg"), kv("Output", p["out"])]
    else:
        pic = sec("Picture", kv("File", sc["src_line"]), kv("On screen", sc["screen_line"]))
        snd_rows = [kv("File", sc["asrc_line"]), kv("Output", p["out"])]
    if sc.get("subs_line"):
        snd_rows.append(kv("Subtitles", sc["subs_line"]))
    mets = health_mets(sc, p)
    return v + (health(mets, len(mets)) if mets else "") + pic + sec("Sound", *snd_rows)


def picture_narrow(sc, p):
    s = sc["src"]
    if sc["kind"] == "transcode":
        t = sc["sent"]
        top = cmp_table("Source", "Sent", [
            ("Resolution", s["res"], t["res"], s["res"] != t["res"]),
            ("Range", short(s["rng"]), short(t["rng"]), s["rng"] != t["rng"]),
            ("Codec", s["codec"], t["codec"], s["codec"] != t["codec"]),
            ("Bitrate", s["rate"], t["rate"], s["rate"] != t["rate"]),
            ("Frame rate", s["fps"], t["fps"], s["fps"] != t["fps"]),
        ])
    else:
        top = one_table("File, sent unchanged", [
            ("Resolution", s["res"]), ("Range", short(s["rng"])), ("Codec", s["codec"]),
            ("Bitrate", s["rate"]), ("Frame rate", s["fps"])])
    rows = [kv("Rendered as", sc.get("rendered", s["rng"]))]
    if p["frames"]:
        rows.append(kv("Dropped frames", sc["dropped"]))
    if p["fps"]:
        rows.append(kv("Measured rate", "23.98 fps"))
    out = top + sec(p["screen"], *rows)
    if sc.get("hdr"):
        out += sec("Dolby Vision", *[kv(k, v) for k, v in sc["hdr"]])
    return out


def sound_narrow(sc, p):
    a = sc["asrc"]
    if sc["kind"] == "transcode":
        b = sc["asent"]
        top = cmp_table("Source", "Sent", [
            ("Codec", a["codec"], b["codec"], a["codec"] != b["codec"]),
            ("Channels", a["ch"], b["ch"], a["ch"] != b["ch"]),
            ("Bitrate", a["rate"], b["rate"], a["rate"] != b["rate"]),
            ("Language", a["lang"], b["lang"], False),
        ])
    else:
        top = one_table("File, sent unchanged", [
            ("Codec", a["codec"]), ("Channels", a["ch"]), ("Bitrate", a["rate"]), ("Language", a["lang"])])
    out = top + sec("Output", kv("Route", p["out"]))
    if sc.get("subs_track"):
        out += sec("Subtitles", kv("Track", sc["subs_track"]), kv("Shown by", sc["subs_how"]))
    else:
        out += sec("Subtitles", kv("Track", "Off"))
    return out


def delivery_narrow(sc, p):
    dev_lbl = f'On this {p["dev"]}'
    out = bufbar(sc["buf"], sc["srv_ready"], sc["target"], dev_lbl) if sc["kind"] != "offline" else ""
    rows = []
    if sc.get("net"):
        rows.append(kv("Download speed", sc["net"], sc["net_note"]))
    rows.append(kv("Buffering interruptions", sc["stalls"]))
    if sc.get("ttff"):
        rows.append(kv("Started in", sc["ttff"]))
    out += sec(p["Dev"], *rows)
    if sc["kind"] == "transcode":
        out += sec("Server",
                   kv("State", "Active"),
                   kv("Encoder", sc["encoder"]),
                   kv("Encode speed", sc["speed"], "faster than real time"))
    elif sc["kind"] == "live":
        srv = [kv("State", "Active"), kv("Encoder", sc["encoder"])]
        out += sec("Server", *srv)
        out += sec("Live TV",
                   kv("Behind the live edge", sc["edge"]),
                   kv("Reception", " · ".join(v for _, v in sc["signal"]), "strength · quality · symbol quality"))
    elif sc["kind"] == "direct":
        out += '<div class="note">No server work: the file is sent as stored, so there is no encoder or server buffer to report.</div>'
    else:
        out += '<div class="note">Nothing is fetched while you watch, so there is no buffer, network or server section.</div>'
    return out


def diag_groups(sc, p):
    """Returns the diagnostic groups that apply to this session on this platform."""
    g = []
    web = p["id"] == "web"
    apple = p["id"] in ("ios", "ipad", "tvos")
    if sc["kind"] == "transcode":
        sess = [("Build", "1.0.0 (412)"), ("Method", f'Transcode · {sc["encoder"]} · 1080p'),
                ("Transport", f'Segmented HLS · {p["engine"]}')]
        if web:
            sess.append(("Playback mode", "VOD HLS"))
        sess += [("File ID", "#48213"), ("Session", "7f3c9a2e"), ("Control", "Owner epoch 3 · reporting"),
                 ("Position", "41:12 / 2:04:18")]
        g.append(("Session", sess))
        pl = [("Player state", "Playing"), ("Last advance", "16 ms"), ("Stream rate", sc["need"]),
              ("Observed download rate", sc["net"])]
        if apple:
            pl += [("Transferred", "1.2 GB"), ("Requests", "412")]
        if p["frames"]:
            pl.append(("Frames", sc["dropped"] + " frames"))
        if web:
            pl += [("Frame rate", "23.98 fps"), ("Decoder", "Hardware · predicted smooth")]
        pl.append(("AV offset", "0 ms"))
        g.append(("Player", pl))
        g.append(("Server pipeline", [
            ("Producer", "Running"), ("Encode speed", sc["speed"] + " recent"),
            ("Ready on server", "96.0 s · ready"),
            ("Production actual", "96.0 s"), ("Production target", "120 s"),
            ("Published end", "42:48"), ("Fetched end", "41:40"),
            ("HTTP wait", "0 active"), ("Server response rate", "14.6 Mb/s"),
            ("Server responses completed", "1.2 GB"), ("Held", "No"), ("Suspend count", "0"),
            ("Status sample age", "1.1 s")]))
        g.append(("Surface", [("Surface", "None"), ("Fault", "None")]))
    else:
        sess = [("Build", "1.0.0 (412)"), ("Method", "Direct play"),
                ("Transport", f'Continuous file · range requests · {p["engine"]}'),
                ("File ID", "#48213"), ("Position", "12:40 / 2:04:18")]
        g.append(("Session", sess))
        pl = [("Player state", "Playing"), ("Last advance", "16 ms"), ("Observed download rate", sc["net"])]
        if p["frames"]:
            pl.append(("Frames", sc["dropped"] + " frames"))
        pl.append(("AV offset", "0 ms"))
        g.append(("Player", pl))
        g.append(("Surface", [("Surface", "None"), ("Fault", "None")]))
    return g


def diagnostics_narrow(sc, p):
    groups = diag_groups(sc, p)
    out = "".join(dgroup(t, r) for t, r in groups)
    icon = I_COPY if p["id"] == "web" else I_SHARE
    btn = f'<div><button class="tbtn">{ico(icon)}{p["share"]}</button></div>'
    return btn + f'<div>{out}</div>'


NARROW = dict(Overview=overview_narrow, Picture=picture_narrow, Sound=sound_narrow,
              Delivery=delivery_narrow, Diagnostics=diagnostics_narrow)


def panel(sc, p, tab, style, base, compact=False, pinned=False, thumb=None):
    acts = ibtn(I_PIN, "Keep a stats strip on screen", on=pinned) + ibtn(I_CLOSE, "Close playback info")
    th = f'<i class="thumb" style="top:{thumb[0]}px;height:{thumb[1]}px"></i>' if thumb else ""
    return (f'<aside class="pi" aria-label="Playback info" style="{style};font-size:{base}px">'
            f'{header(sc, p, acts, compact)}{tabs(tab, ("Delivery",) if sc["kind"] == "offline" else ())}<div class="body">{NARROW[tab](sc, p)}</div>{th}</aside>')


def strip(sc, p, style, base):
    if sc["kind"] == "transcode":
        parts = [f'<b>{sc["verdict"]}</b>', f'<span>{sc["sent_line"]}</span>', f'<span>{sc["asent_line"]}</span>']
    else:
        parts = [f'<b>{sc["verdict"]}</b>', f'<span>{sc["src_line"]}</span>', f'<span>{sc["asrc_line"]}</span>']
    parts.append(f'<span>Buffer <b>{sc["buf"]:.1f} s</b></span>')
    if sc.get("net"):
        parts.append(f'<span>Network <b>{sc["net"]}</b></span>')
    return f'<div class="strip" style="{style};font-size:{base}px" aria-label="Playback stats">{"".join(parts)}</div>'


# ----------------------------------------------------------------- chrome

def chrome_top(title, x, y, w, base, info_on=True, extra=""):
    btns = ibtn(I_TRACKS, "Audio and subtitles") + ibtn(I_GEAR, "Playback settings") + ibtn(I_INFO, "Playback info", on=info_on)
    return (f'<div class="chrome-top" style="left:{x}px;top:{y}px;width:{w}px;font-size:{base}px">'
            f'<div class="chrome-title">{ibtn(I_BACK, "Back")}<span>{title}</span></div>'
            f'<div class="chrome-btns">{extra}{btns}</div></div>')


def timeline(x, y, w, base, pos="41:12", total="2:04:18", pct=33, buf=41):
    return (f'<div class="tl" style="left:{x}px;top:{y}px;width:{w}px;font-size:{base}px">'
            f'{ibtn(I_PAUSE, "Pause")}<span class="mono">{pos}</span>'
            f'<div class="tl-bar"><u style="width:{buf}%"></u><i style="width:{pct}%"></i></div>'
            f'<span class="mono">{total}</span></div>')


# ----------------------------------------------------------------- boards: web

def stage(w, h, inner, cls=""):
    c = f"stage {cls}".strip()
    return f'<div class="{c}" style="width:{w}px;height:{h}px">{inner}</div>'


def web_board(tab, sc, pinned=False, thumb=None):
    p = PLAT["web"]
    W, H, PW = 1440, 810, 420
    vw = W - PW
    vh = round(vw * 9 / 16)
    vy = (H - vh) // 2
    inner = vid(0, vy, vw, vh)
    inner += chrome_top(sc["title"], 16, 8, vw - 32, 15)
    if sc["kind"] != "live":
        inner += timeline(20, H - 62, vw - 40, 14)
    inner += panel(sc, p, tab, f"left:{vw}px;top:0;width:{PW}px;height:{H}px;border-left:1px solid #2a2f3e", 14,
                   pinned=pinned, thumb=thumb)
    return stage(W, H, inner)


def web_strip_board():
    p = PLAT["web"]
    sc = sc_direct(p)
    W, H = 1440, 810
    inner = vid(0, 0, W, H)
    inner += chrome_top(sc["title"], 16, 8, W - 32, 15, info_on=False)
    inner += strip(sc, p, "left:24px;top:72px", 13)
    inner += timeline(20, H - 62, W - 40, 14, pos="12:40", pct=10, buf=16)
    return stage(W, H, inner)


# ----------------------------------------------------------------- boards: phones and tablet

def phone_portrait(plat, tab, sc, W, H, safe_top, base=14):
    p = PLAT[plat]
    vh = round(W * 9 / 16)
    inner = vid(0, safe_top, W, vh)
    top = safe_top + vh
    radius = "14px 14px 0 0" if plat == "ios" else "20px 20px 0 0"
    inner += panel(sc, p, tab, f"left:0;top:{top}px;width:{W}px;height:{H - top}px;border-radius:{radius};"
                               f"border-top:1px solid #2a2f3e", base, compact=True)
    return stage(W, H, inner, "phone")


def phone_landscape(plat, tab, sc, W=844, H=390, PW=364, base=13, thumb=(100, 170)):
    p = PLAT[plat]
    vw = W - PW
    vh = round(vw * 9 / 16)
    inner = vid(0, (H - vh) // 2, vw, vh)
    inner += panel(sc, p, tab, f"left:{vw}px;top:0;width:{PW}px;height:{H}px;border-left:1px solid #2a2f3e", base, compact=True,
                   thumb=thumb)
    return stage(W, H, inner, "phone")


def ipad_board(tab, sc):
    p = PLAT["ipad"]
    W, H, PW = 1180, 820, 440
    vw = W - PW
    vh = round(vw * 9 / 16)
    vy = (H - vh) // 2
    inner = vid(0, vy, vw, vh)
    inner += chrome_top(sc["title"], 16, 24, vw - 32, 16)
    inner += timeline(20, H - 70, vw - 40, 14)
    inner += panel(sc, p, tab, f"left:{vw}px;top:0;width:{PW}px;height:{H}px;border-left:1px solid #2a2f3e", 15)
    return stage(W, H, inner)


# ----------------------------------------------------------------- boards: ten-foot

def tv_tabs(active):
    return ('<div class="tabs" role="tablist">' + "".join(
        f'<button class="tab{" on" if t == active else ""}" role="tab" aria-selected="{"true" if t == active else "false"}">{t}</button>'
        for t in TABS) + "</div>")


def short(rng):
    return rng.replace(" · profile ", " ").replace(" · tone-mapped", "")


def aud_sub(a):
    extra = a["codec"].split(" · ")[1] + " · " if " · " in a["codec"] else ""
    return f'{extra}{a["rate"]}'


def out_cell(p):
    parts = p["out"].split(" · ")
    return (" · ".join(parts[:2]), parts[2] if len(parts) > 2 else None, False)


def tv_overview(sc, p):
    v = f'<div><div class="verdict">{sc["verdict"]}</div><div class="reason">{sc["reason"]}</div></div>'
    mets = health_mets(sc, p)
    left = f'<div style="display:flex;flex-direction:column;gap:1.1em">{v}{health(mets, len(mets))}</div>'
    if sc["kind"] == "transcode":
        s, t, a, b = sc["src"], sc["sent"], sc["asrc"], sc["asent"]
        rows = [("Picture", [(s["res"], f'{short(s["rng"])} · {s["codec"].split(" ")[0]}', False),
                             (t["res"], f'{short(t["rng"])} · {t["codec"].split(" ")[0]}', True),
                             (t["res"], sc["rendered"], False)]),
                ("Sound", [(f'{a["codec"].split(" · ")[0]} {a["ch"]}', aud_sub(a), False),
                           (f'{b["codec"].split(" · ")[0]} {b["ch"]}', aud_sub(b), True),
                           out_cell(p)])]
        if sc.get("subs_line"):
            rows.append(("Subtitles", [(sc["subs_track"], None, False), ("Sent as a track", None, False),
                                       (f'Drawn by this {p["dev"]}', None, False)]))
        right = path_table(["Source", "Sent", p["screen"]], rows)
    else:
        s, a = sc["src"], sc["asrc"]
        rows = [("Picture", [(s["res"], f'{short(s["rng"])} · {s["codec"].split(" ")[0]}', False),
                             (s["res"], sc["rendered"], False)]),
                ("Sound", [(f'{a["codec"].split(" · ")[0]} {a["ch"]}', aud_sub(a), False),
                           out_cell(p)])]
        right = path_table(["File, sent unchanged", p["screen"]], rows, widths=(16, 44, 40))
    return f'<div class="cols"><div style="flex:0 0 31%">{left}</div><div>{right}</div></div>'


def tv_picture(sc, p):
    s = sc["src"]
    if sc["kind"] == "transcode":
        t = sc["sent"]
        left = cmp_table("Source", "Sent", [
            ("Resolution", s["res"], t["res"], s["res"] != t["res"]),
            ("Range", s["rng"], t["rng"], s["rng"] != t["rng"]),
            ("Codec", s["codec"], t["codec"], s["codec"] != t["codec"]),
            ("Bitrate", s["rate"], t["rate"], s["rate"] != t["rate"]),
            ("Frame rate", s["fps"], t["fps"], False)], widths=(24, 38, 38))
    else:
        left = one_table("File, sent unchanged", [
            ("Resolution", s["res"]), ("Range", s["rng"]), ("Codec", s["codec"]),
            ("Bitrate", s["rate"]), ("Frame rate", s["fps"])])
    rows = [kv("Rendered as", sc["rendered"])]
    if p["frames"]:
        rows.append(kv("Dropped frames", sc["dropped"]))
    right = sec(p["screen"], *rows)
    if sc.get("hdr"):
        right += '<div style="height:1em"></div>' + sec("Dolby Vision", *[kv(k, v) for k, v in sc["hdr"]])
    return f'<div class="cols"><div style="flex:0 0 56%">{left}</div><div>{right}</div></div>'


def tv_sound(sc, p):
    a = sc["asrc"]
    if sc["kind"] == "transcode":
        b = sc["asent"]
        left = cmp_table("Source", "Sent", [
            ("Codec", a["codec"], b["codec"], True), ("Channels", a["ch"], b["ch"], True),
            ("Bitrate", a["rate"], b["rate"], True), ("Language", a["lang"], b["lang"], False)],
            widths=(24, 38, 38))
    else:
        left = one_table("File, sent unchanged", [
            ("Codec", a["codec"]), ("Channels", a["ch"]), ("Bitrate", a["rate"]), ("Language", a["lang"])])
    right = sec("Output", kv("Route", p["out"]))
    right += '<div style="height:1em"></div>'
    if sc.get("subs_track"):
        right += sec("Subtitles", kv("Track", sc["subs_track"]), kv("Shown by", f'This {p["dev"]}'))
    else:
        right += sec("Subtitles", kv("Track", "Off"))
    return f'<div class="cols"><div style="flex:0 0 56%">{left}</div><div>{right}</div></div>'


def tv_delivery(sc, p):
    dev_lbl = f'On this {p["dev"]}'
    bar = bufbar(sc["buf"], sc["srv_ready"], sc["target"], dev_lbl)
    rows = [kv("Download speed", f'{sc["net"]} · {sc["net_note"]}'),
            kv("Buffering interruptions", sc["stalls"]), kv("Started in", sc["ttff"])]
    left = f'<div style="display:flex;flex-direction:column;gap:1.1em">{bar}{sec(p["Dev"], *rows)}</div>'
    if sc["kind"] == "transcode":
        right = sec("Server", kv("State", "Active"), kv("Encoder", sc["encoder"]),
                    kv("Encode speed", f'{sc["speed"]} real time'), kv("Ready ahead", f'{sc["srv_ready"]:.1f} s'))
    elif sc["kind"] == "live":
        right = sec("Live TV", kv("Behind the live edge", sc["edge"]),
                    *[kv(k, v) for k, v in sc["signal"]], kv("Server", "Active · " + sc["encoder"]))
    else:
        right = ('<div class="note" style="padding-top:2em">No server work: the file is sent as stored, '
                 'so there is no encoder or server buffer to report.</div>')
    return f'<div class="cols"><div style="flex:0 0 56%">{left}</div><div>{right}</div></div>'


def tv_diagnostics(sc, p):
    groups = diag_groups(sc, p)
    cols = [[], [], []]
    if len(groups) >= 4:
        cols[0] = [groups[0], groups[3]]
        cols[1] = [groups[1]]
        cols[2] = [groups[2]]
    else:
        for i, g in enumerate(groups):
            cols[i % 3].append(g)
    body = "".join("<div>" + "".join(dgroup(t, r) for t, r in c) + "</div>" for c in cols)
    return f'<div class="cols">{body}</div>'


TVBODY = dict(Overview=tv_overview, Picture=tv_picture, Sound=tv_sound, Delivery=tv_delivery,
              Diagnostics=tv_diagnostics)


def tv_board(plat, tab, sc):
    p = PLAT[plat]
    W, H = 1920, 1080
    safe = 96
    ph = 880 if (tab == "Diagnostics" and sc["kind"] == "transcode") else 580
    inner = vid(0, 0, W, H)
    hint = ('<div class="hint"><span><b>◀ ▶</b> Section</span>'
            + ('<span><b>▲ ▼</b> Page</span>' if tab == "Diagnostics" else '')
            + '<span><b>Back</b> Close</span></div>')
    state = f'<div class="pi-state" style="margin:0;font-size:.86em"><i class="dot"></i>{sc["state"]} · {sc["title"]}</div>'
    bar = f'<div class="tvbar">{tv_tabs(tab)}{state}</div>'
    foot = (f'<div style="display:flex;justify-content:space-between;align-items:center;flex:none">'
            f'<button class="tab" style="padding:0;color:#9aa2b4;font-size:.82em">Keep a stats strip on screen: Off</button>{hint}</div>')
    body = f'<div style="flex:1 1 auto;min-height:0;padding-top:1.3em">{TVBODY[tab](sc, p)}</div>'
    cls = "tv gtv" if plat == "gtv" else "tv"
    pnl = (f'<aside class="pi" aria-label="Playback info" style="left:0;top:{H - ph}px;width:{W}px;height:{ph}px;'
           f'padding:36px {safe}px 44px;font-size:26px">{bar}{body}{foot}</aside>')
    return stage(W, H, inner + pnl, cls)


def tv_strip_board(plat):
    p = PLAT[plat]
    sc = sc_transcode(p)
    W, H = 1920, 1080
    inner = vid(0, 0, W, H) + strip(sc, p, "left:96px;top:60px", 22)
    return stage(W, H, inner, "tv")


# ----------------------------------------------------------------- board list

def boards():
    b = []

    def add(name, title, w, h, html, row):
        b.append(dict(name=name, title=title, w=w, h=h, html=html, row=row))

    web = PLAT["web"]
    add("Main", "Web · Overview · transcode", 1440, 810, web_board("Overview", sc_transcode(web)), "web")
    add("WebPicture", "Web · Picture · transcode", 1440, 810, web_board("Picture", sc_transcode(web)), "web")
    add("WebDeliveryLive", "Web · Delivery · Live TV", 1440, 810, web_board("Delivery", sc_live(web)), "web")
    add("WebDiagnostics", "Web · Diagnostics · transcode", 1440, 810, web_board("Diagnostics", sc_transcode(web), thumb=(132, 420)), "web")
    add("WebStrip", "Web · stats strip · direct play", 1440, 810, web_strip_board(), "web")

    ios = PLAT["ios"]
    add("IPhoneOverview", "iPhone · Overview · transcode", 390, 844,
        phone_portrait("ios", "Overview", sc_transcode(ios), 390, 844, 47), "iphone")
    add("IPhoneOverviewDirect", "iPhone · Overview · direct play", 390, 844,
        phone_portrait("ios", "Overview", sc_direct(ios), 390, 844, 47), "iphone")
    add("IPhoneSound", "iPhone · Sound · transcode", 390, 844,
        phone_portrait("ios", "Sound", sc_transcode(ios), 390, 844, 47), "iphone")
    add("IPhoneLandscapeDelivery", "iPhone landscape · Delivery · transcode", 844, 390,
        phone_landscape("ios", "Delivery", sc_transcode(ios)), "iphone")

    an = PLAT["android"]
    add("AndroidOverview", "Android phone · Overview · transcode", 412, 915,
        phone_portrait("android", "Overview", sc_transcode(an), 412, 915, 40), "android")
    add("AndroidPicture", "Android phone · Picture · transcode", 412, 915,
        phone_portrait("android", "Picture", sc_transcode(an), 412, 915, 40), "android")
    add("AndroidOverviewDownloaded", "Android phone · Overview · downloaded", 412, 915,
        phone_portrait("android", "Overview", sc_offline(an), 412, 915, 40), "android")
    add("AndroidDiagnostics", "Android phone · Diagnostics · direct play", 412, 915,
        phone_portrait("android", "Diagnostics", sc_direct(an), 412, 915, 40), "android")

    ipad = PLAT["ipad"]
    add("IPadOverview", "iPad · Overview · transcode", 1180, 820, ipad_board("Overview", sc_transcode(ipad)), "ipad")
    add("IPadPicture", "iPad · Picture · transcode", 1180, 820, ipad_board("Picture", sc_transcode(ipad)), "ipad")

    tv = PLAT["tvos"]
    add("AppleTVOverview", "Apple TV · Overview · transcode", 1920, 1080, tv_board("tvos", "Overview", sc_transcode(tv)), "appletv")
    add("AppleTVPicture", "Apple TV · Picture · transcode", 1920, 1080, tv_board("tvos", "Picture", sc_transcode(tv)), "appletv")
    add("AppleTVDelivery", "Apple TV · Delivery · transcode", 1920, 1080, tv_board("tvos", "Delivery", sc_transcode(tv)), "appletv")
    add("AppleTVDiagnostics", "Apple TV · Diagnostics · transcode", 1920, 1080, tv_board("tvos", "Diagnostics", sc_transcode(tv)), "appletv")
    add("AppleTVStrip", "Apple TV · stats strip", 1920, 1080, tv_strip_board("tvos"), "appletv")

    g = PLAT["gtv"]
    add("GoogleTVOverview", "Google TV · Overview · direct play", 1920, 1080, tv_board("gtv", "Overview", sc_direct(g)), "googletv")
    add("GoogleTVSound", "Google TV · Sound · transcode", 1920, 1080, tv_board("gtv", "Sound", sc_transcode(g)), "googletv")
    add("GoogleTVDeliveryLive", "Google TV · Delivery · Live TV", 1920, 1080, tv_board("gtv", "Delivery", sc_live(g)), "googletv")
    add("GoogleTVDiagnostics", "Google TV · Diagnostics · direct play", 1920, 1080, tv_board("gtv", "Diagnostics", sc_direct(g)), "googletv")
    return b


ROWS = [("web", "Web"), ("iphone", "iPhone"), ("android", "Android phone"), ("ipad", "iPad"),
        ("appletv", "Apple TV"), ("googletv", "Google TV")]


def dc_html(board):
    props = json.dumps({"$preview": {"width": board["w"], "height": board["h"]}})
    return ('<!doctype html>\n<html lang="en">\n<head>\n<meta charset="utf-8">\n'
            f'<title>{board["title"]}</title>\n<script src="./support.js"></script>\n</head>\n<body>\n<x-dc>\n<helmet>\n'
            f'{FONTS}\n<style>{CSS}</style>\n</helmet>\n{board["html"]}\n</x-dc>\n'
            f"<script type=\"text/x-dc\" data-dc-script data-props='{props}'>\n"
            "class Component extends DCLogic {\nrenderVals() {\nreturn {};\n}\n}\n</script>\n</body>\n</html>\n")


def plain_html(board):
    return ('<!doctype html>\n<html lang="en">\n<head>\n<meta charset="utf-8">\n'
            f'<title>{board["title"]}</title>\n{FONTS}\n<style>{CSS}</style>\n</head>\n<body style="background:#000">\n'
            f'{board["html"]}\n</body>\n</html>\n')


def main():
    os.makedirs(PROJECT, exist_ok=True)
    os.makedirs(STANDALONE, exist_ok=True)
    bs = boards()
    canvas = {"v": 3, "createdOnFiles": {"v": 1, "at": "2026-12-12T20:00:00Z"},
              "title": "Cinema playback info redesign", "launch": {"view": "canvas"}, "pages": [],
              "boards": {}, "order": [], "notes": {}, "designSystems": []}
    y = 0
    for key, label in ROWS:
        row = [b for b in bs if b["row"] == key]
        x = 0
        rowh = max(b["h"] for b in row)
        roww = sum(b["w"] for b in row) + 80 * (len(row) - 1)
        canvas["notes"][f"t-{key}"] = {"x": 0, "y": y - 240, "text": label, "kind": "title1", "maxW": roww}
        for b in row:
            path = f'{b["name"]}.dc.html'
            canvas["boards"][path] = {"x": x, "y": y, "w": b["w"], "h": b["h"], "title": b["title"]}
            canvas["order"].append(path)
            with open(os.path.join(PROJECT, path), "w") as f:
                f.write(dc_html(b))
            with open(os.path.join(STANDALONE, f'{b["name"]}.html'), "w") as f:
                f.write(plain_html(b))
            x += b["w"] + 80
        y += rowh + 480
    with open(os.path.join(PROJECT, "canvas.json"), "w") as f:
        json.dump(canvas, f, indent=1)
    idx = ['<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Cinema playback info redesign</title>',
           FONTS, f"<style>{CSS}</style>",
           '<style>body{background:#16181d;color:#e8eaf0;font-family:Inter,system-ui,sans-serif;padding:32px}'
           'h1{font-size:28px}h2{font-size:20px;margin:48px 0 8px}h3{font-size:14px;color:#9aa2b4;font-weight:500;margin:24px 0 8px}'
           '.fit{overflow:auto;border:1px solid #2a2f3e;display:inline-block;max-width:100%}</style></head><body>',
           "<h1>Cinema playback info redesign</h1>"]
    for key, label in ROWS:
        idx.append(f"<h2>{label}</h2>")
        for b in [b for b in bs if b["row"] == key]:
            idx.append(f'<h3>{b["title"]}</h3><div class="fit">{b["html"]}</div>')
    idx.append("</body></html>")
    with open(os.path.join(STANDALONE, "index.html"), "w") as f:
        f.write("\n".join(idx))
    print(f"{len(bs)} boards")
    for b in bs:
        print(f'{b["name"]}\t{b["w"]}x{b["h"]}')


if __name__ == "__main__":
    sys.exit(main())
