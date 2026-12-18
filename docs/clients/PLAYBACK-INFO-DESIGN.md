# Cinema playback info — the one design both reviews agree on

**Status:** accepted by the owner on 2026-12-12 and being built
([PLAYBACK-INFO-IMPLEMENTATION.md](PLAYBACK-INFO-IMPLEMENTATION.md)) · agreed
and signed off by both Fable and Astra, revision 4, which holds the design to
the UI design reference (§3.1) · **Merges:** Fable's proposal (`78179bc`) and the Codex review
(`ba92eb2`) · **Agreed in:** effort rooms `R-837FFB16` (13 of 13 decision
points) and `R-89D7CE84` (revision 4) · **Held to:** `docs/clients/UI-DESIGN-REFERENCE.md`
and the Marquee design contract, both of 2026-12-06 · **Written:** 2026-12-12
· **Scope:** the design; the build order and file ownership are in the
implementation plan

Two independent reviews of the playback info screens were written on
2026-12-12, one by Fable (Claude) and one by Astra (Codex). This document is
the single design the two agents settled on. Read §1 for the design in one
page, §2 for what each page holds, §3 for how it looks and moves on each of
the six surfaces, §3.1 for how it meets the UI design reference, and §6 for
the repairs it depends on. The renderings are in
[renderings/](playback-info-design/renderings/); the generator is [build.py](playback-info-design/build.py). Sample
values in the renderings are invented.

If a build step seems to need a reading that §6 says the server or a player
does not produce, stop and flag it. Do not invent the value.

## 1. The design in one page

Playback info answers three questions in order: what is happening, what
changed between the file and the screen, and is playback healthy. Diagnostics
is a fourth, separate thing for troubleshooting.

```
 Info button
     │
     ▼
 ┌─ Overview ───────────────────────────────┐      ┌─ Stats strip (pinned) ─────────┐
 │ state · title                            │      │ Transcode  1920×1080 · DV      │
 │ METHOD      (Direct Play, Direct Stream, │ pin  │ Buffer 28.4 s  E-AC-3 5.1  86  │
 │ one sentence      Transcode, Offline)    │─────▶│ no focus on TVs                │
 │                                          │      └────────────────────────────────┘
 │ Player picture   1920×1080 · Dolby Vision│──▶ Picture
 │                  4K DV 7 → 1080p DV 8.1  │
 │ Audio            English · E-AC-3 5.1    │──▶ Audio and subtitles
 │ Subtitles        English · PGS           │──▶ Audio and subtitles, Subtitles group
 │ Playback health  28.4 s buffered · 0 int.│──▶ Playback health
 │ Live edge and reception   (Live TV only) │──▶ Live TV
 │ Diagnostics                              │──▶ Diagnostics
 └──────────────────────────────────────────┘
```

Six rules carry the design:

1. **Overview is a list of topics, not a ledger.** Each row names a topic,
   gives its one-line reading and, when the server changed something, a second
   line saying what changed. One press opens the topic. This is the Codex
   first screen with Fable's "what changed" line added, because a player size
   on its own hides that a 4K file became 1080p.
2. **Topic pages compare Source with Sent, side by side.** Changed values are
   marked with an arrow and colour, unchanged values are dimmed. The player's
   own observation sits below in a group called Player. This is Fable's
   comparison, relabelled so it never claims more than was measured.
3. **Three words, three meanings.** *Planned* is what the server intends to
   produce. *Sent* is what the server reports producing for this session.
   *Player* is what the attached player reports presenting. Nothing is
   labelled as what a display or speaker shows, because no client measures
   that.
4. **A row is drawn only when it applies and has a reading.** A row that
   cannot apply to this kind of session is absent. A row that should have a
   reading and does not is explained once, under Data availability in
   Diagnostics. The one exception is Player picture on Overview, which stays
   during startup and reads "Not reported".
5. **One field, one home.** Every field in the contract has exactly one page.
   Overview and the strip may repeat a named short list. Diagnostics does not
   repeat reading pages; the copied report contains everything.
6. **Opening the panel never changes playback.** Web and iPad dock the panel
   beside the picture when there is room, which refits the player's viewport;
   phones use a sheet; televisions use a panel on the trailing edge. In every
   case the picture keeps its aspect ratio, the player stays attached, and
   the quality level, playback position and telemetry are untouched. Nothing
   is re-requested or paused.

## 2. What each page holds

Session kinds: D direct play · R direct stream (the contract's `remux`: the
server repackages without re-encoding) · T transcode · C cached transcode ·
L Live TV · O downloaded.

### 2.1 Overview

