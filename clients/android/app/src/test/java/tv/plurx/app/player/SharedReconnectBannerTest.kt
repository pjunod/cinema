package tv.plurx.app.player

import android.graphics.Bitmap
import android.graphics.Canvas
import androidx.activity.ComponentActivity
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import tv.plurx.app.data.Appearance
import tv.plurx.app.data.ThemeId
import tv.plurx.app.ui.theme.PlurxTheme
import java.io.File

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], application = android.app.Application::class, qualifiers = "w488dp-h300dp-land-xhdpi")
class SharedReconnectBannerTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    @Test fun reconnectingInLightAppearance() = checkBanner(Appearance.Light)
    @Test fun reconnectingInDarkAppearance() = checkBanner(Appearance.Dark)

    private fun checkBanner(appearance: Appearance) {
        compose.setContent {
            PlurxTheme(ThemeId.Marquee, appearance) {
                Box(Modifier.fillMaxSize().background(Brush.verticalGradient(listOf(Color(0xFF1B2233), Color(0xFF07080B))))) {
                    SharedReconnectBanner("Maya's Cinema", Modifier.align(Alignment.TopCenter))
                }
            }
        }
        compose.onNodeWithText("Reconnecting to Maya's Cinema. Playing from your buffer.").assertIsDisplayed()
        System.getenv("PLURX_SCREENSHOT_DIR")?.let { dir ->
            val root = compose.activity.findViewById<android.view.View>(android.R.id.content)
            val image = Bitmap.createBitmap(root.width, root.height, Bitmap.Config.ARGB_8888)
            root.draw(Canvas(image))
            File(dir, "reconnecting-${appearance.name.lowercase()}.png").outputStream().use {
                image.compress(Bitmap.CompressFormat.PNG, 100, it)
            }
        }
    }
}
