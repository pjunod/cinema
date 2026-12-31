package tv.plurx.app.setupcheck

import android.content.Context
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import tv.plurx.app.data.Caps
import tv.plurx.app.data.DeviceCaps
import tv.plurx.app.data.SettingsStore
import tv.plurx.app.player.isTelevision
import tv.plurx.app.ui.EncoreButton
import tv.plurx.app.ui.EncoreReadable
import tv.plurx.app.ui.EncoreRow
import tv.plurx.app.ui.EncoreSettingHeight
import tv.plurx.app.ui.EncoreSettingScale
import tv.plurx.app.ui.EncoreTvBottom
import tv.plurx.app.ui.EncoreTvEdge
import tv.plurx.app.ui.LocalEncoreTouch
import tv.plurx.app.ui.LocalEncoreTv
import tv.plurx.app.ui.TouchSettingsCard
import tv.plurx.app.ui.TouchSettingsPage
import tv.plurx.app.ui.components.RequestInitialFocus
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg
import tv.plurx.app.ui.theme.Outline
import tv.plurx.app.ui.theme.Surface as SurfaceColor
import java.text.DateFormat
import java.util.Date

/** Where the page gets what it does not decide itself. */
internal interface SetupSource {
    /** The document Cinema plans films with, or null when the probe failed. */
    suspend fun caps(context: Context): DeviceCaps?
    /** The sound formats the output in use refused lately. */
    suspend fun refused(context: Context): Set<String> = emptySet()
    suspend fun device(context: Context): DeviceReadings
    /** Starts [check]'s clip. Called from a press and nowhere else. */
    fun play(context: Context, check: SetupCheck): SetupClipRun
}

internal object ThisDevice : SetupSource {
    override suspend fun caps(context: Context) = runCatching { Caps.snapshot(context).document }.getOrNull()
    override suspend fun refused(context: Context) = runCatching { Caps.refusedPassthrough(context) }.getOrDefault(emptySet())
    override suspend fun device(context: Context) = withContext(Dispatchers.IO) { readDevice(context) }
    override fun play(context: Context, check: SetupCheck): SetupClipRun = MediaSetupClipRun(context, check)
}

/**
 * Settings → Help → Setup check. One page for a television and for touch, in
 * every layout: the list, one check, and its clip over the whole screen.
 *
 * Focus map: docs/clients/ENCORE-TV-FOCUS-MAPS.md §1, "Setup check".
 */
@Composable
internal fun SetupCheckScreen(onBack: () -> Unit, source: SetupSource = ThisDevice) {
    val context = LocalContext.current
    val television = isTelevision(context)
    val store = remember(context) { SettingsStore(context) }
    val results by remember(store) { store.setupCheckResults.map(SetupResults::fromStorage) }.collectAsState(SetupResults())
    val scope = rememberCoroutineScope()

    var openId by rememberSaveable { mutableStateOf<String?>(null) }
    // The row focus goes back to.
    var lastId by rememberSaveable { mutableStateOf<String?>(null) }
    // Never saved: a clip that was cut short is not started again by itself.
    var run by remember { mutableStateOf<SetupClipRun?>(null) }
    var end by remember { mutableStateOf<ClipEnd?>(null) }
    var answered by remember { mutableStateOf(false) }

    // The output and the settings can change while the page is away, or behind a clip.
    var reads by remember { mutableIntStateOf(0) }
    var probed by remember { mutableStateOf(false) }
    var support by remember { mutableStateOf<Map<SetupCheck, ClipSupport>>(emptyMap()) }
    var readings by remember { mutableStateOf<DeviceReadings?>(null) }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { reads++ }
    LaunchedEffect(reads) {
        // A page that has only just been drawn is resumed next.
        if (reads == 0) return@LaunchedEffect
        val caps = source.caps(context)
        val refused = source.refused(context)
        // A probe that failed rules nothing out; the clip itself then says whether it plays.
        support = caps?.let { SetupCheck.entries.associateWith { check -> clipSupport(check, it, refused) } }.orEmpty()
        probed = true
        readings = source.device(context)
    }

    fun stop() {
        run?.release()
        run = null
    }
    // Every way out lets the clip go. A stopped page is not composed again until it returns, so that one is told directly.
    LifecycleEventEffect(Lifecycle.Event.ON_STOP) { stop() }
    DisposableEffect(Unit) { onDispose { stop() } }

    val open = SetupCheck.of(openId)
    fun show(check: SetupCheck?) {
        stop()
        end = null
        answered = false
        check?.let { lastId = it.id }
        openId = check?.id
    }

    val clip = run
    if (clip != null && open != null) {
        SetupClipView(
            open, clip, television,
            onEnd = { end = clip.end; stop(); reads++ },
            onExit = ::stop,
        )
        return
    }

    BackHandler(enabled = open != null) { show(null) }
    val list = rememberScrollState()
    CompositionLocalProvider(LocalEncoreTouch provides !television) {
        if (open == null) SetupPage("Setup check", television, onBack, list) {
            CheckList(results, support, readings, television, lastId, ::show)
        } else key(open) { SetupPage(open.label, television, { show(null) }) {
            CheckPage(
                check = open, television = television, probed = probed, support = support[open], result = results[open],
                end = end, answered = answered, next = nextCheck(open, support),
                onPlay = { if (run == null) { end = null; answered = false; run = source.play(context, open) } },
                onAnswer = { answer, observed ->
                    end = null
                    answered = true
                    val result = SetupResult(answer, observed, System.currentTimeMillis())
                    // Kept even when the next press leaves the page.
                    scope.launch(start = CoroutineStart.UNDISPATCHED) {
                        withContext(NonCancellable) {
                            store.changeSetupCheckResults { SetupResults.fromStorage(it).with(open, result).toStorage() }
                        }
                    }
                },
                onShow = ::show,
            )
        } }
    }
}

