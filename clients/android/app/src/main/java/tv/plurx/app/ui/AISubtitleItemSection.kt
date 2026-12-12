package tv.plurx.app.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import tv.plurx.app.data.AISubtitleDownload
import tv.plurx.app.data.AISubtitleMatch
import tv.plurx.app.data.AISubtitleOperation
import tv.plurx.app.data.AISubtitleOptions
import tv.plurx.app.data.AISubtitleStart
import tv.plurx.app.data.AISubtitleTiming
import tv.plurx.app.data.MediaFileDto
import tv.plurx.app.data.Session
import tv.plurx.app.player.PreplayTracks
import tv.plurx.app.player.SubtitleChoice
import tv.plurx.app.player.captionRead
import tv.plurx.app.player.matchesAITrack
import tv.plurx.app.player.terminalAIOperationError
import tv.plurx.app.ui.components.TvTextButton
import tv.plurx.app.ui.theme.Muted
import java.util.UUID

/** Only the item action that the viewer started may change their choice on completion. */
internal class ItemSubtitleSelection {
    class Request { var operationId: String? = null }
    private var pending: Request? = null
    private var retiredId: String? = null
    fun observable(operation: AISubtitleOperation?) = operation?.takeUnless { it.id == retiredId }
    fun retireFailedRead(id: String, displayed: String?, error: Exception): Boolean {
        if (displayed != id || !terminalAIOperationError(error)) return false
        retiredId = id
        if (forOperation(id) != null) cancel()
        return true
    }

    fun begin() = Request().also { pending = it }
    fun startGeneration(existing: SubtitleChoice?): Request? {
        cancel()
        return if (existing == null) begin() else null
    }
    fun cancel() { pending = null }
    fun forOperation(id: String) = pending?.takeIf { it.operationId == id }
    fun consume(request: Request): Boolean {
        if (pending !== request) return false
        cancel()
        return true
    }
}

