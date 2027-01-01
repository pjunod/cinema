- **2027-01-01 · Android plays through a keyframe group larger than its buffer target:** owner
  Claude (E-0EDA741161). A remux of a 4K title froze on a tablet at the same
  media time on every retry and ended in `ERROR_CODE_FAILED_RUNTIME_CHECK`: a
  42 MB keyframe group, pictures ahead of sound, against a 32 MiB buffer
  target, so loading stopped with nothing to play. A playing player short of
  five seconds now loads up to twice its target; a larger group still fails
  ([buffer budget](../clients/ANDROID-DISPLAY-MODE-AND-BUFFER-BUDGET.md)).
  Next: land, then the owner replays WandaVision S01E02 on the tablet.
