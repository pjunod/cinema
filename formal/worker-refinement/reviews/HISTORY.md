# Reviews recorded before 2026-12-31

This is the text of the `review_basis` field that `mapping.json` carried until
2026-12-31, word for word and in its original order. That order is not by date,
and some passages repeat because merges kept both sides. Only the line breaks
are new: one sentence per line, with a blank line where a review appears to
begin. Do not add to this file. A new review is its own file:
see [How to record a review](../../README.md#how-to-record-a-review).

<!-- review_basis starts -->

E-04ECB2831F.
Reviewed process_library_requests for ItemSend, ScanStart, WalkReturn and ScanFinish.
Associating each expected path with its request changes local scan inputs only.
The worker uses the same send, scan and completion boundaries and holds no new guard across an await.

E-C93C62BED1 admission split.
The admitted queue worker now lives in plurxd-admission.
Test-support exposes the same fault hooks to daemon tests.
Explicit tracing targets preserve attribution.
The production clock anchor excludes the fixture wrapper.
Queue token checks, renewal, settlement and existing observation gaps are unchanged.
This source review records no new execution evidence.

Codex source-only correspondence reconciliation (2026-11-09) for the reviewed pipeline-v2 security corrections.
Refreshed 14 library_work.rs action pins after verifying every mapped anchor remains present.
The worker correspondence continues to cover queue admission/claim, scan start/finish, completion, acknowledgement timeout, detached drain, reconciliation, wake, and arrival; their selected claim/domain/settlement transitions are unchanged.
Credential ownership now uses a keyed hash and expected-file resolution scopes/no-follows probes; those identity and file-selection details are outside the modeled claim/domain protocol.
This is source correspondence only and does not claim Rust test or model-check execution.

Pin migration on 2026-11-15 (Paul's ruling; Claude, claude-fable-5-2): every source row now pins the item its anchor selects (pin_scheme item-v1: scope, item, item_sha256) instead of its whole file.

Migrated at main 40cc6460d, where every whole-file pin matched, so each item pin records source already reviewed under the previous pins.
Rows pin a named item; a match-arm anchor pins its function without the other arms' bodies.
After the single adversarial review of PR #1676, same-file functions and constants that carry part of a row's claim have their own rows (the correspondence dependencies list), and the package contract lists what is covered and what is accepted loss.
No original anchor, model or configuration changes; this changes the drift check and is not review or execution evidence.
The heartbeat.queue.deadline row's symbol is corrected from ActiveBackgroundJob::claim, which does not exist, to ActiveBackgroundJob::start, which holds its anchor.
The adaptive correspondence retains the retained-heartbeat and token-mutex boundaries reviewed on 2026-11-04.
Item pins cover heartbeat registration, the core retained waiter, the daemon stop/join selector, and the bounded retirement outcome.
The worker finish wrapper retains the distinct physical source settlement path.
The current-main dependencies and seven schedule identities remain.
Positive heartbeat join, ambiguous retirement, physical settlement and eventual alias or native release retain their unchecked status.

Codex source-only correspondence reconciliation (2026-11-09) for the reviewed pipeline-v2 security corrections.
Refreshed 14 library_work.rs action pins after verifying every mapped anchor remains present.
The worker correspondence continues to cover queue admission/claim, scan start/finish, completion, acknowledgement timeout, detached drain, reconciliation, wake, and arrival; their selected claim/domain/settlement transitions are unchanged.
Credential ownership now uses a keyed hash and expected-file resolution scopes/no-follows probes; those identity and file-selection details are outside the modeled claim/domain protocol.
This is source correspondence only and does not claim Rust test or model-check execution.

Pin migration on 2026-11-15 (Paul's ruling; Claude, claude-fable-5-2): every source row now pins the item its anchor selects (pin_scheme item-v1: scope, item, item_sha256) instead of its whole file.

Migrated at main 40cc6460d, where every whole-file pin matched, so each item pin records source already reviewed under the previous pins.
Rows pin a named item; a match-arm anchor pins its function without the other arms' bodies.
After the single adversarial review of PR #1676, same-file functions and constants that carry part of a row's claim have their own rows (the correspondence dependencies list), and the package contract lists what is covered and what is accepted loss.
No original anchor, model or configuration changes; this changes the drift check and is not review or execution evidence.
The heartbeat.queue.deadline row's symbol is corrected from ActiveBackgroundJob::claim, which does not exist, to ActiveBackgroundJob::start, which holds its anchor.

Preserved shared-DV/HDR parent review history: Codex source-only correspondence reconciliation (2026-11-09) for the reviewed pipeline-v2 security corrections.
Refreshed 14 library_work.rs action pins after verifying every mapped anchor remains present.
The worker correspondence continues to cover queue admission/claim, scan start/finish, completion, acknowledgement timeout, detached drain, reconciliation, wake, and arrival; their selected claim/domain/settlement transitions are unchanged.
Credential ownership now uses a keyed hash and expected-file resolution scopes/no-follows probes; those identity and file-selection details are outside the modeled claim/domain protocol.
This is source correspondence only and does not claim Rust test or model-check execution.

Checkpoint-yield test-fixture correspondence reviewed on 2026-11-17 at 46f37f2fd809: background_jobs.rs production prefix before #[cfg(test)] pub(crate) mod tests is byte-identical to 4f9a8b228daa; only the checkpoint test yield due-time fixture changed.
All governed background-job anchor occurrence counts are unchanged.
Refreshes that whole-file source pin only; model/configuration/production behavior and prior review history are unchanged.
No new execution, qualification or refinement proof is claimed.

Codex source-only correspondence reconciliation (2026-11-09) for the reviewed pipeline-v2 security corrections.
Refreshed 14 library_work.rs action pins after verifying every mapped anchor remains present.
The worker correspondence continues to cover queue admission/claim, scan start/finish, completion, acknowledgement timeout, detached drain, reconciliation, wake, and arrival; their selected claim/domain/settlement transitions are unchanged.
Credential ownership now uses a keyed hash and expected-file resolution scopes/no-follows probes; those identity and file-selection details are outside the modeled claim/domain protocol.
This is source correspondence only and does not claim Rust test or model-check execution.

Pin migration on 2026-11-15 (Paul's ruling; Claude, claude-fable-5-2): every source row now pins the item its anchor selects (pin_scheme item-v1: scope, item, item_sha256) instead of its whole file.

Migrated at main 40cc6460d, where every whole-file pin matched, so each item pin records source already reviewed under the previous pins.
Rows pin a named item; a match-arm anchor pins its function without the other arms' bodies.
After the single adversarial review of PR #1676, same-file functions and constants that carry part of a row's claim have their own rows (the correspondence dependencies list), and the package contract lists what is covered and what is accepted loss.
No original anchor, model or configuration changes; this changes the drift check and is not review or execution evidence.
The heartbeat.queue.deadline row's symbol is corrected from ActiveBackgroundJob::claim, which does not exist, to ActiveBackgroundJob::start, which holds its anchor.

Preserved shared-DV/HDR parent review history: Codex source-only correspondence reconciliation (2026-11-09) for the reviewed pipeline-v2 security corrections.
Refreshed 14 library_work.rs action pins after verifying every mapped anchor remains present.
The worker correspondence continues to cover queue admission/claim, scan start/finish, completion, acknowledgement timeout, detached drain, reconciliation, wake, and arrival; their selected claim/domain/settlement transitions are unchanged.
Credential ownership now uses a keyed hash and expected-file resolution scopes/no-follows probes; those identity and file-selection details are outside the modeled claim/domain protocol.
This is source correspondence only and does not claim Rust test or model-check execution.

Checkpoint-yield test-fixture correspondence reviewed on 2026-11-17 at 46f37f2fd809: background_jobs.rs production prefix before #[cfg(test)] pub(crate) mod tests is byte-identical to 4f9a8b228daa; only the checkpoint test yield due-time fixture changed.
All governed background-job anchor occurrence counts are unchanged.
Refreshes that whole-file source pin only; model/configuration/production behavior and prior review history are unchanged.
No new execution, qualification or refinement proof is claimed.

Codex C3 source-only timing extraction review (2026-11-19): job lease, Store attempt and exact-release constants now delegate to cluster::timing with all86 deployed values verified equal by an independently compiled exact-base control (38bcf1409 versus09d4d9502).
Reviewed only4 operation-progress alias item changes and2 worker release dependency aliases.
Added explicit jobs/store module dependency pins so changing shared values cannot bypass drift checks.
No runtime algorithm, model, configuration or fairness change; this correspondence review is not a new TLC result.

Current-main source lease integration refreshes three worker source pins.
Start retains the claim deadline, original heartbeat registration and renewal lock ordering.
Caller drop cancels work and leaves the original heartbeat in custody.
Worker finish still follows the logical controller join.
It requests exact source lease release after the handler join only when the strict native probes have positively joined.
An unresolved native probe leaves the lease to normal expiry and supplies no evidence of physical source closure.
Current main replaces the activation witness and Linux completion-ledger release with direct joined release and lease expiry.
These checks establish source correspondence for the selected logical worker only.
Physical Source closure, lease expiry timing and fresh model execution remain separate obligations.

Claude (Opus 5.6) reviewed the reader-turn source drift (E-FEC6AF02B6) in claim_with_resolution: after a refused claim, kinds other than library_scan and metadata_refresh make one more best-effort Store call.
The corresponding library worker skips it, so claim_library is unchanged.
This scoped source review is not execution evidence or a refinement theorem.
