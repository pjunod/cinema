package tv.plurx.app.player

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.systemBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import tv.plurx.app.ui.components.TvIconButton
import tv.plurx.app.ui.components.tvFocusRing
import tv.plurx.app.ui.theme.VideoChrome

/*
 * The transport in a region of its own (docs/clients/ANDROID-FOLDABLES.md §3).
 *
 * A dock is one column: heading, details, timeline, buttons, options. Nothing
 * in it is placed over anything else, so no text can run into another at any
 * dock size, text size or title length. The controls have fixed places at the
 * bottom, under the thumbs; the details take what is left and give it up
 * first (docs/clients/UI-DESIGN-REFERENCE.md §1, §2).
 */

/** One secondary action. The overlay draws its icon; a dock adds its [label]. */
internal data class PlayerOption(
    val icon: ImageVector,
    /** The whole phrase, for a screen reader. */
    val description: String,
    val label: String,
    val modifier: Modifier = Modifier,
    val onClick: () -> Unit,
)

/** Width from which a dock has room for the pills beside the title. */
private val WideDock = 600.dp

private val DockMargin = 24.dp
private val NarrowDockMargin = 16.dp

/** Every docked target is at least this tall (UI-DESIGN-REFERENCE §2). */
internal val DockTarget = 48.dp

private fun dockMargin(width: Dp): Dp = if (width >= WideDock) DockMargin else NarrowDockMargin

/**
 * A camera in the window's edge, and the system bars while they show (a split
 * screen keeps them). Hidden bars and a plain edge are zero.
 */
internal val stageInsets: WindowInsets
    @Composable get() = WindowInsets.systemBars.union(WindowInsets.displayCutout)

@Composable
internal fun Modifier.edgePadding(sides: WindowInsetsSides): Modifier = windowInsetsPadding(stageInsets.only(sides))

/** What is playing: the same words and chips wherever a docked stage writes them. */
@Composable
internal fun DockHeading(
    title: String,
    context: String?,
    overview: String?,
    wide: Boolean,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
    hasFacts: Boolean,
    /** A switch for the whole dock, at the end of the title's line. */
    action: PlayerOption? = null,
    facts: @Composable () -> Unit,
) {
    val chrome = VideoChrome
    Column(modifier, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            // The arrow's glyph, not its target, lines up with the text below.
            DockClose(onClose, Modifier.offset(x = (-12).dp))
            DockTitle(title, MaterialTheme.typography.titleLarge, Modifier.weight(1f).offset(x = (-8).dp))
            if (wide && hasFacts) DockChips(Modifier.padding(start = 16.dp).widthIn(max = 400.dp), Alignment.End, facts)
            action?.let { DockOption(it, Modifier.padding(start = 8.dp).widthIn(min = 72.dp)) }
        }
        // Everything under the title yields before the controls do.
        Column(Modifier.weight(1f, fill = false), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (!wide && hasFacts) DockChips(Modifier, Alignment.Start, facts)
            context?.let {
                FittedText(it, chrome.muted, MaterialTheme.typography.bodyMedium, maxLines = 1)
            }
            overview?.trim()?.takeIf { it.isNotEmpty() }?.let {
                FittedText(it, chrome.text, MaterialTheme.typography.bodyMedium, maxLines = 3, Modifier.weight(1f, fill = false).widthIn(max = 720.dp))
            }
        }
    }
}

@Composable
private fun DockClose(onClose: () -> Unit, modifier: Modifier = Modifier) {
    TvIconButton(onClick = onClose, modifier = modifier) {
        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Close", tint = VideoChrome.text)
    }
}

@Composable
private fun DockTitle(title: String, style: TextStyle, modifier: Modifier) {
    Text(
        title,
        color = VideoChrome.text,
        style = style,
        fontWeight = FontWeight.Bold,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
        modifier = modifier,
    )
}

/** Chips in wrapped lines; a line the room does not hold is left out, and the info panel still says it. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun DockChips(modifier: Modifier, align: Alignment.Horizontal, chips: @Composable () -> Unit) {
    FlowRow(
        modifier,
        horizontalArrangement = Arrangement.spacedBy(8.dp, align),
        verticalArrangement = Arrangement.spacedBy(4.dp),
        itemVerticalAlignment = Alignment.CenterVertically,
    ) { chips() }
}

/** As many whole lines as the room holds, up to [maxLines]; nothing when not even one fits. */
@Composable
internal fun FittedText(text: String, color: Color, style: TextStyle, maxLines: Int, modifier: Modifier = Modifier) {
    BoxWithConstraints(modifier) {
        val line = with(LocalDensity.current) { (if (style.lineHeight.isSp) style.lineHeight else style.fontSize * 1.3f).toDp() }
        val lines = if (maxHeight == Dp.Infinity) maxLines else (maxHeight / line).toInt().coerceAtMost(maxLines)
        if (lines > 0) Text(text, color = color, style = style, maxLines = lines, overflow = TextOverflow.Ellipsis)
    }
}

