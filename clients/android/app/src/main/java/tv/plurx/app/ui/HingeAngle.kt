package tv.plurx.app.ui

import android.content.Context
import android.content.pm.PackageManager
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.os.Build
import androidx.compose.runtime.Composable
import android.os.Handler
import android.os.Looper
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner

/*
 * The hinge's angle, read in one place beside the fold (WindowFold.kt) and
 * only while something needs it (docs/clients/ANDROID-FOLDABLES.md, "Bedside
 * view" and "Close it and keep listening").
 *
 * WindowManager says how the hinge divides a window, and a cover screen has
 * no hinge in it at all. Whether a phone stands propped like a tent on its
 * cover screen, or has just been shut, only the public hinge-angle sensor
 * (API 30, no permission) can tell. Many devices lack it or never report:
 * then every decision here falls back to the window alone, and nothing breaks.
 */

/**
 * Reads the hinge in degrees, 0 shut and 180 flat, into [onReading] as each
 * reading arrives, and null when the sensor stops. Read only while [active]
 * and the screen is started, and for [ClosingWindowMs] after it stops, so a
 * close the sensor reports just after the screen goes off is still heard.
 * Nothing here is state: a reading recomposes nothing by itself.
 *
 * Returns whether a sensor is read at all; without one, every decision
 * falls back to the window alone.
 */
@Composable
fun rememberHingeReader(active: Boolean, onReading: (Float?) -> Unit): Boolean {
    val context = LocalContext.current
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val current by rememberUpdatedState(onReading)
    val manager = remember(context) { context.getSystemService(Context.SENSOR_SERVICE) as? SensorManager }
    val sensor = remember(manager, active) {
        if (active && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) manager?.getDefaultSensor(Sensor.TYPE_HINGE_ANGLE) else null
    }
    DisposableEffect(manager, sensor, lifecycle) {
        if (manager == null || sensor == null) return@DisposableEffect onDispose {}
        val handler = Handler(Looper.getMainLooper())
        var registered = false
        val listener = object : SensorEventListener {
            override fun onSensorChanged(event: SensorEvent) {
                current(event.values.firstOrNull())
            }

            override fun onAccuracyChanged(sensor: Sensor?, accuracy: Int) = Unit
        }
        fun register() {
            if (registered) return
            registered = manager.registerListener(listener, sensor, SensorManager.SENSOR_DELAY_NORMAL)
        }
        val unregister = Runnable {
            if (registered) {
                manager.unregisterListener(listener)
                registered = false
                current(null)
            }
        }
        val observer = LifecycleEventObserver { _, event ->
            when (event) {
                Lifecycle.Event.ON_START -> {
                    handler.removeCallbacks(unregister)
                    register()
                }
                Lifecycle.Event.ON_STOP -> handler.postDelayed(unregister, ClosingWindowMs)
                else -> Unit
            }
        }
        lifecycle.addObserver(observer)
        onDispose {
            lifecycle.removeObserver(observer)
            handler.removeCallbacks(unregister)
            unregister.run()
        }
    }
    return sensor != null
}

/** Set once a window has reported a fold in this process. */
internal object FoldSeen {
    @Volatile var seen = false
}

/** Whether this device folds: it says it has a hinge sensor, or a fold has been seen. */
fun hasHinge(context: Context): Boolean =
    FoldSeen.seen || Build.VERSION.SDK_INT >= Build.VERSION_CODES.R &&
        context.packageManager.hasSystemFeature(PackageManager.FEATURE_SENSOR_HINGE_ANGLE)

internal const val TentEnterMin = 30f
internal const val TentEnterMax = 150f
internal const val TentLeaveMin = 25f
internal const val TentLeaveMax = 160f

/**
 * Propped like a tent: a cover-sized window with no fold in it while the
 * hinge is partly open. Entered between [TentEnterMin] and [TentEnterMax]
 * and left outside [TentLeaveMin]..[TentLeaveMax], so a hand resting on the
 * phone does not flicker it. No reading, no tent.
 */
internal fun proppedLikeTent(wasPropped: Boolean, angle: Float?, coverWindow: Boolean, foldInWindow: Boolean): Boolean {
    if (!coverWindow || foldInWindow || angle == null) return false
    return if (wasPropped) angle in TentLeaveMin..TentLeaveMax else angle in TentEnterMin..TentEnterMax
}

/** At or under this the hinge is shut. */
internal const val ClosedAngle = 10f

/** Above this a hinge reading rules a close out. */
internal const val ClosingMaxAngle = 90f

/** How soon after the hinge shuts (or the fold moves toward shut) a stop still counts as closing. */
internal const val ClosingWindowMs = 1_500L

/**
 * Whether the phone was just shut, as opposed to locked or left.
 *
 * Closing is a movement, so only a change counts: the hinge reading falling
 * to [ClosedAngle], or without a reading the fold moving toward shut (flat to
 * half open, or half open to gone), within [ClosingWindowMs] of the moment
 * asked about (the activity stopping, or the window leaving the inner
 * screen). Home, or the lock button with the phone open or already shut,
 * moves nothing and is never closing.
 */
internal class ClosingWatch {
    private var lastFold: FoldState? = null
    private var foldKnown = false
    private var lastAngle: Float? = null
    private var foldTowardShutAtMs: Long? = null
    private var angleShutAtMs: Long? = null

    /** The hinge's last reading while the sensor is read, or null. */
    val angle: Float? get() = lastAngle

    /**
     * Every fold the window reports, when it is seen; [pictureInPicture]
     * readings say nothing about the hinge. The first fold seen after a stop
     * only says where the hinge is: it may have moved at any time since.
     */
    fun fold(state: FoldState?, pictureInPicture: Boolean, nowMs: Long) {
        if (pictureInPicture) return
        val previous = lastFold
        val known = foldKnown
        lastFold = state
        foldKnown = true
        if (known && (previous == FoldState.Flat && state == FoldState.HalfOpened ||
                previous == FoldState.HalfOpened && state == null)
        ) foldTowardShutAtMs = nowMs
    }

    /** Every hinge reading, straight from the sensor. */
    fun angle(degrees: Float, nowMs: Long) {
        val previous = lastAngle
        lastAngle = degrees
        if (previous != null && previous > ClosedAngle && degrees <= ClosedAngle) angleShutAtMs = nowMs
    }

    /** The sensor stopped: its last reading says nothing about what comes next. */
    fun angleGone() {
        lastAngle = null
    }

    /**
     * The activity stopped and was asked about: what moved before is spent,
     * and the window's fold is not seen again until the activity is back.
     */
    fun stopped() {
        foldKnown = false
        foldTowardShutAtMs = null
        angleShutAtMs = null
    }

    fun shut(nowMs: Long): Boolean {
        angleShutAtMs?.let { if (nowMs - it in 0..ClosingWindowMs) return true }
        val at = foldTowardShutAtMs ?: return false
        // A sensor that lags the stop may still read the hinge half way down;
        // one that reads it well open says this was not a close.
        val angle = lastAngle
        return nowMs - at in 0..ClosingWindowMs && (angle == null || angle < ClosingMaxAngle)
    }
}
