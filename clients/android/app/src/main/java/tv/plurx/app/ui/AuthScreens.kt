package tv.plurx.app.ui

import android.content.pm.PackageManager
import android.os.Build
import android.view.KeyEvent
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.semantics.SemanticsPropertyKey
import androidx.compose.ui.semantics.SemanticsPropertyReceiver
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning
import kotlinx.coroutines.launch
import tv.plurx.app.data.DiscoveredCluster
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.components.TvButton
import tv.plurx.app.ui.components.TvOutlinedButton
import tv.plurx.app.ui.components.TvTextButton
import tv.plurx.app.ui.theme.Palette

private const val LocalNetworkPermission = "android.permission.ACCESS_LOCAL_NETWORK"
internal val AuthTextEditingKey = SemanticsPropertyKey<Boolean>("AuthTextEditing")
internal var SemanticsPropertyReceiver.authTextEditing by AuthTextEditingKey

@Composable
private fun AuthScaffold(
    subtitle: String,
    error: String?,
    aside: (@Composable () -> Unit)? = null,
    content: @Composable androidx.compose.foundation.layout.ColumnScope.() -> Unit,
) {
    // A television (and any wide screen) puts the aside beside the form, where
    // it is on screen without the form having to scroll to it.
    val beside = LocalConfiguration.current.screenWidthDp >= 720
    Box(
        Modifier
            .fillMaxSize()
            .windowInsetsPadding(WindowInsets.safeDrawing)
            .imePadding()
            .padding(24.dp),
        contentAlignment = Alignment.Center,
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(48.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Column(
                modifier = Modifier.weight(1f, fill = false).widthIn(max = 420.dp).fillMaxWidth()
                    .verticalScroll(rememberScrollState()),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                Text("cinema", fontSize = 40.sp, color = Accent, style = MaterialTheme.typography.headlineMedium)
                Text(subtitle, color = Muted, style = MaterialTheme.typography.bodyMedium)
                content()
                if (error != null) {
                    Text(error, color = Accent, style = MaterialTheme.typography.labelMedium)
                }
                if (!beside) aside?.invoke()
            }
            if (beside) aside?.invoke()
        }
    }
}

