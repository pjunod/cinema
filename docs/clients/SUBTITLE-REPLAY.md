# Subtitle replay — "What was that?"

**Status:** open: under construction since 2026-12-31 · **Cases:**
[`tests/playback/subtitle-replay-cases.json`](../../tests/playback/subtitle-replay-cases.json) ·
**Input rows:** `select_hold` and `replay` in
[PLAYER-INPUT-CONTRACT.md](PLAYER-INPUT-CONTRACT.md)

A viewer who missed a line asks for it again. The player goes back about 30
seconds and shows subtitles for the stretch it replays, then puts subtitles
back the way they were. If subtitles were already on, it is only the rewind.

## 1. What the viewer does

On Apple TV and on Android TV / Google TV, in the library player, in the
player for another server's shared library, and in Android's downloads player
(§5 has what differs in the last two):

| Way in | Detail |
|---|---|
| Hold Select / OK for 1 s | Works with the chrome hidden, on a transport button and on the timeline. It is the `select_hold` input, and its outcome is `replay`. |
| The **What was that?** button | First control in the transport row, left of the skip buttons. Ten-foot only. |
| The hint chip | After a manual skip back, "Missed it? Hold Select to replay with subtitles" (OK on Android) shows above the timeline for 5 s or until the chrome hides. It is a hint, not a control: it takes no focus, so it can never be where a direction lands. It is not shown while a skip-intro or credits marker is offered. |

Asking again during a replay goes back another 30 seconds and keeps the same
end point.

## 2. What happens

1. **Where to start.** `position − 30 s`, clamped to zero. If a subtitle cue
   is on screen at that instant and began no more than 10 s earlier, the
   replay starts at that cue's start, so it does not open in the middle of a
   line. Without cue timings the start is not moved.
2. **Which subtitles.** If any captions are already showing (a full track, AI
   captions or on-device captions) nothing changes. A forced track that is on
   does not count: it shows only the foreign-language parts, so the replay
   shows a full track over it and puts the forced one back at the end.
   Otherwise the player picks
   a track: the preferred subtitle language, then the audio language, then any;
   a text track before a bitmap one. Forced tracks are never picked. Tracks
   that can only be burned into the picture are never picked either, because
   turning one off again would reopen the stream in the middle of the film.
   With nothing to pick, the replay still happens and the pill says so.
3. **While it runs.** A pill over the picture reads `Replaying · subtitles on`,
   `Replaying`, or `Replaying · no subtitles for this title`. The timeline
   marks the replayed span when the chrome is visible. The chrome hides when
   the replay starts, and playback resumes if it was paused.
4. **When it ends.** When playback crosses the point the viewer was at. The
   temporary subtitles turn off then, unless the viewer changed the subtitle
   selection during the replay: a choice the viewer made is theirs and stays.
   Seeking past the end point ends it at once; seeking further back does not.

The end is decided by position alone. There is no timer: a paused replay stays
a replay, and a replay the viewer scrubs around in ends where it always would.
A position at or past the end point counts only after one below it has been
seen, so the position still reported while the rewind is in flight cannot end
the replay it belongs to.

A temporary selection is never saved as the viewer's subtitle choice for the
title, the series or the account.

## 3. What it costs

Turning a subtitle track on costs what it costs by hand. On Apple, the first
native subtitle enable of a direct-play session reopens the stream at the
replay's start, so the rewind and the enable are one reopen; later enables and
every disable are in place. On Android, direct play and already-native
sessions switch in place; a remux or transcode opens its subtitle session once
at the replay's start, and stays in that session when the track goes off, so
the end of a replay does not reopen the stream. The one exception is a forced
track that cannot share a stream with the full track shown over it (a
burned-in one, or text against bitmap on a remux or transcode): going back to
it is one reopen. The pick prefers a full track of the same language that
returns in place.

