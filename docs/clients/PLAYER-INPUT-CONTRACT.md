# Player input contract — one routing table, every client obeys it

**Status:** ruled and implemented 2026-09-02 ·
**Source of truth:** [`tests/playback/player-input-contract.json`](../../tests/playback/player-input-contract.json) (input) and [`tests/playback/playback-info-fields.json`](../../tests/playback/playback-info-fields.json) (info panel) ·
**Kept honest by:** `tests/playback/player-input-contract.test.js` (runs in
`make web-check`) · **Built by:** [PLAYER-INPUT-CONTRACT-PLAN.md](PLAYER-INPUT-CONTRACT-PLAN.md)

Companion to [UI-NAVIGATION-AUDIT.md](UI-NAVIGATION-AUDIT.md) (what each
player does today and why it diverged) — this is *what every player must do
with a press, on every surface, from now on*. The tables in §2 are rendered
from the JSON fixture; the fixture is the contract, this page is its
reading. A client is conformant when its reducer reproduces every row of the
fixture under test ([§5](#5-how-a-client-implements-it)), not when someone
has read this page.

The one-sentence version: **a press asks a pure function "given this state
and this input, what happens?", the function's answer is a row in one table
all three clients are tested against, and nothing else in the player is
allowed to answer that question.**

---

## 1. The state machine

Seven states, twelve inputs, three surfaces. States are about *where focus
is and what is pending*, never about which platform delivered the press.

```
                 back                         idle (playing, 4 s)
  ┌──── exit ◀───────── hidden ◀───────────────────────────────┐
  │                        │ any direction / select / tap      │
  │                        ▼ reveal (restores last focus)       │
  │                    transport ──── up ────▶ timeline ◀───┐   │
  │                        ▲ ◀──── down ────      │        │   │
  │      select: activate  │                 left/right    │ back: hide
  │      back:   hide ─────┘                      ▼   select│   │
  │                                             scrub ──────┘   │
  │                                            (preview pending)│
  │      audio/subs/quality/settings ▶ menu ── back ──▶ opener  │
  │      info ▶ info ────────────────── back ──▶ info button    │
  └──────────────── failed ──── back ──▶ exit
```

The two edges that changed on 2026-09-02, and why:

- **hidden → reveal on any direction.** Previously hidden Left/Right/Up/Down
  seeked ±10/±30 s and *then* revealed. The chrome hides 4 s after your last
  press, so the same physical press meant "move focus" and then "seek" with
  no visible boundary — the mechanism behind most "navigating skips the
  film" reports (audit §1 M1). A reveal costs one press; a surprise seek
  costs your place in the film.
- **timeline → scrub → commit.** Previously Android's slider committed a
  1 %-of-film seek on every press and tvOS needed an invisible "engage"
  click before Left/Right meant anything (audit §1 M2). Now Left/Right on
  the bar always *preview* (time label and fill move; nothing about the
  stream is fetched, only the picture for the bar when the server has one),
  Select commits, Back cancels. On transcode and remux a committed seek
  reopens the server session, so preview-then-commit is also the difference
  between one reopen per intention and one per keypress.

---

## 2. Routing tables

Read a cell as *state ⨯ input → outcome*. Outcomes are defined in the
fixture's `outcomes` map and paraphrased in §2.1. A cell that says `ignore`
is a decision, not an omission: the press does nothing and focus does not
move.

<!-- contract:routing:begin -->

_Generated from [`tests/playback/player-input-contract.json`](../../tests/playback/player-input-contract.json) by `scripts/player-contract-table`; do not edit by hand._

**Surface `ten-foot`** — Directional input moves focus: Siri Remote (tvOS), D-pad (Android TV / Google TV), keyboard arrows on a TV browser, and keyboard arrows on the web when the timeline has focus.

| state \ input | `left` | `right` | `up` | `down` | `select` | `select_hold` | `back` | `play_pause` | `skip_back` | `skip_forward` | `tap_surface` | `idle` |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `hidden` | `reveal` | `reveal` | `reveal` | `reveal` | `reveal` | `replay` | `exit` | `toggle_play` | `skip` | `skip` | `reveal` | `ignore` |
| `transport` | `focus_row` | `focus_row` | `focus_row` | `focus_row` | `activate` | `replay` | `hide` | `toggle_play` | `skip` | `skip` | `ignore` | `hide` |
| `timeline` | `preview` | `preview` | `focus_marker_or_ignore` | `focus_transport` | `toggle_play` | `replay` | `hide` | `toggle_play` | `skip` | `skip` | `ignore` | `hide` |
| `scrub` | `preview` | `preview` | `cancel_then_focus_marker_or_ignore` | `cancel_then_focus_transport` | `commit` | `ignore` | `cancel` | `commit_then_toggle_play` | `ignore` | `ignore` | `ignore` | `ignore` |
| `menu` | `menu_focus` | `menu_focus` | `menu_focus` | `menu_focus` | `activate` | `activate` | `close_menu` | `toggle_play` | `ignore` | `ignore` | `close_menu` | `ignore` |
| `info` | `menu_focus` | `menu_focus` | `menu_focus` | `menu_focus` | `activate` | `activate` | `close_info` | `toggle_play` | `ignore` | `ignore` | `close_info` | `ignore` |
| `failed` | `focus_row` | `focus_row` | `ignore` | `ignore` | `activate` | `activate` | `exit` | `ignore` | `ignore` | `ignore` | `ignore` | `ignore` |

**Surface `desktop`** — Pointer plus keyboard on the web. Tab moves focus; arrows are global hotkeys except while the timeline has focus, where the ten-foot timeline rows apply verbatim.

| state \ input | `left` | `right` | `up` | `down` | `select` | `select_hold` | `back` | `play_pause` | `skip_back` | `skip_forward` | `tap_surface` | `idle` |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `hidden` | `skip` | `skip` | `ignore` | `ignore` | `ignore` | `ignore` | `exit` | `toggle_play` | `skip` | `skip` | `toggle_play` | `ignore` |
| `transport` | `skip` | `skip` | `ignore` | `ignore` | `activate` | `ignore` | `exit` | `toggle_play` | `skip` | `skip` | `toggle_play` | `hide` |
| `timeline` | `preview` | `preview` | `ignore` | `ignore` | `toggle_play` | `ignore` | `exit` | `toggle_play` | `skip` | `skip` | `toggle_play` | `hide` |
| `scrub` | `preview` | `preview` | `ignore` | `ignore` | `commit` | `ignore` | `cancel` | `commit_then_toggle_play` | `ignore` | `ignore` | `ignore` | `ignore` |
| `menu` | `menu_focus` | `menu_focus` | `menu_focus` | `menu_focus` | `activate` | `ignore` | `close_menu` | `toggle_play` | `ignore` | `ignore` | `close_menu` | `ignore` |
| `info` | `menu_focus` | `menu_focus` | `menu_focus` | `menu_focus` | `activate` | `ignore` | `close_info` | `toggle_play` | `ignore` | `ignore` | `close_info` | `ignore` |
| `failed` | `ignore` | `ignore` | `ignore` | `ignore` | `activate` | `ignore` | `exit` | `ignore` | `ignore` | `ignore` | `ignore` | `ignore` |

**Surface `touch`** — Direct manipulation: iPhone/iPad and Android phones/tablets. Focus states do not apply; the pointer rows below are the whole contract.

| state \ input | `left` | `right` | `up` | `down` | `select` | `select_hold` | `back` | `play_pause` | `skip_back` | `skip_forward` | `tap_surface` | `idle` |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `hidden` | `ignore` | `ignore` | `ignore` | `ignore` | `ignore` | `ignore` | `exit` | `toggle_play` | `skip` | `skip` | `toggle_chrome` | `ignore` |
| `transport` | `ignore` | `ignore` | `ignore` | `ignore` | `activate` | `ignore` | `hide` | `toggle_play` | `skip` | `skip` | `toggle_chrome` | `hide` |
| `timeline` | `ignore` | `ignore` | `ignore` | `ignore` | `ignore` | `ignore` | `hide` | `toggle_play` | `skip` | `skip` | `toggle_chrome` | `hide` |
| `scrub` | `ignore` | `ignore` | `ignore` | `ignore` | `commit` | `ignore` | `cancel` | `commit_then_toggle_play` | `ignore` | `ignore` | `ignore` | `ignore` |
| `menu` | `ignore` | `ignore` | `ignore` | `ignore` | `activate` | `ignore` | `close_menu` | `toggle_play` | `ignore` | `ignore` | `close_menu` | `ignore` |
| `info` | `ignore` | `ignore` | `ignore` | `ignore` | `activate` | `ignore` | `close_info` | `toggle_play` | `ignore` | `ignore` | `close_info` | `ignore` |
| `failed` | `ignore` | `ignore` | `ignore` | `ignore` | `activate` | `ignore` | `exit` | `ignore` | `ignore` | `ignore` | `ignore` | `ignore` |

**Watch presentation** — Presentation is independent of input surface. Web remains desktop at every width. Inline chrome ignores idle; overlay chrome retains the paused, failed, scrub and panel exclusions. Unmounted return_browser resolves to exit. Legacy native route() remains in force until retained-owner layout acceptance.

| browser / overlay | surface | back | idle |
|---|---|---|---|
| hidden | ten-foot | exit | ignore |
| transport | ten-foot | exit | hide |
| timeline | ten-foot | exit | hide |
| scrub | ten-foot | cancel | ignore |
| menu | ten-foot | close_menu | ignore |
| info | ten-foot | close_info | ignore |
| failed | ten-foot | exit | ignore |
| hidden | desktop | ignore | ignore |
| transport | desktop | ignore | hide |
| timeline | desktop | ignore | hide |
| scrub | desktop | cancel | ignore |
| menu | desktop | close_menu | ignore |
| info | desktop | close_info | ignore |
| failed | desktop | ignore | ignore |
| hidden | touch | exit | ignore |
| transport | touch | exit | hide |
| timeline | touch | exit | hide |
| scrub | touch | cancel | ignore |
| menu | touch | close_menu | ignore |
| info | touch | close_info | ignore |
| failed | touch | exit | ignore |

| browser / inline | surface | back | idle |
|---|---|---|---|
| hidden | ten-foot | exit | ignore |
| transport | ten-foot | exit | ignore |
| timeline | ten-foot | exit | ignore |
| scrub | ten-foot | cancel | ignore |
| menu | ten-foot | close_menu | ignore |
| info | ten-foot | close_info | ignore |
| failed | ten-foot | exit | ignore |
| hidden | desktop | ignore | ignore |
| transport | desktop | ignore | ignore |
| timeline | desktop | ignore | ignore |
| scrub | desktop | cancel | ignore |
| menu | desktop | close_menu | ignore |
| info | desktop | close_info | ignore |
| failed | desktop | ignore | ignore |
| hidden | touch | exit | ignore |
| transport | touch | exit | ignore |
| timeline | touch | exit | ignore |
| scrub | touch | cancel | ignore |
| menu | touch | close_menu | ignore |
| info | touch | close_info | ignore |
| failed | touch | exit | ignore |

| fullscreen / overlay | surface | back | idle |
|---|---|---|---|
| hidden | ten-foot | return_browser | ignore |
| transport | ten-foot | hide | hide |
| timeline | ten-foot | hide | hide |
| scrub | ten-foot | cancel | ignore |
| menu | ten-foot | close_menu | ignore |
| info | ten-foot | close_info | ignore |
| failed | ten-foot | return_browser | ignore |
| hidden | desktop | return_browser | ignore |
| transport | desktop | return_browser | hide |
| timeline | desktop | return_browser | hide |
| scrub | desktop | cancel | ignore |
| menu | desktop | close_menu | ignore |
| info | desktop | close_info | ignore |
| failed | desktop | return_browser | ignore |
| hidden | touch | return_browser | ignore |
| transport | touch | hide | hide |
| timeline | touch | hide | hide |
| scrub | touch | cancel | ignore |
| menu | touch | close_menu | ignore |
| info | touch | close_info | ignore |
| failed | touch | return_browser | ignore |

| fullscreen / inline | surface | back | idle |
|---|---|---|---|
| hidden | ten-foot | return_browser | ignore |
| transport | ten-foot | hide | ignore |
| timeline | ten-foot | hide | ignore |
| scrub | ten-foot | cancel | ignore |
| menu | ten-foot | close_menu | ignore |
| info | ten-foot | close_info | ignore |
| failed | ten-foot | return_browser | ignore |
| hidden | desktop | return_browser | ignore |
| transport | desktop | return_browser | ignore |
| timeline | desktop | return_browser | ignore |
| scrub | desktop | cancel | ignore |
| menu | desktop | close_menu | ignore |
| info | desktop | close_info | ignore |
| failed | desktop | return_browser | ignore |
| hidden | touch | return_browser | ignore |
| transport | touch | hide | ignore |
| timeline | touch | hide | ignore |
| scrub | touch | cancel | ignore |
| menu | touch | close_menu | ignore |
| info | touch | close_info | ignore |
| failed | touch | return_browser | ignore |

All other inputs retain the finite routing cells above.

<!-- contract:routing:end -->

### 2.1 What the outcomes mean

<!-- contract:outcomes:begin -->

_Generated from [`tests/playback/player-input-contract.json`](../../tests/playback/player-input-contract.json) by `scripts/player-contract-table`; do not edit by hand._

| Outcome | What the client does |
|---|---|
| `reveal` | Show chrome; focus the last focused control (initially `play_pause`). No seek. |
| `focus_row` | Move focus within the current row or to the adjacent row per `controls.rows` order; the platform focus engine does this, the reducer only names the target row. |
| `focus_marker_or_ignore` | Focus `skip_marker` if present; else, where the client shows a pending-enhancement chip above the timeline as a button (Android TV), that chip; else nothing. |
| `focus_transport` | Move focus to the transport row, restoring the last transport control (initially `play_pause`). |
| `activate` | Press the focused control. |
| `toggle_play` | Play/pause. Chrome reveals if hidden and the hide timer restarts. |
| `skip` | Immediate relative seek of ±`steps.skip_seconds`. Chrome reveals if hidden. |
| `replay` | Start a subtitle replay, or extend the one running: rewind `steps.replay_seconds` (snapped to the start of the subtitle cue on screen there), show subtitles until playback returns to where the viewer was, resume playing if paused, and hide chrome. See SUBTITLE-REPLAY.md. |
| `preview` | Enter or continue `scrub`: move the pending position by the acceleration ladder; no seek and no playback request. |
| `commit` | Seek to the pending position; return to `timeline` with chrome visible. |
| `cancel` | Discard the pending position; return to `timeline`. |
| `cancel_then_focus_transport` | `cancel`, then `focus_transport`. |
| `cancel_then_focus_marker_or_ignore` | `cancel`, then `focus_marker_or_ignore`. |
| `commit_then_toggle_play` | `commit`, then `toggle_play`. |
| `close_menu` | Close the open menu; focus returns to the control that opened it. |
| `close_info` | Close the info panel; focus returns to `info`. |
| `menu_focus` | Focus stays inside the menu (trapped) — the platform moves it among the menu's own items. |
| `hide` | Hide chrome; remember the focused control; focus the surface. |
| `exit` | Leave the player. |
| `toggle_chrome` | Touch: hide chrome if visible, else reveal. |
| `ignore` | Nothing happens; focus does not move. |
| `return_browser` | Restore the retained watch browser without stopping playback; resolve to exit when no browser is mounted. |

<!-- contract:outcomes:end -->

### 2.2 Precedence of `back`

For watch-and-browse, the generated watch table above adds presentation
(`browser` or `fullscreen`) and chrome placement (`overlay` or `inline`).
The seven interaction states remain unchanged. Web uses `desktop` at every
width, including coarse-pointer devices; resizing never changes input surface.

Back first cancels scrub, closes a menu, or closes playback info. At a browser
root, including failure, desktop ignores it and touch/ten-foot exit. In
fullscreen, hidden and failed return to the browser; visible transport/timeline
return on desktop and hide on touch/ten-foot. `return_browser` preserves media
and restores the mounted browser. Without a mounted browser it means `exit`.
Legacy native players retain their original routing until owner acceptance;
their adapters explicitly resolve the new outcome to exit.

Inline web chrome ignores idle so below-picture content cannot collapse.
Overlay idle keeps the existing playing-only timer and scrub/panel/failure
exclusions. Escape outside the player belongs to the page. Browser-API
fullscreen consumes Escape before the adapter; fullscreenchange performs the
return. Such unreachable key cells need browser evidence, not fabricated key
coverage. The Close button always cleans up the active interaction then exits.


---

## 3. Controls — the row grammar

Playback offers four skip buttons: back 30 seconds, back 10 seconds,
forward 10 seconds, and forward 30 seconds, with play/pause in the middle.
The same controls appear on web, Apple, and Android, including downloaded
playback. Each uses the existing relative seek path and clamps to the title
bounds. Media keys and desktop arrow shortcuts retain their 10-second step.

Three rows, top to bottom. The timeline row contains exactly one focusable
thing. That single constraint is what makes horizontal input on the bar
safe to mean "scrub": there is nothing beside it to be unreachable.

```
 ten-foot / wide touch / desktop                 narrow touch
 ┌────────────────────────────────────┐          ┌──────────────────────┐
 │ title · badges · context           │          │ title · badges       │
 │                        [Skip intro]│  marker  │            [Skip …]  │
 │ 0:42:10 ━━━━━━━━●──────── 1:59:00  │  timeline│ 0:42 ━━━●──── 1:59   │
 │ ⟲30 ⟲10 ▶ ⟳10 ⟳30   🔊 CC ◆ ⚙ ⓘ │  transport│ ⟲30 ⟲10 ▶ ⟳10 ⟳30  │
 └────────────────────────────────────┘          │ 🔊  CC  ◆  ⚙  ⓘ  ◲ ✕ │
                                                 └──────────────────────┘
```

<!-- contract:rows:begin -->

_Generated from [`tests/playback/player-input-contract.json`](../../tests/playback/player-input-contract.json) by `scripts/player-contract-table`; do not edit by hand._

| Row | Items in order | Surfaces | Focusable | Notes |
|---|---|---|---|---|
| `bar` | `airplay` · `close` | `desktop` · `touch` | all | A corner strip over the picture, not a row in the chrome: every client that has a Close puts it there — top-trailing on the web, top-leading on iOS and on Android, where a television cannot focus it at all. `close` is last here for the same reason it was last in the transport row: the control that ends the session is the one you should not land on by accident. Nothing here is a horizontal neighbour of a transport button. `close` when touch and desktop only — a ten-foot player exits with `back` · `airplay` when web, and only while the browser reports an AirPlay target |
| `marker` | `skip_marker` | all | all | Present only while a skip-intro/credits marker is active. Sits above the timeline row, right-aligned. Reachable by `up` from the timeline; never a horizontal neighbour of anything. |
| `timeline` | `time_elapsed` · `timeline` · `time_total` | all | `timeline` | Its own full-width row. The timeline is never a horizontal neighbour of a button — Left/Right on it belong to scrubbing, so a button beside it would be unreachable without a seek. |
| `transport` | `replay` · `skip_back_30` · `skip_back` · `play_pause` · `skip_forward` · `skip_forward_30` · spacer · `audio` · `subtitles` · `quality` · `settings` · `info` · `title_info` · `pip` · `larger` · `fullscreen` | all | all | One row on ten-foot and on wide touch/desktop. Narrow touch splits it after `spacer` into a transport line and an options line; order within each line is unchanged. `surface_placement` names the one control a surface renders somewhere else: the web puts `info` in the `bar` row, where its ✕ already lives, and the native clients keep it here. Narrow web also splits after spacer, without changing its desktop surface placement; constrained overlay players wrap their options based on player width to preserve touch target sizes. `replay` when ten-foot only (Apple TV, Android TV / Google TV) · `audio` when more than one audio track · `subtitles` when at least one subtitle track · `quality` when server ladder has rungs · `pip` when platform reports picture-in-picture possible (never tvOS) · `title_info` when web only, wide watch or fullscreen; compact has an always-on side panel · `fullscreen` when web only — a native player is already full screen · `larger` when web only, non-narrow watch browser; absent from the DOM on narrow web `desktop` renders `info` at position 0 of the `bar` row |

**`settings` holds:** `autoplay_next` · `auto_skip` · `audio_sync` · `playback_speed_reserved`.

<!-- contract:rows:end -->

Narrow touch splits the transport row at the spacer into two lines; order
within each line is unchanged. Nothing else moves between surfaces.

These are preferences, not moment-to-moment controls; today they are
scattered as top-level buttons on the web (`⏭ Auto-skip`, `▶ Autoplay`,
`⇄ Sync`), a top-level `autoplay` button on Apple, and Android's "Playback
settings" panel — Android's shape is the one kept. Paul ruled the
recommended default: web and Apple fold those preferences into `settings`,
and no preference remains a transport-row peer.

**Focus memory.** `initial_focus` is `play_pause`. `reveal` restores the
last focused control; `focus_transport` restores the last *transport*
control. Closing a menu or the info panel returns focus to whatever opened
it. Focus is never sent to an invisible element: a hidden surface takes
focus only while chrome is hidden, and the failure view's buttons keep it
until `back`.

---

## 4. Timings and steps

<!-- contract:timings:begin -->

_Generated from [`tests/playback/player-input-contract.json`](../../tests/playback/player-input-contract.json) by `scripts/player-contract-table`; do not edit by hand._

| Name | Value |
|---|---|
| `hide_after_ms` | 4000 |
| `hidden_only_while_playing` | true |
| `preview_auto_commit_ms` | none |
| `desktop_hotkey_coalesce_ms` | 350 |
| `select_hold_ms` | 1000 |
| `steps.skip_seconds` | 10 |
| `steps.replay_seconds` | 30 |
| `steps.preview_acceleration` | 10 s from repeat 0 · 30 s from repeat 5 · 60 s from repeat 10 |
| `steps.vertical_seek_seconds` | none |

- hide_after_ms: chrome hides this long after the last input while playing. Never while paused, failed, scrubbing, or with a menu or the info panel open.
- preview_auto_commit_ms is null: a pending preview commits only on `select` (ten-foot) or pointer release (touch); it never commits on a timer.
- desktop_hotkey_coalesce_ms: arrow hotkeys on the desktop body accumulate against one frozen base, but the physical key owns the gesture. The timer may commit only after keyup; blur commits the visible target and attachment replacement cancels it.
- select_hold_ms: Select/OK held this long is `select_hold`, not `select`. Where the reducer owns the press (hidden, timeline, scrub) the tap is delivered on release, so a replay never also taps, and a long press that is not a replay (in a scrub, or one the player refuses) is still that tap; where the platform's focused control owns it (transport, menu, info, failed) the press goes to that control as before and, in transport, a hold that fires `replay` swallows the release.

<!-- contract:timings:end -->

Why these values: Apple already used 4 s for the hide, while Android's 3.8 s
and the web's 2.6 s were independent guesses — one number, long enough to
read a row. A paused film with no chrome is a black frame with no
affordance, so the hide runs only while playing. The preview ladder replaces
the ±30 s vertical seek with something a held key discovers by itself.

On tvOS, holding a directional click on the focused timeline starts repeating
previews after 350 ms, then advances every 150 ms through the same acceleration
ladder. Release stops the preview; Select commits and Back cancels. The hold
owner retires when focus leaves the timeline, a different command arrives, or
the app becomes inactive. Native move repeats cannot double-count timer ticks.

On ten-foot, Select/OK held for `timings.select_hold_ms` is `select_hold`, not
`select`. Where the reducer owns the press (`hidden`, `timeline`, `scrub`) the
tap is delivered on release, so a replay never also taps, and a long press that is not a replay (in a scrub, or one the player refuses) is still that tap. Where the platform's
focused control owns it (`transport`, `menu`, `info`, `failed`) the press goes
to that control as before; in `transport`, a hold that fires `replay` swallows
the release.

---

## 4a. Live TV — the same rulings on a surface with no timeline

Live television is the finite player's contract with everything that assumes
a timeline removed and one thing added. There is nothing to seek, nothing to
scrub, no menu and no info panel; there is a channel. So the live table is a
sibling of §2's, generated from the `live` section of the same fixture, and
every client routes it through the same one-table reducer:
`PlaybackPolicy.routeLiveInput`, `PlayerInputRouting.routeLive`, and
`PlayerInputPolicy.routeLive`.

It is a second table rather than a fourth surface in §2 because the fixture's
own well-formedness test requires every surface to answer all seven finite
states. A `live` surface would have to invent a `timeline`, a `scrub`, a
`menu` and an `info` state that a live stream can never enter — a lie in the
place the clients are tested against. One fixture, two tables, three clients
keeps the property that mattered without the lie.

The two rulings that carry over unchanged, from 2026-09-02: a directional
press on a hidden overlay only reveals it, and a ten-foot channel list is
preview-then-commit. The one that does not: on the desktop, `up`/`down` tune
directly, because a keyboard user has no focus ring to preview with and the
mouse already drives the neighbour strip.

<!-- contract:live:begin -->

_Generated from the `live` section of [`tests/playback/player-input-contract.json`](../../tests/playback/player-input-contract.json) by `scripts/player-contract-table`; do not edit by hand._

**Surface `ten-foot`** — Siri Remote (tvOS) and D-pad (Android TV / Google TV). Root browsing delegates ordinary focus to the native framework; custom grids and fullscreen chrome handle only the events they own.

| state \ input | `left` | `right` | `up` | `down` | `select` | `back` | `play_pause` | `tap_surface` | `idle` |
|---|---|---|---|---|---|---|---|---|---|
| `browser` | `delegate` | `delegate` | `delegate` | `delegate` | `delegate` | `exit` | `ignore` | `delegate` | `ignore` |
| `fullscreen_hidden` | `reveal` | `reveal` | `reveal` | `reveal` | `reveal` | `return_browser` | `toggle_play` | `reveal` | `ignore` |
| `fullscreen_controls` | `focus_control` | `focus_control` | `focus_control` | `focus_control` | `activate` | `hide` | `toggle_play` | `ignore` | `hide` |
| `temporary_guide` | `focus_cell` | `focus_cell` | `focus_cell` | `focus_cell` | `activate` | `close_panel` | `toggle_play` | `ignore` | `ignore` |
| `menu` | `focus_panel` | `focus_panel` | `focus_panel` | `focus_panel` | `activate` | `close_panel` | `toggle_play` | `ignore` | `ignore` |
| `programme_details` | `focus_panel` | `focus_panel` | `focus_panel` | `focus_panel` | `activate` | `close_panel` | `toggle_play` | `ignore` | `ignore` |
| `stream_info` | `focus_panel` | `focus_panel` | `focus_panel` | `focus_panel` | `activate` | `close_panel` | `toggle_play` | `ignore` | `ignore` |

**Surface `desktop`** — Pointer plus keyboard on the web while the Live TV host is fullscreen or focused. Existing channel-strip hotkeys remain unchanged.

| state \ input | `left` | `right` | `up` | `down` | `select` | `back` | `play_pause` | `tap_surface` | `idle` |
|---|---|---|---|---|---|---|---|---|---|
| `browser` | `delegate` | `delegate` | `delegate` | `delegate` | `delegate` | `ignore` | `ignore` | `delegate` | `ignore` |
| `fullscreen_hidden` | `strip_prev` | `strip_next` | `channel_up` | `channel_down` | `ignore` | `exit` | `toggle_play` | `reveal` | `ignore` |
| `fullscreen_controls` | `strip_prev` | `strip_next` | `channel_up` | `channel_down` | `tune` | `exit` | `toggle_play` | `ignore` | `hide` |
| `temporary_guide` | `focus_cell` | `focus_cell` | `focus_cell` | `focus_cell` | `activate` | `close_panel` | `toggle_play` | `ignore` | `ignore` |
| `menu` | `delegate` | `delegate` | `delegate` | `delegate` | `delegate` | `close_panel` | `toggle_play` | `ignore` | `ignore` |
| `programme_details` | `delegate` | `delegate` | `delegate` | `delegate` | `delegate` | `close_panel` | `toggle_play` | `ignore` | `ignore` |
| `stream_info` | `delegate` | `delegate` | `delegate` | `delegate` | `delegate` | `close_panel` | `toggle_play` | `ignore` | `ignore` |

**Surface `touch`** — iPhone/iPad and Android phones/tablets. Focus states do not apply; tapping the picture is the whole contract.

| state \ input | `left` | `right` | `up` | `down` | `select` | `back` | `play_pause` | `tap_surface` | `idle` |
|---|---|---|---|---|---|---|---|---|---|
| `browser` | `ignore` | `ignore` | `ignore` | `ignore` | `ignore` | `exit` | `ignore` | `ignore` | `ignore` |
| `fullscreen_hidden` | `ignore` | `ignore` | `ignore` | `ignore` | `ignore` | `exit` | `ignore` | `toggle_chrome` | `ignore` |
| `fullscreen_controls` | `ignore` | `ignore` | `ignore` | `ignore` | `activate` | `exit` | `ignore` | `toggle_chrome` | `hide` |
| `temporary_guide` | `ignore` | `ignore` | `ignore` | `ignore` | `activate` | `close_panel` | `ignore` | `ignore` | `ignore` |
| `menu` | `ignore` | `ignore` | `ignore` | `ignore` | `activate` | `close_panel` | `ignore` | `close_panel` | `ignore` |
| `programme_details` | `ignore` | `ignore` | `ignore` | `ignore` | `activate` | `close_panel` | `ignore` | `close_panel` | `ignore` |
| `stream_info` | `ignore` | `ignore` | `ignore` | `ignore` | `activate` | `close_panel` | `ignore` | `close_panel` | `ignore` |

| Outcome | What the client does |
|---|---|
| `reveal` | Draw the overlay and restart the auto-hide timer. Nothing else happens — the press that reveals never also acts. |
| `hide` | Hide the overlay and drop focus back to the picture. |
| `delegate` | Return the event unconsumed so the native focus or button framework receives it exactly once. |
| `focus_control` | Move deliberately among Guide, Channels, Pause/Play live, Info, and More. |
| `focus_cell` | Move to the adjacent programme, or to the programme covering the same anchor time in the adjacent channel. |
| `focus_panel` | Move within the open menu, details, or Info panel without escaping it. |
| `activate` | Activate the focused overlay control. On a focused channel row that means tune it. |
| `close_panel` | Close the temporary guide, menu, details, or Info and restore its exact opener. |
| `return_browser` | Leave fullscreen for the saved root layout without stopping or retuning the current session. |
| `strip_prev` | Move the neighbour strip's preview one channel earlier and reveal the overlay if it was hidden. Previewing never opens a tuner. |
| `strip_next` | Move the neighbour strip's preview one channel later and reveal the overlay if it was hidden. |
| `tune` | Open the previewed channel: release the current lease and start one session on the new channel. |
| `channel_up` | Tune the previous channel in the visible order directly, subject to the 350 ms coalescing rule. |
| `channel_down` | Tune the next channel in the visible order directly, subject to the 350 ms coalescing rule. |
| `toggle_play` | Pause or resume the live picture. Pausing does not rewind and does not hold the tuner past the no-progress release. |
| `toggle_chrome` | Show the overlay if it is hidden, hide it if it is shown. |
| `exit` | Leave the presentation: exit fullscreen on the desktop, leave the live surface on a television. |
| `ignore` | Do nothing. The input belongs to another owner in this state. |

| Timing | Value |
|---|---|
| `hide_after_ms` | 4000 |
| `hidden_only_while_playing` | true |
| `channel_coalesce_ms` | 350 |
| `preview_auto_commit_ms` | none |
| `guide_poll_unavailable_s` | 30 |
| `guide_poll_min_s` | 15 |
| `guide_poll_after_next_refresh_s` | 5 |
| `retire_liveness_probe_ms` | 250 |
| `retire_orphan_after_keepalives` | 3 |
| `start_replay_attempts` | 1 |
| `guide_poll_ceiling_s` | 1200 |

**Hotkeys** (desktop, only while the live host is fullscreen or focused): `f` fullscreen · `m` mute · `p` picture_in_picture · `g` guide_sheet · `escape` exit.

- A live stream has no seekable timeline, so no row here seeks, records, rewinds, or schedules playback.
- A directional press or Select on hidden ten-foot controls only reveals them; the revealing press never also moves focus or tunes.
- Root channel focus and playing channel are independent. Native focus movement is unconsumed, and Select reaches the focused button exactly once.
- `ten-foot`: The root browser uses native focus and a persistent preview player. Fullscreen reveal and the programme grid intercept only the moves they own.
- `desktop`: Existing web channel-strip keys remain direct tune controls. Desktop menus and details delegate ordinary focus while Back closes the panel.
- `touch`: `play_pause` is `ignore`: a phone has no hardware transport key over this surface and the tap answer is the whole contract.

<!-- contract:live:end -->

---

## 5. How a client implements it

Three layers, and the middle one is the only one allowed to think.

```
 platform event ──▶ ADAPTER ──▶ REDUCER ──▶ OUTCOME ──▶ VIEW applies it
 (KeyEvent,         maps to      pure:                   focus moves,
  UIPress,          (state,      (state, input)          seeks, timers,
  KeyboardEvent)    input)       → outcome               chrome
```

- **Adapter** — the only file per client that may mention a key code,
  `MoveCommandDirection`, `KeyEvent.KEYCODE_*`, or `e.key`. It turns the
  platform event into one of the twelve contract inputs and reads the
  current state off the view model. It is deliberately boring.
- **Reducer** — one pure function per client, no platform imports,
  signature-equivalent to `route(surface, state, input) → outcome`. Apple
  extends `TVPlayerRemoteRouting` (`PlayerView.swift:77-107` at
  `18886477`) into `PlayerInputRouting`; Android extends
  `playerSeekDeltaMs`/`playerBackAction` (`PlayerScreen.kt:322-341`) into
  `PlayerInputPolicy`; the web extends `PlaybackPolicy.seekDeltaSeconds`
  (`playback-policy.js:747-760`) into `PlaybackPolicy.routeInput`. Each is
  tested against the fixture, row for row.
- **View** — applies outcomes. It may own *how* focus moves within a row
  (that is the platform's engine) but not *whether* a press seeks.

The rule that keeps the moles from coming back: **no key code outside the
adapter.** `scripts/player-input-fence` runs from `make validate-staged` on
any diff that touches a client or the web —
it hangs off `apple.client`, `android.client`, `playback.pipeline` and
`web.experience` — and it fails on `KEYCODE_`, `onMoveCommand`,
`onExitCommand`, `onPlayPauseCommand`, `onKeyEvent`/`onPreviewKeyEvent`, a
Compose `Key.` constant, `pressesBegan`/`UIKeyCommand`/`onKeyPress`,
`MPRemoteCommandCenter`, a `keydown`/`keyup` listener, an `onkeydown`
attribute, or `event.key`/`event.keyCode` in any shipped client file other
than the named adapter. Allowed regions are named with a reason beside
their anchors; test trees are not scanned, because driving real key events
is how a view is proved to consume its reducer. A new behaviour has to go
through the table, where the test will ask what the other two clients do.

Per-surface adapters map inputs as follows; anything not listed is
`ignore`d by the adapter before it reaches the reducer.

| Contract input | tvOS (Siri Remote) | Android TV (D-pad) | iOS / Android touch | Web |
|---|---|---|---|---|
| `left`/`right`/`up`/`down` | `onMoveCommand` directions | `KEYCODE_DPAD_*` | — | Arrow keys |
| `select` | Select (`onTapGesture` on the focused view) | `DPAD_CENTER`/`ENTER` | tap on a control | Enter; Space when the timeline is focused |
| `select_hold` | Select held 1 s | `DPAD_CENTER`/`ENTER` held 1 s | — | — |
| `back` | Menu (`onExitCommand`) | `BACK` | system back (Android); iOS has no producer | Escape; `GoBack`/`BrowserBack`; `keyCode` 10009 (Tizen) or 461 (webOS) |
| `close` (`close_control`, not a table input) | — | — | ✕ (iOS) / back arrow (Android phone) | `✕ Close` |
| `play_pause` | Play/Pause (`onPlayPauseCommand`, **on every state's root**, not only the hidden surface) | `MEDIA_PLAY_PAUSE` | lock-screen / headset commands | Space or K when the timeline is not focused; MediaSession `play` and `pause` as two handlers, each routed through this table and idempotent on the viewer's intent |
| `skip_back`/`skip_forward` | — (no producer) | `MEDIA_REWIND`/`MEDIA_FAST_FORWARD` | remote-command skips | J / L; MediaSession `seekbackward`/`seekforward`, routed through this table, honouring the browser's own `seekOffset` |
| `tap_surface` | — | — | tap on the video | click on the video |
| `idle` | hide timer | hide timer | hide timer | hide timer |

On the web the MediaSession commands are decoded in the same
`player-input-adapter` region as the keys, because they are the same question
asked by a different producer — the OS media keys, a headset button, the lock
screen. They are routed through the same table as the keys
(`watchRouteInput(playerInputState(), …)`): `failed` ignores `play_pause` and
both skips, `scrub` commits the pending seek before `play_pause` acts and
ignores the skips, and `menu`/`info` ignore the skips. `play` and `pause` are
separate handlers and each is idempotent on the viewer's **intent** (the
pending open's, else the player's `wantsPlayback`), never on the element's
`paused`: a pending open and every reattach leave the element paused while the
viewer still wants playback, so a `play` sent then leaves it playing and a
`pause` pauses it. The `playbackState` the OS shows is the same intent. Every
handler is installed behind a feature check for `mediaSession` and again per
action, because a browser throws on an action it does not implement.
`nexttrack` has a handler only while autoplay-next is on and the title is not
known to be something other than an episode — a browser shows a Next control
for any action that has a handler — and changing the setting re-registers or
removes it. There is no Remote Playback or Chromecast claim.

On Apple, every explicit Play/Pause producer—including the tvOS Siri Remote and
iOS lock-screen/headset commands—routes through the same playback-request
setter. Resume publishes active control intent in sequence order. If a seek or
prepared replacement owns the next destination, the controller retains the
requested-play state but does not start the predecessor item while that work is
pending. Readiness evidence may be shown in Developer settings, but it never
disables the user's enable control.

---

## 6. How it is enforced

1. **The fixture is well-formed and the doc matches it.**
   `tests/playback/player-input-contract.test.js` checks every surface ×
   state × input has one defined outcome, that the three rulings are
   encoded (hidden directions reveal; timeline is preview/commit/cancel;
   nothing vertical seeks; Play/Pause works with chrome up; no auto-hide
   under scrub/menu/info/failed), and that §2, §2.1, §3's row table, §4 and
   §7 of this page are byte-identical to `scripts/player-contract-table`'s
   rendering. Change the fixture, run `scripts/player-contract-table --write
   --embed`, commit all of it. The test runs in the `preflight` job of both
   pull-request workflows, and a fixture-only diff also selects both native
   client suites and the web layout lane.
2. **Each reducer reproduces the fixture.** Web: `web-policy.test.js` loads
   the JSON and asserts `routeInput` over every row. Android: a JUnit test
   whose resource directory *is* `tests/playback/`
   (`app/build.gradle.kts`). Apple: an XCTest over the same files, added to
   both test targets as resources in `project.yml`. There are no copies to
   keep in step — every client reads the one fixture. The numbers are read
   too: the web takes `hide_after_ms`, `skip_seconds` and the coalesce
   window from the generated embed, and Apple asserts
   `controlAutoHideDelayNanoseconds` against `timings.hide_after_ms`.
3. **Each view consumes its reducer.** A reducer nobody calls proves
   nothing — this repo has already had seven production lines revert green
   because a test pinned an extracted helper instead of the call site.
   Android's Compose test
   drives real key events through `Controls` and asserts outcomes;
   Apple's test reflects on the view tree the way
   `testTVSeriesAndSeasonShelvesAcceptDirectionalFocusFromTheirHeaders`
   already does; the web's `web-policy.test.js` slices the shipped
   `keydown` handler out of `index.html` and executes it, the pattern the
   stall-counter tests use.
4. **The row grammar is a DOM/semantics fact, not a screenshot.** Web: a
   test reads the `#player` line of `index.html` and asserts the id order
   per row. Android: a Compose semantics test asserts the sibling order and
   that only the timeline is focusable in its row. Apple has no equivalent
   yet — an earlier draft of this section named a `PlayerControlPlan` type
   that was never built, and the shipped test only substring-orders the
   options group.

   The web used to diverge here and the divergence is now written down
   rather than argued with: `close` is in no client's transport row (the web
   puts it top-trailing, iOS and Android top-leading, a television has none
   and exits with `back`), so it moved to a `bar` row; `title_info`,
   `fullscreen` and `airplay` exist only on the web and are named as such;
   and the one control a surface genuinely relocates — desktop's `info`,
   which sits beside the ✕ rather than in the button row — is
   `surface_placement` on the transport row, so `player-dom.test.js` derives
   the expected order for BOTH rows from the fixture. Paul ruled it this way
   on 2026-09-02: describe what each surface does, rather than move two
   buttons on the web to satisfy a row grammar written for a remote.
5. **No key code outside the adapter** — the grep gate in §5.
6. **The playback-info panel shows the fixture's rows.** Each client's
   panel is built from a row list the test compares, label for label and
   mode for mode, against
   [`tests/playback/playback-info-fields.json`](../../tests/playback/playback-info-fields.json)
   (§7). Android already has a section/row builder and an instrumented test
   of its Standard labels; Apple's ledger types become non-private so the
   same test can exist; the web's `updateStats` builders are sliced and
   executed like the rest of the shipped JS.

---

## 7. Playback info — a shared hierarchy across clients

The expanded panel is the `info` state of §2: Back closes it, focus returns
to the Info button, and playback chrome does not auto-hide underneath it.

The fixture's definition of `info` covers both forms a panel takes, and the
web's `playerInputState` and `playerPanelOutcome` implement it. A modal panel,
the web's side or bottom sheet, covers the player's controls: it is `info`
wherever focus is, and Tab cycles inside it. The docked panel sits beside the
picture and is not modal: it is `info` only while focus is inside it, Tab
walks out of it, and with focus on the transport or timeline beside it that
state routes the input, so the arrows seek as they do without it and a tap on
the picture toggles play and leaves the panel open. Wherever focus is, an open
panel keeps two things: Back closes it before it can leave the player (§2.2's
scrub → menu → info precedence), and the chrome does not hide beside it. The
reason for the split: a sheet hides the transport, so nothing else can take
the input, while a docked panel leaves the transport usable and must not
steal its keys. The Live TV panel follows the same rule.

On the web a page can be longer than its panel, so inside the panel
`menu_focus` also reads it. Left and Right step through every control, the
tabs included. Up and Down treat the tab row as one stop: Down moves from it
into the page, takes the next control once it is at most a line away, and
scrolls while there is page left before it; Up is the reverse. Page Up, Page
Down, Home and End scroll the page and leave focus where it is. They are not
contract inputs: like Home and End on the timeline, the web adapter answers
them itself. The panel scrolls its own page because its header sits beside the
scroller, where the browser's default would scroll the page behind the player.
A paired phone or CEC remote reads the open panel with the same directions,
wherever focus is, and Back closes it (TV-REMOTE-PROTOCOL.md §1). While a seek
is pending or a failure prompt is up, those come first (§2.2) and the remote
stays restricted.
On televisions each group is one focus stop, every row stays reachable to
VoiceOver and TalkBack, and pages never scroll (design §3). Phone rows stack; wider displays keep
source and player measurements beside each other.

| Stored mode | Displayed name | Purpose |
|---|---|---|
| `mini` | Compact | Labeled playing resolution, playback state and device buffer. |
| `standard` | Overview | Player picture, original source, method and reason, tracks, buffer and interruptions. |
| `details` | Details | Picture & sound, Buffer & delivery, Server work; Live stream & reception when applicable. |
| `debug` | Diagnostics | Every available observation, including session and surface history, grouped by purpose. |

Existing persisted `mini`, `standard` and `debug` values retain their meanings;
`details` is additive. Main players persist the choice; the Live TV sheet opens
on Overview. Compact leaves transport behavior unchanged. The fixture's mode
sets describe availability to each presentation, not an instruction to dump
all rows into Overview. Its `placement` remains a classification of prose
versus short values; both now keep explanations next to the value.

**Resolution never silently disappears.** The headline uses positive dimensions
from the attached player's presentation API. Missing, zero or invalid dimensions
show `Not reported`. Source metadata and stream/manifest metadata have separate
labels and never substitute for the observed picture. Web suppresses predecessor
measurements while a replacement is pending. Native views read the current
player/item, and Live TV samples only while its panel is open.

**Measurements have separate meanings.** Device buffer is contiguous loaded
media ahead of the playhead. Server-ready media is a separate observation.
Stream bitrate describes media; observed download rate describes transfers;
server response completion does not prove client receipt or playback. An audio
track is not proof of speaker or HDMI output. Buffering interruptions exclude
intentional pauses; unavailable counters say `Not reported`, not zero. Live-edge
distance is to available stream media and is not broadcast latency.

**Web Live TV controls follow the attached session.** The guide has one
transport button: Pause while playing or buffering, Resume live while paused
or blocked by browser autoplay, and no transport button while idle, tuning,
or failed. The Playback info opener is disabled without an active session.
The live panel requires attached media and closes when that attachment is
lost; an empty tuner panel must not survive onto a movie page. Ordinary file
playback keeps its own information panel. The lifecycle regressions live in
[`tests/web/live-tv.test.js`](../../tests/web/live-tv.test.js).

**Diagnostics remain available.** The canonical fields below retain their IDs,
units and platform applicability. Source, delivery, encoder, control and surface
history are still reachable under grouped disclosures. Extra Live TV fields
include source observation time, reception and live-edge distance. Diagnostics
show server sample age when available; no synthetic freshness or health score is
created for a platform that does not report it.

**One home per reading.** Since 2026-12-12 every field also carries where
the accepted redesign ([PLAYBACK-INFO-DESIGN.md](PLAYBACK-INFO-DESIGN.md))
draws it. `home` is the page, with `group` on Diagnostics; a field has exactly
one. `applies_to` lists the session kinds the reading can exist for, so a
client offers no row for a kind outside it. `summary` lists the only other
places the reading may repeat (the Overview topic rows, the stats strip).
`folds_into` names the field that will carry a reading shown twice today.
`planned_fields` are the four Live TV readings clients draw outside the
contract today; they join `fields` when the Live TV page is built. All three
clients place their rows by these keys.

**Six reading states, no forced rows.** Since 2026-12-13 the fixture has no
per-field flag that keeps a row on screen without a value, and no single rule
for drawing a missing reading. A reading is in one of the six
`reading_states` (design §2.7): a row is drawn only when it is measured or
stale; a reading this client or server cannot take is listed under Data
availability; one not yet arrived is not drawn. The one startup exception,
Player picture reading "Not reported" on Overview, belongs to the Overview
page, not to the field. The forced rows went because they showed empty
"Unavailable" boxes, and one word stood for four different situations.

**What the legacy keys still do.** `section`, the per-field `modes` and the
top-level `modes` and `sections` no longer place any row on any client. They
stay because three checks still read them: `scripts/web-shape-check` (run by
`make effort-web-static-check`, and pinned by
`tests/validation/test_effort_web_static.py`) requires a known section and a
non-empty `modes` list, the contract test refuses a duplicate label within a
section, and the table below is grouped by section with one column per mode.
The four stored mode values are not read from the fixture: each client keeps
them in its own settings code, and they open the pages as described under
"Stored setting" in the design.

<!-- contract:info:begin -->

_Generated from [`tests/playback/playback-info-fields.json`](../../tests/playback/playback-info-fields.json) by `scripts/player-contract-table`; do not edit by hand._

Session kinds: **D** Direct play: the file is sent as stored. **R** Direct stream (method remux): the server repackages without re-encoding. **T** Transcode: the server is encoding now. **C** Cached transcode: a finished encode is served. **L** Live TV. **O** Offline: a downloaded copy played from the device.

**PLAYBACK**

| Row | mini | standard | details | debug | Format | Placement | Available on | Home | Session kinds | Note |
|---|---|---|---|---|---|---|---|---|---|---|
| `Method` | – | ✓ | ✓ | ✓ | text | grid | all | Overview | all | Repeats on: strip. The delivery verdict — the same vocabulary on every client: Direct play · Remux · Transcode · Transcode · cached; the encoder and rung follow as a clause ("Transcode · nvenc · 1080p"). |
| `Playback mode` | – | – | – | ✓ | text | grid | web | Diagnostics / Session | D R T C L | Live HLS / VOD HLS / progressive — the web presentation kind. Native players have one presentation. |
| `Position` | – | ✓ | ✓ | ✓ | position | grid | all | Diagnostics / Session | all |  |
| `Reason` | – | ✓ | ✓ | ✓ | list | notes | all | Overview | all | Why the server chose this method. |
| `Build` | – | – | – | ✓ | text | grid | all | Diagnostics / Session | all |  |
| `Transport` | – | – | – | ✓ | text | notes | all | Diagnostics / Session | all |  |
| `File ID` | – | – | – | ✓ | text | grid | all | Diagnostics / Session | D R T C O |  |
| `Session` | – | – | – | ✓ | text | notes | all | Diagnostics / Session | D R T C L |  |
| `Switched` | – | – | – | ✓ | list | notes | web | Diagnostics / Session | T C L | Auto-quality moves this session. |

**SOURCE**

| Row | mini | standard | details | debug | Format | Placement | Available on | Home | Session kinds | Note |
|---|---|---|---|---|---|---|---|---|---|---|
| `Original video` | – | ✓ | ✓ | ✓ | list | notes | all | Picture | all | Repeats on: overview. codec · profile · bit depth · HDR format. |
| `Source frame` | – | ✓ | ✓ | ✓ | resolution | grid | all | Picture | all | Repeats on: overview. |
| `Source pixel aspect` | – | – | ✓ | ✓ | text | grid | all | Picture | all |  |
| `Source display aspect` | – | – | ✓ | ✓ | text | grid | all | Picture | all |  |
| `Source bitrate` | – | ✓ | ✓ | ✓ | bitrate | grid | all | Picture | all |  |
| `Container` | – | ✓ | ✓ | ✓ | text | grid | all | Picture | all |  |
| `Source audio track` | – | ✓ | ✓ | ✓ | list | notes | all | Audio and subtitles | all | Repeats on: overview. codec · channels · language, "+N tracks" when more exist. |
| `File` | – | – | – | ✓ | text | notes | android | Diagnostics / Session | D R T C | The library file's name, from the title's file list. Only the Android player has it: no playback response carries a file name, the web reads none, and a playback URL is not a file name. A Live TV channel has no file, and no offline player reads one for a downloaded copy. |
| `AV offset` | – | – | – | ✓ | millis | grid | all | Diagnostics / Player | all | Applied offset; the container-declared value follows in parentheses when it differs. |

**NOW DECODING**

| Row | mini | standard | details | debug | Format | Placement | Available on | Home | Session kinds | Note |
|---|---|---|---|---|---|---|---|---|---|---|
| `Player display size` | ✓ | ✓ | ✓ | ✓ | resolution | grid | all | Picture | all | Repeats on: overview · strip. Presentation dimensions reported by the attached player; not encoded frame dimensions. |
| `Stream frame` | ✓ | ✓ | ✓ | ✓ | resolution | grid | all | Picture | R T C L | Repeats on: overview. Encoded output plan or eligible attached stream sample, with provenance shown beside the value. Never the source's or the player's dimensions in its place. |
| `Stream pixel aspect` | – | – | ✓ | ✓ | text | grid | all | Picture | R T C L |  |
| `Frame comparison` | – | – | ✓ | ✓ | text | grid | all | Picture | R T C L |  |
| `Aspect comparison` | – | – | ✓ | ✓ | text | grid | all | Picture | R T C L |  |
| `Stream format` | – | ✓ | ✓ | ✓ | text | grid | all | Picture | R T C L | Repeats on: overview. Codec, scan and cadence only. Stream frame is the sole active output dimension row. |
| `Device audio output` | – | ✓ | ✓ | ✓ | text | grid | all | Audio and subtitles | all | Speaker or HDMI output only when reported by the platform; never inferred from the audio track. |
| `Delivered audio` | – | ✓ | ✓ | ✓ | text | notes | web · apple · android | Audio and subtitles | D R T C L | Repeats on: overview · strip. The audio delivered for the selected track, best evidence first: the sent audio of the session's sent_stream; else the start response's delivered_audio while it is bound to the same session and track (Copy or Encode, codec and channels, with the server's reason as a note under the same label); else, on the web only, the codec and channels the loaded HLS rendition declares. Otherwise no row: the source track never stands in. |
| `Dynamic range` | – | ✓ | ✓ | ✓ | text | notes | all | Picture | all | Repeats on: overview · strip. Mini shows source-to-delivered format ("DV P7 → HDR10"); the web ledger separates server delivery, browser HDR capability and unverified display output. |
| `Enhancement` | – | ✓ | ✓ | ✓ | list | notes | all | Picture | D R T C | Server-computed Dolby Vision enhancement: FEL / RPU / DYN pills for what is active, one neutral line per enhancement explaining it or why it is unused. Absent for non-DV sources. |
| `Dolby Vision metadata` | – | – | ✓ | ✓ | list | notes | web · apple · android | Picture | D R T C | Sub-rows: In the file · Applied by Cinema · Left for the display. Server-computed, one sub-row each in this order: the display-metadata levels the title carries (Unavailable until recorded, never an empty list), the levels the served picture consumed, the levels the delivered RPU leaves for the display. Clients render each sub-row's text. Absent for non-DV sources; a processed delivery's rows ride its effective_processing report and clear with it. |
| `Display target` | – | – | ✓ | ✓ | list | notes | web · apple · android | Picture | T C | Sub-rows: Reported peak · Mapped for · Title peak. Server-computed for a processed HDR10 or SDR delivery only, riding its effective_processing report: the peak the client reported and from where, what the stream was mapped for (targeted, already fits, or not targeted with the server's reason in words), and the scanned title peak. What the client reported, not a measurement of the panel. |
| `HDR10+ metadata` | – | – | ✓ | ✓ | list | notes | web · apple · android | Picture | D R T C | Sub-rows: Delivered · For the display. Server-computed for a title the scan found HDR10+ (SMPTE ST 2094-40), or a Dolby Vision title whose re-encode carries HDR10+ plurx generated from its pictures, one sub-row each in this order: whether the delivered stream carries the dynamic metadata (copied from the file, carried into a re-encode, generated per Dolby Vision shot, or not carried with the reason in words), and what the display does with it (the client's display.hdr10plus capability: it reports HDR10+, it does not, or the player cannot ask; never claimed when nothing was delivered). Absent for every other title, and for a re-encode owned by another node. Clients render each sub-row's text. |
| `F+ curves` | – | ✓ | ✓ | ✓ | text | notes | web · apple | Picture | R T C | Mapping curves carried by the served conversion: fitted gain is held-out squared code error against identity. Identity explains why these bytes carry no fitted mapping; a display may ignore mapping. |
| `Stream audio track` | – | ✓ | ✓ | ✓ | list | notes | all | Audio and subtitles | all | Repeats on: overview. Selected stream audio track metadata; not a claim about speaker or HDMI output. |
| `Frames` | – | ✓ | ✓ | ✓ | fraction | grid | web · android | Playback health | D R T C L | dropped / total. AVPlayer reports only the dropped count, in its access log, so Apple draws no row. |
| `Frame rate` | – | – | – | ✓ | text | grid | web | Picture | D R T C L |  |
| `Player state` | ✓ | ✓ | ✓ | ✓ | text | grid | all | Overview | all | One vocabulary: Playing · Paused · Buffering · Ended · Failed. |
| `Waiting reason` | – | – | – | ✓ | text | notes | apple | Diagnostics / Player | all |  |
| `Caption placement` | – | – | ✓ | ✓ | text | notes | apple | Diagnostics / Player | D R T C | Where generated captions are placed: Detector (the luma bar detector alone), Level 5 confirmed (a Dolby Vision Level 5 active-area timeline the picture has confirmed moves them ahead of the detector) or Level 5 distrusted (the picture contradicted the timeline, dropped for the title), with the reason and the server's count of malformed Level 5 pictures as a note. No row while no generated captions show. docs/clients/DV-LEVEL5-CAPTION-HINT.md §6.5. |
| `Decoder` | – | – | – | ✓ | text | grid | web · android | Diagnostics / Player | all | Android reports decoder identity, with Hardware or Software from MediaCodecInfo for that decoder (Android 10 and later; neither word when the platform cannot say); web reports nullable MediaCapabilities predictions with provenance. Browser predictions do not identify active hardware or software decoding. |
| `Tunnelling` | – | – | – | ✓ | yesno | grid | android | Diagnostics / Player | all | Whether the sound track the player has open now is tunnelled, as the platform's AudioTrack was configured; not the request or a prediction. No row while no sound track is open. Only the Android library player observes it. |
| `Display output` | – | – | – | ✓ | text | grid | android | Diagnostics / Player | all | The display's current mode as Android reports it (Display.mode): resolution and refresh rate, read again when the display changes. |
| `Display HDR support` | – | – | – | ✓ | list | grid | android | Diagnostics / Player | all | The HDR types the display reports now. No row when it reports none or cannot be asked, which this client cannot tell apart. |
| `Buffering interruptions` | – | ✓ | ✓ | ✓ | text | grid | all | Playback health | D R T C L | Repeats on: overview. Player-side count of buffering interruptions this session, intentional pauses excluded; the total is the reading. The web adds, as a note, how many were supply, decode or presentation waits ("1 supply · 1 decode"); Apple and Android draw the total only. For Live TV only Apple counts them; the web and Android Live TV players list them under Data availability. |
| `Playback finding` | – | ✓ | ✓ | ✓ | text | grid | web · apple · android | Playback health | D R T C | Repeats on: overview. One sentence when frames keep dropping, or on Apple when the picture keeps falling behind, drawn above the first group with its own warning glyph, and a suggestion when a lower quality can be chosen. No sentence means only that nothing was found. Rule and wording: PLAYBACK-INFO-FINDING-AMENDMENT.md. |
| `Subtitles` | – | ✓ | ✓ | ✓ | text | grid | all | Audio and subtitles | all | Repeats on: overview. Track name; the delivery clause (native · burned · overlay) is a note under the same label. |

**BUFFERING / DELIVERY**

| Row | mini | standard | details | debug | Format | Placement | Available on | Home | Session kinds | Note |
|---|---|---|---|---|---|---|---|---|---|---|
| `Ready on server` | – | ✓ | ✓ | ✓ | seconds | grid | all | Playback health | R T C L | Contiguous complete media beginning at the latest accepted absolute playhead or seek anchor. Missing is 0.0 s; unobservable or evicted coverage is no reading, so no row. |
| `Ready state` | – | – | – | ✓ | text | grid | all | Playback health | R T C L | Folds into `Ready on server`. The server's Ready · Missing · Unavailable, read with Ready on server so unknown is never drawn as zero. |
| `Ready anchor` | – | – | – | ✓ | millis | grid | all | Diagnostics / Ready window | R T C L |  |
| `Ready end` | – | – | – | ✓ | millis | grid | all | Diagnostics / Ready window | R T C L |  |
| `Later ready` | – | – | – | ✓ | text | notes | all | Diagnostics / Ready window | R T C L | A later contiguous ready island is diagnostic context, never runway at the current playhead. |
| `HTTP wait` | – | ✓ | ✓ | ✓ | text | grid | all | Diagnostics / Requests and delivery | R T C L | Active server-side media responses waiting for publication. This does not describe client buffering. |
| `Buffered on device` | ✓ | ✓ | ✓ | ✓ | seconds | grid | all | Playback health | D R T C L | Repeats on: overview · strip. Contiguous native/browser loaded media ahead of the attached current playhead. Prepared successors never contribute. |
| `Presentation` | – | ✓ | ✓ | ✓ | text | grid | all | Diagnostics / Player | all | Folds into `Player state`. The player's observed presentation state; it does not infer a server or network cause. |
| `Last advance` | – | ✓ | ✓ | ✓ | millis | grid | all | Diagnostics / Player | all | Age of the last observed film-clock or frame advance. No row until an advance has been observed. |
| `Server response rate` | – | ✓ | ✓ | ✓ | bitrate | grid | all | Diagnostics / Requests and delivery | R T C L | Server-reported completed-response rate; "· idle" appended when delivery has gone quiet. Completion is not proof of receipt or decode. |
| `Server responses completed` | – | ✓ | ✓ | ✓ | bytes | grid | all | Diagnostics / Requests and delivery | R T C L | Server-reported completed response bytes for this session. Never labelled Transferred. |
| `Delivery idle` | – | – | – | ✓ | millis | grid | all | Diagnostics / Requests and delivery | R T C L |  |
| `Status sample age` | – | – | – | ✓ | millis | grid | all | Diagnostics / Requests and delivery | R T C L | Age since this client received the currently displayed server sample. |

**NETWORK**

| Row | mini | standard | details | debug | Format | Placement | Available on | Home | Session kinds | Note |
|---|---|---|---|---|---|---|---|---|---|---|
| `Observed download rate` | – | ✓ | ✓ | ✓ | bitrate | grid | all | Playback health | D R T C L | Repeats on: strip. The player's own throughput estimate. |
| `Stream rate` | – | ✓ | ✓ | ✓ | bitrate | grid | all | Playback health | D R T C L | The declared rate of the rendition being played. |
| `Transferred` | – | – | – | ✓ | bytes | grid | apple | Diagnostics / Player | D R T C L | Client access-log bytes — a different number from Delivered, so a different label. |
| `Requests` | – | – | – | ✓ | count | grid | apple | Diagnostics / Player | D R T C L |  |
| `Started in` | – | – | – | ✓ | seconds | grid | all | Playback health | D R T C L | Time to first frame. |

**SERVER**

| Row | mini | standard | details | debug | Format | Placement | Available on | Home | Session kinds | Note |
|---|---|---|---|---|---|---|---|---|---|---|
| `Server state` | – | ✓ | ✓ | ✓ | text | grid | all | Playback health | R T C L | One vocabulary: No server-side session · Active · Holding buffer · Served from cache (+ the VOD states on the web). Debug shows it too. |
| `Encoder` | – | ✓ | ✓ | ✓ | text | grid | all | Playback health | T C L |  |
| `Encode speed` | – | ✓ | ✓ | ✓ | speed | grid | all | Playback health | T C L | "(avg)" appended when only the cumulative figure exists. Never abbreviated to Encode. |
| `Production actual` | – | ✓ | ✓ | ✓ | seconds | grid | all | Diagnostics / Production | T L | Actor-owned media produced beyond accepted client demand. This is producer control, not a client or server-ready buffer. |
| `Production target` | – | ✓ | ✓ | ✓ | seconds | grid | all | Diagnostics / Production | T L | Actor-owned pacing target. Advisory policy is never relabelled as measured buffer. |
| `Producer` | – | ✓ | ✓ | ✓ | text | grid | all | Diagnostics / Production | T L |  |
| `Fetch reserve` | – | – | – | ✓ | seconds | grid | all | Diagnostics / Ready window | R T C L | Compatibility frontier measured beyond the last fetched segment, not beyond the playhead. |
| `Fetch reserve bytes` | – | – | – | ✓ | bytes | grid | all | Diagnostics / Ready window | R T C L |  |
| `Produced` | – | – | – | ✓ | clock | grid | all | Diagnostics / Production | T L |  |
| `Pacing` | – | – | – | ✓ | speed | grid | all | Diagnostics / Production | T L |  |
| `Held` | – | – | – | ✓ | yesno | grid | all | Playback health | R T C L | Folds into `Server state`. |
| `Hold reason` | – | – | – | ✓ | text | grid | all | Playback health | R T C L | Folds into `Server state`. |
| `Suspend count` | – | – | – | ✓ | count | grid | all | Diagnostics / Production | T L |  |
| `Demand window` | – | – | – | ✓ | text | grid | web | Diagnostics / Requests and delivery | R T C L |  |
| `Request idle` | – | – | – | ✓ | seconds | grid | all | Diagnostics / Requests and delivery | R T C L |  |
| `Last request` | – | – | – | ✓ | text | notes | all | Diagnostics / Requests and delivery | R T C L |  |
| `Playlist` | – | – | – | ✓ | text | grid | all | Diagnostics / Requests and delivery | R T C L |  |
| `Published end` | – | – | – | ✓ | millis | grid | all | Diagnostics / Ready window | R T C L |  |
| `Fetched end` | – | – | – | ✓ | millis | grid | all | Diagnostics / Ready window | R T C L |  |
| `Control` | – | ✓ | ✓ | ✓ | text | grid | all | Diagnostics / Session | D R T C L | Playback-control session owner and state; timing and failure are notes under the same label in Debug. |

**SURFACE**

| Row | mini | standard | details | debug | Format | Placement | Available on | Home | Session kinds | Note |
|---|---|---|---|---|---|---|---|---|---|---|
| `Surface` | – | ✓ | ✓ | ✓ | text | grid | all | Diagnostics / Surface | all | What is drawn over the picture right now — none · indicator · banner · blocking. |
| `Fault` | – | ✓ | ✓ | ✓ | text | grid | all | Diagnostics / Surface | all | The fault class the surface is projecting: preparing · buffering · recovering · hold · degraded · refused · exhausted · stopped. |
| `Source` | – | – | – | ✓ | text | grid | all | Diagnostics / Surface | all | The raw event the fault came from, as named in tests/playback/playback-surface-contract.json. |
| `Attached/intent` | – | – | – | ✓ | text | grid | all | Diagnostics / Surface | all | The media generation the fault is about and the viewer request it belongs to, if any. |
| `History` | – | – | – | ✓ | text | notes | all | Diagnostics / Surface | all | Last 16 faults: class · source · raised → cleared (by) · player at raise (rate, position, presenting, stopped_by_owner). |

**PREPARED SWITCH**

| Row | mini | standard | details | debug | Format | Placement | Available on | Home | Session kinds | Note |
|---|---|---|---|---|---|---|---|---|---|---|
| `Frames at the switch` | – | – | – | ✓ | text | grid | all | Diagnostics / Prepared switch | D R T C L | Dropped frames counted over the two seconds either side of a prepared commit, with how much of that window the samples cover. An observation, never a verdict: the bar it is measured against lives in docs/playback-control/QUALITY-SWITCH-CONTINUITY-RESULTS.md. |
| `Audio at the switch` | – | – | – | ✓ | text | grid | all | Diagnostics / Prepared switch | D R T C L | Audio discontinuity over the same window — Apple access-log stalls, Android audio-sink underruns, and on the web the reason the analyser probe is deliberately not on the audible path. |
| `Tap to new quality` | – | – | – | ✓ | millis | grid | all | Diagnostics / Prepared switch | D R T C L | Wall time from the viewer's tap to the successor's first frame. Reported, never judged. |

<!-- contract:info:end -->

---

## 8. Non-goals

- **Not a redesign of the chrome.** Same buttons, same icons, same themes.
  Only *where the bar sits*, *what a press does*, and *when the chrome
  hides* change.
- **Not what the preview looks like.** The contract moves the pending
  position; the picture and time over the bar are drawn from that position
  by a separate loader ([SCRUB-PREVIEWS.md](../server/SCRUB-PREVIEWS.md)).
  No outcome waits for a picture, and a missing one changes nothing here.
- **Not the offline reader, the lightbox, or the connect dialog.** They
  have their own key maps; the audit lists their gaps (§3.3 items 9–10)
  and the plan's M5 picks them up after the players agree.
- **Not seeking in a Setup check clip.** Android's Settings → Help → Setup
  check routes its clips by these tables, but a clip has no timeline and only
  a whole one can be answered, so `skip` is taken and does nothing.
- **Not a spatial-navigation engine for the web.** TV browsers get the
  `ten-foot` table applied to the *focused* timeline and the existing
  Tab order; arrows moving focus between buttons on a TV browser is a
  separate effort with its own plan.
- **Not a change to what seeking does on the server.** Session reopen on
  transcode/remux, VOD immutable-timeline seeks, coalescing — all
  unchanged. The contract only changes *when* a seek is issued.

---

## 9. Defaults ruled with the contract

Paul ruled the fixture defaults on 2026-09-02: the options set uses Android's
`settings` shape; tvOS episode cards keep play-on-select; `select` on an idle
timeline toggles play; and the Debug info list is the union in
`playback-info-fields.json`. These are contract rows, not client exceptions.
