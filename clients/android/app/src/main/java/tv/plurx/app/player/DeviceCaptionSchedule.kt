package tv.plurx.app.player

import tv.plurx.app.data.SubTrack

/*
 * Pure scheduling and time mapping for captions recognized on this device
 * (docs/features/DEVICE-CAPTIONS.md). No recognizer, no network, no player:
 * everything here is film-clock milliseconds in and out. The numbers are the
 * Apple client's (DeviceCaptionSchedule.swift).
 */

/** One audio window to fetch and transcribe. */
internal data class DeviceCaptionWindow(val fromMs: Long, val durationMs: Long) {
    val endMs: Long get() = fromMs + durationMs
}

/** What the device allows right now. Scheduling only: nothing is refused. */
internal enum class DeviceCaptionPressure {
    Normal,
    /** Severe thermal status or Battery Saver: keep less audio ahead. */
    Constrained,
    /** Critical thermal status or worse: wait until the device cools. */
    Paused;

    companion object {
        /** [thermalStatus] is `PowerManager.THERMAL_STATUS_*`: 3 is severe, 4 critical. */
        fun from(thermalStatus: Int, powerSave: Boolean): DeviceCaptionPressure = when {
            thermalStatus >= 4 -> Paused
            thermalStatus >= 3 || powerSave -> Constrained
            else -> Normal
        }
    }
}

internal data class DeviceCaptionCue(val startMs: Long, val endMs: Long, val text: String)

internal class DeviceCaptionSchedule {
    /** The contiguous film range whose audio has been transcribed. */
    var covered: LongRange? = null
        private set

    /** The next window wanted, or null when enough is ahead (or nothing is left). */
    fun next(positionMs: Long, durationMs: Long, horizonMs: Long): DeviceCaptionWindow? {
        if (horizonMs <= 0 || durationMs <= 0) return null
        val position = positionMs.coerceIn(0, durationMs - 1)
        val held = covered
        val from = if (held != null && position >= held.first && position < held.end()) {
            if (held.end() >= durationMs || held.end() - position >= horizonMs) return null
            (held.end() - OVERLAP_MS).coerceAtLeast(0)
        } else if (held != null && held.end() >= durationMs && position >= held.first) {
            return null
        } else {
            // Start, a jump outside the covered range, or recognition that
            // fell behind: begin just before what the viewer is hearing.
            (position - SEEK_PREROLL_MS).coerceAtLeast(0)
        }
        return DeviceCaptionWindow(from, minOf(WINDOW_MS, durationMs - from))
    }

    /**
     * Record a transcribed window. Returns the seam that splits old cues from
     * new ones, or null when the window replaces everything held.
     */
    fun completed(window: DeviceCaptionWindow): Long? {
        val old = covered
        if (old == null || window.fromMs < old.first || window.fromMs > old.end()) {
            covered = window.fromMs until window.endMs
            return null
        }
        covered = old.first until maxOf(old.end(), window.endMs)
        return window.fromMs + (old.end() - window.fromMs) / 2
    }

    /**
     * A viewer seek. True when the coverage and any in-flight window that does
     * not reach the destination must be discarded.
     */
    fun seek(positionMs: Long, inFlight: DeviceCaptionWindow?): Boolean {
        if (covered?.contains(positionMs) == true) return false
        if (inFlight != null && positionMs >= inFlight.fromMs && positionMs < inFlight.endMs) return false
        covered = null
        return true
    }

    /** Forget coverage well behind the playhead, so memory stays bounded. */
    fun prune(positionMs: Long): Long {
        val floor = (positionMs - RETAIN_BEHIND_MS).coerceAtLeast(0)
        val old = covered
        if (old != null && old.first < floor && floor < old.end()) covered = floor until old.end()
        return floor
    }

    private fun LongRange.end(): Long = last + 1

    companion object {
        const val WINDOW_MS = 30_000L
        const val OVERLAP_MS = 2_000L
        const val SEEK_PREROLL_MS = 5_000L
        const val RETAIN_BEHIND_MS = 120_000L

        /** Film time to keep transcribed ahead of the playhead. */
        fun horizonMs(rate: Float, pressure: DeviceCaptionPressure): Long {
            val base = when (pressure) {
                DeviceCaptionPressure.Normal -> 90_000L
                DeviceCaptionPressure.Constrained -> 45_000L
                DeviceCaptionPressure.Paused -> return 0L
            }
            val speed = if (rate.isFinite()) rate.coerceIn(1f, 2f) else 1f
            return (base * speed).toLong()
        }

        /**
         * Cues from overlapping windows meet at the seam by their midpoints, so
         * a sentence heard twice is shown once.
         */
        fun merge(old: List<DeviceCaptionCue>, new: List<DeviceCaptionCue>, seamMs: Long?): List<DeviceCaptionCue> {
            if (seamMs == null) return new
            return old.filter { (it.startMs + it.endMs) / 2 < seamMs } +
                new.filter { (it.startMs + it.endMs) / 2 >= seamMs }
        }
    }
}

