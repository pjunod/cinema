package tv.plurx.app.setupcheck

import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.MapSerializer
import kotlinx.serialization.builtins.serializer
import kotlinx.serialization.json.Json
import tv.plurx.app.data.DeviceCaps

/*
 * Settings → Help → Setup check: short local clips, a question after each, and
 * what this device reported while it played. The Linux player's Cinema Setup
 * (clients/linux-player/plurx_player/setup_check.py) is its counterpart, and
 * the clips are that folder's, packaged by build.gradle.kts.
 *
 * What the viewer saw or heard and what the device reported are two things
 * and stay two things: only an answer says that a check went well.
 */

/** What a clip needs from this device before it can say anything. */
internal enum class ClipNeeds { Flac, Eac3, Hevc10, DolbyVision7 }

internal enum class SetupCheck(
    /** The stored name; never reuse one for another clip. */
    val id: String,
    /** The clip among the app's assets. */
    val clip: String,
    val label: String,
    val cue: String,
    /** The two answers that are not "Not sure". */
    val expected: String,
    val wrong: String,
    val advice: String,
    val needs: ClipNeeds,
    /** Sound channels in the clip; 0 for a silent picture. */
    val channels: Int = 0,
) {
    Stereo(
        "stereo", "stereo.flac", "Stereo · FLAC",
        "After three quiet seconds, listen for a chime from the left, then one from the right.",
        "Heard left, then right", "Missing or swapped sound",
        "Check that the TV or receiver is on the right sound output, that nothing is muted, and the left and right balance.",
        ClipNeeds.Flac, 2,
    ),
    Surround(
        "eac3-51", "surround.m4a", "Surround · E-AC-3 5.1",
        "After three quiet seconds, listen clockwise from the front left: left, centre, right, right surround, left surround, then low bass. This clip has no Atmos objects.",
        "Heard all six in order", "Missing, mixed or misplaced sound",
        "Check the receiver's input and speaker layout, and the surround sound setting under This device. Play the stereo check to see whether any sound gets through.",
        ClipNeeds.Eac3, 6,
    ),
    Flac51(
        "flac-51", "six.flac", "Surround · FLAC 5.1",
        "After three quiet seconds, listen for left, centre, right, right surround, left surround, then low bass.",
        "Heard all six in order", "Missing, mixed or misplaced sound",
        "Check that the TV or receiver takes six channels of PCM sound. Many TVs pass only two on to a receiver; one connected straight to this device may take more.",
        ClipNeeds.Flac, 6,
    ),
    Flac71(
        "flac-71", "eight.flac", "Surround · FLAC 7.1",
        "After three quiet seconds, listen for left, centre, right, right side, right rear, left rear, left side, then low bass.",
        "Heard all eight in order", "Missing, mixed or misplaced sound",
        "Check which speakers the receiver uses for side and rear, then play the 5.1 check.",
        ClipNeeds.Flac, 8,
    ),
    Levels(
        "sdr-levels", "levels.mp4", "SDR · black, ramp and white",
        "Look for six steps out of black above a smooth ramp, and six steps up to white below it.",
        "Saw the steps and a smooth ramp", "Merged steps or banding",
        "Set the same video range (limited or full) on this device and on the TV. Turn off dynamic contrast on the TV and play it again.",
        ClipNeeds.Hevc10,
    ),
    Alignment(
        "sdr-alignment", "alignment.mp4", "SDR · colour and alignment",
        "Look for red, green and blue from left to right. Check for square cells and all four white edges.",
        "Saw the right colours and edges", "Tint, distortion or missing edges",
        "Turn off overscan on the TV (often called Just scan or Screen fit) and check its picture size setting.",
        ClipNeeds.Hevc10,
    ),
    Peak(
        "pq-windows", "peak.mp4", "HDR · PQ grey windows",
        "Look for six separate grey windows, made at 100, 200, 400, 600, 1000 and 2000 nits. A TV that cannot get that bright may merge the last ones. Your eyes cannot measure brightness; only a meter can.",
        "Saw six windows", "Some windows merged",
        "Check that HDR is on for this HDMI input and which picture mode the TV uses for HDR. Merged bright windows can also be the limit of the TV.",
        ClipNeeds.Hevc10,
    ),
    Residual(
        "dv7-layer", "residual.mp4", "Dolby Vision · full enhancement layer",
        "Look for a bright plus on grey. The base picture is flat; only the enhancement layer has the plus. Ignore the Dolby Vision badge on the TV.",
        "Saw the plus", "No plus visible",
        "The enhancement layer did not reach the screen, whatever the TV's badge says. Films that have one may play here without that layer's detail.",
        ClipNeeds.DolbyVision7,
    );

    val sound: Boolean get() = channels > 0

    companion object {
        fun of(id: String?): SetupCheck? = entries.firstOrNull { it.id == id }
    }
}

/** Said with every sound check, before Play. */
internal const val LOW_VOLUME = "Start at low volume. The clip plays a chime from each speaker."

/** Whether this device can play a clip, by the same probe Cinema plans films with. */
internal sealed interface ClipSupport {
    /** [note] is what the probe says may change what is seen or heard. */
    data class Plays(val note: String? = null) : ClipSupport
    data class NotHere(val reason: String) : ClipSupport
}

