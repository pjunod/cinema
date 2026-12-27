package tv.plurx.app.ui

import android.app.Activity
import android.app.Application
import android.content.Context
import android.content.SharedPreferences
import android.content.res.Configuration
import android.os.Bundle
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.view.inspector.WindowInspector
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.node.RootForTest
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsNode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getAllSemanticsNodes
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.text.TextLayoutResult
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.emptyPreferences
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import tv.plurx.app.MainActivity
import java.io.File
import java.security.MessageDigest

private val instrumentation get() = InstrumentationRegistry.getInstrumentation()

/** One element as a viewer or a screen reader meets it, in screen pixels. */
internal data class WalkNode(
    val window: Int,
    val id: Int,
    val label: String,
    val role: Role?,
    val tags: List<String>,
    val focused: Boolean,
    val selected: Boolean,
    /** Takes focus or a press, unlike a caption beside such an element. */
    val actionable: Boolean,
    val editable: Boolean,
    /** The whole element, even where a scrolled list hides it. */
    val frame: Rect,
    /** The part of it on screen. */
    val visible: Rect,
    /** Answers a tap, unlike a scrolling list, which only takes focus. */
    val tappable: Boolean = false,
    val heading: Boolean = false,
) {
    val inRail get() = "marquee-rail" in tags
    val inPill get() = "marquee-tv-tabs" in tags || "marquee-tv-settings" in tags
    val inPhoneBar get() = "marquee-tabbar" in tags
    val onScreen get() = visible.width > 1f && visible.height > 1f
    override fun toString() = "\"${label.take(90)}\" role=${role ?: "none"} at ${frame.left.toInt()},${frame.top.toInt()} " +
        "${frame.width.toInt()}x${frame.height.toInt()}" + tags.firstOrNull()?.let { " tag=$it" }.orEmpty()
}

internal class WalkScreen(val nodes: List<WalkNode>, private val focusedView: String?) {
    /** The focused element of the window that takes the keys. */
    val focus: WalkNode? = nodes.lastOrNull { it.focused }
    val description get() = focus?.toString() ?: "no element (view: ${focusedView ?: "none"})"
    fun find(match: (WalkNode) -> Boolean): WalkNode? = nodes.firstOrNull { it.onScreen && match(it) } ?: nodes.firstOrNull(match)

