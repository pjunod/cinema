package tv.plurx.app.livetv

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.VolumeOff
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Fullscreen
import androidx.compose.material.icons.filled.MoreHoriz
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import tv.plurx.app.remote.RemoteChoice
import tv.plurx.app.remote.RemoteOutcome
import tv.plurx.app.ui.EncoreChip
import tv.plurx.app.ui.EncoreFitRow
import tv.plurx.app.ui.EncoreSegments
import tv.plurx.app.ui.LiveTvView
import tv.plurx.app.ui.LocalLiveTvSwitcher
import tv.plurx.app.ui.encoreCorner
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Palette
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.SurfaceHi

/*
 * Encore's Live TV on a phone and a tablet (renderings and-live, and-tab-live),
 * whose parts Channels draws with too.
 * The channel row is EncoreLiveTv.kt's, the lists and actions LiveTvScreen's.
 */

/** Live TV's views in one switcher; the page on screen is [shown]. A server with only one of them has nothing to switch, so nothing is drawn. */
@Composable
internal fun EncoreLiveTvSegments(shown: LiveTvView, onView: (LiveTvView) -> Unit, modifier: Modifier = Modifier, wide: Boolean = false, item: (Int) -> Modifier = { Modifier }) {
    val views = LocalLiveTvSwitcher.current?.views ?: listOf(LiveTvView.OnNow, LiveTvView.Guide, LiveTvView.Recordings)
    if (views.size < 2) return
    EncoreSegments(
        views.map { it.label }, views.indexOf(shown), { if (views[it] != shown) onView(views[it]) },
        if (wide) modifier.widthIn(max = 128.dp * views.size).fillMaxWidth() else modifier.fillMaxWidth(), fontSize = if (wide) 15.sp else 14.sp, item = item,
    )
}