/** [refused] are the formats the sound output refused lately, which [caps] therefore leaves out. */
internal fun clipSupport(check: SetupCheck, caps: DeviceCaps, refused: Set<String> = emptySet()): ClipSupport {
    val hevc = caps.video.filter { it.codec == "hevc" }
    fun sound(codec: String, name: String): ClipSupport {
        // Playing it is how the viewer finds out whether it still refuses.
        if (codec in refused) return ClipSupport.Plays("The sound output refused $name a short while ago, so Cinema converts it for now.")
        val sink = caps.audio_sinks.firstOrNull { it.codec == codec }
            ?: return ClipSupport.NotHere("This device has no $name decoder, and the sound output does not take it either.")
        // Null is a decoder that did not say, not one that refuses.
        val decodes = sink.evidence?.decode_max_channels
        if (!sink.passthrough && decodes != null && decodes < check.channels) {
            return ClipSupport.NotHere("The $name decoder on this device takes $decodes channels. This clip has ${check.channels}.")
        }
        return ClipSupport.Plays(
            if (sink.max_channels >= check.channels) null
            else "Cinema counts on ${sink.max_channels} channels on this sound output, so several of the chimes may come from the same speaker.",
        )
    }
    return when (check.needs) {
        ClipNeeds.Flac -> sound("flac", "FLAC")
        ClipNeeds.Eac3 -> sound("eac3", "E-AC-3")
        ClipNeeds.Hevc10 -> when {
            // An entry with no profile says nothing about its depth.
            hevc.none { it.profiles.isEmpty() || "main10" in it.profiles } -> ClipSupport.NotHere("This device has no 10-bit HEVC decoder.")
            check == SetupCheck.Peak && !caps.display.hdr ->
                ClipSupport.Plays("This screen reports no HDR, so the windows are squeezed into its normal range and some may merge.")
            else -> ClipSupport.Plays()
        }
        ClipNeeds.DolbyVision7 ->
            if (hevc.any { 7 in it.dv_profiles.orEmpty() }) ClipSupport.Plays()
            else ClipSupport.NotHere(
                if (caps.display.dolby_vision) "This device has no decoder that takes Dolby Vision Profile 7."
                else "This screen does not report Dolby Vision, so Cinema does not play Profile 7 on it.",
            )
    }
}

/** What the viewer said. Nothing else in this file can say it for them. */
@Serializable
internal enum class SetupAnswer { Expected, Wrong, NotSure }

/** One thing about a clip as the device reported it. A null [value] was not reported or cannot be seen, and [note] says which. */
@Serializable
internal data class SetupObserved(val label: String, val value: String? = null, val note: String? = null)

/** The last answer to a check, beside what the device reported during that same clip. */
@Serializable
internal data class SetupResult(val answer: SetupAnswer, val observed: List<SetupObserved> = emptyList(), val atMs: Long = 0)

/** The answers this device keeps, by [SetupCheck.id]. */
internal data class SetupResults(private val byId: Map<String, SetupResult> = emptyMap()) {
    operator fun get(check: SetupCheck): SetupResult? = byId[check.id]

    /** A check done again replaces its own answer and no other. */
    fun with(check: SetupCheck, result: SetupResult) = SetupResults(byId + (check.id to result))

    fun toStorage(): String = JSON.encodeToString(FORMAT, byId)

    companion object {
        private val JSON = Json { ignoreUnknownKeys = true }
        private val FORMAT = MapSerializer(String.serializer(), SetupResult.serializer())

        /** What cannot be read is no answer. */
        fun fromStorage(stored: String?): SetupResults =
            stored?.let { runCatching { SetupResults(JSON.decodeFromString(FORMAT, it)) }.getOrNull() } ?: SetupResults()
    }
}

/** The answer in the page's words. */
internal val SetupAnswer.label: String
    get() = when (this) {
        SetupAnswer.Expected -> "As expected"
        SetupAnswer.Wrong -> "Something was wrong"
        SetupAnswer.NotSure -> "Not sure"
    }

/** The word at the end of a check's row. [support] is null until the probe has answered. */
internal fun setupStatus(result: SetupResult?, support: ClipSupport?): String =
    if (support is ClipSupport.NotHere) "Not supported here" else result?.answer?.label ?: "Not checked"

/** One line over the list. It counts answers only: what the device reports never makes a check good. */
internal fun setupSummary(results: SetupResults, support: Map<SetupCheck, ClipSupport>): String {
    val (here, missing) = SetupCheck.entries.partition { support[it] !is ClipSupport.NotHere }
    val answers = here.mapNotNull { results[it]?.answer }
    val counts = listOf(
        SetupAnswer.Expected to "as expected", SetupAnswer.Wrong to "with something wrong", SetupAnswer.NotSure to "not sure",
    ).mapNotNull { (answer, words) -> answers.count { it == answer }.takeIf { it > 0 }?.let { "$it $words" } }
    return listOfNotNull(
        if (answers.isEmpty()) "No check answered yet" else "${answers.size} of ${here.size} answered: ${counts.joinToString(", ")}",
        missing.size.takeIf { it > 0 }?.let { "$it not supported here" },
    ).joinToString(" · ")
}

/** The next check after [check] that this device can play. */
internal fun nextCheck(check: SetupCheck, support: Map<SetupCheck, ClipSupport>): SetupCheck? =
    SetupCheck.entries.drop(check.ordinal + 1).firstOrNull { support[it] !is ClipSupport.NotHere }
