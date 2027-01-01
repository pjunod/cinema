package tv.plurx.app.setupcheck

import android.app.Application
import android.content.Context
import androidx.activity.ComponentActivity
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.test.assertHeightIsAtLeast
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onLast
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.media3.exoplayer.ExoPlayer
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import tv.plurx.app.data.DeviceCaps
import tv.plurx.app.data.SettingsStore
import tv.plurx.app.ui.EncoreTvRig

/** Settings → Help → Setup check, by remote and by finger, with a clip that plays nothing. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class SetupCheckScreenTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }
    private val store get() = SettingsStore(ApplicationProvider.getApplicationContext())
    private val runs = mutableListOf<FakeRun>()
    private var left = 0
    private var caps: DeviceCaps? = setupCaps()

    private class FakeRun(val check: SetupCheck) : SetupClipRun {
        override val player: ExoPlayer? = null
        override var playing by mutableStateOf(true)
        override var end: ClipEnd? by mutableStateOf(null)
        var released = 0
        override fun togglePlay() { playing = !playing }
        override suspend fun sample() = Unit
        override fun release() { released++ }
    }

    private val source = object : SetupSource {
        override suspend fun caps(context: Context) = this@SetupCheckScreenTest.caps
        override suspend fun device(context: Context) = DeviceReadings(SettingReading.Value(2), SettingReading.Unreadable, SettingReading.TooOld("14"))
        override fun play(context: Context, check: SetupCheck): SetupClipRun = FakeRun(check).also { runs += it }
    }

    // The store outlives a test's application, as one process has one.
    @Before fun noAnswersYet() = runBlocking { store.changeSetupCheckResults { SetupResults().toStorage() } }

    private fun open(touch: Boolean = false, encore: Boolean = true) {
        rig.host(encore, touch) { SetupCheckScreen({ left++ }, source) }
        rig.await("Match content frame rate")
    }

    private fun kept() = runBlocking { SetupResults.fromStorage(store.setupCheckResults.first()) }

    private fun finish(end: ClipEnd = ClipEnd.Played(listOf(SetupObserved("Sound decoder", "c2.test.flac"), SetupObserved("What each speaker played", null, "No app can see this.")))) {
        compose.runOnIdle { runs.last().end = end }
        rig.settle()
    }

    @Test fun theRemoteArrivesOnTheFirstCheckAndBackReturnsToTheOneOpened() {
        open()
        assertTrue(rig.focused, rig.focused.startsWith("Stereo"))
        rig.press(Key.DirectionDown)
        rig.press(Key.DirectionCenter)
        assertEquals("Play", rig.focused)
        assertTrue(rig.shows("Start at low volume"))
        rig.pressBack()
        assertTrue(rig.focused, rig.focused.startsWith("Surround · E-AC-3"))
        assertEquals(0, left)
    }

    @Test fun nothingPlaysWithoutAPressOnPlay() {
        open()
        rig.press(Key.DirectionCenter)
        rig.press(Key.DirectionRight)
        assertEquals("Next check", rig.focused)
        rig.press(Key.DirectionCenter)
        rig.press(Key.DirectionLeft)
        compose.mainClock.advanceTimeBy(60_000)
        rig.settle()
        assertTrue("opening checks and waiting plays nothing", runs.isEmpty())
        rig.press(Key.DirectionCenter)
        assertEquals(listOf(SetupCheck.Surround), runs.map { it.check })
    }

    @Test fun anAnswerIsKeptBesideWhatTheDeviceReported() {
        open()
        rig.press(Key.DirectionCenter, 2)
        assertNull("a clip alone is no answer", kept()[SetupCheck.Stereo])
        finish()
        assertEquals(1, runs.single().released)
        assertEquals("Not sure", rig.focused)
        assertNull("nor is what the device reported", kept()[SetupCheck.Stereo])
        rig.press(Key.DirectionRight)
        assertEquals("Missing or swapped sound", rig.focused)
        rig.press(Key.DirectionCenter)
        rig.await("What this device reported during that clip")
        assertEquals("Next check", rig.focused)
        assertTrue(rig.shows(SetupCheck.Stereo.advice))
        assertTrue(rig.shows("c2.test.flac"))
        assertTrue(rig.shows("No app can see this."))
        assertEquals(SetupAnswer.Wrong, kept()[SetupCheck.Stereo]!!.answer)
        rig.pressBack()
        assertTrue(rig.focused, rig.focused.endsWith("Something was wrong"))
        assertTrue(rig.shows("1 of 8 answered: 1 with something wrong"))
        // Again, and better.
        rig.press(Key.DirectionCenter)
        assertEquals("Play again", rig.focused)
        rig.press(Key.DirectionCenter)
        finish()
        rig.press(Key.DirectionLeft)
        rig.press(Key.DirectionCenter)
        // The first answer stands until the second is saved, so "Your answer" is already there.
        rig.await(SetupCheck.Stereo.expected)
        assertFalse(rig.shows(SetupCheck.Stereo.advice))
        assertEquals(SetupAnswer.Expected, kept()[SetupCheck.Stereo]!!.answer)
    }

    @Test fun backLeavesTheClipAndLetsItGo() {
        open()
        rig.press(Key.DirectionCenter, 2)
        rig.press(Key.DirectionDown)
        assertEquals("Pause", rig.focused)
        rig.press(Key.DirectionCenter)
        assertFalse(runs.single().playing)
        assertEquals("Resume", rig.focused)
        rig.pressBack()
        assertFalse("the buttons go first", rig.shows("Resume"))
        assertEquals(0, runs.single().released)
        rig.pressBack()
        assertEquals(1, runs.single().released)
        assertEquals("Play", rig.focused)
        assertNull(kept()[SetupCheck.Stereo])
        assertEquals(0, left)
    }

    @Test fun aClipStopsWhenTheAppGoesAwayAndDoesNotStartAgain() {
        open()
        rig.press(Key.DirectionCenter, 2)
        compose.activityRule.scenario.moveToState(Lifecycle.State.CREATED)
        assertEquals(1, runs.single().released)
        compose.activityRule.scenario.moveToState(Lifecycle.State.RESUMED)
        rig.await("Start at low volume")
        assertEquals(1, runs.size)
    }

    @Test fun leavingThePageReleasesTheClip() {
        open()
        rig.press(Key.DirectionCenter, 2)
        compose.runOnIdle { rig.nav.navigate("detail") }
        rig.settle()
        assertEquals(1, runs.single().released)
    }

    @Test fun aFailedClipIsSaidAndNotAskedAbout() {
        open()
        rig.press(Key.DirectionCenter, 2)
        finish(ClipEnd.Failed("The sound output changed during the clip."))
        assertTrue(rig.shows("The sound output changed during the clip."))
        assertFalse(rig.shows("What did you hear?"))
        assertEquals("Play again", rig.focused)
    }

    @Test fun aClipThisDeviceCannotPlayIsListedAndExplained() {
        caps = setupCaps(sinks = listOf(sink("flac", 8)))
        open()
        rig.press(Key.DirectionDown)
        assertTrue(rig.focused, rig.focused.endsWith("Not supported here"))
        rig.press(Key.DirectionCenter)
        assertTrue(rig.shows("no E-AC-3 decoder"))
        assertFalse(rig.shows("Play"))
        assertEquals("Next check", rig.focused)
    }

    @Test fun thisDeviceSaysWhatItCouldNotRead() {
        caps = null
        open()
        assertTrue(rig.shows("Always"))
        assertTrue(rig.shows(UNREADABLE))
        assertTrue(rig.shows("Cannot be read before Android 14"))
        assertFalse("a probe that failed rules nothing out", rig.shows("Not supported here"))
    }

    @Test fun theOtherTelevisionLayoutsHaveThePageToo() {
        open(encore = false)
        assertTrue(rig.focused, rig.focused.startsWith("Stereo"))
        rig.press(Key.DirectionCenter)
        assertEquals("Play", rig.focused)
    }

    @Test @Config(qualifiers = "w412dp-h892dp-port-xhdpi") fun aPhoneDoesItByFinger() {
        open(touch = true)
        rig.tap("Stereo · FLAC")
        assertTrue(runs.isEmpty())
        compose.onAllNodes(hasText("Play") and hasClickAction()).onLast().assertHeightIsAtLeast(48.dp)
        rig.tap("Play")
        assertTrue("Stop is there from the start of a sound", rig.shows("Stop"))
        rig.tap("Stop")
        assertEquals(1, runs.single().released)
        rig.tap("Play")
        finish()
        rig.tap("Heard left, then right")
        rig.await("Your answer")
        assertEquals(SetupAnswer.Expected, kept()[SetupCheck.Stereo]!!.answer)
        rig.tap("Back")
        assertTrue(rig.shows("As expected"))
        rig.tap("Back")
        assertEquals(1, left)
    }

    @Test @Config(qualifiers = "w412dp-h892dp-port-xhdpi") fun aTouchBringsUpTheButtonsOverAPictureAndTheyGoAgain() {
        open(touch = true)
        rig.tap("SDR · colour and alignment")
        rig.tap("Play")
        assertFalse("nothing over the picture", rig.shows("Stop"))
        rig.press(Key.MediaPlayPause)
        assertFalse(runs.single().playing)
        rig.press(Key.MediaPlayPause)
        assertTrue(runs.single().playing)
        compose.mainClock.advanceTimeBy(5_000)
        rig.settle()
        assertFalse(rig.shows("Stop"))
    }
}
