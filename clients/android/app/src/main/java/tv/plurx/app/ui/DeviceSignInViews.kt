package tv.plurx.app.ui

import android.content.pm.PackageManager
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning
import kotlinx.coroutines.launch
import tv.plurx.app.data.DeviceSignInClaim
import tv.plurx.app.ui.theme.Accent
import tv.plurx.app.ui.theme.Muted

/** The new device's QR code and short code. Nothing in it takes focus. */
@Composable
internal fun DeviceSignInPanel(state: DeviceSignInState) {
    val television = currentFormFactor() == FormFactor.Television
    Column(
        Modifier.widthIn(max = if (television) 340.dp else 320.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text("Sign in with another device", style = MaterialTheme.typography.titleMedium)
        when (state) {
            is DeviceSignInState.Waiting -> {
                state.qr?.let { payload ->
                    val qr = remember(payload) { qrBitmap(payload, 512).asImageBitmap() }
                    Image(
                        qr,
                        contentDescription = "Sign-in QR code",
                        // The number below needs the room on a television.
                        modifier = Modifier.size(if (television && state.match == null) 240.dp else 200.dp),
                        filterQuality = FilterQuality.None,
                    )
                }
                Text(
                    DeviceSignInLink.displayCode(state.code),
                    style = if (television) MaterialTheme.typography.headlineLarge
                    else MaterialTheme.typography.headlineMedium,
                )
                state.match?.let { number ->
                    Text(
                        buildAnnotatedString {
                            append("If another device asks, choose ")
                            withStyle(SpanStyle(fontSize = if (television) 48.sp else 32.sp, fontWeight = FontWeight.Bold)) {
                                append(number.toString())
                            }
                        },
                        style = if (television) MaterialTheme.typography.titleMedium
                        else MaterialTheme.typography.bodyLarge,
                        textAlign = TextAlign.Center,
                    )
                }
                Text(
                    if (state.scanned) "Confirm on your other device"
                    else "Open Cinema on a device that's signed in, go to Settings > Account > " +
                        "Sign in another device, and scan this code",
                    color = if (state.scanned) Accent else Muted,
                    style = MaterialTheme.typography.bodyMedium,
                    textAlign = TextAlign.Center,
                )
            }
            DeviceSignInState.Retrying -> Text(
                "No sign-in code right now. Trying again shortly.",
                color = Muted,
                style = MaterialTheme.typography.bodyMedium,
                textAlign = TextAlign.Center,
            )
            DeviceSignInState.Denied -> Text(
                "The sign-in was declined on the other device.",
                color = Muted,
                style = MaterialTheme.typography.bodyMedium,
                textAlign = TextAlign.Center,
            )
            DeviceSignInState.Hidden -> Unit
        }
    }
}

private sealed interface ApproverStep {
    data class Enter(val message: String? = null) : ApproverStep
    data class Confirm(val claim: DeviceSignInClaim, val message: String? = null) : ApproverStep
    data class Done(val message: String) : ApproverStep
}

/** Settings > Account > Sign in another device: scan or type, look, decide.
 *  The nearby card opens it at [offered], already claimed. */
@Composable
internal fun DeviceSignInApprover(vm: AppViewModel, onClose: () -> Unit, offered: DeviceSignInClaim? = null) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var step by rememberEntryPresentation("settings:deviceSignInStep", offered?.id) {
        mutableStateOf<ApproverStep>(offered?.let { ApproverStep.Confirm(it) } ?: ApproverStep.Enter())
    }
    var typed by rememberEntryPresentation("settings:deviceSignInCode") { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    val canScan = context.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)

    fun close() {
        step = ApproverStep.Enter()
        typed = ""
        onClose()
    }

    fun claim(code: String) {
        if (busy) return
        busy = true
        scope.launch {
            try {
                step = ApproverStep.Confirm(vm.claimDeviceSignIn(code))
            } catch (cancelled: kotlin.coroutines.cancellation.CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                step = ApproverStep.Enter(deviceSignInError(error))
            } finally {
                busy = false
            }
        }
    }

    fun decide(claim: DeviceSignInClaim, approve: Boolean) {
        if (busy) return
        busy = true
        scope.launch {
            try {
                vm.decideDeviceSignIn(claim.id, approve)
                step = ApproverStep.Done(
                    if (approve) "Approved. The other device is signing in."
                    else "Declined. The other device was not signed in.",
                )
            } catch (cancelled: kotlin.coroutines.cancellation.CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                val message = deviceSignInError(error)
                // An answered or expired request cannot be asked again.
                step = if (tv.plurx.app.data.refusalStatusOf(error).let { it == 410 || it == 404 }) {
                    ApproverStep.Done(message)
                } else {
                    ApproverStep.Confirm(claim, message)
                }
            } finally {
                busy = false
            }
        }
    }

    fun scan() {
        val unavailable = "QR scanning is unavailable. Type the code instead."
        try {
            val options = GmsBarcodeScannerOptions.Builder()
                .setBarcodeFormats(Barcode.FORMAT_QR_CODE)
                .enableAutoZoom()
                .build()
            GmsBarcodeScanning.getClient(context, options).startScan()
                .addOnSuccessListener { barcode ->
                    when (val result = checkDeviceSignInScan(barcode.rawValue.orEmpty(), vm.serverInstanceId)) {
                        is DeviceSignInScan.Claim -> claim(result.code)
                        is DeviceSignInScan.Refused -> step = ApproverStep.Enter(result.message)
                    }
                }
                .addOnFailureListener { step = ApproverStep.Enter(unavailable) }
        } catch (_: RuntimeException) {
            step = ApproverStep.Enter(unavailable)
        }
    }

    when (val current = step) {
        is ApproverStep.Enter -> {
            val code = DeviceSignInLink.normalizeCode(typed)
            AlertDialog(
                onDismissRequest = ::close,
                title = { Text("Sign in another device") },
                text = {
                    Column(
                        Modifier.verticalScroll(rememberScrollState()),
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Text("Scan the QR code on the other device's sign-in screen, or type its code.")
                        if (canScan) TextButton(onClick = ::scan, enabled = !busy) { Text("Scan QR code") }
                        OutlinedTextField(
                            value = typed,
                            onValueChange = { typed = it.take(12) },
                            label = { Text("Code") },
                            singleLine = true,
                            keyboardOptions = KeyboardOptions(
                                capitalization = KeyboardCapitalization.Characters,
                                autoCorrectEnabled = false,
                                imeAction = ImeAction.Done,
                            ),
                        )
                        current.message?.let { Text(it, color = Accent) }
                    }
                },
                confirmButton = {
                    TextButton(onClick = { code?.let(::claim) }, enabled = !busy && code != null) { Text("Continue") }
                },
                dismissButton = { TextButton(onClick = ::close) { Text("Cancel") } },
            )
        }
        is ApproverStep.Confirm -> {
            val claim = current.claim
            val device = claim.device?.trim()?.take(80)?.takeIf { it.isNotEmpty() } ?: "this device"
            AlertDialog(
                // Leaving without an answer declines, so that the other
                // device is not left waiting on this one.
                onDismissRequest = {
                    if (!busy) {
                        vm.abandonDeviceSignIn(claim.id)
                        close()
                    }
                },
                title = { Text("Sign in $device?") },
                text = {
                    Column(
                        Modifier.verticalScroll(rememberScrollState()),
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Text("Address: ${claim.address.take(80)}")
                        Text("It will be signed in as ${vm.username ?: "you"}.")
                        if (!claim.same_network) {
                            Text(
                                "Warning: this device is on a different network. Approve only a device " +
                                    "that is in front of you.",
                                color = MaterialTheme.colorScheme.error,
                                style = MaterialTheme.typography.titleSmall,
                            )
                        }
                        current.message?.let { Text(it, color = Accent) }
                    }
                },
                confirmButton = {
                    TextButton(onClick = { decide(claim, true) }, enabled = !busy) { Text("Approve") }
                },
                dismissButton = {
                    TextButton(onClick = { decide(claim, false) }, enabled = !busy) { Text("Don't approve") }
                },
            )
        }
        is ApproverStep.Done -> AlertDialog(
            onDismissRequest = ::close,
            title = { Text("Sign in another device") },
            text = { Text(current.message) },
            confirmButton = { TextButton(onClick = ::close) { Text("Done") } },
        )
    }
}