    companion object {
        /**
         * Reads the semantics of the app's front window directly from its
         * Compose views. Not a Compose test rule: a rule takes over the frame
         * clock, and the walk is a look at the app at its own speed.
         */
        fun read(): WalkScreen {
            val nodes = mutableListOf<WalkNode>()
            var view: String? = null
            instrumentation.runOnMainSync {
                val front = frontWindow() ?: return@runOnMainSync
                view = front.findFocus()?.javaClass?.simpleName
                roots(front).forEach { (owner, host) ->
                    val at = IntArray(2).also(host::getLocationOnScreen)
                    owner.semanticsOwner.getAllSemanticsNodes(mergingEnabled = true).forEach { nodes += node(it, System.identityHashCode(front), at) }
                }
            }
            return WalkScreen(nodes, view)
        }

        /** The app's window that takes the keys. Main thread only. */
        fun frontWindow(): View? = WindowInspector.getGlobalWindowViews().filter { it.isAttachedToWindow && it.isShown }
            .let { windows -> windows.lastOrNull { it.hasWindowFocus() } ?: windows.lastOrNull() }

        private fun roots(view: View): List<Pair<RootForTest, View>> = buildList {
            if (view is RootForTest) add(view to view)
            if (view is ViewGroup) for (index in 0 until view.childCount) addAll(roots(view.getChildAt(index)))
        }

        private fun node(node: SemanticsNode, window: Int, at: IntArray): WalkNode {
            val config = node.config
            val text = config.getOrNull(SemanticsProperties.ContentDescription).orEmpty() +
                config.getOrNull(SemanticsProperties.Text).orEmpty().map { it.text } +
                listOfNotNull(config.getOrNull(SemanticsProperties.EditableText)?.text?.takeIf { it.isNotEmpty() }?.let { "[$it]" },
                    config.getOrNull(SemanticsProperties.StateDescription))
            val tags = generateSequence(node) { it.parent }.mapNotNull { it.config.getOrNull(SemanticsProperties.TestTag) }.toList()
            val dx = at[0].toFloat()
            val dy = at[1].toFloat()
            val origin = node.positionInRoot
            return WalkNode(
                window, node.id, text.filter { it.isNotBlank() }.joinToString(" · ").replace('\n', ' '), config.getOrNull(SemanticsProperties.Role), tags,
                config.getOrNull(SemanticsProperties.Focused) == true, config.getOrNull(SemanticsProperties.Selected) == true,
                SemanticsProperties.Focused in config || SemanticsActions.OnClick in config, SemanticsProperties.EditableText in config,
                Rect(origin.x + dx, origin.y + dy, origin.x + dx + node.size.width, origin.y + dy + node.size.height),
                node.boundsInRoot.translate(dx, dy),
                SemanticsActions.OnClick in config && SemanticsProperties.Disabled !in config, SemanticsProperties.Heading in config,
            )
        }

        /** Every text of the front window that does not say all of its words, or whose last line does not fit its box. */
        fun cutTexts(): List<String> {
            val cut = mutableListOf<String>()
            instrumentation.runOnMainSync {
                val front = frontWindow() ?: return@runOnMainSync
                roots(front).forEach { (owner, _) ->
                    owner.semanticsOwner.getAllSemanticsNodes(mergingEnabled = false).filter { it.boundsInRoot.width > 1f && it.boundsInRoot.height > 1f }.forEach { node ->
                        val layouts = mutableListOf<TextLayoutResult>()
                        node.config.getOrNull(SemanticsActions.GetTextLayoutResult)?.action?.invoke(layouts)
                        layouts.filter { it.isLineEllipsized(it.lineCount - 1) || it.getLineEnd(it.lineCount - 1, visibleEnd = true) < it.layoutInput.text.text.trimEnd().length || it.multiParagraph.height > it.size.height + 2 }.forEach { cut += it.layoutInput.text.text.take(60) }
                    }
                }
            }
            return cut
        }

        /** What the system draws over [activity]'s window, in screen pixels: the page's safe part, and the keyboard's top edge if it is open. */
        fun safeArea(activity: Activity): SafeArea {
            var area: SafeArea? = null
            instrumentation.runOnMainSync {
                val view = activity.window.decorView
                val at = IntArray(2).also(view::getLocationOnScreen)
                val insets = view.rootWindowInsets
                val bars = insets.getInsets(WindowInsets.Type.statusBars() or WindowInsets.Type.navigationBars())
                val cutout = insets.getInsets(WindowInsets.Type.displayCutout())
                val ime = frontWindow()?.rootWindowInsets?.takeIf { it.isVisible(WindowInsets.Type.ime()) }?.getInsets(WindowInsets.Type.ime())?.bottom ?: 0
                val window = Rect(at[0].toFloat(), at[1].toFloat(), (at[0] + view.width).toFloat(), (at[1] + view.height).toFloat())
                area = SafeArea(
                    window,
                    Rect(window.left + maxOf(bars.left, cutout.left), window.top + maxOf(bars.top, cutout.top), window.right - maxOf(bars.right, cutout.right), window.bottom - maxOf(bars.bottom, cutout.bottom)),
                    if (ime > 0) window.bottom - ime else null, view.resources.displayMetrics.density,
                    "status bar ${insets.getInsets(WindowInsets.Type.statusBars())}, navigation bar ${insets.getInsets(WindowInsets.Type.navigationBars())}, " +
                        "cutout $cutout, gestures ${insets.getInsets(WindowInsets.Type.mandatorySystemGestures())}",
                )
            }
            return area!!
        }
    }
}

internal class SafeArea(val window: Rect, val safe: Rect, val keyboardTop: Float?, val density: Float, val description: String)

/**
 * Everything the installed app keeps as preferences: its DataStore and every
 * SharedPreferences file. Taken before the walk writes anything and put back
 * after the walk's activity is gone.
 */
