# Say when the picture keeps falling behind

Issue: #321

Playback info now has one sentence for a device that cannot keep up with a
title: "The picture keeps falling behind during playback." It is a second line on
Overview's Playback health row and opens the Playback health page, where "Try a
lower quality." follows when the quality menu has one. It goes after 30 seconds
of normal playback, and at once when another stream starts. AVPlayer drops no
frames in this case, so the evidence is how late the picture runs. The rule and
the device checks are in the
[amendment](../clients/PLAYBACK-INFO-FINDING-AMENDMENT.md).
