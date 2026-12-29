package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import tv.plurx.app.data.Marker

/** Up from the timeline goes only to a chip that is on screen. */
class PlayerAboveTimelineTest {
    private val intro = Marker(kind = "intro", label = "Intro", start_ms = 1_000, end_ms = 5_000)

    @Test fun upGoesToTheMarkerThenToThePendingEnhancement() {
        assertEquals(PlayerControlId.Marker, aboveTimeline(markerOffered = true, enhancementPending = true))
        assertEquals(PlayerControlId.Enhancement, aboveTimeline(markerOffered = false, enhancementPending = true))
        assertNull(aboveTimeline(markerOffered = false, enhancementPending = false))
    }

    @Test fun aMarkerSkippedAutomaticallyIsNotOffered() {
        val markers = listOf(intro)
        assertEquals(intro, markers.offeredAt(2_000, autoSkip = false))
        assertNull(markers.offeredAt(2_000, autoSkip = true))
        assertNull(markers.offeredAt(5_000, autoSkip = false))
    }
}
