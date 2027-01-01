# "What was that?": replay the last 30 seconds with subtitles

Issue: #3378

On Apple TV, holding Select during a film or episode goes back about 30 seconds
and shows subtitles for the stretch it replays, then puts subtitles back the way
they were. The same action is the first button of the player's transport row.
If subtitles were already on it is only the rewind, and a title with no usable
subtitles still rewinds and says so. Holding again during a replay goes back
another 30 seconds. After a skip back, a hint above the timeline says the hold
exists.

A tap of Select on the hidden player and on the timeline now acts when the
button is released, which is how the player tells a tap from a hold. See
[SUBTITLE-REPLAY.md](../clients/SUBTITLE-REPLAY.md). iPhone and iPad are
unchanged. Merge does not publish or install this build.
