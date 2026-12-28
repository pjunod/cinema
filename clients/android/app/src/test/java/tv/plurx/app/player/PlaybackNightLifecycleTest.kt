package tv.plurx.app.player

import android.app.Application
import android.content.Context
import android.hardware.Sensor
import android.hardware.SensorManager
import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.v2.createAndroidComposeRule
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.media3.exoplayer.ExoPlayer
import androidx.navigation.NavHostController
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.rememberNavController
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.shadows.ShadowSensor
import org.robolectric.shadows.SensorEventBuilder
import tv.plurx.app.data.CloseBehaviour
import tv.plurx.app.ui.FoldAxis
import tv.plurx.app.ui.FoldState
import tv.plurx.app.ui.LocalWindowFold
import tv.plurx.app.ui.WindowFold
import java.util.concurrent.TimeUnit

/**
 * The sleep timer, listening and the bedside view through real composition,
 * navigation and the activity's lifecycle: who holds them, which player is
 * told, and what a stop, a start and the hinge do to a listen.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class PlaybackNightLifecycleTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()

    private class FakeTarget : ListenTarget {
        var listening: Boolean? = null
        var held: Boolean? = null
        override fun setListening(on: Boolean) { listening = on }
        override fun holdBackground(hold: Boolean) { held = hold }
    }

    private val flat = WindowFold(FoldState.Flat, FoldAxis.Horizontal, 0, 500, 1000, 500)
    private val armed get() = sleepTimerFor(SleepChoice.Minutes30, monotonicMs())

    @Before fun clean() {
        // A screen that is not handed on starts afresh.
        PlaybackCarry.hold()
        PlaybackCarry.release()
    }

    @After fun cleanAfter() = clean()

    // --- Who holds the carry -------------------------------------------------

    /** A player screen as the app's: it holds the carry, loading or not. */
    @Composable
    private fun PlayerRoute(loaded: Boolean) {
        HoldPlaybackCarry()
        if (loaded) SleepTimerDriver(StillTarget)
    }

    private object StillTarget : SleepTarget {
        override val positionMs = 0L
        override val durationMs = 3_600_000L
        override val playing = true
        override var volume = 1f
        override fun pause() = Unit
    }

    @Test fun aReplanKeepsTheTimerListeningAndBedside() {
        var loaded by mutableStateOf(true)
        compose.setContent { PlayerRoute(loaded) }
        compose.runOnIdle {
            PlaybackCarry.sleep = armed
            PlaybackCarry.listen = ListenReason.Asked
            PlaybackCarry.bedside = BedsideReason.Manual
            // A quality change, Retry or a new audio route: the plan is gone while it reloads.
            loaded = false
        }
        compose.waitForIdle()
        assertTrue(PlaybackCarry.sleep is SleepTimer.Armed)
        compose.runOnIdle { loaded = true }
        compose.waitForIdle()
        assertTrue(PlaybackCarry.sleep is SleepTimer.Armed)
        assertEquals(ListenReason.Asked, PlaybackCarry.listen)
        assertEquals(BedsideReason.Manual, PlaybackCarry.bedside)
    }

    private lateinit var nav: NavHostController
    private val onScreen = mutableSetOf<String>()

    /** The app's routes in miniature; a player route stays loading until told. */
    private fun routes(loadedIds: Set<String> = emptySet()) {
        compose.setContent {
            nav = rememberNavController()
            NavHost(nav, startDestination = "home") {
                composable("home") {}
                composable("detail/{id}") {}
                composable("player/{id}") { entry ->
                    val id = entry.arguments?.getString("id").orEmpty()
                    DisposableEffect(id) {
                        onScreen += id
                        onDispose { onScreen -= id }
                    }
                    PlayerRoute(id in loadedIds)
                }
            }
        }
        compose.runOnIdle { nav.navigate("player/1") }
        compose.waitForIdle()
    }

    /** What MainActivity's onPlayNext does, after PlayerScreen hands on. */
    private fun playNext(id: Int) {
        PlaybackCarry.handOn()
        nav.navigate("detail/$id") { popUpTo("home") }
        nav.navigate("player/$id")
    }

    @Test fun theNextEpisodeStillLoadingKeepsTheTimer() {
        routes(loadedIds = setOf("1"))
        compose.runOnIdle {
            PlaybackCarry.sleep = armed
            PlaybackCarry.listen = ListenReason.Closed
            playNext(2)
        }
        compose.waitForIdle()
        assertEquals("the last episode's screen has left", setOf("2"), onScreen)
        assertTrue("the next episode is still loading", PlaybackCarry.sleep is SleepTimer.Armed)
        assertEquals(ListenReason.Closed, PlaybackCarry.listen)
    }

    @Test fun leavingWhileLoadingResetsEverything() {
        routes()
        compose.runOnIdle {
            PlaybackCarry.sleep = armed
            PlaybackCarry.listen = ListenReason.Asked
            // Back from the loading screen, or from a plan that failed.
            nav.popBackStack()
        }
        compose.waitForIdle()
        assertEquals(SleepTimer.Off, PlaybackCarry.sleep)
        assertNull(PlaybackCarry.listen)
    }

    @Test fun anUnrelatedTitleStartsAfresh() {
        routes(loadedIds = setOf("1"))
        compose.runOnIdle {
            PlaybackCarry.sleep = armed
            PlaybackCarry.listen = ListenReason.Asked
            nav.navigate("player/9")
        }
        compose.waitForIdle()
        assertEquals(SleepTimer.Off, PlaybackCarry.sleep)
        assertNull(PlaybackCarry.listen)
    }

    // --- The player each effect talks to ------------------------------------

    @Composable
    private fun Night(
        target: ListenTarget,
        fold: WindowFold?,
        behaviour: CloseBehaviour = CloseBehaviour.Always,
        onNight: (FoldNight) -> Unit = {},
    ) {
        CompositionLocalProvider(LocalWindowFold provides fold) {
            val night = rememberFoldNight(target, eligible = true, coverWindow = false, pictureInPicture = false,
                behaviour = behaviour, bedsideOnTent = false)
            // As PlayerContent's own observer: the stop may be a close.
            val owner = LocalLifecycleOwner.current
            DisposableEffect(owner, night) {
                val observer = LifecycleEventObserver { _, _ ->
                    night.beforeForeground(owner.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED))
                }
                owner.lifecycle.addObserver(observer)
                onDispose { owner.lifecycle.removeObserver(observer) }
            }
            onNight(night)
        }
    }

    @Test fun aReplacedPlayerIsToldToListenAndHoldTheService() {
        val first = FakeTarget()
        val second = FakeTarget()
        var target by mutableStateOf<ListenTarget>(first)
        compose.setContent { Night(target, flat) }
        compose.runOnIdle { PlaybackCarry.listen = ListenReason.Asked }
        compose.waitForIdle()
        assertEquals(true, first.listening)
        assertEquals(true, first.held)
        // Stored AI subtitles replace the plan, and with it the controller.
        compose.runOnIdle { target = second }
        compose.waitForIdle()
        assertEquals(true, second.listening)
        assertEquals(true, second.held)
    }

    // --- Stops, starts and the hinge ----------------------------------------

    private val sensors get() = compose.activity.getSystemService(Context.SENSOR_SERVICE) as SensorManager

    private fun withHingeSensor() {
        shadowOf(sensors).addSensor(ShadowSensor.newInstance(Sensor.TYPE_HINGE_ANGLE))
    }

    private fun hinge(degrees: Float) {
        val event = SensorEventBuilder.newBuilder(sensors.getDefaultSensor(Sensor.TYPE_HINGE_ANGLE), floatArrayOf(degrees)).build()
        shadowOf(sensors).sendSensorEventToListeners(event)
        shadowOf(Looper.getMainLooper()).idle()
    }

    private fun moveTo(state: Lifecycle.State) {
        compose.activityRule.scenario.moveToState(state)
        shadowOf(Looper.getMainLooper()).idle()
    }

    /** Frames resume after a start: let the choreographer run, then settle. */
    private fun settle() {
        shadowOf(Looper.getMainLooper()).idleFor(100, TimeUnit.MILLISECONDS)
        compose.waitForIdle()
    }

    private fun closeFromFlat(target: FakeTarget) {
        compose.setContent { Night(target, flat) }
        settle()
        hinge(180f)
        hinge(5f)
        // The screen goes off 0.4 s later, before any fold change is reported.
        shadowOf(Looper.getMainLooper()).idleFor(400, TimeUnit.MILLISECONDS)
        moveTo(Lifecycle.State.CREATED)
        assertEquals(ListenReason.Closed, PlaybackCarry.listen)
        assertEquals(true, target.listening)
    }

    @Test fun reopeningAfterAClosePutsThePictureBackThoughTheFoldNeverMoved() {
        withHingeSensor()
        val target = FakeTarget()
        closeFromFlat(target)
        shadowOf(Looper.getMainLooper()).idleFor(5, TimeUnit.SECONDS)
        moveTo(Lifecycle.State.RESUMED)
        settle()
        assertEquals("on, but the hinge not read yet", ListenReason.Closed, PlaybackCarry.listen)
        hinge(180f)
        settle()
        assertNull(PlaybackCarry.listen)
        assertEquals(false, target.listening)
    }

    @Test fun lockingAnOpenPhoneThenShuttingItStartsNothing() {
        withHingeSensor()
        val target = FakeTarget()
        compose.setContent { Night(target, flat) }
        settle()
        hinge(180f)
        moveTo(Lifecycle.State.CREATED)
        shadowOf(Looper.getMainLooper()).idleFor(500, TimeUnit.MILLISECONDS)
        hinge(60f)
        hinge(5f)
        assertNull(PlaybackCarry.listen)
        assertEquals(false, target.listening)
    }

    @Test fun aScreenThatGoesOffHalfWayDownIsStillAClose() {
        withHingeSensor()
        val target = FakeTarget()
        compose.setContent { Night(target, flat) }
        settle()
        hinge(180f)
        hinge(60f)
        moveTo(Lifecycle.State.CREATED)
        shadowOf(Looper.getMainLooper()).idleFor(300, TimeUnit.MILLISECONDS)
        hinge(5f)
        assertEquals(ListenReason.Closed, PlaybackCarry.listen)
        assertEquals(true, target.listening)
    }

    @Test fun listeningLeavesNoPictureToFloat() {
        assertTrue(pictureCanFloat(imageSubtitles = false, listen = null))
        assertEquals(false, pictureCanFloat(imageSubtitles = false, listen = ListenReason.Asked))
        assertEquals(false, pictureCanFloat(imageSubtitles = false, listen = ListenReason.Closed))
        assertEquals(false, pictureCanFloat(imageSubtitles = true, listen = null))
    }

    @Test fun theBedsideViewKeepsShiftingWithNoTimer() {
        assertTrue(nightTicks(shown = true, bedsideUp = true, SleepTimer.Off))
        assertEquals(false, nightTicks(shown = true, bedsideUp = false, SleepTimer.Off))
        assertTrue(nightTicks(shown = true, bedsideUp = false, armed))
        assertEquals(false, nightTicks(shown = false, bedsideUp = false, armed))
    }

    @Test fun onTheCoverScreenWithTheHingeShutTheListenStays() {
        withHingeSensor()
        val target = FakeTarget()
        closeFromFlat(target)
        shadowOf(Looper.getMainLooper()).idleFor(5, TimeUnit.SECONDS)
        // On again with the hinge shut; the fold last seen is still the stale flat one.
        moveTo(Lifecycle.State.RESUMED)
        settle()
        assertEquals("no reading yet", ListenReason.Closed, PlaybackCarry.listen)
        hinge(0f)
        settle()
        assertEquals(ListenReason.Closed, PlaybackCarry.listen)
        assertEquals(true, target.listening)
    }

    @Test fun aListenTheViewerAskedForOutlivesReopening() {
        withHingeSensor()
        val target = FakeTarget()
        compose.setContent { Night(target, flat) }
        compose.runOnIdle { PlaybackCarry.listen = ListenReason.Asked }
        settle()
        moveTo(Lifecycle.State.CREATED)
        moveTo(Lifecycle.State.RESUMED)
        hinge(180f)
        settle()
        assertEquals(ListenReason.Asked, PlaybackCarry.listen)
    }

    @Test fun withoutASensorAFoldInTheWindowAfterTheStartIsOpen() {
        val target = FakeTarget()
        compose.setContent { Night(target, flat) }
        settle()
        moveTo(Lifecycle.State.CREATED)
        // A close the window saw before the stop, as the cover screen's would be.
        PlaybackCarry.listen = ListenReason.Closed
        moveTo(Lifecycle.State.RESUMED)
        settle()
        assertNull(PlaybackCarry.listen)
    }

    @Test fun aFoldThatMovedWhileStoppedIsNotACloseOnReturn() {
        val target = FakeTarget()
        val tabletop = flat.copy(state = FoldState.HalfOpened)
        var fold by mutableStateOf<WindowFold?>(tabletop)
        compose.setContent { Night(target, fold) }
        settle()
        // Locked in tabletop: not a close.
        moveTo(Lifecycle.State.CREATED)
        assertNull(PlaybackCarry.listen)
        // Shut while the screen was off, and woken on the cover screen much later.
        fold = null
        shadowOf(Looper.getMainLooper()).idleFor(30, TimeUnit.SECONDS)
        moveTo(Lifecycle.State.RESUMED)
        settle()
        assertNull(PlaybackCarry.listen)
        assertFalse(target.listening == true)
    }

    // --- The downloads player's owner pause ---------------------------------

    @Test fun aStoppedDownloadStaysPausedWhenTheNotificationAsksToPlay() {
        val player = ExoPlayer.Builder(compose.activity).setLooper(Looper.getMainLooper()).build()
        val owner = DownloadOwnerPause(player)
        try {
            player.playWhenReady = true
            owner.started = false
            assertFalse("Home: paused", player.playWhenReady)
            player.play()
            assertFalse("the notification's Play keeps the owner pause", player.playWhenReady)
            owner.started = true
            assertTrue("back on screen: playing as wished", player.playWhenReady)

            player.pause()
            owner.started = false
            player.play()
            assertFalse("a paused video asked to play while stopped stays silent", player.playWhenReady)
            owner.started = true
            assertTrue("and plays on return, as the library player does", player.playWhenReady)

            owner.listening = true
            owner.started = false
            assertTrue("listening, the sound goes on", player.playWhenReady)
            owner.listening = false
            assertFalse("listening ended while stopped: paused", player.playWhenReady)
        } finally {
            owner.release()
            player.release()
        }
    }
}