| Row | Line 1 | Line 2, when it applies | Kinds |
|---|---|---|---|
| Header | State (glyph and word: Playing, Paused, Starting, Buffering, Failed) and title | | All |
| Method | `method`, drawn as the playback-method badge: Direct Play, Direct Stream, Transcode or Offline, each with its fixed glyph and colour role (§3.1) | `reason`, one sentence | All |
| Player picture | Player size and range | "4K Dolby Vision 7 → 1080p Dolby Vision 8.1", or "Original quality" when verified unchanged | All |
| Audio | Language, codec, channels sent | "TrueHD 7.1 · Atmos → E-AC-3 5.1 · Atmos" | All |
| Subtitles | Track, or Off | | All |
| Playback health | Device buffer and interruptions; a warning glyph and amber when buffering | | All but O |
| Live edge and reception | Distance behind the live edge, reception quality when the tuner reports it | | L |
| Diagnostics | | | All |
| Stats strip | On or Off. Televisions only; other surfaces use the pin button | | All |

### 2.2 Picture

| Group | Rows | Kinds |
|---|---|---|
| Comparison, Source and Sent (or Planned) | Resolution, range, codec, bitrate, frame rate, container. One "File, sent unchanged" column for D and O | All |
| Provenance line | "Sent: reported by the server for this session", or "Planned: the server's plan; no sample yet" | R T C L |
| Player | Display size, rendered as, measured rate (web) | All |
| Dolby Vision or HDR10+ | In the file, applied by server, left for display, mapped for | Titles that carry it |
| Shape | Pixel and display aspect, drawn only when pixels are not square | Mostly L |
| Shape warning | One line when the sent shape differs from the source | When they differ |

"Mapped for" replaces "Display target". It is the server's tone-mapping
setting, not a measurement of the panel.

### 2.3 Audio and subtitles

| Group | Rows |
|---|---|
| Comparison, Source and Sent | Codec, channels, bitrate, language. "Original track" in place of Sent when the track is copied |
| Player | Selected track (the stream track the player chose, such as "English · Main mix"), then output route as the device reports it. On web, output channel count only, because the browser reports no route |
| Subtitles | Track, and who draws it (the server burns it in, or the device draws it) |

Selected track, delivered audio and output route are three rows even when
they read the same, because they come from three sources and can disagree.

### 2.4 Playback health

| Group | Rows | Kinds |
|---|---|---|
| Player | Device buffer, buffering interruptions, dropped frames where the player reports them, started in | All but O |
| Network | Download rate (player estimate), stream bitrate | All but O |
| Server | State in the suite's job words (Queued, Running, Paused with the hold reason, Completed, Stalled, Failed with the reason), ready on server, encoder, encode speed | T C L, and R when the direct stream has a session |

Device buffer, ready on server and the producer's target are three separate
numbers with three origins. They are not drawn on one bar, and the target
lives in Diagnostics. Download rate and stream bitrate are two numbers; no
"6× what the stream needs" ratio is shown, because the two are sampled
differently and the ratio would read as a promise.

### 2.5 Live TV

Live edge (distance to the newest media, with the note that broadcast delay
is unknown) and Reception (strength, quality, symbol quality). Reception is
absent when the tuner reports none, and Data availability says so.

### 2.6 Diagnostics

Groups of at most nine rows, so a television page can show whole groups:
Session · Player · Production · Ready window · Requests and delivery ·
Surface (only after a surface event) · Prepared switch (only after a switch)
· Data availability. On web and touch surfaces a Copy report or Share report
button exports every reading, including the ones whose home is another page;
televisions have no such button. A group that still outgrows a television
page is split at a row boundary, and each part keeps the group's accessible
name ("Session, part 1 of 2").

With no group to show, Diagnostics is absent on Android, topic row and page
both, for the same reason as any empty page. The web and Apple always offer
it; on the web it is never empty in practice, because Data availability
always lists the audio route the browser does not report.

**Data availability** lists each reading that should exist for this session
and does not, with the reason: "Source read — no measurement exists",
"Dropped frames — not exposed by this player", "Reception — this tuner
reports no signal data".

### 2.7 Six states of a reading

| State | Meaning | Drawn as |
|---|---|---|
| Inapplicable | Cannot exist for this session kind | No row |
| Pending | Expected, not arrived yet | No row; Player picture reads "Not reported" |
| Unsupported | This client or server cannot measure it | No row; listed under Data availability |
| Measured | Has a value, including a real zero or Off | The row |
| Stale | A sample exists but is older than its refresh interval | The row with its age ("96.0 s · 12 s ago") |
| Failed | The request failed | With an earlier sample: the row as stale, and the failure under Data availability. With no sample: no row, and the failure under Data availability |

Two more cases are fixed rules, not states. A **completed** producer keeps
its final sample, labelled "final" ("Encode speed 3.20× · final"), until the
session ends. A **late** response that belongs to a previous session or
attachment is discarded and never drawn.

