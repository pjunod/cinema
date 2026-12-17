package tv.plurx.app.ui

import android.content.Context
import android.content.pm.PackageManager
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.os.Build
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext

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
 * Degrees, 0 shut and 180 flat, or null when the sensor is absent or silent.
 * [onReading] hears every reading as it arrives, before any recomposition.
 */
@Composable
fun rememberHingeAngle(active: Boolean, onReading: (Float?) -> Unit = {}): Float? {
    val context = LocalContext.current
    var angle by remember { mutableStateOf<Float?>(null) }
    DisposableEffect(context, active) {
        val manager = context.getSystemService(Context.SENSOR_SERVICE) as? SensorManager
        val sensor = if (active && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            manager?.getDefaultSensor(Sensor.TYPE_HINGE_ANGLE)
        } else null
        val listener = object : SensorEventListener {
            override fun onSensorChanged(event: SensorEvent) {
                angle = event.values.firstOrNull()
                onReading(angle)
            }

            override fun onAccuracyChanged(sensor: Sensor?, accuracy: Int) = Unit
        }
        if (sensor != null) manager?.registerListener(listener, sensor, SensorManager.SENSOR_DELAY_NORMAL)
        onDispose {
            if (sensor != null) manager?.unregisterListener(listener)
            angle = null
            onReading(null)
        }
    }
    return angle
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
    private var lastAngle: Float? = null
    private var foldTowardShutAtMs: Long? = null
    private var angleShutAtMs: Long? = null

    /** Every fold the window reports; [pictureInPicture] readings say nothing about the hinge. */
    fun fold(state: FoldState?, pictureInPicture: Boolean, nowMs: Long) {
        if (pictureInPicture) return
        val previous = lastFold
        lastFold = state
        if (previous == FoldState.Flat && state == FoldState.HalfOpened ||
            previous == FoldState.HalfOpened && state == null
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

    fun shut(nowMs: Long): Boolean {
        angleShutAtMs?.let { if (nowMs - it in 0..ClosingWindowMs) return true }
        val at = foldTowardShutAtMs ?: return false
        // A sensor that lags the stop may still read the hinge half way down;
        // one that reads it well open says this was not a close.
        val angle = lastAngle
        return nowMs - at in 0..ClosingWindowMs && (angle == null || angle < ClosingMaxAngle)
    }
}
