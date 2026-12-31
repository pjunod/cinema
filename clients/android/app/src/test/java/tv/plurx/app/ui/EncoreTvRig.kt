package tv.plurx.app.ui

import android.app.Application
import androidx.activity.ComponentActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.InputModeManager
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isFocused
import androidx.compose.ui.test.isRoot
import androidx.compose.ui.test.junit4.AndroidComposeTestRule
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.performKeyInput
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.pressKey
import androidx.compose.ui.text.AnnotatedString
import androidx.navigation.NavHostController
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.rememberNavController
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.rules.ActivityScenarioRule
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.flow.MutableStateFlow
import org.robolectric.shadows.ShadowLooper
import tv.plurx.app.data.PlurxApi
import tv.plurx.app.data.ViewerLayout
import tv.plurx.app.ui.components.LocalTvFocusStyle
import tv.plurx.app.ui.components.TvFocusStyle
import tv.plurx.app.ui.theme.PlurxTheme

/**
 * How long a page test waits for a state it expects. A wait ends as soon as the
 * state is there, so this only bounds a failure. 10 s was too short for a CI
 * host that stalled: three tests that take 2 s timed out together (run 23039).
 */
internal const val UI_WAIT_MS = 30_000L

/**
 * Encore's television pages under test: a view model whose server answers
 * from the test, one page in a navigation host as MainNav would hold it, and
 * a remote. Every move after the first focus is a real key press.
 */
@OptIn(ExperimentalComposeUiApi::class, ExperimentalTestApi::class)
internal class EncoreTvRig(private val compose: AndroidComposeTestRule<ActivityScenarioRule<ComponentActivity>, ComponentActivity>) {
    lateinit var nav: NavHostController
    private lateinit var input: InputModeManager

    /** What the server was asked for, in order: the call's name and its arguments. */
    val asked: MutableList<Pair<String, List<Any?>>> = java.util.concurrent.CopyOnWriteArrayList()

    fun viewModel(layout: ViewerLayout = ViewerLayout.Encore, answer: (String, List<Any?>) -> Any): AppViewModel {
        val app = ApplicationProvider.getApplicationContext<Application>()
        tv.plurx.app.data.offline.OfflineDownloads.initialize(app)
        tv.plurx.app.data.offline.OfflineBooks.initialize(app)
        val vm = AppViewModel(app)
        compose.waitUntil(UI_WAIT_MS) { ShadowLooper.idleMainLooper(); vm.phase.value != Phase.Loading }
        compose.runOnIdle { vm.setLayout(layout) }
        compose.waitUntil(UI_WAIT_MS) { ShadowLooper.idleMainLooper(); vm.preferences.value.layout == layout }
        val api = java.lang.reflect.Proxy.newProxyInstance(javaClass.classLoader, arrayOf(PlurxApi::class.java)) { _, method, arguments ->
            // The last argument of a suspend call is its continuation.
            val given = arguments.orEmpty().toList().dropLast(1)
            asked += method.name to given
            answer(method.name, given)
        }
        AppViewModel::class.java.getDeclaredField("api").apply { isAccessible = true }.set(vm, api)
        return vm
    }

    @Suppress("UNCHECKED_CAST")
    fun home(vm: AppViewModel, state: HomeState) {
        // A state given without a layout stands for the standard Home, which is what the app draws when the layout cannot be read.
        @Suppress("NAME_SHADOWING") val state = if (state.homeRows == null) state.copy(homeRowsFailed = true) else state
        (AppViewModel::class.java.getDeclaredField("_home").apply { isAccessible = true }.get(vm) as MutableStateFlow<HomeState>).value = state
    }

    /** [page] as a tab's first page, under a "detail" page it can open. [touch] is a phone or a tablet instead of a television. */
    fun host(encore: Boolean = true, touch: Boolean = false, page: @Composable () -> Unit) {
        // A television is never in touch mode, in any of its windows.
        InstrumentationRegistry.getInstrumentation().setInTouchMode(touch)
        compose.setContent {
            input = LocalInputModeManager.current
            if (!touch) SideEffect { input.requestInputMode(InputMode.Keyboard) }
            nav = rememberNavController()
            PlurxTheme {
                CompositionLocalProvider(
                    LocalTvFocusStyle provides TvFocusStyle.Marquee, LocalEncoreTv provides (encore && !touch), LocalEncoreTouch provides (encore && touch),
                    LocalPageEdge provides if (touch) encoreEdge(FormFactor.Compact) else EncoreTvEdge, LocalTabRoot provides true,
                ) {
                    NavHost(nav, "page", encorePageFocus()) {
                        composable("page") { page() }
                        composable("detail") { androidx.compose.material3.Text("The title page") }
                    }
                }
            }
        }
        settle()
    }

    fun settle() = repeat(3) {
        ShadowLooper.idleMainLooper()
        compose.mainClock.advanceTimeBy(500)
        compose.waitForIdle()
    }

    /** What a touch on [text] does; the front window's, when there are two. */
    fun tap(text: String) {
        compose.onAllNodes((hasText(text) or hasContentDescription(text)) and hasClickAction()).onLast().performSemanticsAction(SemanticsActions.OnClick)
        settle()
    }

    fun press(key: Key, times: Int = 1) = repeat(times) {
        // The last root is the window in front: a panel, when one is open.
        compose.onAllNodes(isRoot()).onLast().performKeyInput { pressKey(key) }
        settle()
    }

    /** The words on the focused control; under an open panel, the panel's. */
    val focused: String get() = compose.onAllNodes(isFocused()).fetchSemanticsNodes().takeLast(1).joinToString { node ->
        node.config.getOrNull(SemanticsProperties.Text)?.joinToString(" ") { it.text }
            ?: node.config.getOrNull(SemanticsProperties.ContentDescription)?.joinToString(" ").orEmpty()
    }

    /** Whether [text] is on screen, as words or as what a pill is called aloud. */
    fun shows(text: String): Boolean =
        compose.onAllNodes(hasText(text, substring = true) or hasContentDescription(text, substring = true)).fetchSemanticsNodes().isNotEmpty()

    /** Waits for [text], for a page whose data is put together off the main thread. */
    fun await(text: String) { compose.waitUntil(UI_WAIT_MS) { ShadowLooper.idleMainLooper(); shows(text) }; settle() }

    /** Puts [text] in the page's text field, as a keyboard would. */
    fun type(text: String) { compose.onNode(hasSetTextAction()).performSemanticsAction(SemanticsActions.SetText) { it(AnnotatedString(text)) }; settle() }

    /** Whether focus is on a text field. */
    val typing: Boolean get() = compose.onAllNodes(isFocused() and hasSetTextAction()).fetchSemanticsNodes().isNotEmpty()

    fun focus(text: String) { compose.onNode(hasText(text) or hasContentDescription(text)).performSemanticsAction(SemanticsActions.RequestFocus); settle() }

    /** Back as the front window hears it. */
    fun pressBack() { compose.runOnIdle { (org.robolectric.shadows.ShadowDialog.getLatestDialog()?.takeIf { it.isShowing } as? androidx.activity.ComponentDialog)?.onBackPressedDispatcher?.onBackPressed() ?: compose.activity.onBackPressedDispatcher.onBackPressed() }; settle() }

    fun back() { compose.runOnIdle { nav.popBackStack() }; settle() }
}