A real zero is a measurement and is drawn. "Off" is a measurement. Neither is
ever used to stand in for unknown.

The full field map is in the contract fixture,
`tests/playback/playback-info-fields.json`: all 87 contract fields carry one
`home` each, and `tests/playback/player-input-contract.test.js` fails when a
field has none, has a group its page lacks, or names an unknown session kind.

## 3. Layout and navigation on each surface

| Surface | Container | Moving between pages | Closing |
|---|---|---|---|
| Web | Panel docked on the right, 456 px, when at least 900 px of player remains; otherwise the phone sheet | Tab row: Overview, Picture, Audio, Health, Live, Diagnostics. Overview rows also open their topic. A tab appears only once its page has a reading | `i`, Escape, close button. Focus returns to Info |
| iPad | Docked inspector, 440 pt, in regular width when at least 480 pt of picture remains beside it (920 pt of width); otherwise the phone's bottom sheet, which is what portrait gets on every iPad narrower than 920 pt | Same tab row | Close button, Escape on a keyboard |
| iPhone and Android phone, portrait | Bottom sheet with a grabber below the picture | Overview row opens a topic; the on-screen chevron returns to Overview | Swipe down, close button. System Back closes the sheet from any depth |
| Phones, short landscape | Side sheet, 364 pt | Same as portrait | Same as portrait |
| Apple TV and Google TV | Trailing panel, 40% of the width, full height. Content stays inside the safe area: 60 pt top and bottom and 80 pt at the side on tvOS, 27 dp and 48 dp on Android TV | Select opens a topic. Inside a topic, Left and Right step through the pages, Up and Down move between groups and page long content | Back closes from any depth and returns focus to Info |

**iPad portrait keeps the bottom sheet, on purpose (2026-12-13).** Docked
on an 834 pt screen the picture would be under 400 pt wide; below it, the
sheet keeps it full width. Only a 13-inch iPad (1024 pt) docks in portrait.

**Bottom sheet: compact transport over the picture (2026-12-17).** While the
bottom sheet is open, the player chrome stays inside the picture strip above
it. When the full chrome does not fit the strip, whatever the device (so a
wide film on an iPad in portrait gets it too), it takes a compact form:
close, Info, skip back, play/pause, skip forward and the timeline. The
compact form draws no title, synopsis or option menus (the sheet's Overview
carries the title; the menus return when the sheet closes). The chrome never
resizes the player: at the largest text sizes the compact form may run
under the sheet. It stays while the sheet is
open, as chrome does beside every open panel (input contract §7); a tap on
the picture closes the sheet. Nothing is drawn under the sheet. The side
sheet and docked inspector keep the full chrome beside the panel. The player
frame that places the panel is the space the player is offered, never the
size of what it draws: measuring the content fed the chrome's overflow back
as a larger panel, and the iPhone froze on Info.

**Docking refits the viewport and nothing else.** The player keeps its aspect
ratio, its attachment, its quality level, its position and its telemetry. The
docked viewport size is never reported as the player's picture size.

**Two ways back, with two meanings.** The on-screen chevron returns to
Overview. System Back, Escape and the remote's Back button close the panel
from any depth and return focus to Info.

**Televisions.** The panel covers the trailing 40% and leaves captions
readable on the rest; the earlier lower panel covered 54% to 81% of the
frame, captions included. Focus opens on the first Overview row. Each group
is one focus stop and each row inside it stays individually reachable to
VoiceOver and TalkBack. Pages never scroll: a page shows whole groups and the
header reads "2 of 5 · page 1 of 2". The strip itself takes no focus, so
pinning and unpinning both go through the panel: press Info, which opens
Overview whether or not the strip is showing, and toggle the Stats strip row.

**Television paging, as built (2026-12-13).** No page scrolls. Google TV
pages Overview too ("Playback info · page 1 of 2"); Apple TV pages topics
only. A focused stop that goes passes focus to the nearest one left (on
Apple TV an Overview row passes it to the first row). Back closes from any
depth; Left from the first topic returns to Overview on a topic row (Google
TV: the topic just left; Apple TV: the one first opened). TalkBack on Google
TV gets Next and Previous page and topic actions, since unshown pages are not
composed and could not be reached otherwise.

**Marker skip chip.** Android hides it while any panel is open, so it cannot
cover the panel or take focus from it. The web and Apple still draw it (on
Apple TV disabled behind the modal panel).

**Stats strip.** One pinned line: method, player picture, device buffer,
audio, download rate. Narrow widths drop audio and download rate first. On
pointer and touch surfaces it carries Expand and Close. Its background is
opaque, never glass over moving video.

