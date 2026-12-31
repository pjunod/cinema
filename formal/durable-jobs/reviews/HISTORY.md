# Reviews recorded before 2026-12-31

This is the text of the `review_basis` field that `mapping.json` carried until
2026-12-31, word for word and in its original order. That order is not by date,
and some passages repeat because merges kept both sides. Only the line breaks
are new: one sentence per line, with a blank line where a review appears to
begin. Do not add to this file. A new review is its own file:
see [How to record a review](../../README.md#how-to-record-a-review).

<!-- review_basis starts -->

E-043F4849A2 merge of main a2b07072ab.
Main added a pass that settles queued jobs waiting for a removed node, and a retry guard for them; this branch adds the v181 trigger below.
Each acts only on a job still in the state it names, so a job settled by one no longer matches the other.
Neither touches a running claim, except that the trigger may move a build without waiters to cancelling.
Both conclusions stand and the model is unchanged.

E-043F4849A2, v181.
Reviewed MIGRATIONS: one appended step.
Its trigger acts when an analysis request goes from submitted to ready.
It settles that request's own waiter on a queued or running fragment_index_build job, unmaps that finished target's projection row and, when no open waiter is left, moves a queued job to succeeded.
A running build without waiters moves to cancelling, the same transition cancel_waiter makes, and its owner settles it as before.
It names no other kind, so the selected library job is untouched.
The model covers a library job and leaves out the waiter table and payload-specific queue rules, so it is unchanged.
This is a source review, not execution evidence.

E-26E588CD7F merge of main (#3238).
Main changed how scans place requests and this branch added the read-only files_viewers_wait_for; neither touches what the other does, so both conclusions stand and the model is unchanged.

E-04ECB2831F.
Reviewed process_library_requests and run_targeted.
Each grouped request now carries its series hint to its own canonical files.
Placement and ID selection stay inside the existing scan call.
The same publisher fences writes, file reports precede completion, and failed placements still gate removal.

E-FEC6AF02B6 merge of main (#2980) into #3178.
The shared adapter now holds both reviewed changes, in different methods: the queue maintenance write that takes its due rows by key, and the reader-turn methods renew_analysis_coordination and analysis_phase_turn_is_over.
Neither reads or writes what the other does, so both earlier conclusions stand and the model is unchanged.
The #2805 subtitle quota and learner policy leave the two #3178 reader methods unchanged.
Neither method admits subtitle jobs or assigns work to learners.

E-E1EE59CACC.
BackgroundJobStore and its shared adapter gain want_reader_for_analysis_coordination, which passes a copy coordination claim to reader_turns and writes only a reader want, never a job, waiter, lease or resource row.
The claim predicate's reader-turn condition gains one more reason to refuse: output preparation without live demand waits while a viewer's start wants the same reader.
A claim can only become rarer, and claim fences, lease terms, settlement and resource acquisition are unchanged.
Reader turns are outside the model, so no change to the model.

E-FEC6AF02B6 index queue search.
BackgroundJobStore::jobs_waiting_for_reader and its shared adapter gain `after`, a cursor for each full reader key, and WAITING_JOBS_PER_KEY goes from 8 to 128.
The query remains a read: it filters the same queued jobs on the same wanted keys, but orders each key's jobs from its cursor and round to the ones before it, so successive calls reach a whole queue instead of its oldest rows.
The cursor is process memory held by the caller; it is not stored, grants nothing, and losing it only restarts the search at the oldest job.
A caller still records a want only through the unchanged want_reader_for_jobs, and a claim still passes the unchanged claim statement.
No job, waiter, token, fence, lease, reservation or lifecycle transition changes.
No change to the model or configurations.
This scoped source review is not execution evidence or a refinement theorem.

E-0B34F3F79D.
BackgroundJobStore and its shared adapter gain offer_library_work, which passes a targeted library request and a repeat interval to the existing admission.
ENQUEUE_SQL gains one branch in the request stage: with that interval present, the request id is replaced by the id of an equivalent request (same library and digest) that is pending on a queued or running job, or that succeeded or failed and was created within the interval.
The substituted id then takes the unchanged prior-job path and answers existing; with no match the caller's id is admitted as before.
This is the shape already reviewed for scheduled full scans, plus the bounded terminal case.
It writes nothing of its own and changes no job, waiter, token, fence, lease, reservation or lifecycle transition; other admissions do not set the field and are unchanged.
Merged with the read-only dv_refit_title method added on main, which touches no queue state.
No change to the model or configurations.
This scoped source review is not execution evidence or a refinement theorem.

E-7C1CCB6AAD.
The BackgroundJobStore trait and QueueSql adapter now take a closed soundtrack proof type.
Reviewed the node lookup, job kind in the commit and reconciliation predicates, unchanged claim, resource, file and waiter fences, and distinct result tags.
Neither proof type grants catalogue publication.
No change to the model.

E-C93C62BED1 admission split.
The runtime JobFence now lives in plurxd-admission.
Its checkpoint adapter stays with the daemon.
Token checks and durable transitions are unchanged.
This source review records no new execution evidence.
Author/source correspondence covers 97 unique anchors against the integrated source contract.

Independent Fable 5.1 implementation review t_9e6136d9 completed on 88f73b08c with CHANGES_REQUESTED F1/F2.
Coordinator fixes narrow the recovery placeholder claim and correct the extraction-test regex; review disposition and qualification receipts are maintained with PR1241.
The review itself is not runtime evidence or a refinement theorem.
Astra (gpt-6-astra) reviewed PR1255 source drift at e5b4caf45: budget registration, fragment-index pins and capacity checks preserve selected library bind-before-work and fenced publication.
Budgeted artifact uploads preserve domain-only producer publication classification.
All seven affected anchors remain unique; model and configuration semantics are unchanged.
This scoped source review is not execution evidence or a refinement theorem.

Codex reviewed the DV-title integration at 4b359f7923c47a1e8715e826a9b6581a08f60e05 against 1f30b4791476acb5d290c2f8e6ed38d07051f31d; all six drifted files matched the previously recorded hashes at that base.
The selected library_scan/metadata_refresh claim CAS, stable binding, exact renewal/cancellation, fence/revision counters, reservation/receipt transitions and insert_item_fenced transaction guards are unchanged.
New enqueue/claim predicates apply only to dv_title_scan.
Added title SQL triggers and schema installation were reviewed for isolation: title job/waiter invalidation is kind-scoped, ordinary file publication creates or invalidates title demand within its existing transaction, and title publication has its own kind guard.
New dependency anchors record that isolation and existing runtime-example definitions, not modeled DV guarantees.
Title source generations, JSON attachment, scheduling/preemption, replay/retry and publication through publish_dv_title_job are outside this finite model.
See CONTRACT.md for the scoped review; no model/config changes or new execution/qualification evidence are claimed.

Construction correspondence reconciliation on 2026-10-26 against origin/main 087e836d369eb2b8f94ec1d0454ea6c157612df9: the selected library_scan/metadata_refresh claim CAS, binding, renewal, cancellation, token/fence and insert_item_fenced publication guards retain their base behavior.
New text subtitle jobs add kind-scoped admission and payload validation; selected library kinds still require domain binding.
Caption read leases and text slices install independent schema extensions; the ordinary Hiqlite timeout and SQLite publication transaction boundaries are unchanged.
JobFence adds text-slice publication/progress methods without changing selected library completion or token retirement.
The store-contract change adds a separate text-translation test module.
Speech audio ordinals, transcription/translation tasks, text-model qualification, caption read retention and source attestation are outside this model.
Exact existing anchors remain unique.
This authored construction mapping refresh is not the pending final adversarial review, test execution, TLC qualification or a refinement theorem; model/configuration bytes and prior receipts retain their identities.

Final construction rustfmt refresh on 2026-10-26 changes only line wrapping in read_shared_captions trait/adapter arguments and module declaration ordering; mapped selected-worker behavior, anchors, model/configuration bytes and pending evidence boundaries are unchanged.

Independent final adversarial correspondence review on 2026-10-26 of the frozen completion/retarget delta atop be9ee45ae: shared queue changes add producer-node/preparation-incarnation predicates only for subtitle_translation_prepare/range and a legacy-defaulted subtitle range payload field.
Selected library_scan/metadata_refresh enqueue/claim, binding, renewal, cancellation, publication and cleanup behavior is unchanged.
The exact legacy-caption trigger migration and its shared-queue effects were inspected: only caption jobs for the same operation are cancelled; library kinds are excluded.
SQLite v117 and Hiqlite recognize the complete old shape before the transactional trigger replacement and reject unknown shapes.
Added store-contract module wiring is test-only.
New mapping dependencies pin the migration recognizer and replacement trigger so their isolation cannot drift silently.
This supersedes the earlier construction-only correspondence status for these changes; source hashes and unchanged anchors do not establish Rust test execution, TLC qualification, remote-worker liveness or new modeled caption guarantees.
Model/configuration/fairness bytes and historical receipts remain unchanged.

Independent bounded formatter correspondence on 2026-10-26: store_contract.rs only moves the unchanged cfg(feature = hiqlite-contract-tests)/path/module block for subtitle_translation_upgrade into lexical module order.
Rust module declarations retain the same visibility, feature condition and source path; selected formal-publication fixtures and all model/configuration semantics remain unchanged.
Only that inspected dependency hash is rebound; this records no test or TLC execution.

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
The identity-repair result classifier now permits zero-to-many rows only for its existing guarded annotation set-copy, requires the complete result vector, and keeps every other mutation/guard/postcondition/ack count exactly one.
Identity repair is outside this selected library-worker model and is not proved by it.
The shared atomic_publication renewal, authority binding, wait/lock order and selected insert_item_fenced SQL/anchors are unchanged.
Store-contract edits name existing title methods, validate historical empty-extension rewinds, and require rejection of a consumed fragment-analysis claim; general fragment admission, historical migrations and title jobs remain outside this model.
The exact formal_publication parent registration and selected conformance examples are unchanged.
Fourteen publication whole-file pins and one parent-module pin are refreshed only for source correspondence.
No model/configuration/anchor/validator/scope changes or new runtime, theorem, physical-acceptance or qualification claim are made.

Integration of HTTPS 67b09d29c with main 167af4616 preserves the selected library-worker protocol.
Upstream adds three FEL trait/delegation methods outside the selected library scope and an off-boot VAAPI probe plus independent handoff-pruning loop; HTTPS retains fragment-only receipt fencing, publication result classification and TLS ownership.
The Store parent composes strict historical fixtures and source-backed inventory; formal_publication remains unchanged.
Only reviewed whole-file correspondence pins change; no model, configuration, exact anchor, validator or governed scope changes.
FEL, handoffs, identity repair, historical migrations and public TLS remain excluded; no new theorem or qualification is claimed.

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
State adds only a cfg(test) backfill module declaration; the five mapped production callers are byte-identical.
The Store parent registers four existing caption methods, corrects its method inventory, and validates/removes exact empty caption and handoff extensions in owned historical fixtures before existing replay.
The formal_publication module registration and its selected conformance examples are unchanged.
Selected library_scan/metadata_refresh claim, binding, renewal, cancellation, publication and cleanup semantics retain their mapped correspondence.
Historical fixture teardown and caption methods remain outside this finite library-worker model.
Six whole-file row pins are refreshed.
See CONTRACT.md for the scoped disposition.
No model, configuration, bounds, properties, fairness premises, toolchain, exact anchor, historical source-anchor snapshot, validator or scope changes are made.
This source-mapping consistency refresh supplies no new runtime evidence, TLC execution, refinement theorem, liveness guarantee, physical acceptance or qualification; earlier receipts retain only their recorded source identities.
Fresh affected smoke/full execution, when performed, is separate evidence.

Integration author audit 2026-10-29 against main66a33d723: retain its schema120/resource-admission mapping and exact anchors; combine the strict historical caption/managed rewind and test registrations, updating the Store parent/state whole-file pins.

Independent Codex coverage_review verified the combined pins, anchors, model inputs and ownership census with no findings; that review ran no builds, tests or TLC.
No new TLC or runtime qualification is claimed.

Scoped source correspondence review on 2026-10-29 against incoming main 10f45ae5f2619ab3e807b5576bf6ffb39ade6e86 and the repair worktree: the only drifted durable-jobs dependency is subtitle_translation_schema.rs, whose cfg(test) historical-upgrade expectation changes 119 to 120.
The v115 starting fixture, retained handoff assertions and production shape recognizer/upgrade guards are unchanged.
One whole-file row pin follows those reviewed bytes; its exact anchor remains unique.

Codex agent coverage_review inspected the source and authored this mapping refresh; parent and independent Codex diagnose_core_failures metadata review found no issues.
Selected library claim, binding, renewal, cancellation, publication and cleanup semantics, model/configuration/toolchain bytes, bounds, properties, scope and historical receipt/source-anchor identities are unchanged.
This review ran no builds, tests or TLC and claims no new runtime, liveness, refinement or qualification evidence.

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

Scoped review on 2026-10-29 of conformance parent registration: the exact Store inventory records four existing text-caption methods with new typed dispatch/absence/refusal coverage on all backends.
Formal-publication module registration and selected library positive examples are unchanged.
Positive caption publication on Hiqlite is not claimed.

Refresh only live M2 parent correspondence; historical anchors, model/configuration and qualification identities remain unchanged; source review is not execution evidence.

Final scoped review on 2026-10-29 extends only the historical conformance fixtures: the shared tail planner validates exact text/caption DDL, all table totals and complete marker identity before child-first removal; the replicated caller requires current generation2 and managed v2 before one mutation transaction.
Added three-voter refusal and bootstrap roundtrip cases do not change formal-publication registration or selected library examples.

Refresh only M2 whole-file correspondence; historical anchors, models, configurations, toolchain and qualification identities remain unchanged.
This source review is separate from execution evidence.

Scoped lock correspondence review on 2026-10-29: the macOS-only Wasmtime runtime moves from49.0.2 to50.0.0 with its required Cranelift/internal dependencies, removing the upstream Mach receiver interrupt bug.
Default native traps and parser epoch/memory/stack/import restrictions remain.
Tokio1.53.1 and Hiqlite0.14.0 are unchanged; selected library-worker code, exact anchors, models/configurations/toolchain and historical qualification identities are unchanged.

Refresh only the Cargo.lock whole-file correspondence.
This is not formal execution or a new progress guarantee.

Integration fixture review on 2026-10-29 preserves main managed v3/SQLite v121.
The historical test planner recognizes only complete empty coupled v120/v2 or v121/v3 tails; mixed pairs, unknown versions, schema drift and retained artifact jobs refuse before the sole mutation transaction.
Replicated fixtures retain exact current v3 bootstrap and all previous refusal scenarios.
Only live M2 parent correspondence is refreshed; selected library protocol anchors, model/configuration/toolchain and historical qualification identities are unchanged.
This source review is not execution evidence.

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

Scoped source correspondence and finite-model extension on 2026-11-03 against runtime 594210a783986d4da5ec7184f0895433ffe98b90: selected binding, facade and backend publication guards remain byte-identical to their admitted pins.
Exact stable-owner pause permits missing source reservation for renewal/replay/resolution only; new PauseSource and ResumeSource retain real Cover for binding/publication.
One source-key selector and at most one pause/reacquisition pair per execution are explicit bounds, not repeated-pressure or liveness evidence.
New S8 checks paused source is unreserved; the ten-step witness composes paused renewal/replay through reacquisition and actual publication commit.
Additional claim/resume source-pressure conditions are external transition vetoes; physical stop/join, bytes and custody are not proved.
CONTRACT.md records 43 refreshed whole-file row pins across 11 files, one repaired exact renewal citation and two dependency pins.
Historical receipts retain old model/source identities; new bounded/static runs are separate evidence.
No production change, checker weakening, removed historical property/configuration or new refinement theorem is claimed.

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

Claude (claude-opus-5-5) reviewed PR #1408 (effort/pipeline-v2 T5) on 2026-11-08 against T4; author review pending independent check. store_contract.rs only registers the library_schedule test module and lists create_library_with_scan_interval in the Store inventory; the selected formal-publication conformance bodies and registration are unchanged.
Whole-file pin only is refreshed.

Revised on 2026-11-08 for decision (a) on #1405 (#15516) after the independent check #15422.
Managed resource view v5 (SQLite v126, guarded Hiqlite upgrade from v4) drops the source_io requirement of library_scan jobs of generation library-targeted-v1; provider keys and every other kind are unchanged and existing reservations stay owned.
ApplyClaim's two-holder refusal over-approximates CLAIM_SQL's one-non-live-holder source-reader rule; the targeted job is outside that rule and the per-library scan:library fence (AcquireDomain/RefusalRelease/RefusalSettle) is its only serialiser against its own library's scan.
Changed anchors: claim_library no longer reads source-reader holders or writes waiting_on on a refused claim (a refused targeted claim leaves the job queued and writes nothing); process_library_requests clears waiting_on at pass start; the env fence refusal (Request::AcquireDomain path) writes full_scan:<library> and yields with not-before min(driver, now+250 ms).
Operation progress Admission (try-only) describes library-work-v1 only and StoreApply has no claim-refused outcome, so targeted-request progress is not proved.
Models, configurations and properties are unchanged.
Source correspondence, not execution evidence.

Rebound on 2026-11-08 after a doc-comment-only change to crates/plurxd/src/state.rs (the request record's waiting_on vocabulary no longer lists heavy_lane, decision (a) on #1405); no behaviour change.

Rebound on 2026-11-08: hiqlite_background_jobs.rs install_probe_and_managed_schema now recognizes managed v1..=5 (v5 is the targeted-probe view) as an installed extension, so a repeated bootstrap of a v5 cluster reinstalls only idempotent probe objects and never re-runs the bootstrap view replacement; no protocol change.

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
Store inventory correspondence on 2026-11-09: the expected method count is corrected from 558 to 559 for the already declared and covered request_dv_fel_variant; no Store behavior, model, configuration, or inventory membership changes.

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

Preserved shared-DV/HDR parent review history: Author/source correspondence covers 97 unique anchors against the integrated source contract.

Independent Fable 5.1 implementation review t_9e6136d9 completed on 88f73b08c with CHANGES_REQUESTED F1/F2.
Coordinator fixes narrow the recovery placeholder claim and correct the extraction-test regex; review disposition and qualification receipts are maintained with PR1241.
The review itself is not runtime evidence or a refinement theorem.
Astra (gpt-6-astra) reviewed PR1255 source drift at e5b4caf45: budget registration, fragment-index pins and capacity checks preserve selected library bind-before-work and fenced publication.
Budgeted artifact uploads preserve domain-only producer publication classification.
All seven affected anchors remain unique; model and configuration semantics are unchanged.
This scoped source review is not execution evidence or a refinement theorem.

Codex reviewed the DV-title integration at 4b359f7923c47a1e8715e826a9b6581a08f60e05 against 1f30b4791476acb5d290c2f8e6ed38d07051f31d; all six drifted files matched the previously recorded hashes at that base.
The selected library_scan/metadata_refresh claim CAS, stable binding, exact renewal/cancellation, fence/revision counters, reservation/receipt transitions and insert_item_fenced transaction guards are unchanged.
New enqueue/claim predicates apply only to dv_title_scan.
Added title SQL triggers and schema installation were reviewed for isolation: title job/waiter invalidation is kind-scoped, ordinary file publication creates or invalidates title demand within its existing transaction, and title publication has its own kind guard.
New dependency anchors record that isolation and existing runtime-example definitions, not modeled DV guarantees.
Title source generations, JSON attachment, scheduling/preemption, replay/retry and publication through publish_dv_title_job are outside this finite model.
See CONTRACT.md for the scoped review; no model/config changes or new execution/qualification evidence are claimed.

Construction correspondence reconciliation on 2026-10-26 against origin/main 087e836d369eb2b8f94ec1d0454ea6c157612df9: the selected library_scan/metadata_refresh claim CAS, binding, renewal, cancellation, token/fence and insert_item_fenced publication guards retain their base behavior.
New text subtitle jobs add kind-scoped admission and payload validation; selected library kinds still require domain binding.
Caption read leases and text slices install independent schema extensions; the ordinary Hiqlite timeout and SQLite publication transaction boundaries are unchanged.
JobFence adds text-slice publication/progress methods without changing selected library completion or token retirement.
The store-contract change adds a separate text-translation test module.
Speech audio ordinals, transcription/translation tasks, text-model qualification, caption read retention and source attestation are outside this model.
Exact existing anchors remain unique.
This authored construction mapping refresh is not the pending final adversarial review, test execution, TLC qualification or a refinement theorem; model/configuration bytes and prior receipts retain their identities.

Final construction rustfmt refresh on 2026-10-26 changes only line wrapping in read_shared_captions trait/adapter arguments and module declaration ordering; mapped selected-worker behavior, anchors, model/configuration bytes and pending evidence boundaries are unchanged.

Independent final adversarial correspondence review on 2026-10-26 of the frozen completion/retarget delta atop be9ee45ae: shared queue changes add producer-node/preparation-incarnation predicates only for subtitle_translation_prepare/range and a legacy-defaulted subtitle range payload field.
Selected library_scan/metadata_refresh enqueue/claim, binding, renewal, cancellation, publication and cleanup behavior is unchanged.
The exact legacy-caption trigger migration and its shared-queue effects were inspected: only caption jobs for the same operation are cancelled; library kinds are excluded.
SQLite v117 and Hiqlite recognize the complete old shape before the transactional trigger replacement and reject unknown shapes.
Added store-contract module wiring is test-only.
New mapping dependencies pin the migration recognizer and replacement trigger so their isolation cannot drift silently.
This supersedes the earlier construction-only correspondence status for these changes; source hashes and unchanged anchors do not establish Rust test execution, TLC qualification, remote-worker liveness or new modeled caption guarantees.
Model/configuration/fairness bytes and historical receipts remain unchanged.

Independent bounded formatter correspondence on 2026-10-26: store_contract.rs only moves the unchanged cfg(feature = hiqlite-contract-tests)/path/module block for subtitle_translation_upgrade into lexical module order.
Rust module declarations retain the same visibility, feature condition and source path; selected formal-publication fixtures and all model/configuration semantics remain unchanged.
Only that inspected dependency hash is rebound; this records no test or TLC execution.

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
The identity-repair result classifier now permits zero-to-many rows only for its existing guarded annotation set-copy, requires the complete result vector, and keeps every other mutation/guard/postcondition/ack count exactly one.
Identity repair is outside this selected library-worker model and is not proved by it.
The shared atomic_publication renewal, authority binding, wait/lock order and selected insert_item_fenced SQL/anchors are unchanged.
Store-contract edits name existing title methods, validate historical empty-extension rewinds, and require rejection of a consumed fragment-analysis claim; general fragment admission, historical migrations and title jobs remain outside this model.
The exact formal_publication parent registration and selected conformance examples are unchanged.
Fourteen publication whole-file pins and one parent-module pin are refreshed only for source correspondence.
No model/configuration/anchor/validator/scope changes or new runtime, theorem, physical-acceptance or qualification claim are made.

Integration of HTTPS 67b09d29c with main 167af4616 preserves the selected library-worker protocol.
Upstream adds three FEL trait/delegation methods outside the selected library scope and an off-boot VAAPI probe plus independent handoff-pruning loop; HTTPS retains fragment-only receipt fencing, publication result classification and TLS ownership.
The Store parent composes strict historical fixtures and source-backed inventory; formal_publication remains unchanged.
Only reviewed whole-file correspondence pins change; no model, configuration, exact anchor, validator or governed scope changes.
FEL, handoffs, identity repair, historical migrations and public TLS remain excluded; no new theorem or qualification is claimed.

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
State adds only a cfg(test) backfill module declaration; the five mapped production callers are byte-identical.
The Store parent registers four existing caption methods, corrects its method inventory, and validates/removes exact empty caption and handoff extensions in owned historical fixtures before existing replay.
The formal_publication module registration and its selected conformance examples are unchanged.
Selected library_scan/metadata_refresh claim, binding, renewal, cancellation, publication and cleanup semantics retain their mapped correspondence.
Historical fixture teardown and caption methods remain outside this finite library-worker model.
Six whole-file row pins are refreshed.
See CONTRACT.md for the scoped disposition.
No model, configuration, bounds, properties, fairness premises, toolchain, exact anchor, historical source-anchor snapshot, validator or scope changes are made.
This source-mapping consistency refresh supplies no new runtime evidence, TLC execution, refinement theorem, liveness guarantee, physical acceptance or qualification; earlier receipts retain only their recorded source identities.
Fresh affected smoke/full execution, when performed, is separate evidence.

Integration author audit 2026-10-29 against main66a33d723: retain its schema120/resource-admission mapping and exact anchors; combine the strict historical caption/managed rewind and test registrations, updating the Store parent/state whole-file pins.

Independent Codex coverage_review verified the combined pins, anchors, model inputs and ownership census with no findings; that review ran no builds, tests or TLC.
No new TLC or runtime qualification is claimed.

Scoped source correspondence review on 2026-10-29 against incoming main 10f45ae5f2619ab3e807b5576bf6ffb39ade6e86 and the repair worktree: the only drifted durable-jobs dependency is subtitle_translation_schema.rs, whose cfg(test) historical-upgrade expectation changes 119 to 120.
The v115 starting fixture, retained handoff assertions and production shape recognizer/upgrade guards are unchanged.
One whole-file row pin follows those reviewed bytes; its exact anchor remains unique.

Codex agent coverage_review inspected the source and authored this mapping refresh; parent and independent Codex diagnose_core_failures metadata review found no issues.
Selected library claim, binding, renewal, cancellation, publication and cleanup semantics, model/configuration/toolchain bytes, bounds, properties, scope and historical receipt/source-anchor identities are unchanged.
This review ran no builds, tests or TLC and claims no new runtime, liveness, refinement or qualification evidence.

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

Scoped review on 2026-10-29 of conformance parent registration: the exact Store inventory records four existing text-caption methods with new typed dispatch/absence/refusal coverage on all backends.
Formal-publication module registration and selected library positive examples are unchanged.
Positive caption publication on Hiqlite is not claimed.

Refresh only live M2 parent correspondence; historical anchors, model/configuration and qualification identities remain unchanged; source review is not execution evidence.

Final scoped review on 2026-10-29 extends only the historical conformance fixtures: the shared tail planner validates exact text/caption DDL, all table totals and complete marker identity before child-first removal; the replicated caller requires current generation2 and managed v2 before one mutation transaction.
Added three-voter refusal and bootstrap roundtrip cases do not change formal-publication registration or selected library examples.

Refresh only M2 whole-file correspondence; historical anchors, models, configurations, toolchain and qualification identities remain unchanged.
This source review is separate from execution evidence.

Scoped lock correspondence review on 2026-10-29: the macOS-only Wasmtime runtime moves from49.0.2 to50.0.0 with its required Cranelift/internal dependencies, removing the upstream Mach receiver interrupt bug.
Default native traps and parser epoch/memory/stack/import restrictions remain.
Tokio1.53.1 and Hiqlite0.14.0 are unchanged; selected library-worker code, exact anchors, models/configurations/toolchain and historical qualification identities are unchanged.

Refresh only the Cargo.lock whole-file correspondence.
This is not formal execution or a new progress guarantee.

Integration fixture review on 2026-10-29 preserves main managed v3/SQLite v121.
The historical test planner recognizes only complete empty coupled v120/v2 or v121/v3 tails; mixed pairs, unknown versions, schema drift and retained artifact jobs refuse before the sole mutation transaction.
Replicated fixtures retain exact current v3 bootstrap and all previous refusal scenarios.
Only live M2 parent correspondence is refreshed; selected library protocol anchors, model/configuration/toolchain and historical qualification identities are unchanged.
This source review is not execution evidence.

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

Scoped source correspondence and finite-model extension on 2026-11-03 against runtime 594210a783986d4da5ec7184f0895433ffe98b90: selected binding, facade and backend publication guards remain byte-identical to their admitted pins.
Exact stable-owner pause permits missing source reservation for renewal/replay/resolution only; new PauseSource and ResumeSource retain real Cover for binding/publication.
One source-key selector and at most one pause/reacquisition pair per execution are explicit bounds, not repeated-pressure or liveness evidence.
New S8 checks paused source is unreserved; the ten-step witness composes paused renewal/replay through reacquisition and actual publication commit.
Additional claim/resume source-pressure conditions are external transition vetoes; physical stop/join, bytes and custody are not proved.
CONTRACT.md records 43 refreshed whole-file row pins across 11 files, one repaired exact renewal citation and two dependency pins.
Historical receipts retain old model/source identities; new bounded/static runs are separate evidence.
No production change, checker weakening, removed historical property/configuration or new refinement theorem is claimed.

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

Claude (claude-opus-5-5) reviewed PR #1408 (effort/pipeline-v2 T5) on 2026-11-08 against T4; author review pending independent check. store_contract.rs only registers the library_schedule test module and lists create_library_with_scan_interval in the Store inventory; the selected formal-publication conformance bodies and registration are unchanged.
Whole-file pin only is refreshed.

Revised on 2026-11-08 for decision (a) on #1405 (#15516) after the independent check #15422.
Managed resource view v5 (SQLite v126, guarded Hiqlite upgrade from v4) drops the source_io requirement of library_scan jobs of generation library-targeted-v1; provider keys and every other kind are unchanged and existing reservations stay owned.
ApplyClaim's two-holder refusal over-approximates CLAIM_SQL's one-non-live-holder source-reader rule; the targeted job is outside that rule and the per-library scan:library fence (AcquireDomain/RefusalRelease/RefusalSettle) is its only serialiser against its own library's scan.
Changed anchors: claim_library no longer reads source-reader holders or writes waiting_on on a refused claim (a refused targeted claim leaves the job queued and writes nothing); process_library_requests clears waiting_on at pass start; the env fence refusal (Request::AcquireDomain path) writes full_scan:<library> and yields with not-before min(driver, now+250 ms).
Operation progress Admission (try-only) describes library-work-v1 only and StoreApply has no claim-refused outcome, so targeted-request progress is not proved.
Models, configurations and properties are unchanged.
Source correspondence, not execution evidence.

Rebound on 2026-11-08 after a doc-comment-only change to crates/plurxd/src/state.rs (the request record's waiting_on vocabulary no longer lists heavy_lane, decision (a) on #1405); no behaviour change.

Rebound on 2026-11-08: hiqlite_background_jobs.rs install_probe_and_managed_schema now recognizes managed v1..=5 (v5 is the targeted-probe view) as an installed extension, so a repeated bootstrap of a v5 cluster reinstalls only idempotent probe objects and never re-runs the bootstrap view replacement; no protocol change.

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
Store inventory correspondence on 2026-11-09: the expected method count is corrected from 558 to 559 for the already declared and covered request_dv_fel_variant; no Store behavior, model, configuration, or inventory membership changes.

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
Source identity refreshed against origin/effort/shared-dv-hdr after Codex integration (2026-11-16): state.rs adds boot-proved Dolby Vision hardware-reshape labels to admin SystemInfo and passes that diagnostic capability set to TranscodeManager; main.rs measures it once during startup.
All five durable-jobs state.rs authority anchors and the main.rs recovery-backend startup anchor are unique and byte-identical to the prior reviewed source.
These diagnostic/capability additions do not alter modeled durable-job claim, lease, domain, queue, or recovery-backend ordering semantics, nor model/config bytes.
Hash-only correspondence refresh; no formal execution or qualification is claimed.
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
Integrated shared-DV/corrected intended-base809be33c correspondence: the explanatory recursion_limit256 remains a compiler proof-depth accommodation; preserve earlier M3/Source ownership and upstream review provenance.
Main recovery-backend configuration remains unique after Source schema qualification and before producer startup, and background worker spawn remains unique with no shutdown argument.
Explicit runtime drain and fatal-Raft-core exit change daemon shutdown outside these narrow claims.
DurableJobs.Restart abstracts loss of local authority across crash/reboot, not timed drain or physical Source recovery.
OperationProgress requires a surviving worker and excludes general daemon shutdown; the10-second runtime and conditional30-second Store-close bounds are not modeled progress guarantees.
This rebinds the actual integrated main source only; no new formal execution, shutdown liveness, physical cleanup or refinement proof is claimed.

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
On 2026-11-20 Astra reviewed the #1825 source at 6236e0182ff2224c0335eb2e9db1380c7e9ac2bb against 7c41ab106d98fd4b1eec2ad0f86ec86661173726.
The three renewed item pins cover the shared trait, adapter and claim-kind predicate.
The opt-in enqueue-first transaction is restricted to native FEL head rebuilding.
Reopening requires the exact queued job and pending targeted waiter.
Library scan and metadata refresh retain their selected claim, binding, renewal, cancellation and fenced publication authority.
FEL scheduling, retry and playback latency remain outside this finite model.
Model, configuration and historical receipt identities are unchanged.

Claude (claude-opus-5-5) integration of effort/cluster-facade slices 4-7c with main 2218f207 on 2026-11-18: item pins re-recorded after review. membership.rs may_run_cluster_jobs, local_maintenance_active, local_node_is_committed_member, local_serving_role and local_node_is_committed_voter differ from main only by pub(super) visibility (anchors updated); access.rs JobControl forwards both ClusterJobAuthority methods to the manager's originals; main.rs run and spawn_background_loops only replace raw handles with facade capabilities (same fence subscription, typed job authority, backup source) and no worker spawn gains a shutdown argument.
Not execution evidence.

Claude (claude-opus-5-5) 7d on 2026-11-19: item pins for main.rs fn run and fn spawn_background_loops re-recorded after review.
The changes replace the raw replication/membership startup handles with ClusterParts and the clock adapter, and the raw loop spawns with facade delegates in the same order.
Source-custody recovery still precedes source producers, and background_work_loop is still spawned without a shutdown argument.
Not execution evidence.
Recovery source review at a95f29dd9 covered the BackgroundJobStore trait, its shared implementation and MIGRATIONS. explain_job_claim validates its input and reads the already pinned CLAIM_VERDICT_SQL without changing ownership.
An unpaused physical holder now blocks a duplicate claim even after lease expiry, and a charged expired holder still occupies its source reader.
Migration 136 orders eligible playback title turns ahead of manual library turns and preserves pending turns.
The finite model covers bound library-scan and metadata-refresh authority transitions.
Title scheduling latency, physical reader release and queue draining require the store and worker regressions.
The title maintenance follow-up extends the shared store read with an inclusive upper revision bound on both backends.
Existing callers retain the full revision range.
The cursor and its error handling affect discovery only.
No ownership transition or model input changed.

Integration source review of recovery 954a3e347 and main 18fab46c3 preserves both changes.
Native FEL head enqueue retains exact settled source and admitting verdict guards.
Its worker claim still requires a live matching waiter and observes target affinity; the ordinary discovery path retains fel_head_target and the existing revision and source checks.
Recovery excludes expired leased attempts from discovery suppression without skipping prior physical custody or bypassing claim fences.
The v136 dispatch migration protects finite playback_qualification waiters on title jobs and leaves native_fel_head on ordinary source turns.
Selected library and metadata claim, binding, cancellation, and fenced publication authority are unchanged.
This review establishes source correspondence; model, configuration, and historical execution receipts retain their identities.
On 2026-11-20 Astra reviewed the #1827 source at 8ca34961bbd448f66e36a3cfc3fb7ca785fe6f52 against 214e4fb7821d494d84bdf368a355075e3ebed86c.
The new Hiqlite migration step checks the committed trigger shape, replaces the trigger in one transaction, and checks the installed shape.
Its only predicate change excludes coordination-contract requests from the legacy fragment index supersession check.
The selected library_scan and metadata_refresh queue, binding, renewal, cancellation and fenced item publication authority are preserved.
The migration-list pin records that isolation boundary.
This source inspection leaves migration convergence, mixed-version operation and fragment-index publication outside the model proof.
Model, configuration and historical receipt identities are unchanged..

Codex C3 source-only timing extraction review (2026-11-19): job lease, Store attempt and exact-release constants now delegate to cluster::timing with all86 deployed values verified equal by an independently compiled exact-base control (38bcf1409 versus09d4d9502).
Reviewed only4 operation-progress alias item changes and2 worker release dependency aliases.
Added explicit jobs/store module dependency pins so changing shared values cannot bypass drift checks.
No runtime algorithm, model, configuration or fairness change; this correspondence review is not a new TLC result.

Claude (Opus 5.5) added ExpireSweep on 2026-11-26 for requeue_expired_running_jobs: the expired-lease sweep advances fence and revision, finishes the lapsed attempt, releases its reservations and leaves the row queued unowned, so a stale token can only become inexact earlier than under Takeover; the new and refactored claim fragments are pinned.

Codex source correspondence review on 2026-11-27 for PR #2002: the shared queue trait and adapter changes add scanner authority and time only to title-specific operations.
SQLite appends v139 and the title extension recognizes exact v1, v2 and v3 shapes.
The bind triggers handle only the title demand table or bind_dv_title commands.
The publish trigger attaches provenance only for publish_dv_title.
The manual-cancel witness changes only its fixture bind arguments.
The modeled library_scan and metadata_refresh lifecycle, claim and publication predicates retain their existing behavior.
The title extension rollout remains outside this model.

Codex reviewed the 2026-11-28 lease integration with main 1fc97d753.
The merged queue trait and adapter carry title-specific scanner authority alongside lease expiration and per-root admission.
SQLite preserves the published v139 title migration and appends lease expansion and contraction at v140 and v141.
The replicated installer pairs a title marker that advanced during startup with its exact v3 catalog.
The selected library worker authority transitions keep their existing model correspondence.
Earlier review and qualification retain their original source identities.
Merging main 7dfcde82b into the adaptive playback effort (2026-11-26) re-pinned trait BackgroundJobStore, its shared QueueSql adapter and HiqliteAuthStore::migrate_schema: each now carries both sides' independently reviewed additions (main's expired-lease sweep; the effort's adaptive source scope and encoded-output publication installs beside main's analysis source scope install), with no model or configuration change..
The effort also pins exact-Store recovery backend configuration, the boot recovery challenge, and Source activation.
Current main 2dc7293df and 23c59731f removed the host helper, boot replay, and activation-time reader witness as lease expiry now governs source capacity.
The current pins record the lease capacity predicate and its SQL; the removed recovery path is historical source correspondence.
Timed capacity release and physical source closure remain outside this finite model.
An independent scoped source review confirms that the added M7 queue and schema operations preserve the selected library worker's authority transitions.
The DV title terminal statement and its factored ownership predicate now have distinct pins.
The publication wrapper and the M7-only trigger are pinned to retain the scope of those claims.
See CONTRACT.md for the scoped review.

Independent review of main #2096 identified a genre-index comment update inside the merged SQLite migration list and verified identical migration SQL and order, including v85 job retention and v86 waiter retention.
The AI subtitles integration preserves the released v140 source-lease expansion and v141 contraction.
Migration v145 updates the covered reader classification only for subtitle translation, using current viewer authority and excluding finish demands from protected reader capacity.
Library scan contender construction, root overlap, claim fencing and the leased reader limits remain governed by the same clauses.
This records source correspondence for the merged catalogue.
Astra reviewed the live text subtitle waiter authority on 2026-11-28 at 224b98e6b.
The new claim clauses apply only to subtitle kinds.
The modeled library scan and metadata refresh keep their demand predicates, claim CAS, reservations and publication fences.
This review updates the source correspondence.
The model and its configurations retain their original identities.
An independent scoped source review confirms that the added M7 queue and schema operations preserve the selected library worker's authority transitions.
The DV title terminal statement and its factored ownership predicate now have distinct pins.
The publication wrapper and the M7-only trigger are pinned to retain the scope of those claims.
See CONTRACT.md for the scoped review.

Integration review on 2026-11-28 for AI subtitles and M7: SQLite v142 through v144 install the M7 schemas.
The AI subtitle migrations follow at v145 through v148, with the subtitle reader classification at v148.
The queue trait and shared adapter retain both extensions.
The library scan and metadata refresh claim, binding and publication predicates keep their reviewed scope.
This records source correspondence.
The model, configurations and historical execution receipts retain their original identities.
Promotion merge of main 957e0cd8b into effort/shared-dv-hdr e313a088c: main's 6942eaf50 changed only comment lines inside const MIGRATIONS (the genre grid performance note); no migration statement, order or count changed, so the review §3 citation's item pin is refreshed with no change to model or configuration semantics.

Merge of main 539aa8e56 into effort/shared-dv-hdr for promotion, 2026-11-29 (coordinator E-1AD4A8E48B): both sides' review notes are kept; item pins touched by both sides are rebound to the combined bodies by check-formal item-pins --write after checking that the mapped calls and the modeled order are unchanged.

Merge of main c0d41554e (#2011 AI subtitles) into effort/shared-dv-hdr for promotion, 2026-11-29 (coordinator E-1AD4A8E48B): both sides' review notes are kept; no mapped item changed on the effort side.

2026-11-30 split TrueHD source review at 0044a1ce2: the shared Store trait and adapter add a kind-scoped result lookup and a source- and token-fenced publication for split_true_hd_prepare.
The selected library_scan and metadata_refresh methods keep their existing claim, binding, renewal and publication bodies.
TrueHD spool integrity and terminal publication are covered by the isolated implementation test.
The finite model and historical execution receipts keep their source identities.
Source review of playback PR #2145 on 22e36604b against ebd3d865a.
The shared Store trait and adapter add a DV levels candidate lookup and a typed publication.
The existing scan and metadata job claim, renewal and release methods keep their prior semantics.
The new publication checks the running claim, lease, demand, reservations and file generation before atomically recording the catalogue result and completing the job and its waiters.
Its enqueue guards apply only to dv_levels_scan.
The bounded model retains its original scope.

Claude reviewed the PR2250 FEL verdict identity drift in trait BackgroundJobStore and its shared QueueSql adapter: request_dv_fel_requalification (a bind_dv_title rotation used only by FEL re-qualification) is removed, dv_fel_stale_titles gains a scanner filter, and dv_fel_legacy_verdicts is a new read of files.probe_json.
No claim, lease, renewal, cancellation, fence, reservation, publication or bind-before-work method or its SQL changed; model and configuration semantics are unchanged.
This scoped source review is not execution evidence or a refinement theorem.

Codex scoped source review for PR #2464 against 40700fec4 and Store head 64096b164.
The bound library and metadata job enqueue, renewal and cancellation envelopes move to family tables.
Renewal keeps the exact predecessor, live lease and reservation predicates and the same revision and expiration updates.
Cancellation keeps its waiter scope and revision invalidation.
The claim, binding and fenced item publication paths keep the same authority predicates.
Title publication changes its envelope destination and retains replay, ownership, fit and title-output guards.
SQLite appends migration v160.
Hiqlite verifies the committed dispatch catalog before using the new routes and retains the legacy Source service route on expanded Source leases.
The live family trigger dependencies are pinned alongside the original migration-era references.
The finite model and configuration bytes are unchanged.
Source activation validation keeps viewer refresh and restoration of suspended playback analysis on the original envelope.
The existing layout rebuild detaches or replaces their triggers while it swaps session tables, including when an older voter runs the rebuild.
The #2402 integration review verified that the new enqueue predicates run only for dv_title_scan and preserve generation matching, viewer priority over a queued maintenance waiter and the existing admission and authority of library_scan and metadata_refresh.
Dispatch still changes the envelope destination.
Both command layouts produced the same join, cancellation and title settlement in an isolated SQLite replay.
This updates source correspondence for the combined ENQUEUE_SQL body.
The modeled transitions and configurations are unchanged.

Claude reviewed the PR2419 audio equivalence drift in trait BackgroundJobStore and its shared QueueSql adapter: active_audio_equivalence_job is a kind-scoped read of the live job by dedupe key, and publish_audio_equivalence_job is a typed publication (store/audio_equivalence_jobs.rs, a copy of the DV levels publication) that checks the running claim, lease, fence and source size and mtime before atomically grafting the record onto files.probe_json and completing the job and its waiters.
The new enqueue classifier arms and the permits_artifact_execution arm apply only to audio_equivalence_scan.
No existing claim, lease, renewal, cancellation, fence, reservation, publication or bind-before-work method or its SQL changed; model and configuration semantics are unchanged.
This scoped source review is not execution evidence or a refinement theorem.
The #2419 merge with 85cc863c44 retains the upstream FEL requalification retirement and adds the audio-equivalence query and publication to the same trait and adapter.
The two paths retain their distinct kind guards; the finite model and configuration are unchanged.
The #2419 stack on the plurxd split (integration/plurxd-split-s0-into-main 7b305c506) moves publish_audio_equivalence with the runtime JobFence into plurxd-admission beside publish_dv_levels, unchanged apart from cross-crate visibility, and the equivalence pass into plurxd-media-core on ProbeDeps like levels_work.
The combined ENQUEUE_SQL differs from the split only by the audio_equivalence_scan classifier arms, so its pin is refreshed; the finite model and configuration are unchanged.

Scoped source review of indexed enqueue against 492fd8523ef76acfc70291befca148c437dc84b9.
The unique active dedupe index selects the same queued, running or cancelling job first.
The fallback retains JSON legacy-key presence (including explicit null), dedupe equality, requested ID and materialized fragment mappings, and descending creation time with ascending ID ties.
Casting the requested ID to TEXT preserves the old primary-key comparison affinity.
The lifecycle envelope, command trigger, request identity and capacity decisions still receive the same chosen job ID.
The claim and fenced publication paths, finite model and configuration bytes are unchanged.
Automatic cache repair now uses the same per-kind indexed history projection in the advisory read and replicated enqueue guard.
The recursive enumeration starts with the minimum retained kind and seeks the next strictly greater kind until none remains, using the ordered kind index without relying on planner statistics.
Selecting the newest by descending creation time and ID within every retained kind, then applying the same ordering across those candidates, preserves the global newest ID.
Kind, state, payload version and cache residency are checked after selecting that ID, so a newer failed or different-kind job still prevents repairing an older success.
This preserves the command authority and does not change the finite model or configuration.
Artwork and fragment retry availability now look up the suffix using the exact artifact key.
The full URI equality remains the admission predicate, and the fragment source join retains its size and modification-time checks.
The byte offset follows the database text encoding.
The transcode retry availability predicate is unchanged.
Integrated indexed admission with the FEL queue change.
The active dedupe seek resolves the same queued FEL title before the unchanged viewer-join predicate.
The legacy fallback applies only to import requests.
An isolated SQLite replay preserved both command layouts, the viewer join and last-waiter settlement.
The selected library and metadata authority model is unchanged.

Claude reviewed the authored-HDR10+ source drift (E-A5CB6B03B7, PR2710): HiqliteAuthStore::migrate_schema now also installs the additive hdr10plus_authored_r1 extension and its singleton marker, voter-installed under the same schema-migration admission, with learners refusing to open until a voter has committed it.
Job, retention and coordination tables, the RETENTION_SCHEMA anchor and every token or fencing transition are unchanged; model and configuration semantics are unchanged.
This scoped source review is not execution evidence or a refinement theorem.

Claude reviewed the binge migration-order source drift (E-7213BBB3D4, PR2734): MIGRATIONS keeps every published step through v168 (the queue maintenance indexes) unchanged and appends the binge and watch-signal steps as v169 through v174; migrate_schema installs those indexes before the binge objects.
The RETENTION_SCHEMA anchor, job tables and every token or fencing transition are unchanged; model and configuration semantics are unchanged.
This scoped source review is not execution evidence.
The shared adapter's analysis_preparation_observation returns one more advisory boolean, film_being_read, computed by a SELECT over analysis_requests, files and cluster_fragment_index_sources; it runs read-only as before and no claim, settlement, renewal, retention or fencing statement in the adapter changed.
The related turn rule is in the analysis_requests claim, which this model does not map.
No change to the model or configurations.
This scoped source review is not execution evidence or a refinement theorem.

Claude (Opus 5.6) reviewed the reader-turn source drift (E-FEC6AF02B6) in six items.
CLAIM_SQL and CLAIM_VERDICT_SQL gain one more conjunct, so a claim the statement admitted before may now be refused and none is newly admitted; a refusal is the model's existing contended outcome, and the replay, fence, lease and binding effects of an admitted claim are unchanged.
The BackgroundJobStore trait and adapter gain want_reader_for_jobs, want_reader_for_analysis, jobs_waiting_for_reader and reader_turn_is_over: the first two write only reader_turn_wants, the others are read-only.
HiqliteAuthStore::migrate_schema and MIGRATIONS install the additive reader_turn_ tables and two triggers that fire after a source_leases insert or renewal and write only those tables from the row's own times, so replicated apply stays deterministic and a renewal's outcome is unchanged.
Job, waiter, command, retention and coordination tables and every token or fencing transition are unchanged.
Liveness of a refused claim is outside this model; docs/server/READER-TURNS-BUILD.md states its bounds.
No change to the model or configurations.
This scoped source review is not execution evidence or a refinement theorem.

Claude (Opus 5.6) reviewed the merged ENQUEUE_SQL of PR2805 on 2026-12-26: the shared 32-job queue_full bound over the subtitle text kinds becomes two separate bounds, one for text translation and one for its model operations, and main's unary plus on d.file_id only changes the index choice.
Both arms read counts for subtitle kinds only; the lifecycle envelope, dedupe, fencing and selected library enqueue paths are unchanged.
No change to the model or configurations.
This scoped source review is not execution evidence or a refinement theorem.
Merged with E-0B34F3F79D's library offers: ENQUEUE_SQL now holds both changes.
The offer branch rewrites the request id in the request stage and only when the library offer interval is present; the quota change is two arms of the later classification and names only text subtitle kinds.
Neither reads what the other writes, so each earlier review holds for the combined statement.

Claude (Opus 5.6) reviewed the subtitle promotion source drift (E-26E588CD7F, PR3177) in two items.
The BackgroundJobStore trait and adapter gain files_viewers_wait_for, one read-only SELECT over file resources and live waiters; no other method changed.
Outside the pinned items, the claim_holder_admission macro that CLAIM_SQL expands leaves the subtitle promotion hash's source lease (slot 63 of subtitle-read-attest) out of the holder count for a job a viewer waits for, as it already does for scrub-read leases.
A claim refused before may therefore now be admitted.
It still needs its own reservations, and the revision CAS, replay, fence, lease and binding effects of an admitted claim are unchanged; the model takes eligibility as a premise and has no read-preparation lease.
No change to the model or configurations.
This scoped source review is not execution evidence or a refinement theorem.

Merge of main 72f5b9c3da into PR3177 (E-26E588CD7F): the trait and adapter now also hold main's renew_analysis_coordination and analysis_phase_turn_is_over beside files_viewers_wait_for.
They are different methods; the added one is a read and touches nothing the other two write, so both reviews stand and the model is unchanged.

Claude (Opus 5.6) reviewed the adapter drift of E-F7C07EB079 (work that waits for a removed server) on 2026-12-30.
Only retry_background_job changed: for an ArtifactHydrate original it first reads the removed-node setting consistently and, when the payload's node is fenced, returns the existing DomainTerminal outcome before any enqueue.
It writes nothing, admits nothing that was refused before, and never reaches the selected library_scan and metadata_refresh kinds, which this method already refuses.
Read with it, though outside every pinned item: SETTLE_DEPARTED_NODE_JOBS_SQL, called by the coordinator's removed-node pass, changes queued rows only and advances their revision.
Naming the removed node in the payload cancels the row, which is the model's Cancel of a job with no live attempt; a row an administrator only pinned, which is the one arm that can reach a library job, stays queued and loses its target node, and node targeting is not modelled.
No running row, claim, fence, binding, renewal or reservation is touched.
No change to the model or configurations.
This scoped source review is not execution evidence or a refinement theorem.

E-F7C07EB079 merge of main 952a2874c.
Main added the read-only files_viewers_wait_for to the shared adapter; this branch settles queued jobs that wait for a removed server.
They are different methods and neither reads what the other writes, so both conclusions stand and the model is unchanged.
Stranded Dolby Vision films (E-9D4B6E79FD): reviewed migrate_schema and MIGRATIONS.
Both add dv_lost_conversions, one additive table with three delete triggers on libraries, items and files that write only that table.
No job table, claim, fence, waiter or completion statement changes; the model is unchanged.

Merge of main e784e43d11: main's v181 trigger settles a build waiter whose request was answered; the table is v182 now.
The trigger touches no library, item, file or conversion row and the delete triggers touch no job row, so neither fires the other and both reviews stand.
This source review is not execution evidence.
