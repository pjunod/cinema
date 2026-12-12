//! Progress reports from admitted analysis workers.

/// The running worker can report a stage or refresh its current report.
/// Its caller retains the owner that removes the report at the end of work.
pub(crate) trait AnalysisProgressSink: Sync {
    fn stage(&self, stage: &str);
    fn keep_fresh(&self);
}

/// Report a phase boundary of the running title attempt, when it has a row.
pub(crate) fn report_stage(progress: Option<&dyn AnalysisProgressSink>, stage: &str) {
    if let Some(progress) = progress {
        progress.stage(stage);
    }
}

/// The stages a running Dolby Vision title job reports, in the plain words
/// Activity shows. The job's scanner and renderers stream no byte or frame
/// counts, so a title row carries its stage and elapsed time and nothing that
/// would read as a percentage.
pub(crate) mod dv_title_stage {
    /// Claimed, before its first source read.
    pub(crate) const STARTING: &str = "Starting";
    /// The pinned scanner reads the whole title for its aggregate.
    pub(crate) const SCANNING: &str = "Scanning Dolby Vision metadata";
    /// FEL qualification: each sample window rendered and compared.
    pub(crate) const RENDER_AND_COMPARE: &str = "GPU render and compare";
    /// The native FEL playback head, built ahead of a viewer.
    pub(crate) const PREPARING_PLAYBACK: &str = "Preparing enhanced playback";
    /// M7: the held source's content hash.
    pub(crate) const FINGERPRINTING: &str = "Fingerprinting the source";
    /// M7: the census scan and fitted plan for a new title.
    pub(crate) const PLANNING: &str = "Planning the conversion comparison";
    /// M7: the candidate capture and comparison.
    pub(crate) const COMPARING: &str = "Comparing conversion candidates";
    /// The aggregate and its outcome written under the job's fence.
    pub(crate) const PUBLISHING: &str = "Publishing results";
    pub(crate) const ALL: [&str; 8] = [
        STARTING,
        SCANNING,
        RENDER_AND_COMPARE,
        PREPARING_PLAYBACK,
        FINGERPRINTING,
        PLANNING,
        COMPARING,
        PUBLISHING,
    ];
}