The design reference hides static chrome during playback so OLED panels do
not burn in. The strip is the one stated exception, because the viewer pins
it on purpose as a monitor. It is off by default. It is not the method badge,
which sits beside the title and hides with the controls. On televisions the
exception is kept narrow: the pin lasts for the current playback and clears
when playback ends or the player detaches, so a saved preference never pins
it silently on the next title; it is drawn dim, no brighter than 90% white;
it sits inside the safe area and clear of captions; and it moves a few
points once a minute, as a cut, not an animation, when Reduce Motion is on.
The shift lessens burn-in and does not remove it. Pinning stays reachable
through Info.

On an Android phone's Live TV browse page the strip draws only in
fullscreen, so Pin closes the sheet, pins the strip for the channel and moves
the picture to fullscreen. That is current behaviour; whether it should stay
on the page is open with the owner. Apple's Live TV panel has no pin.

**Stored setting.** The four stored values in
`docs/clients/PLAYER-INPUT-CONTRACT.md` §7 stay. Compact pins the strip on
pointer and touch surfaces; on televisions it opens Overview and the strip
is pinned per playback from there. Overview opens Overview, Details opens the last topic visited (Overview if
that topic no longer exists), Diagnostics opens Diagnostics. Live TV always
opens on Overview.

**Look.** Flat sections separated by hairline rules, no boxed cards. One
typeface, the interface face each client already uses, with tabular figures
for values. A change is marked with an arrow as well as colour. §3.1 gives
the sizes, spacing and colour roles.

### 3.1 Held to the UI design reference

Revision 3 was drawn before either review read
`docs/clients/UI-DESIGN-REFERENCE.md` (the rules every screen is held to,
2026-12-06) or `docs/clients/MARQUEE-DESIGN-CONTRACT.md` (the one design
built from them). Revision 4 checks the design against both. The structure
agreed in the room did not change: pages, groups, navigation and the field
map are as in revision 3. What changed is below; every rendering was redrawn.

| Reference rule | Revision 3 | Revision 4 |
|---|---|---|
| §4 and Marquee §5: one playback-method badge, Direct Play · Direct Stream · Transcode, with a glyph, and Transcode names its reason | "Direct play", "Remux", "Transcode", "Downloaded" as bare text | The method line is that badge: same four words the clients' badge uses (Offline is the fourth), same glyph, same colour role (`ok`, `info`, `warn`, `ok`). The reason sentence is the badge's reason. Where a layout shows the badge beside the title, activating it opens Playback info |
| §2: status is colour plus icon plus label | A coloured dot for the state; amber text alone for a buffering warning | State, method, warnings and server state each carry a glyph and a word. Nothing is told by colour alone |
| §5: one status vocabulary for jobs | Server state "Active" | Queued · Running · Paused · Completed · Stalled · Failed, with the suite's glyphs |
| §1.1: at most three type levels and two weights per view | Five sizes, three weights, a second typeface for values | Three levels: title (the method, or the page title on televisions), body, secondary. Two weights: regular and semibold. Values are body size with tabular figures |
| Marquee §3: platform text styles and the web scale | Phones drawn at 14 px, web labels at 10 px | Web 24 · 14 · 12 px. iPhone and iPad Title 2 · Body · Footnote, Android titleLarge · bodyLarge · bodySmall, so Dynamic Type and font scale apply. Phones keep paired cells at normal sizes, where a long value wraps inside its cell. A row stacks (label, then Source, then Sent, each still labelled and with its unit) when the width or an accessibility text size would clip it. A sheet has one scrolling body and shows a scroll indicator when rows continue below |
| §3 TV: body 29 pt, nothing under 23 pt on tvOS; about 28 px on Android TV | Body 26 px, secondary text 19 to 22 px | tvOS 38 · 29 · 23 pt; Android TV the same hierarchy at 28 px body. Row labels use the secondary size so a three-column comparison fits the panel side by side. A row whose translated or scaled text would clip stacks instead, keeping the Source and Sent labels. Larger text means fewer rows per page, which the paging rule already handles |
| §3 TV: safe area | Panel padding 58 px top, 54 px bottom on both | tvOS 60 pt top and bottom, 80 pt trailing. Android TV 27 dp and 48 dp. Not inset twice where the system already applies it. Content stops 28 pt short of the trailing safe edge, which is the room a focused row grows into, so focus never leaves the safe area |
| Marquee §5 TV focus: white fill or a 4 pt white ring, scale 1.05 to 1.06, drop shadow; reference §3: two cues, readable from 3 m | Focused row shown by brightness alone | Focused row: white fill, 1.05 scale and a drop shadow. Focused group: 4 pt ring, drop shadow and a 1.02 scale. The group scale is a stated exception: a group is as wide as the content column and up to 480 pt tall, so 1.05 would push its ring out of the safe area or over the page title. The fill is 87% white, under the 90% limit for bright areas beside video. Returning from a topic puts focus back on that topic's row |
| §6 and §8: nothing translucent behind text over video | Strip at 88% opacity | Opaque strip and opaque panel |
| §2: targets 44 pt on Apple, 48 dp on Android, 24 px pointer minimum | 44 px everywhere | Topic rows, header buttons and the Share report button 48 dp on Android, 44 pt on Apple and in the web panel. Strip buttons draw a 32 px glyph on web and keep a 44 pt or 48 dp hit area on touch surfaces |
| §1.5 and Marquee §3: spacing and radii are tokens | Fractional em values | 4-pt scale only: 4 · 8 · 12 · 16 · 24 · 32. 24 between groups, 8 within. Radii 8 for buttons and the focused row |
| §1.6 and §7.12: colour by role, no hex in component code | Hex values in the mock-up | Roles, mapped onto the variables each client already has: `bg`, `border`, `text`, `text-2`, `accent` for selection and the pin, `info` for a changed value, `ok` and `warn` for status. The panel therefore follows every existing web theme and the Marquee palette. Two boards show it in Marquee colours |
| §1.2: a wait over 1 s shows progress | "Starting" | "Starting · 4 s": elapsed time after the first second. After 10 s the reason names what is awaited when the client knows it |

