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

`TunnelingRecovery.stalledStartBrokeOutput` names a kind of sound when, in one
playback, all of these hold:

1. a tunnelled track of that kind opened and stalled at its start
   (`blamesStall`, evidence `Stall`);
2. the untunnelled retry that followed failed to open its sound track
   (`InitFailed`, not blamed on tunnelling), for the same kind or without
   saying which;
3. the output device is still present and is the one the playback was planned
   for.

The controller then remembers the refusal at once (`TunnelingMemory.remember`)
for that kind, output route and system build, and reports `playback_tunneling`
with `action=remember evidence=broke_output`. The playback itself continues
down the ladder as before. Once the device has sound again, the kind plays
untunnelled.

## What it deliberately does not do

- It does not withdraw the format from the capability document. The device
  plays it; only the tunnelled path is broken.
- It does not fire for a failure that arrives while the output is already
  down. A tunnelled open then fails outright (evidence `SinkFailure`), and a
  stalled decoded track's retry opens on the mixer. Neither matches, so a
  kind that merely met a dead output is not blamed for it.
- It does not probe ahead of playback. The open succeeds and the hang comes
  with the first data, so a probe would have to write real frames and could
  hang a device while it was only being asked what it supports.
- It names no device. The evidence is the sequence above.

## Limits

- The first tunnelled attempt on such a device still fails, and the device
  stays silent until its audio service restarts; the app cannot restart it.
- The entry lasts until the system build changes, like every other entry.
- Verified on the device by position, rendered frames and the driver's write
  counter; nobody listened.
