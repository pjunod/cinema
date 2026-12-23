//! Read the rolling ownership facts the daemon's frame exchange needs.
use super::TranscodeManager;

impl TranscodeManager {
    pub async fn rolling_grid_frame_context_for_test(
        &self,
        session_id: &str,
    ) -> Option<(u64, f64, i64)> {
        let session = self.sessions.lock().await.get(session_id).cloned()?;
        Some((
            session.control.current_producer_attempt(),
            session.media_origin_seconds,
            session.target_height,
        ))
    }
}
