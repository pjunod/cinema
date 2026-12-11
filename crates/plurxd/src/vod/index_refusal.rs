/// One sentence for why a file has no fragment index, and whether waiting will
/// change it.
///
/// The newest recorded refusal wins, and a terminal one outranks a retryable
/// one at the same instant: a file with one pipeline refused for good and
/// another merely truncated is a file an operator has to act on, and the badge
/// that says "pending" for it is the one that never resolves. `None` when the
/// indexer has not tried yet, which is the honest reading of `pending`.
pub(crate) fn index_refusal_summary(
    outcomes: &[plurx_core::segplan::FragmentIndexOutcome],
    now_ms: i64,
) -> Option<(bool, String)> {
    use plurx_core::segplan::IndexRefusal;
    let worst = outcomes
        .iter()
        .max_by_key(|outcome| (u8::from(outcome.is_terminal(now_ms)), outcome.updated_at_ms))?;
    // From the typed decision when there is one, for the same reason the badge
    // is: the legacy refusal carries `Truncated` for every terminal code that
    // is not literally `Unsupported`, so a file that reached its attempt limit
    // was described as "incomplete after N fragments on attempt 5" — the
    // sentence for work still in progress, under a badge that now correctly
    // says it is not.
    let terminal = worst.is_terminal(now_ms);
    let detail = match (worst.typed_code, terminal) {
        (Some(code), true) => match worst.terminal_reason.as_deref() {
            Some(terminal) => format!("{}: {} ({terminal})", code.as_str(), worst.reason),
            None => format!("{}: {}", code.as_str(), worst.reason),
        },
        (Some(code), false) => format!(
            "{}: {} — attempt {} so far",
            code.as_str(),
            worst.reason,
            worst.attempts
        ),
        (None, _) => match worst.refusal {
            IndexRefusal::Unsupported => format!("cannot be indexed: {}", worst.reason),
            IndexRefusal::Truncated { rows } => format!(
                "incomplete after {rows} fragment{} on attempt {}: {}",
                if rows == 1 { "" } else { "s" },
                worst.attempts,
                worst.reason
            ),
        },
    };
    Some((terminal, detail))
}