**Checked, and already met.** Captions are never covered: docking and the
side sheet leave the picture clear once the chrome has hidden; over the
bottom sheet the compact transport stays while the sheet is open and can sit
over captions low in the picture strip, as visible chrome does in playback,
and the television panel moves captions into the visible 60%. One scroll
container per surface, the panel itself; television pages do not scroll.
Back closes from any depth and restores focus to Info. Live TV keeps playing
behind the panel. Page names and order are the same on every client. No
hover-only control. Every state has a design (§4). The web dock rule is a
container measurement of the player (at least 900 px left after the panel),
not a viewport breakpoint.

**Contrast, computed with the WCAG 2.2 formula** for every text pair in the
renderings, default palette then Marquee: primary text 15.9 and 16.7 ·
secondary 7.5 and 9.1 · changed value 9.5 and 7.8 · ok 11.0 and 8.7 · warn
11.5 and 10.3 · selection accent 7.9 and 9.8 · secondary text inside a
focused group 7.1 and 8.5 · on the focused row's white fill, which is the
same in both palettes: title 14.4, second line 7.5, changed line 7.4. All
pass 4.5:1 and every television pair meets the 7:1 aim.
Each client's build still needs its own test over its own variables, as the
Marquee contract requires.

**What a screen reader hears.** Each row is one phrase. The method:
"Transcode. This Apple TV can't play Dolby Vision profile 7 or TrueHD." A
topic row: "Player picture, 1920 by 1080, Dolby Vision, changed from 4K Dolby
Vision 7, button." A comparison row: "Resolution, source 3840 by 2160, sent
1920 by 1080, changed."

**Motion.** The panel and sheet arrive in 200 to 300 ms; docking refits the
picture over the same time. With Reduce Motion on, both fade.

**Three things the reference raised that this design answers by rule, not by
picture.** The pinned strip against the burn-in rule (above, under Stats
strip). The Marquee television player's Media info tab, which describes the
file: Playback info keeps the file's values only as the Source column of a
comparison, so the two do not become the same list twice. And in Marquee the
`warn` and `accent` colours are close (amber and gold), visible on the
[Marquee web board](playback-info-design/renderings/WebOverviewMarquee.png); the glyph and word
carry the meaning, and the closeness is a note for the Marquee trial, not a
change here.

### Renderings

| Surface | Screens |
|---|---|
| Web | [Overview](playback-info-design/renderings/WebOverview.png) · [Picture](playback-info-design/renderings/WebPicture.png) · [Playback health](playback-info-design/renderings/WebHealth.png) · [Live TV](playback-info-design/renderings/WebLive.png) · [Diagnostics](playback-info-design/renderings/WebDiagnostics.png) · [Starting](playback-info-design/renderings/WebStarting.png) · [Strip](playback-info-design/renderings/WebStrip.png) · [Overview in the Marquee palette](playback-info-design/renderings/WebOverviewMarquee.png) |
| iPhone | [Overview](playback-info-design/renderings/IPhoneOverview.png) · [Direct play](playback-info-design/renderings/IPhoneOverviewDirect.png) · [Buffering](playback-info-design/renderings/IPhoneOverviewBuffering.png) · [Audio and subtitles](playback-info-design/renderings/IPhoneAudio.png) · [Landscape, Playback health](playback-info-design/renderings/IPhoneLandscapeHealth.png) |
| Android phone | [Overview](playback-info-design/renderings/AndroidOverview.png) · [Picture](playback-info-design/renderings/AndroidPicture.png) · [Downloaded](playback-info-design/renderings/AndroidOverviewDownloaded.png) · [Diagnostics](playback-info-design/renderings/AndroidDiagnostics.png) |
| iPad | [Overview](playback-info-design/renderings/IPadOverview.png) · [Picture](playback-info-design/renderings/IPadPicture.png) |
| Apple TV | [Overview, with a caption](playback-info-design/renderings/AppleTVOverview.png) · [Picture](playback-info-design/renderings/AppleTVPicture.png) · [Playback health](playback-info-design/renderings/AppleTVHealth.png) · [Diagnostics](playback-info-design/renderings/AppleTVDiagnostics.png) · [Strip](playback-info-design/renderings/AppleTVStrip.png) · [Overview in the Marquee palette](playback-info-design/renderings/AppleTVOverviewMarquee.png) |
| Google TV | [Overview, direct play](playback-info-design/renderings/GoogleTVOverview.png) · [Audio and subtitles](playback-info-design/renderings/GoogleTVAudio.png) · [Live TV without tuner data](playback-info-design/renderings/GoogleTVLive.png) · [Diagnostics](playback-info-design/renderings/GoogleTVDiagnostics.png) |

