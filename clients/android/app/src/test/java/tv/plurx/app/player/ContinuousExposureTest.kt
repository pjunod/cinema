package tv.plurx.app.player

import org.junit.Assert.*
import org.junit.Test

class ContinuousExposureTest {
    // client-fix: android.cold-target-failure-retained-before-exposure source=clients/android/app/src/main/java/tv/plurx/app/player/ContinuousExposure.kt anchor="internal class ContinuousExposure {"
    @Test fun publicationAndPhysicalAliasingPreventFalseRetention() {
        val exposure = ContinuousExposure()
        exposure.publish(setOf("visible"))
        assertFalse(exposure.cancelUnexposed("visible") { true })
        assertFalse(exposure.cancelUnexposed("alias") { false })
        exposure.publish(setOf("alias"))
        assertTrue(exposure.cancelUnexposed("cold") { true })
        assertTrue(runCatching { exposure.publish(setOf("cold", "new")) }.exceptionOrNull() is ContinuousStaleVideoLoad)
        assertTrue(exposure.cancelUnexposed("new") { true })
        exposure.publish(setOf("independent"))
        exposure.retain(setOf("cold", "independent"))
        assertTrue(runCatching { exposure.publish(setOf("cold")) }.exceptionOrNull() is ContinuousStaleVideoLoad)
    }
}
