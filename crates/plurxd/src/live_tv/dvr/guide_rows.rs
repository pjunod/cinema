//! Guide-programme rows shared by the DVR engine and the DVR routes.
//!
//! The rule editor's preview and the scheduler must agree exactly about which
//! programmes a rule matches and what a recording copied from a programme
//! holds, so both call these: a scheduler that copied a programme differently
//! from the way Record does would be a second, divergent definition of what a
//! recording is.

use plurx_core::dvr::{
    is_first_run, normalise_title, DvrMatchMode, DvrOrigin, DvrRecording, DvrRule, DvrState,
};

use crate::live_tv::LiveTvProgramme;

pub(crate) struct ResolvedChannel {
    // Visible to the engine, which builds rows from guide programmes through
    // the same helper these routes use — a scheduler that copied a programme
    // differently from the way Record does would be a second, divergent
    // definition of what a recording is.
    pub(crate) id: String,
    pub(crate) guide_number: String,
    pub(crate) name: String,
}

/// Copy a guide programme onto a new row, once.
#[allow(clippy::too_many_arguments)]
pub(crate) fn recording_from_programme(
    channel: &ResolvedChannel,
    programme: &LiveTvProgramme,
    origin: DvrOrigin,
    rule_id: Option<String>,
    requested_by_user_id: Option<i64>,
    pad_start_s: i64,
    pad_end_s: i64,
    at_ms: i64,
) -> DvrRecording {
    DvrRecording {
        id: uuid::Uuid::new_v4().to_string(),
        origin,
        rule_id,
        requested_by_user_id,
        channel_id: channel.id.clone(),
        guide_number: channel.guide_number.clone(),
        channel_name: channel.name.clone(),
        airing_start: programme.start,
        airing_end: programme.end,
        capture_start: programme.start - pad_start_s,
        capture_end: programme.end + pad_end_s,
        title: programme.title.clone(),
        episode_title: programme.episode_title.clone(),
        episode: programme.episode.clone(),
        synopsis: programme.synopsis.clone(),
        image_url: programme.image_url.clone(),
        original_air_date: programme.original_air_date.clone(),
        series_id: programme.series_id.clone(),
        programme_id: programme.programme_id.clone(),
        state: DvrState::Scheduled,
        state_reason: None,
        attempt: 0,
        gap_s: 0,
        late_start_s: 0,
        tuner_owner_node_id: None,
        path: None,
        bytes: 0,
        last_progress_ms: None,
        stop_requested_at_ms: None,
        stop_requested_by_user_id: None,
        item_id: None,
        file_id: None,
        started_at_ms: None,
        finished_at_ms: None,
        stopped_by_user_id: None,
        created_at_ms: at_ms,
        updated_at_ms: at_ms,
    }
}

/// Whether a rule matches a guide programme on a channel.
///
/// Not called from a route: the scheduler in the owner loop is its only
/// caller, and it lands with the engine.
#[allow(dead_code)]
///
/// Shared by the routes and the engine because the rule editor and the
/// scheduler have to agree about it exactly: a preview that disagreed with
/// what actually gets recorded would be worse than no preview.
pub(crate) fn rule_matches(rule: &DvrRule, channel_id: &str, programme: &LiveTvProgramme) -> bool {
    if !rule.enabled {
        return false;
    }
    let matched = match rule.match_mode {
        DvrMatchMode::SeriesId => programme.series_id.as_deref() == Some(rule.match_value.as_str()),
        DvrMatchMode::Title => {
            normalise_title(&programme.title) == rule.match_value
                && rule
                    .channel_id
                    .as_deref()
                    .is_none_or(|wanted| wanted == channel_id)
        }
    };
    if !matched {
        return false;
    }
    if rule.new_only {
        return is_first_run(
            programme.is_new,
            programme.original_air_date.as_deref(),
            programme.start,
        );
    }
    true
}
