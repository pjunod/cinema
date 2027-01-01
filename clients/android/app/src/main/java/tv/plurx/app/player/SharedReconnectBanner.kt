package tv.plurx.app.player

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** Video overlays stay on the dark picture palette in either app appearance. */
@Composable
internal fun SharedReconnectBanner(serverName: String, modifier: Modifier = Modifier) {
    val shape = RoundedCornerShape(10.dp)
    Row(
        modifier.padding(horizontal = 14.dp, vertical = 22.dp)
            .semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite }
            .background(Color(0xFF0A0C12).copy(alpha = 0.88f), shape)
            .border(1.dp, Color.White.copy(alpha = 0.18f), shape)
            .padding(1.dp).padding(horizontal = 14.dp, vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        CircularProgressIndicator(Modifier.size(14.dp), color = Color.White, strokeWidth = 2.dp,
            trackColor = Color.White.copy(alpha = 0.3f))
        Text("Reconnecting to $serverName. Playing from your buffer.", color = Color(0xFFEEF0F5),
            fontSize = 14.sp, letterSpacing = 0.32.sp, lineHeight = 21.sp)
    }
}

/** Keep the recovery cover and the fallback player's inline error in sync. */
internal fun sharedStoppedMessage(serverName: String, revoked: Boolean) =
    if (revoked) "This shared playback has ended." else "$serverName stopped responding."