/** One recognized run with its time inside the window's audio. */
internal data class DeviceWord(val startMs: Long, val endMs: Long, val text: String)

internal object DeviceCaptionCues {
    const val MAXIMUM_CHARACTERS = 84
    const val MAXIMUM_DURATION_MS = 6_000L
    const val BREAK_GAP_MS = 800L
    const val MINIMUM_SHOWN_MS = 1_000L

    /**
     * Group words into readable cues and move them onto the film clock: audio
     * time zero is the window's `fromMs`. A word's text carries its own spacing.
     */
    fun cues(words: List<DeviceWord>, window: DeviceCaptionWindow): List<DeviceCaptionCue> {
        val groups = mutableListOf<MutableList<DeviceWord>>()
        for (word in words) {
            if (word.endMs < word.startMs) continue
            val group = groups.lastOrNull()
            if (group != null) {
                val first = group.first()
                val last = group.last()
                val text = group.joinToString("") { it.text } + word.text
                val sentenceEnded = last.text.trim().lastOrNull()?.let { it in ".?!\u3002\uFF1F\uFF01" } == true
                if (!sentenceEnded && word.startMs - last.endMs <= BREAK_GAP_MS &&
                    word.endMs - first.startMs <= MAXIMUM_DURATION_MS && text.length <= MAXIMUM_CHARACTERS
                ) {
                    group.add(word)
                    continue
                }
            }
            groups.add(mutableListOf(word))
        }
        return groups.mapIndexedNotNull { index, group ->
            val text = group.joinToString("") { it.text }.trim()
            if (text.isEmpty()) return@mapIndexedNotNull null
            val last = group.last()
            val start = group.first().startMs.coerceIn(0, window.durationMs)
            var end = maxOf(last.endMs, start + MINIMUM_SHOWN_MS)
            groups.getOrNull(index + 1)?.let { end = minOf(end, maxOf(last.endMs, it.first().startMs)) }
            end = minOf(end, window.durationMs)
            if (end <= start) return@mapIndexedNotNull null
            DeviceCaptionCue(window.fromMs + start, window.fromMs + end, text)
        }
    }

    /** What is on screen at [positionMs]; a positive offset moves the sound, and the captions, later. */
    fun textAt(cues: List<DeviceCaptionCue>, positionMs: Long, offsetMs: Long): String {
        val heard = positionMs - offsetMs
        return cues.filter { heard >= it.startMs && heard < it.endMs }.joinToString("\n") { it.text }
    }
}

internal object DeviceCaptionLanguage {
    private val threeLetter = mapOf(
        "ara" to "ar", "cat" to "ca", "ces" to "cs", "cze" to "cs", "chi" to "zh", "zho" to "zh", "dan" to "da",
        "deu" to "de", "ger" to "de", "dut" to "nl", "nld" to "nl", "ell" to "el", "gre" to "el", "eng" to "en",
        "fin" to "fi", "fra" to "fr", "fre" to "fr", "heb" to "he", "hin" to "hi", "hrv" to "hr", "hun" to "hu",
        "ind" to "id", "ita" to "it", "jpn" to "ja", "kor" to "ko", "may" to "ms", "msa" to "ms", "nor" to "no",
        "pol" to "pl", "por" to "pt", "ron" to "ro", "rum" to "ro", "rus" to "ru", "slk" to "sk", "slo" to "sk",
        "spa" to "es", "swe" to "sv", "tha" to "th", "tur" to "tr", "ukr" to "uk", "vie" to "vi",
        // Retired codes Android still reports, and Mandarin's own.
        "in" to "id", "iw" to "he", "cmn" to "zh",
    )

    /** The language code a container tag or recognizer tag names, or null when it names none. */
    fun normalized(tag: String?): String? {
        val code = tag?.lowercase()?.split('-', '_')?.firstOrNull { it.isNotEmpty() } ?: return null
        if (code in setOf("und", "mul", "mis", "zxx", "unk")) return null
        return threeLetter[code] ?: code
    }

    /** The language codes behind the recognizer's language tags. */
    fun codes(tags: List<String>): List<String> = tags.mapNotNull(::normalized).distinct().sorted()

    /** The recognizer tag for [language], in the viewer's own region when it has one. */
    fun tag(tags: List<String>, language: String, region: String): String? {
        val wanted = normalized(language) ?: return null
        val matching = tags.filter { normalized(it) == wanted }
        return matching.firstOrNull { it.split('-', '_').drop(1).any { part -> part.equals(region, ignoreCase = true) } }
            ?: matching.firstOrNull()
    }

    /**
     * Whether a stored track already serves this viewer: full (not forced)
     * captions in the spoken or preferred language, or untagged ones, which
     * might be either.
     */
    fun storedTrackFits(tracks: List<SubTrack>, spoken: String?, preferred: String?): Boolean {
        val wanted = setOfNotNull(normalized(spoken), normalized(preferred))
        return tracks.any { track ->
            if (track.forced) return@any false
            val language = normalized(track.language) ?: return@any true
            wanted.isEmpty() || language in wanted
        }
    }
}