@Composable
internal fun AISubtitleItemSection(
    vm: AppViewModel,
    file: MediaFileDto,
    enabled: Boolean,
    tracks: PreplayTracks,
    selection: ItemSubtitleSelection,
    refresh: () -> Unit,
    choose: (SubtitleChoice) -> Unit,
) {
    val auth = Session.playbackAuthorization().generation
    val scope = rememberCoroutineScope()
    val currentFile by rememberUpdatedState(file.id)
    val currentTracks by rememberUpdatedState(tracks)
    val currentChoose by rememberUpdatedState(choose)
    var opened by remember(file.id, auth) { mutableStateOf(false) }
    var settings by remember(file.id, auth) { mutableStateOf<AISubtitleOptions?>(null) }
    var operation by remember(file.id, auth) { mutableStateOf<AISubtitleOperation?>(null) }
    var removed by remember(file.id, auth) { mutableStateOf(emptySet<String>()) }
    var matches by remember(file.id, auth) { mutableStateOf(emptyList<AISubtitleMatch>()) }
    var status by remember(file.id, auth) { mutableStateOf("") }
    var busy by remember(file.id, auth) { mutableStateOf(false) }
    fun current() = file.id == currentFile && auth == Session.playbackAuthorization().generation
    val stored = file.subtitle_streams.filter { it.ai && it.track_id != null && it.track_id !in removed }
    val language = file.playback_defaults?.subtitle?.preferred_language?.ifBlank { "en" } ?: "en"
    val languageName = java.util.Locale.forLanguageTag(language).displayLanguage
    val hasPreferred = file.subtitle_streams.any {
        it.language?.let { code -> java.util.Locale.forLanguageTag(code).displayLanguage == languageName } == true &&
            !it.forced && it.track_id !in removed
    }
    suspend fun fetch(): AISubtitleOptions = captionRead(vm.api().aiSubtitleOptions(file.id, target = language, audioIndex = tracks.audio))
    fun start(route: String, quality: String? = null) {
        val pick = selection.startGeneration(currentTracks.subtitle)
        busy = true
        scope.launch {
            try {
                val request = AISubtitleStart(
                    UUID.randomUUID().toString(), target = "en", route = route, quality = quality, audio_index = tracks.audio,
                )
                val result = captionRead<AISubtitleOperation>(vm.api().aiSubtitleStart(file.id, request))
                if (current()) {
                    pick?.operationId = result.id
                    operation = result
                }
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) { if (current()) status = e.message ?: "AI subtitles could not start." }
            finally { busy = false }
        }
    }
    LaunchedEffect(opened, operation?.id, auth, file.id) {
        if (!opened) return@LaunchedEffect
        try {
            val options = fetch()
            if (!current()) return@LaunchedEffect
            settings = options
            if (operation == null) operation = selection.observable(options.operation)
            while (current() && operation?.active == true) {
                delay(3_000)
                val id = operation?.id ?: break
                val result = try {
                    captionRead<AISubtitleOperation>(vm.api().aiSubtitleOperation(id))
                } catch (e: CancellationException) { throw e }
                catch (e: Exception) {
                    if (!current() || !opened || operation?.id != id) return@LaunchedEffect
                    status = e.message ?: "Subtitle status unavailable."
                    if (selection.retireFailedRead(id, operation?.id, e)) {
                        operation = null
                        return@LaunchedEffect
                    }
                    continue
                }
                if (current() && opened && operation?.id == id && result.id == id) operation = result
            }
            val done = operation
            if (current() && done?.state == "complete") {
                val pick = selection.forOperation(done.id)
                if (pick != null) {
                    val track = vm.decision(file.id).subtitles.singleOrNull {
                        it.matchesAITrack(done.track_id, done.track_index.takeIf { done.route == "download" })
                    }
                    if (current() && track != null && selection.consume(pick)) {
                        currentChoose(SubtitleChoice(track.index, track.downloaded_subtitle_id))
                    }
                }
                if (current() && done.track_id != null && file.subtitle_streams.none { it.track_id == done.track_id }) refresh()
            }
        } catch (e: CancellationException) { throw e }
        catch (e: Exception) { if (current()) status = e.message ?: "Subtitle status unavailable." }
    }
    if (!hasPreferred || stored.isNotEmpty() || operation?.active == true) {
        TvTextButton(enabled = enabled, onClick = {
            if (opened) selection.cancel()
            opened = !opened
        }) {
            Text(if (stored.isNotEmpty()) "Manage English AI subtitles" else "+ ${languageName}")
        }
    }
    if (!opened) return
    Column {
        val options = settings
        if (options?.allowed == true && options.existing_index == null && options.route != null) {
            TvTextButton(enabled = !busy && operation?.active != true, onClick = { start("auto") }) {
                Text(options.label ?: "AI subtitles")
            }
            options.alternatives.forEach { choice ->
                TvTextButton(enabled = !busy && operation?.active != true, onClick = { start(choice.route) }) { Text(choice.label) }
            }
        }
        if (options?.search_online == true) {
            TvTextButton(enabled = !busy, onClick = {
                busy = true
                scope.launch {
                    try {
                        val found = vm.api().aiSubtitleSearch(file.id, options.target ?: language).results
                        if (current()) { matches = found; status = if (found.isEmpty()) "No subtitle matches found." else "" }
                    } catch (e: CancellationException) { throw e }
                    catch (e: Exception) { if (current()) status = e.message ?: "Subtitle search failed." }
                    finally { busy = false }
                }
            }) { Text("Search online") }
            matches.forEach { match ->
                TvTextButton(enabled = !busy, onClick = {
                    val pick = selection.begin()
                    busy = true
                    scope.launch {
                        try {
                            val downloaded = vm.api().aiSubtitleDownload(file.id, AISubtitleDownload(match.file_id, match.language))
                            if (current()) {
                                if (selection.consume(pick)) {
                                    currentChoose(SubtitleChoice(downloaded.subtitle_index, "provider:${match.file_id}"))
                                }
                                refresh()
                                status = "Subtitle downloaded."
                            }
                        } catch (e: CancellationException) { throw e }
                        catch (e: Exception) { if (current()) status = e.message ?: "Subtitle download failed." }
                        finally { busy = false }
                    }
                }) { Text(match.release) }
            }
        }
        stored.forEach { track ->
            TvTextButton(enabled = !busy && operation?.active != true, onClick = { start("audio", "best") }) {
                Text("Redo at Best quality")
            }
            val index = track.index
            val stable = track.track_id
            if (index != null && stable != null) {
                listOf(-250L to "Earlier by 250 ms", 250L to "Later by 250 ms").forEach { (delta, label) ->
                    TvTextButton(enabled = !busy, onClick = {
                        busy = true
                        scope.launch {
                            try {
                                val transport = vm.api()
                                val currentOffset = transport.aiSubtitleTiming(file.id, index, stable)
                                if (current()) {
                                    val value = AISubtitleTiming((currentOffset.offset_ms + delta).coerceIn(-15_000, 15_000))
                                    val saved = transport.saveAISubtitleTiming(file.id, index, stable, value)
                                    if (current()) status = "Subtitle timing ${saved.offset_ms} ms"
                                }
                            } catch (e: CancellationException) { throw e }
                            catch (e: Exception) { if (current()) status = e.message ?: "Could not shift the subtitle." }
                            finally { busy = false }
                        }
                    }) { Text(label) }
                }
                TvTextButton(enabled = !busy, onClick = {
                    val deletion = selection.begin()
                    busy = true
                    scope.launch {
                        try {
                            val response = vm.api().aiSubtitleDelete(file.id, index, stable)
                            check(response.isSuccessful) { "Could not delete the subtitle." }
                            if (current()) {
                                removed = removed + stable
                                val pick = currentTracks.subtitle
                                // A server predating provider IDs cannot prove
                                // which later ordinal survived the deletion.
                                val removedSelection = pick?.downloadedId == stable || pick?.downloadedId == null &&
                                    pick?.index?.let { it >= index } == true
                                if (selection.consume(deletion) && removedSelection) currentChoose(SubtitleChoice(null))
                                refresh()
                                status = "AI subtitle deleted."
                            }
                        } catch (e: CancellationException) { throw e }
                        catch (e: Exception) { if (current()) status = e.message ?: "Could not delete the subtitle." }
                        finally { busy = false }
                    }
                }) { Text("Delete English AI subtitle") }
            }
        }
        operation?.let {
            when {
                it.active -> Text("English · AI · ${(it.progress * 100).toInt()}% · You can play this title now.", color = Muted)
                it.state == "complete" -> Text("English AI subtitles are ready.", color = Muted)
                it.state == "failed" -> Text("AI subtitles could not finish.", color = Muted)
            }
        }
        if (status.isNotEmpty()) Text(status, color = Muted)
    }
}