@Composable
private fun SetupPage(title: String, television: Boolean, onBack: () -> Unit, scroll: ScrollState = rememberScrollState(), content: @Composable ColumnScope.() -> Unit) {
    if (!television) return TouchSettingsPage(title, onBack, scroll, content)
    Column(
        // Encore's pill keeps the top of the screen clear; the other layouts leave that to the page.
        Modifier.fillMaxSize().verticalScroll(scroll)
            .padding(start = EncoreTvEdge, end = EncoreTvEdge, top = if (LocalEncoreTv.current) 4.dp else EncoreTvBottom, bottom = EncoreTvBottom),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text(title, color = OnBg, fontSize = 22.sp, lineHeight = 27.sp, fontWeight = FontWeight.Bold, modifier = Modifier.padding(start = 14.dp).semantics { heading() })
        content()
    }
}

/** Rows that belong together, in a card under [title]. */
@Composable
private fun SetupGroup(title: String, rows: @Composable ColumnScope.() -> Unit) {
    if (LocalEncoreTouch.current) return TouchSettingsCard(title, rows)
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(title, color = Muted, style = MaterialTheme.typography.labelLarge, modifier = Modifier.padding(start = 14.dp).semantics { heading() })
        Column(Modifier.fillMaxWidth().background(SurfaceColor, MaterialTheme.shapes.large).border(1.dp, Outline, MaterialTheme.shapes.large).padding(6.dp), content = rows)
    }
}

/** On touch the hairlines between rows are the card's colour, so each row paints its own ground. */
@Composable
private fun rowGround(): Modifier = if (LocalEncoreTouch.current) Modifier.background(SurfaceColor) else Modifier

@Composable
private fun ColumnScope.CheckList(
    results: SetupResults, support: Map<SetupCheck, ClipSupport>, readings: DeviceReadings?, television: Boolean, lastId: String?, onOpen: (SetupCheck) -> Unit,
) {
    val arrival = remember { FocusRequester() }
    val first = SetupCheck.of(lastId) ?: SetupCheck.entries.first()
    if (television) RequestInitialFocus(arrival)
    Text(
        "Short clips to check this device, its screen and its speakers. You say what you saw or heard. " + setupSummary(results, support) + ".",
        color = Muted, fontSize = 14.sp, lineHeight = 19.sp, modifier = Modifier.padding(horizontal = if (television) 14.dp else 4.dp).widthIn(max = 720.dp),
    )
    listOf("Sound" to true, "Picture" to false).forEach { (title, sound) ->
        SetupGroup(title) {
            SetupCheck.entries.filter { it.sound == sound }.forEach { check ->
                val here = support[check]
                val result = results[check]
                EncoreRow(
                    check.label,
                    (here as? ClipSupport.NotHere)?.reason ?: result?.let { "Answered ${answeredOn(it)}" },
                    { onOpen(check) },
                    (if (check == first) Modifier.focusRequester(arrival) else Modifier).then(rowGround()),
                    value = setupStatus(result, here), chevron = true, minHeight = EncoreSettingHeight, scale = EncoreSettingScale,
                )
            }
        }
    }
    SetupGroup("This device") {
        if (readings == null) Fact("Reading its settings…", null)
        else deviceFacts(readings, television).forEach { fact -> Fact(fact.label, fact.value, fact.note, fact.change) }
    }
}

/** Something stated and not set here. The remote stops on it, so the page scrolls. */
@Composable
private fun Fact(label: String, value: String?, vararg notes: String?) {
    @Composable fun words() = Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text(label, color = OnBg, fontSize = 15.sp, lineHeight = 19.sp, fontWeight = FontWeight.SemiBold)
        value?.let { Text(it, color = OnBg, fontSize = 14.sp, lineHeight = 18.sp) }
        notes.filterNotNull().forEach { Text(it, color = Muted, fontSize = 13.sp, lineHeight = 17.sp) }
    }
    if (LocalEncoreTouch.current) Column(Modifier.fillMaxWidth().background(SurfaceColor).padding(horizontal = 14.dp, vertical = 10.dp)) { words() }
    else EncoreReadable { words() }
}

