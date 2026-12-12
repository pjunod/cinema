use super::*;

pub(crate) use crate::session_correlation::session_log_id;

/// Remove the bearer capability anywhere a child-process diagnostic echoed
/// it. Structured fields already use [`session_log_id`], but ffmpeg repeats
/// paths and complete arguments in stderr; sanitizing the message body keeps
/// those unstructured surfaces under the same contract.
pub(super) fn session_log_text(text: &str, session_id: &str) -> String {
    if session_id.is_empty() {
        return text.to_owned();
    }
    text.replace(session_id, &session_log_id(session_id))
}

pub(super) fn ffmpeg_args_log_message(label: &str, args: &[String], session_id: &str) -> String {
    format!(
        "{label}: {}",
        session_log_text(&crate::scratch_put::redact(&args.join(" ")), session_id)
    )
}

/// One ffmpeg stderr line of a rolling transcode. Informational lines (libva's
/// start-up banner, review 76, P3-1) are debug detail; everything else is a
/// warning, as before.
pub(super) fn log_ffmpeg_stderr(session_id: &str, encoder: &str, line: &str) {
    let informational = crate::ffmpeg::is_informational_diagnostic(line);
    let line = session_log_text(&crate::scratch_put::redact(line), session_id);
    if informational {
        tracing::debug!(
            target: "plurxd::transcode",
            session = %session_log_id(session_id),
            encoder,
            "transcode ffmpeg: {line}"
        );
    } else {
        tracing::warn!(
            target: "plurxd::transcode",
            session = %session_log_id(session_id),
            encoder,
            "transcode ffmpeg: {line}"
        );
    }
}
