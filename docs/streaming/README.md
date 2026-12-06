# streaming/ — delivery: VOD, Dolby Vision, capabilities, reliability

Follow the [docs index rules](../README.md).

Start owners: [plan §6](PLAYBACK-START-PLAN.md#6-lane-status).

| File | Answers | |
|---|---|---|
| [Split HLS as the default](SPLIT-HLS-DEFAULT-INVENTORY.md) | Supported split layouts, muxed fallback and playback qualification. | live |
| [Split HLS contract](SPLIT-HLS-RENDITION-CONTRACT.md) | One writer for split masters, the split capability, protocol 13. | building |
| [One video for two VOD soundtracks](SHARED-VIDEO-MULTILINGUAL-VOD.md) | How to share indexed copy video across language tracks and prove continuous pictures and a single stored video. | open |
| [MPV startup](MPV-LIVE-STARTUP.md) | MPV admission. | open |
| [Fleet acceptance](PLAYBACK-START-FLEET-ACCEPTANCE-2026-11-13.md) | Hour runs and attribution. | done |
| [CM4 trim fidelity](CM4-TRIM-FIDELITY.md) | Gamut hue and L8 controls. | built |
| [CM4 table helpers](CM4-TABLE-HELPERS.md) | How CM4 PQ helpers stay within 1 ULP, fast. | built |
| [CM29 gamut](CM29-MEASURED-GAMUT.md) | Gamut vertex qualification. | built |
| [PLAYBACK-START-STATUS.md](PLAYBACK-START-STATUS.md) | Ownership and acceptance. | open |
| [PLAYBACK-START-BUILD.md](PLAYBACK-START-BUILD.md) | Phase 1’s nine lanes. | open |
| [PLAYBACK-START-A1-B1-BUILD.md](PLAYBACK-START-A1-B1-BUILD.md) | A1/B1 build contract. | open |
| [LOCAL-COPY-ENGINE-BUILD.md](LOCAL-COPY-ENGINE-BUILD.md) | Item 6 remainder: build plan. | open |
| [PLAYBACK-START-E1-BUILD.md](PLAYBACK-START-E1-BUILD.md) | E1 contract; build record: [PLAYBACK-START-E1-RECORD.md](PLAYBACK-START-E1-RECORD.md). | open |
| [PLAYBACK-START-D3-BUILD.md](PLAYBACK-START-D3-BUILD.md) | D3 contract; records: [PLAYBACK-START-D3-RECORD.md](PLAYBACK-START-D3-RECORD.md), [PLAYBACK-START-D3CDE-RECORD.md](PLAYBACK-START-D3CDE-RECORD.md). | open |
| [PLAYBACK-START-D3B-RECORD.md](PLAYBACK-START-D3B-RECORD.md) | D3b build record. | open |
| [PLAYBACK-START-PLAN-ASTRA-REVIEW.md](PLAYBACK-START-PLAN-ASTRA-REVIEW.md) | Astra's plan review. | done |
| [PLAYBACK-START-PLAN.md](PLAYBACK-START-PLAN.md) | Effort plan: rulings, lanes, status. | open |
| [PLAYBACK-START-HISTORY.md](PLAYBACK-START-HISTORY.md) | Historical review dispositions. | live |
| [SHARED-LIBRARY-PLAYBACK-RCA.md](SHARED-LIBRARY-PLAYBACK-RCA.md) | Shared-start timeouts, A1 fix, five fleet errors. | open |
| [SHARED-LIBRARY-PLAYBACK-STATUS.md](SHARED-LIBRARY-PLAYBACK-STATUS.md) | PR #1472 ownership, evidence and merge prerequisites. | built |
| [SHARED-LIBRARY-DV-HDR-PLAN.md](SHARED-LIBRARY-DV-HDR-PLAN.md) | Shared DV and HDR M1–M4 acceptance. | in progress |
| [SHARED-DV-PROCESSED-PLAN.md](SHARED-DV-PROCESSED-PLAN.md) | M4 Dolby Vision and FEL qualification. | in progress |
| [SHARED-SUBTITLE-CUSTODY-AND-START-503.md](SHARED-SUBTITLE-CUSTODY-AND-START-503.md) | S5 caption custody, Start 503 race and qualification. | done |
| [PLAYBACK-PUBLICATION-OVERLAY-STATUS.md](PLAYBACK-PUBLICATION-OVERLAY-STATUS.md) | Cold publication and Resume fault repair ledger. | open |
| [HDR10E-PREPARATION-AND-WEB-RECOVERY.md](HDR10E-PREPARATION-AND-WEB-RECOVERY.md) | Preparation, native observation and rewatch resume repairs. | open |
| [DV-TITLE-SCAN.md](DV-TITLE-SCAN.md) | How DV titles are scanned. | open |
| [FEL splice](FEL-SERVER-SPLICE-BUILD.md) | Native HLS cutover and rollout. | open |
| [FEL-PICTURE-QUALITY-INVESTIGATION.md](FEL-PICTURE-QUALITY-INVESTIGATION.md) | FEL quality findings. | open |
| [FEL-REFERENCE-COMPOSITION-PLAN.md](FEL-REFERENCE-COMPOSITION-PLAN.md) | FEL reference composer and measured deviation. | open |
| [FEL-RPU-REFIT-BUILD.md](FEL-RPU-REFIT-BUILD.md) | F+ curves: build plan. | built |
| [F+ acceptance](FEL-RPU-REFIT-GRADUATION-AND-M7.md) | Physical playback and NP1 trials. | open |
| [M7 Model B](M7-MODEL-B-GENERAL-COMPOSITION.md) | FEL composition and calibration. | built |
| [M7 trial](FEL-RPU-REFIT-M7-2026-11-19.json) | Frozen NP1 rejection against served F+. | done |
| [M6 Q12 qualification](FEL-RPU-REFIT-M6-Q12-2026-11-16.json) · [Q23 history](FEL-RPU-REFIT-M6-2026-11-16.json) | Native evidence. | done |
| [PLAYBACK-CACHE-BUDGET.md](PLAYBACK-CACHE-BUDGET.md) | Shared playback cache: reservations, eviction and protected readers. | built |
| [WEB-PREPARED-SEEK-INCIDENT.md](WEB-PREPARED-SEEK-INCIDENT.md) | October 20 ROG seek failure: subtitle cancellation, Auto repair and qualification. | open |
| [BROWSER-HDR-RESTART-LIFECYCLE-RCA.md](BROWSER-HDR-RESTART-LIFECYCLE-RCA.md) | Close/Resume HDR downgrade, lost DV cancellation, Safari intent, lifecycle. | open |
| [TCL-CANDIDATE-CATALOG-RCA-AND-FIX.md](TCL-CANDIDATE-CATALOG-RCA-AND-FIX.md) | Why TCL Auto rejects capability counts; catalog read-budget failure and one-catalog-per-create fix. | open |
| [TCL-CATALOG-REPAIR-STATUS.md](TCL-CATALOG-REPAIR-STATUS.md) | Decisions, milestones, review evidence, remaining TCL acceptance. | open |
| [COLD-PLAYBACK-AC3-RETEST-RCA.md](COLD-PLAYBACK-AC3-RETEST-RCA.md) | AC3 retest, Resume and startup repair; Fable client-binding and shared-classifier dispositions. | open |
| [COLD-PLAYBACK-SOURCE-SHARING.md](COLD-PLAYBACK-SOURCE-SHARING.md) | Source-sharing evidence and bounded M1 handoff. | open |
| [COLD-PLAYBACK-STARTUP-ASTRA-REVIEW.md](COLD-PLAYBACK-STARTUP-ASTRA-REVIEW.md) | Historical Astra startup RCA review and dispositions. | done |
| [COLD-PLAYBACK-STARTUP-FABLE-REVIEW.md](COLD-PLAYBACK-STARTUP-FABLE-REVIEW.md) | Historical Fable review of the consolidated startup proposal. | done |
| [COLD-PLAYBACK-STARTUP-INCIDENT-20261102.json](COLD-PLAYBACK-STARTUP-INCIDENT-20261102.json) | Credential-free incident timings and observations. | done |
| [COLD-PLAYBACK-STARTUP-RCA-AND-PROPOSAL.md](COLD-PLAYBACK-STARTUP-RCA-AND-PROPOSAL.md) | Cold startup root cause, proposal and 2 s ready / 5 s supported cold acceptance. | open |
| [WebKit report draft](NATIVE-CALLBACK-WEBKIT-REPORT-DRAFT.md) | Unfiled report and native-HLS reproducer. | open |
| [Native callback RCA](NATIVE-CALLBACK-DELIVERY-RCA.md) | Root cause and per-element repair contract. | open |
| [NATIVE-CALLBACK-FABLE-REVIEW.md](NATIVE-CALLBACK-FABLE-REVIEW.md) | Fable P2/P3 dispositions; implementation drafted, final review pending. | open |
| [Startup implementation](PLAYBACK-STARTUP-IMPLEMENTATION-STATUS.md) | Owners, implementation and qualification. | open |
| [PLAYBACK-STARTUP-ASTRA-IMPLEMENTATION-REVIEW.md](PLAYBACK-STARTUP-ASTRA-IMPLEMENTATION-REVIEW.md) | Astra's final implementation review of frozen candidate `2bc1e54e1`; seven findings and the request-changes verdict. | done |
| [PLAYBACK-STARTUP-ASTRA-DISPOSITIONS.md](PLAYBACK-STARTUP-ASTRA-DISPOSITIONS.md) | Source dispositions and outstanding review and qualification evidence for Astra's seven startup findings. | open |
| [PLAYBACK-STALL-RECOVERY-IMPLEMENTATION.md](PLAYBACK-STALL-RECOVERY-IMPLEMENTATION.md) | Bounded October 1 repair: periodic quorum-loss diagnosis, startup/retirement/recovery correctness, VOD delivery truth, agent/Opus review dispositions, one fast-lane PR. | open |
| [PLAYBACK-START-FAILURES-2026-10-13.md](PLAYBACK-START-FAILURES-2026-10-13.md) | Reader contention, native attachment, stale inventory and Apple TV audio; deployment and physical acceptance remain open. | open |
| [BAD-BOYS-APPLE-TV-INTERRUPTIONS-RCA.md](BAD-BOYS-APPLE-TV-INTERRUPTIONS-RCA.md) | Five Apple TV remux interruptions from deploy restarts, quorum fences, rolling retirement and whole-file re-attestation (fixed). | open |
| [HEATED-RIVALRY-S1E5-QUORUM-RCA-AND-FIX.md](HEATED-RIVALRY-S1E5-QUORUM-RCA-AND-FIX.md) | S1E5 outage: WAL correlations and SQL reproduction establish the missing lookup index; reviewed proposal covers migrations, cadence, web recovery. | open |
| [Heated Rivalry quorum build status](HEATED-RIVALRY-S1E5-QUORUM-STATUS.html) | Current implementation phase, review, validation, PR, decisions, cleanup for the quorum repair. | open |
| [MEDIA-COMPATIBILITY-CATALOG.md](MEDIA-COMPATIBILITY-CATALOG.md) | Which 52 media-condition families have incident, reproduction or synthetic evidence, where their fixtures and regressions live, which samples and player checks are still missing? | open |
| [STATUS-HISTORY.md](STATUS-HISTORY.md) | Status history: the `STATUS.md` sections for this folder's efforts, moved verbatim on 2026-09-24 and dated by when each was first recorded; `STATUS.md` keeps a one-line row per section pointing here. | done |
| [PREPARATION-BUFFER-PRESSURE-RCA-AND-IMPLEMENTATION.md](PREPARATION-BUFFER-PRESSURE-RCA-AND-IMPLEMENTATION.md) | October 8 Apple TV freeze from full-title preparation; merged ownership repair and postmerge checks, deployment/device acceptance open. | open |
| [HONEST-MASTER-PLAYLIST.md](HONEST-MASTER-PLAYLIST.md) | M1/M2 landed; bounded M3/M4, retained VOD M5 and copy/encoded preparation implemented. M3/M4 review, unseen-tail publication and device acceptance remain open. | open |
| [MACOS-VIDEO-PROCESSING-DESIGN.md](MACOS-VIDEO-PROCESSING-DESIGN.md) | Proposed native Mac acceleration: shared-memory cost model, VideoToolbox/Metal processing, Jellyfin dependency preservation, P5 hardware-decode experiment, contracts and measured acceptance. | open |
| [MACOS-VIDEO-PROCESSING-IMPLEMENTATION.md](MACOS-VIDEO-PROCESSING-IMPLEMENTATION.md) | Build handoff: package proof, milestone owners, regressions, rollout and independent codec extensions. | open |
| [MACOS-METAL-HDR-ACCEPTANCE-2026-10-12.md](MACOS-METAL-HDR-ACCEPTANCE-2026-10-12.md) | Accepted five-part HDR10 Metal/CPU comparison; broader playback follow-ups remain open. | open |
| [Metal HDR evidence manifest](evidence/macos-metal-hdr-20261012/evidence-manifest.json) · [all text receipts](evidence/macos-metal-hdr-20261012/text-receipts.tar.gz) | Checksum-indexed captures, logs and API/CI/landing receipts; screenshots kept privately on PR #1038. | done |
| [MACOS-VIDEO-PROCESSING-STATUS.md](MACOS-VIDEO-PROCESSING-STATUS.md) | Completed supported implementation and hardware qualification; final QSV closeout PR, exact evidence, decisions and separate broader acceptance. | done |
| [MACOS-VIDEO-PROCESSING-EVIDENCE.md](MACOS-VIDEO-PROCESSING-EVIDENCE.md) | Processing, subtitle/font, Linux SDK and AMD evidence, dependency identities and retained failures. | open |
| [Active-font release and API evidence](evidence/macos-video-20261008/font-active-e9fd-evidence.tar.gz) | Matched release/symbols and actual native subtitle delivery while inactive font configuration changes; performance remains separate. | open |
| [Linux SDK and compiler evidence](evidence/macos-video-20261008/linux-sdk-and-compile-evidence.tar.gz) | Source-bound SDK, Linux compilation and runtime dependencies; acceptance open. | open |
| [Linux producer and sealed-parser build evidence](evidence/macos-video-20261008/linux-producer-parser-build-evidence.tar.gz) | Bookworm producer and static AC-4 parser builds; acceptance open. | open |
| [Linux package audit evidence](evidence/macos-video-20261008/linux-package-audit-evidence.tar.gz) | Producer/parser identities, runtime packages and ELF closure; acceptance open. | open |
| [Merged-source compiler evidence](evidence/macos-video-20261008/merged-c10-compile-evidence.tar.gz) | Exact current-main integration checks on Mac and Linux, with the bounded hook continuation retained; no unit or runtime qualification claim. | open |
| [Merged Mac release and API evidence](evidence/macos-video-20261008/final-c10-release-api-evidence.tar.gz) | Exact merged release/symbols and focused subtitle/caption API delivery; interrupted timing results remain unqualified. | open |
| [Complete subtitle performance evidence](evidence/macos-video-20261008/final-c10-subtitle-performance-evidence.tar.gz) | Eight uninterrupted CPU/GPU complete-graph comparisons with frame/timestamp validation, exact timing/child-CPU medians and measurement limits. | open |
| [Intel strict-P5 evidence](evidence/macos-video-20261008/intel-strict-p5-evidence.tar.gz) | Intel strict-P5 and 64×64 QSV findings; NVIDIA/deployment remain unqualified. | open |
| [QSV shipping dependency evidence](evidence/macos-video-20261008/qsv-shipping-dependency-evidence.tar.gz) | Exact installer and both shipping-stage builds preserve audited providers while removing the competing Debian Media SDK; paired Intel hardware acceptance is retained below. | done |
| [Intel QSV shipping qualification](evidence/macos-video-20261008/intel-qsv-shipping-qualification-evidence.tar.gz) | Shipping image passes all 32 raw controls and forced-QSV ordinary-API delivery; daemon control, runtime identities and cleanup retained. | done |
| [MACOS-VIDEO-PROCESSING-REVIEW.md](MACOS-VIDEO-PROCESSING-REVIEW.md) | Proposal and implementation review, findings and dispositions. | open |
| [CODEC-AND-GPU-QUALIFICATION.md](CODEC-AND-GPU-QUALIFICATION.md) | Codec/GPU corpus, typed output contract, VUI/scoring, rolling-output census and separate graph/device acceptance. | open |
| [S11-INTERNAL-ROLLING-CELLS-2026-10-02.md](S11-INTERNAL-ROLLING-CELLS-2026-10-02.md) | Sanitized source/digest ledger for 16 internal rolling cells, failed attempts and public/film/device qualification limits. | done |
| [PROCESS-OUTPUT-CAPTURE-AND-SCAN-PROBE-BOUNDS.md](PROCESS-OUTPUT-CAPTURE-AND-SCAN-PROBE-BOUNDS.md) | DV Profile 5 refusal and dead media-origin probe; `output_job_owned` repair, caller audit and bounded library scan probe. | built |
| [MEDIA-BODY-BUFFERS.md](MEDIA-BODY-BUFFERS.md) | Storage-read sizing and implemented HLS batch coordination with unchanged 4 KiB delivery proof; ownership, regression contracts and remaining throughput evidence. | open |
| [MEDIA-WRITE-STALL-GUARD.md](MEDIA-WRITE-STALL-GUARD.md) | HLS pump timers free handles, not sockets; transport write-stall guard, disabled by default with Developer prerequisites. | open |
| [DV-STRIP-TRIAL-PROBE.md](DV-STRIP-TRIAL-PROBE.md) | Two-second per-file `dovi_rpu=strip` trial, unit-type fallback for unreadable SEI and `probe_json` verdict consumed by argv builders. | open |
| [ENCODED-VOD-HOLD-AND-RELEASE.md](ENCODED-VOD-HOLD-AND-RELEASE.md) | SIGSTOP hold past encoded ahead horizon, low-water release via `Admissions::live_is_waiting`, scheduler tests first. | open |
| [FONT-ATTESTATION-AND-BLOCKING-IO.md](FONT-ATTESTATION-AND-BLOCKING-IO.md) | Move font/engine `stat` loops off runtime and freeze burn-recipe fontconfig identity. | open |
| [FFMPEG-SPAWN-UNIFICATION.md](FFMPEG-SPAWN-UNIFICATION.md) | Unified HLS/VOD/remux spawn path and strict progress-line classifier. | open |
| [ENCODER-RATE-CONTROL-DEFAULTS.md](ENCODER-RATE-CONTROL-DEFAULTS.md) | Per-encoder CRF/QVBR vs ABR evidence before default changes; HDR10 policy and VBV remain separate. | open |
| [TONE-MAP-CENSUS.md](TONE-MAP-CENSUS.md) | Operator census of each GPU/encoder graph against the CPU chain on authored PQ signals; feeds ruling R2. | built |
| [TONE-MAP-CHAIN-CORRECTIONS.md](TONE-MAP-CHAIN-CORRECTIONS.md) | 2026-09-20 review plan: the hardware-download metadata test first, then MaxCLL at scan, explicit `peak=`, gamut before curve, dither, with an image-comparison protocol. | open |
| [INTERLACE-IN-THE-MEDIA-CONTRACT.md](INTERLACE-IN-THE-MEDIA-CONTRACT.md) | Field order contract, deinterlace/frame policy, Live TV field-rate bitrate fix and fixture acceptance. | open |
| [AUDIO-RESOLVED-INDEPENDENTLY.md](AUDIO-RESOLVED-INDEPENDENTLY.md) | Plan for independent audio negotiation through recipes, manifests and handoffs. | open |
| [AUDIO-TRANSPORT-PARITY-PLAN.md](AUDIO-TRANSPORT-PARITY-PLAN.md) | Copy the soundtrack whenever the route can take it, best supported quality otherwise, the same on every transport. | building |
| [AUDIO-CARRIER-QUALIFICATION.md](AUDIO-CARRIER-QUALIFICATION.md) | Which packager may copy which codec, per player build, and the receipt each cell needs. | open |
| [AUDIO-DOWNMIX-SYNTHETIC-QUALIFICATION.md](AUDIO-DOWNMIX-SYNTHETIC-QUALIFICATION.md) | Shipped Jellyfin 8.1.3 per-side synthetic downmix measurements, clipping and AAC limiter margin; no real-content, listening, device or output enablement claim. | open |
| [AUDIO-DOWNMIX-REAL-CONTENT-QUALIFICATION.md](AUDIO-DOWNMIX-REAL-CONTENT-QUALIFICATION.md) | Stereo downmix on real content: the incumbent fold clipped and AC-3/E-AC-3 applied stored levels; shipped float matrix with a −4 dBFS limiter, its encoded-VOD join proof. | open |
| [VOD-BFRAMES-TIMELINE-DESIGN.md](VOD-BFRAMES-TIMELINE-DESIGN.md) | Strict presentation-grid implementation and optional signed-offset software B-frames; no-reorder default, per-family/client qualification and remaining evidence. | open |
| [DECODE-FACTS-GATE-AND-FALLBACK.md](DECODE-FACTS-GATE-AND-FALLBACK.md) | 2026-09-20 review plan: instrumenting the decode-fact gate, amortising immutable-image validation without losing tamper checks, classifying fallback reasons. | open |
| [TRANSCODE-DECOMPOSITION-PLAN.md](TRANSCODE-DECOMPOSITION-PLAN.md) | Built extraction and all three removal consumers; delegated lifecycle/seam decisions and retained evidence. Optional registry evaluation is deferred; S-05 physical acceptance remains open. | built |
| [ATSC3-AUDIO-STARTUP-RCA-AND-FIX.md](ATSC3-AUDIO-STARTUP-RCA-AND-FIX.md) | Why immersive AC-4 and delayed AC-3 broke live starts, what the fixes preserve, why the 103.1 capture cannot initialize its decoder. | open |
| [ATSC 3.0 live audio repair status](ATSC3-AUDIO-STARTUP-STATUS.html) | Implementation, single adversarial review, final fast lane, merge and outstanding live acceptance. | open |
| [LIVE-TV-SLOTS-BUSY-OVER-BACKGROUND-RCA.md](LIVE-TV-SLOTS-BUSY-OVER-BACKGROUND-RCA.md) | Why idle tuners reported busy: subtitle backfill blocked admission; pool policy and refusal classification fixes. | built |
| [LIVE-TV-DIRECT-PLAY-AND-SURROUND.md](LIVE-TV-DIRECT-PLAY-AND-SURROUND.md) | Why ATSC 1.0 was encoded in stereo; copy-first selection, AAC channels, Android MPEG-2 and an open aspect-ratio report. | built |
| [RESUME-ROLLING-PUBLICATION-RCA.md](RESUME-ROLLING-PUBLICATION-RCA.md) | Why resume failed across clients: rolling-engine fallback, unopened web MediaSource and progress update erasing position after failed startup. | open |
| [PLAYBACK-STARTUP-LATENCY-M2-20261002.json](PLAYBACK-STARTUP-LATENCY-M2-20261002.json) | Candidate floor rejection arithmetic and bounded generated hls.js startup sweep; continuity/native qualification state. | open |
| [PLAYBACK-STARTUP-LATENCY-M0-20261002.md](PLAYBACK-STARTUP-LATENCY-M0-20261002.md) | Native Safari preparation/publication incident and review-reported index backlog, with evidence limits. | done |
| [PLAYBACK-STARTUP-LATENCY-M0-20261002.json](PLAYBACK-STARTUP-LATENCY-M0-20261002.json) | Sanitized retained phase receipt for the native Safari incident; no successful presentation claim. | done |
| [PLAYBACK-STARTUP-LATENCY-REVIEW-20261002.md](PLAYBACK-STARTUP-LATENCY-REVIEW-20261002.md) | Supplied proposal review, single final implementation review and conservative admission disposition. | done |
| [HDR-CONTENT-LIGHT-INDEX.md](HDR-CONTENT-LIGHT-INDEX.md) | Why changing HDR light-level metadata forced rolling startup, indexed-copy metadata repair. | open |
| [PLAYBACK-STARTUP-LATENCY-MEASUREMENTS.md](PLAYBACK-STARTUP-LATENCY-MEASUREMENTS.md) | Phase origins, incident replay, index/resource observations, transport limits, A-M0 startup lab with its decision rule. | open |
| [PLAYBACK-STARTUP-LATENCY-BUILD.md](PLAYBACK-STARTUP-LATENCY-BUILD.md) | Sol handoff: clone, CI/CD rulings, milestones, one reviewed PR, fast lane, merge, cleanup. | open |
| [PLAYBACK-STARTUP-LATENCY-IMPLEMENTATION.md](PLAYBACK-STARTUP-LATENCY-IMPLEMENTATION.md) | Runtime contract: measured 14.2 s start, index availability, publication policy, client acceptance. | open |
| [STARTUP-AND-TONE-MAP-BUILD-HANDOFF.md](STARTUP-AND-TONE-MAP-BUILD-HANDOFF.md) | Reviewed rev 6 handoff: 8 s encoded rolling target, fewer create-path quorum reads and operator tone-map census before changes. | open |
| [PLAYBACK-STARTUP-PATH-FINDINGS.md](PLAYBACK-STARTUP-PATH-FINDINGS.md) | Play-to-first-frame waits across routes: fixed 40 ms consistent-read ACK stall and web scrim, plus ranked remaining waits and owners. | open |
| [PLAYBACK-STARTUP-LATENCY-REVIEW.md](PLAYBACK-STARTUP-LATENCY-REVIEW.md) | Independent adversarial plan review, three findings and verified dispositions. | open |
| [Playback startup build status](PLAYBACK-STARTUP-LATENCY-STATUS.html) | Live Sol build status: phase, PR, evidence, review, lane, decisions. | open |
| [SEEK-SCRATCH-RESERVATIONS-RCA-AND-FIX.md](SEEK-SCRATCH-RESERVATIONS-RCA-AND-FIX.md) | Why seeks refuse playback and reap the incumbent: retained reservations and poisoned control snapshots. | open |
| [WEB-SEEK-LATENCY-RCA-AND-FIX.md](WEB-SEEK-LATENCY-RCA-AND-FIX.md) | October 2 VOD loader deadlock, false seek-presentation evidence and native rolling reopen latency: controlled causal evidence, proposed repair and adversarial review. | open |
| [Web seek incident evidence](../evidence/web-seek-rca-2026-10-02.json) · [mechanism replay](../evidence/web-seek-mechanism-replay.cjs) | Sanitized live seek traces, same-session loader intervention and executable incident-source mechanisms. | done |
| [SEEK-SCRATCH-RESERVATIONS-IMPLEMENTATION.md](SEEK-SCRATCH-RESERVATIONS-IMPLEMENTATION.md) | The build order for that repair: one scratch ledger, writer barrier, exact release grace, growing reservations, ownership boundaries and the evidence each unit owes. | open |
| [Seek scratch reservations status](SEEK-SCRATCH-RESERVATIONS-STATUS.html) | Live ledger for the effort: unit state, base and compiler, evidence, review, fast lane and deployment. | open |
| [Seek scratch reservations receipt](../evidence/seek-scratch-reservations-receipt-2026-09-20.md) | Base/compiler, accounting and release proofs, regression mapping, failures and remaining acceptance. | open |
| [FFmpeg HLS write boundary receipt](../evidence/ffmpeg-hls-write-boundary-receipt-2026-09-24.md) | The loopback muxer's per-piece reservation, hole repair and proofs. | open |
| [FFMPEG-SCRATCH-SINK-IMPLEMENTATION.md](FFMPEG-SCRATCH-SINK-IMPLEMENTATION.md) | Historical design proposal for the owned FFmpeg write boundary; use the receipt above for the implemented mechanism and proof. | done |
| [MKV-DURATION-AND-APPLE-SLIDING-HLS-RCA-AND-FIX.md](MKV-DURATION-AND-APPLE-SLIDING-HLS-RCA-AND-FIX.md) | Why one valid MKV was denied immutable VOD, why its rolling fallback violated AVFoundation's playlist-update deadline, packet-duration plus sliding-HLS repair contracts. | open |
| [MKV-DURATION-AND-SLIDING-HLS-IMPLEMENTATION.md](MKV-DURATION-AND-SLIDING-HLS-IMPLEMENTATION.md) | Build contract for MKV admission, packet evidence, publication timing and acceptance. | open |
| [MKV-DURATION-AND-SLIDING-HLS-STATUS.md](MKV-DURATION-AND-SLIDING-HLS-STATUS.md) | Live package, compiler, review, qualification, production-authorization ledger for the MKV-duration and sliding-HLS repair. | open |
| [APPLE-TV-FORWARD-SKIPS-STATUS.md](APPLE-TV-FORWARD-SKIPS-STATUS.md) | Live implementation, review, focused-proof, fast-lane and merge ledger for cumulative rolling-publication pacing and Apple TV position continuity. | open |
| [APPLE-TV-FORWARD-SKIPS-RCA.md](APPLE-TV-FORWARD-SKIPS-RCA.md) | Why rolling media advancing faster than playback made Apple TV skip forward, with production and AVPlayer replay evidence. | done |
| [APPLE-TV-FORWARD-SKIPS-IMPLEMENTATION.md](APPLE-TV-FORWARD-SKIPS-IMPLEMENTATION.md) | Historical build contract; see status above for delivery evidence. | done |
| [CONTENT-ANALYSIS-REPAIR-STATUS.md](CONTENT-ANALYSIS-REPAIR-STATUS.md) | Live implementation ledger for selected-video completion, bounded retry, exact-identity repair, review, promotion. | open |
| [CONTENT-ANALYSIS-FAILURES-RCA-AND-FIX.md](CONTENT-ANALYSIS-FAILURES-RCA-AND-FIX.md) | Why complete video indexes were labelled incomplete: fleet evidence, selected-stream duration, timeout policy, recovery constraints. | open |
| [CONTENT-ANALYSIS-FAILURES-ADVERSARIAL-REVIEW.md](CONTENT-ANALYSIS-FAILURES-ADVERSARIAL-REVIEW.md) | Independent design review that found retry expiry and lost video identity before implementation. | done |
| [CONTENT-ANALYSIS-FAILURES-IMPLEMENTATION.md](CONTENT-ANALYSIS-FAILURES-IMPLEMENTATION.md) | Build contract for selected-video completion, typed diagnostics, bounded retry cycles, exact-identity recovery, migrations, tests, rollout. | open |
| [HEVC-IN-BAND-PARAMETER-SETS.md](HEVC-IN-BAND-PARAMETER-SETS.md) | Why a chunk-encoded WEB-DL copies with pink and green blotches, why PR #535 never shipped, per-file census that keeps redefined parameter sets in band. | open |
| [HEVC-SAMPLE-ENTRY-STATUS.md](HEVC-SAMPLE-ENTRY-STATUS.md) | Live execution ledger for the HEVC sample-entry admission repair: implementation, evidence, review, promotion state. | open |
| [SAFARI-DIAGNOSIS-AND-FIX.md](SAFARI-DIAGNOSIS-AND-FIX.md) | Why HEVC-in-MP4 admission fails on Safari, decoder evidence behind the repair, accepted review findings. | open |
| [HEVC-SAMPLE-ENTRY-IMPLEMENTATION.md](HEVC-SAMPLE-ENTRY-IMPLEMENTATION.md) | Executable contract for source sample-entry facts, compatible packaging, client admission, downgrade safety, focused acceptance. | open |
| [HEVC sample-entry qualification receipt](../evidence/hevc-sample-entry-qualification-2026-09-16.md) | Exact reviewed head, focused commands and counts, F1–F10 disposition, rollout order, physical-evidence limits for PR #337. | built |
| [TCL-PROBE-MISMATCH-RCA-AND-FIX.md](TCL-PROBE-MISMATCH-RCA-AND-FIX.md) | Why one added E-AC-3 Atmos profile refused a whole movie, what shipped to admit it, why report equality is the wrong source-verification contract. | built |
| [Probe compatibility replay](../evidence/probe-compatibility-replay.py) | Runs the deployed and shipped source-probe comparators side by side, on a synthetic pair or on two real FFprobe documents. | built |
| [STREAMING-RELIABILITY-IMPLEMENTATION.md](STREAMING-RELIABILITY-IMPLEMENTATION.md) | Two-wave reliability effort: quality preservation, truthful recovery, first-play preparation, task ownership and finite qualification. | open |
| [STREAMING-SHARED-INDEX-HANDOFF.md](STREAMING-SHARED-INDEX-HANDOFF.md) | Sol work package for exact shared Dolby Vision indexes and bounded first-play measurements. | open |
| [STREAMING-WEB-RECOVERY-HANDOFF.md](STREAMING-WEB-RECOVERY-HANDOFF.md) | Sol work package for truthful web stall evidence, recipe-preserving recovery and native parity. | open |
| [VOD-PRESENTATION-PLAN.md](VOD-PRESENTATION-PLAN.md) | Film-based VOD programme; §13 tracks the F1/N2 shared-zero, byte-fallback and entry-scoped landing repair separately from device/fleet acceptance. | open |
| [VOD-PRESENTATION-PLAN-REVIEW.md](VOD-PRESENTATION-PLAN-REVIEW.md) · [response](VOD-PRESENTATION-PLAN-REVIEW-RESPONSE.md) | Six contracts that were not buildable, answers to them. | done |
| [VOD-PRESENTATION-IMPLEMENTATION-HANDOFF.md](VOD-PRESENTATION-IMPLEMENTATION-HANDOFF.md) | How to build the plan without breaking the live path. | open |
| [VOD-PRESENTATION-M0-REVIEW-BRIEF.md](VOD-PRESENTATION-M0-REVIEW-BRIEF.md) | Three normative sentences re-decided before M1. | done |
| [VOD-M0-ISSUES.md](VOD-M0-ISSUES.md) | Every issue M0 found. | done |
| [VOD-M2-QUESTIONS.md](VOD-M2-QUESTIONS.md) | The M2 questions and how each was ruled. | done |
| [VOD-M3-HANDOFF.md](VOD-M3-HANDOFF.md) | Serving from the plan — the first code on the live path. | built |
| [VOD-M4-HANDOFF.md](VOD-M4-HANDOFF.md) | Web adoption and release acceptance. | built |
| [VOD-CUTOVER.md](VOD-CUTOVER.md) | Historical VOD-only cutover; superseded by the retained first-play fallback. | done |
| [VOD-ENCODING.md](VOD-ENCODING.md) | How immutable transcode and subtitle-burn VOD produce and verify the bytes named by a playlist. | built |
| [VOD-SEEK-STORM-ACCEPTANCE-HANDOFF.md](VOD-SEEK-STORM-ACCEPTANCE-HANDOFF.md) | Restoring the seek-storm case that CI disabled 2026-08-26. | open |
| [VOD-STALL-ACCEPTANCE-HANDOFF.md](VOD-STALL-ACCEPTANCE-HANDOFF.md) | Restoring the bandwidth-recovery case; blocked on a device measurement. | open |
| [VOD-STEADY-ACCEPTANCE-HANDOFF.md](VOD-STEADY-ACCEPTANCE-HANDOFF.md) | Restoring the steady-play case that CI disabled 2026-08-26. | open |
| [STREAMING-RELIABILITY-REVIEW.md](STREAMING-RELIABILITY-REVIEW.md) | Keeping the stream alive while its future changes. | done |
| [STREAMING-RELIABILITY-STATUS.md](STREAMING-RELIABILITY-STATUS.md) | Review, repair and promotion status of that effort. | open |
| [WEB-HLS-STARTUP-RECOVERY-STATUS.md](WEB-HLS-STARTUP-RECOVERY-STATUS.md) | Implementation, review, qualification, promotion status for delayed-manifest web startup recovery. | open |
| [WEB-HLS-STARTUP-RECOVERY-IMPLEMENTATION.md](WEB-HLS-STARTUP-RECOVERY-IMPLEMENTATION.md) | Build contract for unloaded-manifest recovery, bounded startup retries, cause-correct decoder reporting. | open |
| [WEB-PLAYBACK-FREEZE-RECOVERY-IMPLEMENTATION.md](WEB-PLAYBACK-FREEZE-RECOVERY-IMPLEMENTATION.md) | Free Fall playback repair: loader ownership, stable init identity and scoped drift verdicts, binary refusals, causal Auto quality. | open |
| [WEB-HELD-SEEK-STALL-RCA.md](WEB-HELD-SEEK-STALL-RCA.md) | Why one held Right Arrow became two client commits but one source change, how a refilled presentation wait spent recovery too early, live implementation status. | open |
| [NATIVE-HLS-STARTUP-RCA.md](NATIVE-HLS-STARTUP-RCA.md) | Why native Safari turned a temporarily unavailable playlist into a codec failure and source-rescan refusal. | open |
| [NATIVE-HLS-STARTUP-IMPLEMENTATION.md](NATIVE-HLS-STARTUP-IMPLEMENTATION.md) | Build contract for native-HLS readiness, bounded reload, joinable source preparation, three-client parity. | open |
| [SAFARI-SEEK-IMPLEMENTATION.md](SAFARI-SEEK-IMPLEMENTATION.md) | Build contract for native seek evidence, viewer preparation, shared I/O admission, reproducible runtime inputs, bounded rolling coverage. | open |
| [SAFARI-SEEK-STATUS.md](SAFARI-SEEK-STATUS.md) | Current Safari seek implementation, validation, review, promotion state. | open |
| [Native Safari seek fixture evidence](../evidence/safari-seek-native-2026-09-29.json) | Served playlists, media generator identity, native buffered/seekable/landing snapshots for four synthetic variants. | done |
| [Native startup replay](../evidence/native-startup-replay.cjs) | Replays the native-HLS startup controller against delayed publication without private media or a running server. | open |
| [STREAMING-RELIABILITY-HANDOFF.md](STREAMING-RELIABILITY-HANDOFF.md) | The remaining work, for the next streaming agent. | open |
| [STREAMING-CONTINUATION-HANDOFF.md](STREAMING-CONTINUATION-HANDOFF.md) | The continuation-session workflow, branch state, integration queue for streaming reliability. | open |
| [PLAYBACK-CAPS-V2-PLAN.md](PLAYBACK-CAPS-V2-PLAN.md) | Highest deliverable grade, negotiated rather than guessed. | open |
| [PLAYBACK-CAPS-V2-M0.md](PLAYBACK-CAPS-V2-M0.md) | The M0 measurements taken on lab4, 2026-08-30. | done |
| [MEDIA-BADGES-PLAN.md](MEDIA-BADGES-PLAN.md) | Making the play menu tell the truth about HDR and Dolby Vision. | built |
| [M5A-CLIENT-BADGE-HANDOFF.md](M5A-CLIENT-BADGE-HANDOFF.md) | The `DV P7 → DV P8` badge in the Apple and Android clients. | built |
| [M5A-VERIFICATION-ON-LAB4.md](M5A-VERIFICATION-ON-LAB4.md) | The container-truth check that has to run on real media. | open |
| [M5B_STATUS.md](M5B_STATUS.md) | Permanent Dolby Vision Profile 7 conversion — what merged. | built |
| [M5-VERIFICATION-PROMPT.md](M5-VERIFICATION-PROMPT.md) | Fleet verification: the first converted stream a browser ever plays. | open |
| [ANDROID-DV-CONVERSION-RCA-AND-FIX.md](ANDROID-DV-CONVERSION-RCA-AND-FIX.md) | Why a capable Lenovo received the HDR base instead of converted Profile 8.1, bounded repair. | open |
| [ANDROID-DV-CONVERSION-IMPLEMENTATION.md](ANDROID-DV-CONVERSION-IMPLEMENTATION.md) | Live build and acceptance record for request-scoped Profile 7 conversion, native-DV progressive packaging, Android HLS retention. | open |
| [HEVC-COLOR-FIX-STATUS.html](HEVC-COLOR-FIX-STATUS.html) | Current implementation, decision, review and merge status for the HEVC color repair. | open |
| [HEVC-COLOR-CORRUPTION-RCA-AND-FIX.md](HEVC-COLOR-CORRUPTION-RCA-AND-FIX.md) | Why copied HEVC turns pink and green, matched-pixel reproduction, implemented proof-before-stripping containment with an unrestricted Developer override. | open |
| [HEVC-COLOR-CORRUPTION-REVIEW.md](HEVC-COLOR-CORRUPTION-REVIEW.md) | Independent adversarial review of the HEVC color diagnosis and implementation, with objections, amendments and remaining delivery gates. | open |
| [DV-P5-APPLE-START-REPAIR.md](DV-P5-APPLE-START-REPAIR.md) | Why a P5 Apple TV start fails before publication, matching-tuple header repair, per-sample rolling guard, adversarial findings and qualification limits. | built |
| [DV-DELIVERY-FINDINGS.md](DV-DELIVERY-FINDINGS.md) | Why Dolby Vision titles arrive as HDR10 or lower. | open |
| [DV-SELECTION-PATHS.md](DV-SELECTION-PATHS.md) | Current DV delivery, enhancement, decoder/encoder, proof and fallback decisions; source/test anchors and acceptance limits. | live |
| [DV_HDR_PROCESSING_PLAN.md](DV_HDR_PROCESSING_PLAN.md) | FEL-aware DV to HDR10 and Profile 7 to 8.1 proposal: quality measurements, controls and fallbacks. | open |
| [DV_HDR_PROCESSING_BUILD.md](DV_HDR_PROCESSING_BUILD.md) | Sol 6.1 implementation handoff: backend feasibility, integration contracts, benchmarks and qualification. | open |
| [DV_HDR_PROCESSING_REVIEW.md](DV_HDR_PROCESSING_REVIEW.md) | Adversarial findings and dispositions for the DV processing proposal and build handoff; cleared for M0 feasibility only. | done |
| [DV_HDR_PROCESSING_FEASIBILITY.md](DV_HDR_PROCESSING_FEASIBILITY.md) | Sol 6.1 M0 reuse findings: existing DV/FEL renderers, P8.1 recipe, metric checks and unproven boundaries. | open |
| [DV_HDR_M1_CONTRACTS.md](DV_HDR_M1_CONTRACTS.md) | Approved additive M1 type, frame-coverage, graph and recovery-episode contracts; initial slice kept the production registry empty. | open |
| [DV_HDR_PROCESSING_STATUS.md](DV_HDR_PROCESSING_STATUS.md) | Processing and acceptance ledger. | open |
| [HDR-ENHANCEMENT-SOURCE-BUDGET.md](HDR-ENHANCEMENT-SOURCE-BUDGET.md) | Source budgets and coded limits. | open |
| [DV-FOLLOWUPS-HANDOFF.md](DV-FOLLOWUPS-HANDOFF.md) | What is left after the HDR10-E work, for any agent: the Pixel HLS/Animals branch, FEL→8.1 for DV displays, display-targeted PR A, small open items, with branches, files, tests and merge lines. | open |
| [DM-PRECISION-STATUS.md](DM-PRECISION-STATUS.md) | Shader PQ precision repair, rejected CM v2.9 affine experiment, ownership and merge evidence. | done |
| [DISPLAY-TARGETED-DV-BUILD.md](DISPLAY-TARGETED-DV-BUILD.md) | A–F implementation, source-pinned qualification matrix, checkpoint history, promotion and physical accuracy acceptance. | in progress |
| [DISPLAY-TARGETED-DV-QUALIFICATION-HISTORY.md](DISPLAY-TARGETED-DV-QUALIFICATION-HISTORY.md) | Historical display-target source checkpoints and qualification records, retained verbatim with original attribution. | historical |
| [DISPLAY-TARGETED-DV-TRIM-CONTRACT.md](DISPLAY-TARGETED-DV-TRIM-CONTRACT.md) | Superseded stub: the never-merged Annex B.3 RGB trim candidate, replaced by the closed-form display management of the build plan's phase 2. | superseded |
| [DV-ENHANCEMENTS-NOT-YET-BUILT.md](DV-ENHANCEMENTS-NOT-YET-BUILT.md) | Unbuilt Dolby Vision enhancements (HDR10+ from L1, DV→SDR trims, MEL, P5, more routes) and their cost. | open |
| [DV_HDR_REPAIR_LOG.md](DV_HDR_REPAIR_LOG.md) | Running log of the fleet HDR repair (`effort/dv-hdr-repair`): reproduced failures, repair rounds R1 onward, acceptance still owed. | open |
| [DV fixture recipes](../evidence/dv-processing-2026-10-09/dv-fixture-reproduction.tar.gz) · [archive receipt](../evidence/dv-processing-2026-10-09/fixture-archive-receipt.json) | Reproduce and verify the synthetic acceptance sources (no generated or private media). | built |
| [DV_HDR_BACKEND_CONTROLS.md](DV_HDR_BACKEND_CONTROLS.md) | Reproduce reviewed synthetic libplacebo and DoViBaker pixel controls; exact build evidence and limits. | open |
| [Parsed metadata and authoring controls](DV_HDR_AUTHORING_CONTROLS.md) | Reproduce parsed-RPU rendering and synthetic reconstructed-base authoring; completed mechanics versus timing, nonlinear and conformance gaps. | open |
| [DV_HDR_DECODED_LAYER_CONTROLS.md](DV_HDR_DECODED_LAYER_CONTROLS.md) | Reproduce reviewed encoded BL/EL/RPU association, B-frame timing, stale-metadata refusal and accepted-frame rendering controls. | open |
| [DV_HDR_TIMELINE_CONTROLS.md](DV_HDR_TIMELINE_CONTROLS.md) | Reproduce bounded VFR, real seek/preroll and timestamp-epoch controls with stored-duration, lifecycle and failure-status evidence. | open |
| [DV_HDR_RPU_REUSE_CONTROLS.md](DV_HDR_RPU_REUSE_CONTROLS.md) | Reviewed explicit mapping reuse, cache/reset refusals, input-bound execution and retained-prerequisite replay. | open |
| [DV_HDR_COMBINED_CONTROLS.md](DV_HDR_COMBINED_CONTROLS.md) | Reviewed finite P7/FEL source-to-HDR10 chain, actual output/timing, numerical limits and remaining movie integration. | open |
| [DV-GPU-QUALIFICATION-AND-PLAYBACK-INFO.md](DV-GPU-QUALIFICATION-AND-PLAYBACK-INFO.md) | Per-vendor FEL qualification and skip reasons. | open |
| [FEL-P81-RECONSTRUCTION.md](FEL-P81-RECONSTRUCTION.md) | Reconstructed Profile 8.1: admission, truthfulness, proofs, route recipe, per-title qualification. | open |
| [DV_PROCESSING_TOOLS.md](DV_PROCESSING_TOOLS.md) | Build and run the bounded streaming FEL reconstruction and P8.1 authoring helpers; remaining serving limits. | open |
| [DV_HDR_NONIDENTITY_CONTROLS.md](DV_HDR_NONIDENTITY_CONTROLS.md) | Reproduce reviewed affine FEL reconstruction and P8.1 repeated-reshape controls, separate HDR10-base checks and exact replay provenance. | open |
| [DV-DISK-CONVERSION-DIAGNOSIS.md](DV-DISK-CONVERSION-DIAGNOSIS.md) | Why the on-disk conversion never completes, proposal. | open |
| [QUEUE-REPAIR-VERIFICATION-PROMPT.md](QUEUE-REPAIR-VERIFICATION-PROMPT.md) | Did the fragment-index queue come back, stay back? | open |
| [DECODER_SELECTION_AND_RECOVERY_PLAN.md](DECODER_SELECTION_AND_RECOVERY_PLAN.md) | An explicit decoder choice and recovery path for each producer. | open |
| [DECODER-EFFORT-HANDOFF.md](DECODER-EFFORT-HANDOFF.md) | Picking the decoder effort up: what blocks it, what is left, how to work here, traps it already fell into. | open |
| [DECODER-M8-HANDOFF.md](DECODER-M8-HANDOFF.md) | Running the remaining hardware, workload, latency, concurrency, three-client evidence after the decoder implementation merged. | open |
| [AVI_VIDEOTOOLBOX_REVIEW_DECISION.md](AVI_VIDEOTOOLBOX_REVIEW_DECISION.md) | The VideoToolbox decode fix to build, follow-up it requires. | open |
| [VideoToolbox live-TV repair status](LIVE-TV-VIDEOTOOLBOX-STATUS.html) | Current branch, implementation, review, validation and merge progress for the ATSC 1.0 caption repair. | open |
| [ATSC 1.0 VideoToolbox root cause and repair](LIVE-TV-VIDEOTOOLBOX-ATSC1-ROOT-CAUSE-AND-FIX.md) | Reproduction, current-main implementation, review dispositions and final local validation for caption-triggered encoding failures. | built |
| [VideoToolbox file-caption follow-up](VIDEOTOOLBOX-CAPTION-VOD-FOLLOWUP.md) | Caption SEI and held-clock root causes, corrected normal VOD preservation, initial-padding oracle and remaining lifecycle qualification. | open |
| [APPLE-PACING-HOLD-FREEZE-ROOT-CAUSE.md](APPLE-PACING-HOLD-FREEZE-ROOT-CAUSE.md) | Why Apple and web HLS froze on a pacing hold, repair contract. | built |
| [STUTTER-4K.md](STUTTER-4K.md) | 4K copy-path stutter: what it is, what it isn't, what to try next. | open |
| [SEGMENTER-PLAN.md](SEGMENTER-PLAN.md) | GOP-aware segmenting — zero boundary drops on the copy path. | built |
| [DISPLAY-AWARE-AUTO-QUALITY-PLAN.md](DISPLAY-AWARE-AUTO-QUALITY-PLAN.md) | Auto plan for smooth playback and display-appropriate transcodes across clients. | open |
| [DISPLAY-AWARE-AUTO-QUALITY-REVIEW.md](DISPLAY-AWARE-AUTO-QUALITY-REVIEW.md) | Plan review findings, dispositions and remaining qualification risks. | open |
| [DISPLAY-AWARE-AUTO-QUALITY-OPUS-HANDOFF.md](DISPLAY-AWARE-AUTO-QUALITY-OPUS-HANDOFF.md) | Independent review request and evidence to challenge. | open |
| [DISPLAY-AWARE-AUTO-QUALITY-OPUS-REVIEW.md](DISPLAY-AWARE-AUTO-QUALITY-OPUS-REVIEW.md) | Review artifact wrapper and reconciliation. | done |
| [DISPLAY-AWARE-AUTO-QUALITY-OPUS-REVIEW.txt](DISPLAY-AWARE-AUTO-QUALITY-OPUS-REVIEW.txt) | Original review: four P1 and ten P2 findings with source evidence. | done |
| [ADAPTIVE-QUALITY.md](ADAPTIVE-QUALITY.md) | The design for bandwidth-aware streaming. | live |

## Notes moved from the front of the docs index

DV final bounded serving evidence: [HTTP summary](../evidence/dv-processing-2026-10-09/http-summary.json) and [artifact manifest](../evidence/dv-processing-2026-10-09/http-manifest.json) — retained local synthetic results and failed attempts; full promotion evidence belongs to PR #968.