/** Live, or paused behind it, on the picture's corner. */
@Composable
internal fun BoxScope.EncoreLiveBadge(paused: Boolean, live: String = "LIVE", dot: Boolean = true) {
    Row(
        Modifier.align(Alignment.TopStart).padding(16.dp).background(MaterialTheme.colorScheme.scrim.copy(alpha = 0.72f), RoundedCornerShape(6.dp)).padding(horizontal = 8.dp, vertical = 3.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (dot) Box(Modifier.size(7.dp).background(if (paused) Color.White else MaterialTheme.colorScheme.error, CircleShape))
        Text(if (paused) "PAUSED" else live, color = Color.White, fontSize = 12.sp, lineHeight = 16.sp, fontWeight = FontWeight.Bold)
    }
}

/** "7.1 Harbor", or only the name of one of the server's own channels, which has no number. */
private fun encoreChannelName(channel: LiveTvChannel): String = "${channel.guide_number} ${channel.guide_name}".trim()

/** What is on, over the foot of a phone's picture. */
@Composable
internal fun BoxScope.EncorePictureTitle(
    channel: LiveTvChannel?, programme: LiveTvProgramme?, recording: String?,
    /** Something to tell, in the second line's place. */
    line: String? = null,
) {
    val scrim = MaterialTheme.colorScheme.scrim
    Column(
        Modifier.align(Alignment.BottomStart).fillMaxWidth()
            .background(Brush.verticalGradient(listOf(Color.Transparent, scrim.copy(alpha = 0.8f))))
            .padding(horizontal = 16.dp).padding(top = 36.dp, bottom = 12.dp),
    ) {
        Text(programme?.title ?: channel?.guide_name ?: "Live TV", color = Color.White, fontSize = 22.sp, lineHeight = 27.sp, fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis)
        Text(
            line ?: listOfNotNull(channel?.let(::encoreChannelName), programme?.let(::encoreAiringTimes), recording).joinToString(" · "),
            color = Color.White, fontSize = 14.sp, lineHeight = 19.sp, maxLines = if (line == null) 1 else 2, overflow = TextOverflow.Ellipsis,
        )
    }
}

/** The picture's place while a channel is on its way. */
@Composable
internal fun EncorePictureWait(message: String, modifier: Modifier = Modifier) {
    Box(modifier.fillMaxWidth().aspectRatio(16f / 9f).background(Color.Black), contentAlignment = Alignment.Center) {
        Text(message, color = Color.White, fontSize = 15.sp, lineHeight = 21.sp, textAlign = TextAlign.Center, modifier = Modifier.padding(24.dp))
    }
}

/** One button under a picture; [primary] is the page's one main action, in amber. */
internal class EncoreControl(val icon: ImageVector, val label: String, val primary: Boolean = false, val enabled: Boolean = true, val act: () -> Unit)

/** The buttons under a picture: the name under its mark on a phone, beside it on a tablet. */
@Composable
internal fun EncoreControlRow(controls: List<EncoreControl>, stacked: Boolean, modifier: Modifier = Modifier) {
    EncoreFitRow(modifier.fillMaxWidth(), gap = if (stacked) 8.dp else 12.dp) {
        controls.forEach { control ->
            val shape = encoreCorner()
            // A phone's main action stands on one line, and wider than its neighbours.
            val under = stacked && !control.primary
            val ink = if (control.primary) Palette.onAccent else OnBg
            val frame = Modifier.height(if (stacked) 56.dp else 48.dp).clip(shape).background(if (control.primary) Palette.accentFill else SurfaceHi)
                .then(if (control.primary) Modifier else Modifier.border(1.dp, Outline, shape))
                .clickable(enabled = control.enabled, role = Role.Button, onClick = control.act).alpha(if (control.enabled) 1f else 0.45f)
                .padding(horizontal = if (under) 4.dp else if (control.primary && stacked) 22.dp else 10.dp)
            val text = @Composable { Text(control.label, color = ink, fontSize = if (under) 12.sp else 15.sp, fontWeight = if (control.primary) FontWeight.Bold else FontWeight.SemiBold, maxLines = 1) }
            if (under) Column(frame, horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(3.dp, Alignment.CenterVertically)) {
                Icon(control.icon, contentDescription = null, tint = ink, modifier = Modifier.size(20.dp)); text()
            } else Row(frame, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterHorizontally)) {
                Icon(control.icon, contentDescription = null, tint = ink, modifier = Modifier.size(20.dp)); text()
            }
        }
    }
}

/** Live TV's Pause, Mute, Full screen and More. */
@Composable
internal fun EncoreLiveControls(
    playing: Boolean,
    paused: Boolean,
    muted: Boolean,
    stacked: Boolean,
    onTogglePause: () -> Unit,
    onToggleMute: () -> Unit,
    onFullscreen: () -> Unit,
    onMore: () -> Unit,
    modifier: Modifier = Modifier,
) = EncoreControlRow(
    listOf(
        EncoreControl(if (paused) Icons.Filled.PlayArrow else Icons.Filled.Pause, if (paused) "Play live" else "Pause", enabled = playing, act = onTogglePause),
        EncoreControl(if (muted) Icons.AutoMirrored.Filled.VolumeOff else Icons.AutoMirrored.Filled.VolumeUp, if (muted) "Unmute" else "Mute", enabled = playing, act = onToggleMute),
        EncoreControl(Icons.Filled.Fullscreen, "Full screen", enabled = playing, act = onFullscreen),
        EncoreControl(Icons.Filled.MoreHoriz, "More", act = onMore),
    ),
    stacked, modifier,
)

