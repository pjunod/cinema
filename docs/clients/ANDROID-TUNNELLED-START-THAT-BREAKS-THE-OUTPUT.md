# Android: a tunnelled start that takes the audio output down

Companion to the `UntunneledRetry` section of
[ANDROID-LIFECYCLE-PLAYER-BUILDER-AND-ERROR-CLASSIFICATION.md](ANDROID-LIFECYCLE-PLAYER-BUILDER-AND-ERROR-CLASSIFICATION.md).

## The fault

Tunnelling memory (`TunnelingMemory`) normally needs two cured failures before
it remembers that a device will not tunnel a kind of sound. One is only a
suspicion, because a passing fault looks the same and a wrong memory is silent.

That rule assumes a failed tunnelled start costs one freeze and that the
untunnelled retry then plays. On one Android 14 television box (2026-12-21)
neither holds for Dolby TrueHD passthrough:

- The tunnelled track opens and its clock never runs.
- The device's audio driver is left hung holding the direct output. The
  untunnelled retry cannot open a sound track, the transcode rescue opens one
  that never advances, and no application plays any sound afterwards.
- Sound does not come back when the player closes, when the app stops, or
  with time. It came back only when the device's audio service was restarted.
- From a clean audio service the same track plays untunnelled, to the end.

So nothing is ever "cured" inside the failing playback, nothing was recorded,
and every later attempt would have ended the same way.

## The rule

It has two steps, both inside one playback.

**Suspicion** (`TunnelingRecovery.retryCouldNotOpen`), when all of these hold:

1. a tunnelled track of a kind opened and stalled at its start
   (`blamesStall`, evidence `Stall`);
2. the untunnelled retry that followed opened no sound track at all
   (`InitFailed`, not blamed on tunnelling), for the same kind or without
   saying which;
3. the output route is known, still present, and the one the playback was
   planned for.

That much can also be an output renegotiating: a start stalls and one open is
refused. So nothing is written yet.

**Confirmation** (`TunnelingRecovery.outputStayedDown`), at the next stall of
that playback with media in hand, if nothing has played in between. Any track
whose playhead and picture advance clears the suspicion: the output was not
down, and the rescue did its job.

On confirmation the controller remembers the refusal at once
(`TunnelingMemory.remember`) for that kind, the route the failure was judged
on, and the system build, and reports `playback_tunneling` with
`action=remember evidence=broke_output`. The stall's own recovery continues
as before. Once the device has sound again, the kind plays untunnelled.

## What it deliberately does not do

- It does not withdraw the format from the capability document. The device
  plays it; only the tunnelled path is broken.
- It is not meant to fire for a failure that arrives while the output is
  already down. On the device a tunnelled decoded track then failed to open
  outright (evidence `SinkFailure`), which does not match. A passthrough kind
  was not tried in that state; if one opened and stalled there it would be
  remembered, and would then play untunnelled.
- It does not probe ahead of playback. The open succeeds and the hang comes
  with the first data, so a probe would have to write real frames and could
  hang a device while it was only being asked what it supports.
- It names no device. The evidence is the sequence above.

## Limits

- The first tunnelled attempt on such a device still fails, and the device
  stays silent until its audio service restarts; the app cannot restart it.
- A viewer who leaves before the rescue stalls leaves nothing remembered.
- The entry lasts until the system build changes, like every other entry, and
  nothing withdraws it sooner. Its cost when wrong is tunnelling for that
  kind, not sound.
- Measured on the device on 2026-12-26: one tunnelled start hung, the rule
  remembered it, and after the audio service restarted the kind played
  untunnelled (by position, rendered frames and the driver's write counter;
  nobody listened).
- On that play the tunnelled output was still opened and closed again 0.2 s
  later, because the request was turned off only once the tracks were known.
  The selection itself now leaves a remembered kind untunnelled
  (`RefusedTunnelingAudioRenderer`), so that output is not opened. The same
  holds for a kind this playback refused itself and nothing remembers yet
  (`TunnelingRefusals`): another kind of sound turns tunnelling back on, and
  the viewer can return to the refused one. This part has not run on the
  device.

## An output that is only late

A refused open is not always a device that cannot play the sound. On a Ugoos
AM9 Pro (2026-12-27, build 2816) a seek took the picture away from a tunnelled
E-AC-3 output that was still waiting for it. The driver held that output for
2 s and refused every new one until then. Seven quick rewinds fell in that
window, and the app moved a 4K Dolby Vision film to a 1080p conversion.

- **Media3's retry.** Media3 holds its next try until no output is being
  released. 1.10.1 lowers that count on the thread of the player that owned
  the output, and the thread it makes itself ends some 20 ms before the
  release runs. One closed player therefore left the count up for the life of
  the process, and no refused open was tried again. `PlaybackThread` gives each
  player a thread that ends after its last output is released.
- **The app's judgement.** It waits for the same releases
  (`AudioOutputReleases`), at most 3 s, before the 500 ms it leaves to Media3.
  A driver that never lets go still reaches the ordinary recovery.

This part has not run on the device.
