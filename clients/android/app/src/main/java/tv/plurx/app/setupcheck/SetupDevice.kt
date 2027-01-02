package tv.plurx.app.setupcheck

import android.content.Context
import android.hardware.display.DisplayManager
import android.hardware.display.HdrConversionMode
import android.media.AudioManager
import android.os.Build
import android.view.Display
import tv.plurx.app.data.Caps
import kotlin.math.abs

/** A system setting as this device answered. Nothing here writes one. */
internal sealed interface SettingReading {
    data class Value(val value: Int) : SettingReading
    /** Asked for, and not answered. */
    data object Unreadable : SettingReading
    /** This version of Android has no way to ask. [since] is the first that does. */
    data class TooOld(val since: String) : SettingReading
}

/** What "This device" is drawn from. */
internal data class DeviceReadings(
    val frameRate: SettingReading,
    val surround: SettingReading,
    val hdrConversion: SettingReading,
    /** `HdrConversionMode.getPreferredHdrOutputType`, for a device that converts everything to one kind. */
    val hdrOutput: Int? = null,
    val hdrTypes: Set<Int> = emptySet(),
    val mode: DisplayModeFact? = null,
    /** The rates the screen offers at the size it is in now. */
    val rates: List<Float> = emptyList(),
)

/** One row of "This device". */
internal data class DeviceFact(
    val label: String,
    val value: String,
    /** What the value means for films, when it matters. */
    val note: String? = null,
    /** Where to change it, in words. */
    val change: String? = null,
)

internal const val UNREADABLE = "This device does not let Cinema read it"

/** [television] decides the advice: a phone has none of these switches in a place that can be named. */
internal fun deviceFacts(readings: DeviceReadings, television: Boolean): List<DeviceFact> {
    fun path(words: String) = "To change it: $words Makers move and rename these.".takeIf { television }
    val rate = (readings.frameRate as? SettingReading.Value)?.value
    val surround = (readings.surround as? SettingReading.Value)?.value
    val conversion = (readings.hdrConversion as? SettingReading.Value)?.value
    return listOf(
        DeviceFact(
            "Match content frame rate",
            words(readings.frameRate) {
                when (it) {
                    DisplayManager.MATCH_CONTENT_FRAMERATE_NEVER -> "Never"
                    DisplayManager.MATCH_CONTENT_FRAMERATE_SEAMLESSS_ONLY -> "Only when the screen can change without going black"
                    DisplayManager.MATCH_CONTENT_FRAMERATE_ALWAYS -> "Always"
                    else -> null
                }
            },
            "With this off, films can stutter in slow camera moves.".takeIf { rate == DisplayManager.MATCH_CONTENT_FRAMERATE_NEVER },
            path("Settings, Display & Sound, Match content frame rate. On some devices it is under Advanced display settings."),
        ),
        DeviceFact(
            "Surround sound",
            words(readings.surround) {
                when (it) {
                    AudioManager.ENCODED_SURROUND_OUTPUT_AUTO -> "Automatic: what the TV or receiver reports"
                    AudioManager.ENCODED_SURROUND_OUTPUT_NEVER -> "Off: never sent encoded"
                    AudioManager.ENCODED_SURROUND_OUTPUT_ALWAYS -> "Always: every format, reported or not"
                    AudioManager.ENCODED_SURROUND_OUTPUT_MANUAL -> "Formats chosen by hand"
                    else -> null
                }
            },
            when (surround) {
                AudioManager.ENCODED_SURROUND_OUTPUT_NEVER -> "A receiver gets decoded sound only, so it cannot decode Dolby or DTS itself."
                AudioManager.ENCODED_SURROUND_OUTPUT_ALWAYS -> "A format the receiver cannot decode may play as silence."
                else -> null
            },
            path("Settings, Display & Sound, Advanced sound settings, Surround sound or Select formats."),
        ),
        DeviceFact(
            "HDR conversion",
            words(readings.hdrConversion) {
                when (it) {
                    HdrConversionMode.HDR_CONVERSION_UNSUPPORTED -> "This device has no such setting"
                    HdrConversionMode.HDR_CONVERSION_PASSTHROUGH -> "Off: sent in the film's own format"
                    HdrConversionMode.HDR_CONVERSION_SYSTEM -> "Chosen by this device"
                    HdrConversionMode.HDR_CONVERSION_FORCE ->
                        "Everything becomes " + (readings.hdrOutput?.takeIf { type -> type > 0 }?.let { type -> hdrTypeNames(setOf(type)) } ?: "SDR")
                    else -> null
                }
            },
            "The TV gets this format whatever the film is.".takeIf { conversion == HdrConversionMode.HDR_CONVERSION_FORCE },
            path("Settings, Display & Sound, Advanced display settings, Dynamic range or HDR format.")
                .takeUnless { conversion == HdrConversionMode.HDR_CONVERSION_UNSUPPORTED },
        ),
        DeviceFact(
            "HDR the screen says it takes", hdrTypeNames(readings.hdrTypes),
            "If the TV has HDR, turn it on for this HDMI input in the TV's own settings.".takeIf { television && readings.hdrTypes.isEmpty() },
        ),
        DeviceFact("Screen mode now", readings.mode?.toString() ?: UNREADABLE),
        DeviceFact(
            "Refresh rates at this size",
            if (readings.rates.isEmpty()) UNREADABLE else readings.rates.joinToString(", ") { hertzLabel(it) } + " Hz",
            "None of them is a multiple of 24, so films at 24 frames a second cannot be matched at this size."
                .takeIf { television && readings.rates.isNotEmpty() && readings.rates.none(::fitsFilm) },
        ),
    )
}

