package tv.plurx.app.ui

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class HingeAngleTest {
    @Test fun proppedNeedsACoverWindowWithNoFoldAndAPartlyOpenHinge() {
        assertTrue(proppedLikeTent(false, 90f, coverWindow = true, foldInWindow = false))
        assertFalse("open phone", proppedLikeTent(false, 90f, coverWindow = false, foldInWindow = false))
        assertFalse("a fold in the window is tabletop, not a tent", proppedLikeTent(false, 90f, coverWindow = true, foldInWindow = true))
        assertFalse("no sensor, no tent", proppedLikeTent(false, null, coverWindow = true, foldInWindow = false))
        assertFalse("shut", proppedLikeTent(false, 2f, coverWindow = true, foldInWindow = false))
        assertFalse("flat", proppedLikeTent(false, 178f, coverWindow = true, foldInWindow = false))
    }

    @Test fun hysteresisKeepsATentThatWobbles() {
        assertFalse("not yet propped at 27 degrees", proppedLikeTent(false, 27f, true, false))
        assertTrue("stays propped at 27 degrees", proppedLikeTent(true, 27f, true, false))
        assertFalse(proppedLikeTent(false, 155f, true, false))
        assertTrue(proppedLikeTent(true, 155f, true, false))
        assertFalse("leaves below 25", proppedLikeTent(true, 20f, true, false))
        assertFalse("leaves above 160", proppedLikeTent(true, 165f, true, false))
    }

    @Test fun theHingeShuttingIsAClose() {
        val watch = ClosingWatch()
        watch.angle(170f, 0)
        watch.angle(40f, 300)
        watch.angle(3f, 600)
        assertTrue(watch.shut(900))
        assertFalse("too long after", watch.shut(600 + ClosingWindowMs + 1))
    }

    @Test fun lockingAPhoneThatIsAlreadyShutIsNotAClose() {
        val watch = ClosingWatch()
        // The sensor's first reading, already shut: nothing moved.
        watch.angle(0f, 0)
        assertFalse(watch.shut(100))
    }

    @Test fun lockingAnOpenPhoneIsNotAClose() {
        val watch = ClosingWatch()
        watch.fold(FoldState.Flat, pictureInPicture = false, nowMs = 0)
        watch.angle(178f, 0)
        assertFalse(watch.shut(5_000))
    }

    @Test fun withoutASensorTheFoldMovingTowardShutJustBeforeTheStopIsAClose() {
        val watch = ClosingWatch()
        watch.fold(FoldState.Flat, false, 0)
        watch.fold(FoldState.HalfOpened, false, 10_000)
        assertTrue(watch.shut(10_400))
        assertFalse("a stop long after the posture change", watch.shut(20_000))
        val cover = ClosingWatch()
        cover.fold(FoldState.HalfOpened, false, 0)
        cover.fold(null, false, 30_000)
        assertTrue("half open to gone: on to the cover screen", cover.shut(30_000))
    }

    @Test fun sittingInTabletopAndLockingIsNotAClose() {
        val watch = ClosingWatch()
        watch.fold(FoldState.HalfOpened, false, 0)
        assertFalse(watch.shut(60_000))
    }

    @Test fun aSensorReadingWellOpenOverridesTheFold() {
        val watch = ClosingWatch()
        watch.fold(FoldState.Flat, false, 0)
        watch.angle(120f, 0)
        watch.fold(FoldState.HalfOpened, false, 100)
        assertFalse(watch.shut(200))
    }

    @Test fun pictureInPictureSaysNothingAboutTheHinge() {
        val watch = ClosingWatch()
        watch.fold(FoldState.HalfOpened, false, 0)
        watch.fold(null, pictureInPicture = true, nowMs = 100)
        assertFalse(watch.shut(200))
    }

    @Test fun theFirstFoldSeenAfterAStopIsWhereTheHingeIsNotAMove() {
        val watch = ClosingWatch()
        watch.fold(FoldState.HalfOpened, false, 0)
        watch.stopped()
        // Shut while the screen was off; seen only on return.
        watch.fold(null, false, 60_000)
        assertFalse(watch.shut(60_000))
        watch.fold(FoldState.Flat, false, 70_000)
        watch.fold(FoldState.HalfOpened, false, 80_000)
        assertTrue("a move seen on screen still counts", watch.shut(80_100))
    }
}
