package tv.plurx.app.player

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import tv.plurx.app.data.QualityCandidate

/**
 * After a compatibility rescue the source's own bytes are not a candidate.
 *
 * Found on an Android TV box whose receiver path refused TrueHD: the rescue
 * asked for a transcode while still naming the direct-play decision's `remux`
 * candidate, and the server answered 409 `candidate_copy_no_longer_compatible`
 * instead of starting the stream the device could play.
 */
class CompatibilityTranscodeCandidatesTest {
    private fun candidate(seed: Int, route: String, height: Int = 1080): QualityCandidate {
        val recipe = List(32) { seed }
        val hash = java.security.MessageDigest.getInstance("SHA-256")
        hash.update("plurx:auto-quality-candidate:v1\u0000".toByteArray(Charsets.UTF_8))
        val id = hash.digest(recipe.map { it.toByte() }.toByteArray()).take(16)
            .joinToString("") { "%02x".format(it.toInt() and 255) }
        return QualityCandidate(id, recipe, route, height * 16 / 9, height, height,
            grade = "sdr", decoder_compatible = true, complete_cache = false, sustainable = true)
    }

    private val original = candidate(1, "original")
    private val remux = candidate(2, "remux")
    private val encoded = candidate(3, "encode")
    private val lower = candidate(4, "encode", height = 720)
    private val catalogue = listOf(original, remux, encoded, lower)

    @Test
    fun onlyEncodedRoutesRemainCandidatesUnderACompatibilityTranscode() {
        assertEquals(catalogue, autoCandidatesFor(catalogue, compatibilityTranscode = false))
        assertEquals(listOf(encoded, lower), autoCandidatesFor(catalogue, compatibilityTranscode = true))
    }

    @Test
    fun aRescueCreateNeverNamesACopyRouteCandidate() {
        val remaining = autoCandidatesFor(catalogue, compatibilityTranscode = true)
        for (refused in listOf(original, remux)) {
            val standing = QualitySelection.AutoCandidate(refused.target_height, refused.id)
            // Against the narrowed catalogue the controller holds, and against a
            // catalogue that still lists the row (one the server sent later).
            assertEquals(QualitySelection.Auto, executableQuality(standing, remaining, compatibilityTranscode = true))
            assertEquals(QualitySelection.Auto, executableQuality(standing, catalogue, compatibilityTranscode = true))
        }
    }

    @Test
    fun anEncodedCandidateAndEveryOtherChoiceAreSentAsTheyStand() {
        val remaining = autoCandidatesFor(catalogue, compatibilityTranscode = true)
        val pinned = QualitySelection.AutoCandidate(lower.target_height, lower.id)
        assertEquals(pinned, executableQuality(pinned, remaining, compatibilityTranscode = true))
        for (choice in listOf(QualitySelection.Auto, QualitySelection.Original, QualitySelection.Manual(720))) {
            assertEquals(choice, executableQuality(choice, remaining, compatibilityTranscode = true))
        }
        val direct = QualitySelection.AutoCandidate(remux.target_height, remux.id)
        assertEquals(direct, executableQuality(direct, catalogue, compatibilityTranscode = false))
    }

    /** The rule above only helps if every catalogue and every selection passes through it. */
    @Test
    fun theControllerAppliesTheRuleToItsCatalogueItsRescueAndItsSelection() {
        val controller = "src/main/java/tv/plurx/app/player/Controller.kt"
        val module = generateSequence(java.io.File("").absoluteFile) { it.parentFile }
            .first { java.io.File(it, controller).isFile }
        val source = java.io.File(module, controller).readText()
        assertTrue("every adopted catalogue is narrowed",
            source.contains("set(value) { field = autoCandidatesFor(value, forceCompatibilityTranscode) }"))
        val rescue = source.substringAfter("private fun retryAsCompatibilityTranscode(")
            .substringBefore("restartAt(position, \"fallback\")")
        val forced = rescue.indexOf("forceCompatibilityTranscode = true")
        val narrowed = rescue.indexOf("autoCatalog = autoCandidatesFor(autoCatalog, compatibilityTranscode = true)")
        val withdrawn = rescue.indexOf("playbackIntent.requestAutomaticCandidate(null, null)")
        assertTrue("the catalogue is re-read after the rescue is forced", forced in 0 until narrowed)
        assertTrue("the standing candidate is withdrawn before the reopen", withdrawn > narrowed)
        assertTrue(rescue.contains("autoDesiredCandidate = null"))
        // Both ways a selection leaves the controller: control exchanges and creates.
        val control = source.substringAfter("private fun playbackControlSelection(): ClientSelection =")
            .substringBefore("private fun executable(")
        assertTrue(control.trim().startsWith("executable("))
        val create = source.substringAfter("private fun sessionCreateSelection(")
            .substringBefore("private fun intentSelection(")
        assertEquals("every return of the create selection is narrowed",
            Regex("\\breturn ").findAll(create).count(), Regex("return executable\\(").findAll(create).count())
        assertTrue(source.contains(
            "selection.copy(quality = executableQuality(selection.quality, autoCatalog, forceCompatibilityTranscode))"))
    }
}
