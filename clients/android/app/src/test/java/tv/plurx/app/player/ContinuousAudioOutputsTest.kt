package tv.plurx.app.player

import org.junit.Assert.*
import org.junit.Test

class ContinuousAudioOutputsTest {
    @Test fun aNewActiveTrackCannotHideActualRetirementOfOutputsBeforeTheFlush() {
        val outputs = ContinuousAudioOutputs()
        val owner = Any()
        var oldReleased = false
        outputs.allocated(Any(), owner) { oldReleased }
        val flush = outputs.allocationMark()
        outputs.allocated(Any(), owner) { false }
        assertFalse(outputs.releasedThrough(owner, flush))
        oldReleased = true
        outputs.collectReleased()
        assertTrue(outputs.releasedThrough(owner, flush))
        assertFalse(outputs.isReleased(owner))
        assertFalse(outputs.releasedThrough(owner, outputs.allocationMark()))
    }

    @Test fun releaseCallbacksCannotRetireAnInitializedOrUnknownOutput() {
        val outputs = ContinuousAudioOutputs()
        val owner = Any()
        val first = Any(); val second = Any()
        var firstReleased = false
        var secondReleased = false
        outputs.allocated(first, owner) { firstReleased }
        outputs.allocated(second, owner) { if (!secondReleased) throw IllegalStateException("unknown output state") else true }
        assertFalse(outputs.isReleased(owner))
        assertTrue(outputs.collectReleased().isEmpty())
        firstReleased = true
        assertTrue(outputs.collectReleased().isEmpty())
        assertFalse(outputs.isReleased(owner))
        secondReleased = true
        assertEquals(setOf(owner), outputs.collectReleased())
        assertTrue(outputs.isReleased(owner))
        assertTrue(outputs.collectReleased().isEmpty())
    }
    // client-fix: android.continuous-audio-outputs-retire-every-released-output source=clients/android/app/src/main/java/tv/plurx/app/player/ContinuousAudioOutputs.kt anchor=".map { it.key to it.value.owner }"
    @Test fun releasingManyOutputsRetiresEveryOneOfThem() {
        val outputs = ContinuousAudioOutputs()
        val owners = List(4) { Any() }
        var released = false
        owners.forEach { owner -> repeat(4) { outputs.allocated(Any(), owner) { released } } }
        released = true
        assertEquals(owners.size, outputs.collectReleased().size)
        owners.forEach { assertTrue(outputs.isReleased(it)) }
        repeat(16) { outputs.allocated(Any(), Any()) { false } }
    }

    @Test fun pendingResourcesRemainBoundedUntilTheirStateConfirmsRelease() {
        val outputs = ContinuousAudioOutputs()
        val owner = Any()
        var released = false
        repeat(16) { outputs.allocated(Any(), owner) { released } }
        assertThrows(IllegalStateException::class.java) { outputs.requireCapacity() }
        assertTrue(outputs.collectReleased().isEmpty())
        released = true
        assertEquals(setOf(owner), outputs.collectReleased())
        outputs.requireCapacity()
        val other = Any()
        outputs.allocated(Any(), other) { false }
        assertTrue(outputs.isReleased(owner))
        assertFalse(outputs.isReleased(other))
    }
}
