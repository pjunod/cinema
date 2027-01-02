package tv.plurx.app.player

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.long
import kotlinx.serialization.json.longOrNull
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/** Every case of tests/playback/subtitle-replay-cases.json against [SubtitleReplay.kt]. */
class SubtitleReplayTest {
    private val fixture: JsonObject = Json.parseToJsonElement(
        requireNotNull(javaClass.classLoader?.getResource("subtitle-replay-cases.json")) {
            "tests/playback/subtitle-replay-cases.json is not on the JVM test classpath"
        }.readText(),
    ).jsonObject

    @Test
    fun constantsAndLabelsMatchTheFixture() {
        val constants = fixture.getValue("constants").jsonObject.mapValues { it.value.jsonPrimitive.long }
        assertEquals(
            mapOf(
                "replay_ms" to REPLAY_MS,
                "max_snap_back_ms" to MAX_SNAP_BACK_MS,
                "min_position_ms" to MIN_POSITION_MS,
                "hold_ms" to HOLD_MS,
                "chip_ms" to CHIP_MS,
            ),
            constants,
        )
        val labels = fixture.getValue("labels").jsonObject
        assertEquals(SUBTITLE_REPLAY_BUTTON_LABEL, labels.string("button"))
        val pill = labels.getValue("pill").jsonObject
        assertEquals(SUBTITLE_REPLAY_PILL_TEMPORARY, pill.string("temporary"))
        assertEquals(SUBTITLE_REPLAY_PILL_ALREADY_ON, pill.string("already_on"))
        assertEquals(SUBTITLE_REPLAY_PILL_UNAVAILABLE, pill.string("unavailable"))
    }

    @Test
    fun snapCases() = forEachCase("snap") { case, name ->
        assertEquals(
            name,
            case.getValue("expect_ms").jsonPrimitive.long,
            snapReplayStart(case.getValue("target_ms").jsonPrimitive.long, cues(case.getValue("cues"))),
        )
    }

    @Test
    fun vttCases() = forEachCase("vtt") { case, name ->
        assertEquals(name, cues(case.getValue("expect")), webVttCueTimes(case.string("text")!!))
    }

    @Test
    fun pickCases() = forEachCase("pick") { case, name ->
        val tracks = case.getValue("tracks").jsonArray.map {
            val track = it.jsonObject
            SubtitleReplayTrack(
                index = track.getValue("index").jsonPrimitive.long,
                language = track.string("language"),
                forced = track.getValue("forced").jsonPrimitive.boolean,
                kind = when (val kind = track.string("kind")) {
                    "text" -> SubtitleReplayTrackKind.Text
                    "overlay" -> SubtitleReplayTrackKind.Overlay
                    "burn" -> SubtitleReplayTrackKind.Burn
                    else -> error("$name: unknown kind $kind")
                },
            )
        }
        assertEquals(
            name,
            case.getValue("expect").jsonPrimitive.longOrNull,
            pickReplayTrack(tracks, case.string("preferred"), case.string("audio")),
        )
    }

    @Test
    fun sessionCases() = forEachCase("sessions") { case, name ->
        var state: SubtitleReplayState? = null
        case.getValue("steps").jsonArray.forEachIndexed { index, element ->
            val step = element.jsonObject
            val op = step.string("op")
            val at = "$name, step $index ($op)"
            val actual = mutableMapOf<String, Any?>()
            when (op) {
                "begin" -> {
                    val result = beginSubtitleReplay(
                        state,
                        positionMs = step.getValue("position_ms").jsonPrimitive.long,
                        captionsOn = step.getValue("captions_on").jsonPrimitive.boolean,
                        candidate = step.getValue("candidate").jsonPrimitive.longOrNull,
                        cues = cues(step.getValue("cues")),
                    )
                    state = result.state
                    actual["seek_ms"] = result.seekToMs
                    actual["enable"] = result.enableTrack
                }
                "position" -> {
                    val result = subtitleReplayPosition(state, step.getValue("ms").jsonPrimitive.long)
                    state = result.state
                    actual["ended"] = result.ended
                    actual["disable"] = result.disableSubtitles
                }
                "enable_failed" -> state = subtitleReplayEnableFailed(state)
                "user_subtitle_change" -> state = subtitleReplayUserChangedSubtitles(state)
                "reset" -> state = null
                else -> fail("$at: unknown op")
            }
            actual["active"] = state != null
            actual["origin_ms"] = state?.originMs
            actual["start_ms"] = state?.startMs
            actual["subtitles"] = when (state?.subtitles) {
                null -> null
                SubtitleReplaySubtitles.Temporary -> "temporary"
                SubtitleReplaySubtitles.AlreadyOn -> "already_on"
                SubtitleReplaySubtitles.Unavailable -> "unavailable"
            }
            val pills = fixture.getValue("labels").jsonObject.getValue("pill").jsonObject
            assertEquals(at, (actual["subtitles"] as String?)?.let { pills.string(it) }, subtitleReplayPillLabel(state))

            step["expect"]?.jsonObject?.forEach { (key, expected) ->
                assertTrue("$at: unknown expectation $key", actual.containsKey(key))
                assertEquals("$at: $key", value(expected), actual[key])
            }
        }
    }

    private fun forEachCase(key: String, check: (JsonObject, String) -> Unit) {
        val cases = fixture.getValue(key).jsonArray
        assertTrue("$key has no cases", cases.isNotEmpty())
        cases.forEach {
            val case = it.jsonObject
            check(case, "$key: ${case.string("name")}")
        }
    }

    private fun JsonObject.string(key: String): String? = getValue(key).jsonPrimitive.contentOrNull

    private fun cues(element: JsonElement): List<SubtitleReplayCue>? =
        if (element is JsonNull) {
            null
        } else {
            (element as JsonArray).map {
                val (start, end) = it.jsonArray.map { time -> time.jsonPrimitive.long }
                SubtitleReplayCue(start, end)
            }
        }

    private fun value(element: JsonElement): Any? {
        if (element is JsonNull) return null
        val primitive = element.jsonPrimitive
        return when {
            primitive.isString -> primitive.content
            primitive.content == "true" || primitive.content == "false" -> primitive.boolean
            else -> primitive.long
        }
    }
}