/** What is on and what follows it, beside a tablet's channel list. */
@Composable
internal fun EncoreUpNext(
    channel: LiveTvChannel?, programme: LiveTvProgramme?, following: List<LiveTvProgramme>, recording: String?, now: Long,
    /** Something to tell, in the second line's place. */
    line: String? = null,
    onProgramme: (LiveTvProgramme) -> Unit,
) {
    Column(Modifier.fillMaxWidth()) {
        Text(
            programme?.title ?: channel?.guide_name ?: "Live TV", color = OnBg, fontSize = 24.sp, lineHeight = 30.sp, fontWeight = FontWeight.Bold,
            maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        Text(
            line ?: listOfNotNull(channel?.let { encoreAiringLine(encoreChannelName(it), programme, now) }, recording).joinToString(" · "),
            color = Muted, fontSize = 14.sp, lineHeight = 20.sp, maxLines = if (line == null) 1 else 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(top = 3.dp, bottom = 14.dp),
        )
        following.forEach { next ->
            HorizontalDivider(color = Outline)
            Row(Modifier.fillMaxWidth().clickable(role = Role.Button) { onProgramme(next) }.heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically) {
                Text(liveTvTime(next.start), color = Muted, fontSize = 14.sp, maxLines = 1, modifier = Modifier.width(80.dp))
                Text(next.title, color = OnBg, fontSize = 15.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
            }
        }
    }
}

/** Why the list is short, and the way back to all of it. */
@Composable
internal fun EncoreFilters(search: String, favorites: Boolean, onClearSearch: () -> Unit, onClearFavorites: () -> Unit, modifier: Modifier = Modifier) {
    if (search.isEmpty() && !favorites) return
    Row(modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        if (favorites) EncoreChip("Favorites", onClearFavorites, Modifier.minimumInteractiveComponentSize(), icon = Icons.Filled.Close, description = "Show every channel instead of", selected = true)
        if (search.isNotEmpty()) EncoreChip("“${search.take(24)}”", onClearSearch, Modifier.minimumInteractiveComponentSize(), icon = Icons.Filled.Close, description = "Clear the search", selected = true)
    }
}

/** Everything Live TV can do that has no control of its own where this is opened. Null leaves a line out. */
internal fun encoreLiveMore(
    state: LiveTvPlayerState,
    dvr: DvrScreenState,
    hideProtected: Boolean,
    onProtected: () -> Unit,
    onRefresh: () -> Unit,
    onActivity: () -> Unit,
    onCleanup: () -> Unit,
    onCaptions: () -> Unit,
    onMute: (() -> Unit)? = null,
    onInfo: (() -> Unit)? = null,
    onPip: (() -> Unit)? = null,
    onStop: (() -> Unit)? = null,
    onSearch: (() -> Unit)? = null,
    favoritesOnly: Boolean = false,
    onFavorites: (() -> Unit)? = null,
    onReport: (() -> Unit)? = null,
): List<RemoteChoice> = buildList {
    fun add(key: String, label: String, detail: String? = null, act: () -> Unit) =
        add(RemoteChoice(key, label, detail = detail) { act(); RemoteOutcome.Applied })
    onSearch?.let { add("search", "Find a channel", act = it) }
    onFavorites?.let { add("favorites", if (favoritesOnly) "Show every channel" else "Favorites only", act = it) }
    if (state.playing) {
        onMute?.let { add("mute", if (state.muted) "Unmute" else "Mute", act = it) }
        add("captions", "Captions", act = onCaptions)
        onInfo?.let { add("info", "Playback info", act = it) }
        onPip?.let { add("pip", "Picture in picture", act = it) }
    }
    if (state.playing || state.busy && state.watching != null) onStop?.let { add("stop", "Stop", "Frees the tuner", it) }
    dvr.indicatorLabel()?.let { add("activity", "Recording activity", it, onActivity) }
    if (!state.busy) add("refresh", "Refresh channels", act = onRefresh)
    add("protected", if (hideProtected) "Show protected channels" else "Hide protected channels", "Channels this server cannot play", onProtected)
    if (state.message.contains("leanup")) add("cleanup", "Retry cleanup", "The last channel has not confirmed that it stopped", onCleanup)
    onReport?.let { add("report", "Report a problem", act = it) }
}
