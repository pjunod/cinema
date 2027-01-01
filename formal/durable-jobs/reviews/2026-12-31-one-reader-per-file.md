# One process reads a file for all its index builds

Reviewed by Claude Opus 5.6, effort E-1088872BA9. Source review only; the model
was not executed.

- `const CLAIM_SQL` gains one refusing predicate, `claim_file_admission!`: a
  `fragment_index_build` no viewer waits for is not claimed while another
  process runs a build of the same bytes under a live lease. Its holder and
  reader terms no longer charge a claim for the claimant's own running build of
  those bytes, and the turn term does not apply to such a claim.
- `const CLAIM_VERDICT_SQL` evaluates the same predicate as its own group,
  `same_file`.

`ApplyClaim` may leave any queued job unclaimed, so the new refusal removes
behaviours and adds none. It reads only the other build's own lease, so it ends
at settlement or expiry and adds no state.

The relaxed terms do add a behaviour the model does not have. `ApplyClaim`
refuses at two live holders of a key whoever owns them. `CLAIM_SQL` now admits a
claim beside two holders when one of them is the claimant's own build of the
same bytes, whose read is over. The claimant then pauses that build's source, a
step the model has (`PauseSource`), so the excess lasts one command. The holder
limit is a guard of `ApplyClaim` and `ResumeSource`; no checked invariant or property counts holders, and the claim's
compare-and-swap identity, fence, lease, attempt and reservation rows are written
as before. The earlier exclusions from the same count (scrub reads and the
subtitle promotion hash, `HISTORY.md`) are scoped the same way. The model's
conclusions on identity, fencing, publication and settlement stand; it does not
establish a bound on concurrent holders for this case.
