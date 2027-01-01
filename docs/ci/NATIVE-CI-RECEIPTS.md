# Native CI receipts — retain passing tests when their inputs match

**Status:** built · **Decision:** Paul, 2026-10-28 · **Scope:** main fast lane; the TV journeys and tray checks of `ci.yml`

Companion to [Python unit receipts](PYTHON-UNIT-PR-RECEIPTS.md) and
[the development pipeline](../DEVELOPMENT_PIPELINE.md). This describes native
test adoption; the [subtitle completion status](../features/SUBTITLE-COMPLETION-STATUS.md)
records actual qualification and remaining physical-device acceptance.

## Original evidence remains attributable

When the Apple job runs, it verifies the current pinned tools. `validation.native_receipts`
can retain original build and native-test successes for unchanged inputs, or
leave those commands due when proof is unavailable. It can adopt an original
successful Apple job of the main fast lane or of a dispatched `ci.yml` run in
the same repository. A different PR
must have merged from that exact tested source, and both its source and merge
commit must be ancestors of the current candidate. The original ready event,
checkout, job, first attempt and artifact publication are authenticated through
the CI API. Adoption evidence retains those original identities; it never
rewrites the original receipt as a new execution. The retained operations name
the original build and test commands. A TV artifact proves the reviewed job
ran `make apple-build` before its journeys (`make apple-test` in `ci.yml`); a desktop XCTest artifact proves
`make desktop-macos-check`, including both architecture builds.

TV navigation requires a clean complete source snapshot, the exact required
and executed journey list, all journeys passed with no failures or skips, and
the recorded pinned Xcode/runtime contract. Desktop adoption requires the
original nonempty successful XCTest summary. An overall workflow failure in
another job does not erase a successful native job.

## A promotion qualification reuses its journeys

`ci.yml`'s job "Apple iOS + tvOS tests" takes about 70 minutes, and about 53 of
them are the TV journeys. It checks receipts before its first command, as the
fast lane's job does.

- **Unit tests always run.** `make apple-test` reads no receipt. The job always
  runs and ends with its own result, so the landing rules are the same.
- **The journeys step always runs too**, with a plan. The plan lists the
  journeys an authenticated pass covers; the rest are due. It is authenticated
  again right before that step. With every journey covered, the step checks
  the plan and starts no simulator.
- **Lost evidence costs time only.** A dispatch without a promotion or a forge
  that does not answer retains nothing, and the whole suite runs. A pass that
  no longer authenticates is due again. Neither fails the job, because a
  qualification lasts hours and cannot be restarted. The search stops after
  ten minutes.
- **`native-adoption-<run>-<attempt>` is uploaded after the journeys**, so it
  records the plan they ran with.
- **Its passes count in both lanes.** A dispatch has no pull request event, so
  its inputs must name the pull request, the run's own commit as head and a base
  in that commit's history; the run's branch must be that pull request's. Its
  job block must be one of the reviewed digests or the candidate's own.
  Every other rule on this page applies unchanged.

A run that retained every journey publishes a receipt that names no executed
journey and has no transcript. It is refused as an origin, so every retained
pass leads straight to the run that executed it.

## Where originals are found

The candidate's own earlier runs are looked up by name first: up to
12 runs of its branch (`ci.yml`) and its pull request (fast lane) that left an
artifact and whose inputs still match. The repository's 16 newest native uploads follow, which is how
another pull request's merged pass is found; those reach back only a few hours.
Finding a candidate proves nothing. Each one is authenticated in full.

## The lookup runs on Linux; the Mac runs what is left

Authentication reads git objects and the forge's API, and compares the
original's recorded toolchain with constants. It needs no Mac. The lane's
`apple_receipts` job therefore runs it in a light one-job VM first. When every due
family (`tv_navigation` for Apple scope, `desktop_macos` for the tray) was
adopted, `apple_compile` is skipped and never queues for an Apple runner.

- Any other outcome runs the Apple job: nothing adopted, one of two due
  families adopted, or a lookup that failed, was cancelled or was skipped. A
  failed check or upload says "not adopted" and leaves the lookup job green, so
  it cannot spoil a batch whose Apple job then passes.
- The Apple job verifies its toolchain and repeats the whole check itself. It
  reads no answer from the lookup, so nothing it executes or leaves out rests
  on an older one.
- The promotion gate accepts a skipped Apple job only when nothing Apple was
  due, or when the lookup succeeded and adopted everything due.
- A lookup that completes publishes `native-adoption-lookup-<run>-<attempt>`.
  Without that artifact nothing counts as adopted, so a skipped Apple job always
  has its provenance.
