package tv.plurx.app.ui.components

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import tv.plurx.app.data.EnhancementWork
import tv.plurx.app.ui.theme.Muted
import tv.plurx.app.ui.theme.OnBg

/** The job view behind View job: a flat sheet, hairline-separated, no cards. */
internal fun enhancementWorkSteps(work: EnhancementWork): List<TimelineStep> =
    work.stages.map { TimelineStep(it.id, it.label, it.detail?.takeIf { d -> d.isNotBlank() }, it.state) }

/** Facts below the stage list: Unlocks and If it fails, then the admin-only Node and Last error. */
internal fun enhancementWorkFacts(work: EnhancementWork): List<LabelledFact> = listOfNotNull(
    work.unlocks.takeIf { it.isNotBlank() }?.let { LabelledFact(it, "Unlocks", FactStyle.Wide) },
    work.fallback.takeIf { it.isNotBlank() }?.let { LabelledFact(it, "If it fails", FactStyle.Wide) },
    work.admin?.let { LabelledFact(it.node_id ?: "Unassigned", "Node", FactStyle.Wide) },
    work.admin?.last_error_code?.takeIf { it.isNotBlank() }?.let { LabelledFact(it, "Last error", FactStyle.Wide) },
)

internal fun enhancementWorkIsLive(work: EnhancementWork?): Boolean =
    work?.state in setOf("queued", "running", "cancelling")

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun EnhancementWorkSheet(
    jobId: String,
    load: suspend (String) -> EnhancementWork,
    prioritize: suspend (String) -> Boolean,
    cancel: suspend (String) -> Boolean,
    onDismiss: () -> Unit,
) {
    var work by remember(jobId) { mutableStateOf<EnhancementWork?>(null) }
    var error by remember(jobId) { mutableStateOf<String?>(null) }
    var refresh by remember(jobId) { mutableIntStateOf(0) }
    var updating by remember(jobId) { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    fun update(action: suspend (String) -> Boolean, failure: String) {
        updating = true
        scope.launch {
            try {
                if (action(jobId)) refresh += 1 else error = failure
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                error = failure
            } finally {
                updating = false
            }
        }
    }
    // Reads once, then every 10 s while the job is queued or running.
    LaunchedEffect(jobId, refresh) {
        while (true) {
            try {
                work = load(jobId)
                error = null
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                error = "Job unavailable"
            }
            if (!enhancementWorkIsLive(work)) break
            delay(10_000)
        }
    }
    ModalBottomSheet(onDismissRequest = onDismiss) {
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).navigationBarsPadding()
                .padding(horizontal = 20.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            val shown = work
            if (shown == null) {
                Text(error ?: "Loading the job…", color = Muted, style = MaterialTheme.typography.bodyMedium)
            } else {
                Text("BACKGROUND JOB", style = MaterialTheme.typography.labelSmall, color = Muted)
                Text(shown.title, style = MaterialTheme.typography.titleMedium, color = OnBg)
                Text(shown.item.title, style = MaterialTheme.typography.bodyMedium, color = Muted)
                Hairline()
                StageList(enhancementWorkSteps(shown))
                Hairline()
                enhancementWorkFacts(shown).forEach { f ->
                    Column(verticalArrangement = Arrangement.spacedBy(1.dp)) {
                        Text(f.label, style = MaterialTheme.typography.labelSmall, color = Muted)
                        Text(f.value, style = MaterialTheme.typography.bodyMedium, color = OnBg)
                    }
                    Hairline()
                }
                if (shown.admin?.prioritizable == true) {
                    TvTextButton(enabled = !updating, onClick = {
                        update(prioritize, "Couldn’t prioritize the job")
                    }) { Text("Prioritize") }
                }
                if (shown.admin?.cancellable == true) {
                    TvTextButton(enabled = !updating, onClick = {
                        update(cancel, "Couldn’t cancel the job")
                    }) { Text("Cancel job") }
                }
                error?.let { Text(it, color = Muted, style = MaterialTheme.typography.labelSmall) }
            }
        }
    }
}

/** Whether Prepare was accepted, or the server's own sentence for why not (for example `prepare_rate_limited`). */
internal data class PrepareOutcome(val accepted: Boolean, val message: String?)

/** The `message` of a typed error body, flat or under `error`; null when there is none. */
internal fun prepareRefusalMessage(body: String?): String? {
    val root = runCatching { kotlinx.serialization.json.Json.parseToJsonElement(body ?: return null) }.getOrNull()
        as? kotlinx.serialization.json.JsonObject ?: return null
    fun message(o: kotlinx.serialization.json.JsonObject?) =
        (o?.get("message") as? kotlinx.serialization.json.JsonPrimitive)?.takeIf { it.isString }?.content?.takeIf { it.isNotBlank() }
    return message(root) ?: message(root["error"] as? kotlinx.serialization.json.JsonObject)
}

/** Which enhancement job a player or item sheet shows: an id, never message text. */
@JvmInline
value class EnhancementJobRef(val id: String)