@Composable
fun ConnectScreen(vm: AppViewModel, busy: Boolean, error: String?) {
    val context = LocalContext.current
    val discovery by vm.serverDiscovery.collectAsStateWithLifecycle()
    val clusterFacts by vm.clusterFacts.collectAsStateWithLifecycle()
    val clusters = remember(discovery.servers) { DiscoveredCluster.group(discovery.servers) }
    var expandedCluster by rememberSaveable { mutableStateOf<String?>(null) }
    var url by rememberSaveable { mutableStateOf(vm.origin) }
    var showManual by rememberSaveable { mutableStateOf(vm.origin.isNotBlank()) }
    var permissionDenied by rememberSaveable { mutableStateOf(false) }
    var qrError by rememberSaveable { mutableStateOf<String?>(null) }
    val formFactor = currentFormFactor()
    val canScanQr = formFactor != FormFactor.Television &&
        context.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)

    fun hasLocalNetworkPermission(): Boolean = Build.VERSION.SDK_INT < 37 ||
        ContextCompat.checkSelfPermission(context, LocalNetworkPermission) ==
        PackageManager.PERMISSION_GRANTED

    val permissionLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        permissionDenied = !granted
        if (granted) vm.startServerDiscovery()
    }

    LaunchedEffect(Unit) {
        if (hasLocalNetworkPermission()) {
            vm.startServerDiscovery()
        } else {
            permissionLauncher.launch(LocalNetworkPermission)
        }
    }
    DisposableEffect(Unit) {
        onDispose { vm.stopServerDiscovery() }
    }

    // Ask each server for its name, and whether it presents its nodes.
    LaunchedEffect(clusters) {
        clusters.forEach { cluster -> launch { vm.describe(cluster) } }
    }

    AuthScaffold("Servers on your network", error) {
        if (clusters.isEmpty()) {
            Row(
                modifier = Modifier.padding(vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.Center,
            ) {
                if (discovery.isSearching) {
                    CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                    Spacer(Modifier.width(10.dp))
                }
                Text(
                    if (discovery.isSearching) "Looking for Cinema…" else "No servers found",
                    color = Muted,
                    style = MaterialTheme.typography.bodyMedium,
                )
            }
        } else {
            Text(
                if (clusters.size == 1) "1 Cinema server found"
                else "${clusters.size} Cinema servers found",
                color = Muted,
                style = MaterialTheme.typography.labelMedium,
            )
            clusters.forEach { cluster ->
                val facts = cluster.clusterId?.let { clusterFacts[it] }
                key(cluster.id) {
                    ServerRow(
                        title = facts?.name?.trim()?.takeIf { it.isNotEmpty() } ?: cluster.fallbackTitle,
                        detail = if (cluster.nodes.size == 1) cluster.nodes.first().detail else "Cinema server",
                        enabled = !busy,
                        onClick = { vm.connect(cluster) },
                    )
                    // Nodes stay in the same single column as the servers, so
                    // the remote reaches them by moving down.
                    if (facts?.presentsNodes == true) {
                        val expanded = expandedCluster == cluster.id
                        TvTextButton(
                            onClick = { expandedCluster = if (expanded) null else cluster.id },
                            enabled = !busy,
                        ) { Text(if (expanded) "Hide nodes" else "Choose a node", color = Muted) }
                        if (expanded) {
                            cluster.nodes.forEach { node ->
                                key(node.id) {
                                    ServerRow(
                                        title = vm.nodeLabel(cluster, node),
                                        detail = "Use only this node",
                                        enabled = !busy,
                                        onClick = { vm.connect(cluster, node) },
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }

        TvTextButton(onClick = { showManual = !showManual }) {
            Text(if (showManual) "Hide manual setup" else "+ Add server manually", color = Muted)
        }

        if (canScanQr) {
            TvOutlinedButton(
                onClick = {
                    qrError = null
                    try {
                        val options = GmsBarcodeScannerOptions.Builder()
                            .setBarcodeFormats(Barcode.FORMAT_QR_CODE)
                            .enableAutoZoom()
                            .build()
                        GmsBarcodeScanning.getClient(context, options).startScan()
                            .addOnSuccessListener { barcode ->
                                val scannedOrigin = connectionOriginFromQr(barcode.rawValue.orEmpty())
                                if (scannedOrigin == null) {
                                    qrError = "That QR code doesn't contain a valid Cinema server address."
                                } else {
                                    url = scannedOrigin
                                    showManual = true
                                    vm.connect(scannedOrigin)
                                }
                            }
                            .addOnFailureListener {
                                qrError = "QR scanning is unavailable. You can still enter the server manually."
                            }
                    } catch (_: RuntimeException) {
                        qrError = "QR scanning is unavailable. You can still enter the server manually."
                    }
                },
                enabled = !busy,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("Scan server QR code")
            }
        }

        if (qrError != null) {
            Text(qrError!!, color = Accent, style = MaterialTheme.typography.labelMedium)
        }

        if (showManual) {
            AuthTextField(
                value = url,
                onValueChange = { url = it },
                label = "Server address",
                placeholder = "192.168.1.10:32400",
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Go),
                modifier = Modifier.fillMaxWidth(),
            )
            TvButton(
                onClick = { vm.connect(url) },
                enabled = !busy && url.isNotBlank(),
                modifier = Modifier.fillMaxWidth(),
            ) {
                if (busy) {
                    CircularProgressIndicator(
                        Modifier.padding(2.dp),
                        strokeWidth = 2.dp,
                        color = Palette.accentBadgeInk,
                    )
                } else {
                    Text("Connect")
                }
            }
            Text(
                "Enter a hostname or address. A bare host uses port 32400.",
                color = Muted,
                style = MaterialTheme.typography.labelMedium,
            )
        }

        if (permissionDenied) {
            Text(
                "Local-network access is off. Allow it to discover or connect to a server on this network.",
                color = Muted,
                style = MaterialTheme.typography.labelMedium,
            )
        } else if (discovery.error != null) {
            Text(discovery.error!!, color = Muted, style = MaterialTheme.typography.labelMedium)
        }

        TvTextButton(
            onClick = {
                if (hasLocalNetworkPermission()) {
                    vm.restartServerDiscovery()
                } else {
                    permissionLauncher.launch(LocalNetworkPermission)
                }
            },
            enabled = !busy,
        ) { Text("Scan again", color = Muted) }
    }
}

@Composable
private fun ServerRow(title: String, detail: String, enabled: Boolean, onClick: () -> Unit) {
    TvOutlinedButton(onClick = onClick, enabled = enabled, modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier.weight(1f),
            horizontalAlignment = Alignment.Start,
        ) {
            Text(title, style = MaterialTheme.typography.titleSmall)
            Text(detail, color = Muted, style = MaterialTheme.typography.labelMedium)
        }
        Text("›", color = Muted, fontSize = 24.sp)
    }
}

@Composable
fun LoginScreen(vm: AppViewModel, busy: Boolean, error: String?) {
    var user by rememberSaveable { mutableStateOf(vm.username ?: "") }
    var pass by remember { mutableStateOf("") }
    val deviceSignIn by vm.deviceSignIn.collectAsStateWithLifecycle()
    var codeRequest by remember { mutableStateOf(0) }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    // Polls only while this screen is composed and the app is in front.
    LaunchedEffect(vm, lifecycle, codeRequest) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) { vm.runDeviceSignIn() }
    }
    val panel: (@Composable () -> Unit)? = if (deviceSignIn == DeviceSignInState.Hidden) null
    else ({ DeviceSignInPanel(deviceSignIn) })
    AuthScaffold(vm.serverName ?: vm.origin, error, aside = panel) {
        AuthTextField(
            value = user,
            onValueChange = { user = it },
            label = "Username",
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Next),
            modifier = Modifier.fillMaxWidth(),
        )
        AuthTextField(
            value = pass,
            onValueChange = { pass = it },
            label = "Password",
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = ImeAction.Go),
            modifier = Modifier.fillMaxWidth(),
        )
        TvButton(
            onClick = { vm.login(user, pass) },
            enabled = !busy && user.isNotBlank() && pass.isNotBlank(),
            modifier = Modifier.fillMaxWidth(),
        ) {
            if (busy) CircularProgressIndicator(Modifier.padding(2.dp), strokeWidth = 2.dp, color = Palette.accentBadgeInk)
            else Text("Sign in")
        }
        TvTextButton(onClick = { vm.changeServer() }) { Text("Use a different server", color = Muted) }
        // Last, so the form's D-pad order is the same with or without it.
        val scanned = (deviceSignIn as? DeviceSignInState.Waiting)?.scanned == true
        if (scanned || deviceSignIn == DeviceSignInState.Denied) {
            NewSignInCodeButton {
                vm.retryDeviceSignIn()
                codeRequest++
            }
        }
    }
}

/** Goes away with the old code, so the focus of a remote or a hardware
 *  keyboard moves to the form first. By touch that would open the on-screen
 *  keyboard over the new code. */
@Composable
internal fun NewSignInCodeButton(onClick: () -> Unit) {
    val focus = LocalFocusManager.current
    val input = LocalInputModeManager.current
    val television = currentFormFactor() == FormFactor.Television
    TvTextButton(onClick = {
        if (television || input.inputMode == InputMode.Keyboard) focus.moveFocus(FocusDirection.Up)
        onClick()
    }) { Text("Get a new code", color = Muted) }
}

@Composable
internal fun AuthTextField(
    value: String,
    onValueChange: (String) -> Unit,
    label: String,
    modifier: Modifier = Modifier,
    placeholder: String? = null,
    visualTransformation: VisualTransformation = VisualTransformation.None,
    keyboardOptions: KeyboardOptions = KeyboardOptions.Default,
    leadingIcon: (@Composable () -> Unit)? = null,
    trailingIcon: (@Composable () -> Unit)? = null,
    downFocus: FocusRequester? = null,
) {
    val entry = tvTextEntry(downFocus)
    OutlinedTextField(
        value = value,
        onValueChange = onValueChange,
        label = { Text(label) },
        placeholder = placeholder?.let { { Text(it) } },
        singleLine = true,
        leadingIcon = leadingIcon,
        trailingIcon = trailingIcon,
        visualTransformation = visualTransformation,
        keyboardOptions = keyboardOptions.copy(showKeyboardOnFocus = entry.showKeyboard),
        modifier = modifier.then(entry.modifier),
    )
}

/** [showKeyboard] is false on a television until Select; [modifier] goes on the field. */
internal class TvTextEntry(val showKeyboard: Boolean, val modifier: Modifier)

/**
 * How a television types: a field with focus is a stop like any other, Select
 * enters editing and opens the keyboard, and Select again belongs to the field.
 * With [arrowsLeave] the field is one stop until then: arrows leave it rather
 * than move a cursor nobody sees. Physical keys for text fields are decoded
 * here only.
 */
@Composable
internal fun tvTextEntry(downFocus: FocusRequester? = null, arrowsLeave: Boolean = false): TvTextEntry {
    val focusManager = LocalFocusManager.current
    val television = currentFormFactor() == FormFactor.Television
    var editing by remember { mutableStateOf(false) }
    var activationInProgress by remember { mutableStateOf(false) }
    return TvTextEntry(!television || editing, Modifier
            .semantics { authTextEditing = editing }
            .onFocusChanged { focus ->
                if (!focus.isFocused) {
                    editing = false
                    activationInProgress = false
                }
            }
            .onPreviewKeyEvent { event ->
                // Non-player forms can name an explicit next control. Keep
                // physical key decoding in this shared form adapter.
                if (television && downFocus != null && event.nativeKeyEvent.action == KeyEvent.ACTION_DOWN && event.nativeKeyEvent.keyCode == KeyEvent.KEYCODE_DPAD_DOWN) {
                    downFocus.requestFocus(); return@onPreviewKeyEvent true
                }
                val way = if (!television || !arrowsLeave || editing) null else when (event.nativeKeyEvent.keyCode) {
                    KeyEvent.KEYCODE_DPAD_LEFT -> FocusDirection.Left
                    KeyEvent.KEYCODE_DPAD_RIGHT -> FocusDirection.Right
                    KeyEvent.KEYCODE_DPAD_UP -> FocusDirection.Up
                    KeyEvent.KEYCODE_DPAD_DOWN -> FocusDirection.Down
                    else -> null
                }
                if (way != null) {
                    if (event.nativeKeyEvent.action == KeyEvent.ACTION_DOWN) focusManager.moveFocus(way)
                    return@onPreviewKeyEvent true
                }
                if (!television || !event.nativeKeyEvent.isTvSelectKey()) {
                    return@onPreviewKeyEvent false
                }
                when (event.nativeKeyEvent.action) {
                    KeyEvent.ACTION_DOWN -> {
                        if (!editing) {
                            editing = true
                            activationInProgress = true
                            true
                        } else {
                            false
                        }
                    }
                    KeyEvent.ACTION_UP -> {
                        if (activationInProgress) {
                            activationInProgress = false
                            true
                        } else {
                            false
                        }
                    }
                    else -> false
                }
            })
}

private fun KeyEvent.isTvSelectKey(): Boolean =
    keyCode == KeyEvent.KEYCODE_DPAD_CENTER || keyCode == KeyEvent.KEYCODE_ENTER