Cue timings come from `subs/{index}.vtt`, which the Android direct-play path
already loads as a sidecar. A cold request for that file can make the server
extract the whole track, so the client asks for it only when a replay starts,
once per title and track, and reads only the timestamps. The first replay of a
title is therefore not snapped; asking again, and every later replay in that
title, is. A play that never uses the feature adds no request.

## 4. How it is built

- **Routing.** `select_hold` is a contract input and `replay` a contract
  outcome; each client's reducer reproduces the rows and each adapter is the
  only place that measures the hold. Where the reducer owns Select (hidden,
  timeline, scrub) the tap is delivered on release, so a replay never also taps, and a long press that is not a replay (in a scrub, or one the player refuses) is still that tap.
  On a focused transport button the press goes to the button as before and a
  hold that fires `replay` swallows the release. Android has no timer: a held
  key repeats, and the first event at or past 1 s is the hold
  (`SelectPress.kt`). Apple times the press with a recognizer on the player's
  window, and every control of the chrome asks `PlayerSelectHold` before it
  acts on a release (`PlayerRemoteAdapter.swift`).
- **Refused.** A replay does not start in the first second of a title, while
  playback is blocked, or while the Up next card is showing; on Apple also not
  once the title has finished. A held Select is then the tap it otherwise is,
  and so is a long press during a scrub, which commits on release.
- **Logic.** One value type per client (`SubtitleReplay.swift`,
  `SubtitleReplay.kt`): the snap, the track pick, the WebVTT timing reader and
  the session (`begin`, `position`, viewer-changed-subtitles, reset). Both are
  tested against the one case file above, so the two clients cannot drift.
- **View.** The view applies the session's effects through the existing seek
  and subtitle-selection paths; it adds no second path to either.

## 5. The other players

The same hold, button, hint, pill and marked span, with the same rules from
the same case file. What differs comes from what each player can do.

**Another server's shared library** (Apple TV, Android TV):

- **No snap.** The rewind is a plain 30 seconds. There is no cue file for a
  track on another server, so the start is never moved to the start of a line.
- **Which subtitles.** Only the tracks the subtitles panel offers, which are
  the ones the other server sends as text. Captions made from the soundtrack
  count as subtitles already on.
- **The track is borrowed.** Turning it on is a request to the other server,
  answered when it answers, and it may cost a reopen of the stream; so may
  taking it back. The player remembers the track it borrowed and what it
  replaced apart from the replay itself. A track that arrives after the replay
  is over is still taken back, and a track the server refuses leaves the
  replay running with the pill saying there are none. If the server will not
  put the old track back, Off is asked once, so the replay's own track goes
  either way; if that fails too the track stays on, and the player still knows
  it is not the viewer's.
- **A choice during the replay is the viewer's.** Captions made from the
  soundtrack send the borrowed track back first, so it cannot come on over
  them later. An audio or quality change made under a replay keeps the
  replay's subtitles.
- **Apple only:** the replay lives in the player's controller, so it ends on
  position and at the title's end with nothing drawing it, and a start that is
  retried asks for the viewer's own subtitles, never the borrowed track.
- The plain layout of the Apple shared player, which has no transport row or
  timeline, has no replay.

**Downloads** (Android TV):

- A download carries only the captions chosen when it was saved, on for the
  whole of it, with nothing to switch. The replay is the rewind, the pill and
  the span: `Replaying` when the download has captions, and
  `Replaying · no subtitles for this title` when it has none. No snap.

## 6. Not built

- Phones, tablets and the web. `select_hold` has no producer on touch or
  desktop, and the button is ten-foot only.
- Saying "what was that?" aloud. Neither Siri nor Google Assistant passes a
  bare phrase to a third-party app, and both remotes send their microphone
  button to the system. It would need the app itself to listen on a
  microphone, which the clients today promise not to do
  ([DEVICE-CAPTIONS.md](../features/DEVICE-CAPTIONS.md)). Decided 2026-12-31: no
  listening. The button and the hold are the only ways in.
