# Keep Apple TV settings menus still while they are open

**Status:** built

Issue: #2800

On Apple TV, a settings menu such as Quality is no longer redrawn when
something unrelated updates in the background. A press of the remote during
such a redraw could be lost, leaving the highlight where it was.
