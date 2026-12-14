package tv.plurx.app.ui

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Live TV's full screen is screen state, so the shell must hear it through a claim, not a route. */
class ImmersiveChromeTest {
    @Test fun liveTvFullScreenHidesTheShellChrome() {
        val chrome = ImmersiveChrome()
        assertTrue(shellChromeVisible(primaryShell = true, immersive = chrome.active, route = "live-tv?channel={channel}", remoteRoute = null))
        val liveTv = Any()
        chrome.claim(liveTv)
        assertFalse(shellChromeVisible(primaryShell = true, immersive = chrome.active, route = "live-tv?channel={channel}", remoteRoute = null))
        chrome.release(liveTv)
        assertTrue(shellChromeVisible(primaryShell = true, immersive = chrome.active, route = "live-tv?channel={channel}", remoteRoute = null))
    }

    @Test fun oneScreenReleasingDoesNotDropAnothersClaim() {
        val chrome = ImmersiveChrome()
        val leaving = Any()
        val arriving = Any()
        chrome.claim(leaving)
        chrome.claim(arriving)
        chrome.claim(arriving)
        chrome.release(leaving)
        assertTrue(chrome.active)
        chrome.release(arriving)
        assertFalse(chrome.active)
    }

    @Test fun routeRulesAndStandardAreUnchanged() {
        assertFalse(shellChromeVisible(primaryShell = false, immersive = false, route = "home", remoteRoute = null))
        assertTrue(shellChromeVisible(primaryShell = true, immersive = false, route = "home", remoteRoute = null))
        assertFalse(shellChromeVisible(primaryShell = true, immersive = false, route = "player/1/2/0", remoteRoute = null))
        assertFalse(shellChromeVisible(primaryShell = true, immersive = false, route = "shared-libraries", remoteRoute = "playback"))
        assertTrue(shellChromeVisible(primaryShell = true, immersive = false, route = "shared-libraries", remoteRoute = null))
    }
}