private fun words(reading: SettingReading, name: (Int) -> String?): String = when (reading) {
    is SettingReading.Value -> name(reading.value) ?: UNREADABLE
    SettingReading.Unreadable -> UNREADABLE
    is SettingReading.TooOld -> "Cannot be read before Android ${reading.since}"
}

/** Whether 24 or 23.976 frames a second fit [hertz] a whole number of times. */
internal fun fitsFilm(hertz: Float): Boolean = listOf(24.0, 24_000.0 / 1001).any { film ->
    val times = Math.round(hertz / film)
    times >= 1 && abs(hertz - times * film) < 0.01 * times
}

/** Asks the platform, which answers over binder: not for the main thread. */
internal fun readDevice(context: Context): DeviceReadings {
    val displays = context.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager
    val sound = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
    val conversion = if (Build.VERSION.SDK_INT >= 34) runCatching { displays?.hdrConversionMode }.getOrNull() else null
    val display = Caps.currentDisplay(context)
    val mode = runCatching { display?.mode }.getOrNull()
    return DeviceReadings(
        frameRate = if (Build.VERSION.SDK_INT >= 31) reading { displays?.matchContentFrameRateUserPreference } else SettingReading.TooOld("12"),
        surround = if (Build.VERSION.SDK_INT >= 31) reading { sound?.encodedSurroundMode } else SettingReading.TooOld("12"),
        hdrConversion = if (Build.VERSION.SDK_INT >= 34) reading { conversion?.conversionMode } else SettingReading.TooOld("14"),
        hdrOutput = if (Build.VERSION.SDK_INT >= 34 && conversion?.conversionMode == HdrConversionMode.HDR_CONVERSION_FORCE) {
            runCatching { conversion.preferredHdrOutputType }.getOrNull()
        } else null,
        hdrTypes = Caps.displayHdrTypes(context),
        mode = mode?.fact(),
        rates = runCatching {
            display?.supportedModes.orEmpty()
                .filter { it.physicalWidth == mode?.physicalWidth && it.physicalHeight == mode.physicalHeight }
                .map { it.refreshRate }.distinctBy(::hertzLabel).sorted()
        }.getOrDefault(emptyList()),
    )
}

private inline fun reading(ask: () -> Int?): SettingReading =
    runCatching(ask).getOrNull()?.let(SettingReading::Value) ?: SettingReading.Unreadable

internal fun Display.Mode.fact() = DisplayModeFact(physicalWidth, physicalHeight, refreshRate)