![Web Overview](playback-info-design/renderings/WebOverview.png)

![Apple TV Overview](playback-info-design/renderings/AppleTVOverview.png)

![iPhone Overview](playback-info-design/renderings/IPhoneOverview.png)

## 4. States that must look right

| State | What the panel shows | Rendering |
|---|---|---|
| Starting | Amber state with a clock glyph and elapsed time, method, "Waiting for the first video frame" once, Player picture "Not reported". Other topics and their tabs appear as their first readings arrive; nothing links to an empty page | [WebStarting](playback-info-design/renderings/WebStarting.png) |
| Buffering | Amber state with a warning glyph; Playback health carries the same glyph and reads the real buffer and interruption count | [IPhoneOverviewBuffering](playback-info-design/renderings/IPhoneOverviewBuffering.png) |
| Direct Play | Green check and "Direct Play"; "Original quality" under Player picture; no Server group in Playback health | [GoogleTVOverview](playback-info-design/renderings/GoogleTVOverview.png) |
| Downloaded | Method reads "Offline"; no Playback health topic, no server or network rows | [AndroidOverviewDownloaded](playback-info-design/renderings/AndroidOverviewDownloaded.png) |
| Live TV, tuner reports nothing | Live edge only; no empty Reception rows | [GoogleTVLive](playback-info-design/renderings/GoogleTVLive.png) |

When a reading changes while its row has focus, the value updates in place
and focus stays. When a focused row disappears, focus moves to the nearest
remaining row. A late response from the previous session is discarded, so
values from one title never appear under the next.

## 5. Contract changes (`tests/playback/playback-info-fields.json`)

| Change | Why |
|---|---|
| Keep `modes` and the four stored values | Saved settings keep working |
| Add `home` to every field, with `group` on Diagnostics | One place per field, checkable |
| Add `summary` where a field may repeat on Overview or the strip | Repetition becomes a listed exception, not a habit |
| Add `applies_to` (D R T C L O) to every field | Clients stop drawing Live TV rows on library playback and the reverse |
| Remove the per-field flag that kept a row on screen without a value (done 2026-12-13) | It forced empty rows. Player picture's startup rule replaces it |
| Replace the single top-level rule for drawing an absent reading with the six states in §2.7 (done 2026-12-13) | "Unavailable" was one word for four different situations |
| Keep `source_read`, home Data availability | The ID stays reserved; no empty metric is drawn |
| Fold `presentation` into `player_state`, `ready_state` into `server_ready`, `held` and `hold_reason` into `status` | Each pair is one reading shown twice today |
| `method` is drawn with the badge's words; `status` is drawn with the suite's job words (§3.1). Stored values do not change. A client that names local playback differently today maps it to Offline where it builds the row. A cached transcode stays Transcode; it is never shown as Offline | One vocabulary across the badge, the panel and the operator screens |
| Add four Live TV fields: `live_edge`, `reception_strength`, `reception_quality`, `reception_symbol_quality` (listed apart as `planned_fields` until the Live TV page draws them) | They are client-only rows outside the contract today |

Two tests hold the contract: every field has one `home` and a valid
`applies_to`; and each client's row builder, run over a fixture session of
each kind, draws no row outside its `applies_to` and no row without a value.

## 6. Repairs the design depends on

Verified at `c43d4bd`. Both reviews checked each other's findings; the three
corrections to Fable's first audit are in §8.

**Clients first — independent of the server**

1. Android: stop the constant "Unavailable" player size
   (`PlayerScreen.kt:2809`); the offline player already measures it
   (`OfflinePlayerScreen.kt:373`). Do not reuse one decoded size as both
   stream frame and player size (`PlayerScreen.kt:2517`).
