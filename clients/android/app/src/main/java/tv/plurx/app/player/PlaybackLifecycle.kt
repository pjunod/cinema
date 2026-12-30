package tv.plurx.app.player

/** One owner pause independent of the viewer's Play/Pause intent. */
internal enum class LifecyclePlaybackEffect { None, PauseVideo, ResumeVideo }

internal data class LifecyclePlaybackTransition(
    val ownerPaused: Boolean,
    val effect: LifecyclePlaybackEffect,
)

internal fun lifecyclePlaybackTransition(
    ownerPaused: Boolean,
    foreground: Boolean,
    inPictureInPicture: Boolean,
    audioOnly: Boolean,
    viewerRequested: Boolean,
    /** The picture is off on purpose (ListeningMode.kt): the sound goes on like an audio plan's. */
    listening: Boolean = false,
): LifecyclePlaybackTransition {
    if (audioOnly) return LifecyclePlaybackTransition(false, LifecyclePlaybackEffect.None)
    // A close can stop the activity a moment before listening is known; the
    // owner pause it caused is lifted, and the viewer's intent decides.
    if (listening) {
        return LifecyclePlaybackTransition(
            false,
            if (ownerPaused && viewerRequested) LifecyclePlaybackEffect.ResumeVideo else LifecyclePlaybackEffect.None,
        )
    }
    val visible = foreground || inPictureInPicture
    if (!visible && viewerRequested && !ownerPaused) {
        return LifecyclePlaybackTransition(true, LifecyclePlaybackEffect.PauseVideo)
    }
    if (visible && ownerPaused) {
        return LifecyclePlaybackTransition(
            false,
            if (viewerRequested) LifecyclePlaybackEffect.ResumeVideo else LifecyclePlaybackEffect.None,
        )
    }
    return LifecyclePlaybackTransition(ownerPaused, LifecyclePlaybackEffect.None)
}
