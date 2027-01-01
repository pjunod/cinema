# Shared playback refinement: parallel-work contract

Roles. **Umbrella** E-B64211FA47 (an Astra session): launches the task sessions, gates and merges reviewed batches, promotes the two waves, keeps the status page. **Design and review** E-1E90EAFB6C (Claude): owns this contract, the plan and the mockups, and reviews every task PR before it merges. Where this file says "the coordinator" for gating, merging or promoting, that is the umbrella session; for interfaces and review it is Claude.

Read PLAN.md first, then this file. This file is what lets
fifteen sessions work at once: it fixes the interfaces between tasks, who owns which files, and how
little CI each session may spend. If you need an interface here to change, do not change it on your
own: `effort send --to claude-shared-refine-20270101 --about <your effort>` with the proposed change.
Claude edits this file and tells the group.

## 1. Branching

- Integration branch: `effort/shared-playback-refine` on noirr/plurx (AGENTS.md "Large efforts").
- Every task branch is cut from the current `effort/shared-playback-refine` and its pull request
  targets that branch, never `main`. Name: `codex/spr-t<N>-<slug>`.
- Keep task PRs small and frequent. A task may land in several PRs. Land interface stubs early
  (types, trait, empty module, fixture file) so other sessions can compile against them.
- Rebase on the effort branch before asking for review. Do not merge `main` into a task branch;
  the coordinator refreshes the effort branch from `main`.
- The umbrella session merges task PRs after Claude's review closes, and promotes the effort branch to `main` in two waves:
  wave A (reliability: T1, T2, T3, T4, T5, T9, T12, T13) and wave B (quality and limits: T6, T7, T8,
  T10, T11, T14, T15).

## 2. CI budget (test resources are limited)

- **You do not dispatch any workflow.** No `ci.yml`, no lane request, no `Effort development gate`.
- During development, compile and run only the tests your change touches, locally or with
  `ci-fleet compile submit`. Name the focused regression in the PR description
  (`Regression-Test: <path>::<test name>`, one per line) and paste the command you ran.
- Claude reviews; the umbrella session then dispatches `Effort development gate` **once per batch** of
  reviewed task heads, and merges the batch on green. A red gate is fixed by the owning session with a
  focused local run, then the batch is gated once more.
- The full suite runs once per wave, at promotion to `main`, on the frozen head.
- Device and lab time (Apple TV, Android TV, the shaped-link lab host) is booked through the
  hardware coordinator (E-01F9C16EE3) and the ci-fleet coordinator; batch your checks into one visit.

## 3. Tasks and file ownership

Every task can start now. "Owns" means other tasks do not edit those functions; if you must touch
another owner's code, keep it to a call site and say so in the PR.

