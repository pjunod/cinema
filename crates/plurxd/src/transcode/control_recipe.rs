//! Adapt session recipes to the playback-control protocol.

use super::{Presentation, SessionKind, SessionRequest};
use crate::playback_control::{
    ClientSelection, EffectiveSelection, GradeIntent, QualitySelection, SubtitleMode,
};

/// Build the effective playback selection from the request alone.
///
/// A *candidate* recipe has no `RemoteStartRequest` — that carries the
/// incarnation, the source stat and the playlist shape of a session that
/// exists. Everything this reads is on the request itself, so a recipe
/// that will never be built can have one too.
///
/// `dynamic_range` is the delivered grade and belongs to a built session,
/// so a candidate passes `None`. That is safe now and was not before:
/// `decide_preparation` reads the grade axis off `GradeIntent` — the
/// request's own answers — precisely because the delivered grade is the
/// encoder's and a candidate has no encoder.
pub(crate) fn effective_selection_from_request(
    request: &SessionRequest,
    delivered_height: i64,
    dynamic_range: Option<String>,
) -> EffectiveSelection {
    let codec = match &request.kind {
        SessionKind::Copy { .. } => "source",
        SessionKind::Transcode { .. } => "server_selected",
    };
    EffectiveSelection {
        candidate_id: request
            .candidate_context
            .as_ref()
            .map(|context| context.candidate_id),
        quality_auto: request.automatic,
        height: delivered_height,
        audio_track: request.audio_index,
        audio_alternates: request.split_audio
            && matches!(request.kind, SessionKind::Copy { .. })
            && request.delivery_presentation() != Presentation::Live,
        subtitle_burn: request.subtitle_burn,
        audio_offset_ms: request.audio_offset_ms,
        codec: codec.to_owned(),
        dynamic_range,
    }
}

/// The recipe a client's selection asks for, from the one it is being served.
///
/// **An edit, not a construction.** Every field the selection does not name is
/// carried through unchanged, and that is the whole reason the candidate is a
/// `SessionRequest` rather than a `CreateSession`: a create body structurally
/// cannot express `convert_dolby_vision` — `into_request` hardcodes it false,
/// because a client cannot ask to be handed a Profile 7 → 8.1 conversion — so
/// a candidate round-tripped through one would differ from a *converting*
/// session on that field alone, and report a grade crossing on every exchange
/// for a viewer who changed nothing.
///
/// The caller resolves `height` using the store, the ladder ceiling and the
/// network prior. It passes `source_height` separately because the source
/// height determines whether a manual request can keep the existing copy.
///
/// Four rulings are baked in here, and each is a decision rather than a
/// mapping:
///
/// * **The client's codec and dynamic-range *policies* are not the server's
///   answers.** `hdr10`, `preserve_dolby_vision` and `convert_dolby_vision`
///   come from the caps document through `review_client_plan`, which a
///   selection does not carry, so this legacy edit helper carries them through
///   untouched. Production preparation re-runs the ordinary planner from the
///   retained create-time capability snapshot instead of using this helper.
/// * **Only `SubtitleMode::Burn` is a burn.** Off, Native and Overlay are not
///   video replacements at all (plan §5.2). Mapping a track into
///   `subtitle_burn` for any of them would turn every native-subtitle change
///   into a whole new encode recipe.
/// * **A manual rung on a copy becomes a transcode, except at the source's own
///   height.** A copy has no rung — asking for one is asking for something a
///   copy cannot be. The source height is the exception because that *is* what
///   a copy delivers: asking for it is asking for what you already have. The
///   resulting `DeliveryMethod` crossing is visible to diagnostics while the
///   client's declared preparation capability remains the admission signal.
///
///   The comparison is against `source_height`, **never** against the resolved
///   `height`. A 1080 ask on a 2160 source resolves to 1080 — it is already a
///   ladder rung, so the snap is the identity — and comparing the ask to the
///   result would find them equal and leave a copy copying a rung it cannot
///   serve.
/// * **Auto never changes the delivery method.** It is a request to let the
///   server choose, not a request to stop copying, and turning a direct play
///   into a transcode because the viewer selected Auto would be a downgrade
///   nobody asked for.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn candidate_request(
    current: &SessionRequest,
    selection: &ClientSelection,
    height: i64,
    source_height: Option<i64>,
) -> SessionRequest {
    let mut candidate = current.clone();
    // Auto keeps the server's rung authority whether or not the client named a
    // rung: an Auto ask with a height is "this one for now", not "this one for
    // ever", and turning `quality_auto` off would make it the latter.
    candidate.automatic = matches!(selection.quality, QualitySelection::Auto { .. });
    candidate.audio_index = selection.audio_track;
    candidate.audio_offset_ms = selection.audio_offset_ms;
    candidate.subtitle_burn = match selection.subtitle.mode {
        SubtitleMode::Burn => selection.subtitle.track,
        SubtitleMode::Off | SubtitleMode::Native | SubtitleMode::Overlay => None,
    };
    match (&current.kind, selection.quality) {
        // A transcode simply moves rung.
        (SessionKind::Transcode { .. }, _) => {
            candidate.kind = SessionKind::Transcode { height };
        }
        // Auto and Original leave a copy copying, and a source-height ask is a copy's own
        // delivery asked for by name. Both leave `kind` exactly as it was,
        // which is what carries `convert_dolby_vision` through.
        (SessionKind::Copy { .. }, QualitySelection::Auto { .. }) => {}
        (SessionKind::Copy { .. }, QualitySelection::Original) => {}
        (SessionKind::Copy { .. }, QualitySelection::Manual { height: asked })
            if Some(asked) == source_height => {}
        (SessionKind::Copy { .. }, QualitySelection::Manual { .. }) => {
            candidate.kind = SessionKind::Transcode { height };
        }
    }
    candidate
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn grade_intent_from_request(request: &SessionRequest) -> GradeIntent {
    let (preserve_dolby_vision, convert_dolby_vision) = match &request.kind {
        SessionKind::Copy {
            preserve_dolby_vision,
            convert_dolby_vision,
            ..
        } => (*preserve_dolby_vision, *convert_dolby_vision),
        // A transcode never carries RPUs through: the two questions only
        // arise for a copy, and answering them `false` for a transcode is
        // a statement about the output rather than a default.
        SessionKind::Transcode { .. } => (false, false),
    };
    GradeIntent {
        hdr10: request.hdr10,
        preserve_dolby_vision,
        convert_dolby_vision,
    }
}

#[cfg(test)]
mod tests;
