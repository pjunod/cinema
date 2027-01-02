package tv.plurx.app.setupcheck

import android.app.Application
import android.content.Context
import android.os.Build
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.util.ReflectionHelpers
import tv.plurx.app.data.SettingsStore

/** What the page takes from the platform: the packaged clips, the device's own settings, and the stored answers. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class SetupCheckDeviceTest {
    private val context: Context get() = ApplicationProvider.getApplicationContext()

    @Test fun everyClipTheListNamesIsPackaged() {
        SetupCheck.entries.forEach { check ->
            val bytes = context.assets.open(check.clip).use { it.readBytes() }
            val magic = when (check.clip.substringAfterLast('.')) {
                "flac" -> bytes.decodeToString(0, 4) == "fLaC"
                else -> bytes.decodeToString(4, 8) == "ftyp"
            }
            assertTrue(check.clip, magic)
        }
        assertEquals("no clip stands for two checks", SetupCheck.entries.size, SetupCheck.entries.map { it.clip }.toSet().size)
    }

    @Test fun answersAreKeptOnTheDevice() = runBlocking {
        val result = SetupResult(SetupAnswer.Wrong, listOf(SetupObserved("Sound decoder", "c2.test.flac")), 7)
        SettingsStore(context).changeSetupCheckResults { SetupResults().with(SetupCheck.Stereo, result).toStorage() }
        SettingsStore(context).changeSetupCheckResults { SetupResults.fromStorage(it).with(SetupCheck.Peak, result).toStorage() }
        val kept = SetupResults.fromStorage(SettingsStore(context).setupCheckResults.first())
        assertEquals(result, kept[SetupCheck.Stereo])
        assertEquals(result, kept[SetupCheck.Peak])
    }

    // The build resolves one Robolectric runtime, so the version is set and not the SDK.
    @Test fun anOlderAndroidIsNotAskedForWhatItDoesNotHave() {
        val sdk = Build.VERSION.SDK_INT
        ReflectionHelpers.setStaticField(Build.VERSION::class.java, "SDK_INT", 30)
        try {
            val readings = readDevice(context)
            assertEquals(SettingReading.TooOld("12"), readings.frameRate)
            assertEquals(SettingReading.TooOld("12"), readings.surround)
            assertEquals(SettingReading.TooOld("14"), readings.hdrConversion)
        } finally {
            ReflectionHelpers.setStaticField(Build.VERSION::class.java, "SDK_INT", sdk)
        }
    }

    @Test fun aRunPlaysItsPackagedClipAndIsReleasedOnce() {
        SetupCheck.entries.forEach { check ->
            val run = MediaSetupClipRun(context, check)
            assertEquals("asset:///${check.clip}", run.player.currentMediaItem!!.localConfiguration!!.uri.toString())
            assertTrue(run.player.playWhenReady)
            run.togglePlay()
            assertFalse(run.player.playWhenReady)
            run.release()
            run.release()
            run.togglePlay()
            assertTrue(run.player.isReleased)
            assertFalse(run.playing)
        }
    }

    @Test fun readingNeverThrows() {
        val readings = readDevice(context)
        assertTrue(readings.frameRate !is SettingReading.TooOld)
        assertEquals(6, deviceFacts(readings, television = true).size)
    }
}