| Task | Effort | Owns |
|---|---|---|
| T1 Typed persistence and reachability | E-C86C2A1044 | Source answer mapping (`plurxd-media-core/src/transcode/source_actor.rs` resource arms; bare-503 sites in `shared_source_playback.rs`, `shared_source_ingress.rs`, `shared_source_direct.rs`, `http/sharing.rs` guard); `peer_status_refusal` and `shared_receiver_refusal.rs`; Receiver retirement decisions and the lease/renewal loop in `shared_receiver_playback.rs` |
| T2 Body rule and resume | E-87E14535DE | Body relay (`bounded_resource_body` in `plurxd-app/src/sharing_playback_client.rs`, `sharing_direct_client.rs` body, forwarder body bounds in `shared_receiver_forwarding.rs` and `shared_source_forwarding.rs`); Range on the Receiver media handler and the Source `resources` handler |
| T3 Persistent channel and request budget | E-493A388F7C | Connection acquisition (`PeerConnection::verified*`, dialing in `plurxd-app/src/sharing_client.rs`, `plurx-core/src/sharing_tls.rs`); `open_source_resource_owned` up to the point it hands a body to T2's relay; connection custody in `shared_source_ingress.rs` and `plurx-core/src/sharing_ingress_custody.rs`; request join and cancel |
| T4 Production demand and start window | E-578D67B43A | `plurxd-media-core/src/copyrange/*`, `transcode/source_actor/growing.rs`, `transcode/rolling/*` source bank, `source_custody.rs`, shared processed-upgrade offer, capacity counting in `plurx-core/src/store/sharing_source_sessions.rs` |
| T5 Apple shared player | E-C8926FE5FE | `clients/apple/Sources/SharedPlayerController.swift`, `EncoreSharedPlayer.swift`, `SharedPlaybackControl.swift`, `SharedDecisionClient.swift`, shared parts of `PreparedReplacement.swift` |
| T6 Link-aware planning on the Source | E-BE01EC494C | Planning inputs for a sharing principal in `plurxd-http/src/http/hls/create.rs` (the `invalid planning principal` check and Auto choice), `decision_for_source_file` in `stream.rs`, `plurxd-media-core/src/transcode/ladder.rs`, the `fit` block |
| T7 Limits model, storage and API | E-EF20446D37 | New `plurx-core/src/sharing_limits.rs` (type, merge, attribution), store tables and migrations in both backends, admin API routes, Receiver-side narrowing of the capabilities it sends, grant reply field, `tests/sharing/limits-fixtures.json` |
| T8 Web UI | E-BD90AFF0D6 | `crates/plurxd/src/web/pages/sharing-management.js`, `shared-libraries.js`, settings panels, player Quality menu and Playback info rows, CSS |
| T9 Shaped-link rig | E-F8BE5A28D5 | Test fixtures only: a new shaped-link module beside `shared_receiver_fixture.rs`, lab recipe under `scripts/`, matrix document |
| T10 Link measurement on the Receiver | E-BC68BFA217 | New `plurxd-http/src/sharing_link.rs` (per-import estimate), its admin read, attaching `link` to the decision and Start the Receiver sends (`sharing_decision_decode.rs`, `sharing_playback_wire.rs` projection) |
| T11 Limits enforcement and pre-play decision on the Source | E-272CCC95AD | Policy step in `prepare_source_playback`, `prepare_source_direct`, `source_decision` and the successor Start; post-plan assertion; `limits` block; new refusal codes in `start_decode.rs` and fixtures; `max_streams`; browse projection `dynamic_range` |
| T12 Android shared player | E-8D1F5A65D1 | `clients/android/.../player/SharedPlaybackOwner.kt` and shared player classes |
| T13 Web shared player | E-7FFEB592E0 | `crates/plurxd/src/web/player/*` shared handling: typed codes, reconnecting state, step-down staging, prepared bounds, `core/shared-decision.js` |
| T14 Apple UI | E-F840DA1B95 | `SharedSharingManagementView.swift`, `SharedSharingManagementModels.swift`, `SharedLibrariesView.swift`, `EncoreSharedTitle.swift`, `SharedLibraryPresentation.swift`, settings |
| T15 Android UI | E-EC51C056F1 | `ui/SharedSharingManagementScreen.kt`, `SharedSharingSettingsScreen.kt`, `SharedDetailScreen.kt`, `SharedLibrariesScreen.kt` |

Hot shared files, append-only, one clearly headed block per task: `tests/sharing/protocol-cases.json`,
client refusal-code tables, `plurxd-app/src/sharing_client.rs` feature constants. Later PRs rebase over earlier ones.

PR 3372 (E-1AD4A8E48B, not yet on main) edits the same receiver files as T1. The coordinator brings it
into the effort branch when it lands on main.

## 4. Interfaces

All peer-wire additions follow the house pattern: the Source lists a feature string in
`Identity.features`; the Receiver sends a field or header only to a Source that lists it; the Source
adds reply fields only when the Receiver sent the matching affirmation header. Request and reply
bodies stay closed otherwise. Rates are in kbps (as `prior_kbps` is), durations in ms.

### C1. Answer persistence (owner T1; used by T2, T3, T5, T12, T13)
- Feature `answer_persistence_v1`; affirmation header `x-plurx-receiver-persistence: v1`.
- A Source or guard non-success answer on media, status and control paths carries a JSON body
  `{"code": "<typed code>", "persistence": "transient" | "terminal", "retry_after_ms": <u32, transient only>}`.
  Transient answers are 503 or 429 with `Retry-After`. Terminal codes are a closed list T1 defines
  (revoked, ended, superseded, title removed).
- Receiver rule: retire only on a recognised terminal code or local authority. Anything else is transient.
  Against a Source without the feature, today's classification stays.
- Receiver to client, when the Source is unreachable or answered transient:
  `503`, `Retry-After`, body `{"code":"sharing_source_reconnecting","retry_after_ms":N}`.
  A segment not produced yet uses the same typed pending answer local HLS returns.
- Clients (T5, T12, T13): treat `sharing_source_reconnecting` as "keep playing the buffer, show the
  reconnecting banner, retry after N"; only a terminal code or an exhausted local recovery budget ends playback.

### C2. Body relay and range (owner T2; used by T3, T10)
- One function relays every shared media body on the Receiver:
  `relay_body(incoming, BodyBounds { head_deadline, idle }, on_complete: FnOnce(BodyReceipt))`.
  `BodyReceipt { bytes: u64, first_byte_at: Instant, last_byte_at: Instant, complete: bool }`.
  T2 lands this signature with the existing behaviour behind it as its first PR. T10 calls
  `on_complete`; T3 hands it the `incoming` body from the channel.
- Feature `resource_range_v1`: the `resources` request body may carry
  `"range": {"start": u64, "end": u64 | null}`; the Source answers 206 with `Content-Range` and the
  segment's `ETag`. The Receiver passes a client `Range` upstream and uses the same field to resume.

