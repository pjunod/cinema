package tv.plurx.app.player

import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import java.io.IOException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Net
import tv.plurx.app.data.PlaybackFileContext

@OptIn(ExperimentalCoroutinesApi::class)
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class)
class ScrubPreviewsTest {
    private fun manifest(ready: Int = 720, generation: String = "00112233aabbccdd") =
        ScrubManifest(generation, 10_000, 320, 180, 5, 5, 720, ready)

    private class Source(var answer: ScrubManifest?, var load: suspend (Int) -> ImageBitmap?) : ScrubSource {
        var manifests = 0
        val sheets = mutableListOf<Int>()
        override suspend fun manifest(): ScrubManifest? { manifests++; return answer }
        override suspend fun sheet(generation: String, index: Int): ImageBitmap? { sheets += index; return load(index) }
    }

    private var clock = 0L
    private fun TestScope.opened(source: Source) =
        ScrubPreviews(source, backgroundScope) { clock }.also { it.refresh(); runCurrent() }

    @Test fun theServersManifestMapsAPositionToOneCell() {
        val manifest = Net.json.decodeFromString<ScrubManifest>(
            """{"generation":"00112233aabbccdd","interval_ms":10000,"tile_width":320,"tile_height":180,"columns":5,"rows":5,"tile_count":720,"ready_tiles":720}""",
        )
        assertEquals(manifest(), manifest)
        assertEquals(ScrubManifest.Cell(0, 0, 0), manifest.cellAt(0))
        assertEquals(ScrubManifest.Cell(0, 1, 1), manifest.cellAt(69_999))
        assertEquals(ScrubManifest.Cell(28, 4, 3), manifest.cellAt(7_200_000))
    }

    @Test fun anUnmadeTileAndAnEmptyOrBrokenManifestDrawNothing() {
        assertNull(manifest(ready = 25).cellAt(250_000))
        assertNotNull(manifest(ready = 25).cellAt(249_999))
        assertNull(manifest(ready = 0).cellAt(0))
        assertNull(manifest(generation = "../x").cellAt(0))
    }

    @Test fun aFastScrubLoadsOneSheetAtATimeAndThenOnlyTheLastPlace() = runTest {
        val first = CompletableDeferred<Unit>()
        val source = Source(manifest()) { if (it == 0) first.await(); ImageBitmap(1, 1) }
        val previews = opened(source)
        for (position in 0L..7_000_000L step 50_000L) { previews.consider(position); runCurrent() }
        assertEquals(listOf(0), source.sheets)
        first.complete(Unit)
        runCurrent()
        assertEquals(listOf(0, 28), source.sheets)
        assertNotNull(previews.sheet(28))
    }

    @Test fun scrubbingBeforeTheFirstPictureAsksForNothing() = runTest {
        val source = Source(manifest()) { ImageBitmap(1, 1) }
        val previews = ScrubPreviews(source, backgroundScope) { clock }
        previews.consider(0); runCurrent()
        assertEquals(0, source.manifests)
        previews.refresh(); runCurrent()
        previews.consider(0); runCurrent()
        assertEquals(listOf(0), source.sheets)
    }

    @Test fun aFailedSheetIsLeftAloneForAWhile() = runTest {
        val source = Source(manifest()) { throw IOException("gone") }
        val previews = opened(source)
        previews.consider(0); runCurrent()
        previews.consider(1); runCurrent()
        assertEquals(1, source.sheets.size)
        clock += ScrubPreviews.RetryMs
        previews.consider(2); runCurrent()
        assertEquals(2, source.sheets.size)
    }

    @Test fun anUnfinishedSetIsAskedAboutAgainAndAFinishedOneIsNot() = runTest {
        val source = Source(manifest(ready = 25)) { ImageBitmap(1, 1) }
        val previews = opened(source)
        previews.consider(0); runCurrent()
        assertEquals(1, source.manifests)
        source.answer = manifest()
        clock += ScrubPreviews.RefreshMs
        previews.consider(0); runCurrent()
        clock += ScrubPreviews.RefreshMs
        previews.consider(0); runCurrent()
        assertEquals(2, source.manifests)
        assertNotNull("the same generation keeps its sheets", previews.sheet(0))
        assertEquals(720, previews.manifest?.ready_tiles)
    }

    @Test fun onlyAFewSheetsAreHeld() = runTest {
        val source = Source(manifest()) { ImageBitmap(1, 1) }
        val previews = opened(source)
        for (sheet in 0..ScrubPreviews.SheetsKept) { previews.consider(sheet * 250_000L); runCurrent() }
        assertNull(previews.sheet(0))
        assertNotNull(previews.sheet(ScrubPreviews.SheetsKept))
    }

    @Test fun theTipFollowsTheThumbAndStaysOverTheBar() {
        assertEquals(400, tipLeft(0.5f, 1000, 200))
        assertEquals(0, tipLeft(0f, 1000, 200))
        assertEquals(800, tipLeft(1f, 1000, 200))
        assertEquals(-25, tipLeft(0f, 150, 200))
        val tile = tileSize(manifest(), DpSize(192.dp, 120.dp))
        assertEquals(192f, tile.width.value, 0.01f)
        assertEquals(108f, tile.height.value, 0.01f)
    }

    @Test fun aPreviewPathIsPartOfTheClosedFileGrammar() {
        val local = PlaybackFileContext.local(7)
        assertEquals("/api/v1/files/7/scrub-previews", local.path("scrub-previews"))
        assertEquals("/api/v1/files/7/scrub-previews/00112233aabbccdd/28", local.path("scrub-previews/00112233aabbccdd/28"))
        for (bad in listOf("scrub-previews/", "scrub-previews/28", "scrub-previews/../28", "scrub-previews/00112233AABBCCDD/1")) {
            assertThrows(bad, IllegalArgumentException::class.java) { local.path(bad) }
        }
        assertTrue(PlaybackFileContext.sharedFileSuffix("scrub-previews"))
        assertTrue(PlaybackFileContext.sharedFileSuffix("scrub-previews/00112233aabbccdd/28"))
        assertFalse(PlaybackFileContext.sharedFileSuffix("scrub-previews/00112233aabbccdd/028"))
        assertFalse(PlaybackFileContext.sharedFileSuffix("scrub-previews/00112233aabbccdd/4096"))
    }
}
