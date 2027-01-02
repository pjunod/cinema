# "What was that?" in the shared-library player

Issue: #3378

On Apple TV, holding Select while playing a title from another server's shared
library now goes back 30 seconds and shows subtitles for the stretch it
replays, as it already does for the viewer's own library. The **What was
that?** button, the hint after a skip back, the pill and the marked span on
the timeline are there too.

Two things differ. The rewind is a plain 30 seconds, not moved to the start of
a line, because there are no subtitle timings to read from another server. And
the subtitles are asked of that server, so they can take a moment to appear
and to go. See [SUBTITLE-REPLAY.md](../clients/SUBTITLE-REPLAY.md) §5. iPhone
and iPad are unchanged. Merge does not publish or install this build.