### C3. Channel and request budget (owner T3; used by T1, T2)
- `SourceChannel`, one per (import, Source endpoint), held by the Receiver: persistent pinned
  connections, control separate from media. `channel.resource(request) -> Result<(Head, Incoming), PeerError>`
  and `channel.status(...)`, `channel.control(...)`. Feature `persistent_channel_v1` (HTTP/2 by ALPN);
  a Source without it is reached as today.
- Remaining time: request header `x-plurx-budget-ms: <u32>` on media and control requests from client
  to Receiver (optional) and Receiver to Source (feature `request_budget_v1`). Each hop subtracts its
  measured round trip. The Source answers C1 transient before the budget ends.
- T1 renews reachability through `channel.last_authenticated_at()`, which T3 provides; until T3 lands,
  T1 records it itself at the existing call sites.

### C4. Link rate (T10 produces; T6 consumes; T8, T14, T15 display)
- Receiver estimate per import: `GET /api/v1/sharing/imports/{id}/link` →
  `{"down_kbps": u32 | null, "age_ms": u64 | null, "samples": u32}`. `null` means not measured.
- Feature `link_rate_v1`. Decision and Start requests may carry
  `"link": {"down_kbps": u32, "age_ms": u64}`: the lower of the Source-to-Receiver estimate and the
  client-to-Receiver prior.
- Decision reply, when the Receiver sent `x-plurx-receiver-link: v1`:
  `"fit": {"measured": bool, "link_kbps": u32 | null, "delivered_kbps": u32, "original_kbps": u32 | null, "link_bound": bool, "original_fits": bool | null}`.

### C5. Limits (T7 owns the type and API; T11 enforces; T8, T14, T15 build the UI)
- `SharedPlaybackLimits` JSON, every field optional, absent or `null` = no limit / inherit:
  `{"max_height": 2160|1440|1080|720|480, "max_bitrate_kbps": u32, "allow_hdr": bool, "allow_dolby_vision": bool, "allow_dv_processing": bool}`.
  Source-side levels also accept `"when_over_limit": "convert" | "dont_offer"` and `"max_streams": 1..4`.
- Admin API (all under `/api/v1/sharing`):
  - `GET` / `PUT limits` → `{"source_default": Limits, "receiver_default": Limits}`
  - `GET` / `PUT exports/{id}/limits` → `{"limits": Limits | null, "effective": Limits, "generation": u64}`; `PUT` sends `generation` and gets 409 on a stale one.
  - `GET` / `PUT imports/{id}/limits` → the same, plus `"source_limits": Limits | "unknown"` (what the other Cinema allows; `"unknown"` for a Source without the feature) and `"link"` as in C4.
  - The existing `/sharing/settings` body is not changed.
- Merge: minimum of numbers, AND of booleans. Parties: `"source"`, `"receiver"`, `"device"`.
- Feature `playback_limits_v1`; affirmation header `x-plurx-receiver-limits: v1`. When affirmed, the
  grant reply carries `"limits": Limits` (the Source's effective limits for that share) and the
  decision reply carries
  `"limits": {"effective": Limits, "bound_by": {"max_height": party|null, "max_bitrate_kbps": party|null, "allow_hdr": party|null, "allow_dolby_vision": party|null, "allow_dv_processing": party|null}, "reduced": ["resolution"|"bitrate"|"hdr"|"dolby_vision"|"dv_processing", ...]}`.
- New typed codes: `sharing_limits_unsatisfiable` (nothing permitted can be produced),
  `sharing_limits_not_offered` (sharer chose `dont_offer`), `sharing_share_streams_full`.
- T7's first PR lands the type, the merge function and `tests/sharing/limits-fixtures.json`
  (example API replies and decision blocks for each mockup state) so T8, T11, T14 and T15 can build against them.

### C6. Pre-play decision and list facts (owner T11; used by T8, T14, T15)
- The client uses the existing shared decision route for the selected file with its real device
  capabilities. No new route and no session. The reply gains `limits` (C5) and `fit` (C4).
  Busy or unreachable is shown as "Couldn't check right now"; Play is never blocked by it.
- Browse rows gain `"dynamic_range": "sdr" | "hdr10" | "hlg" | "dv"` under feature `catalogue_browse_v3`.
  The grid badge is computed on the client from `resolution`, `dynamic_range` and the import's
  `effective` and `source_limits`.

### C7. Client player behaviour (T5 Apple, T12 Android, T13 web)
Each platform's shared playback goes through its local player controller and gains, in the same task:
the standard control cadence; C1 handling with the reconnecting banner; a step-down by height staged
as a prepared successor when the measured download rate falls below the stream's rate and before the
buffer empties; prepared-switch bounds taken from the offer's `expires_in_ms`; play, pause and seek
applied locally first.