2. Android: remove the constant source aspect and comparison rows
   (`PlayerScreen.kt:2802`, `:2812`, `:2813`). Stream pixel aspect is
   measured (`:2519`) and stays; draw Shape rows from the facts that exist.
3. Apple: remove the constant sent frame and format (`PlayerView.swift:4047`,
   `:4050`) and fill them from the server.
4. Apple and Android: remove the invented "0 decode" clause on interruptions
   (`PlayerView.swift:4156`, `PlayerScreen.kt:2544`). Report the total only.
5. Apple and Android: Dolby Vision and HDR10+ rows are hidden from Details by
   a rule that treats "not in Overview" as "diagnostic only"
   (`PlayerView.swift:3968`). Use real mode membership, as web does.
6. Web: read the names the server sends — `video_profile`, `idle_seconds`,
   `playlist_shape` (`stats.js:422`, `:548-550`); drop the `filename` read
   (`:491`), which no response carries.
7. All three: the server already sends an optional
   `active_encode_milli_realtime` for ordinary transcodes
   (`vod/serve/end.rs:1063`). Playback control reads it
   (`stall-diagnosis.js:792`, `PlayerControllerSupport.swift:285`); the
   playback-info rows do not. Draw it when present, after checking its
   interval and units.
8. Live TV: interruptions read "Not reported" (`LiveTvScreen.kt:2727`,
   `live-tv.js:563`) and Apple shows aspect placeholders
   (`LiveTvView.swift:1170-1195`). Draw a measurement or no row.

**Server, in parallel**

9. One optional stream description shared by every response that can carry
   it, keyed by the session it belongs to, each value marked planned or
   sampled. Clients draw what is present. Producers that never observe a
   value do not send a made-up one. *Landed:* `sent_stream`
   ([API.md §9.7](../API.md)). The rolling (live-recovery) HLS status carries
   it too, once the session has recorded its plan, so a rolling session draws
   a Planned column like any other. A rolling encode omits the video bitrate,
   profile and frame rate and the container, because the session does not
   record them or a retry may change them; those Planned cells stay empty
   and the row shows its Source value alone, never a guess.
10. *Repaired:* the master playlist used to advertise the file's frame size
    as the output's. It now advertises the planned output size, or no
    `RESOLUTION` at all when the source was never probed, on both the rolling
    and the encoded-VOD paths
    (`hls_master_advertises_the_output_frame_size_or_omits_it`).
11. A readable name for each audio rendition (language, codec, channels).

**Not a gate.** Client repairs ship without waiting for the server work; a
row whose server value is missing is simply absent and listed under Data
availability.

## 7. What this design deliberately does not do

- **No claim about the display or speakers.** Clients know what the player
  presents and what route the device reports, nothing beyond.
- **No combined buffer bar and no speed ratio.** See §2.4.
- **No per-surface field lists.** One fixture drives all six surfaces; a
  surface changes container and navigation, never content.
- **No empty rows as placeholders**, and no "Unavailable" text on reading
  pages.
- **No resizing or re-requesting the stream to make room for the panel.**
- **No application code in this document.** The owner selected the design on
  2026-12-12; what is built, in what order and by which task is in
  [PLAYBACK-INFO-IMPLEMENTATION.md](PLAYBACK-INFO-IMPLEMENTATION.md).

