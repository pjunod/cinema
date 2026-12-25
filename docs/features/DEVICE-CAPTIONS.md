# Captions recognized on the viewer's device

**Status:** open — built; no device run yet · **Updated:** 2026-12-22

iPhone, iPad and Apple TV can caption the soundtrack with Apple's own
recognizer (`SpeechAnalyzer` and `SpeechTranscriber`, iOS and tvOS 26). The
device's hardware does the work. Captions stay in the app's memory: they are
never uploaded, written to disk or shared, and there is no network recognizer
fallback.

**Built; not yet run on a real device.** It has compiled and passed unit tests
on simulators with a stand-in recognizer. Nothing below about speed, accuracy
or battery is known.

## When it is offered

The subtitle menu shows **Caption on this device** only when no stored subtitle
track fits: no full (non-forced) track in the spoken language, the viewer's
preferred subtitle language or with no language tag, no server-generated track
already saved, and server AI subtitles not running. A stored or
server-generated track is always preferred. On an HDR or Dolby Vision title a
track that could only be burned in does not count.

Where the OS, the hardware or the language is unsupported, the entry says why;
server AI subtitles remain available as before.

## How it works

1. The app reads [`GET /files/{id}/audio-window`](../API.md): 30 seconds of the
   soundtrack being heard, as 16 kHz mono PCM. It does not tap the player, and
   the read is not part of the playback session, so it cannot re-pace it.
2. It transcribes each window on the device and places the words on the film
   clock: the window's first sample is its `from_ms`. The delivery's audio
   offset moves the captions with the sound.
3. It stays up to 90 seconds ahead of the playhead (45 when the device is hot
   or in Low Power Mode, none when the thermal state is critical), with two
   seconds of overlap between windows. A seek outside the transcribed range
   cancels the work and restarts five seconds before the destination.

A language model is a system download. It starts only when the viewer chooses
device captions (or presses the Developer button), and the entry says so first.
Changing soundtracks never starts one: captions stop and say why.

What captions report (download progress and failure, server busy, thermal
pause, stopping) appears on the player's notice banner. A window that keeps
failing is retried after 1, 2 and 4 seconds, then captions turn off.

No speech permission is declared or requested: the SDK ties the usage string to
`SFSpeechRecognizer.requestAuthorization`, which this client does not use.

## Limits

- Spoken language only. There is no translation; use server AI subtitles.
- One language per soundtrack, from its language tag. With no tag the viewer
  chooses from the recognizer's supported languages; nothing is detected. Mixed-language films are a weak case.
- Finite playback of this account's own library files. No Live TV, shared
  libraries or offline downloads.
- Like other app-drawn captions, they are not carried into Picture in Picture
  or AirPlay video.
- Each window is recognized on its own, so a word at a window edge can be lost
  or cut.
- The server spends one CPU thread per window (foreground helper admission),
  decodes one window at a time for each viewer and file, stops when the client
  goes away, and sends about 32 KB/s while captions are on.

## Settings → Developer → On-device captions

Advisory only; no switch. It reports whether the API and recognizer are
available, supported and installed languages, thermal state and the last
realtime factor, and times the recognizer on an 11 second clip shipped with the
app.

## Not yet measured

Run on an iPhone, an iPad and an Apple TV before claiming anything:

1. Whether `SpeechTranscriber.isAvailable` is true on each, and its languages.
2. Realtime factor, and time to the first cue (cold, warm, after a seek).
3. Accuracy on film dialogue with music and effects, against server output.
4. Cue timing against a stored track, including audio offset and resume.
5. Memory and dropped frames beside 4K HDR and Dolby Vision playback.
6. Battery and thermal state over a full film.
7. Which compute unit runs the recognizer (Instruments). No "Neural Engine"
   claim before that.
8. That the recognizer runs with no speech permission declared, and that the
   lingering model retention avoids a reload for each window.
9. Server cost of the audio window on the slowest node and over a remote link.
