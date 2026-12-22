package tv.plurx.app.player

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/*
 * Where Info opens and what the stored setting records (design §3, "Stored
 * setting"). The four stored values of PLAYER-INPUT-CONTRACT.md §7 keep their
 * meaning; the panel no longer has mode tabs, so the value records where the
 * viewer left the panel.
 */

/** What pressing Info does. */
internal sealed interface InfoOpening {
    /** Phones: a stored Compact pins the strip instead of opening the panel. */
    data object PinStrip : InfoOpening
    data class Open(val page: InfoPage) : InfoOpening
}

/** The last topic visited, for a stored Details; a fresh process opens Overview. */
internal object PlaybackInfoMemory {
    @Volatile var lastTopic: InfoPage? = null
}

internal fun infoOpening(
    stored: PlaybackStatsMode,
    television: Boolean,
    live: Boolean,
    pages: List<InfoPage>,
    lastTopic: InfoPage? = PlaybackInfoMemory.lastTopic,
): InfoOpening {
    // Live TV always opens on Overview.
    if (live) return InfoOpening.Open(InfoPage.Overview)
    return when (stored) {
        // On televisions Compact opens Overview; the strip is pinned per playback from there.
        PlaybackStatsMode.Mini -> if (television) InfoOpening.Open(InfoPage.Overview) else InfoOpening.PinStrip
        PlaybackStatsMode.Standard -> InfoOpening.Open(InfoPage.Overview)
        PlaybackStatsMode.Details -> InfoOpening.Open(lastTopic?.takeIf { it in pages && it != InfoPage.Diagnostics } ?: InfoPage.Overview)
        PlaybackStatsMode.Debug -> InfoOpening.Open(if (InfoPage.Diagnostics in pages) InfoPage.Diagnostics else InfoPage.Overview)
    }
}

/**
 * The stored value after the viewer visits [page]. A phone viewer who pinned
 * the strip on purpose keeps Compact while browsing through Expand; only the
 * strip's Close (or unpinning) leaves it. Televisions never store Compact.
 */
internal fun storedModeAfterVisit(page: InfoPage, current: PlaybackStatsMode, television: Boolean): PlaybackStatsMode {
    if (current == PlaybackStatsMode.Mini && !television) return current
    return when (page) {
        InfoPage.Overview -> PlaybackStatsMode.Standard
        InfoPage.Diagnostics -> PlaybackStatsMode.Debug
        else -> PlaybackStatsMode.Details
    }
}

/** The stored value after a phone viewer pins (true) or closes (false) the strip. */
internal fun storedModeAfterPin(pinned: Boolean): PlaybackStatsMode =
    if (pinned) PlaybackStatsMode.Mini else PlaybackStatsMode.Standard

/**
 * Navigation inside an open panel: the page, the television's paging within a
 * page, and the Overview row to put focus back on (design §3.1). Owned by the
 * screen that hosts the panel, so closing and reopening starts fresh.
 */
internal class PlaybackInfoNavigator(initial: InfoPage = InfoPage.Overview) {
    var page: InfoPage by mutableStateOf(initial)
        private set

    /** The topic whose Overview row takes focus on return. */
    var returnTopic: InfoPage? by mutableStateOf(null)
        private set

    /** The viewer's latest move, numbered so a revisit counts; null until the viewer moves. */
    var visit: InfoVisit? by mutableStateOf(null)
        private set

    private val subPages = mutableStateMapOf<InfoPage, Int>()

    fun subPage(page: InfoPage = this.page): Int = subPages[page] ?: 0

    fun setSubPage(index: Int, page: InfoPage = this.page) {
        subPages[page] = index.coerceAtLeast(0)
    }

    fun open(target: InfoPage, from: InfoPage? = null) {
        if (target != InfoPage.Overview) {
            returnTopic = target
            PlaybackInfoMemory.lastTopic = target
        } else if (from != null && from != InfoPage.Overview) {
            returnTopic = from
        }
        page = target
        // A page opens on its first sub-page; focus enters at its first stop
        // (or, on Overview, at the topic's row, which shows its own sub-page).
        subPages.remove(target)
        visit = InfoVisit((visit?.number ?: 0) + 1, target)
    }

    /** The on-screen chevron: back to Overview, focus on the topic just left. */
    fun backToOverview() = open(InfoPage.Overview, from = page)

    /**
     * Left and Right inside a topic on a television: step through the page
     * list, Overview included, without wrapping. Returns whether it moved.
     */
    fun step(delta: Int, pages: List<InfoPage>): Boolean {
        if (page == InfoPage.Overview) return false
        val index = pages.indexOf(page)
        val next = pages.getOrNull(index + delta) ?: return false
        open(next, from = page)
        return true
    }

    /**
     * If the page shown no longer exists (its readings went), fall back to
     * Overview. Not a visit: the stored setting stays where the viewer left
     * it. A return topic whose page went is forgotten, so focus does not aim
     * at it.
     */
    fun reconcile(pages: List<InfoPage>) {
        if (page !in pages) page = InfoPage.Overview
        if (returnTopic != null && returnTopic !in pages) returnTopic = null
    }
}

/** One move of the viewer's, to [page]; see [PlaybackInfoNavigator.visit]. */
internal data class InfoVisit(val number: Int, val page: InfoPage)