- A lane that skips the Apple job does not look at the runner's installed Xcode.
  Drift there shows in the next lane that needs a Mac, before it runs anything.

TV cases retained one by one do not skip the Mac: it still has to build and run
the rest.

## Input changes make tests due

Each family compares a conservative source closure, including paths, modes,
blob identities, additions and removals. Reviewed build specifications define
the dependency boundary; the Makefile's are pinned per rule
([RECIPE-PINS.md](RECIPE-PINS.md)). Unknown specifications or nonregular source entries
withhold reuse until their dependency boundary is reviewed. Mobile closure
includes what the two apps are built from and what the journeys run on;
desktop closure includes its package, build script and packaging inputs.

### What makes one journey due again

A whole-family adoption needs identical inputs. Without one, each journey's pass
is judged alone (`case_input_compatibility`). A pass stays only if the change
cannot reach that journey. The rules are in `validation/tv_journey_inputs.py`:

| Change between the two commits | Journeys due |
|---|---|
| Unit tests and their fixtures, `clients/apple/README.md`, `ExportOptions.plist`, iPhone entitlements and icons | none: no Apple TV target builds them |
| Swift code under `#if os(iOS)`, or comments | none: the Apple TV compiler never sees them |
| A `Makefile` rule no protected recipe uses | none |
| Names added to or removed from the runner's `REQUIRED` list | the added ones |
| Inside one `TV…NavigationTests.swift` class | that class |
| Any other Swift the Apple TV app, its Top Shelf or its UI tests compile | all |
| `project.yml`, bundled resources, entitlements, the runner's code, the toolchain | all |

- **The file list comes from target membership.** `tests/validation/test_tv_journey_inputs.py`
  reads the targets in `project.yml` and fails when a file they build is not an
  input, or when a file in `clients/apple` is in neither list. `project.yml`
  itself is pinned, so a new source path stops reuse until it is reviewed.
- **`validation/tvos_source_view.py` is not a Swift parser.** Where text could
  be read two ways (a possible regular expression, an unusual string, a source
  position such as `#line`), it refuses, and the whole file counts. On
  2026-12-31 the whole Apple TV app was compiled to SIL from the original files
  and from their views. The two differed only in per-compile identifiers and in
  line numbers passed to assertions, crash messages and task debug names.
- **A journey class is confined only if its file holds nothing else** and no
  other UI-test file names it. An extension, a global or a changed import in
  that file makes every journey due. A file that is added or removed may import
  only `XCTest`.
- **Every path `project.yml` names must still exist** before the whole family is
  adopted. A deleted unit-test fixture affects no journey, but it breaks the
  project generation that the skipped build would have run.

### Why a change to shared app code reruns every journey

The Apple TV app is one Swift module, and every screen is reachable from its
root view. A map from source files to journeys would be a guess: a changed type,
stored property, overload or protocol conformance can alter code in files nobody
edited. The one approach that could prove more is to compare compiled code
function by function and to record which functions each journey ran.

It was measured on 2026-12-31 before anything was built. For 28 lane runs of
2026-12-29 to 2026-12-31, the tested commit and its closest earlier tested
commit were both compiled to SIL and compared symbol by symbol, ignoring line
numbers:

| What differed | Runs |
|---|---|
| Types, stored properties, tables, or functions added and removed | 24 |
| Only the bodies of existing functions | 4 |

One of those four also changed the journeys' shared base class, so at most three
of 28 runs could have kept a pass. That would need instrumented builds, a
compiled-code comparison to trust, and the assumption that a journey takes the
same path next time. It was not built.

These rules therefore save nothing for a commit that changes shared Apple TV
code: replayed over the 29 full runs in that window, all 29 still run every
journey. Of the 78 merges that touched `clients/apple` from 2026-12-18 to
2026-12-31, five keep every journey: unit-test, contract and iPhone-only changes.

Missing, expired, ambiguous, corrupt or incompatible evidence leaves builds
and tests due. Current-run integrity failures fail the job. Artifact reads have byte,
member and expansion bounds; repository credentials never follow redirects.
The `native-adoption-<run>-<attempt>` artifact records provenance and the
matched input digest. Adopted runs emit no original TV artifact; their desktop
log is replaced by explicit adoption text that cannot authenticate as an
original XCTest pass. Main promotion requires the current Apple job, or the
lookup that found nothing left for it to run.

Legacy schema-1 receipts bind the pinned Xcode, runner architecture and tvOS
runtime identifier. They do not identify the host OS build, prove physical
Apple TV behavior, or qualify a deployed server binary.
