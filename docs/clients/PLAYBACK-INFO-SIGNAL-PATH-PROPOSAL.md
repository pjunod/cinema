# Playback info: audit and "signal path" layout proposal

> **Status:** proposal, not built. No application code changes with this document.
> **Written:** 2026-12-12 against `c43d4bd`. **Scope:** web, iPhone, iPad, Apple TV,
> Android phone and Google TV. The Linux player's list is out of scope.
> **Effort:** `E-2A5AF04859`. This is one of two independent proposals for the same
> request; the other is tracked under `E-D2DB493A02`. It was written without
> reading that one, so the two can be compared before a design is chosen.

Playback info grew by addition: a diagnostics ledger first, then Compact, then
Overview, then Details. The result is four nested depths of one list. This
document records what each surface shows today, what is repeated, which rows
never fill and why, and proposes one structure for all six surfaces, with
renderings.

**Renderings:** [`playback-info-signal-path/renderings/`](playback-info-signal-path/renderings/)
holds 24 screens, generated from one description of the layout by
[`build.py`](playback-info-signal-path/build.py). All titles and numbers in them
are invented sample values.

## 1. What is there today

All three clients implement the same contract: 87 fields in eight sections
(`tests/playback/playback-info-fields.json`,
[input contract §7](PLAYER-INPUT-CONTRACT.md#7-playback-info--a-shared-hierarchy-across-clients)),
shown at four depths: Compact, Overview, Details, Diagnostics.

| Surface | Where it lives | How it opens | Container today |
|---|---|---|---|
| Web library | `crates/plurxd/src/web/player/stats.js` | Info button, `i` key | Panel over the video |
| Web Live TV | Same renderers, separate dialog | Info button only | Modal dialog with a backdrop |
| iPhone, iPad | `clients/apple/Sources/PlayerView.swift`, `PlaybackInfoPanel.swift` | Info button | Panel over the video; Live TV uses a system sheet with a card inside it |
| Apple TV | Same code | Info button in the transport | 1100 pt panel of a 1920 pt screen |
| Android phone | `clients/android/.../player/PlayerScreen.kt`, `PlaybackInfoPanel.kt` | Info button | Its own panel, unlike the Tracks and Settings panels; Live TV uses a bottom sheet |
| Google TV | Same code, `uiMode` television | Info button | 900 dp panel of a 960 dp screen |

## 2. What is wrong with it

### 2.1 Structure

- **The four depths are one list cut at four lengths.** Details is a strict
  subset of Diagnostics. Going deeper repeats everything already read and adds
  rows at unpredictable places.
- **The answer to "why is it doing this" is at the bottom.** Method, Position
  and Reason sit in a collapsed "Session & history" group. Every group except
  "Picture & sound" starts collapsed.
- **Overview and Compact are hand-written on each client**, not driven by the
  contract, so the three clients disagree with each other and with the fixture.
- **Contract features are computed and thrown away**: `tone` and `placement` on
  every client, and the fixture's `health_pill`, which nothing draws.
- **Four words for "no value"**: "Not reported", "Unavailable", "Not measured",
  "Not verified", plus a dash.
- **Details-only rows never appear in Details on Apple and Android.** Both
  classify a row as diagnostic-only when Overview is not among its modes
  (`PlayerView.swift:3968`), which is true of every Details-only row: Dolby
  Vision metadata, Display target, HDR10+ metadata, the pixel and display
  aspects and the two comparisons.

### 2.2 Navigation

| Surface | Problem |
|---|---|
| All | Compact is a different kind of thing from the other three depths (not modal, hides on its own timer) but is reached from the same switch. |
| Web | In Compact, Back leaves the player instead of closing the readout. Live TV has no `i` key, opens a modal, puts focus on the close button, always opens on Overview and does not remember the choice. |
| iPhone, iPad | Live TV wraps the panel in a system sheet, so there are two containers and two close controls. |
| Android phone | Live TV stacks three titles and three close controls. The library panel does not share the look of Tracks and Settings. |
| Apple TV, Google TV | The panel covers 57% to 94% of the picture being diagnosed. Focus lands on Close. Reading needs one Down press per row: 60 to 80 stops in Android Diagnostics. The transport cannot be reached while it is open. Android's action text stays at 14 sp. |
| Live TV, everywhere | A different vocabulary for the same facts ("Video converted for this player" against Direct play, Remux, Transcode), different grouping, raw MIME types as audio names. |

### 2.3 The same fact in several places

| Fact | Appears as |
|---|---|
| Picture size | Player display size, Stream frame, Source frame, the Method clause, the header badge |
| Method | Overview card, Method row, and the transport badge on Apple TV |
| Player state | Player state, Presentation (the same variable), the Overview state line |
| Bitrate | Source bitrate, Stream rate, Observed download rate, Server response rate, with no statement of how they relate |
| Sound | Source audio track, Stream audio track, Delivered audio, Device audio output, plus an "Original audio track" fallback |
| Buffer | Buffered on device, Ready on server, Ready state, Production actual and target, Fetch reserve |
| Paused production | Held, Hold reason, Producer, Server state |
| Encoder | Encoder row and the Method clause |

### 2.4 Rows that never fill, and why

Rows marked ✔ were re-checked in source for this document; the rest come from
the audit pass and should be confirmed when the fix is written.

| Row | Where | Cause |
|---|---|---|
| Player display size | Android | Constant "Unavailable" with the note "Not reported by this player" (`PlayerScreen.kt:2809`). The value is computed nearby and never read. ✔ |
| Source pixel aspect, Frame comparison, Aspect comparison | Android library | Constants (`PlayerScreen.kt:2802`, `:2812`, `:2813`). ✔ |
| Stream frame, Stream format | Apple | Constants "Unavailable" and "Not reported" (`PlayerView.swift:4047`, `:4050`), although the client holds the session's target height. ✔ |
| Source read | All three | No server field exists for it (`PlayerView.swift:4093`, `PlayerScreen.kt:2864`). ✔ |
| Buffering interruptions "… supply · 0 decode" | Apple, Android | The decode half is the literal `0` (`PlayerView.swift:4156`, `PlayerScreen.kt:2544`). ✔ |
| Original video profile | Web | Reads `s.profile`; the server sends `video_profile` (`stats.js:422`, `http/stream.rs:609`). ✔ |
| File | Web; Apple downloads | Web reads `s.filename`, which the server does not send (`stats.js:491`). ✔ Apple prints an empty string for a download. |
| Request idle, Playlist | Web | Read `request_idle_seconds`, `request_idle_ms` and `playlist` (`stats.js:548`); the server's names are `idle_seconds` and `playlist_shape`. ✔ for the client side |
| Source and stream aspects, both comparisons | Library playback, all clients | The server reports sample aspect ratio only for a Live TV source. They are Live TV rows shown empty everywhere else. |
| Tuner reception, live edge | Library playback | Live TV rows shown as placeholders. |
| Encode speed, suspend count, idle, last request, production figures | Ordinary transcode and cached playback | These exist only on the rolling status arm. The ordinary arm sends a constant `"vod"` as its encoder; the real one is inside `stream_format`. |
| Stream format | Start and decision responses, rolling status | Only the ordinary status arm carries `stream_format`. |
| Every server row | Direct play, progressive remux | No streaming session exists, so there is no status to read. The rows show "Unavailable" or "No server-side session". |
| Stream audio track | Apple, web, Android Live TV | Shows a rendition id ("a1"), "Rendition a1" or a MIME type. |
| Source rows, Stream frame, Build | Android downloads | Source rows absent, Stream frame "Unavailable" though measured, Build prints "development". |
| Decoder | Android | Shows the codec string, not the decoder. |
| Sent picture size | Ordinary HLS, all clients | The master playlist advertises the source dimensions (`http/hls/playlist_text.rs:560`), so a client that trusts it reports the wrong size. Recorded as B1 in the [missing-fields RCA](PLAYBACK-INFO-MISSING-FIELDS-RCA.md). ✔ |

## 3. Proposal

### 3.1 The idea

A viewer opens this screen with one of five questions. The screen should be
organized by question, not by depth.

| Question | Tab |
|---|---|
| Is it playing the way it should, and if not, why? | Overview |
| What happened to the picture between the file and my screen? | Picture |
| What happened to the sound, and the subtitles? | Sound |
| Is it keeping up? | Delivery |
| I am reporting a bug. | Diagnostics |

The organizing image is the signal path: **Source → Sent → On screen**. Every
picture and sound fact is one of those three things, which removes the
confusion between "Player display size", "Stream frame" and "Source frame".

### 3.2 Two pieces

1. **Stats strip.** One pinned line that stays while the video plays: verdict,
   picture, sound, buffer, network. It replaces Compact. It is a switch inside
   the panel ("Keep a stats strip on screen"), not a fourth depth, and it never
   takes focus or changes what Back does.
2. **Panel with five tabs.** The four reading tabs never repeat each other;
   Overview is the only summary. Diagnostics is the raw record that gets copied
   into a bug report, so it is complete on its own.

### 3.3 What each tab holds

**Overview.** The verdict in the contract's vocabulary (Direct play, Remux,
Transcode, Transcode · cached), one sentence of reason, three health figures
(Buffer, Network with "6× needed", Stalls), then the signal path for Picture
and Sound and the subtitle line. Direct play collapses Source and Sent into
"File, sent unchanged".

**Picture.** A Source against Sent comparison: Resolution, Range, Codec,
Bitrate, Frame rate. Sent values that differ from the source are highlighted;
unchanged ones are dimmed. "On this device": Rendered as, Dropped frames and
Measured rate where the platform can measure them. A Dolby Vision group (In the
file, Applied by server, Left for display, Display target) only for Dolby
Vision titles; HDR10+ the same way.

**Sound.** Source against Sent: Codec, Channels, Bitrate, Language. Then the
output route and the subtitle track with who draws it.

**Delivery.** One bar, "Ahead of the playhead": on the device, ready on the
server, the server's target. Then Download speed, Buffering interruptions and
Started in; then Server state, Encoder and Encode speed. Live TV adds Behind
the live edge and Reception. Hidden entirely for a downloaded title.

**Diagnostics.** Dense groups: Session, Player, Server pipeline, Surface,
Prepared switch. One action at the top: Copy on web, Share on Apple and
Android. The televisions have no action, because focus never leaves the tab
row; a report is sent from a phone or the web player.

### 3.4 Rules for a row

1. **A row is drawn only when it applies to this kind of session** (direct
   play, remux, transcode, cached, live, downloaded) **and this platform can
   measure it.** There is no permanent "Not reported" or "Unavailable".
2. A section with no rows is not drawn. A tab with no sections is not offered.
3. A row that applies but has no sample yet (the first status poll) shows
   "Waiting" in Diagnostics only. The reading tabs wait and then draw.
4. Where a whole area does not exist, one sentence says so: in direct play the
   Delivery tab's server group becomes "The file is sent as stored; no server
   conversion is running."
5. One vocabulary everywhere, Live TV included.

### 3.5 Layout and navigation per surface

| Surface | Container | Moving around | Closing |
|---|---|---|---|
| Web | Side panel docked at the trailing edge; the video resizes beside it and is never covered | Tabs by click or arrow keys; `i` toggles, in Live TV too | `i`, Escape, close button |
| iPad | Same docked side panel, 440 pt | Tap | Close button |
| iPhone, Android phone, portrait | Video docked at the top, panel fills the rest | Tap; a tab scrolls if it must | Close button, Back |
| Phone, landscape | Docked side panel; long tabs scroll | Tap | Close button, Back |
| Apple TV, Google TV | Lower panel, 580 of 1080 px, in place of the transport; picture stays visible above | Focus sits on the tab row; Left and Right change tab at once; nothing below takes focus, so no row-by-row stepping. Each reading tab fits without scrolling. Diagnostics is taller and pages with Up and Down | Back, which returns focus to the Info button |

Android uses the same panel chrome as Tracks and Settings. Live TV uses the
same container as library playback on every surface.

### 3.6 Renderings

| Surface | Screens |
|---|---|
| Web | [Overview](playback-info-signal-path/renderings/WebOverview.png) · [Picture](playback-info-signal-path/renderings/WebPicture.png) · [Delivery, Live TV](playback-info-signal-path/renderings/WebDeliveryLive.png) · [Diagnostics](playback-info-signal-path/renderings/WebDiagnostics.png) · [Stats strip](playback-info-signal-path/renderings/WebStrip.png) |
| iPhone | [Overview](playback-info-signal-path/renderings/IPhoneOverview.png) · [Overview, direct play](playback-info-signal-path/renderings/IPhoneOverviewDirect.png) · [Sound](playback-info-signal-path/renderings/IPhoneSound.png) · [Delivery, landscape](playback-info-signal-path/renderings/IPhoneLandscapeDelivery.png) |
| Android phone | [Overview](playback-info-signal-path/renderings/AndroidOverview.png) · [Picture](playback-info-signal-path/renderings/AndroidPicture.png) · [Overview, downloaded](playback-info-signal-path/renderings/AndroidOverviewDownloaded.png) · [Diagnostics](playback-info-signal-path/renderings/AndroidDiagnostics.png) |
| iPad | [Overview](playback-info-signal-path/renderings/IPadOverview.png) · [Picture](playback-info-signal-path/renderings/IPadPicture.png) |
| Apple TV | [Overview](playback-info-signal-path/renderings/AppleTVOverview.png) · [Picture](playback-info-signal-path/renderings/AppleTVPicture.png) · [Delivery](playback-info-signal-path/renderings/AppleTVDelivery.png) · [Diagnostics](playback-info-signal-path/renderings/AppleTVDiagnostics.png) · [Stats strip](playback-info-signal-path/renderings/AppleTVStrip.png) |
| Google TV | [Overview, direct play](playback-info-signal-path/renderings/GoogleTVOverview.png) · [Sound](playback-info-signal-path/renderings/GoogleTVSound.png) · [Delivery, Live TV](playback-info-signal-path/renderings/GoogleTVDeliveryLive.png) · [Diagnostics, direct play](playback-info-signal-path/renderings/GoogleTVDiagnostics.png) |

## 4. Where each contract field goes

Session kinds: D direct play, R remux, T transcode, C cached transcode, L Live
TV, O downloaded. "All" means every kind.

### 4.1 Overview, Picture and Sound

| Field | New home | Applies to | Today |
|---|---|---|---|
| `method` | Overview verdict; strip | All | Works; buried |
| `reason` | Overview sentence | All | Works; buried |
| `player_state` | Panel header; strip | All | Works; shown three times |
| `source_video`, `source_resolution`, `source_bitrate` | Picture, Source column; Overview path | All but O on Android | Web profile field misnamed |
| `stream_frame`, `stream_format`, `stream_rate` | Picture, Sent column; Overview path | R T C L | Constant on Apple; missing outside the ordinary status arm |
| `decode_resolution` | Overview, "On screen" | All | Constant on Android |
| `dynamic_range` | Picture, "Rendered as"; Overview | All | Works |
| `enhancement` | Picture, on-device group | When active | Works |
| `frames` | Picture, "Dropped frames" | Web, Android | Works; Apple cannot measure, so no row |
| `frame_rate` | Picture, "Measured rate" | Web | Works |
| `dv_metadata`, `display_target`, `dv_refit` | Picture, Dolby Vision group | Dolby Vision titles | Hidden from Details on Apple and Android |
| `hdr10plus_metadata` | Picture, HDR10+ group | HDR10+ titles | Same |
| `source_pixel_aspect`, `source_display_aspect`, `stream_pixel_aspect` | Picture, "Shape" group, drawn only when pixels are not square | L today | Empty placeholders in library playback |
| `frame_comparison`, `aspect_comparison` | Not rows. One warning line in Picture when the sent shape differs from the source | When they differ | Constants on Android |
| `source_audio` | Sound, Source column; Overview | All | Works |
| `decode_audio`, `delivered_audio` | Sound, Sent column (one value) | R T C L | Rendition ids and MIME types |
| `device_audio` | Sound, "Output"; Overview | All | Works |
| `subtitles` | Sound; Overview | When a track is on | Works |

### 4.2 Delivery

| Field | New home | Applies to | Today |
|---|---|---|---|
| `client_loaded` | Buffer bar, device segment; Overview; strip | All but O | Works |
| `server_ready`, `ready_state` | Buffer bar, server segment (one value: "96 s · ready") | T C | Works; two rows |
| `production_target` | Buffer bar, target mark | T | Rolling arm only |
| `observed_rate` | "Download speed", with the multiple of `stream_rate` | All but O | Works |
| `stalls` | "Buffering interruptions" | All | Fake "0 decode" clause |
| `started_in` | "Started in" | All | Works; Diagnostics only |
| `status` | "Server state" | T C L | Works |
| `encoder`, `encode_speed` | Server group | T | Encoder constant on the ordinary arm; speed on the rolling arm only |
| `held`, `hold_reason` | Folded into "Server state" ("Paused: buffer full") | T, when held | Four rows |
| Live edge, reception | Live TV group | L | Client-only `live-*` rows outside the contract |

### 4.3 Diagnostics

| Group | Fields |
|---|---|
| Session | `build`, `method`, `transport`, `file_id`, `session`, `control`, `position`, `container`, `source_file`, `playback_mode` and `switched` (web) |
| Player | `player_state`, `waiting_reason` (Apple), `decoder` (web, Android), `presentation_age`, `stream_rate`, `observed_rate`, `transferred` and `requests` (Apple), `frames`, `av_offset` |
| Server pipeline, T C L only | `producer_state`, `encode_speed`, `server_ready`, `ready_anchor`, `ready_end`, `later_ready`, `production_actual`, `production_target`, `fetch_reserve`, `ahead_bytes`, `produced`, `pacing`, `held`, `hold_reason`, `suspend_count`, `demand_window` (web), `request_idle`, `last_request`, `playlist`, `published_end`, `fetched_end`, `http_wait`, `delivery_rate`, `delivered`, `delivery_idle`, `status_age` |
| Surface | `surface_kind`, `surface_class`, `surface_source`, `surface_ids`, `surface_history` |
| Prepared switch, only after a switch | `switch_frames`, `switch_audio`, `switch_visible_in` |

### 4.4 Removed

| Field | Why |
|---|---|
| `presentation` | The same variable as `player_state`. |
| `source_read` | Nothing reports it on any client or the server. Bring it back when a server field exists. |
| `ready_state` as its own row | Merged into `server_ready`. |
| The "supply · decode" clause on `stalls` | Half of it is a literal zero on two clients. |

## 5. Work this needs

The layout cannot be honest until the data is. In order:

**Server**
1. Send one sent-stream summary (size, codec, range, audio codec and channels,
   bitrate, encoder) on the start response, the decision response and both
   status arms. Today only the ordinary status arm has `stream_format`.
2. Give the two status arms one shape: encode speed, suspend count, idle and
   last request on both, and the real encoder at the top level.
3. Advertise the output dimensions in the master playlist (RCA item B1).
4. Send a readable name for each audio rendition (language, codec, channels).
5. Live TV: report distance from the live edge and the sent format.
6. Either report sample aspect ratio for library files or leave the Shape group
   to Live TV. This proposal assumes the second.

**Web**
7. Read `video_profile`, `idle_seconds` and `playlist_shape`; drop the
   `filename` read or add the field.
8. Give Live TV the `i` key and the docked panel. Remove the unused health
   pill, notes block, `dynamic_range_mini` and old monospace rules, and stop
   rebuilding the whole ledger each second for Overview.

**Apple**
9. Fill Sent from the summary in item 1 instead of constants; remove the fake
   decode count; print the file name for a download; drop the sheet around the
   Live TV panel and its duplicate lowercase `live-*` rows; remove
   `TVPlaybackInfoPresentation` and the unused tone helpers.

**Android**
10. Use the measured video size for "On screen"; remove the constant aspect
    and comparison rows and the fake decode count; report the decoder's name;
    for downloads show the source facts kept with the download and the real
    build; remove the unused tone helpers.

**Contract**
11. In the fixture, replace `modes`, `always` and `placement` with `tab`,
    `strip`, `applies_to` (session kinds) and the existing `available_on`.
    Delete `health_pill` and `unavailable_rendering`. Add the Live TV fields.
12. A stored depth setting carries over: Compact turns the strip on, Overview
    opens Overview, Details opens Picture, Diagnostics opens Diagnostics.

## 6. Decisions taken in this proposal

These are the choices a reviewer should accept or overturn.

| Decision | Alternative | Why this one |
|---|---|---|
| Tabs by subject | Keep depths and reorder them | Depths repeat content; subjects let each fact live once and let a tab disappear when it does not apply. |
| Rows without data are not drawn | A uniform "Not reported" | A list of empty rows is the complaint that started this. The cost is that a missing row no longer shows that a collector is broken; the Diagnostics "Waiting" state and the fixture's `applies_to` tests cover that. |
| Docked panel; the video is never covered | Overlay | The picture is what is being diagnosed. |
| Lower panel on televisions, no row focus | Side panel with a focusable list | One press per tab instead of one per row, and it reads from the sofa. The cost is a fixed budget of about nine rows per tab. |
| Compact becomes a pinned strip | Keep it as a depth | It behaves differently from a panel on every client already. |
| "Shown at" is not repeated in Picture | Three columns | It duplicates Sent on every client except when the device scales, which Overview's "On screen" already shows. |

## 7. Limits of this document

- Renderings are drawn in HTML to the Cinema palette and type, not built in
  each toolkit. Native controls, focus rings and safe areas will differ.
- Dolby Vision strings, level lists and all numbers are illustrative.
- The audit read source at `c43d4bd`. Nothing was run on a device.
- The [implementation handoff](PLAYBACK-INFO-IMPLEMENTATION-HANDOFF.md) ledger
  says "Not started" for work that has partly landed (`stream_format`). It
  should be reconciled before this is built.

## 8. Acceptance when built

- For each of the six session kinds on each surface, no row shows a
  placeholder, and no fact appears twice across the four reading tabs.
- A contract test fails when a client draws a field outside its `tab` or for a
  session kind outside its `applies_to`.
- On both televisions every reading tab is fully visible without scrolling at
  1080p, and reaching any tab takes at most four presses from opening.
- Live TV and library playback open the same panel with the same words.
- Physical checks on one device per surface, recorded as evidence.
