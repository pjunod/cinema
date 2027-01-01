# Keep Encore's channel controls on the channel they name

Issue: #3190

Follows the Encore library channels work.

- On Apple TV, choosing a channel by name replaces an Up or Down change that is
  still waiting to start, so the earlier one can no longer join afterwards.
  Stepping back to the channel that is playing starts nothing.
- While a channel is being joined, Favorite acts on the channel shown, Pause
  waits, and Watch from start and Open title are hidden until that channel plays.
- Resuming a channel whose programme has ended no longer gives up another
  channel that is being joined.
- An older guide answer that arrives after a newer one is dropped instead of
  replacing it.