internal class WalkStoredState(private val context: Context) {
    // SettingsStore keeps its DataStore private, and a second DataStore on the
    // same file is refused, so this is the only way to put back exactly what was there.
    @Suppress("UNCHECKED_CAST")
    private val store = Class.forName("tv.plurx.app.data.SettingsStoreKt").getDeclaredMethod("getDataStore", Context::class.java)
        .apply { isAccessible = true }.invoke(null, context) as DataStore<Preferences>
    private val settings = runBlocking { store.data.first() }
    private val shared = sharedNames().associateWith { read(it) }
    val before = describe()

    private fun sharedNames() = File(context.applicationInfo.dataDir, "shared_prefs").listFiles().orEmpty()
        .filter { it.extension == "xml" }.map { it.nameWithoutExtension }.sorted()
    private fun open(name: String): SharedPreferences = context.getSharedPreferences(name, Context.MODE_PRIVATE)
    private fun read(name: String): Map<String, Any?> = open(name).all.toMap()

    fun clearSettings() = runBlocking { store.updateData { emptyPreferences() } }

    @Suppress("UNCHECKED_CAST")
    fun restore() {
        runBlocking { store.updateData { settings } }
        sharedNames().forEach { name ->
            val saved = shared[name]
            if (saved == null) {
                open(name).edit().clear().commit()
                context.deleteSharedPreferences(name)
            } else if (saved != read(name)) {
                val edit = open(name).edit().clear()
                saved.forEach { (key, value) ->
                    when (value) {
                        is String -> edit.putString(key, value)
                        is Boolean -> edit.putBoolean(key, value)
                        is Int -> edit.putInt(key, value)
                        is Long -> edit.putLong(key, value)
                        is Float -> edit.putFloat(key, value)
                        is Set<*> -> edit.putStringSet(key, value as Set<String>)
                    }
                }
                edit.commit()
            }
        }
    }

    /** Every key with a digest of its value: enough to compare, nothing to leak. */
    fun describe(): String = buildString {
        fun line(owner: String, key: String, value: Any?) = appendLine("$owner  $key = ${digest(value.toString())}")
        runBlocking { store.data.first() }.asMap().entries.sortedBy { it.key.name }.forEach { line("datastore/plurx", it.key.name, it.value) }
        sharedNames().forEach { name -> read(name).toSortedMap().forEach { (key, value) -> line("shared_prefs/$name", key, value) } }
    }

    private fun digest(value: String) = MessageDigest.getInstance("SHA-256").digest(value.toByteArray()).take(6).joinToString("") { "%02x".format(it) }
}

/**
 * Gives the walk's activity a television's configuration before it draws, so
 * that a phone emulator can rehearse the remote's path. Used only when asked
 * (`encoreWalkRehearseTv`); a real television needs none of it.
 */
internal class TelevisionRehearsal(private val app: Application) : Application.ActivityLifecycleCallbacks, AutoCloseable {
    init { app.registerActivityLifecycleCallbacks(this) }
    override fun close() = app.unregisterActivityLifecycleCallbacks(this)
    @Suppress("DEPRECATION")
    override fun onActivityPreCreated(activity: Activity, state: Bundle?) {
        if (activity !is MainActivity) return
        listOf(activity.resources, app.resources).forEach { resources ->
            val television = Configuration(resources.configuration).apply {
                uiMode = uiMode and Configuration.UI_MODE_TYPE_MASK.inv() or Configuration.UI_MODE_TYPE_TELEVISION
            }
            resources.updateConfiguration(television, resources.displayMetrics)
        }
    }
    override fun onActivityCreated(activity: Activity, state: Bundle?) = Unit
    override fun onActivityStarted(activity: Activity) = Unit
    override fun onActivityResumed(activity: Activity) = Unit
    override fun onActivityPaused(activity: Activity) = Unit
    override fun onActivityStopped(activity: Activity) = Unit
    override fun onActivitySaveInstanceState(activity: Activity, state: Bundle) = Unit
    override fun onActivityDestroyed(activity: Activity) = Unit
}
