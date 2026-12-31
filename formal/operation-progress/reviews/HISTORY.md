# Reviews recorded before 2026-12-31

This is the text of the `review_basis` field that `mapping.json` carried until
2026-12-31, word for word and in its original order. That order is not by date,
and some passages repeat because merges kept both sides. Only the line breaks
are new: one sentence per line, with a blank line where a review appears to
begin. Do not add to this file. A new review is its own file:
see [How to record a review](../../README.md#how-to-record-a-review).

<!-- review_basis starts -->

E-04ECB2831F.
Reviewed process_library_requests and record_candidates.
Selecting series hints and reporting placement conflicts preserve the eight-iteration library work bound and cancellation check before each file.
Series resolution adds a store lookup inside the existing placement I/O boundary.

E-51B39ECC57.
Reviewed spawn_background_loops after the media-session takeover loop gained the process shutdown token, together with main's DVR callback that now receives its sweep interval.
The job worker is still spawned with the transcode manager as its only argument, and the other tasks, their order and their tokens are unchanged.
No change to the model or configurations.

E-0B34F3F79D.
Reviewed spawn_background_loops after the DVR library loop's callback also received the repeat interval and passed it to offer_recording in place of a constant.
The spawned tasks, their order and the shutdown tokens they receive are unchanged.
No change to the model or configurations.

E-0B34F3F79D.
Reviewed spawn_background_loops after the DVR library loop's callback changed from request_scan to offer_recording and the loop lost its unused node id argument.
The spawned tasks, their order and the shutdown tokens they receive are unchanged.
No change to the model or configurations.

E-E7DE473EA6.
Reviewed the serial SQLite transaction arm after slow-apply stage timing was added.
Each statement's prepare time, execute time and VM counters are recorded in process-local atomics.
The first failing statement still ends the loop before any later statement runs, and the transaction still rolls back as a whole; the loop now exits after the timing is recorded instead of inside the match.
Commit, reply order and the applied index are unchanged.

E-7C1CCB6AAD.
Reviewed the explicit AudioPacketPrepare artifact authority and background work loop.
This learner-eligible preparation shares the idle soundtrack slot and participates in claim observation.
It publishes only a node-local manifest under its own live job claim.
It does not own catalogue scans or change progress transitions.

E-C93C62BED1 admission split.
Queue admission, renewal and retirement moved to plurxd-admission.
The original heartbeat still registers before work and joins before retirement.
The copy-analysis lease heartbeat uses the same metrics Arc through a trait object.
Its relocation leaves the selected library loop and wait order intact.
The clock anchor selects the production SystemTime read.
This source review records no new execution evidence.

E-C93C62BED1 source review of 438d7a020.
The DVR library loop receives its existing store, applied view, node ID and scan callback directly.
The same shutdown token, launch order, scan fields and job manager are retained.
The selected library worker model is unchanged.

E-C93C62BED1 source review of 880ddd769.
The dispatcher now subscribes through background_work to the same process-wide eight-slot broadcast before signaling readiness.
The enqueue path wakes that same channel.
Queue polling order, durable claims and shutdown behavior are unchanged.
This updates source correspondence only.
Astra (gpt-6-astra) reviewed PR1255 source drift at e5b4caf45: fragment admission remains try-only, library work remains independently polled, and modeled scheduler/worker shutdown behavior is unchanged.
The new cache-maintenance loop owns a separate shutdown token.
All four affected anchors remain unique; model and configuration semantics are unchanged.
This scoped source review is not execution evidence.

Construction correspondence reconciliation on 2026-10-26 against origin/main 087e836d369eb2b8f94ec1d0454ea6c157612df9: selected library candidate/claim, queue heartbeat, bind/complete, heartbeat join and local retirement paths are unchanged.
BackgroundJobStore adds separately kind-scoped text-caption methods; Hiqlite adds independent schema installation without changing the mapped transaction timeout. main.rs only declares the text-translation module at this boundary. admit_fragment remains try-only and retains its existing source-work helper.
Two-thread speech work shares the background-heavy gate, while one-thread read attestation uses ordinary speculative CPU admission; their competition is outside this selected-worker model and supplies no new fairness guarantee.
The obsolete unused queued-fragment wrapper is removed; speech qualification uses its own cancellable FIFO path.
This authored construction mapping refresh is not the pending final adversarial review, test execution or TLC qualification; model/configuration bytes, fairness premises and prior receipts retain their identities.

Final construction rustfmt refresh on 2026-10-26 changes only line wrapping in read_shared_captions trait/adapter arguments and module declaration ordering; mapped selected-worker behavior, anchors, model/configuration bytes and pending evidence boundaries are unchanged.

Independent final adversarial correspondence review on 2026-10-26 of the frozen completion/retarget delta atop be9ee45ae: shared queue changes add producer-node/preparation-incarnation predicates only for subtitle_translation_prepare/range and a legacy-defaulted subtitle range payload field.
Selected library_scan/metadata_refresh enqueue/claim, binding, renewal, cancellation, publication and cleanup behavior is unchanged.
The exact legacy-caption trigger migration and its shared-queue effects were inspected: only caption jobs for the same operation are cancelled; library kinds are excluded.
SQLite v117 and Hiqlite recognize the complete old shape before the transactional trigger replacement and reject unknown shapes.
Added store-contract module wiring is test-only.
New mapping dependencies pin the migration recognizer and replacement trigger so their isolation cannot drift silently.
This supersedes the earlier construction-only correspondence status for these changes; source hashes and unchanged anchors do not establish Rust test execution, TLC qualification, remote-worker liveness or new modeled caption guarantees.
Model/configuration/fairness bytes and historical receipts remain unchanged.

Independent bounded moving-playback correspondence review on 2026-10-26 atop 352137f764d8cf87d530352222d5948a77275d4f: Hiqlite only chains exact recognized caption extensions and SQLite adds caption migration118; selected library transaction/publication/timeout paths are unchanged.
The exact original0/retarget1/continuity2 recognizer and new continuity SQL were inspected.
Capture/retirement triggers select only subtitle_translation_range; demand revocation deletes only matching caption grant rows; the replacement mutation trigger retains the previously reviewed caption-only job effects.
New dependency anchors pin those isolation boundaries.
Selected library enqueue/claim/renewal/binding/settlement semantics, model/configuration bytes, fairness premises and historical receipts remain unchanged.
This is source correspondence, not runtime execution, TLC qualification, caption liveness proof or a refinement theorem.
Incoming main correspondence record: Codex reviewed HTTPS completion source f18c39e66954b71fcedcf8f463914f112498a518 against main 9bcfa9ca1f792d214122762981c84c85ba5b3e64 on 2026-10-25; the parent coordinator approved this scoped disposition.
Fragment enqueue receipt guards move before Existing only when fragment/analysis fields are present; ordinary selected library inputs omit those fields.
Claim replay, binding, renewal, cancellation, settlement and fenced publication remain unchanged.
Managed-schema bootstrap preserves the validated resource view and the QueueSql implementation is unchanged.
AppState adds a public HTTPS control field; main adds separate TLS listener ownership without changing the selected worker spawn or wait/lock order.
Tokio 1.53.1 and Hiqlite 0.14.0 remain pinned.
This refresh covers whole-file source correspondence only: general fragment admission, bootstrap/startup and public TLS lifecycle remain outside the selected library-worker models.
Model/configuration/toolchain bytes, exact anchors and rejection rules are unchanged; no new formal guarantee or execution evidence is claimed by this review.
See the scoped contract/wait-map notes.

Codex and the parent coordinator reviewed completion source 5eacfd4c6b83a6f036627a0bfb80c60d0d59cba9 on 2026-10-25.
Only identity-repair result classification changes in the shared publication file: the optional guarded annotation set-copy accepts zero-to-many rows, while complete-vector and all other exact-one checks remain.
Identity repair is outside the selected library-worker progress model and is not proved here. atomic_publication renewal, authority binding, wait/lock order, selected publication SQL/anchors and worker cancellation/settlement are unchanged.
Two whole-file pins are refreshed for source correspondence only.
Model/configuration/source-anchor/validator/scope bytes are unchanged; this adds no liveness, runtime, theorem, physical or qualification guarantee.

Integration of HTTPS 67b09d29c with main 167af4616 preserves the selected library-worker protocol.
Upstream adds three FEL trait/delegation methods outside the selected library scope and an off-boot VAAPI probe plus independent handoff-pruning loop; HTTPS retains fragment-only receipt fencing, publication result classification and TLS ownership.
The Store parent composes strict historical fixtures and source-backed inventory; formal_publication remains unchanged.
Only reviewed whole-file correspondence pins change; no model, configuration, exact anchor, validator or governed scope changes.
FEL, handoffs, identity repair, historical migrations and public TLS remain excluded; no new theorem or qualification is claimed.
The integration platform repair gates only extend_fragment_admission to Linux, matching its FEL-only consumers.
The selected admit_fragment body and try-only admission order are unchanged; row 41 is a whole-file correspondence refresh, not proof of the FEL extension.

Codex scoped source correspondence review on 2026-10-28 compares PR #1301 runtime source 7d2d4a9c777d42f6f3cb28db8e2a7d5be6f46a37 with main 77e9858277813456bb94e855ec62ed3e9fd65af8.
New title-only trait/delegation methods, local index-wait bookkeeping, stale-FEL selection and analysis publication do not change selected library_scan/metadata_refresh claim, binding, renewal, cancellation, settlement, insert_item_fenced or token/publication lock ordering.
The analysis publisher validates source/scanner/generation and invokes the existing title trigger with job_id NULL, matching no queue/waiter settlement rows; its title binding and probe JSON remain outside the selected models.
Formal-publication parent registration and selected examples are unchanged.
Only reviewed whole-file pins are refreshed; existing anchors, model/configuration/toolchain bytes, bounds, properties, scope and historical receipt identities are preserved.
This source review supplies no new execution, formal guarantee or qualification claim; fresh affected smoke receipts are separate.

Scoped author/source correspondence audit on 2026-10-28 compares immutable 24d1bad72bed328b6de9a568a3537f375f9c206f with runtime/test source d03c8abdf17dea7147e112a32fec274834151fca.

Codex agent /root/diagnose_core_failures authored the core fixture and membership SQL changes and performed this source audit; this is not an independent review of its own implementation.

Independent Codex agent coverage_review reviewed the implementation diff and this metadata disposition on 2026-10-28, finding no blockers.
That review ran no builds, tests or TLC checks and supplies no new qualification claim.
Whole-file hashes at the immutable base exactly match the previous pins; changed mapped-file hashes below identify the current source, and every retained exact anchor remains unique.
Membership repairs Hiqlite first-appearance parameter binding in maintenance lease consumption, heartbeat acknowledgment and status capability/active-session projection.
Exact node/claim/lease, maintenance and current-session predicates are preserved; values now bind to their intended predicates.
The mapped ClusterJobAuthority implementation and may_run_cluster_jobs body are byte-identical and still fail closed for local maintenance or unreadable/non-voter authority.
Membership lifecycle, status projection and maintenance drain are outside this selected library-worker progress model.
State adds only a cfg(test) backfill module declaration; mapped scheduler/worker bodies and token/publication wait and lock ordering are unchanged.
Four whole-file row pins are refreshed.
See WAIT-MAP.md for the scoped disposition.
No model, configuration, bounds, properties, fairness premises, toolchain, exact anchor, historical source-anchor snapshot, validator or scope changes are made.
This source-mapping consistency refresh supplies no new runtime evidence, TLC execution, refinement theorem, liveness guarantee, physical acceptance or qualification; earlier receipts retain only their recorded source identities.
Fresh affected smoke/full execution, when performed, is separate evidence.

Integration author audit 2026-10-29 against main66a33d723: retain its schema120/resource-admission mapping and exact anchors; combine the strict historical caption/managed rewind and test registrations, updating the Store parent/state whole-file pins.

Independent Codex coverage_review verified the combined pins, anchors, model inputs and ownership census with no findings; that review ran no builds, tests or TLC.
No new TLC or runtime qualification is claimed.

Scoped source correspondence review on 2026-10-29 compares main 66a33d723096ee931ce2e05e860f51f8f3671513 with incoming main 10f45ae5f2619ab3e807b5576bf6ffb39ade6e86 and the repair worktree. main.rs adds a read-only Sharing HostCapabilities command and separate sharing_host/sharing_network loops using the existing background shutdown token.
The mapped background_work_loop call, selected library scheduler/worker bodies and token/publication wait and lock order are unchanged.
Sharing host reconciliation and invitation-network lifecycle, including their child work and shutdown, remain outside this selected-worker model; this refresh does not prove their resource contention or liveness. subtitle_translation_schema.rs changes only a cfg(test) upgraded-version expectation from 119 to 120; its production recognizer and upgrade guards are unchanged.
Two whole-file row pins follow the inspected bytes, with retained exact anchors still unique.

Codex agent coverage_review inspected the source and authored this mapping refresh; parent and independent Codex diagnose_core_failures metadata review found no issues.
Model/configuration/toolchain bytes, bounds, fairness premises, properties, scope, validators and historical receipt/source-anchor identities are unchanged.
This review ran no builds, tests or TLC and supplies no new runtime, refinement, liveness or qualification evidence.

Scoped artifact-caption source review on 2026-10-28: managed v3/SQLite v121 removes the media-reader row only for the new closed subtitle_text_translate_artifact kind; legacy extraction-capable subtitle_text_translate stays conservative.
The worker reads pinned verified materialized input without extraction fallback, and explicit Retry reacquires before enqueue.
Exact v2 predecessor guards preserve active owners and reservations and refuse stale installers.
Selected library_scan/metadata_refresh resource/provider rows, binding, renewal, publication, settlement and physical admission remain unchanged.
Existing anchors and all model/configuration/property/bound/toolchain inputs remain unchanged.
New v3 view/guard anchors record runtime correspondence only; online upgrades and caption progress remain outside the selected models.
No new execution or qualification is claimed.

Integration source correspondence on 2026-10-29 retains both parent audits and exact v121/v3 anchors.
Current whole-file hashes identify the merged source; fixture/schema evolution and caption/runtime changes remain outside the selected finite library-worker models.
No model, configuration, property, fairness premise, scope, historical receipt or validator is changed, and this metadata reconciliation supplies no new execution or qualification.

Fixture-only integration audit on 2026-10-29 updates current upgrade assertions from SQLite120 to121 and counts both accepted text-translation job kinds before historical caption rewinds.
Exact managed v1/v2/v3 witnesses preserve strict schema/marker pairing, owned work and receipts; the selected formal_publication registration, production recognizer and finite library-worker protocol remain unchanged.
Whole-file pins track these test/fixture changes only; no new formal execution, theorem, liveness or qualification is claimed.

Additional incoming-parent source audit (historical source identities retained): Scoped review on 2026-10-29 against d5cd47353689c94cd896633f25d5d5dfc900f5f3: subtitle_translation_schema.rs changes only its historical-v115 migration test, expecting the current composed schema and verifying managed v2.
The exact original/retarget/continuity recognizer and all production migration SQL are unchanged.
SQLite historical fixtures now validate the exact empty v120 tail before their existing guarded rewind; unknown layouts, markers and retained work refuse before mutation.
The reviewed consistent-read census adds no runtime read and retains its unannotated ceiling.
Refresh the one caption-recognizer whole-file pin; selected library authority/progress behavior, models, configurations, historical anchors and qualification identities remain unchanged.
This source review supplies no execution evidence.

Scoped review on 2026-10-29 of the startup test listener seam: the test-only constructor retains a prebound socket through startup; non-test binding and the selected background_work_loop spawn/argument are unchanged.

Refresh only live Table44 correspondence.
No selected-worker scheduling, shutdown, model, configuration, anchor or historical qualification identity changes; this source review is not execution evidence.

Scoped lock correspondence review on 2026-10-29: the macOS-only Wasmtime runtime moves from49.0.2 to50.0.0 with its required Cranelift/internal dependencies, removing the upstream Mach receiver interrupt bug.
Default native traps and parser epoch/memory/stack/import restrictions remain.
Tokio1.53.1 and Hiqlite0.14.0 are unchanged; selected library-worker code, exact anchors, models/configurations/toolchain and historical qualification identities are unchanged.

Refresh only the Cargo.lock whole-file correspondence.
This is not formal execution or a new progress guarantee.

Scoped test correspondence review on 2026-10-29: the native executable fixture regression keeps four forkers and300 immediate fixture executions, but bounds their work to1200 actual fork/exec attempts with per-round synchronization, checks every outcome and joins all workers on failure.
The test-only pre_exec callback holds inherited descriptors briefly using async-signal-safe poll.
The production executable helper and selected background_work_loop spawn/argument are unchanged.

Refresh only live Table44 whole-file correspondence; historical anchors, models/configurations/toolchain and qualification identities remain unchanged.
This source review supplies no runtime or formal execution evidence.

Integration source review on 2026-10-29 combines explicit inherited native helper environment with main selected-stderr capture.
Existing ordinary callers retain their environment and cancellation/reap owner; new selected-stderr callers use the clean environment and same fully draining reader owner.
Selected library cancellation semantics and exact anchors remain unchanged.

Refresh only the live bounded.rs correspondence; no model, configuration, historical anchor, toolchain, execution or qualification identity is changed.

Local integration source correspondence on 2026-10-29 combines repair59c648db with main5ac9d8f25.
Both parent audits and exact anchors remain; live Cargo.lock/main.rs pins retain incoming macOS runtime and bounded test-only fork-stress changes.
Resolved Store-conformance and caption-schema fixture hashes follow their combined, stronger closed-tail/marker/data checks and the schema121/managed-v3 witness.
Selected formal-publication and library-worker bodies retain their exact anchors.
This metadata update changes no model, configuration, fairness premise, property, validator or historical qualification identity, and supplies no new runtime or TLC evidence.
The frozen59c measurement and the current integration candidate are separate source identities.

Scoped source correspondence review on 2026-11-01 (Claude, claude-opus-5-5) of PR #1339 against main df27550d1: state.rs adds only an AppState sharing_logs ring field and its constructor wiring; main.rs adds a sharing_diagnosis module declaration and a third filtered log BufferLayer in the subscriber.
Mapped scheduler/worker bodies, background_work_loop spawn/arguments, token/publication wait and lock order and every exact anchor are unchanged and unique.
Only the whole-file pins for those two sources are refreshed; model/configuration/toolchain bytes, bounds, properties, scope and historical receipts are unchanged.
This source review supplies no execution, TLC or qualification evidence.

Scoped author/source correspondence audit on 2026-11-01 for PR #1308 against main eb3229a65bf056e54b9f76ae9b1bcd78acbf72cc: main.rs adds boot-active HTTPS redirect-port validation and wraps only the public HTTP router after the separate HTTPS and Jellyfin listeners take the original router.
The selected background_work_loop spawn/argument and worker shutdown consumers are unchanged.
HTTP redirect startup, request handling and public listener latency remain outside the finite library-worker progress guarantee.

Refresh only live Table44 whole-file correspondence; exact anchors, model/configuration/toolchain bytes, properties, bounds, fairness premises, scope and historical receipts are unchanged.

Codex landing agent /root/triage_ready_prs authored this scoped source audit; it is not a second independent adversarial review or new execution, TLC or qualification evidence.

Scoped author/source correspondence audit on 2026-11-04 for PR1378 compares origin/main edf6d08faf549554b9892dee582406ff79af1c97 with runtime 88fa37663.
All five affected prior source fingerprints match that base.
The exact-owner lookup and public canonical identity helper add no claim, renewal, binding, commit, cancellation or settlement SQL change.
Cleanup now passes its exact Store context; startup and scheduler add verified-host-reboot replay outside the selected worker protocol.
New dependency pins identify custody integration, the reboot replay and its preparation helper (plus startup or the lookup where not already mapped), without granting them modeled actions or physical-stop authority.
Physical termination, durable filesystem publication, Store-context isolation, aborted-activation reconciliation and same-boot recovery liveness remain runtime obligations outside these models.
Existing anchors, model/configuration/toolchain bytes, properties, bounds, fairness and historical receipts are unchanged.
This author participated in implementation; the audit is not an independent review, execution receipt, qualification or refinement theorem.
See the dated formal contract/wait-map audit and PR review.

Claude (claude-opus-5-5) reviewed main ce11e8fd2's authority-source drift on 2026-11-08; author review pending independent check. background_jobs.rs changes only a cfg(test) fixture (the lost-claim acknowledgement test settles joined source custody first); main.rs spawns a read-only, cancellable worker-capacity cache loop beside the existing background loops; produce.rs adds a tracing target to one warning.
No selected claim, binding, renewal, settlement, publication, wait or lock path changes; whole-file pins only are refreshed.

Claude (claude-opus-5-5, pipeline-v2 builder) authored scoped source correspondence on 2026-11-08 for PR #1404 (effort/pipeline-v2 T1) against main 1d11f0cdf. background_jobs.rs adds six trait methods that delegate to the new scan_request_v2 module; background_jobs_library.rs routes enqueue through enqueue_with, which validates an optional contract-v2 seed, refuses it for anything but Targeted input and adds it to the enqueue command body; ENQUEUE_SQL and the library_scan/metadata_refresh claim, binding, renewal, cancellation, settlement and insert_item_fenced paths are unchanged.
The sidecar installs as an independent extension at SQLite v125 and after dispatch turns on Hiqlite (shape and marker verified); its admission trigger writes only when the enqueue command carries a scan_request_v2 object, so full scans and metadata refresh are unaffected, and a (key_id, request_key) collision aborts only that targeted admission.
The census pins its two committed-authority reads; the unannotated ceiling is unchanged. store_contract.rs adds a test module, the six methods to its inventory, a replicated sidecar check and the sidecar import-plan name; the shared fixtures validate and remove the exact empty v125 sidecar before main's v122-v124 source rewind.
Whole-file pins only are refreshed; anchors, models, configurations and qualification identities are unchanged.
This is author correspondence, not independent review or execution evidence.

Claude (claude-opus-5-5, pipeline-v2 builder) reviewed PR #1405 (effort/pipeline-v2 T2) on 2026-11-08 against T1 dd22ccd21 and main 1d11f0cdf; author review pending independent check.
The targeted job keeps kind library_scan with generation library-targeted-v1 and priority 3 through the unchanged ENQUEUE_SQL/CLAIM_SQL, claim, binding, renewal and settlement paths.
Its probe-only admission is still one owned admission held through JoinWork; it only removes heavy-lane pressure schedules.
A refused targeted claim triggers read-only source-reader observation and an advisory sidecar waiting_on write, outside every modeled transition and holding no lock.
A targeted fence refusal yields with a positive not-before (250 ms), which maps to the same abstract YieldMs as the 5 s driver delay.
The targeted scan publishes through the same bound PublicationStore and insert_item_fenced.
Models, configurations and properties are unchanged; whole-file pins only are refreshed.
See CONTRACT.md and WAIT-MAP.md (T2 section).
This is source correspondence, not execution evidence.

Claude (claude-opus-5-5) reviewed PR #1406 (effort/pipeline-v2 T3) on 2026-11-08 against T2; author review pending independent check.
Contract v2 admission goes through the T1-reviewed enqueue_library_work_v2; request_key replay reads and queue_position writes are advisory; wait_ms is caller-side waiting on a local Notify with a bounded durable re-read.
An unreadable target completes its request as failed through the unchanged fenced complete_library_work path.
No modeled transition changes; whole-file pins only are refreshed.

Claude (claude-opus-5-5) reviewed PR #1407 (effort/pipeline-v2 T4) on 2026-11-08 against T3; author review pending independent check.
The creating-key status read joins the request record with its sidecar and projects running/queued and path_unreadable from existing durable fields; reads only, outside every modeled transition.
Whole-file pins only are refreshed.

Revised on 2026-11-08 for decision (a) on #1405 (#15516) after the independent check #15422.
Managed resource view v5 (SQLite v126, guarded Hiqlite upgrade from v4) drops the source_io requirement of library_scan jobs of generation library-targeted-v1; provider keys and every other kind are unchanged and existing reservations stay owned.
ApplyClaim's two-holder refusal over-approximates CLAIM_SQL's one-non-live-holder source-reader rule; the targeted job is outside that rule and the per-library scan:library fence (AcquireDomain/RefusalRelease/RefusalSettle) is its only serialiser against its own library's scan.
Changed anchors: claim_library no longer reads source-reader holders or writes waiting_on on a refused claim (a refused targeted claim leaves the job queued and writes nothing); process_library_requests clears waiting_on at pass start; the env fence refusal (Request::AcquireDomain path) writes full_scan:<library> and yields with not-before min(driver, now+250 ms).
Operation progress Admission (try-only) describes library-work-v1 only and StoreApply has no claim-refused outcome, so targeted-request progress is not proved.
Models, configurations and properties are unchanged.
Source correspondence, not execution evidence.

Rebound on 2026-11-08 after a doc-comment-only change to crates/plurxd/src/state.rs (the request record's waiting_on vocabulary no longer lists heavy_lane, decision (a) on #1405); no behaviour change.

Rebound on 2026-11-08 for the cancelled-request fix on #1407: library_work.rs request_record maps a cancelled waiter (and any non-pending, non-succeeded state) to status failed, with code cancelled for a cancellation, so the request record has only the four contract statuses; state.rs changes only a doc comment.
Read-side record mapping only: no queue, claim, domain, binding or publication change.

Revised on 2026-11-08 for Fable's #1405 re-review: claim_library and library_candidate_readiness call refresh_targeted_wait for a targeted candidate left queued by playback protection or a CLAIM_SQL refusal (provider two-holder cap), rewriting waiting_on to full_scan:<library> when its own fence lease is visibly live (lease_expiry_hint) and empty otherwise; env.rs AcquireDomain writes full_scan only when the fence lease is held, not on a coordination error.
Advisory sidecar writes and a local lease hint only; no claim, domain, binding or publication change.
The contract text now names the reachable refusals (playback protection, may_run_cluster_jobs, the provider cap, a lost race).
Reconciled 2026-11-09 by Codex for final pipeline-v2 security corrections: scan sidecars use the credential hash rather than reusable numeric API-key IDs; expected-file probes enforce lexical scope and no-follow checks before filesystem resolution; the Source fixture installs its existing arbitration prerequisite.
Selected queue claim, settlement, domain-fence and worker-driver transitions and all model/configuration bytes remain unchanged.
This source correspondence refresh is not test execution evidence.

Codex independently reviewed 6c5412d44 against 2ad533907 on 2026-11-09.
Whole-file drift adds Analysis digest-ID admission and tests only; mapped StorageDomainMapping and resolve_background_custody bodies remain byte-identical and unique.
Exact request/node/fence key and SQL authority/resource predicates remain unchanged; selected library/job semantics, model/configuration/fairness and prior receipts are unchanged.
This refresh records source correspondence only, not model execution, runtime repair or new liveness qualification.

Final shared-policy delta independently reviewed on 2026-11-09: normal analysis creation/reconciliation retain 64 bytes, legacy repair retains 128 bytes, and custody accepts the full persisted opaque-ID range.
Exact node/fence and SQL authority predicates remain unchanged.
StorageDomainMapping and resolve_background_custody remain unique and byte-identical; only the reviewed whole-file pin changes.
This correspondence refresh is not model execution or fleet acceptance.

Merge of main into E1c (2026-11-12): crates/plurxd/src/state.rs differs from main only by E1c's reviewed 2-line hunk (the route-view handle), which is identical to its diff against the E1c base; main's own state.rs change was reviewed on main.
No anchored region changes meaning; whole-file pins rebound.
D3a follow-up (2026-11-12): since the reviewed blob (f83e18808), crates/plurx-core/src/store/hiqlite.rs changes only in validation_duplicate_instance_id_transaction, which now passes its Store-method label to TimedClient::txn.
None of the anchored regions (the timeout constants, the txn definition, the timeout drop, the retention schema citation) changes; whole-file pins rebound.

Merge of main (cfe2c0107) into the E1c+D3a+D3t branch (2026-11-13): for hiqlite.rs, sqlite/mod.rs and state.rs the merged file differs from main by exactly the branch's own hunks (identical +/- lines to its diff against the merge base), which were reviewed at their rebinds; main's own changes to these files were reviewed on main.
Whole-file pins rebound.
Main merge follow-up (2026-11-13): hiqlite.rs changes only by adding the D3a label custody_retention_schema_version to main's two new custody-retention shape and marker reads; no anchored region changes.
Whole-file pins rebound.
Second main merge (2026-11-13, main e81ef87c4): state.rs differs from main by exactly this branch's reviewed hunks; main's #1546 change to state.rs was reviewed on main.
Whole-file pins rebound.

Codex integration of main c37058e23 on 2026-11-13: compared each drifted source file diff against main with D3b HEAD against merge base; added/removed lines are identical.
Main additions and reviewed D3 hunks are both preserved; mapped semantics, model and configuration bytes are unchanged.
Whole-file source pins only are rebound; this is source correspondence, not execution evidence.
PR #1552 source-correspondence refresh (2026-11-13): main.rs only places the image-only DvHelperIdentity enum variant and both dispatch arms behind the same Linux boundary as vodencode::dv_runtime, regrouping its unchanged no-op pre-dispatch arm.
Linux command behavior is unchanged.
The source-custody recovery startup and background worker-spawn anchors remain unique and byte-identical; no modeled authority, transition, fairness premise, model or configuration changes.
This whole-file hash rebind records scoped source review, not model execution or new qualification.

Codex integration of main c32d8197d on 2026-11-13 preserves both review appendices and the platform source pins by structural three-way merge.
D3 source hunks are unchanged; no model or configuration semantics change.
This records source correspondence, not test execution.

Pin migration on 2026-11-15 (Paul's ruling; Claude, claude-fable-5-2): every source row now pins the item its anchor selects (pin_scheme item-v1: scope, item, item_sha256) instead of its whole file.

Migrated at main 40cc6460d, where every whole-file pin matched, so each item pin records source already reviewed under the previous pins.
Rows pin a named item; a match-arm anchor pins its function without the other arms' bodies.
After the single adversarial review of PR #1676, same-file functions and constants that carry part of a row's claim have their own rows (same-file dependency of ...), and the package contract lists what is covered and what is accepted loss.
No original anchor, model or configuration changes; this changes the drift check and is not review or execution evidence.

Integration source review on 2026-11-18 of PR1676 head804633cb4 with main965900224: retain current main source byte-for-byte and the item-v1 schema.
Main extracted claim logic into claim_attempt and local_claim_verdict, and split CLAIM_SQL predicates into macros; preserve coverage with explicit item rows for those helpers, the verdict/statement constants and extracted predicate macros instead of silently shrinking the prior claim-statement pin to claim_state.
The daemon now reports Skipped/Settled/Proposed attempts; claim acknowledgement/deadline resolution and the selected library candidate listing (admissible_only=false) retain their authority and wait boundaries.
Trait/adapter changes and Hiqlite local-replica reads are incoming main, not implementation changes by this integration.
Rebind only the nine changed item pins across the packages after source comparison; keep all current source anchors and dependency rows.
These models do not establish replica application liveness, title/artifact admission, live rollout or new runtime qualification.
Model/configuration/toolchain bytes and historical receipts retain their identities; fresh affected formal smokes and Main promotion remain required.

Codex scoped HDR playback ownership correspondence on 2026-11-17 at PR1727 source 19266fde08e2 against main e59cd50c69b1, with independent Sol source review: explicit Background producer requests preserve domain-only publication guards; observer policy enqueue is fenced before retirement and acknowledgement still precedes releasing held reads.
Custody activation is byte-identical.
Observer publication, scheduling/byte service and physical joins remain runtime obligations outside these finite models.
See CONTRACT.md; no model/configuration/fairness or historical qualification changes, and no new execution or refinement proof is claimed.
HDR integration with main1d350d82 on2026-11-18: retain every current-main item pin and added claim/predicate dependency.
The pinned custody activation and TranscodeManager producer items are byte-identical; HDR changes in those files occur outside the pinned items.
No item hash is refreshed.
Historical whole-file correspondence below remains dated review context, not current item-drift or execution evidence.
Model/configuration/fairness bytes and qualification identities remain unchanged.
Adaptive effort correspondence at 22630e27 and 2dc07bd0 records retained heartbeat registration and join, token preservation after ambiguous settlement, and the separate title requalification read/bind gap.
The dated adaptive, title, subtitle, Linux-cfg, managed-v2, HTTPS, sharing, and M4 source reviews retain the scopes and identities in CONTRACT.md.
The 2026-11-02 merge of main 7ea74370b into effort ca95fde57 preserved the shared driver and original admission through the work keeper.
In the item-v1 schema the adaptive controller and its retained task are mapped separately.
Joined physical-source settlement and journal cleanup, verified host reboot, last admission alias release, and native closure remain outside the bounded correspondence.
Historical source reviews and execution receipts retain their original identities.
Astra (gpt-6-astra) reviewed PR1255 source drift at e5b4caf45: fragment admission remains try-only, library work remains independently polled, and modeled scheduler/worker shutdown behavior is unchanged.
The new cache-maintenance loop owns a separate shutdown token.
All four affected anchors remain unique; model and configuration semantics are unchanged.
This scoped source review is not execution evidence.

Construction correspondence reconciliation on 2026-10-26 against origin/main 087e836d369eb2b8f94ec1d0454ea6c157612df9: selected library candidate/claim, queue heartbeat, bind/complete, heartbeat join and local retirement paths are unchanged.
BackgroundJobStore adds separately kind-scoped text-caption methods; Hiqlite adds independent schema installation without changing the mapped transaction timeout. main.rs only declares the text-translation module at this boundary. admit_fragment remains try-only and retains its existing source-work helper.
Two-thread speech work shares the background-heavy gate, while one-thread read attestation uses ordinary speculative CPU admission; their competition is outside this selected-worker model and supplies no new fairness guarantee.
The obsolete unused queued-fragment wrapper is removed; speech qualification uses its own cancellable FIFO path.
This authored construction mapping refresh is not the pending final adversarial review, test execution or TLC qualification; model/configuration bytes, fairness premises and prior receipts retain their identities.

Final construction rustfmt refresh on 2026-10-26 changes only line wrapping in read_shared_captions trait/adapter arguments and module declaration ordering; mapped selected-worker behavior, anchors, model/configuration bytes and pending evidence boundaries are unchanged.

Independent final adversarial correspondence review on 2026-10-26 of the frozen completion/retarget delta atop be9ee45ae: shared queue changes add producer-node/preparation-incarnation predicates only for subtitle_translation_prepare/range and a legacy-defaulted subtitle range payload field.
Selected library_scan/metadata_refresh enqueue/claim, binding, renewal, cancellation, publication and cleanup behavior is unchanged.
The exact legacy-caption trigger migration and its shared-queue effects were inspected: only caption jobs for the same operation are cancelled; library kinds are excluded.
SQLite v117 and Hiqlite recognize the complete old shape before the transactional trigger replacement and reject unknown shapes.
Added store-contract module wiring is test-only.
New mapping dependencies pin the migration recognizer and replacement trigger so their isolation cannot drift silently.
This supersedes the earlier construction-only correspondence status for these changes; source hashes and unchanged anchors do not establish Rust test execution, TLC qualification, remote-worker liveness or new modeled caption guarantees.
Model/configuration/fairness bytes and historical receipts remain unchanged.

Independent bounded moving-playback correspondence review on 2026-10-26 atop 352137f764d8cf87d530352222d5948a77275d4f: Hiqlite only chains exact recognized caption extensions and SQLite adds caption migration118; selected library transaction/publication/timeout paths are unchanged.
The exact original0/retarget1/continuity2 recognizer and new continuity SQL were inspected.
Capture/retirement triggers select only subtitle_translation_range; demand revocation deletes only matching caption grant rows; the replacement mutation trigger retains the previously reviewed caption-only job effects.
New dependency anchors pin those isolation boundaries.
Selected library enqueue/claim/renewal/binding/settlement semantics, model/configuration bytes, fairness premises and historical receipts remain unchanged.
This is source correspondence, not runtime execution, TLC qualification, caption liveness proof or a refinement theorem.
Incoming main correspondence record: Codex reviewed HTTPS completion source f18c39e66954b71fcedcf8f463914f112498a518 against main 9bcfa9ca1f792d214122762981c84c85ba5b3e64 on 2026-10-25; the parent coordinator approved this scoped disposition.
Fragment enqueue receipt guards move before Existing only when fragment/analysis fields are present; ordinary selected library inputs omit those fields.
Claim replay, binding, renewal, cancellation, settlement and fenced publication remain unchanged.
Managed-schema bootstrap preserves the validated resource view and the QueueSql implementation is unchanged.
AppState adds a public HTTPS control field; main adds separate TLS listener ownership without changing the selected worker spawn or wait/lock order.
Tokio 1.53.1 and Hiqlite 0.14.0 remain pinned.
This refresh covers whole-file source correspondence only: general fragment admission, bootstrap/startup and public TLS lifecycle remain outside the selected library-worker models.
Model/configuration/toolchain bytes, exact anchors and rejection rules are unchanged; no new formal guarantee or execution evidence is claimed by this review.
See the scoped contract/wait-map notes.

Codex and the parent coordinator reviewed completion source 5eacfd4c6b83a6f036627a0bfb80c60d0d59cba9 on 2026-10-25.
Only identity-repair result classification changes in the shared publication file: the optional guarded annotation set-copy accepts zero-to-many rows, while complete-vector and all other exact-one checks remain.
Identity repair is outside the selected library-worker progress model and is not proved here. atomic_publication renewal, authority binding, wait/lock order, selected publication SQL/anchors and worker cancellation/settlement are unchanged.
Two whole-file pins are refreshed for source correspondence only.
Model/configuration/source-anchor/validator/scope bytes are unchanged; this adds no liveness, runtime, theorem, physical or qualification guarantee.

Integration of HTTPS 67b09d29c with main 167af4616 preserves the selected library-worker protocol.
Upstream adds three FEL trait/delegation methods outside the selected library scope and an off-boot VAAPI probe plus independent handoff-pruning loop; HTTPS retains fragment-only receipt fencing, publication result classification and TLS ownership.
The Store parent composes strict historical fixtures and source-backed inventory; formal_publication remains unchanged.
Only reviewed whole-file correspondence pins change; no model, configuration, exact anchor, validator or governed scope changes.
FEL, handoffs, identity repair, historical migrations and public TLS remain excluded; no new theorem or qualification is claimed.
The integration platform repair gates only extend_fragment_admission to Linux, matching its FEL-only consumers.
The selected admit_fragment body and try-only admission order are unchanged; row 41 is a whole-file correspondence refresh, not proof of the FEL extension.

Codex scoped source correspondence review on 2026-10-28 compares PR #1301 runtime source 7d2d4a9c777d42f6f3cb28db8e2a7d5be6f46a37 with main 77e9858277813456bb94e855ec62ed3e9fd65af8.
New title-only trait/delegation methods, local index-wait bookkeeping, stale-FEL selection and analysis publication do not change selected library_scan/metadata_refresh claim, binding, renewal, cancellation, settlement, insert_item_fenced or token/publication lock ordering.
The analysis publisher validates source/scanner/generation and invokes the existing title trigger with job_id NULL, matching no queue/waiter settlement rows; its title binding and probe JSON remain outside the selected models.
Formal-publication parent registration and selected examples are unchanged.
Only reviewed whole-file pins are refreshed; existing anchors, model/configuration/toolchain bytes, bounds, properties, scope and historical receipt identities are preserved.
This source review supplies no new execution, formal guarantee or qualification claim; fresh affected smoke receipts are separate.

Scoped author/source correspondence audit on 2026-10-28 compares immutable 24d1bad72bed328b6de9a568a3537f375f9c206f with runtime/test source d03c8abdf17dea7147e112a32fec274834151fca.

Codex agent /root/diagnose_core_failures authored the core fixture and membership SQL changes and performed this source audit; this is not an independent review of its own implementation.

Independent Codex agent coverage_review reviewed the implementation diff and this metadata disposition on 2026-10-28, finding no blockers.
That review ran no builds, tests or TLC checks and supplies no new qualification claim.
Whole-file hashes at the immutable base exactly match the previous pins; changed mapped-file hashes below identify the current source, and every retained exact anchor remains unique.
Membership repairs Hiqlite first-appearance parameter binding in maintenance lease consumption, heartbeat acknowledgment and status capability/active-session projection.
Exact node/claim/lease, maintenance and current-session predicates are preserved; values now bind to their intended predicates.
The mapped ClusterJobAuthority implementation and may_run_cluster_jobs body are byte-identical and still fail closed for local maintenance or unreadable/non-voter authority.
Membership lifecycle, status projection and maintenance drain are outside this selected library-worker progress model.
State adds only a cfg(test) backfill module declaration; mapped scheduler/worker bodies and token/publication wait and lock ordering are unchanged.
Four whole-file row pins are refreshed.
See WAIT-MAP.md for the scoped disposition.
No model, configuration, bounds, properties, fairness premises, toolchain, exact anchor, historical source-anchor snapshot, validator or scope changes are made.
This source-mapping consistency refresh supplies no new runtime evidence, TLC execution, refinement theorem, liveness guarantee, physical acceptance or qualification; earlier receipts retain only their recorded source identities.
Fresh affected smoke/full execution, when performed, is separate evidence.

Integration author audit 2026-10-29 against main66a33d723: retain its schema120/resource-admission mapping and exact anchors; combine the strict historical caption/managed rewind and test registrations, updating the Store parent/state whole-file pins.

Independent Codex coverage_review verified the combined pins, anchors, model inputs and ownership census with no findings; that review ran no builds, tests or TLC.
No new TLC or runtime qualification is claimed.

Scoped source correspondence review on 2026-10-29 compares main 66a33d723096ee931ce2e05e860f51f8f3671513 with incoming main 10f45ae5f2619ab3e807b5576bf6ffb39ade6e86 and the repair worktree. main.rs adds a read-only Sharing HostCapabilities command and separate sharing_host/sharing_network loops using the existing background shutdown token.
The mapped background_work_loop call, selected library scheduler/worker bodies and token/publication wait and lock order are unchanged.
Sharing host reconciliation and invitation-network lifecycle, including their child work and shutdown, remain outside this selected-worker model; this refresh does not prove their resource contention or liveness. subtitle_translation_schema.rs changes only a cfg(test) upgraded-version expectation from 119 to 120; its production recognizer and upgrade guards are unchanged.
Two whole-file row pins follow the inspected bytes, with retained exact anchors still unique.

Codex agent coverage_review inspected the source and authored this mapping refresh; parent and independent Codex diagnose_core_failures metadata review found no issues.
Model/configuration/toolchain bytes, bounds, fairness premises, properties, scope, validators and historical receipt/source-anchor identities are unchanged.
This review ran no builds, tests or TLC and supplies no new runtime, refinement, liveness or qualification evidence.

Scoped artifact-caption source review on 2026-10-28: managed v3/SQLite v121 removes the media-reader row only for the new closed subtitle_text_translate_artifact kind; legacy extraction-capable subtitle_text_translate stays conservative.
The worker reads pinned verified materialized input without extraction fallback, and explicit Retry reacquires before enqueue.
Exact v2 predecessor guards preserve active owners and reservations and refuse stale installers.
Selected library_scan/metadata_refresh resource/provider rows, binding, renewal, publication, settlement and physical admission remain unchanged.
Existing anchors and all model/configuration/property/bound/toolchain inputs remain unchanged.
New v3 view/guard anchors record runtime correspondence only; online upgrades and caption progress remain outside the selected models.
No new execution or qualification is claimed.

Integration source correspondence on 2026-10-29 retains both parent audits and exact v121/v3 anchors.
Current whole-file hashes identify the merged source; fixture/schema evolution and caption/runtime changes remain outside the selected finite library-worker models.
No model, configuration, property, fairness premise, scope, historical receipt or validator is changed, and this metadata reconciliation supplies no new execution or qualification.

Fixture-only integration audit on 2026-10-29 updates current upgrade assertions from SQLite120 to121 and counts both accepted text-translation job kinds before historical caption rewinds.
Exact managed v1/v2/v3 witnesses preserve strict schema/marker pairing, owned work and receipts; the selected formal_publication registration, production recognizer and finite library-worker protocol remain unchanged.
Whole-file pins track these test/fixture changes only; no new formal execution, theorem, liveness or qualification is claimed.

Additional incoming-parent source audit (historical source identities retained): Scoped review on 2026-10-29 against d5cd47353689c94cd896633f25d5d5dfc900f5f3: subtitle_translation_schema.rs changes only its historical-v115 migration test, expecting the current composed schema and verifying managed v2.
The exact original/retarget/continuity recognizer and all production migration SQL are unchanged.
SQLite historical fixtures now validate the exact empty v120 tail before their existing guarded rewind; unknown layouts, markers and retained work refuse before mutation.
The reviewed consistent-read census adds no runtime read and retains its unannotated ceiling.
Refresh the one caption-recognizer whole-file pin; selected library authority/progress behavior, models, configurations, historical anchors and qualification identities remain unchanged.
This source review supplies no execution evidence.

Scoped review on 2026-10-29 of the startup test listener seam: the test-only constructor retains a prebound socket through startup; non-test binding and the selected background_work_loop spawn/argument are unchanged.

Refresh only live Table44 correspondence.
No selected-worker scheduling, shutdown, model, configuration, anchor or historical qualification identity changes; this source review is not execution evidence.

Scoped lock correspondence review on 2026-10-29: the macOS-only Wasmtime runtime moves from49.0.2 to50.0.0 with its required Cranelift/internal dependencies, removing the upstream Mach receiver interrupt bug.
Default native traps and parser epoch/memory/stack/import restrictions remain.
Tokio1.53.1 and Hiqlite0.14.0 are unchanged; selected library-worker code, exact anchors, models/configurations/toolchain and historical qualification identities are unchanged.

Refresh only the Cargo.lock whole-file correspondence.
This is not formal execution or a new progress guarantee.

Scoped test correspondence review on 2026-10-29: the native executable fixture regression keeps four forkers and300 immediate fixture executions, but bounds their work to1200 actual fork/exec attempts with per-round synchronization, checks every outcome and joins all workers on failure.
The test-only pre_exec callback holds inherited descriptors briefly using async-signal-safe poll.
The production executable helper and selected background_work_loop spawn/argument are unchanged.

Refresh only live Table44 whole-file correspondence; historical anchors, models/configurations/toolchain and qualification identities remain unchanged.
This source review supplies no runtime or formal execution evidence.

Integration source review on 2026-10-29 combines explicit inherited native helper environment with main selected-stderr capture.
Existing ordinary callers retain their environment and cancellation/reap owner; new selected-stderr callers use the clean environment and same fully draining reader owner.
Selected library cancellation semantics and exact anchors remain unchanged.

Refresh only the live bounded.rs correspondence; no model, configuration, historical anchor, toolchain, execution or qualification identity is changed.

Local integration source correspondence on 2026-10-29 combines repair59c648db with main5ac9d8f25.
Both parent audits and exact anchors remain; live Cargo.lock/main.rs pins retain incoming macOS runtime and bounded test-only fork-stress changes.
Resolved Store-conformance and caption-schema fixture hashes follow their combined, stronger closed-tail/marker/data checks and the schema121/managed-v3 witness.
Selected formal-publication and library-worker bodies retain their exact anchors.
This metadata update changes no model, configuration, fairness premise, property, validator or historical qualification identity, and supplies no new runtime or TLC evidence.
The frozen59c measurement and the current integration candidate are separate source identities.

Scoped source correspondence review on 2026-11-01 (Claude, claude-opus-5-5) of PR #1339 against main df27550d1: state.rs adds only an AppState sharing_logs ring field and its constructor wiring; main.rs adds a sharing_diagnosis module declaration and a third filtered log BufferLayer in the subscriber.
Mapped scheduler/worker bodies, background_work_loop spawn/arguments, token/publication wait and lock order and every exact anchor are unchanged and unique.
Only the whole-file pins for those two sources are refreshed; model/configuration/toolchain bytes, bounds, properties, scope and historical receipts are unchanged.
This source review supplies no execution, TLC or qualification evidence.

Scoped author/source correspondence audit on 2026-11-01 for PR #1308 against main eb3229a65bf056e54b9f76ae9b1bcd78acbf72cc: main.rs adds boot-active HTTPS redirect-port validation and wraps only the public HTTP router after the separate HTTPS and Jellyfin listeners take the original router.
The selected background_work_loop spawn/argument and worker shutdown consumers are unchanged.
HTTP redirect startup, request handling and public listener latency remain outside the finite library-worker progress guarantee.

Refresh only live Table44 whole-file correspondence; exact anchors, model/configuration/toolchain bytes, properties, bounds, fairness premises, scope and historical receipts are unchanged.

Codex landing agent /root/triage_ready_prs authored this scoped source audit; it is not a second independent adversarial review or new execution, TLC or qualification evidence.

Scoped author/source correspondence audit on 2026-11-04 for PR1378 compares origin/main edf6d08faf549554b9892dee582406ff79af1c97 with runtime 88fa37663.
All five affected prior source fingerprints match that base.
The exact-owner lookup and public canonical identity helper add no claim, renewal, binding, commit, cancellation or settlement SQL change.
Cleanup now passes its exact Store context; startup and scheduler add verified-host-reboot replay outside the selected worker protocol.
New dependency pins identify custody integration, the reboot replay and its preparation helper (plus startup or the lookup where not already mapped), without granting them modeled actions or physical-stop authority.
Physical termination, durable filesystem publication, Store-context isolation, aborted-activation reconciliation and same-boot recovery liveness remain runtime obligations outside these models.
Existing anchors, model/configuration/toolchain bytes, properties, bounds, fairness and historical receipts are unchanged.
This author participated in implementation; the audit is not an independent review, execution receipt, qualification or refinement theorem.
See the dated formal contract/wait-map audit and PR review.

Claude (claude-opus-5-5) reviewed main ce11e8fd2's authority-source drift on 2026-11-08; author review pending independent check. background_jobs.rs changes only a cfg(test) fixture (the lost-claim acknowledgement test settles joined source custody first); main.rs spawns a read-only, cancellable worker-capacity cache loop beside the existing background loops; produce.rs adds a tracing target to one warning.
No selected claim, binding, renewal, settlement, publication, wait or lock path changes; whole-file pins only are refreshed.

Claude (claude-opus-5-5, pipeline-v2 builder) authored scoped source correspondence on 2026-11-08 for PR #1404 (effort/pipeline-v2 T1) against main 1d11f0cdf. background_jobs.rs adds six trait methods that delegate to the new scan_request_v2 module; background_jobs_library.rs routes enqueue through enqueue_with, which validates an optional contract-v2 seed, refuses it for anything but Targeted input and adds it to the enqueue command body; ENQUEUE_SQL and the library_scan/metadata_refresh claim, binding, renewal, cancellation, settlement and insert_item_fenced paths are unchanged.
The sidecar installs as an independent extension at SQLite v125 and after dispatch turns on Hiqlite (shape and marker verified); its admission trigger writes only when the enqueue command carries a scan_request_v2 object, so full scans and metadata refresh are unaffected, and a (key_id, request_key) collision aborts only that targeted admission.
The census pins its two committed-authority reads; the unannotated ceiling is unchanged. store_contract.rs adds a test module, the six methods to its inventory, a replicated sidecar check and the sidecar import-plan name; the shared fixtures validate and remove the exact empty v125 sidecar before main's v122-v124 source rewind.
Whole-file pins only are refreshed; anchors, models, configurations and qualification identities are unchanged.
This is author correspondence, not independent review or execution evidence.

Claude (claude-opus-5-5, pipeline-v2 builder) reviewed PR #1405 (effort/pipeline-v2 T2) on 2026-11-08 against T1 dd22ccd21 and main 1d11f0cdf; author review pending independent check.
The targeted job keeps kind library_scan with generation library-targeted-v1 and priority 3 through the unchanged ENQUEUE_SQL/CLAIM_SQL, claim, binding, renewal and settlement paths.
Its probe-only admission is still one owned admission held through JoinWork; it only removes heavy-lane pressure schedules.
A refused targeted claim triggers read-only source-reader observation and an advisory sidecar waiting_on write, outside every modeled transition and holding no lock.
A targeted fence refusal yields with a positive not-before (250 ms), which maps to the same abstract YieldMs as the 5 s driver delay.
The targeted scan publishes through the same bound PublicationStore and insert_item_fenced.
Models, configurations and properties are unchanged; whole-file pins only are refreshed.
See CONTRACT.md and WAIT-MAP.md (T2 section).
This is source correspondence, not execution evidence.

Claude (claude-opus-5-5) reviewed PR #1406 (effort/pipeline-v2 T3) on 2026-11-08 against T2; author review pending independent check.
Contract v2 admission goes through the T1-reviewed enqueue_library_work_v2; request_key replay reads and queue_position writes are advisory; wait_ms is caller-side waiting on a local Notify with a bounded durable re-read.
An unreadable target completes its request as failed through the unchanged fenced complete_library_work path.
No modeled transition changes; whole-file pins only are refreshed.

Claude (claude-opus-5-5) reviewed PR #1407 (effort/pipeline-v2 T4) on 2026-11-08 against T3; author review pending independent check.
The creating-key status read joins the request record with its sidecar and projects running/queued and path_unreadable from existing durable fields; reads only, outside every modeled transition.
Whole-file pins only are refreshed.

Revised on 2026-11-08 for decision (a) on #1405 (#15516) after the independent check #15422.
Managed resource view v5 (SQLite v126, guarded Hiqlite upgrade from v4) drops the source_io requirement of library_scan jobs of generation library-targeted-v1; provider keys and every other kind are unchanged and existing reservations stay owned.
ApplyClaim's two-holder refusal over-approximates CLAIM_SQL's one-non-live-holder source-reader rule; the targeted job is outside that rule and the per-library scan:library fence (AcquireDomain/RefusalRelease/RefusalSettle) is its only serialiser against its own library's scan.
Changed anchors: claim_library no longer reads source-reader holders or writes waiting_on on a refused claim (a refused targeted claim leaves the job queued and writes nothing); process_library_requests clears waiting_on at pass start; the env fence refusal (Request::AcquireDomain path) writes full_scan:<library> and yields with not-before min(driver, now+250 ms).
Operation progress Admission (try-only) describes library-work-v1 only and StoreApply has no claim-refused outcome, so targeted-request progress is not proved.
Models, configurations and properties are unchanged.
Source correspondence, not execution evidence.

Rebound on 2026-11-08 after a doc-comment-only change to crates/plurxd/src/state.rs (the request record's waiting_on vocabulary no longer lists heavy_lane, decision (a) on #1405); no behaviour change.

Rebound on 2026-11-08 for the cancelled-request fix on #1407: library_work.rs request_record maps a cancelled waiter (and any non-pending, non-succeeded state) to status failed, with code cancelled for a cancellation, so the request record has only the four contract statuses; state.rs changes only a doc comment.
Read-side record mapping only: no queue, claim, domain, binding or publication change.

Revised on 2026-11-08 for Fable's #1405 re-review: claim_library and library_candidate_readiness call refresh_targeted_wait for a targeted candidate left queued by playback protection or a CLAIM_SQL refusal (provider two-holder cap), rewriting waiting_on to full_scan:<library> when its own fence lease is visibly live (lease_expiry_hint) and empty otherwise; env.rs AcquireDomain writes full_scan only when the fence lease is held, not on a coordination error.
Advisory sidecar writes and a local lease hint only; no claim, domain, binding or publication change.
The contract text now names the reachable refusals (playback protection, may_run_cluster_jobs, the provider cap, a lost race).
Reconciled 2026-11-09 by Codex for final pipeline-v2 security corrections: scan sidecars use the credential hash rather than reusable numeric API-key IDs; expected-file probes enforce lexical scope and no-follow checks before filesystem resolution; the Source fixture installs its existing arbitration prerequisite.
Selected queue claim, settlement, domain-fence and worker-driver transitions and all model/configuration bytes remain unchanged.
This source correspondence refresh is not test execution evidence.

Codex independently reviewed 6c5412d44 against 2ad533907 on 2026-11-09.
Whole-file drift adds Analysis digest-ID admission and tests only; mapped StorageDomainMapping and resolve_background_custody bodies remain byte-identical and unique.
Exact request/node/fence key and SQL authority/resource predicates remain unchanged; selected library/job semantics, model/configuration/fairness and prior receipts are unchanged.
This refresh records source correspondence only, not model execution, runtime repair or new liveness qualification.

Final shared-policy delta independently reviewed on 2026-11-09: normal analysis creation/reconciliation retain 64 bytes, legacy repair retains 128 bytes, and custody accepts the full persisted opaque-ID range.
Exact node/fence and SQL authority predicates remain unchanged.
StorageDomainMapping and resolve_background_custody remain unique and byte-identical; only the reviewed whole-file pin changes.
This correspondence refresh is not model execution or fleet acceptance.

Merge of main into E1c (2026-11-12): crates/plurxd/src/state.rs differs from main only by E1c's reviewed 2-line hunk (the route-view handle), which is identical to its diff against the E1c base; main's own state.rs change was reviewed on main.
No anchored region changes meaning; whole-file pins rebound.
D3a follow-up (2026-11-12): since the reviewed blob (f83e18808), crates/plurx-core/src/store/hiqlite.rs changes only in validation_duplicate_instance_id_transaction, which now passes its Store-method label to TimedClient::txn.
None of the anchored regions (the timeout constants, the txn definition, the timeout drop, the retention schema citation) changes; whole-file pins rebound.

Merge of main (cfe2c0107) into the E1c+D3a+D3t branch (2026-11-13): for hiqlite.rs, sqlite/mod.rs and state.rs the merged file differs from main by exactly the branch's own hunks (identical +/- lines to its diff against the merge base), which were reviewed at their rebinds; main's own changes to these files were reviewed on main.
Whole-file pins rebound.
Main merge follow-up (2026-11-13): hiqlite.rs changes only by adding the D3a label custody_retention_schema_version to main's two new custody-retention shape and marker reads; no anchored region changes.
Whole-file pins rebound.
Second main merge (2026-11-13, main e81ef87c4): state.rs differs from main by exactly this branch's reviewed hunks; main's #1546 change to state.rs was reviewed on main.
Whole-file pins rebound.

Codex integration of main c37058e23 on 2026-11-13: compared each drifted source file diff against main with D3b HEAD against merge base; added/removed lines are identical.
Main additions and reviewed D3 hunks are both preserved; mapped semantics, model and configuration bytes are unchanged.
Whole-file source pins only are rebound; this is source correspondence, not execution evidence.
PR #1552 source-correspondence refresh (2026-11-13): main.rs only places the image-only DvHelperIdentity enum variant and both dispatch arms behind the same Linux boundary as vodencode::dv_runtime, regrouping its unchanged no-op pre-dispatch arm.
Linux command behavior is unchanged.
The source-custody recovery startup and background worker-spawn anchors remain unique and byte-identical; no modeled authority, transition, fairness premise, model or configuration changes.
This whole-file hash rebind records scoped source review, not model execution or new qualification.

Codex integration of main c32d8197d on 2026-11-13 preserves both review appendices and the platform source pins by structural three-way merge.
D3 source hunks are unchanged; no model or configuration semantics change.
This records source correspondence, not test execution.

Pin migration on 2026-11-15 (Paul's ruling; Claude, claude-fable-5-2): every source row now pins the item its anchor selects (pin_scheme item-v1: scope, item, item_sha256) instead of its whole file.

Migrated at main 40cc6460d, where every whole-file pin matched, so each item pin records source already reviewed under the previous pins.
Rows pin a named item; a match-arm anchor pins its function without the other arms' bodies.
After the single adversarial review of PR #1676, same-file functions and constants that carry part of a row's claim have their own rows (same-file dependency of ...), and the package contract lists what is covered and what is accepted loss.
No original anchor, model or configuration changes; this changes the drift check and is not review or execution evidence.

Integration source review on 2026-11-18 of PR1676 head804633cb4 with main965900224: retain current main source byte-for-byte and the item-v1 schema.
Main extracted claim logic into claim_attempt and local_claim_verdict, and split CLAIM_SQL predicates into macros; preserve coverage with explicit item rows for those helpers, the verdict/statement constants and extracted predicate macros instead of silently shrinking the prior claim-statement pin to claim_state.
The daemon now reports Skipped/Settled/Proposed attempts; claim acknowledgement/deadline resolution and the selected library candidate listing (admissible_only=false) retain their authority and wait boundaries.
Trait/adapter changes and Hiqlite local-replica reads are incoming main, not implementation changes by this integration.
Rebind only the nine changed item pins across the packages after source comparison; keep all current source anchors and dependency rows.
These models do not establish replica application liveness, title/artifact admission, live rollout or new runtime qualification.
Model/configuration/toolchain bytes and historical receipts retain their identities; fresh affected formal smokes and Main promotion remain required.

Preserved shared-DV/HDR parent review history: Astra (gpt-6-astra) reviewed PR1255 source drift at e5b4caf45: fragment admission remains try-only, library work remains independently polled, and modeled scheduler/worker shutdown behavior is unchanged.
The new cache-maintenance loop owns a separate shutdown token.
All four affected anchors remain unique; model and configuration semantics are unchanged.
This scoped source review is not execution evidence.

Construction correspondence reconciliation on 2026-10-26 against origin/main 087e836d369eb2b8f94ec1d0454ea6c157612df9: selected library candidate/claim, queue heartbeat, bind/complete, heartbeat join and local retirement paths are unchanged.
BackgroundJobStore adds separately kind-scoped text-caption methods; Hiqlite adds independent schema installation without changing the mapped transaction timeout. main.rs only declares the text-translation module at this boundary. admit_fragment remains try-only and retains its existing source-work helper.
Two-thread speech work shares the background-heavy gate, while one-thread read attestation uses ordinary speculative CPU admission; their competition is outside this selected-worker model and supplies no new fairness guarantee.
The obsolete unused queued-fragment wrapper is removed; speech qualification uses its own cancellable FIFO path.
This authored construction mapping refresh is not the pending final adversarial review, test execution or TLC qualification; model/configuration bytes, fairness premises and prior receipts retain their identities.

Final construction rustfmt refresh on 2026-10-26 changes only line wrapping in read_shared_captions trait/adapter arguments and module declaration ordering; mapped selected-worker behavior, anchors, model/configuration bytes and pending evidence boundaries are unchanged.

Independent final adversarial correspondence review on 2026-10-26 of the frozen completion/retarget delta atop be9ee45ae: shared queue changes add producer-node/preparation-incarnation predicates only for subtitle_translation_prepare/range and a legacy-defaulted subtitle range payload field.
Selected library_scan/metadata_refresh enqueue/claim, binding, renewal, cancellation, publication and cleanup behavior is unchanged.
The exact legacy-caption trigger migration and its shared-queue effects were inspected: only caption jobs for the same operation are cancelled; library kinds are excluded.
SQLite v117 and Hiqlite recognize the complete old shape before the transactional trigger replacement and reject unknown shapes.
Added store-contract module wiring is test-only.
New mapping dependencies pin the migration recognizer and replacement trigger so their isolation cannot drift silently.
This supersedes the earlier construction-only correspondence status for these changes; source hashes and unchanged anchors do not establish Rust test execution, TLC qualification, remote-worker liveness or new modeled caption guarantees.
Model/configuration/fairness bytes and historical receipts remain unchanged.

Independent bounded moving-playback correspondence review on 2026-10-26 atop 352137f764d8cf87d530352222d5948a77275d4f: Hiqlite only chains exact recognized caption extensions and SQLite adds caption migration118; selected library transaction/publication/timeout paths are unchanged.
The exact original0/retarget1/continuity2 recognizer and new continuity SQL were inspected.
Capture/retirement triggers select only subtitle_translation_range; demand revocation deletes only matching caption grant rows; the replacement mutation trigger retains the previously reviewed caption-only job effects.
New dependency anchors pin those isolation boundaries.
Selected library enqueue/claim/renewal/binding/settlement semantics, model/configuration bytes, fairness premises and historical receipts remain unchanged.
This is source correspondence, not runtime execution, TLC qualification, caption liveness proof or a refinement theorem.
Incoming main correspondence record: Codex reviewed HTTPS completion source f18c39e66954b71fcedcf8f463914f112498a518 against main 9bcfa9ca1f792d214122762981c84c85ba5b3e64 on 2026-10-25; the parent coordinator approved this scoped disposition.
Fragment enqueue receipt guards move before Existing only when fragment/analysis fields are present; ordinary selected library inputs omit those fields.
Claim replay, binding, renewal, cancellation, settlement and fenced publication remain unchanged.
Managed-schema bootstrap preserves the validated resource view and the QueueSql implementation is unchanged.
AppState adds a public HTTPS control field; main adds separate TLS listener ownership without changing the selected worker spawn or wait/lock order.
Tokio 1.53.1 and Hiqlite 0.14.0 remain pinned.
This refresh covers whole-file source correspondence only: general fragment admission, bootstrap/startup and public TLS lifecycle remain outside the selected library-worker models.
Model/configuration/toolchain bytes, exact anchors and rejection rules are unchanged; no new formal guarantee or execution evidence is claimed by this review.
See the scoped contract/wait-map notes.

Codex and the parent coordinator reviewed completion source 5eacfd4c6b83a6f036627a0bfb80c60d0d59cba9 on 2026-10-25.
Only identity-repair result classification changes in the shared publication file: the optional guarded annotation set-copy accepts zero-to-many rows, while complete-vector and all other exact-one checks remain.
Identity repair is outside the selected library-worker progress model and is not proved here. atomic_publication renewal, authority binding, wait/lock order, selected publication SQL/anchors and worker cancellation/settlement are unchanged.
Two whole-file pins are refreshed for source correspondence only.
Model/configuration/source-anchor/validator/scope bytes are unchanged; this adds no liveness, runtime, theorem, physical or qualification guarantee.

Integration of HTTPS 67b09d29c with main 167af4616 preserves the selected library-worker protocol.
Upstream adds three FEL trait/delegation methods outside the selected library scope and an off-boot VAAPI probe plus independent handoff-pruning loop; HTTPS retains fragment-only receipt fencing, publication result classification and TLS ownership.
The Store parent composes strict historical fixtures and source-backed inventory; formal_publication remains unchanged.
Only reviewed whole-file correspondence pins change; no model, configuration, exact anchor, validator or governed scope changes.
FEL, handoffs, identity repair, historical migrations and public TLS remain excluded; no new theorem or qualification is claimed.
The integration platform repair gates only extend_fragment_admission to Linux, matching its FEL-only consumers.
The selected admit_fragment body and try-only admission order are unchanged; row 41 is a whole-file correspondence refresh, not proof of the FEL extension.

Codex scoped source correspondence review on 2026-10-28 compares PR #1301 runtime source 7d2d4a9c777d42f6f3cb28db8e2a7d5be6f46a37 with main 77e9858277813456bb94e855ec62ed3e9fd65af8.
New title-only trait/delegation methods, local index-wait bookkeeping, stale-FEL selection and analysis publication do not change selected library_scan/metadata_refresh claim, binding, renewal, cancellation, settlement, insert_item_fenced or token/publication lock ordering.
The analysis publisher validates source/scanner/generation and invokes the existing title trigger with job_id NULL, matching no queue/waiter settlement rows; its title binding and probe JSON remain outside the selected models.
Formal-publication parent registration and selected examples are unchanged.
Only reviewed whole-file pins are refreshed; existing anchors, model/configuration/toolchain bytes, bounds, properties, scope and historical receipt identities are preserved.
This source review supplies no new execution, formal guarantee or qualification claim; fresh affected smoke receipts are separate.

Scoped author/source correspondence audit on 2026-10-28 compares immutable 24d1bad72bed328b6de9a568a3537f375f9c206f with runtime/test source d03c8abdf17dea7147e112a32fec274834151fca.

Codex agent /root/diagnose_core_failures authored the core fixture and membership SQL changes and performed this source audit; this is not an independent review of its own implementation.

Independent Codex agent coverage_review reviewed the implementation diff and this metadata disposition on 2026-10-28, finding no blockers.
That review ran no builds, tests or TLC checks and supplies no new qualification claim.
Whole-file hashes at the immutable base exactly match the previous pins; changed mapped-file hashes below identify the current source, and every retained exact anchor remains unique.
Membership repairs Hiqlite first-appearance parameter binding in maintenance lease consumption, heartbeat acknowledgment and status capability/active-session projection.
Exact node/claim/lease, maintenance and current-session predicates are preserved; values now bind to their intended predicates.
The mapped ClusterJobAuthority implementation and may_run_cluster_jobs body are byte-identical and still fail closed for local maintenance or unreadable/non-voter authority.
Membership lifecycle, status projection and maintenance drain are outside this selected library-worker progress model.
State adds only a cfg(test) backfill module declaration; mapped scheduler/worker bodies and token/publication wait and lock ordering are unchanged.
Four whole-file row pins are refreshed.
See WAIT-MAP.md for the scoped disposition.
No model, configuration, bounds, properties, fairness premises, toolchain, exact anchor, historical source-anchor snapshot, validator or scope changes are made.
This source-mapping consistency refresh supplies no new runtime evidence, TLC execution, refinement theorem, liveness guarantee, physical acceptance or qualification; earlier receipts retain only their recorded source identities.
Fresh affected smoke/full execution, when performed, is separate evidence.

Integration author audit 2026-10-29 against main66a33d723: retain its schema120/resource-admission mapping and exact anchors; combine the strict historical caption/managed rewind and test registrations, updating the Store parent/state whole-file pins.

Independent Codex coverage_review verified the combined pins, anchors, model inputs and ownership census with no findings; that review ran no builds, tests or TLC.
No new TLC or runtime qualification is claimed.

Scoped source correspondence review on 2026-10-29 compares main 66a33d723096ee931ce2e05e860f51f8f3671513 with incoming main 10f45ae5f2619ab3e807b5576bf6ffb39ade6e86 and the repair worktree. main.rs adds a read-only Sharing HostCapabilities command and separate sharing_host/sharing_network loops using the existing background shutdown token.
The mapped background_work_loop call, selected library scheduler/worker bodies and token/publication wait and lock order are unchanged.
Sharing host reconciliation and invitation-network lifecycle, including their child work and shutdown, remain outside this selected-worker model; this refresh does not prove their resource contention or liveness. subtitle_translation_schema.rs changes only a cfg(test) upgraded-version expectation from 119 to 120; its production recognizer and upgrade guards are unchanged.
Two whole-file row pins follow the inspected bytes, with retained exact anchors still unique.

Codex agent coverage_review inspected the source and authored this mapping refresh; parent and independent Codex diagnose_core_failures metadata review found no issues.
Model/configuration/toolchain bytes, bounds, fairness premises, properties, scope, validators and historical receipt/source-anchor identities are unchanged.
This review ran no builds, tests or TLC and supplies no new runtime, refinement, liveness or qualification evidence.

Scoped artifact-caption source review on 2026-10-28: managed v3/SQLite v121 removes the media-reader row only for the new closed subtitle_text_translate_artifact kind; legacy extraction-capable subtitle_text_translate stays conservative.
The worker reads pinned verified materialized input without extraction fallback, and explicit Retry reacquires before enqueue.
Exact v2 predecessor guards preserve active owners and reservations and refuse stale installers.
Selected library_scan/metadata_refresh resource/provider rows, binding, renewal, publication, settlement and physical admission remain unchanged.
Existing anchors and all model/configuration/property/bound/toolchain inputs remain unchanged.
New v3 view/guard anchors record runtime correspondence only; online upgrades and caption progress remain outside the selected models.
No new execution or qualification is claimed.

Integration source correspondence on 2026-10-29 retains both parent audits and exact v121/v3 anchors.
Current whole-file hashes identify the merged source; fixture/schema evolution and caption/runtime changes remain outside the selected finite library-worker models.
No model, configuration, property, fairness premise, scope, historical receipt or validator is changed, and this metadata reconciliation supplies no new execution or qualification.

Fixture-only integration audit on 2026-10-29 updates current upgrade assertions from SQLite120 to121 and counts both accepted text-translation job kinds before historical caption rewinds.
Exact managed v1/v2/v3 witnesses preserve strict schema/marker pairing, owned work and receipts; the selected formal_publication registration, production recognizer and finite library-worker protocol remain unchanged.
Whole-file pins track these test/fixture changes only; no new formal execution, theorem, liveness or qualification is claimed.

Additional incoming-parent source audit (historical source identities retained): Scoped review on 2026-10-29 against d5cd47353689c94cd896633f25d5d5dfc900f5f3: subtitle_translation_schema.rs changes only its historical-v115 migration test, expecting the current composed schema and verifying managed v2.
The exact original/retarget/continuity recognizer and all production migration SQL are unchanged.
SQLite historical fixtures now validate the exact empty v120 tail before their existing guarded rewind; unknown layouts, markers and retained work refuse before mutation.
The reviewed consistent-read census adds no runtime read and retains its unannotated ceiling.
Refresh the one caption-recognizer whole-file pin; selected library authority/progress behavior, models, configurations, historical anchors and qualification identities remain unchanged.
This source review supplies no execution evidence.

Scoped review on 2026-10-29 of the startup test listener seam: the test-only constructor retains a prebound socket through startup; non-test binding and the selected background_work_loop spawn/argument are unchanged.

Refresh only live Table44 correspondence.
No selected-worker scheduling, shutdown, model, configuration, anchor or historical qualification identity changes; this source review is not execution evidence.

Scoped lock correspondence review on 2026-10-29: the macOS-only Wasmtime runtime moves from49.0.2 to50.0.0 with its required Cranelift/internal dependencies, removing the upstream Mach receiver interrupt bug.
Default native traps and parser epoch/memory/stack/import restrictions remain.
Tokio1.53.1 and Hiqlite0.14.0 are unchanged; selected library-worker code, exact anchors, models/configurations/toolchain and historical qualification identities are unchanged.

Refresh only the Cargo.lock whole-file correspondence.
This is not formal execution or a new progress guarantee.

Scoped test correspondence review on 2026-10-29: the native executable fixture regression keeps four forkers and300 immediate fixture executions, but bounds their work to1200 actual fork/exec attempts with per-round synchronization, checks every outcome and joins all workers on failure.
The test-only pre_exec callback holds inherited descriptors briefly using async-signal-safe poll.
The production executable helper and selected background_work_loop spawn/argument are unchanged.

Refresh only live Table44 whole-file correspondence; historical anchors, models/configurations/toolchain and qualification identities remain unchanged.
This source review supplies no runtime or formal execution evidence.

Integration source review on 2026-10-29 combines explicit inherited native helper environment with main selected-stderr capture.
Existing ordinary callers retain their environment and cancellation/reap owner; new selected-stderr callers use the clean environment and same fully draining reader owner.
Selected library cancellation semantics and exact anchors remain unchanged.

Refresh only the live bounded.rs correspondence; no model, configuration, historical anchor, toolchain, execution or qualification identity is changed.

Local integration source correspondence on 2026-10-29 combines repair59c648db with main5ac9d8f25.
Both parent audits and exact anchors remain; live Cargo.lock/main.rs pins retain incoming macOS runtime and bounded test-only fork-stress changes.
Resolved Store-conformance and caption-schema fixture hashes follow their combined, stronger closed-tail/marker/data checks and the schema121/managed-v3 witness.
Selected formal-publication and library-worker bodies retain their exact anchors.
This metadata update changes no model, configuration, fairness premise, property, validator or historical qualification identity, and supplies no new runtime or TLC evidence.
The frozen59c measurement and the current integration candidate are separate source identities.

Scoped source correspondence review on 2026-11-01 (Claude, claude-opus-5-5) of PR #1339 against main df27550d1: state.rs adds only an AppState sharing_logs ring field and its constructor wiring; main.rs adds a sharing_diagnosis module declaration and a third filtered log BufferLayer in the subscriber.
Mapped scheduler/worker bodies, background_work_loop spawn/arguments, token/publication wait and lock order and every exact anchor are unchanged and unique.
Only the whole-file pins for those two sources are refreshed; model/configuration/toolchain bytes, bounds, properties, scope and historical receipts are unchanged.
This source review supplies no execution, TLC or qualification evidence.

Scoped author/source correspondence audit on 2026-11-01 for PR #1308 against main eb3229a65bf056e54b9f76ae9b1bcd78acbf72cc: main.rs adds boot-active HTTPS redirect-port validation and wraps only the public HTTP router after the separate HTTPS and Jellyfin listeners take the original router.
The selected background_work_loop spawn/argument and worker shutdown consumers are unchanged.
HTTP redirect startup, request handling and public listener latency remain outside the finite library-worker progress guarantee.

Refresh only live Table44 whole-file correspondence; exact anchors, model/configuration/toolchain bytes, properties, bounds, fairness premises, scope and historical receipts are unchanged.

Codex landing agent /root/triage_ready_prs authored this scoped source audit; it is not a second independent adversarial review or new execution, TLC or qualification evidence.

Scoped author/source correspondence audit on 2026-11-04 for PR1378 compares origin/main edf6d08faf549554b9892dee582406ff79af1c97 with runtime 88fa37663.
All five affected prior source fingerprints match that base.
The exact-owner lookup and public canonical identity helper add no claim, renewal, binding, commit, cancellation or settlement SQL change.
Cleanup now passes its exact Store context; startup and scheduler add verified-host-reboot replay outside the selected worker protocol.
New dependency pins identify custody integration, the reboot replay and its preparation helper (plus startup or the lookup where not already mapped), without granting them modeled actions or physical-stop authority.
Physical termination, durable filesystem publication, Store-context isolation, aborted-activation reconciliation and same-boot recovery liveness remain runtime obligations outside these models.
Existing anchors, model/configuration/toolchain bytes, properties, bounds, fairness and historical receipts are unchanged.
This author participated in implementation; the audit is not an independent review, execution receipt, qualification or refinement theorem.
See the dated formal contract/wait-map audit and PR review.

Claude (claude-opus-5-5) reviewed main ce11e8fd2's authority-source drift on 2026-11-08; author review pending independent check. background_jobs.rs changes only a cfg(test) fixture (the lost-claim acknowledgement test settles joined source custody first); main.rs spawns a read-only, cancellable worker-capacity cache loop beside the existing background loops; produce.rs adds a tracing target to one warning.
No selected claim, binding, renewal, settlement, publication, wait or lock path changes; whole-file pins only are refreshed.

Claude (claude-opus-5-5, pipeline-v2 builder) authored scoped source correspondence on 2026-11-08 for PR #1404 (effort/pipeline-v2 T1) against main 1d11f0cdf. background_jobs.rs adds six trait methods that delegate to the new scan_request_v2 module; background_jobs_library.rs routes enqueue through enqueue_with, which validates an optional contract-v2 seed, refuses it for anything but Targeted input and adds it to the enqueue command body; ENQUEUE_SQL and the library_scan/metadata_refresh claim, binding, renewal, cancellation, settlement and insert_item_fenced paths are unchanged.
The sidecar installs as an independent extension at SQLite v125 and after dispatch turns on Hiqlite (shape and marker verified); its admission trigger writes only when the enqueue command carries a scan_request_v2 object, so full scans and metadata refresh are unaffected, and a (key_id, request_key) collision aborts only that targeted admission.
The census pins its two committed-authority reads; the unannotated ceiling is unchanged. store_contract.rs adds a test module, the six methods to its inventory, a replicated sidecar check and the sidecar import-plan name; the shared fixtures validate and remove the exact empty v125 sidecar before main's v122-v124 source rewind.
Whole-file pins only are refreshed; anchors, models, configurations and qualification identities are unchanged.
This is author correspondence, not independent review or execution evidence.

Claude (claude-opus-5-5, pipeline-v2 builder) reviewed PR #1405 (effort/pipeline-v2 T2) on 2026-11-08 against T1 dd22ccd21 and main 1d11f0cdf; author review pending independent check.
The targeted job keeps kind library_scan with generation library-targeted-v1 and priority 3 through the unchanged ENQUEUE_SQL/CLAIM_SQL, claim, binding, renewal and settlement paths.
Its probe-only admission is still one owned admission held through JoinWork; it only removes heavy-lane pressure schedules.
A refused targeted claim triggers read-only source-reader observation and an advisory sidecar waiting_on write, outside every modeled transition and holding no lock.
A targeted fence refusal yields with a positive not-before (250 ms), which maps to the same abstract YieldMs as the 5 s driver delay.
The targeted scan publishes through the same bound PublicationStore and insert_item_fenced.
Models, configurations and properties are unchanged; whole-file pins only are refreshed.
See CONTRACT.md and WAIT-MAP.md (T2 section).
This is source correspondence, not execution evidence.

Claude (claude-opus-5-5) reviewed PR #1406 (effort/pipeline-v2 T3) on 2026-11-08 against T2; author review pending independent check.
Contract v2 admission goes through the T1-reviewed enqueue_library_work_v2; request_key replay reads and queue_position writes are advisory; wait_ms is caller-side waiting on a local Notify with a bounded durable re-read.
An unreadable target completes its request as failed through the unchanged fenced complete_library_work path.
No modeled transition changes; whole-file pins only are refreshed.

Claude (claude-opus-5-5) reviewed PR #1407 (effort/pipeline-v2 T4) on 2026-11-08 against T3; author review pending independent check.
The creating-key status read joins the request record with its sidecar and projects running/queued and path_unreadable from existing durable fields; reads only, outside every modeled transition.
Whole-file pins only are refreshed.

Revised on 2026-11-08 for decision (a) on #1405 (#15516) after the independent check #15422.
Managed resource view v5 (SQLite v126, guarded Hiqlite upgrade from v4) drops the source_io requirement of library_scan jobs of generation library-targeted-v1; provider keys and every other kind are unchanged and existing reservations stay owned.
ApplyClaim's two-holder refusal over-approximates CLAIM_SQL's one-non-live-holder source-reader rule; the targeted job is outside that rule and the per-library scan:library fence (AcquireDomain/RefusalRelease/RefusalSettle) is its only serialiser against its own library's scan.
Changed anchors: claim_library no longer reads source-reader holders or writes waiting_on on a refused claim (a refused targeted claim leaves the job queued and writes nothing); process_library_requests clears waiting_on at pass start; the env fence refusal (Request::AcquireDomain path) writes full_scan:<library> and yields with not-before min(driver, now+250 ms).
Operation progress Admission (try-only) describes library-work-v1 only and StoreApply has no claim-refused outcome, so targeted-request progress is not proved.
Models, configurations and properties are unchanged.
Source correspondence, not execution evidence.

Rebound on 2026-11-08 after a doc-comment-only change to crates/plurxd/src/state.rs (the request record's waiting_on vocabulary no longer lists heavy_lane, decision (a) on #1405); no behaviour change.

Rebound on 2026-11-08 for the cancelled-request fix on #1407: library_work.rs request_record maps a cancelled waiter (and any non-pending, non-succeeded state) to status failed, with code cancelled for a cancellation, so the request record has only the four contract statuses; state.rs changes only a doc comment.
Read-side record mapping only: no queue, claim, domain, binding or publication change.

Revised on 2026-11-08 for Fable's #1405 re-review: claim_library and library_candidate_readiness call refresh_targeted_wait for a targeted candidate left queued by playback protection or a CLAIM_SQL refusal (provider two-holder cap), rewriting waiting_on to full_scan:<library> when its own fence lease is visibly live (lease_expiry_hint) and empty otherwise; env.rs AcquireDomain writes full_scan only when the fence lease is held, not on a coordination error.
Advisory sidecar writes and a local lease hint only; no claim, domain, binding or publication change.
The contract text now names the reachable refusals (playback protection, may_run_cluster_jobs, the provider cap, a lost race).
Reconciled 2026-11-09 by Codex for final pipeline-v2 security corrections: scan sidecars use the credential hash rather than reusable numeric API-key IDs; expected-file probes enforce lexical scope and no-follow checks before filesystem resolution; the Source fixture installs its existing arbitration prerequisite.
Selected queue claim, settlement, domain-fence and worker-driver transitions and all model/configuration bytes remain unchanged.
This source correspondence refresh is not test execution evidence.

Codex independently reviewed 6c5412d44 against 2ad533907 on 2026-11-09.
Whole-file drift adds Analysis digest-ID admission and tests only; mapped StorageDomainMapping and resolve_background_custody bodies remain byte-identical and unique.
Exact request/node/fence key and SQL authority/resource predicates remain unchanged; selected library/job semantics, model/configuration/fairness and prior receipts are unchanged.
This refresh records source correspondence only, not model execution, runtime repair or new liveness qualification.

Final shared-policy delta independently reviewed on 2026-11-09: normal analysis creation/reconciliation retain 64 bytes, legacy repair retains 128 bytes, and custody accepts the full persisted opaque-ID range.
Exact node/fence and SQL authority predicates remain unchanged.
StorageDomainMapping and resolve_background_custody remain unique and byte-identical; only the reviewed whole-file pin changes.
This correspondence refresh is not model execution or fleet acceptance.

Merge of main into E1c (2026-11-12): crates/plurxd/src/state.rs differs from main only by E1c's reviewed 2-line hunk (the route-view handle), which is identical to its diff against the E1c base; main's own state.rs change was reviewed on main.
No anchored region changes meaning; whole-file pins rebound.
D3a follow-up (2026-11-12): since the reviewed blob (f83e18808), crates/plurx-core/src/store/hiqlite.rs changes only in validation_duplicate_instance_id_transaction, which now passes its Store-method label to TimedClient::txn.
None of the anchored regions (the timeout constants, the txn definition, the timeout drop, the retention schema citation) changes; whole-file pins rebound.

Merge of main (cfe2c0107) into the E1c+D3a+D3t branch (2026-11-13): for hiqlite.rs, sqlite/mod.rs and state.rs the merged file differs from main by exactly the branch's own hunks (identical +/- lines to its diff against the merge base), which were reviewed at their rebinds; main's own changes to these files were reviewed on main.
Whole-file pins rebound.
Main merge follow-up (2026-11-13): hiqlite.rs changes only by adding the D3a label custody_retention_schema_version to main's two new custody-retention shape and marker reads; no anchored region changes.
Whole-file pins rebound.
Second main merge (2026-11-13, main e81ef87c4): state.rs differs from main by exactly this branch's reviewed hunks; main's #1546 change to state.rs was reviewed on main.
Whole-file pins rebound.

Codex integration of main c37058e23 on 2026-11-13: compared each drifted source file diff against main with D3b HEAD against merge base; added/removed lines are identical.
Main additions and reviewed D3 hunks are both preserved; mapped semantics, model and configuration bytes are unchanged.
Whole-file source pins only are rebound; this is source correspondence, not execution evidence.
PR #1552 source-correspondence refresh (2026-11-13): main.rs only places the image-only DvHelperIdentity enum variant and both dispatch arms behind the same Linux boundary as vodencode::dv_runtime, regrouping its unchanged no-op pre-dispatch arm.
Linux command behavior is unchanged.
The source-custody recovery startup and background worker-spawn anchors remain unique and byte-identical; no modeled authority, transition, fairness premise, model or configuration changes.
This whole-file hash rebind records scoped source review, not model execution or new qualification.

Codex integration of main c32d8197d on 2026-11-13 preserves both review appendices and the platform source pins by structural three-way merge.
D3 source hunks are unchanged; no model or configuration semantics change.
This records source correspondence, not test execution.
Shared DV/HDR correspondence review (2026-11-16, Codex): compared state.rs, main.rs and manager/construct.rs against effort/shared-dv-hdr 29b35e713.
Their only additions carry and serialize boot-measured Dolby Vision hardware encoder facts and initialize/store that vector.
The mapped admit_fragment try-only body, schedule_loop, background_work_loop and main worker spawn remain unchanged and uniquely anchored.
Selected-worker authority, cancellation, admission and fairness premises are unchanged; model/configuration bytes are unchanged.
Rebound four whole-file pins after this scoped source check; this is not the pending final adversarial review, unit execution or TLC qualification.
Merged-main correspondence refresh (2026-11-16): diffed state.rs, main.rs and transcode/manager/construct.rs against origin/main.
The only additions are the M3 boot-measured Dolby Vision hardware-reshape capability, its SystemInfo serialization and TranscodeManager initialization/builder field.
All durable-jobs authority anchors in state.rs/main.rs and operation-progress schedule_loop/background_work_loop/main worker-spawn/admit_fragment anchors remain unique and unchanged; no queue, claim, lease, cancellation, fairness or recovery ordering changed.
Model/configuration bytes are unchanged.
Whole-file source pins only; no formal execution or qualification is claimed.

Final M3 facade wiring follow-up (2026-11-16): against b74f9c952, state.rs changes only PeerActivityClient construction to pass the cluster directory, both at AppState construction and in the cfg(test) membership replacement hook.
The five durable-jobs authority anchors and two operation-progress worker/schedule anchors remain unique and unchanged.
This wires peer-activity routing/test setup; no durable job claim, lease, cancellation, fairness, or worker ordering semantics change.
Hash-only source correspondence; no formal execution or qualification claimed.
Compiler proof-depth correspondence refresh (2026-11-16): main.rs differs from reviewed f19c92964 only by an explanatory comment and recursion_limit=256.
Its recovery-backend startup and worker-spawn authority anchors remain unique and byte-identical.
The original reviewer recommended this bounded compiler proof-depth accommodation without changing the Source ownership graph.
No Rust control flow, durable-job claim/lease/cancellation, worker order, model or configuration semantics changed.
Hash-only source pin refresh; no formal execution or qualification claimed.

Codex scoped HDR playback ownership correspondence on 2026-11-17 at PR1727 source 19266fde08e2 against main e59cd50c69b1, with independent Sol source review: explicit Background producer requests preserve domain-only publication guards; observer policy enqueue is fenced before retirement and acknowledgement still precedes releasing held reads.
Custody activation is byte-identical.
Observer publication, scheduling/byte service and physical joins remain runtime obligations outside these finite models.
See CONTRACT.md; no model/configuration/fairness or historical qualification changes, and no new execution or refinement proof is claimed.
Integrated shared-DV/corrected intended-base809be33c correspondence: the explanatory recursion_limit256 is a compiler proof-depth accommodation.
Recovery-backend configuration remains unique after Source schema qualification and before producers, and background-worker spawn remains unique with no shutdown argument.
Explicit runtime drain and fatal-Raft-core exit change daemon shutdown outside these narrow claims.
OperationProgress requires a surviving worker and excludes general daemon shutdown; the10-second runtime and conditional30-second Store-close bounds are not modeled progress guarantees.
Preserve both parents prior scoped review provenance; this actual-main source rebind claims no new formal execution, shutdown liveness, physical cleanup or refinement proof.

Checkpoint-yield test-fixture correspondence reviewed on 2026-11-17 at 46f37f2fd809: background_jobs.rs production prefix before #[cfg(test)] pub(crate) mod tests is byte-identical to 4f9a8b228daa; only the checkpoint test yield due-time fixture changed.
All governed background-job anchor occurrence counts are unchanged.
Refreshes that whole-file source pin only; model/configuration/production behavior and prior review history are unchanged.
No new execution, qualification or refinement proof is claimed.

Codex scoped HDR playback ownership correspondence on 2026-11-17 at PR1727 source 19266fde08e2 against main e59cd50c69b1, with independent Sol source review: explicit Background producer requests preserve domain-only publication guards; observer policy enqueue is fenced before retirement and acknowledgement still precedes releasing held reads.
Custody activation is byte-identical.
Observer publication, scheduling/byte service and physical joins remain runtime obligations outside these finite models.
See CONTRACT.md; no model/configuration/fairness or historical qualification changes, and no new execution or refinement proof is claimed.
HDR integration with main1d350d82 on2026-11-18: retain every current-main item pin and added claim/predicate dependency.
The pinned custody activation and TranscodeManager producer items are byte-identical; HDR changes in those files occur outside the pinned items.
No item hash is refreshed.
Historical whole-file correspondence below remains dated review context, not current item-drift or execution evidence.
Model/configuration/fairness bytes and qualification identities remain unchanged.
Codex7c source review: core JobControl ownership delegates the same fresh authority and is now a tracked source dependency; raw-method visibility is restricted, retired query APIs do not affect modeled worker transitions.
No new model execution is claimed.

Claude (claude-opus-5-5) integration of effort/cluster-facade slices 4-7c with main 2218f207 on 2026-11-18: item pins re-recorded after review. membership.rs may_run_cluster_jobs, local_maintenance_active, local_node_is_committed_member, local_serving_role and local_node_is_committed_voter differ from main only by pub(super) visibility (anchors updated); access.rs JobControl forwards both ClusterJobAuthority methods to the manager's originals; main.rs run and spawn_background_loops only replace raw handles with facade capabilities (same fence subscription, typed job authority, backup source) and no worker spawn gains a shutdown argument.
Not execution evidence.

Claude (claude-opus-5-5) 7d on 2026-11-19: item pins for main.rs fn run and fn spawn_background_loops re-recorded after review.
The changes replace the raw replication/membership startup handles with ClusterParts and the clock adapter, and the raw loop spawns with facade delegates in the same order.
Source-custody recovery still precedes source producers, and background_work_loop is still spawned without a shutdown argument.
Not execution evidence.
Astra (gpt-6-astra) reviewed PR1255 source drift at e5b4caf45: fragment admission remains try-only, library work remains independently polled, and modeled scheduler/worker shutdown behavior is unchanged.
The new cache-maintenance loop owns a separate shutdown token.
All four affected anchors remain unique; model and configuration semantics are unchanged.
This scoped source review is not execution evidence.

Construction correspondence reconciliation on 2026-10-26 against origin/main 087e836d369eb2b8f94ec1d0454ea6c157612df9: selected library candidate/claim, queue heartbeat, bind/complete, heartbeat join and local retirement paths are unchanged.
BackgroundJobStore adds separately kind-scoped text-caption methods; Hiqlite adds independent schema installation without changing the mapped transaction timeout. main.rs only declares the text-translation module at this boundary. admit_fragment remains try-only and retains its existing source-work helper.
Two-thread speech work shares the background-heavy gate, while one-thread read attestation uses ordinary speculative CPU admission; their competition is outside this selected-worker model and supplies no new fairness guarantee.
The obsolete unused queued-fragment wrapper is removed; speech qualification uses its own cancellable FIFO path.
This authored construction mapping refresh is not the pending final adversarial review, test execution or TLC qualification; model/configuration bytes, fairness premises and prior receipts retain their identities.

Final construction rustfmt refresh on 2026-10-26 changes only line wrapping in read_shared_captions trait/adapter arguments and module declaration ordering; mapped selected-worker behavior, anchors, model/configuration bytes and pending evidence boundaries are unchanged.

Independent final adversarial correspondence review on 2026-10-26 of the frozen completion/retarget delta atop be9ee45ae: shared queue changes add producer-node/preparation-incarnation predicates only for subtitle_translation_prepare/range and a legacy-defaulted subtitle range payload field.
Selected library_scan/metadata_refresh enqueue/claim, binding, renewal, cancellation, publication and cleanup behavior is unchanged.
The exact legacy-caption trigger migration and its shared-queue effects were inspected: only caption jobs for the same operation are cancelled; library kinds are excluded.
SQLite v117 and Hiqlite recognize the complete old shape before the transactional trigger replacement and reject unknown shapes.
Added store-contract module wiring is test-only.
New mapping dependencies pin the migration recognizer and replacement trigger so their isolation cannot drift silently.
This supersedes the earlier construction-only correspondence status for these changes; source hashes and unchanged anchors do not establish Rust test execution, TLC qualification, remote-worker liveness or new modeled caption guarantees.
Model/configuration/fairness bytes and historical receipts remain unchanged.

Independent bounded moving-playback correspondence review on 2026-10-26 atop 352137f764d8cf87d530352222d5948a77275d4f: Hiqlite only chains exact recognized caption extensions and SQLite adds caption migration118; selected library transaction/publication/timeout paths are unchanged.
The exact original0/retarget1/continuity2 recognizer and new continuity SQL were inspected.
Capture/retirement triggers select only subtitle_translation_range; demand revocation deletes only matching caption grant rows; the replacement mutation trigger retains the previously reviewed caption-only job effects.
New dependency anchors pin those isolation boundaries.
Selected library enqueue/claim/renewal/binding/settlement semantics, model/configuration bytes, fairness premises and historical receipts remain unchanged.
This is source correspondence, not runtime execution, TLC qualification, caption liveness proof or a refinement theorem.
Incoming main correspondence record: Codex reviewed HTTPS completion source f18c39e66954b71fcedcf8f463914f112498a518 against main 9bcfa9ca1f792d214122762981c84c85ba5b3e64 on 2026-10-25; the parent coordinator approved this scoped disposition.
Fragment enqueue receipt guards move before Existing only when fragment/analysis fields are present; ordinary selected library inputs omit those fields.
Claim replay, binding, renewal, cancellation, settlement and fenced publication remain unchanged.
Managed-schema bootstrap preserves the validated resource view and the QueueSql implementation is unchanged.
AppState adds a public HTTPS control field; main adds separate TLS listener ownership without changing the selected worker spawn or wait/lock order.
Tokio 1.53.1 and Hiqlite 0.14.0 remain pinned.
This refresh covers whole-file source correspondence only: general fragment admission, bootstrap/startup and public TLS lifecycle remain outside the selected library-worker models.
Model/configuration/toolchain bytes, exact anchors and rejection rules are unchanged; no new formal guarantee or execution evidence is claimed by this review.
See the scoped contract/wait-map notes.

Codex and the parent coordinator reviewed completion source 5eacfd4c6b83a6f036627a0bfb80c60d0d59cba9 on 2026-10-25.
Only identity-repair result classification changes in the shared publication file: the optional guarded annotation set-copy accepts zero-to-many rows, while complete-vector and all other exact-one checks remain.
Identity repair is outside the selected library-worker progress model and is not proved here. atomic_publication renewal, authority binding, wait/lock order, selected publication SQL/anchors and worker cancellation/settlement are unchanged.
Two whole-file pins are refreshed for source correspondence only.
Model/configuration/source-anchor/validator/scope bytes are unchanged; this adds no liveness, runtime, theorem, physical or qualification guarantee.

Integration of HTTPS 67b09d29c with main 167af4616 preserves the selected library-worker protocol.
Upstream adds three FEL trait/delegation methods outside the selected library scope and an off-boot VAAPI probe plus independent handoff-pruning loop; HTTPS retains fragment-only receipt fencing, publication result classification and TLS ownership.
The Store parent composes strict historical fixtures and source-backed inventory; formal_publication remains unchanged.
Only reviewed whole-file correspondence pins change; no model, configuration, exact anchor, validator or governed scope changes.
FEL, handoffs, identity repair, historical migrations and public TLS remain excluded; no new theorem or qualification is claimed.
The integration platform repair gates only extend_fragment_admission to Linux, matching its FEL-only consumers.
The selected admit_fragment body and try-only admission order are unchanged; row 41 is a whole-file correspondence refresh, not proof of the FEL extension.

Codex scoped source correspondence review on 2026-10-28 compares PR #1301 runtime source 7d2d4a9c777d42f6f3cb28db8e2a7d5be6f46a37 with main 77e9858277813456bb94e855ec62ed3e9fd65af8.
New title-only trait/delegation methods, local index-wait bookkeeping, stale-FEL selection and analysis publication do not change selected library_scan/metadata_refresh claim, binding, renewal, cancellation, settlement, insert_item_fenced or token/publication lock ordering.
The analysis publisher validates source/scanner/generation and invokes the existing title trigger with job_id NULL, matching no queue/waiter settlement rows; its title binding and probe JSON remain outside the selected models.
Formal-publication parent registration and selected examples are unchanged.
Only reviewed whole-file pins are refreshed; existing anchors, model/configuration/toolchain bytes, bounds, properties, scope and historical receipt identities are preserved.
This source review supplies no new execution, formal guarantee or qualification claim; fresh affected smoke receipts are separate.

Scoped author/source correspondence audit on 2026-10-28 compares immutable 24d1bad72bed328b6de9a568a3537f375f9c206f with runtime/test source d03c8abdf17dea7147e112a32fec274834151fca.

Codex agent /root/diagnose_core_failures authored the core fixture and membership SQL changes and performed this source audit; this is not an independent review of its own implementation.

Independent Codex agent coverage_review reviewed the implementation diff and this metadata disposition on 2026-10-28, finding no blockers.
That review ran no builds, tests or TLC checks and supplies no new qualification claim.
Whole-file hashes at the immutable base exactly match the previous pins; changed mapped-file hashes below identify the current source, and every retained exact anchor remains unique.
Membership repairs Hiqlite first-appearance parameter binding in maintenance lease consumption, heartbeat acknowledgment and status capability/active-session projection.
Exact node/claim/lease, maintenance and current-session predicates are preserved; values now bind to their intended predicates.
The mapped ClusterJobAuthority implementation and may_run_cluster_jobs body are byte-identical and still fail closed for local maintenance or unreadable/non-voter authority.
Membership lifecycle, status projection and maintenance drain are outside this selected library-worker progress model.
State adds only a cfg(test) backfill module declaration; mapped scheduler/worker bodies and token/publication wait and lock ordering are unchanged.
Four whole-file row pins are refreshed.
See WAIT-MAP.md for the scoped disposition.
No model, configuration, bounds, properties, fairness premises, toolchain, exact anchor, historical source-anchor snapshot, validator or scope changes are made.
This source-mapping consistency refresh supplies no new runtime evidence, TLC execution, refinement theorem, liveness guarantee, physical acceptance or qualification; earlier receipts retain only their recorded source identities.
Fresh affected smoke/full execution, when performed, is separate evidence.

Integration author audit 2026-10-29 against main66a33d723: retain its schema120/resource-admission mapping and exact anchors; combine the strict historical caption/managed rewind and test registrations, updating the Store parent/state whole-file pins.

Independent Codex coverage_review verified the combined pins, anchors, model inputs and ownership census with no findings; that review ran no builds, tests or TLC.
No new TLC or runtime qualification is claimed.

Scoped source correspondence review on 2026-10-29 compares main 66a33d723096ee931ce2e05e860f51f8f3671513 with incoming main 10f45ae5f2619ab3e807b5576bf6ffb39ade6e86 and the repair worktree. main.rs adds a read-only Sharing HostCapabilities command and separate sharing_host/sharing_network loops using the existing background shutdown token.
The mapped background_work_loop call, selected library scheduler/worker bodies and token/publication wait and lock order are unchanged.
Sharing host reconciliation and invitation-network lifecycle, including their child work and shutdown, remain outside this selected-worker model; this refresh does not prove their resource contention or liveness. subtitle_translation_schema.rs changes only a cfg(test) upgraded-version expectation from 119 to 120; its production recognizer and upgrade guards are unchanged.
Two whole-file row pins follow the inspected bytes, with retained exact anchors still unique.

Codex agent coverage_review inspected the source and authored this mapping refresh; parent and independent Codex diagnose_core_failures metadata review found no issues.
Model/configuration/toolchain bytes, bounds, fairness premises, properties, scope, validators and historical receipt/source-anchor identities are unchanged.
This review ran no builds, tests or TLC and supplies no new runtime, refinement, liveness or qualification evidence.

Scoped artifact-caption source review on 2026-10-28: managed v3/SQLite v121 removes the media-reader row only for the new closed subtitle_text_translate_artifact kind; legacy extraction-capable subtitle_text_translate stays conservative.
The worker reads pinned verified materialized input without extraction fallback, and explicit Retry reacquires before enqueue.
Exact v2 predecessor guards preserve active owners and reservations and refuse stale installers.
Selected library_scan/metadata_refresh resource/provider rows, binding, renewal, publication, settlement and physical admission remain unchanged.
Existing anchors and all model/configuration/property/bound/toolchain inputs remain unchanged.
New v3 view/guard anchors record runtime correspondence only; online upgrades and caption progress remain outside the selected models.
No new execution or qualification is claimed.

Integration source correspondence on 2026-10-29 retains both parent audits and exact v121/v3 anchors.
Current whole-file hashes identify the merged source; fixture/schema evolution and caption/runtime changes remain outside the selected finite library-worker models.
No model, configuration, property, fairness premise, scope, historical receipt or validator is changed, and this metadata reconciliation supplies no new execution or qualification.

Fixture-only integration audit on 2026-10-29 updates current upgrade assertions from SQLite120 to121 and counts both accepted text-translation job kinds before historical caption rewinds.
Exact managed v1/v2/v3 witnesses preserve strict schema/marker pairing, owned work and receipts; the selected formal_publication registration, production recognizer and finite library-worker protocol remain unchanged.
Whole-file pins track these test/fixture changes only; no new formal execution, theorem, liveness or qualification is claimed.

Additional incoming-parent source audit (historical source identities retained): Scoped review on 2026-10-29 against d5cd47353689c94cd896633f25d5d5dfc900f5f3: subtitle_translation_schema.rs changes only its historical-v115 migration test, expecting the current composed schema and verifying managed v2.
The exact original/retarget/continuity recognizer and all production migration SQL are unchanged.
SQLite historical fixtures now validate the exact empty v120 tail before their existing guarded rewind; unknown layouts, markers and retained work refuse before mutation.
The reviewed consistent-read census adds no runtime read and retains its unannotated ceiling.
Refresh the one caption-recognizer whole-file pin; selected library authority/progress behavior, models, configurations, historical anchors and qualification identities remain unchanged.
This source review supplies no execution evidence.

Scoped review on 2026-10-29 of the startup test listener seam: the test-only constructor retains a prebound socket through startup; non-test binding and the selected background_work_loop spawn/argument are unchanged.

Refresh only live Table44 correspondence.
No selected-worker scheduling, shutdown, model, configuration, anchor or historical qualification identity changes; this source review is not execution evidence.

Scoped lock correspondence review on 2026-10-29: the macOS-only Wasmtime runtime moves from49.0.2 to50.0.0 with its required Cranelift/internal dependencies, removing the upstream Mach receiver interrupt bug.
Default native traps and parser epoch/memory/stack/import restrictions remain.
Tokio1.53.1 and Hiqlite0.14.0 are unchanged; selected library-worker code, exact anchors, models/configurations/toolchain and historical qualification identities are unchanged.

Refresh only the Cargo.lock whole-file correspondence.
This is not formal execution or a new progress guarantee.

Scoped test correspondence review on 2026-10-29: the native executable fixture regression keeps four forkers and300 immediate fixture executions, but bounds their work to1200 actual fork/exec attempts with per-round synchronization, checks every outcome and joins all workers on failure.
The test-only pre_exec callback holds inherited descriptors briefly using async-signal-safe poll.
The production executable helper and selected background_work_loop spawn/argument are unchanged.

Refresh only live Table44 whole-file correspondence; historical anchors, models/configurations/toolchain and qualification identities remain unchanged.
This source review supplies no runtime or formal execution evidence.

Integration source review on 2026-10-29 combines explicit inherited native helper environment with main selected-stderr capture.
Existing ordinary callers retain their environment and cancellation/reap owner; new selected-stderr callers use the clean environment and same fully draining reader owner.
Selected library cancellation semantics and exact anchors remain unchanged.

Refresh only the live bounded.rs correspondence; no model, configuration, historical anchor, toolchain, execution or qualification identity is changed.

Local integration source correspondence on 2026-10-29 combines repair59c648db with main5ac9d8f25.
Both parent audits and exact anchors remain; live Cargo.lock/main.rs pins retain incoming macOS runtime and bounded test-only fork-stress changes.
Resolved Store-conformance and caption-schema fixture hashes follow their combined, stronger closed-tail/marker/data checks and the schema121/managed-v3 witness.
Selected formal-publication and library-worker bodies retain their exact anchors.
This metadata update changes no model, configuration, fairness premise, property, validator or historical qualification identity, and supplies no new runtime or TLC evidence.
The frozen59c measurement and the current integration candidate are separate source identities.

Scoped source correspondence review on 2026-11-01 (Claude, claude-opus-5-5) of PR #1339 against main df27550d1: state.rs adds only an AppState sharing_logs ring field and its constructor wiring; main.rs adds a sharing_diagnosis module declaration and a third filtered log BufferLayer in the subscriber.
Mapped scheduler/worker bodies, background_work_loop spawn/arguments, token/publication wait and lock order and every exact anchor are unchanged and unique.
Only the whole-file pins for those two sources are refreshed; model/configuration/toolchain bytes, bounds, properties, scope and historical receipts are unchanged.
This source review supplies no execution, TLC or qualification evidence.

Scoped author/source correspondence audit on 2026-11-01 for PR #1308 against main eb3229a65bf056e54b9f76ae9b1bcd78acbf72cc: main.rs adds boot-active HTTPS redirect-port validation and wraps only the public HTTP router after the separate HTTPS and Jellyfin listeners take the original router.
The selected background_work_loop spawn/argument and worker shutdown consumers are unchanged.
HTTP redirect startup, request handling and public listener latency remain outside the finite library-worker progress guarantee.

Refresh only live Table44 whole-file correspondence; exact anchors, model/configuration/toolchain bytes, properties, bounds, fairness premises, scope and historical receipts are unchanged.

Codex landing agent /root/triage_ready_prs authored this scoped source audit; it is not a second independent adversarial review or new execution, TLC or qualification evidence.

Scoped author/source correspondence audit on 2026-11-04 for PR1378 compares origin/main edf6d08faf549554b9892dee582406ff79af1c97 with runtime 88fa37663.
All five affected prior source fingerprints match that base.
The exact-owner lookup and public canonical identity helper add no claim, renewal, binding, commit, cancellation or settlement SQL change.
Cleanup now passes its exact Store context; startup and scheduler add verified-host-reboot replay outside the selected worker protocol.
New dependency pins identify custody integration, the reboot replay and its preparation helper (plus startup or the lookup where not already mapped), without granting them modeled actions or physical-stop authority.
Physical termination, durable filesystem publication, Store-context isolation, aborted-activation reconciliation and same-boot recovery liveness remain runtime obligations outside these models.
Existing anchors, model/configuration/toolchain bytes, properties, bounds, fairness and historical receipts are unchanged.
This author participated in implementation; the audit is not an independent review, execution receipt, qualification or refinement theorem.
See the dated formal contract/wait-map audit and PR review.

Claude (claude-opus-5-5) reviewed main ce11e8fd2's authority-source drift on 2026-11-08; author review pending independent check. background_jobs.rs changes only a cfg(test) fixture (the lost-claim acknowledgement test settles joined source custody first); main.rs spawns a read-only, cancellable worker-capacity cache loop beside the existing background loops; produce.rs adds a tracing target to one warning.
No selected claim, binding, renewal, settlement, publication, wait or lock path changes; whole-file pins only are refreshed.

Claude (claude-opus-5-5, pipeline-v2 builder) authored scoped source correspondence on 2026-11-08 for PR #1404 (effort/pipeline-v2 T1) against main 1d11f0cdf. background_jobs.rs adds six trait methods that delegate to the new scan_request_v2 module; background_jobs_library.rs routes enqueue through enqueue_with, which validates an optional contract-v2 seed, refuses it for anything but Targeted input and adds it to the enqueue command body; ENQUEUE_SQL and the library_scan/metadata_refresh claim, binding, renewal, cancellation, settlement and insert_item_fenced paths are unchanged.
The sidecar installs as an independent extension at SQLite v125 and after dispatch turns on Hiqlite (shape and marker verified); its admission trigger writes only when the enqueue command carries a scan_request_v2 object, so full scans and metadata refresh are unaffected, and a (key_id, request_key) collision aborts only that targeted admission.
The census pins its two committed-authority reads; the unannotated ceiling is unchanged. store_contract.rs adds a test module, the six methods to its inventory, a replicated sidecar check and the sidecar import-plan name; the shared fixtures validate and remove the exact empty v125 sidecar before main's v122-v124 source rewind.
Whole-file pins only are refreshed; anchors, models, configurations and qualification identities are unchanged.
This is author correspondence, not independent review or execution evidence.

Claude (claude-opus-5-5, pipeline-v2 builder) reviewed PR #1405 (effort/pipeline-v2 T2) on 2026-11-08 against T1 dd22ccd21 and main 1d11f0cdf; author review pending independent check.
The targeted job keeps kind library_scan with generation library-targeted-v1 and priority 3 through the unchanged ENQUEUE_SQL/CLAIM_SQL, claim, binding, renewal and settlement paths.
Its probe-only admission is still one owned admission held through JoinWork; it only removes heavy-lane pressure schedules.
A refused targeted claim triggers read-only source-reader observation and an advisory sidecar waiting_on write, outside every modeled transition and holding no lock.
A targeted fence refusal yields with a positive not-before (250 ms), which maps to the same abstract YieldMs as the 5 s driver delay.
The targeted scan publishes through the same bound PublicationStore and insert_item_fenced.
Models, configurations and properties are unchanged; whole-file pins only are refreshed.
See CONTRACT.md and WAIT-MAP.md (T2 section).
This is source correspondence, not execution evidence.

Claude (claude-opus-5-5) reviewed PR #1406 (effort/pipeline-v2 T3) on 2026-11-08 against T2; author review pending independent check.
Contract v2 admission goes through the T1-reviewed enqueue_library_work_v2; request_key replay reads and queue_position writes are advisory; wait_ms is caller-side waiting on a local Notify with a bounded durable re-read.
An unreadable target completes its request as failed through the unchanged fenced complete_library_work path.
No modeled transition changes; whole-file pins only are refreshed.

Claude (claude-opus-5-5) reviewed PR #1407 (effort/pipeline-v2 T4) on 2026-11-08 against T3; author review pending independent check.
The creating-key status read joins the request record with its sidecar and projects running/queued and path_unreadable from existing durable fields; reads only, outside every modeled transition.
Whole-file pins only are refreshed.

Revised on 2026-11-08 for decision (a) on #1405 (#15516) after the independent check #15422.
Managed resource view v5 (SQLite v126, guarded Hiqlite upgrade from v4) drops the source_io requirement of library_scan jobs of generation library-targeted-v1; provider keys and every other kind are unchanged and existing reservations stay owned.
ApplyClaim's two-holder refusal over-approximates CLAIM_SQL's one-non-live-holder source-reader rule; the targeted job is outside that rule and the per-library scan:library fence (AcquireDomain/RefusalRelease/RefusalSettle) is its only serialiser against its own library's scan.
Changed anchors: claim_library no longer reads source-reader holders or writes waiting_on on a refused claim (a refused targeted claim leaves the job queued and writes nothing); process_library_requests clears waiting_on at pass start; the env fence refusal (Request::AcquireDomain path) writes full_scan:<library> and yields with not-before min(driver, now+250 ms).
Operation progress Admission (try-only) describes library-work-v1 only and StoreApply has no claim-refused outcome, so targeted-request progress is not proved.
Models, configurations and properties are unchanged.
Source correspondence, not execution evidence.

Rebound on 2026-11-08 after a doc-comment-only change to crates/plurxd/src/state.rs (the request record's waiting_on vocabulary no longer lists heavy_lane, decision (a) on #1405); no behaviour change.

Rebound on 2026-11-08 for the cancelled-request fix on #1407: library_work.rs request_record maps a cancelled waiter (and any non-pending, non-succeeded state) to status failed, with code cancelled for a cancellation, so the request record has only the four contract statuses; state.rs changes only a doc comment.
Read-side record mapping only: no queue, claim, domain, binding or publication change.

Revised on 2026-11-08 for Fable's #1405 re-review: claim_library and library_candidate_readiness call refresh_targeted_wait for a targeted candidate left queued by playback protection or a CLAIM_SQL refusal (provider two-holder cap), rewriting waiting_on to full_scan:<library> when its own fence lease is visibly live (lease_expiry_hint) and empty otherwise; env.rs AcquireDomain writes full_scan only when the fence lease is held, not on a coordination error.
Advisory sidecar writes and a local lease hint only; no claim, domain, binding or publication change.
The contract text now names the reachable refusals (playback protection, may_run_cluster_jobs, the provider cap, a lost race).
Reconciled 2026-11-09 by Codex for final pipeline-v2 security corrections: scan sidecars use the credential hash rather than reusable numeric API-key IDs; expected-file probes enforce lexical scope and no-follow checks before filesystem resolution; the Source fixture installs its existing arbitration prerequisite.
Selected queue claim, settlement, domain-fence and worker-driver transitions and all model/configuration bytes remain unchanged.
This source correspondence refresh is not test execution evidence.

Codex independently reviewed 6c5412d44 against 2ad533907 on 2026-11-09.
Whole-file drift adds Analysis digest-ID admission and tests only; mapped StorageDomainMapping and resolve_background_custody bodies remain byte-identical and unique.
Exact request/node/fence key and SQL authority/resource predicates remain unchanged; selected library/job semantics, model/configuration/fairness and prior receipts are unchanged.
This refresh records source correspondence only, not model execution, runtime repair or new liveness qualification.

Final shared-policy delta independently reviewed on 2026-11-09: normal analysis creation/reconciliation retain 64 bytes, legacy repair retains 128 bytes, and custody accepts the full persisted opaque-ID range.
Exact node/fence and SQL authority predicates remain unchanged.
StorageDomainMapping and resolve_background_custody remain unique and byte-identical; only the reviewed whole-file pin changes.
This correspondence refresh is not model execution or fleet acceptance.

Merge of main into E1c (2026-11-12): crates/plurxd/src/state.rs differs from main only by E1c's reviewed 2-line hunk (the route-view handle), which is identical to its diff against the E1c base; main's own state.rs change was reviewed on main.
No anchored region changes meaning; whole-file pins rebound.
D3a follow-up (2026-11-12): since the reviewed blob (f83e18808), crates/plurx-core/src/store/hiqlite.rs changes only in validation_duplicate_instance_id_transaction, which now passes its Store-method label to TimedClient::txn.
None of the anchored regions (the timeout constants, the txn definition, the timeout drop, the retention schema citation) changes; whole-file pins rebound.

Merge of main (cfe2c0107) into the E1c+D3a+D3t branch (2026-11-13): for hiqlite.rs, sqlite/mod.rs and state.rs the merged file differs from main by exactly the branch's own hunks (identical +/- lines to its diff against the merge base), which were reviewed at their rebinds; main's own changes to these files were reviewed on main.
Whole-file pins rebound.
Main merge follow-up (2026-11-13): hiqlite.rs changes only by adding the D3a label custody_retention_schema_version to main's two new custody-retention shape and marker reads; no anchored region changes.
Whole-file pins rebound.
Second main merge (2026-11-13, main e81ef87c4): state.rs differs from main by exactly this branch's reviewed hunks; main's #1546 change to state.rs was reviewed on main.
Whole-file pins rebound.

Codex integration of main c37058e23 on 2026-11-13: compared each drifted source file diff against main with D3b HEAD against merge base; added/removed lines are identical.
Main additions and reviewed D3 hunks are both preserved; mapped semantics, model and configuration bytes are unchanged.
Whole-file source pins only are rebound; this is source correspondence, not execution evidence.
PR #1552 source-correspondence refresh (2026-11-13): main.rs only places the image-only DvHelperIdentity enum variant and both dispatch arms behind the same Linux boundary as vodencode::dv_runtime, regrouping its unchanged no-op pre-dispatch arm.
Linux command behavior is unchanged.
The source-custody recovery startup and background worker-spawn anchors remain unique and byte-identical; no modeled authority, transition, fairness premise, model or configuration changes.
This whole-file hash rebind records scoped source review, not model execution or new qualification.

Codex integration of main c32d8197d on 2026-11-13 preserves both review appendices and the platform source pins by structural three-way merge.
D3 source hunks are unchanged; no model or configuration semantics change.
This records source correspondence, not test execution.

Pin migration on 2026-11-15 (Paul's ruling; Claude, claude-fable-5-2): every source row now pins the item its anchor selects (pin_scheme item-v1: scope, item, item_sha256) instead of its whole file.

Migrated at main 40cc6460d, where every whole-file pin matched, so each item pin records source already reviewed under the previous pins.
Rows pin a named item; a match-arm anchor pins its function without the other arms' bodies.
After the single adversarial review of PR #1676, same-file functions and constants that carry part of a row's claim have their own rows (same-file dependency of ...), and the package contract lists what is covered and what is accepted loss.
No original anchor, model or configuration changes; this changes the drift check and is not review or execution evidence.

Integration source review on 2026-11-18 of PR1676 head804633cb4 with main965900224: retain current main source byte-for-byte and the item-v1 schema.
Main extracted claim logic into claim_attempt and local_claim_verdict, and split CLAIM_SQL predicates into macros; preserve coverage with explicit item rows for those helpers, the verdict/statement constants and extracted predicate macros instead of silently shrinking the prior claim-statement pin to claim_state.
The daemon now reports Skipped/Settled/Proposed attempts; claim acknowledgement/deadline resolution and the selected library candidate listing (admissible_only=false) retain their authority and wait boundaries.
Trait/adapter changes and Hiqlite local-replica reads are incoming main, not implementation changes by this integration.
Rebind only the nine changed item pins across the packages after source comparison; keep all current source anchors and dependency rows.
These models do not establish replica application liveness, title/artifact admission, live rollout or new runtime qualification.
Model/configuration/toolchain bytes and historical receipts retain their identities; fresh affected formal smokes and Main promotion remain required.

Preserved shared-DV/HDR parent review history: Astra (gpt-6-astra) reviewed PR1255 source drift at e5b4caf45: fragment admission remains try-only, library work remains independently polled, and modeled scheduler/worker shutdown behavior is unchanged.
The new cache-maintenance loop owns a separate shutdown token.
All four affected anchors remain unique; model and configuration semantics are unchanged.
This scoped source review is not execution evidence.

Construction correspondence reconciliation on 2026-10-26 against origin/main 087e836d369eb2b8f94ec1d0454ea6c157612df9: selected library candidate/claim, queue heartbeat, bind/complete, heartbeat join and local retirement paths are unchanged.
BackgroundJobStore adds separately kind-scoped text-caption methods; Hiqlite adds independent schema installation without changing the mapped transaction timeout. main.rs only declares the text-translation module at this boundary. admit_fragment remains try-only and retains its existing source-work helper.
Two-thread speech work shares the background-heavy gate, while one-thread read attestation uses ordinary speculative CPU admission; their competition is outside this selected-worker model and supplies no new fairness guarantee.
The obsolete unused queued-fragment wrapper is removed; speech qualification uses its own cancellable FIFO path.
This authored construction mapping refresh is not the pending final adversarial review, test execution or TLC qualification; model/configuration bytes, fairness premises and prior receipts retain their identities.

Final construction rustfmt refresh on 2026-10-26 changes only line wrapping in read_shared_captions trait/adapter arguments and module declaration ordering; mapped selected-worker behavior, anchors, model/configuration bytes and pending evidence boundaries are unchanged.

Independent final adversarial correspondence review on 2026-10-26 of the frozen completion/retarget delta atop be9ee45ae: shared queue changes add producer-node/preparation-incarnation predicates only for subtitle_translation_prepare/range and a legacy-defaulted subtitle range payload field.
Selected library_scan/metadata_refresh enqueue/claim, binding, renewal, cancellation, publication and cleanup behavior is unchanged.
The exact legacy-caption trigger migration and its shared-queue effects were inspected: only caption jobs for the same operation are cancelled; library kinds are excluded.
SQLite v117 and Hiqlite recognize the complete old shape before the transactional trigger replacement and reject unknown shapes.
Added store-contract module wiring is test-only.
New mapping dependencies pin the migration recognizer and replacement trigger so their isolation cannot drift silently.
This supersedes the earlier construction-only correspondence status for these changes; source hashes and unchanged anchors do not establish Rust test execution, TLC qualification, remote-worker liveness or new modeled caption guarantees.
Model/configuration/fairness bytes and historical receipts remain unchanged.

Independent bounded moving-playback correspondence review on 2026-10-26 atop 352137f764d8cf87d530352222d5948a77275d4f: Hiqlite only chains exact recognized caption extensions and SQLite adds caption migration118; selected library transaction/publication/timeout paths are unchanged.
The exact original0/retarget1/continuity2 recognizer and new continuity SQL were inspected.
Capture/retirement triggers select only subtitle_translation_range; demand revocation deletes only matching caption grant rows; the replacement mutation trigger retains the previously reviewed caption-only job effects.
New dependency anchors pin those isolation boundaries.
Selected library enqueue/claim/renewal/binding/settlement semantics, model/configuration bytes, fairness premises and historical receipts remain unchanged.
This is source correspondence, not runtime execution, TLC qualification, caption liveness proof or a refinement theorem.
Incoming main correspondence record: Codex reviewed HTTPS completion source f18c39e66954b71fcedcf8f463914f112498a518 against main 9bcfa9ca1f792d214122762981c84c85ba5b3e64 on 2026-10-25; the parent coordinator approved this scoped disposition.
Fragment enqueue receipt guards move before Existing only when fragment/analysis fields are present; ordinary selected library inputs omit those fields.
Claim replay, binding, renewal, cancellation, settlement and fenced publication remain unchanged.
Managed-schema bootstrap preserves the validated resource view and the QueueSql implementation is unchanged.
AppState adds a public HTTPS control field; main adds separate TLS listener ownership without changing the selected worker spawn or wait/lock order.
Tokio 1.53.1 and Hiqlite 0.14.0 remain pinned.
This refresh covers whole-file source correspondence only: general fragment admission, bootstrap/startup and public TLS lifecycle remain outside the selected library-worker models.
Model/configuration/toolchain bytes, exact anchors and rejection rules are unchanged; no new formal guarantee or execution evidence is claimed by this review.
See the scoped contract/wait-map notes.

Codex and the parent coordinator reviewed completion source 5eacfd4c6b83a6f036627a0bfb80c60d0d59cba9 on 2026-10-25.
Only identity-repair result classification changes in the shared publication file: the optional guarded annotation set-copy accepts zero-to-many rows, while complete-vector and all other exact-one checks remain.
Identity repair is outside the selected library-worker progress model and is not proved here. atomic_publication renewal, authority binding, wait/lock order, selected publication SQL/anchors and worker cancellation/settlement are unchanged.
Two whole-file pins are refreshed for source correspondence only.
Model/configuration/source-anchor/validator/scope bytes are unchanged; this adds no liveness, runtime, theorem, physical or qualification guarantee.

Integration of HTTPS 67b09d29c with main 167af4616 preserves the selected library-worker protocol.
Upstream adds three FEL trait/delegation methods outside the selected library scope and an off-boot VAAPI probe plus independent handoff-pruning loop; HTTPS retains fragment-only receipt fencing, publication result classification and TLS ownership.
The Store parent composes strict historical fixtures and source-backed inventory; formal_publication remains unchanged.
Only reviewed whole-file correspondence pins change; no model, configuration, exact anchor, validator or governed scope changes.
FEL, handoffs, identity repair, historical migrations and public TLS remain excluded; no new theorem or qualification is claimed.
The integration platform repair gates only extend_fragment_admission to Linux, matching its FEL-only consumers.
The selected admit_fragment body and try-only admission order are unchanged; row 41 is a whole-file correspondence refresh, not proof of the FEL extension.

Codex scoped source correspondence review on 2026-10-28 compares PR #1301 runtime source 7d2d4a9c777d42f6f3cb28db8e2a7d5be6f46a37 with main 77e9858277813456bb94e855ec62ed3e9fd65af8.
New title-only trait/delegation methods, local index-wait bookkeeping, stale-FEL selection and analysis publication do not change selected library_scan/metadata_refresh claim, binding, renewal, cancellation, settlement, insert_item_fenced or token/publication lock ordering.
The analysis publisher validates source/scanner/generation and invokes the existing title trigger with job_id NULL, matching no queue/waiter settlement rows; its title binding and probe JSON remain outside the selected models.
Formal-publication parent registration and selected examples are unchanged.
Only reviewed whole-file pins are refreshed; existing anchors, model/configuration/toolchain bytes, bounds, properties, scope and historical receipt identities are preserved.
This source review supplies no new execution, formal guarantee or qualification claim; fresh affected smoke receipts are separate.

Scoped author/source correspondence audit on 2026-10-28 compares immutable 24d1bad72bed328b6de9a568a3537f375f9c206f with runtime/test source d03c8abdf17dea7147e112a32fec274834151fca.

Codex agent /root/diagnose_core_failures authored the core fixture and membership SQL changes and performed this source audit; this is not an independent review of its own implementation.

Independent Codex agent coverage_review reviewed the implementation diff and this metadata disposition on 2026-10-28, finding no blockers.
That review ran no builds, tests or TLC checks and supplies no new qualification claim.
Whole-file hashes at the immutable base exactly match the previous pins; changed mapped-file hashes below identify the current source, and every retained exact anchor remains unique.
Membership repairs Hiqlite first-appearance parameter binding in maintenance lease consumption, heartbeat acknowledgment and status capability/active-session projection.
Exact node/claim/lease, maintenance and current-session predicates are preserved; values now bind to their intended predicates.
The mapped ClusterJobAuthority implementation and may_run_cluster_jobs body are byte-identical and still fail closed for local maintenance or unreadable/non-voter authority.
Membership lifecycle, status projection and maintenance drain are outside this selected library-worker progress model.
State adds only a cfg(test) backfill module declaration; mapped scheduler/worker bodies and token/publication wait and lock ordering are unchanged.
Four whole-file row pins are refreshed.
See WAIT-MAP.md for the scoped disposition.
No model, configuration, bounds, properties, fairness premises, toolchain, exact anchor, historical source-anchor snapshot, validator or scope changes are made.
This source-mapping consistency refresh supplies no new runtime evidence, TLC execution, refinement theorem, liveness guarantee, physical acceptance or qualification; earlier receipts retain only their recorded source identities.
Fresh affected smoke/full execution, when performed, is separate evidence.

Integration author audit 2026-10-29 against main66a33d723: retain its schema120/resource-admission mapping and exact anchors; combine the strict historical caption/managed rewind and test registrations, updating the Store parent/state whole-file pins.

Independent Codex coverage_review verified the combined pins, anchors, model inputs and ownership census with no findings; that review ran no builds, tests or TLC.
No new TLC or runtime qualification is claimed.

Scoped source correspondence review on 2026-10-29 compares main 66a33d723096ee931ce2e05e860f51f8f3671513 with incoming main 10f45ae5f2619ab3e807b5576bf6ffb39ade6e86 and the repair worktree. main.rs adds a read-only Sharing HostCapabilities command and separate sharing_host/sharing_network loops using the existing background shutdown token.
The mapped background_work_loop call, selected library scheduler/worker bodies and token/publication wait and lock order are unchanged.
Sharing host reconciliation and invitation-network lifecycle, including their child work and shutdown, remain outside this selected-worker model; this refresh does not prove their resource contention or liveness. subtitle_translation_schema.rs changes only a cfg(test) upgraded-version expectation from 119 to 120; its production recognizer and upgrade guards are unchanged.
Two whole-file row pins follow the inspected bytes, with retained exact anchors still unique.

Codex agent coverage_review inspected the source and authored this mapping refresh; parent and independent Codex diagnose_core_failures metadata review found no issues.
Model/configuration/toolchain bytes, bounds, fairness premises, properties, scope, validators and historical receipt/source-anchor identities are unchanged.
This review ran no builds, tests or TLC and supplies no new runtime, refinement, liveness or qualification evidence.

Scoped artifact-caption source review on 2026-10-28: managed v3/SQLite v121 removes the media-reader row only for the new closed subtitle_text_translate_artifact kind; legacy extraction-capable subtitle_text_translate stays conservative.
The worker reads pinned verified materialized input without extraction fallback, and explicit Retry reacquires before enqueue.
Exact v2 predecessor guards preserve active owners and reservations and refuse stale installers.
Selected library_scan/metadata_refresh resource/provider rows, binding, renewal, publication, settlement and physical admission remain unchanged.
Existing anchors and all model/configuration/property/bound/toolchain inputs remain unchanged.
New v3 view/guard anchors record runtime correspondence only; online upgrades and caption progress remain outside the selected models.
No new execution or qualification is claimed.

Integration source correspondence on 2026-10-29 retains both parent audits and exact v121/v3 anchors.
Current whole-file hashes identify the merged source; fixture/schema evolution and caption/runtime changes remain outside the selected finite library-worker models.
No model, configuration, property, fairness premise, scope, historical receipt or validator is changed, and this metadata reconciliation supplies no new execution or qualification.

Fixture-only integration audit on 2026-10-29 updates current upgrade assertions from SQLite120 to121 and counts both accepted text-translation job kinds before historical caption rewinds.
Exact managed v1/v2/v3 witnesses preserve strict schema/marker pairing, owned work and receipts; the selected formal_publication registration, production recognizer and finite library-worker protocol remain unchanged.
Whole-file pins track these test/fixture changes only; no new formal execution, theorem, liveness or qualification is claimed.

Additional incoming-parent source audit (historical source identities retained): Scoped review on 2026-10-29 against d5cd47353689c94cd896633f25d5d5dfc900f5f3: subtitle_translation_schema.rs changes only its historical-v115 migration test, expecting the current composed schema and verifying managed v2.
The exact original/retarget/continuity recognizer and all production migration SQL are unchanged.
SQLite historical fixtures now validate the exact empty v120 tail before their existing guarded rewind; unknown layouts, markers and retained work refuse before mutation.
The reviewed consistent-read census adds no runtime read and retains its unannotated ceiling.
Refresh the one caption-recognizer whole-file pin; selected library authority/progress behavior, models, configurations, historical anchors and qualification identities remain unchanged.
This source review supplies no execution evidence.

Scoped review on 2026-10-29 of the startup test listener seam: the test-only constructor retains a prebound socket through startup; non-test binding and the selected background_work_loop spawn/argument are unchanged.

Refresh only live Table44 correspondence.
No selected-worker scheduling, shutdown, model, configuration, anchor or historical qualification identity changes; this source review is not execution evidence.

Scoped lock correspondence review on 2026-10-29: the macOS-only Wasmtime runtime moves from49.0.2 to50.0.0 with its required Cranelift/internal dependencies, removing the upstream Mach receiver interrupt bug.
Default native traps and parser epoch/memory/stack/import restrictions remain.
Tokio1.53.1 and Hiqlite0.14.0 are unchanged; selected library-worker code, exact anchors, models/configurations/toolchain and historical qualification identities are unchanged.

Refresh only the Cargo.lock whole-file correspondence.
This is not formal execution or a new progress guarantee.

Scoped test correspondence review on 2026-10-29: the native executable fixture regression keeps four forkers and300 immediate fixture executions, but bounds their work to1200 actual fork/exec attempts with per-round synchronization, checks every outcome and joins all workers on failure.
The test-only pre_exec callback holds inherited descriptors briefly using async-signal-safe poll.
The production executable helper and selected background_work_loop spawn/argument are unchanged.

Refresh only live Table44 whole-file correspondence; historical anchors, models/configurations/toolchain and qualification identities remain unchanged.
This source review supplies no runtime or formal execution evidence.

Integration source review on 2026-10-29 combines explicit inherited native helper environment with main selected-stderr capture.
Existing ordinary callers retain their environment and cancellation/reap owner; new selected-stderr callers use the clean environment and same fully draining reader owner.
Selected library cancellation semantics and exact anchors remain unchanged.

Refresh only the live bounded.rs correspondence; no model, configuration, historical anchor, toolchain, execution or qualification identity is changed.

Local integration source correspondence on 2026-10-29 combines repair59c648db with main5ac9d8f25.
Both parent audits and exact anchors remain; live Cargo.lock/main.rs pins retain incoming macOS runtime and bounded test-only fork-stress changes.
Resolved Store-conformance and caption-schema fixture hashes follow their combined, stronger closed-tail/marker/data checks and the schema121/managed-v3 witness.
Selected formal-publication and library-worker bodies retain their exact anchors.
This metadata update changes no model, configuration, fairness premise, property, validator or historical qualification identity, and supplies no new runtime or TLC evidence.
The frozen59c measurement and the current integration candidate are separate source identities.

Scoped source correspondence review on 2026-11-01 (Claude, claude-opus-5-5) of PR #1339 against main df27550d1: state.rs adds only an AppState sharing_logs ring field and its constructor wiring; main.rs adds a sharing_diagnosis module declaration and a third filtered log BufferLayer in the subscriber.
Mapped scheduler/worker bodies, background_work_loop spawn/arguments, token/publication wait and lock order and every exact anchor are unchanged and unique.
Only the whole-file pins for those two sources are refreshed; model/configuration/toolchain bytes, bounds, properties, scope and historical receipts are unchanged.
This source review supplies no execution, TLC or qualification evidence.

Scoped author/source correspondence audit on 2026-11-01 for PR #1308 against main eb3229a65bf056e54b9f76ae9b1bcd78acbf72cc: main.rs adds boot-active HTTPS redirect-port validation and wraps only the public HTTP router after the separate HTTPS and Jellyfin listeners take the original router.
The selected background_work_loop spawn/argument and worker shutdown consumers are unchanged.
HTTP redirect startup, request handling and public listener latency remain outside the finite library-worker progress guarantee.

Refresh only live Table44 whole-file correspondence; exact anchors, model/configuration/toolchain bytes, properties, bounds, fairness premises, scope and historical receipts are unchanged.

Codex landing agent /root/triage_ready_prs authored this scoped source audit; it is not a second independent adversarial review or new execution, TLC or qualification evidence.

Scoped author/source correspondence audit on 2026-11-04 for PR1378 compares origin/main edf6d08faf549554b9892dee582406ff79af1c97 with runtime 88fa37663.
All five affected prior source fingerprints match that base.
The exact-owner lookup and public canonical identity helper add no claim, renewal, binding, commit, cancellation or settlement SQL change.
Cleanup now passes its exact Store context; startup and scheduler add verified-host-reboot replay outside the selected worker protocol.
New dependency pins identify custody integration, the reboot replay and its preparation helper (plus startup or the lookup where not already mapped), without granting them modeled actions or physical-stop authority.
Physical termination, durable filesystem publication, Store-context isolation, aborted-activation reconciliation and same-boot recovery liveness remain runtime obligations outside these models.
Existing anchors, model/configuration/toolchain bytes, properties, bounds, fairness and historical receipts are unchanged.
This author participated in implementation; the audit is not an independent review, execution receipt, qualification or refinement theorem.
See the dated formal contract/wait-map audit and PR review.

Claude (claude-opus-5-5) reviewed main ce11e8fd2's authority-source drift on 2026-11-08; author review pending independent check. background_jobs.rs changes only a cfg(test) fixture (the lost-claim acknowledgement test settles joined source custody first); main.rs spawns a read-only, cancellable worker-capacity cache loop beside the existing background loops; produce.rs adds a tracing target to one warning.
No selected claim, binding, renewal, settlement, publication, wait or lock path changes; whole-file pins only are refreshed.

Claude (claude-opus-5-5, pipeline-v2 builder) authored scoped source correspondence on 2026-11-08 for PR #1404 (effort/pipeline-v2 T1) against main 1d11f0cdf. background_jobs.rs adds six trait methods that delegate to the new scan_request_v2 module; background_jobs_library.rs routes enqueue through enqueue_with, which validates an optional contract-v2 seed, refuses it for anything but Targeted input and adds it to the enqueue command body; ENQUEUE_SQL and the library_scan/metadata_refresh claim, binding, renewal, cancellation, settlement and insert_item_fenced paths are unchanged.
The sidecar installs as an independent extension at SQLite v125 and after dispatch turns on Hiqlite (shape and marker verified); its admission trigger writes only when the enqueue command carries a scan_request_v2 object, so full scans and metadata refresh are unaffected, and a (key_id, request_key) collision aborts only that targeted admission.
The census pins its two committed-authority reads; the unannotated ceiling is unchanged. store_contract.rs adds a test module, the six methods to its inventory, a replicated sidecar check and the sidecar import-plan name; the shared fixtures validate and remove the exact empty v125 sidecar before main's v122-v124 source rewind.
Whole-file pins only are refreshed; anchors, models, configurations and qualification identities are unchanged.
This is author correspondence, not independent review or execution evidence.

Claude (claude-opus-5-5, pipeline-v2 builder) reviewed PR #1405 (effort/pipeline-v2 T2) on 2026-11-08 against T1 dd22ccd21 and main 1d11f0cdf; author review pending independent check.
The targeted job keeps kind library_scan with generation library-targeted-v1 and priority 3 through the unchanged ENQUEUE_SQL/CLAIM_SQL, claim, binding, renewal and settlement paths.
Its probe-only admission is still one owned admission held through JoinWork; it only removes heavy-lane pressure schedules.
A refused targeted claim triggers read-only source-reader observation and an advisory sidecar waiting_on write, outside every modeled transition and holding no lock.
A targeted fence refusal yields with a positive not-before (250 ms), which maps to the same abstract YieldMs as the 5 s driver delay.
The targeted scan publishes through the same bound PublicationStore and insert_item_fenced.
Models, configurations and properties are unchanged; whole-file pins only are refreshed.
See CONTRACT.md and WAIT-MAP.md (T2 section).
This is source correspondence, not execution evidence.

Claude (claude-opus-5-5) reviewed PR #1406 (effort/pipeline-v2 T3) on 2026-11-08 against T2; author review pending independent check.
Contract v2 admission goes through the T1-reviewed enqueue_library_work_v2; request_key replay reads and queue_position writes are advisory; wait_ms is caller-side waiting on a local Notify with a bounded durable re-read.
An unreadable target completes its request as failed through the unchanged fenced complete_library_work path.
No modeled transition changes; whole-file pins only are refreshed.

Claude (claude-opus-5-5) reviewed PR #1407 (effort/pipeline-v2 T4) on 2026-11-08 against T3; author review pending independent check.
The creating-key status read joins the request record with its sidecar and projects running/queued and path_unreadable from existing durable fields; reads only, outside every modeled transition.
Whole-file pins only are refreshed.

Revised on 2026-11-08 for decision (a) on #1405 (#15516) after the independent check #15422.
Managed resource view v5 (SQLite v126, guarded Hiqlite upgrade from v4) drops the source_io requirement of library_scan jobs of generation library-targeted-v1; provider keys and every other kind are unchanged and existing reservations stay owned.
ApplyClaim's two-holder refusal over-approximates CLAIM_SQL's one-non-live-holder source-reader rule; the targeted job is outside that rule and the per-library scan:library fence (AcquireDomain/RefusalRelease/RefusalSettle) is its only serialiser against its own library's scan.
Changed anchors: claim_library no longer reads source-reader holders or writes waiting_on on a refused claim (a refused targeted claim leaves the job queued and writes nothing); process_library_requests clears waiting_on at pass start; the env fence refusal (Request::AcquireDomain path) writes full_scan:<library> and yields with not-before min(driver, now+250 ms).
Operation progress Admission (try-only) describes library-work-v1 only and StoreApply has no claim-refused outcome, so targeted-request progress is not proved.
Models, configurations and properties are unchanged.
Source correspondence, not execution evidence.

Rebound on 2026-11-08 after a doc-comment-only change to crates/plurxd/src/state.rs (the request record's waiting_on vocabulary no longer lists heavy_lane, decision (a) on #1405); no behaviour change.

Rebound on 2026-11-08 for the cancelled-request fix on #1407: library_work.rs request_record maps a cancelled waiter (and any non-pending, non-succeeded state) to status failed, with code cancelled for a cancellation, so the request record has only the four contract statuses; state.rs changes only a doc comment.
Read-side record mapping only: no queue, claim, domain, binding or publication change.

Revised on 2026-11-08 for Fable's #1405 re-review: claim_library and library_candidate_readiness call refresh_targeted_wait for a targeted candidate left queued by playback protection or a CLAIM_SQL refusal (provider two-holder cap), rewriting waiting_on to full_scan:<library> when its own fence lease is visibly live (lease_expiry_hint) and empty otherwise; env.rs AcquireDomain writes full_scan only when the fence lease is held, not on a coordination error.
Advisory sidecar writes and a local lease hint only; no claim, domain, binding or publication change.
The contract text now names the reachable refusals (playback protection, may_run_cluster_jobs, the provider cap, a lost race).
Reconciled 2026-11-09 by Codex for final pipeline-v2 security corrections: scan sidecars use the credential hash rather than reusable numeric API-key IDs; expected-file probes enforce lexical scope and no-follow checks before filesystem resolution; the Source fixture installs its existing arbitration prerequisite.
Selected queue claim, settlement, domain-fence and worker-driver transitions and all model/configuration bytes remain unchanged.
This source correspondence refresh is not test execution evidence.

Codex independently reviewed 6c5412d44 against 2ad533907 on 2026-11-09.
Whole-file drift adds Analysis digest-ID admission and tests only; mapped StorageDomainMapping and resolve_background_custody bodies remain byte-identical and unique.
Exact request/node/fence key and SQL authority/resource predicates remain unchanged; selected library/job semantics, model/configuration/fairness and prior receipts are unchanged.
This refresh records source correspondence only, not model execution, runtime repair or new liveness qualification.

Final shared-policy delta independently reviewed on 2026-11-09: normal analysis creation/reconciliation retain 64 bytes, legacy repair retains 128 bytes, and custody accepts the full persisted opaque-ID range.
Exact node/fence and SQL authority predicates remain unchanged.
StorageDomainMapping and resolve_background_custody remain unique and byte-identical; only the reviewed whole-file pin changes.
This correspondence refresh is not model execution or fleet acceptance.

Merge of main into E1c (2026-11-12): crates/plurxd/src/state.rs differs from main only by E1c's reviewed 2-line hunk (the route-view handle), which is identical to its diff against the E1c base; main's own state.rs change was reviewed on main.
No anchored region changes meaning; whole-file pins rebound.
D3a follow-up (2026-11-12): since the reviewed blob (f83e18808), crates/plurx-core/src/store/hiqlite.rs changes only in validation_duplicate_instance_id_transaction, which now passes its Store-method label to TimedClient::txn.
None of the anchored regions (the timeout constants, the txn definition, the timeout drop, the retention schema citation) changes; whole-file pins rebound.

Merge of main (cfe2c0107) into the E1c+D3a+D3t branch (2026-11-13): for hiqlite.rs, sqlite/mod.rs and state.rs the merged file differs from main by exactly the branch's own hunks (identical +/- lines to its diff against the merge base), which were reviewed at their rebinds; main's own changes to these files were reviewed on main.
Whole-file pins rebound.
Main merge follow-up (2026-11-13): hiqlite.rs changes only by adding the D3a label custody_retention_schema_version to main's two new custody-retention shape and marker reads; no anchored region changes.
Whole-file pins rebound.
Second main merge (2026-11-13, main e81ef87c4): state.rs differs from main by exactly this branch's reviewed hunks; main's #1546 change to state.rs was reviewed on main.
Whole-file pins rebound.

Codex integration of main c37058e23 on 2026-11-13: compared each drifted source file diff against main with D3b HEAD against merge base; added/removed lines are identical.
Main additions and reviewed D3 hunks are both preserved; mapped semantics, model and configuration bytes are unchanged.
Whole-file source pins only are rebound; this is source correspondence, not execution evidence.
PR #1552 source-correspondence refresh (2026-11-13): main.rs only places the image-only DvHelperIdentity enum variant and both dispatch arms behind the same Linux boundary as vodencode::dv_runtime, regrouping its unchanged no-op pre-dispatch arm.
Linux command behavior is unchanged.
The source-custody recovery startup and background worker-spawn anchors remain unique and byte-identical; no modeled authority, transition, fairness premise, model or configuration changes.
This whole-file hash rebind records scoped source review, not model execution or new qualification.

Codex integration of main c32d8197d on 2026-11-13 preserves both review appendices and the platform source pins by structural three-way merge.
D3 source hunks are unchanged; no model or configuration semantics change.
This records source correspondence, not test execution.
Shared DV/HDR correspondence review (2026-11-16, Codex): compared state.rs, main.rs and manager/construct.rs against effort/shared-dv-hdr 29b35e713.
Their only additions carry and serialize boot-measured Dolby Vision hardware encoder facts and initialize/store that vector.
The mapped admit_fragment try-only body, schedule_loop, background_work_loop and main worker spawn remain unchanged and uniquely anchored.
Selected-worker authority, cancellation, admission and fairness premises are unchanged; model/configuration bytes are unchanged.
Rebound four whole-file pins after this scoped source check; this is not the pending final adversarial review, unit execution or TLC qualification.
Merged-main correspondence refresh (2026-11-16): diffed state.rs, main.rs and transcode/manager/construct.rs against origin/main.
The only additions are the M3 boot-measured Dolby Vision hardware-reshape capability, its SystemInfo serialization and TranscodeManager initialization/builder field.
All durable-jobs authority anchors in state.rs/main.rs and operation-progress schedule_loop/background_work_loop/main worker-spawn/admit_fragment anchors remain unique and unchanged; no queue, claim, lease, cancellation, fairness or recovery ordering changed.
Model/configuration bytes are unchanged.
Whole-file source pins only; no formal execution or qualification is claimed.

Final M3 facade wiring follow-up (2026-11-16): against b74f9c952, state.rs changes only PeerActivityClient construction to pass the cluster directory, both at AppState construction and in the cfg(test) membership replacement hook.
The five durable-jobs authority anchors and two operation-progress worker/schedule anchors remain unique and unchanged.
This wires peer-activity routing/test setup; no durable job claim, lease, cancellation, fairness, or worker ordering semantics change.
Hash-only source correspondence; no formal execution or qualification claimed.
Compiler proof-depth correspondence refresh (2026-11-16): main.rs differs from reviewed f19c92964 only by an explanatory comment and recursion_limit=256.
Its recovery-backend startup and worker-spawn authority anchors remain unique and byte-identical.
The original reviewer recommended this bounded compiler proof-depth accommodation without changing the Source ownership graph.
No Rust control flow, durable-job claim/lease/cancellation, worker order, model or configuration semantics changed.
Hash-only source pin refresh; no formal execution or qualification claimed.

Codex scoped HDR playback ownership correspondence on 2026-11-17 at PR1727 source 19266fde08e2 against main e59cd50c69b1, with independent Sol source review: explicit Background producer requests preserve domain-only publication guards; observer policy enqueue is fenced before retirement and acknowledgement still precedes releasing held reads.
Custody activation is byte-identical.
Observer publication, scheduling/byte service and physical joins remain runtime obligations outside these finite models.
See CONTRACT.md; no model/configuration/fairness or historical qualification changes, and no new execution or refinement proof is claimed.
Integrated shared-DV/corrected intended-base809be33c correspondence: the explanatory recursion_limit256 is a compiler proof-depth accommodation.
Recovery-backend configuration remains unique after Source schema qualification and before producers, and background-worker spawn remains unique with no shutdown argument.
Explicit runtime drain and fatal-Raft-core exit change daemon shutdown outside these narrow claims.
OperationProgress requires a surviving worker and excludes general daemon shutdown; the10-second runtime and conditional30-second Store-close bounds are not modeled progress guarantees.
Preserve both parents prior scoped review provenance; this actual-main source rebind claims no new formal execution, shutdown liveness, physical cleanup or refinement proof.

Checkpoint-yield test-fixture correspondence reviewed on 2026-11-17 at 46f37f2fd809: background_jobs.rs production prefix before #[cfg(test)] pub(crate) mod tests is byte-identical to 4f9a8b228daa; only the checkpoint test yield due-time fixture changed.
All governed background-job anchor occurrence counts are unchanged.
Refreshes that whole-file source pin only; model/configuration/production behavior and prior review history are unchanged.
No new execution, qualification or refinement proof is claimed.

Codex scoped HDR playback ownership correspondence on 2026-11-17 at PR1727 source 19266fde08e2 against main e59cd50c69b1, with independent Sol source review: explicit Background producer requests preserve domain-only publication guards; observer policy enqueue is fenced before retirement and acknowledgement still precedes releasing held reads.
Custody activation is byte-identical.
Observer publication, scheduling/byte service and physical joins remain runtime obligations outside these finite models.
See CONTRACT.md; no model/configuration/fairness or historical qualification changes, and no new execution or refinement proof is claimed.
HDR integration with main1d350d82 on2026-11-18: retain every current-main item pin and added claim/predicate dependency.
The pinned custody activation and TranscodeManager producer items are byte-identical; HDR changes in those files occur outside the pinned items.
No item hash is refreshed.
Historical whole-file correspondence below remains dated review context, not current item-drift or execution evidence.
Model/configuration/fairness bytes and qualification identities remain unchanged.
Codex7c source review: core JobControl ownership delegates the same fresh authority and is now a tracked source dependency; raw-method visibility is restricted, retired query APIs do not affect modeled worker transitions.
No new model execution is claimed.

Claude (claude-opus-5-5) integration of effort/cluster-facade slices 4-7c with main 2218f207 on 2026-11-18: item pins re-recorded after review. membership.rs may_run_cluster_jobs, local_maintenance_active, local_node_is_committed_member, local_serving_role and local_node_is_committed_voter differ from main only by pub(super) visibility (anchors updated); access.rs JobControl forwards both ClusterJobAuthority methods to the manager's originals; main.rs run and spawn_background_loops only replace raw handles with facade capabilities (same fence subscription, typed job authority, backup source) and no worker spawn gains a shutdown argument.
Not execution evidence.

Claude (claude-opus-5-5) 7d on 2026-11-19: item pins for main.rs fn run and fn spawn_background_loops re-recorded after review.
The changes replace the raw replication/membership startup handles with ClusterParts and the clock adapter, and the raw loop spawns with facade delegates in the same order.
Source-custody recovery still precedes source producers, and background_work_loop is still spawned without a shutdown argument.
Not execution evidence.

Codex C3 source-only timing extraction review (2026-11-19): job lease, Store attempt and exact-release constants now delegate to cluster::timing with all86 deployed values verified equal by an independently compiled exact-base control (38bcf1409 versus09d4d9502).
Reviewed only4 operation-progress alias item changes and2 worker release dependency aliases.
Added explicit jobs/store module dependency pins so changing shared values cannot bypass drift checks.
No runtime algorithm, model, configuration or fairness change; this correspondence review is not a new TLC result.
Copy memory admission (PR 1893, claude/copy-memory-admission, 2026-11-23): background_work_loop_with_ready only adds the node's copy memory pool to the CopyAnalysisContext it hands the separately spawned copy-analysis task; the loop's polling, shutdown and spawn order are unchanged.
The gap fill's new memory wait runs inside that task, outside this selected-worker model, and ends on its phase's stop token, so it cannot block or delay the worker loop.
Model and configuration semantics are unchanged.

Current-main source lease integration refreshes three worker source pins.
Start retains the claim deadline, original heartbeat registration and renewal lock ordering.
Caller drop cancels work and leaves the original heartbeat in custody.
Worker finish still follows the logical controller join.
It requests exact source lease release after the handler join only when the strict native probes have positively joined.
An unresolved native probe leaves the lease to normal expiry and supplies no evidence of physical source closure.
Current main replaces the activation witness and Linux completion-ledger release with direct joined release and lease expiry.
These checks establish source correspondence for the selected logical worker only.
Physical Source closure, lease expiry timing and fresh model execution remain separate obligations. #1640 source correspondence review, 2026-11-19, compares the writer at current main 8a931e3152be5773e218bd54ac533e909f8e201f with candidate 37064b7b23e861f7383e15263318e2e7eb2de57f.
The row 27 arm pin includes the enclosing function and therefore sees the added post-loop SQLite close, sentinel removal and request receiver disconnect before the shutdown acknowledgment.
The transaction arm, serial receive loop, commit/rollback and publication-before-reply dependencies match the reviewed baseline.
StoreApply, StoreReply and detached completion after an ambiguous caller timeout still describe the selected transaction under the stable-backend premise.
Physical writer shutdown is outside that premise.

Independent source review agreed to rebind row 27.
This entry records source correspondence.

Preserved shared-DV/HDR parent review history: Astra (gpt-6-astra) reviewed PR1255 source drift at e5b4caf45: fragment admission remains try-only, library work remains independently polled, and modeled scheduler/worker shutdown behavior is unchanged.
The new cache-maintenance loop owns a separate shutdown token.
All four affected anchors remain unique; model and configuration semantics are unchanged.
This scoped source review is not execution evidence.

Construction correspondence reconciliation on 2026-10-26 against origin/main 087e836d369eb2b8f94ec1d0454ea6c157612df9: selected library candidate/claim, queue heartbeat, bind/complete, heartbeat join and local retirement paths are unchanged.
BackgroundJobStore adds separately kind-scoped text-caption methods; Hiqlite adds independent schema installation without changing the mapped transaction timeout. main.rs only declares the text-translation module at this boundary. admit_fragment remains try-only and retains its existing source-work helper.
Two-thread speech work shares the background-heavy gate, while one-thread read attestation uses ordinary speculative CPU admission; their competition is outside this selected-worker model and supplies no new fairness guarantee.
The obsolete unused queued-fragment wrapper is removed; speech qualification uses its own cancellable FIFO path.
This authored construction mapping refresh is not the pending final adversarial review, test execution or TLC qualification; model/configuration bytes, fairness premises and prior receipts retain their identities.

Final construction rustfmt refresh on 2026-10-26 changes only line wrapping in read_shared_captions trait/adapter arguments and module declaration ordering; mapped selected-worker behavior, anchors, model/configuration bytes and pending evidence boundaries are unchanged.

Independent final adversarial correspondence review on 2026-10-26 of the frozen completion/retarget delta atop be9ee45ae: shared queue changes add producer-node/preparation-incarnation predicates only for subtitle_translation_prepare/range and a legacy-defaulted subtitle range payload field.
Selected library_scan/metadata_refresh enqueue/claim, binding, renewal, cancellation, publication and cleanup behavior is unchanged.
The exact legacy-caption trigger migration and its shared-queue effects were inspected: only caption jobs for the same operation are cancelled; library kinds are excluded.
SQLite v117 and Hiqlite recognize the complete old shape before the transactional trigger replacement and reject unknown shapes.
Added store-contract module wiring is test-only.
New mapping dependencies pin the migration recognizer and replacement trigger so their isolation cannot drift silently.
This supersedes the earlier construction-only correspondence status for these changes; source hashes and unchanged anchors do not establish Rust test execution, TLC qualification, remote-worker liveness or new modeled caption guarantees.
Model/configuration/fairness bytes and historical receipts remain unchanged.

Independent bounded moving-playback correspondence review on 2026-10-26 atop 352137f764d8cf87d530352222d5948a77275d4f: Hiqlite only chains exact recognized caption extensions and SQLite adds caption migration118; selected library transaction/publication/timeout paths are unchanged.
The exact original0/retarget1/continuity2 recognizer and new continuity SQL were inspected.
Capture/retirement triggers select only subtitle_translation_range; demand revocation deletes only matching caption grant rows; the replacement mutation trigger retains the previously reviewed caption-only job effects.
New dependency anchors pin those isolation boundaries.
Selected library enqueue/claim/renewal/binding/settlement semantics, model/configuration bytes, fairness premises and historical receipts remain unchanged.
This is source correspondence, not runtime execution, TLC qualification, caption liveness proof or a refinement theorem.
Incoming main correspondence record: Codex reviewed HTTPS completion source f18c39e66954b71fcedcf8f463914f112498a518 against main 9bcfa9ca1f792d214122762981c84c85ba5b3e64 on 2026-10-25; the parent coordinator approved this scoped disposition.
Fragment enqueue receipt guards move before Existing only when fragment/analysis fields are present; ordinary selected library inputs omit those fields.
Claim replay, binding, renewal, cancellation, settlement and fenced publication remain unchanged.
Managed-schema bootstrap preserves the validated resource view and the QueueSql implementation is unchanged.
AppState adds a public HTTPS control field; main adds separate TLS listener ownership without changing the selected worker spawn or wait/lock order.
Tokio 1.53.1 and Hiqlite 0.14.0 remain pinned.
This refresh covers whole-file source correspondence only: general fragment admission, bootstrap/startup and public TLS lifecycle remain outside the selected library-worker models.
Model/configuration/toolchain bytes, exact anchors and rejection rules are unchanged; no new formal guarantee or execution evidence is claimed by this review.
See the scoped contract/wait-map notes.

Codex and the parent coordinator reviewed completion source 5eacfd4c6b83a6f036627a0bfb80c60d0d59cba9 on 2026-10-25.
Only identity-repair result classification changes in the shared publication file: the optional guarded annotation set-copy accepts zero-to-many rows, while complete-vector and all other exact-one checks remain.
Identity repair is outside the selected library-worker progress model and is not proved here. atomic_publication renewal, authority binding, wait/lock order, selected publication SQL/anchors and worker cancellation/settlement are unchanged.
Two whole-file pins are refreshed for source correspondence only.
Model/configuration/source-anchor/validator/scope bytes are unchanged; this adds no liveness, runtime, theorem, physical or qualification guarantee.

Integration of HTTPS 67b09d29c with main 167af4616 preserves the selected library-worker protocol.
Upstream adds three FEL trait/delegation methods outside the selected library scope and an off-boot VAAPI probe plus independent handoff-pruning loop; HTTPS retains fragment-only receipt fencing, publication result classification and TLS ownership.
The Store parent composes strict historical fixtures and source-backed inventory; formal_publication remains unchanged.
Only reviewed whole-file correspondence pins change; no model, configuration, exact anchor, validator or governed scope changes.
FEL, handoffs, identity repair, historical migrations and public TLS remain excluded; no new theorem or qualification is claimed.
The integration platform repair gates only extend_fragment_admission to Linux, matching its FEL-only consumers.
The selected admit_fragment body and try-only admission order are unchanged; row 41 is a whole-file correspondence refresh, not proof of the FEL extension.

Codex scoped source correspondence review on 2026-10-28 compares PR #1301 runtime source 7d2d4a9c777d42f6f3cb28db8e2a7d5be6f46a37 with main 77e9858277813456bb94e855ec62ed3e9fd65af8.
New title-only trait/delegation methods, local index-wait bookkeeping, stale-FEL selection and analysis publication do not change selected library_scan/metadata_refresh claim, binding, renewal, cancellation, settlement, insert_item_fenced or token/publication lock ordering.
The analysis publisher validates source/scanner/generation and invokes the existing title trigger with job_id NULL, matching no queue/waiter settlement rows; its title binding and probe JSON remain outside the selected models.
Formal-publication parent registration and selected examples are unchanged.
Only reviewed whole-file pins are refreshed; existing anchors, model/configuration/toolchain bytes, bounds, properties, scope and historical receipt identities are preserved.
This source review supplies no new execution, formal guarantee or qualification claim; fresh affected smoke receipts are separate.

Scoped author/source correspondence audit on 2026-10-28 compares immutable 24d1bad72bed328b6de9a568a3537f375f9c206f with runtime/test source d03c8abdf17dea7147e112a32fec274834151fca.

Codex agent /root/diagnose_core_failures authored the core fixture and membership SQL changes and performed this source audit; this is not an independent review of its own implementation.

Independent Codex agent coverage_review reviewed the implementation diff and this metadata disposition on 2026-10-28, finding no blockers.
That review ran no builds, tests or TLC checks and supplies no new qualification claim.
Whole-file hashes at the immutable base exactly match the previous pins; changed mapped-file hashes below identify the current source, and every retained exact anchor remains unique.
Membership repairs Hiqlite first-appearance parameter binding in maintenance lease consumption, heartbeat acknowledgment and status capability/active-session projection.
Exact node/claim/lease, maintenance and current-session predicates are preserved; values now bind to their intended predicates.
The mapped ClusterJobAuthority implementation and may_run_cluster_jobs body are byte-identical and still fail closed for local maintenance or unreadable/non-voter authority.
Membership lifecycle, status projection and maintenance drain are outside this selected library-worker progress model.
State adds only a cfg(test) backfill module declaration; mapped scheduler/worker bodies and token/publication wait and lock ordering are unchanged.
Four whole-file row pins are refreshed.
See WAIT-MAP.md for the scoped disposition.
No model, configuration, bounds, properties, fairness premises, toolchain, exact anchor, historical source-anchor snapshot, validator or scope changes are made.
This source-mapping consistency refresh supplies no new runtime evidence, TLC execution, refinement theorem, liveness guarantee, physical acceptance or qualification; earlier receipts retain only their recorded source identities.
Fresh affected smoke/full execution, when performed, is separate evidence.

Integration author audit 2026-10-29 against main66a33d723: retain its schema120/resource-admission mapping and exact anchors; combine the strict historical caption/managed rewind and test registrations, updating the Store parent/state whole-file pins.

Independent Codex coverage_review verified the combined pins, anchors, model inputs and ownership census with no findings; that review ran no builds, tests or TLC.
No new TLC or runtime qualification is claimed.

Scoped source correspondence review on 2026-10-29 compares main 66a33d723096ee931ce2e05e860f51f8f3671513 with incoming main 10f45ae5f2619ab3e807b5576bf6ffb39ade6e86 and the repair worktree. main.rs adds a read-only Sharing HostCapabilities command and separate sharing_host/sharing_network loops using the existing background shutdown token.
The mapped background_work_loop call, selected library scheduler/worker bodies and token/publication wait and lock order are unchanged.
Sharing host reconciliation and invitation-network lifecycle, including their child work and shutdown, remain outside this selected-worker model; this refresh does not prove their resource contention or liveness. subtitle_translation_schema.rs changes only a cfg(test) upgraded-version expectation from 119 to 120; its production recognizer and upgrade guards are unchanged.
Two whole-file row pins follow the inspected bytes, with retained exact anchors still unique.

Codex agent coverage_review inspected the source and authored this mapping refresh; parent and independent Codex diagnose_core_failures metadata review found no issues.
Model/configuration/toolchain bytes, bounds, fairness premises, properties, scope, validators and historical receipt/source-anchor identities are unchanged.
This review ran no builds, tests or TLC and supplies no new runtime, refinement, liveness or qualification evidence.

Scoped artifact-caption source review on 2026-10-28: managed v3/SQLite v121 removes the media-reader row only for the new closed subtitle_text_translate_artifact kind; legacy extraction-capable subtitle_text_translate stays conservative.
The worker reads pinned verified materialized input without extraction fallback, and explicit Retry reacquires before enqueue.
Exact v2 predecessor guards preserve active owners and reservations and refuse stale installers.
Selected library_scan/metadata_refresh resource/provider rows, binding, renewal, publication, settlement and physical admission remain unchanged.
Existing anchors and all model/configuration/property/bound/toolchain inputs remain unchanged.
New v3 view/guard anchors record runtime correspondence only; online upgrades and caption progress remain outside the selected models.
No new execution or qualification is claimed.

Integration source correspondence on 2026-10-29 retains both parent audits and exact v121/v3 anchors.
Current whole-file hashes identify the merged source; fixture/schema evolution and caption/runtime changes remain outside the selected finite library-worker models.
No model, configuration, property, fairness premise, scope, historical receipt or validator is changed, and this metadata reconciliation supplies no new execution or qualification.

Fixture-only integration audit on 2026-10-29 updates current upgrade assertions from SQLite120 to121 and counts both accepted text-translation job kinds before historical caption rewinds.
Exact managed v1/v2/v3 witnesses preserve strict schema/marker pairing, owned work and receipts; the selected formal_publication registration, production recognizer and finite library-worker protocol remain unchanged.
Whole-file pins track these test/fixture changes only; no new formal execution, theorem, liveness or qualification is claimed.

Additional incoming-parent source audit (historical source identities retained): Scoped review on 2026-10-29 against d5cd47353689c94cd896633f25d5d5dfc900f5f3: subtitle_translation_schema.rs changes only its historical-v115 migration test, expecting the current composed schema and verifying managed v2.
The exact original/retarget/continuity recognizer and all production migration SQL are unchanged.
SQLite historical fixtures now validate the exact empty v120 tail before their existing guarded rewind; unknown layouts, markers and retained work refuse before mutation.
The reviewed consistent-read census adds no runtime read and retains its unannotated ceiling.
Refresh the one caption-recognizer whole-file pin; selected library authority/progress behavior, models, configurations, historical anchors and qualification identities remain unchanged.
This source review supplies no execution evidence.

Scoped review on 2026-10-29 of the startup test listener seam: the test-only constructor retains a prebound socket through startup; non-test binding and the selected background_work_loop spawn/argument are unchanged.

Refresh only live Table44 correspondence.
No selected-worker scheduling, shutdown, model, configuration, anchor or historical qualification identity changes; this source review is not execution evidence.

Scoped lock correspondence review on 2026-10-29: the macOS-only Wasmtime runtime moves from49.0.2 to50.0.0 with its required Cranelift/internal dependencies, removing the upstream Mach receiver interrupt bug.
Default native traps and parser epoch/memory/stack/import restrictions remain.
Tokio1.53.1 and Hiqlite0.14.0 are unchanged; selected library-worker code, exact anchors, models/configurations/toolchain and historical qualification identities are unchanged.

Refresh only the Cargo.lock whole-file correspondence.
This is not formal execution or a new progress guarantee.

Scoped test correspondence review on 2026-10-29: the native executable fixture regression keeps four forkers and300 immediate fixture executions, but bounds their work to1200 actual fork/exec attempts with per-round synchronization, checks every outcome and joins all workers on failure.
The test-only pre_exec callback holds inherited descriptors briefly using async-signal-safe poll.
The production executable helper and selected background_work_loop spawn/argument are unchanged.

Refresh only live Table44 whole-file correspondence; historical anchors, models/configurations/toolchain and qualification identities remain unchanged.
This source review supplies no runtime or formal execution evidence.

Integration source review on 2026-10-29 combines explicit inherited native helper environment with main selected-stderr capture.
Existing ordinary callers retain their environment and cancellation/reap owner; new selected-stderr callers use the clean environment and same fully draining reader owner.
Selected library cancellation semantics and exact anchors remain unchanged.

Refresh only the live bounded.rs correspondence; no model, configuration, historical anchor, toolchain, execution or qualification identity is changed.

Local integration source correspondence on 2026-10-29 combines repair59c648db with main5ac9d8f25.
Both parent audits and exact anchors remain; live Cargo.lock/main.rs pins retain incoming macOS runtime and bounded test-only fork-stress changes.
Resolved Store-conformance and caption-schema fixture hashes follow their combined, stronger closed-tail/marker/data checks and the schema121/managed-v3 witness.
Selected formal-publication and library-worker bodies retain their exact anchors.
This metadata update changes no model, configuration, fairness premise, property, validator or historical qualification identity, and supplies no new runtime or TLC evidence.
The frozen59c measurement and the current integration candidate are separate source identities.

Scoped source correspondence review on 2026-11-01 (Claude, claude-opus-5-5) of PR #1339 against main df27550d1: state.rs adds only an AppState sharing_logs ring field and its constructor wiring; main.rs adds a sharing_diagnosis module declaration and a third filtered log BufferLayer in the subscriber.
Mapped scheduler/worker bodies, background_work_loop spawn/arguments, token/publication wait and lock order and every exact anchor are unchanged and unique.
Only the whole-file pins for those two sources are refreshed; model/configuration/toolchain bytes, bounds, properties, scope and historical receipts are unchanged.
This source review supplies no execution, TLC or qualification evidence.

Scoped author/source correspondence audit on 2026-11-01 for PR #1308 against main eb3229a65bf056e54b9f76ae9b1bcd78acbf72cc: main.rs adds boot-active HTTPS redirect-port validation and wraps only the public HTTP router after the separate HTTPS and Jellyfin listeners take the original router.
The selected background_work_loop spawn/argument and worker shutdown consumers are unchanged.
HTTP redirect startup, request handling and public listener latency remain outside the finite library-worker progress guarantee.

Refresh only live Table44 whole-file correspondence; exact anchors, model/configuration/toolchain bytes, properties, bounds, fairness premises, scope and historical receipts are unchanged.

Codex landing agent /root/triage_ready_prs authored this scoped source audit; it is not a second independent adversarial review or new execution, TLC or qualification evidence.

Scoped author/source correspondence audit on 2026-11-04 for PR1378 compares origin/main edf6d08faf549554b9892dee582406ff79af1c97 with runtime 88fa37663.
All five affected prior source fingerprints match that base.
The exact-owner lookup and public canonical identity helper add no claim, renewal, binding, commit, cancellation or settlement SQL change.
Cleanup now passes its exact Store context; startup and scheduler add verified-host-reboot replay outside the selected worker protocol.
New dependency pins identify custody integration, the reboot replay and its preparation helper (plus startup or the lookup where not already mapped), without granting them modeled actions or physical-stop authority.
Physical termination, durable filesystem publication, Store-context isolation, aborted-activation reconciliation and same-boot recovery liveness remain runtime obligations outside these models.
Existing anchors, model/configuration/toolchain bytes, properties, bounds, fairness and historical receipts are unchanged.
This author participated in implementation; the audit is not an independent review, execution receipt, qualification or refinement theorem.
See the dated formal contract/wait-map audit and PR review.

Claude (claude-opus-5-5) reviewed main ce11e8fd2's authority-source drift on 2026-11-08; author review pending independent check. background_jobs.rs changes only a cfg(test) fixture (the lost-claim acknowledgement test settles joined source custody first); main.rs spawns a read-only, cancellable worker-capacity cache loop beside the existing background loops; produce.rs adds a tracing target to one warning.
No selected claim, binding, renewal, settlement, publication, wait or lock path changes; whole-file pins only are refreshed.

Claude (claude-opus-5-5, pipeline-v2 builder) authored scoped source correspondence on 2026-11-08 for PR #1404 (effort/pipeline-v2 T1) against main 1d11f0cdf. background_jobs.rs adds six trait methods that delegate to the new scan_request_v2 module; background_jobs_library.rs routes enqueue through enqueue_with, which validates an optional contract-v2 seed, refuses it for anything but Targeted input and adds it to the enqueue command body; ENQUEUE_SQL and the library_scan/metadata_refresh claim, binding, renewal, cancellation, settlement and insert_item_fenced paths are unchanged.
The sidecar installs as an independent extension at SQLite v125 and after dispatch turns on Hiqlite (shape and marker verified); its admission trigger writes only when the enqueue command carries a scan_request_v2 object, so full scans and metadata refresh are unaffected, and a (key_id, request_key) collision aborts only that targeted admission.
The census pins its two committed-authority reads; the unannotated ceiling is unchanged. store_contract.rs adds a test module, the six methods to its inventory, a replicated sidecar check and the sidecar import-plan name; the shared fixtures validate and remove the exact empty v125 sidecar before main's v122-v124 source rewind.
Whole-file pins only are refreshed; anchors, models, configurations and qualification identities are unchanged.
This is author correspondence, not independent review or execution evidence.

Claude (claude-opus-5-5, pipeline-v2 builder) reviewed PR #1405 (effort/pipeline-v2 T2) on 2026-11-08 against T1 dd22ccd21 and main 1d11f0cdf; author review pending independent check.
The targeted job keeps kind library_scan with generation library-targeted-v1 and priority 3 through the unchanged ENQUEUE_SQL/CLAIM_SQL, claim, binding, renewal and settlement paths.
Its probe-only admission is still one owned admission held through JoinWork; it only removes heavy-lane pressure schedules.
A refused targeted claim triggers read-only source-reader observation and an advisory sidecar waiting_on write, outside every modeled transition and holding no lock.
A targeted fence refusal yields with a positive not-before (250 ms), which maps to the same abstract YieldMs as the 5 s driver delay.
The targeted scan publishes through the same bound PublicationStore and insert_item_fenced.
Models, configurations and properties are unchanged; whole-file pins only are refreshed.
See CONTRACT.md and WAIT-MAP.md (T2 section).
This is source correspondence, not execution evidence.

Claude (claude-opus-5-5) reviewed PR #1406 (effort/pipeline-v2 T3) on 2026-11-08 against T2; author review pending independent check.
Contract v2 admission goes through the T1-reviewed enqueue_library_work_v2; request_key replay reads and queue_position writes are advisory; wait_ms is caller-side waiting on a local Notify with a bounded durable re-read.
An unreadable target completes its request as failed through the unchanged fenced complete_library_work path.
No modeled transition changes; whole-file pins only are refreshed.

Claude (claude-opus-5-5) reviewed PR #1407 (effort/pipeline-v2 T4) on 2026-11-08 against T3; author review pending independent check.
The creating-key status read joins the request record with its sidecar and projects running/queued and path_unreadable from existing durable fields; reads only, outside every modeled transition.
Whole-file pins only are refreshed.

Revised on 2026-11-08 for decision (a) on #1405 (#15516) after the independent check #15422.
Managed resource view v5 (SQLite v126, guarded Hiqlite upgrade from v4) drops the source_io requirement of library_scan jobs of generation library-targeted-v1; provider keys and every other kind are unchanged and existing reservations stay owned.
ApplyClaim's two-holder refusal over-approximates CLAIM_SQL's one-non-live-holder source-reader rule; the targeted job is outside that rule and the per-library scan:library fence (AcquireDomain/RefusalRelease/RefusalSettle) is its only serialiser against its own library's scan.
Changed anchors: claim_library no longer reads source-reader holders or writes waiting_on on a refused claim (a refused targeted claim leaves the job queued and writes nothing); process_library_requests clears waiting_on at pass start; the env fence refusal (Request::AcquireDomain path) writes full_scan:<library> and yields with not-before min(driver, now+250 ms).
Operation progress Admission (try-only) describes library-work-v1 only and StoreApply has no claim-refused outcome, so targeted-request progress is not proved.
Models, configurations and properties are unchanged.
Source correspondence, not execution evidence.

Rebound on 2026-11-08 after a doc-comment-only change to crates/plurxd/src/state.rs (the request record's waiting_on vocabulary no longer lists heavy_lane, decision (a) on #1405); no behaviour change.

Rebound on 2026-11-08 for the cancelled-request fix on #1407: library_work.rs request_record maps a cancelled waiter (and any non-pending, non-succeeded state) to status failed, with code cancelled for a cancellation, so the request record has only the four contract statuses; state.rs changes only a doc comment.
Read-side record mapping only: no queue, claim, domain, binding or publication change.

Revised on 2026-11-08 for Fable's #1405 re-review: claim_library and library_candidate_readiness call refresh_targeted_wait for a targeted candidate left queued by playback protection or a CLAIM_SQL refusal (provider two-holder cap), rewriting waiting_on to full_scan:<library> when its own fence lease is visibly live (lease_expiry_hint) and empty otherwise; env.rs AcquireDomain writes full_scan only when the fence lease is held, not on a coordination error.
Advisory sidecar writes and a local lease hint only; no claim, domain, binding or publication change.
The contract text now names the reachable refusals (playback protection, may_run_cluster_jobs, the provider cap, a lost race).
Reconciled 2026-11-09 by Codex for final pipeline-v2 security corrections: scan sidecars use the credential hash rather than reusable numeric API-key IDs; expected-file probes enforce lexical scope and no-follow checks before filesystem resolution; the Source fixture installs its existing arbitration prerequisite.
Selected queue claim, settlement, domain-fence and worker-driver transitions and all model/configuration bytes remain unchanged.
This source correspondence refresh is not test execution evidence.

Codex independently reviewed 6c5412d44 against 2ad533907 on 2026-11-09.
Whole-file drift adds Analysis digest-ID admission and tests only; mapped StorageDomainMapping and resolve_background_custody bodies remain byte-identical and unique.
Exact request/node/fence key and SQL authority/resource predicates remain unchanged; selected library/job semantics, model/configuration/fairness and prior receipts are unchanged.
This refresh records source correspondence only, not model execution, runtime repair or new liveness qualification.

Final shared-policy delta independently reviewed on 2026-11-09: normal analysis creation/reconciliation retain 64 bytes, legacy repair retains 128 bytes, and custody accepts the full persisted opaque-ID range.
Exact node/fence and SQL authority predicates remain unchanged.
StorageDomainMapping and resolve_background_custody remain unique and byte-identical; only the reviewed whole-file pin changes.
This correspondence refresh is not model execution or fleet acceptance.

Merge of main into E1c (2026-11-12): crates/plurxd/src/state.rs differs from main only by E1c's reviewed 2-line hunk (the route-view handle), which is identical to its diff against the E1c base; main's own state.rs change was reviewed on main.
No anchored region changes meaning; whole-file pins rebound.
D3a follow-up (2026-11-12): since the reviewed blob (f83e18808), crates/plurx-core/src/store/hiqlite.rs changes only in validation_duplicate_instance_id_transaction, which now passes its Store-method label to TimedClient::txn.
None of the anchored regions (the timeout constants, the txn definition, the timeout drop, the retention schema citation) changes; whole-file pins rebound.

Merge of main (cfe2c0107) into the E1c+D3a+D3t branch (2026-11-13): for hiqlite.rs, sqlite/mod.rs and state.rs the merged file differs from main by exactly the branch's own hunks (identical +/- lines to its diff against the merge base), which were reviewed at their rebinds; main's own changes to these files were reviewed on main.
Whole-file pins rebound.
Main merge follow-up (2026-11-13): hiqlite.rs changes only by adding the D3a label custody_retention_schema_version to main's two new custody-retention shape and marker reads; no anchored region changes.
Whole-file pins rebound.
Second main merge (2026-11-13, main e81ef87c4): state.rs differs from main by exactly this branch's reviewed hunks; main's #1546 change to state.rs was reviewed on main.
Whole-file pins rebound.

Codex integration of main c37058e23 on 2026-11-13: compared each drifted source file diff against main with D3b HEAD against merge base; added/removed lines are identical.
Main additions and reviewed D3 hunks are both preserved; mapped semantics, model and configuration bytes are unchanged.
Whole-file source pins only are rebound; this is source correspondence, not execution evidence.
PR #1552 source-correspondence refresh (2026-11-13): main.rs only places the image-only DvHelperIdentity enum variant and both dispatch arms behind the same Linux boundary as vodencode::dv_runtime, regrouping its unchanged no-op pre-dispatch arm.
Linux command behavior is unchanged.
The source-custody recovery startup and background worker-spawn anchors remain unique and byte-identical; no modeled authority, transition, fairness premise, model or configuration changes.
This whole-file hash rebind records scoped source review, not model execution or new qualification.

Codex integration of main c32d8197d on 2026-11-13 preserves both review appendices and the platform source pins by structural three-way merge.
D3 source hunks are unchanged; no model or configuration semantics change.
This records source correspondence, not test execution.
Shared DV/HDR correspondence review (2026-11-16, Codex): compared state.rs, main.rs and manager/construct.rs against effort/shared-dv-hdr 29b35e713.
Their only additions carry and serialize boot-measured Dolby Vision hardware encoder facts and initialize/store that vector.
The mapped admit_fragment try-only body, schedule_loop, background_work_loop and main worker spawn remain unchanged and uniquely anchored.
Selected-worker authority, cancellation, admission and fairness premises are unchanged; model/configuration bytes are unchanged.
Rebound four whole-file pins after this scoped source check; this is not the pending final adversarial review, unit execution or TLC qualification.
Merged-main correspondence refresh (2026-11-16): diffed state.rs, main.rs and transcode/manager/construct.rs against origin/main.
The only additions are the M3 boot-measured Dolby Vision hardware-reshape capability, its SystemInfo serialization and TranscodeManager initialization/builder field.
All durable-jobs authority anchors in state.rs/main.rs and operation-progress schedule_loop/background_work_loop/main worker-spawn/admit_fragment anchors remain unique and unchanged; no queue, claim, lease, cancellation, fairness or recovery ordering changed.
Model/configuration bytes are unchanged.
Whole-file source pins only; no formal execution or qualification is claimed.

Final M3 facade wiring follow-up (2026-11-16): against b74f9c952, state.rs changes only PeerActivityClient construction to pass the cluster directory, both at AppState construction and in the cfg(test) membership replacement hook.
The five durable-jobs authority anchors and two operation-progress worker/schedule anchors remain unique and unchanged.
This wires peer-activity routing/test setup; no durable job claim, lease, cancellation, fairness, or worker ordering semantics change.
Hash-only source correspondence; no formal execution or qualification claimed.
Compiler proof-depth correspondence refresh (2026-11-16): main.rs differs from reviewed f19c92964 only by an explanatory comment and recursion_limit=256.
Its recovery-backend startup and worker-spawn authority anchors remain unique and byte-identical.
The original reviewer recommended this bounded compiler proof-depth accommodation without changing the Source ownership graph.
No Rust control flow, durable-job claim/lease/cancellation, worker order, model or configuration semantics changed.
Hash-only source pin refresh; no formal execution or qualification claimed.

Codex scoped HDR playback ownership correspondence on 2026-11-17 at PR1727 source 19266fde08e2 against main e59cd50c69b1, with independent Sol source review: explicit Background producer requests preserve domain-only publication guards; observer policy enqueue is fenced before retirement and acknowledgement still precedes releasing held reads.
Custody activation is byte-identical.
Observer publication, scheduling/byte service and physical joins remain runtime obligations outside these finite models.
See CONTRACT.md; no model/configuration/fairness or historical qualification changes, and no new execution or refinement proof is claimed.
Integrated shared-DV/corrected intended-base809be33c correspondence: the explanatory recursion_limit256 is a compiler proof-depth accommodation.
Recovery-backend configuration remains unique after Source schema qualification and before producers, and background-worker spawn remains unique with no shutdown argument.
Explicit runtime drain and fatal-Raft-core exit change daemon shutdown outside these narrow claims.
OperationProgress requires a surviving worker and excludes general daemon shutdown; the10-second runtime and conditional30-second Store-close bounds are not modeled progress guarantees.
Preserve both parents prior scoped review provenance; this actual-main source rebind claims no new formal execution, shutdown liveness, physical cleanup or refinement proof.

Checkpoint-yield test-fixture correspondence reviewed on 2026-11-17 at 46f37f2fd809: background_jobs.rs production prefix before #[cfg(test)] pub(crate) mod tests is byte-identical to 4f9a8b228daa; only the checkpoint test yield due-time fixture changed.
All governed background-job anchor occurrence counts are unchanged.
Refreshes that whole-file source pin only; model/configuration/production behavior and prior review history are unchanged.
No new execution, qualification or refinement proof is claimed.

Codex scoped HDR playback ownership correspondence on 2026-11-17 at PR1727 source 19266fde08e2 against main e59cd50c69b1, with independent Sol source review: explicit Background producer requests preserve domain-only publication guards; observer policy enqueue is fenced before retirement and acknowledgement still precedes releasing held reads.
Custody activation is byte-identical.
Observer publication, scheduling/byte service and physical joins remain runtime obligations outside these finite models.
See CONTRACT.md; no model/configuration/fairness or historical qualification changes, and no new execution or refinement proof is claimed.
HDR integration with main1d350d82 on2026-11-18: retain every current-main item pin and added claim/predicate dependency.
The pinned custody activation and TranscodeManager producer items are byte-identical; HDR changes in those files occur outside the pinned items.
No item hash is refreshed.
Historical whole-file correspondence below remains dated review context, not current item-drift or execution evidence.
Model/configuration/fairness bytes and qualification identities remain unchanged.
Codex7c source review: core JobControl ownership delegates the same fresh authority and is now a tracked source dependency; raw-method visibility is restricted, retired query APIs do not affect modeled worker transitions.
No new model execution is claimed.

Claude (claude-opus-5-5) integration of effort/cluster-facade slices 4-7c with main 2218f207 on 2026-11-18: item pins re-recorded after review. membership.rs may_run_cluster_jobs, local_maintenance_active, local_node_is_committed_member, local_serving_role and local_node_is_committed_voter differ from main only by pub(super) visibility (anchors updated); access.rs JobControl forwards both ClusterJobAuthority methods to the manager's originals; main.rs run and spawn_background_loops only replace raw handles with facade capabilities (same fence subscription, typed job authority, backup source) and no worker spawn gains a shutdown argument.
Not execution evidence.

Claude (claude-opus-5-5) 7d on 2026-11-19: item pins for main.rs fn run and fn spawn_background_loops re-recorded after review.
The changes replace the raw replication/membership startup handles with ClusterParts and the clock adapter, and the raw loop spawns with facade delegates in the same order.
Source-custody recovery still precedes source producers, and background_work_loop is still spawned without a shutdown argument.
Not execution evidence.

Codex C3 source-only timing extraction review (2026-11-19): job lease, Store attempt and exact-release constants now delegate to cluster::timing with all86 deployed values verified equal by an independently compiled exact-base control (38bcf1409 versus09d4d9502).
Reviewed only4 operation-progress alias item changes and2 worker release dependency aliases.
Added explicit jobs/store module dependency pins so changing shared values cannot bypass drift checks.
No runtime algorithm, model, configuration or fairness change; this correspondence review is not a new TLC result.
Copy memory admission (PR 1893, claude/copy-memory-admission, 2026-11-23): background_work_loop_with_ready only adds the node's copy memory pool to the CopyAnalysisContext it hands the separately spawned copy-analysis task; the loop's polling, shutdown and spawn order are unchanged.
The gap fill's new memory wait runs inside that task, outside this selected-worker model, and ends on its phase's stop token, so it cannot block or delay the worker loop.
Model and configuration semantics are unchanged. #1640 source correspondence review, 2026-11-19, compares the writer at current main 8a931e3152be5773e218bd54ac533e909f8e201f with candidate 37064b7b23e861f7383e15263318e2e7eb2de57f.
The row 27 arm pin includes the enclosing function and therefore sees the added post-loop SQLite close, sentinel removal and request receiver disconnect before the shutdown acknowledgment.
The transaction arm, serial receive loop, commit/rollback and publication-before-reply dependencies match the reviewed baseline.
StoreApply, StoreReply and detached completion after an ambiguous caller timeout still describe the selected transaction under the stable-backend premise.
Physical writer shutdown is outside that premise.

Independent source review agreed to rebind row 27.
This entry records source correspondence.
PR #2052 source review at 7341213d1: removing the startup storage measurement retires only the separate probe_storage task.
The mapped background_work_loop still starts in the same position with only its existing transcode argument.
The selected worker's polling, shutdown and relative launch order are unchanged.

Merge of main into effort/shared-dv-hdr, 2026-11-29 (coordinator E-1AD4A8E48B): row 44 pins the whole of spawn_background_loops, which both sides changed.
The effort side removed only the detached start-up probe_storage task (#2052); main added only the detached superseded_reconcile_loop task with its own background_shutdown token (#1991).
The mapped background_work_loop call, its single transcode argument, its lack of a shutdown argument and the relative order of the modeled worker loops are unchanged by either, so the model's correspondence holds and only the item digest is rebound for the combined body.

Merge of main 539aa8e56 into effort/shared-dv-hdr for promotion, 2026-11-29 (coordinator E-1AD4A8E48B): both sides' review notes are kept; item pins touched by both sides are rebound to the combined bodies by check-formal item-pins --write after checking that the mapped calls and the modeled order are unchanged.

2026-11-30 split TrueHD source review at 0044a1ce2: only SplitTrueHdPrepare is added to the artifact execution kind boundary.
The background loop spawns its separate one-at-a-time worker under the existing fragment admission check and includes its accepted claims in the idle wake observation.
The selected scan, metadata and publication paths keep their respective authority and wait logic.
The new worker and contention between workers remain outside the selected progress configurations.
Source review of playback PR #2145 on 22e36604b against ebd3d865a.
The existing library_scan and metadata_refresh cases still require cluster authority.
The new dv_levels_scan is a catalogue write and joins the same false arm of permits_artifact_execution.
The selected progress configurations retain their original scope.

Claude (Opus 5.5) reviewed the PR2335 source drift in background_work_loop_with_ready: the only change removes the retired playback.vod_index_cluster_cache read from the fragment dispatch condition, so the cluster index worker is dispatched whenever this node may build and is not already working.
The analysis pause is still enforced at the claim; scheduler, wake and shutdown behaviour are unchanged.
This scoped source review is not execution evidence or a refinement theorem.

Claude (Opus 5.5) reviewed the PR2419 source drift in permits_artifact_execution: the new audio_equivalence_scan kind is a catalogue write (a fenced graft onto files.probe_json) and gets its own false arm, so it never permits artifact execution; every existing arm is unchanged.
The selected progress configurations retain their original scope.
This scoped source review is not execution evidence or a refinement theorem.

Claude (Opus 5.6) reviewed the PR2684 source drift in record_candidates (E-D92D1C5E0C): the only change removes a short synchronous mutex push of the changed file id into ScanProgress after publication.
No await, lock or resource is added; the per-file order of stat, probe, placement and Store calls, the cancellation checks and the fenced publication are unchanged.
The selected progress configurations retain their original scope.
This scoped source review is not execution evidence or a refinement theorem.

Claude (Opus 5.6) reviewed the PR2841 source drift in background_work_loop_with_ready: the spawned soundtrack preparation pass now waits in the shared heavy-gate FIFO instead of trying once.
It holds no claim, lease or resource while waiting and is a competitor outside this model; the selected library worker's try-only admission, claim, renewal, waits, settlement and shutdown are unchanged.

Claude (Opus 5.6) reviewed the reader-turn source drift (E-FEC6AF02B6) in claim_with_resolution: after a refused claim of a kind other than library_scan and metadata_refresh, one best-effort Store call records that the job waits for a reader, and its error is only logged.
The selected library and metadata claims skip that call, so their claim, reconciliation, waits, deadline and result are unchanged.
This scoped source review is not execution evidence or a refinement theorem.

Claude (Opus 5.5) reviewed the owner-directed 2026-12-19 drift in rows 30 and 31: permits_artifact_execution keeps every arm and only its comment now says it names immutable-result kinds; the learner branch of MembershipManager::may_execute_job now asks the new permits_learner_execution, which is permits_artifact_execution minus the AI subtitle kinds, so a committed learner no longer executes subtitle transcription, translation or their model operations.
Voter authority, maintenance, removal and committed-membership checks are unchanged, and the artifact-only claim interface still accepts every immutable kind.
The selected progress configurations retain their original scope.
This scoped source review is not execution evidence or a refinement theorem. #2820 source drift in background_work_loop_with_ready: the queued-output drain moves out of the preparation loop into its own loop in the same join.
It holds no claim, lease or admission.
The libraries, fragments and subtitles loops are unchanged.
Copy and encoded output claims now wait in the existing heavy-lane FIFO instead of trying once.
Selected library work still takes try-only admission through admit_fragment, so a waiting output is one more reason that try can fail; available physical admission stays an explicit premise and no fairness is claimed.
This scoped source review is not execution evidence or a refinement theorem.

2026-12-30 merge with main: the merged loop holds this change and the soundtrack turn of #2841, which share no claim, lease or wait, and an encoded output that has the lane asks companion pictures aside as other gate holders do.
The selected library worker is unchanged.
This scoped source review is not execution evidence or a refinement theorem.