Gaps the build left on purpose are listed in
[PLAYBACK-INFO-IMPLEMENTATION.md §7](PLAYBACK-INFO-IMPLEMENTATION.md#7-known-and-accepted).

## 8. Where each part came from, and what was corrected

| Part | From | Changed in the merge |
|---|---|---|
| Overview as verdict, reason and topic rows | Codex | Fable's "what changed" line added under Picture and Audio |
| Source and Sent comparison with changed values marked | Fable | Relabelled Planned, Sent, Player; provenance line; "On screen" removed |
| Tab row on web and iPad | Fable | Topic names from Codex |
| Docked panel on web and iPad | Fable | Only when enough width remains; playback untouched (Codex) |
| Phone bottom sheet, back to Overview | Codex | Side sheet in short landscape (Fable) |
| Television trailing panel with row focus | Codex | Left and Right between pages, group focus and paging (Fable) |
| Pinned one-line strip | Fable | Expand and Close on pointer and touch, pin row on televisions (Codex) |
| Six reading states and Data availability | Codex, as five; stale and failed were split in the merge | `applies_to` session kinds in the fixture (Fable) |
| Flat sections, hairlines, mono values | Fable | Arrow as well as colour for a change (Codex) |
| Separate buffer numbers, no ratio | Codex | Replaces Fable's buffer bar |
| Release checks | Codex | Two contract tests added (Fable) |
| Method words and glyphs, status glyphs, type levels, spacing, television sizes and safe area, opaque strip, colour roles | UI design reference and Marquee contract, 2026-12-06 | Applied in revision 4 (§3.1); the earlier mono values and coloured dot are gone |

Three claims in Fable's first proposal were wrong and are corrected here.
Tuner and live-edge rows are not drawn on library playback; the Live-TV-only
rows that do show empty there are the aspect and comparison rows in repair 2.
Progressive remux does answer `/stream/{id}/status`
(`stats.js:612-619`), so among network sessions only direct play has no
server status; a download has none either. Encode speed is not missing from
the server for ordinary transcodes; it is an optional value the playback-info
rows do not read (repair 7). Codex's prototype stepped the television remote through
every reading and showed dropped-frame totals on Apple, where the player in
use today does not report them; both are corrected here.

## 9. Milestones and their checks

1. **Contract.** Fixture carries `home`, `summary`, `applies_to`; the
   forced-row flag and the single absent-reading rule are gone (2026-12-13).
   *Check:* the fixture tests in `tests/playback/player-input-contract.test.js`
   pass, including the one that fails if either key comes back.
2. **Client repairs 1–8.** *Check:* on each client, for the combinations it
   supports, a transcode, a direct play, a download and a Live TV session
   show no constant, placeholder or invented value on any page.
3. **Server items 9–11.** *Check:* a 4K to 1080p transcode shows Sent
   1920×1080 on all three clients from the server's value; the master
   playlist no longer carries the source size.
4. **New layout on web, then Apple, then Android.** *Check:* the six
   surfaces match §3; Info → topic → Overview → strip → reopen → close works
   with pointer, touch, keyboard and both remotes, reopening with Expand on
   pointer and touch and with Info on televisions, where the strip takes no
   focus; Back closes from any depth and returns focus to Info without
   pausing or seeking. The change passes the design reference's pre-merge
   checklist (§8 of that file), and each client's contrast test covers the
   panel's text pairs in every theme and in the Marquee palette.
5. **Release checks, for each combination a surface supports.** Direct
   play, progressive and HLS remux, audio-only conversion, active and cached transcode, Live TV with full, partial and no
   signal data, and download. Startup, buffering at zero, pause, failure,
   stale and final samples, file → live → file, and a late response from the
   previous session. Combinations a surface does not support are listed as
   such, not tested. Long translated labels, large type, VoiceOver, TalkBack,
   long captions beside the television panel, and a stable quality level
   while docking. *Check:* each on a real device, recorded per surface.
   The television remote paths (open, topic paging with Left, Right, Up and
   Down, Back from any depth, focus kept by the native focus engine) are
   covered in CI on simulators:
   `TVPlaybackNavigationTests/testPlaybackInfoTopicsPagingAndBackKeepNativeFocus`
   on the Apple TV simulator (`make apple-tv-navigation-test`) and
   `PlaybackInfoTvKeysTest` on the Android TV emulator (the `android_device`
   job). Those runs are not the device check: the same paths on a physical
   Apple TV and Google TV are still owed (2026-12-13).

## 10. Limits of this document

The renderings are drawn in a browser with invented values. They show layout,
hierarchy and wording; they do not prove native measurements, focus behaviour
or accessibility on a device. Widths in §3 (456 px, 440 pt, 364 pt, 40%) are
starting points to confirm on hardware. Astra reviewed the first draft in the
room on 2026-12-12 (event 378), accepted the folds, the three Diagnostics
groups, the 40% television panel, the stored-setting mapping and the names,
and asked for changes, which revision 2 carried. Astra signed off on
revision 2 and on every decision Fable had taken alone (event 382), with two
wording clarifications to §9 that make this revision 3. No rendering changed
between revisions 2 and 3.

Revision 4 (2026-12-12) is Fable's pass against the UI design reference,
made after the owner asked whether the design used it. Neither review had.
It redraws all 27 renderings and adds two in the Marquee palette; §3.1 lists
every change. Revision 3 is not kept in the repository. The pass decided four
things alone: "Offline" as the fourth method word, matching the badge the
clients already draw; secondary-size row labels on televisions; the pinned
strip as a stated exception to the burn-in rule; and iPhone comparison cells
that wrap at default text size and stack at accessibility sizes. Astra
reviewed revision 4 in room `R-89D7CE84` (event 417), accepted the hierarchy,
both palettes and all four decisions, narrowed the strip exception on
televisions to the current playback, and found five faults that are fixed
here: television focus did not meet Marquee §5 (scale, ring width, shadow),
the Android Share report button was 44 dp, the strip buttons had no touch hit
area, one focused-row contrast missed the 7:1 aim, and two phone pages had no
scroll indicator. Astra then measured the 29 standalone screens itself and
signed off on revision 4 (event 421).
