# Captions recognized on the viewer's device

**Status:** open — Apple and Android built; no device run yet · **Updated:** 2026-12-22

iPhone, iPad and Apple TV can caption the soundtrack with Apple's own
recognizer (`SpeechAnalyzer` and `SpeechTranscriber`, iOS and tvOS 26). The
device's hardware does the work. Captions stay in the app's memory: they are
never uploaded, written to disk or shared, and there is no network recognizer
fallback. Android phones, tablets and televisions can do the same with the
platform's on-device recognizer; see [Android](#android).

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
   Some files stamp their sound a few milliseconds early in coarse clock steps
   (DTS in Matroska); such stamps do not cut the sound. A real gap is kept as
   silence, so later words stay in place.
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

## Android

Android uses `SpeechRecognizer.createOnDeviceSpeechRecognizer` and never
`createSpeechRecognizer`, whose provider may send audio off the device. The
window's samples reach it through a pipe (`EXTRA_AUDIO_SOURCE`, segmented
session, word timing). The app always supplies the film's audio and never asks
for the microphone as a source. No audio or caption is written to a file, and
plurx bundles no model or library for it. The offer rules, the server route, the look-ahead numbers, seeks,
soundtrack changes, retries, notices and download consent are those above.

**Real limits:**

- Android 14 (API 34) or newer. Android 12 has the recognizer but cannot take
  supplied audio; Android 13 takes it but reports no word times, so nothing
  could be placed on the film clock. The app still installs on Android 9.
- The recognizer is a system component chosen by the device maker. It may be
  missing, especially on televisions and devices without Google services, and
  its languages and quality vary. The menu entry then says why.
- Supplied audio, segmented sessions, word timing and formatting are all
  optional for a provider. One that returns no usable word times, or answers
  for the first utterance only, turns captions off with that reason.
- Android reports where a word starts, not where it ends. A word ends at the
  next one, or after 0.6 seconds.
- Nothing is fetched or recognized while the captions cannot be drawn (the app
  in the background, or Picture in Picture).
- Heat is read from `PowerManager` (severe or Battery Saver shortens the
  look-ahead to 45 seconds, critical pauses). Android 9 reports no thermal
  status, and cannot run the recognizer either.
- A system download the recognizer only schedules reports no progress; the
  viewer is told to choose captions again later.
- A caption delivery offset applies only
  where the server's delivery applies it (not direct play).

### The microphone permission

- `RECORD_AUDIO` is required of `SpeechRecognizer` callers **according to
  Android's documentation and framework source; not verified on a device**. It is
  asked for only when the viewer chooses device captions (or times the clip).
  The manifest marks the microphone hardware not required, so televisions stay
  compatible.
- Supplying audio is optional for a recognizer. One that ignored the supplied
  audio **could listen through the microphone**. The app detects this and then
  refuses that recognizer:
  - Before any film audio, each recognizer version transcribes the bundled
    11 second clip. It must read the audio and return its words (ask, country,
    you, Americans). The text is discarded.
  - Every recognition must read the audio it is given. An answer of any kind
    after it accepted no more than the pipe holds destroys it at once. An answer
    after only part was read leaves the window untranscribed, and it is retried.
  - A refusal is remembered for that recognizer version, outside backups, and
    device captions are not offered again on it. Where the version cannot be
    read, it is remembered until the app process ends.
- No recognition stays open longer than its audio plus 15 seconds. At that
  deadline the recognizer is destroyed. An unanswered clip check is a refusal;
  an unanswered film window is retried if its audio was read, and refused if not.
- What remains possible on such a device: it can hear the room during the one
  clip check, until it answers and for **at most 26 seconds** (11 s clip plus
  15 s), or **31.4 seconds** where memory pages are 16 KiB (the clip is padded
  to 16.4 s). The time counts while the device is awake. It could also pass the
  check if it read the pipe and the room happened to say the words. A recognizer
  that reads all the audio and records the microphone as well is not detectable.
- **Plain warning, unverified:** the system microphone indicator and the Privacy
  Dashboard may show plurx using the microphone while captions are recognized.

**Release tasks before this ships on Play** (the permission shows in the store
listing for every Android version, although only Android 14 and newer can use
it): update the Data safety form, and add the prominent disclosure and
permission declaration Play asks for microphone access.

**Differs from Apple:** the permission and recognizer check, the OS floor, the
word end times, pausing while captions cannot be drawn, and a recognizer that
cannot do the job (including one that asks for the network) is stopped at once
rather than retried.

**Unverified on any Android device:**

1. Which phones and TV boxes report an on-device recognizer, and its languages.
2. That the provider accepts piped audio, the segmented session and word
   timing, and that its times run from the start of the session.
3. Whether it demands the microphone permission, or refuses a supplied source
   even with it, and whether Android shows a microphone indicator or a Privacy
   Dashboard entry.
4. The model download dialog, progress and the scheduled case.
5. Speed (a provider may read the audio only in real time, which would leave no
   look-ahead after a seek), and whether it ever stops answering.
6. Accuracy, cue timing, punctuation, battery, heat and memory beside 4K HDR.
7. That one recognizer per window does not answer busy or too many requests.
8. That the recognizer version can be read, the pipe holds sixteen pages, a
   conforming recognizer passes the clip check, and cancelling unblocks the
   write.
9. That Play accepts the microphone permission declaration for this use.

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
