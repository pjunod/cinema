package tv.plurx.app.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.width
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.theme.PlurxTheme
import tv.plurx.app.ui.theme.VideoChrome

class PlaybackMethodBadgeTest {
    @get:Rule val compose = createComposeRule()

    @Test fun transcodeReasonWrapsOnNarrowPlayer() {
        val reason = "Dolby Vision metadata removed for this device; re-encoding from the compatible HDR base"
        compose.setContent {
            PlurxTheme(ThemeId.Classic, Appearance.Dark) {
                Box(Modifier.width(220.dp)) {
                    Column {
                        PlaybackMethodBadge(PlaybackMethod.Transcode, emptyList(), VideoChrome)
                        PlaybackMethodBadge(PlaybackMethod.Transcode, listOf(reason), VideoChrome)
                    }
                }
            }
        }

        val short = compose.onNodeWithContentDescription("Transcode").getUnclippedBoundsInRoot()
        val long = compose.onNodeWithContentDescription("Transcode · $reason").getUnclippedBoundsInRoot()
        assertTrue("The full delivery reason should wrap", long.bottom - long.top > short.bottom - short.top)
    }
}