@Composable
private fun ColumnScope.CheckPage(
    check: SetupCheck,
    television: Boolean,
    probed: Boolean,
    support: ClipSupport?,
    result: SetupResult?,
    end: ClipEnd?,
    answered: Boolean,
    next: SetupCheck?,
    onPlay: () -> Unit,
    onAnswer: (SetupAnswer, List<SetupObserved>) -> Unit,
    /** Another check, or the list. */
    onShow: (SetupCheck?) -> Unit,
) {
    val arrival = remember { FocusRequester() }
    val asking = end as? ClipEnd.Played
    val refused = support as? ClipSupport.NotHere
    // The page changes under focus: a question, its answer, another check.
    if (television) RequestInitialFocus(arrival, token = listOf(check, asking != null, answered, refused != null))
    val inset = Modifier.padding(horizontal = if (television) 14.dp else 4.dp).widthIn(max = 720.dp)

    Text(check.cue, color = OnBg, fontSize = 16.sp, lineHeight = 22.sp, modifier = inset)
    if (check.sound && refused == null) Text(LOW_VOLUME, color = OnBg, fontSize = 16.sp, lineHeight = 22.sp, fontWeight = FontWeight.SemiBold, modifier = inset)
    (support as? ClipSupport.Plays)?.note?.let { Text(it, color = Muted, fontSize = 14.sp, lineHeight = 19.sp, modifier = inset) }
    refused?.let { Text("Not supported here. ${it.reason}", color = OnBg, fontSize = 15.sp, lineHeight = 20.sp, modifier = inset) }
    (end as? ClipEnd.Failed)?.let { Text(it.why, color = MaterialTheme.colorScheme.error, fontSize = 15.sp, lineHeight = 20.sp, modifier = inset) }

    if (asking != null) {
        Text(if (check.sound) "What did you hear?" else "What did you see?", color = OnBg, fontSize = 18.sp, lineHeight = 24.sp, fontWeight = FontWeight.SemiBold, modifier = inset.semantics { heading() })
        // The remote arrives between the two answers, so a press too many says neither.
        SetupButtons(
            television, arrival,
            listOf(
                SetupButton(check.expected) { onAnswer(SetupAnswer.Expected, asking.observed) },
                SetupButton(SetupAnswer.NotSure.label, arrival = true) { onAnswer(SetupAnswer.NotSure, asking.observed) },
                SetupButton(check.wrong) { onAnswer(SetupAnswer.Wrong, asking.observed) },
                SetupButton("Play again", act = onPlay),
            ),
        )
        return
    }

    // Once a check is answered, or cannot play, the way on is the next one.
    val onward = answered || refused != null
    SetupButtons(
        television, arrival,
        listOfNotNull(
            SetupButton(
                if (!probed) "Checking this device…" else if (result == null && end == null) "Play" else "Play again",
                primary = !answered, arrival = !onward,
            ) { if (probed) onPlay() }.takeIf { refused == null },
            SetupButton(if (next != null) "Next check" else "All checks", primary = answered, arrival = onward) { onShow(next) },
        ),
    )

    if (result != null && refused == null) {
        SetupGroup("Your answer, ${answeredOn(result)}") {
            Fact(
                when (result.answer) { SetupAnswer.Expected -> check.expected; SetupAnswer.Wrong -> check.wrong; SetupAnswer.NotSure -> SetupAnswer.NotSure.label },
                null, check.advice.takeIf { result.answer == SetupAnswer.Wrong },
            )
        }
        SetupGroup("What this device reported during that clip") {
            result.observed.forEach { Fact(it.label, it.value ?: "Not known", it.note) }
            Fact("These are this device's own words. They do not show that the picture or the sound was right.", null)
        }
    }
}

/** [arrival] is where a remote starts among them. */
private class SetupButton(val label: String, val primary: Boolean = false, val arrival: Boolean = false, val act: () -> Unit)

/** Side by side for a remote, one under another for a finger. */
@Composable
private fun SetupButtons(television: Boolean, arrival: FocusRequester, buttons: List<SetupButton>) {
    @Composable fun Buttons(modifier: Modifier) = buttons.forEach {
        EncoreButton(it.label, it.act, if (it.arrival) modifier.focusRequester(arrival) else modifier, primary = it.primary)
    }
    if (television) FlowRow(
        Modifier.padding(horizontal = 14.dp, vertical = 4.dp), horizontalArrangement = Arrangement.spacedBy(12.dp), verticalArrangement = Arrangement.spacedBy(12.dp),
    ) { Buttons(Modifier) }
    else Column(Modifier.fillMaxWidth().widthIn(max = 480.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) { Buttons(Modifier.fillMaxWidth()) }
}

private fun answeredOn(result: SetupResult): String = DateFormat.getDateInstance(DateFormat.MEDIUM).format(Date(result.atMs))
