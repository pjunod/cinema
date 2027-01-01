package tv.plurx.app.ui

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import androidx.activity.ComponentActivity
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import java.io.ByteArrayOutputStream
import java.io.File
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Item
import tv.plurx.app.data.ItemAnnotations
import tv.plurx.app.data.ItemDetail
import tv.plurx.app.data.SharedTitles
import tv.plurx.app.data.asItem
import tv.plurx.app.data.asItemDetail
import tv.plurx.app.player.PreplayTracks
import tv.plurx.app.ui.components.PosterCard
import tv.plurx.app.ui.components.posterArt
import tv.plurx.app.ui.components.tallArt
import tv.plurx.app.ui.components.wideArt
import tv.plurx.app.ui.theme.Bg

/** A title from another server in the components Encore draws every title with. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = Application::class, qualifiers = "w960dp-h540dp-land-television-xhdpi-notouch")
class EncoreSharedItemTest {
    @get:Rule
    val compose = createAndroidComposeRule<ComponentActivity>()
    private val rig by lazy { EncoreTvRig(compose) }

    @After fun signOut() = SharedTitles.signOut()

    /** One flat colour, so that finding it on screen says the picture was drawn. */
    private val picture by lazy {
        ByteArrayOutputStream().also { Bitmap.createBitmap(60, 90, Bitmap.Config.ARGB_8888).apply { eraseColor(PICTURE) }.compress(Bitmap.CompressFormat.PNG, 100, it) }.toByteArray()
    }

    private fun screen(): Bitmap = compose.activity.window.decorView.let { root ->
        Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888).also { root.draw(Canvas(it)) }
    }

    private fun drawn(): Int = screen().let { image ->
        val pixels = IntArray(image.width * image.height).also { image.getPixels(it, 0, image.width, 0, 0, image.width, image.height) }
        pixels.count { it == PICTURE }
    }

    /** Set PLURX_SHARED_CAPTURE_DIR to keep a picture of the components. */
    private fun keep(name: String) = System.getenv("PLURX_SHARED_CAPTURE_DIR")?.let { dir ->
        File(dir, "$name.png").outputStream().use { screen().compress(Bitmap.CompressFormat.PNG, 100, it) }
    }

    private fun movie(id: String = "42", title: String = "Night Ferry") = SharedTitles.item(id, title = title, picture = picture) {
        put("year", 2024); put("resolution", 2160)
        put("watch", buildJsonObject { put("position_ms", 3_000_000); put("duration_ms", 6_000_000); put("watched", true) })
    }.asItem("Juniper")

    @Test fun aCardShowsItsPictureBadgeTickAndProgress() {
        SharedTitles.signIn()
        val card = movie()
        rig.host { Box(Modifier.fillMaxSize().background(Bg).padding(40.dp)) { PosterCard(card, width = 120.dp) {} } }
        compose.waitUntil(UI_WAIT_MS) { rig.settle(); drawn() > 1_000 }
        listOf("Night Ferry", "2024", "4K", "✓").forEach { assertTrue(it, rig.shows(it)) }
        assertFalse("a page of one server's titles does not mark each", rig.shows("From Juniper"))
    }

    @Test fun amongLocalTitlesACardIsMarkedAndTheFactsLineNamesTheServer() {
        SharedTitles.signIn()
        val shared = movie()
        val still = movie("43", "Low Water")
        val local = Item(id = 5, kind = "movie", title = "Harbor Lights", year = 2023, resolution = 1080)
        rig.host {
            Column(Modifier.fillMaxSize().background(Bg).padding(40.dp), verticalArrangement = Arrangement.spacedBy(20.dp)) {
                EncoreFactsLine("2024 · Movie · 1 h 40 min", listOfNotNull(tv.plurx.app.ui.components.itemResolutionFact(2160)), from = shared.shared?.serverName)
                Row(horizontalArrangement = Arrangement.spacedBy(20.dp)) {
                    PosterCard(shared, width = 120.dp, markShared = true) {}
                    PosterCard(local, width = 120.dp, markShared = true) {}
                    PosterCard(still, width = 220.dp, landscape = true, markShared = true) {}
                }
            }
        }
        compose.waitUntil(UI_WAIT_MS) { rig.settle(); drawn() > 10_000 }
        keep("atv-shared-cards")
        // The line and the two shared cards; the local one has no mark.
        val named = compose.onAllNodes(androidx.compose.ui.test.hasText("From Juniper", substring = true) or androidx.compose.ui.test.hasContentDescription("From Juniper", substring = true), useUnmergedTree = true)
        assertEquals(3, named.fetchSemanticsNodes().size)
    }

    @Test fun aBackdropFillsTheBandWithTheSharedPicture() {
        SharedTitles.signIn()
        val art = movie().wideArt
        rig.host { Box(Modifier.fillMaxSize().background(Bg)) { Box(Modifier.fillMaxWidth().height(200.dp)) { EncoreBackdrop(art) } } }
        // The scrims tint most of it; the picture is there when the ground is no longer all one colour.
        compose.waitUntil(UI_WAIT_MS) { rig.settle(); screen().let { Color.red(it.getPixel(it.width - 20, 60)) > 60 } }
    }

    @Test fun artworkChoosesAsItAlwaysDidAndEndsWithTheAccount() {
        fun local(poster: String?, backdrop: String?) = Item(id = 1, kind = "movie", title = "Local", poster = poster, backdrop = backdrop)
        assertEquals("/b", local("/p", "/b").wideArt?.path); assertEquals("/p", local("/p", null).wideArt?.path)
        assertEquals("/p", local("/p", "/b").posterArt?.path); assertNull(local(null, "/b").posterArt)
        assertEquals("/p", local("/p", "/b").tallArt?.path); assertEquals("/b", local(null, "/b").tallArt?.path)
        SharedTitles.signIn()
        val shared = movie()
        assertTrue(checkNotNull(shared.wideArt).isBackdrop); assertFalse(checkNotNull(shared.posterArt).isBackdrop)
        assertEquals("read again, it is the same picture", shared.posterArt, movie().posterArt)
        assertNull(SharedTitles.item("44").asItem("Juniper").wideArt)
        SharedTitles.signIn("someone-else")
        assertNull(shared.posterArt); assertNull(shared.wideArt)
    }

    @Test fun theViewModelRefusesASharedIdBeforeTheServerIsAsked() {
        SharedTitles.signIn()
        val vm = rig.viewModel { name, _ -> error("$name was asked") }
        // Setting up the view model signed the fixture out.
        SharedTitles.signIn()
        val detail = SharedTitles.detail("42", files = true).asItemDetail("Juniper")
        val id = detail.item.id
        val file = detail.files.single()
        rig.asked.clear()
        val calls: Map<String, suspend () -> Any?> = mapOf(
            "itemDetail" to { vm.itemDetail(id) }, "annotations" to { vm.annotations(id) }, "itemTags" to { vm.itemTags(id) }, "setItemTags" to { vm.setItemTags(id, listOf()) },
            "getItBack" to { vm.getItBack(id) }, "offloadStatus" to { vm.offloadStatus(id) }, "setListed" to { vm.setListed(id, "watchlist", true) }, "setWatched" to { vm.setWatched(id, true) },
            "setUnwatched" to { vm.setWatched(id, false) }, "bingeShow" to { vm.bingeShow(id) }, "bingeLeave" to { vm.bingeLeave(id) }, "bingeEnd" to { vm.bingeEnd(id) },
            "bingeSkip" to { vm.bingeSkip(id) }, "bingeUnskip" to { vm.bingeUnskip(id) }, "prepare" to { vm.prepareEnhancements(file.id) }, "picture" to { vm.picture(file.id) },
            "decision" to { vm.decision(file.id) },
        )
        for ((name, call) in calls) assertThrows(name, IllegalArgumentException::class.java) { runBlocking { call() } }
        assertNotNull(vm.queueOffline(detail.item, file)); assertNotNull(vm.queueOfflineBook(detail.item, file))
        // Best-effort by contract: refused without an error, and without a request.
        runBlocking { vm.reportProgress(id, 1_000, 2_000) }
        rig.settle()
        assertEquals(emptyList<Any>(), rig.asked)
        val season = SharedTitles.item("45", "season").asItem("Juniper")
        assertThrows(IllegalArgumentException::class.java) { runBlocking { vm.markWatched(season, true) } }
    }

    @Test fun moreAndTheTrackPanelOfferOnlyWhatASharedTitleHas() {
        val vm = rig.viewModel { name, _ -> error("$name was asked") }
        SharedTitles.signIn()
        val detail = SharedTitles.detail("42", files = true).asItemDetail("Juniper")
        rig.asked.clear()
        rig.host {
            Row {
                Box(Modifier.weight(1f)) {
                    val edits = rememberDetailEdits(vm, detail.item, null as ItemAnnotations?, {}, null, {})
                    DetailMorePanel(vm, detail, null, null, edits, {}, onFile = null, onClose = {})
                }
            }
        }
        assertTrue(rig.shows("Mark watched"))
        listOf("Favorite", "Watchlist", "Tags", "File details", "Make a channel").forEach { assertFalse(it, rig.shows(it)) }
        assertEquals(emptyList<Any>(), rig.asked)
        val (audio, _, versions) = encoreTrackChoices(detail.files.single().copy(available = true), detail.files, PreplayTracks.NONE, {}, {})
        assertFalse(audio.any { it.toString().contains("Default") })
        assertFalse("no empty file name", versions.any { it.toString().contains("·  ·") })
    }

    private companion object { val PICTURE = Color.rgb(190, 90, 40) }
}