/** Icon over label, all the same width: what each option is without guessing. */
@Composable
internal fun DockOptions(options: List<PlayerOption>, modifier: Modifier = Modifier) {
    val chrome = VideoChrome
    // No gaps: seven options at a small clamshell's width leave none to spare.
    Row(modifier.widthIn(max = 560.dp).fillMaxWidth()) {
        options.forEach { option -> DockOption(option, Modifier.weight(1f)) }
    }
}

@Composable
internal fun DockOption(option: PlayerOption, modifier: Modifier = Modifier) {
    val chrome = VideoChrome
    Column(
        option.modifier
            .then(modifier)
            .heightIn(min = DockTarget)
            .tvFocusRing(MaterialTheme.shapes.medium)
            .clickable(role = Role.Button, onClick = option.onClick)
            .padding(vertical = 4.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp, Alignment.CenterVertically),
    ) {
        Icon(option.icon, contentDescription = option.description, tint = chrome.text)
        Text(
            option.label,
            color = chrome.muted,
            style = MaterialTheme.typography.labelMedium,
            textAlign = TextAlign.Center,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.testTag("player-option-label").clearAndSetSemantics {},
        )
    }
}

/** The whole docked transport, in the regions [stage] gives it. */
@Composable
internal fun DockedTransport(
    stage: PlayerStage,
    window: DpSize,
    onClose: () -> Unit,
    options: List<PlayerOption>,
    title: String,
    heading: @Composable (Modifier, wide: Boolean) -> Unit,
    timeline: @Composable (touchHeight: Dp) -> Unit,
    buttons: @Composable (scale: Float) -> Unit,
    notice: @Composable () -> Unit,
    /** Half folded on a table, the touchpad in place of the timeline and buttons (PlayerTouchpad.kt). */
    pad: (@Composable (Modifier) -> Unit)? = null,
    thinTimeline: @Composable (Modifier) -> Unit = {},
    /** Over the picture while a seek is pending, half folded on a table. */
    preview: (@Composable (Modifier) -> Unit)? = null,
) {
    if (stage is PlayerStage.Cover) {
        ShortTransport(title, onClose, options, timeline, buttons, notice, stage.dockModifier())
        return
    }
    val width = if (stage is PlayerStage.Companion) stage.splitStart else window.width
    val margin = dockMargin(width)
    if (stage is PlayerStage.Tabletop) preview?.let { it(Modifier.fillMaxWidth().height(stage.pictureBottom)) }
    if (stage is PlayerStage.Tabletop && pad != null) {
        TouchpadDock(stage, margin, width >= WideDock, heading, thinTimeline, pad, options)
        return
    }
    Box(Modifier.fillMaxSize()) {
        if (stage is PlayerStage.Tabletop && stage.headingAboveHinge) {
            heading(
                Modifier.padding(top = stage.pictureBottom).fillMaxWidth().height(stage.hinge - stage.pictureBottom)
                    .edgePadding(WindowInsetsSides.Horizontal)
                    .padding(horizontal = margin).padding(bottom = 8.dp),
                width >= WideDock,
            )
        }
        Column(
            stage.dockModifier()
                // Over the season list the dock does not reach the window's edge.
                .edgePadding(if (stage is PlayerStage.Tabletop && stage.hasCompanion) WindowInsetsSides.Horizontal else WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom)
                .padding(horizontal = margin)
                .padding(top = 8.dp, bottom = 12.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            if (stage.headingAboveHinge) Spacer(Modifier.weight(1f))
            else heading(Modifier.fillMaxWidth().weight(1f), width >= WideDock)
            timeline(DockTarget)
            Spacer(Modifier.height(8.dp))
            buttons(stage.transportScale(window.width, window.height))
            Spacer(Modifier.height(16.dp))
            DockOptions(options)
            // A dock that holds the controls alone centres them.
            if (stage.headingAboveHinge && !stage.hasCompanion) Spacer(Modifier.weight(1f))
        }
    }
}

/**
 * The transport for a window too short for the other: the title with the
 * options beside it, the timeline and the buttons, [CoverTransportHeight]
 * tall. Under the picture on a cover screen, over it where there is no strip.
 */
@Composable
internal fun ShortTransport(
    title: String,
    onClose: () -> Unit,
    options: List<PlayerOption>,
    timeline: @Composable (touchHeight: Dp) -> Unit,
    buttons: @Composable (scale: Float) -> Unit,
    /** A pending enhancement's ring, where there is no room for its chip. */
    notice: @Composable () -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(
        modifier
            .edgePadding(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom)
            .padding(horizontal = NarrowDockMargin)
            .padding(bottom = 8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Row(Modifier.height(DockTarget), verticalAlignment = Alignment.CenterVertically) {
            DockClose(onClose, Modifier.offset(x = (-12).dp))
            DockTitle(title, MaterialTheme.typography.titleMedium, Modifier.weight(1f).offset(x = (-8).dp))
            notice()
            options.forEach { option ->
                TvIconButton(onClick = option.onClick, modifier = option.modifier) {
                    Icon(option.icon, contentDescription = option.description, tint = VideoChrome.text)
                }
            }
        }
        timeline(DockTarget)
        buttons(1f)
    }
}
