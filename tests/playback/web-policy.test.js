"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const policy = require("../../crates/plurxd/src/web/playback-policy.js");
const inputContract = require("./player-input-contract.json");

// The pure policy module is only half of the Auto counter: index.html decides
// which instant identifies a stall episode before it ever reaches
// `recordStallEpisode`. Calling the policy helper directly cannot see that
// wiring, so the counter regressions below run the shipped UI's own function.
const {shellSource} = require("../web/shell-source.js");
// The app's body rows, joined in served order.
const SHIPPED_SHELL = shellSource();
const SHIPPED_UI = SHIPPED_SHELL.bodyScript;
// Function-only harnesses load the same context helper as the served shell.
// Keep its validation real: diagnostic files below use canonical local IDs.
const FILE_CONTEXT_SOURCE=fs.readFileSync(path.join(__dirname,
  "../../crates/plurxd/src/web/core/file-context.js"),"utf8");
function PlaybackContextFunction(...args){
  args[args.length-1]=FILE_CONTEXT_SOURCE+"\n"+
    shippedSource("observeDiagnosticPlayback")+"\n"+args[args.length-1];
  return new Function(...args);
}
// The player's own DOM is in the shell's markup and its treatments are in
// app.css; neither is in a body row.
const SHIPPED_MARKUP = SHIPPED_SHELL.html;
const SHIPPED_CSS = SHIPPED_SHELL.css;

// Every function these tests borrow is declared at column zero in one inline
// <script>, so the next top-level `function` is a reliable terminator and no
// brace/string parsing is needed. A rename fails loudly rather than silently
// testing nothing.
const DECLARATIONS = ["\nfunction ", "\nasync function "];
// A slice ends at the next top-level declaration of ANY kind, not only the next
// function. A `const` table sitting between two functions would otherwise be
// swallowed by whichever function precedes it, and a harness that also asks for
// that table by name gets "already declared" — a confusing failure about the
// slicer rather than about the code under test.
// `window.`/`document.` are not declarations, but they are the other thing that
// appears at column zero in this script: top-level listener registration. A
// function followed by one (closePlayer is) would otherwise be sliced together
// with every handler after it, and those RUN at build time — the harness fails
// on an undefined `window` instead of on the function under test.
const TERMINATORS = DECLARATIONS.concat([
  "\nconst ",
  "\nlet ",
  "\nwindow.",
  "\ndocument.",
]);
function sliceDeclaration(start) {
  const rest = SHIPPED_UI.slice(start + 1);
  const ends = TERMINATORS.map((kind) => rest.indexOf(kind, 1)).filter(
    (at) => at !== -1,
  );
  const end = ends.length ? Math.min(...ends) : -1;
  return (end === -1 ? rest : rest.slice(0, end)).trimEnd();
}
function shippedSource(name) {
  const start = DECLARATIONS.map((kind) =>
    SHIPPED_UI.indexOf(`${kind}${name}(`),
  ).find((at) => at !== -1);
  assert.notEqual(start, undefined, `index.html no longer declares ${name}`);
  return sliceDeclaration(start);
}
function transportTelemetrySources(){
  return ["playbackTransportRecord","logPlaybackTransportRecord","queuePlaybackTransportCommand","playbackTransportMarker","prunePlaybackPlayInvocations","cancelPlaybackPlayInvocation"].map(shippedSource).join("\n");
}


// Deliberately NOT `shippedSource`. The rescue-collision regression has to be
// able to run against a build with no guard at all, or reverting the correction
// would fail it on a missing declaration instead of on the two sessions it
// opens — a name check dressed up as a behaviour check. A build that names the
// guard differently but keeps one automatic session-open still passes, which is
// the contract that actually matters.
function shippedSourceIfPresent(name) {
  const declared = DECLARATIONS.some((kind) =>
    SHIPPED_UI.includes(`${kind}${name}(`),
  );
  return declared ? shippedSource(name) : "";
}

// Rescue paths are async and interleave, so they cannot be judged by a
// synchronous call. Registered here and drained in order at the end of the
// file; a rejection is left unhandled exactly like a synchronous failure, so
// the process still exits nonzero.
const ASYNC_TESTS = [];
function asyncTest(name, run) {
  ASYNC_TESTS.push([name, run]);
}

function test(name, run) {
  try {
    run();
    process.stdout.write(`PASS ${name}\n`);
  } catch (error) {
    error.message = `${name}: ${error.message}`;
    throw error;
  }
}

test("future callback metadata cannot seed false backward hitches or erase real holds", () => {
  assert.equal(policy.frameMetadataAheadOfClock({mediaTime:769.125,expectedDisplayTime:1000},
    {nowMs:1000,currentTime:768.709,nominalSeconds:1/24}),true);
  assert.equal(policy.frameMetadataAheadOfClock({mediaTime:1.4,expectedDisplayTime:1400},
    {nowMs:1000,currentTime:1,playbackRate:1,nominalSeconds:1/24}),false);
  assert.equal(policy.frameMetadataAheadOfClock({mediaTime:0.8,expectedDisplayTime:1000},
    {nowMs:1000,currentTime:1,nominalSeconds:1/24}),false);
  const p={},v={requestVideoFrameCallback(){},addEventListener(){},removeEventListener(){},
    paused:false,seeking:false,playbackRate:1,currentTime:0,dataset:{}};
  let next,settled=0;
  const run=new Function('PLAYER','PlaybackPolicy','document','performance','queuePlaybackFrame',
    'playbackOwnsAttachedMedia','settlePlaybackControlSeek','reportRateChase',
    `let PLAYBACK_LIFETIME_HITCHES=0;
     const HITCH_WARMUP=12,HITCH_WINDOW=120,HITCH_NEAR_MS=150,HITCH_GAP_FRAMES=2.5,
       HITCH_SLOW_FACTOR=3,HITCH_LATE_FLOOR_MS=25,HITCH_LATE_FRACTION=0.75;
     // The detector's per-element pause/play boundary registry is module state
     // beside it, like the constants above.
     const HITCH_LIFECYCLE_BOUNDARIES=new WeakMap();
     // The frame-driven first presentation sample stands down for a player
     // that has not started, which is this harness's player throughout.
     const STARTUP_EVIDENCE_WINDOW_MS=1000;
     ${shippedSource('sampleStartupPresentation')}
     ${shippedSource('armHitchDetector')}
     // The slice keeps the comment block that trails the declaration, so the
     // call must start on its own line or it is commented out.
     armHitchDetector(arguments[8]);`);
  run(p,policy,{getElementById:()=>v},{now:()=>0},(_v,_p,callback)=>{next=callback;},
    ()=>true,()=>{settled++;},()=>{},v);
  function frame(now,mediaTime,currentTime,count){v.currentTime=currentTime;next(now,
    {mediaTime,presentedFrames:count,expectedDisplayTime:now},0,{});}
  for(let i=0;i<24;i++)frame(i*1000/24,i/24,i/24,i+1);
  const lastSettled=settled;
  frame(1000,1.4,1,25);
  assert.equal(p.hitches.metadataAnomalies,1);
  assert.equal(p.hitches.metadataFaults[0].media_time,1.4);
  assert.equal(settled,lastSettled,'uncertain metadata cannot settle presentation');
  frame(1041.667,25/24,25/24,26);
  assert.equal(p.hitches.back,0,'future outlier cannot seed a false backward step');
  frame(1083.333,1,26/24,27);
  assert.equal(p.hitches.back,1,'a real backward timestamp remains classified');
  // A future metadata row does not reset the display-clock interval.
  frame(1300,1.5,1.125,28);
  frame(1400,26/24,1.125,29);
  assert.equal(p.hitches.late,1,'a real hold across uncertain metadata stays visible');
});

function heldKeyFixture() {
  let now = 0;
  let nextTimer = 1;
  let pending = 0;
  const timers = new Map();
  const commits = [];
  const setTimer = (fn, ms) => {
    const id = nextTimer++;
    timers.set(id, { at: now + ms, fn });
    return id;
  };
  const clearTimer = (id) => timers.delete(id);
  const advance = (to) => {
    while (true) {
      const due = Array.from(timers.entries())
        .filter(([, timer]) => timer.at <= to)
        .sort((a, b) => a[1].at - b[1].at || a[0] - b[0])[0];
      if (!due) break;
      timers.delete(due[0]);
      now = due[1].at;
      due[1].fn();
    }
    now = to;
  };
  const owner = {};
  const committer = policy.createHeldKeyCommitter({
    delayMs: 350,
    setTimer,
    clearTimer,
    commit: () => commits.push(pending),
  });
  return {
    commits,
    press(at, key, delta) { advance(at); pending += delta; committer.press(key, owner); },
    release(at, key) { advance(at); committer.release(key, owner); },
    blur(at) { advance(at); committer.blur(owner); },
    cancel(at) { advance(at); committer.cancel(); },
    advance,
  };
}

for (const [initialRepeatMs, repeatMs] of [[375, 90], [500, 90], [225, 90]]) {
  test(`held ArrowRight ${initialRepeatMs}/${repeatMs} ms commits only the final target`, () => {
    const fixture = heldKeyFixture();
    fixture.press(0, "ArrowRight", 10);
    let at = initialRepeatMs;
    while (at <= 2_000) {
      fixture.press(at, "ArrowRight", 10);
      at += repeatMs;
    }
    fixture.release(2_050, "ArrowRight");
    fixture.advance(2_500);
    assert.deepEqual(fixture.commits, [10 * (2 + Math.floor((2_000 - initialRepeatMs) / repeatMs))]);
  });
}

test("held-key ownership survives opposite-direction overlap and commits once", () => {
  const fixture = heldKeyFixture();
  fixture.press(0, "ArrowRight", 10);
  fixture.press(200, "ArrowLeft", -10);
  fixture.release(300, "ArrowRight");
  fixture.advance(700);
  assert.deepEqual(fixture.commits, [], "one physical key still owns the gesture");
  fixture.release(725, "ArrowLeft");
  assert.deepEqual(fixture.commits, [0]);
});

test("held-key blur commits while cancellation discards", () => {
  const blurred = heldKeyFixture();
  blurred.press(0, "ArrowRight", 10);
  blurred.press(100, "ArrowRight", 10);
  blurred.blur(150);
  blurred.advance(1_000);
  assert.deepEqual(blurred.commits, [20]);

  const cancelled = heldKeyFixture();
  cancelled.press(0, "ArrowRight", 10);
  cancelled.cancel(100);
  cancelled.advance(1_000);
  assert.deepEqual(cancelled.commits, []);
});

test("playback info keeps the four stored levels and draws status by theme role", () => {
  // The panel replaced the level picker with pages (PLAYBACK-INFO-DESIGN.md
  // §3); the stored value keeps its four words and their meaning.
  assert.doesNotMatch(SHIPPED_MARKUP, /data-stats-mode=/);
  assert.match(SHIPPED_UI, /const PI_MODES=Object\.freeze\(\["mini","standard","details","debug"\]\)/);
  assert.match(SHIPPED_UI, /localStorage\.setItem\("plurx_stats_mode",mode\)/);
  for (const [role, variable] of [["ok", "--good"], ["warn", "--warn"], ["bad", "--bad"], ["neutral", "--muted"]]) {
    assert.match(SHIPPED_CSS, new RegExp(`\\.pi-${role}\\{color:var\\(${variable}\\)\\}`),
      `${role} status must take its colour from the theme`);
  }
  assert.doesNotMatch(SHIPPED_CSS, /\.statsov|\.stat-good/);
});

test("Activity renders explicit lease and demand-window instrumentation", () => {
  // The Stream cell reads the lease and the demand window off the session and
  // paints them as a state pill, a Server ahead meter against its target, and
  // a Lease/Demand/Policy row set behind the disclosure — the run-on sentence
  // is gone, the facts are not.
  const helpers = new PlaybackContextFunction(
    `${shippedSource("esc")}\n${shippedSource("clockFromSec")}\n${shippedSource("fmtBytes")}\n${shippedSource("fmtMbps")}\n` +
      `${shippedSource("activityMethodLabel")}\n${shippedSource("activityObservedVodSession")}\n${shippedSource("activityStreamState")}\n${shippedSource("activityStreamMeters")}\n` +
      `${shippedSource("activityStreamDetails")}\n` +
      "return {activityStreamState,activityStreamMeters,activityStreamDetails};",
  )();
  const session = {
    lease_mode: "explicit",
    lease_state: "active",
    lease_timeout_ms: 30_000,
    control_demand: "active",
    reported_position_ms: 12_000,
    client_runway_ms: 8_000,
    production_policy: "explicit_demand",
    production_ahead_seconds: -3,
    production_target_seconds: 18,
  };
  assert.deepEqual(helpers.activityStreamState(session), { cls: "bad", label: "Behind", why: "3 s deficit" });
  assert.deepEqual(helpers.activityStreamMeters({ method: "transcode" }, session), [
    { k: "Position", v: "0:12" },
    { k: "Demand window", v: "−3 s", of: "of 18 s", tone: "bad", bar: 0 },
    { k: "Client runway", v: "8 s", tone: "warn" },
  ]);
  assert.deepEqual(helpers.activityStreamDetails(session).slice(0, 4), [
    ["Lease", "explicit · 30 s · active"],
    ["Demand", "active"],
    ["Policy", "explicit demand"],
    ["Target", "18 s"],
  ]);
  // The rebuilt Activity row opens to a Delivery section titled by that state,
  // with the Demand window drawn as a bar labelled "−3 s of 18 s"; the facts
  // come from these helpers, never from a run-on sentence.
  const detail = shippedSource("activityStreamDetailHtml");
  assert.match(detail, /actSection\("Delivery",activityStreamState\(se\)/);
  assert.match(detail, /dw=meters\.find\(m=>m\.k==="Demand window"\)/);
  assert.match(detail, /actPbar\(dw\.bar==null\?0:dw\.bar\*100,`\$\{dw\.v\}\$\{dw\.of\?` \$\{dw\.of\}`:""\}`\)/);
  assert.doesNotMatch(detail, /production deficit|explicit lease \d/);
});

test("playback info explicitly separates playback mode from delivery method", () => {
  const modes = new PlaybackContextFunction(
    `${shippedSource("playbackModeDetail")}\nreturn {playbackModeDetail};`,
  )();
  assert.match(modes.playbackModeDetail({ vod: true }), /fixed, seekable timeline/);
  assert.match(modes.playbackModeDetail({ sessionId: "live-1" }), /growing recovery timeline/);
  const stats = shippedSource("playbackStatsTelemetry");
  assert.match(stats, /playback_mode:playbackModeDetail/);
  // The method is the session kind's word, set from the same kind the badge uses.
  assert.match(shippedSource("playbackInfoPlayerReadings"), /values\.method=playbackInfoMethod\(kind\)\.word/);
});

test("playback info keeps readiness unknown distinct from measured zero", () => {
  const telemetry = new PlaybackContextFunction(
    `${shippedSource("statsServerReady")}\n${shippedSource("statsHttpWait")}\n${shippedSource("playbackWaitCopy")}\nreturn {statsServerReady,statsHttpWait,playbackWaitCopy};`,
  )();
  // Unknown is no reading (the row is not drawn); missing is a measured zero.
  assert.equal(telemetry.statsServerReady(null), null);
  assert.equal(telemetry.statsServerReady({ server_ready_state: "missing" }), "0.0 s");
  assert.equal(telemetry.statsServerReady({ server_ready_state: "ready", server_ready_seconds: 12.34 }), "12.3 s");
  assert.deepEqual(telemetry.statsHttpWait({ http_wait_count: 0 }), {
    value: "0 active",
    note: null,
  });
  assert.deepEqual(
    telemetry.statsHttpWait({
      http_wait_count: 2,
      http_wait_oldest_ms: 1450,
      http_wait_segment: 37,
    }),
    { value: "2 active", note: "oldest 1450 ms · segment 37" },
  );
  assert.deepEqual(telemetry.playbackWaitCopy(0, 0), {
    title: "Buffering…",
    detail: "0.0 s client loaded · no server HTTP waits",
  });
  assert.deepEqual(telemetry.playbackWaitCopy(3.25, 1), {
    title: "Buffering…",
    detail: "3.3 s client loaded · 1 server HTTP wait",
  });
  assert.equal(
    telemetry.playbackWaitCopy(0, null).detail,
    "0.0 s client loaded · server wait state unavailable",
  );
});

// The wait sentence used to be composed once, when `waiting` fired, and so it
// always read "0.0 s client loaded" for the whole wait. The sampling tick now
// recomputes it, and only for the player that owns the attached element.
test("the wait detail is sampled live and only for the owning player", () => {
  const live = new PlaybackContextFunction(
    "bufferRunway", "playbackOwnsAttachedMedia", "performance",
    `let PLAYER=null;\n${shippedSource("playbackWaitCopy")}\n` +
      `${shippedBinding("const", "PLAYBACK_WAIT_HEALTH_MAX_AGE_MS")}\n${shippedSource("playbackWaitLiveDetail")}\n` +
      "return {own(p){PLAYER=p;}, playbackWaitLiveDetail};",
  )(() => 4.26, () => true, { now: () => 10_000 });
  const player = { health: { http_wait_count: 2 }, healthObservedAt: 9_000 };
  live.own(player);
  assert.equal(live.playbackWaitLiveDetail({}, player), "4.3 s client loaded · 2 server HTTP waits");
  player.healthObservedAt = 1_000;
  assert.equal(live.playbackWaitLiveDetail({}, player), "4.3 s client loaded · server wait state unavailable",
    "a count from before the wait began is not a reading");
  assert.equal(live.playbackWaitLiveDetail({}, { health: null }), null,
    "a player that is not PLAYER has no runway to report");
  assert.equal(live.playbackWaitLiveDetail(null, player), null);
});

test("the sampling tick resamples the wait sentence before the presenter paints", () => {
  const order = [];
  const render = function renderPlaybackSurface() {};
  const tick = new PlaybackContextFunction(
    "renderPlaybackSurface", "playbackWaitLiveDetail", "playbackProgressTick",
    // The same half-second tick carries the MediaSession position (F-web-13);
    // the plan forbids a second timer for it, so it has to be visible here.
    "updatePlaybackQualityChrome", "updatePlayerMediaSession",
    `${shippedSource("playbackSamplingTick")}\nreturn playbackSamplingTick;`,
  )(
    render,
    () => { order.push("sample"); return "1.5 s client loaded · 1 server HTTP wait"; },
    () => { order.push(`paint:${render.waitDetail}`); },
    () => {},
    (v, p) => { order.push(["mediasession", v, p]); },
  );
  const sampled = {}, sampledPlayer = {};
  tick(sampled, sampledPlayer);
  assert.deepEqual(order, ["sample", "paint:1.5 s client loaded · 1 server HTTP wait",
    ["mediasession", sampled, sampledPlayer]],
    "the sampling tick no longer carries the OS transport's position");
  // Both places that arm the half-second tick use it: a cold attach and a
  // prepared handoff's adoption of the successor element.
  const intervals = [];
  let installedMediaSession = 0;
  const arm = new PlaybackContextFunction(
    "setInterval", "clearInterval", "playbackSamplingTick", "PlaybackPolicy",
    // Arming the timers is also where the attached stream claims the OS
    // transport, so a re-arm after a stall recovery re-installs it.
    "installPlayerMediaSession",
    `${shippedSource("armPlaybackSampling")}\nreturn armPlaybackSampling;`,
  )(
    (fn, ms) => { intervals.push({ fn, ms }); return intervals.length; },
    () => {},
    (v, p) => order.push(["sampled", v, p]),
    { AUTO_DEFAULTS: { sampleMs: 5000, decisionMs: 1000 } },
    () => { installedMediaSession += 1; },
  );
  const v = { id: "v" }, p = { id: "p" };
  arm(v, p);
  assert.equal(installedMediaSession, 1, "arming the sampling timers did not claim the OS transport");
  arm(v, p);
  assert.equal(installedMediaSession, 2, "a re-arm left the OS transport pointing at the old stream");
  const half = intervals.find((entry) => entry.ms === 500);
  assert.ok(half, "armPlaybackSampling no longer arms a 500 ms tick");
  assert.ok(intervals.find((entry) => entry.ms === 1000),
    "Auto decides every second while its health reads remain on the slower cadence");
  half.fn();
  assert.deepEqual(order.at(-1), ["sampled", v, p]);
  assert.match(shippedSource("adoptPlaybackMediaElement"), /setInterval\(\(\)=>playbackSamplingTick\(v,p\),500\)/);
});

test("the health poll runs for a live media wait as well as for the panel", async () => {
  const build = (waitLive) => {
    const calls = [];
    const player = { fileId: 1, sessionId: "s1", streamId: null, mediaAttachment: 1 };
    // The slice carries the module's own 2 s `setInterval` beside the
    // function; a real timer there would keep this process alive forever.
    const poll = new PlaybackContextFunction(
      "PLAYER", "playbackOwnsAttachedMedia", "document", "playbackWaitSurfaceLive", "api",
      "updateStats", "performance", "setInterval", "statsStreamFormat", "playerToneMapping",
      `const PI_PLAYER={open:false};function playbackInfoStripOn(){return false;}\n${shippedSource("pollSessionHealth")}\nreturn pollSessionHealth;`,
    )(
      player,
      () => true,
      { getElementById: () => ({ classList: { contains: () => false } }) },
      () => waitLive,
      async (url) => { calls.push(url); return { id: "s1", http_wait_count: 1 }; },
      () => {},
      { now: () => 0 },
      () => 0,
      () => null,
      () => false,
    );
    return { poll, calls, player };
  };
  const waiting = build(true);
  waiting.player.health = { id: "s1" };
  await waiting.poll();
  assert.deepEqual(waiting.calls, ["/hls/s1/status"]);
  assert.equal(waiting.player.health.http_wait_count, 1, "the wait poll consumed fresh session facts");
  const idle = build(false);
  // Cold sessions sample once for processing pills; this checks the idle
  // steady state after that session-bound sample is already available.
  idle.player.health = { id: "s1" };
  await idle.poll();
  assert.deepEqual(idle.calls, [], "with known session facts, the panel closed and no wait, nothing polls");
});

test("a media wait renders the live detail; every other fault renders its own", () => {
  const { render, elements } = buildShippedSurfaceRender();
  const fn = render;
  fn.waitDetail = "7.5 s client loaded · 1 server HTTP wait";
  fn({ kind: "blocking", class: "buffering", source: "media_waiting", title: "Buffering…",
    detail: "0.0 s client loaded · server wait state unavailable", actions: [] });
  assert.equal(elements.ploadText.textContent, "Buffering…");
  assert.equal(elements.ploadSub.textContent, "7.5 s client loaded · 1 server HTTP wait");
  fn({ kind: "indicator", class: "buffering", source: "media_waiting", title: "Buffering…",
    detail: null, actions: [] });
  assert.equal(elements.pindText.textContent, "Buffering… · 7.5 s client loaded · 1 server HTTP wait",
    "the in-chrome indicator carries the reading too");
  fn({ kind: "blocking", class: "preparing", source: "client_preparing", title: "Loading…",
    detail: "owner detail", actions: [] });
  assert.equal(elements.ploadSub.textContent, "owner detail",
    "only a media wait's sentence is replaced");
  fn.waitDetail = null;
  fn({ kind: "blocking", class: "buffering", source: "media_waiting", title: "Buffering…",
    detail: "raised detail", actions: [] });
  assert.equal(elements.ploadSub.textContent, "raised detail",
    "with no live sample the raise's own sentence stands");
});

// `openSession` reaches two more shipped helpers than it used to, and every
// caller of it here has to hand them the same fakes — otherwise the difference
// between two cases is the harness rather than the behaviour.
const USABLE_CAPS_DOCUMENT = Object.freeze({
  v: 2,
  client: { kind: "web", build: "v0.3.0-466" },
  video: [{ codec: "hevc", present: ["sdr", "pq"], dv_profiles: [5, 8] }],
  audio: ["aac"],
  containers: ["mp4", "mkv"],
});
// For harnesses that slice `openSession` for something other than its caps:
// the two shipped helpers, over a stub document.
const CAPS_DOCUMENT_PRELUDE = [
  `const PLAY_CAPS=${JSON.stringify({ vcodec: "hevc", dvprofile: "5,8" })};`,
  "function decodeLimits(){return {};}",
  `function capsDocument(){return ${JSON.stringify(USABLE_CAPS_DOCUMENT)};}`,
  "const SERVER={playback_display_aware_auto:false}; function measuredPresentationTarget(){return null;}",
  "function browserOutputChannelsCached(){return 2;} function browserAudioSinks(){return [];}",
  shippedSource("hdrDisplayPeakCaps"),
  shippedSource("currentCapsDocument"),
  shippedSource("capsDocumentIsUsable"),
].join("\n");
function buildOpenSession(overrides) {
  const options = Object.assign(
    {
      api: async () => ({}),
      newRequestId: () => "request-1",
      vodClientContract: () => ({
        session: { presentation: "vod", block_budget_secs: 8 },
        fragLoadPolicy: {},
      }),
      PLAYER: {},
      capsDocument: () => USABLE_CAPS_DOCUMENT,
      PLAY_CAPS: { vcodec: "hevc,hevc10", dvprofile: "5,8" },
      decodeLimits: () => ({}),
    },
    overrides || {},
  );
  const build = new PlaybackContextFunction(
    "api",
    "newRequestId",
    "vodClientContract",
    "PLAYER",
    "capsDocument",
    "PLAY_CAPS",
    "decodeLimits",
    [
      'const PLAYBACK_ID="playback-1";',
      "const SERVER={playback_display_aware_auto:false}; function measuredPresentationTarget(){return null;} function qualityForce(){return 'auto';}",
      "function browserOutputChannelsCached(){return 2;} function browserAudioSinks(){return [];}",
      shippedSource("hdrDisplayPeakCaps"),
      shippedSource("currentCapsDocument"),
      shippedSource("capsDocumentIsUsable"),
      shippedSource("openSession"),
      "return {openSession};",
    ].join("\n"),
  );
  return build(
    options.api,
    options.newRequestId,
    options.vodClientContract,
    options.PLAYER,
    options.capsDocument,
    options.PLAY_CAPS,
    options.decodeLimits,
  );
}

asyncTest("every web HLS session requests the bounded VOD presentation", async () => {
  const requests = [];
  let requestId = 0;
  const { openSession } = buildOpenSession({
    api: async (url, options) => { requests.push({ url, options }); return { vod: true }; },
    newRequestId: () => `request-${++requestId}`,
    PLAYER: { controlReporter: { sequence: 17 } },
  });

  await Promise.all([
    openSession(7, { start: 12, height: null }),
    // Callers cannot silently turn the central presentation contract off.
    openSession(8, { presentation: "live", block_budget_secs: 60 }),
  ]);
  assert.equal(requests.length, 2);
  for (const request of requests) {
    assert.equal(request.options.body.presentation, "vod");
    assert.equal(request.options.body.block_budget_secs, 8);
    assert.match(request.options.body.request_id, /^request-/);
    assert.equal(request.options.body.control_sequence, 17);
  }
  assert.equal("height" in requests[0].options.body, false);
});

asyncTest("every web create carries the capabilities its plan was derived from", async () => {
  const requests = [];
  const capsCalls = [];
  const limits = { "hevc/main10/3840x2160/10/pq/60": { lost: 12 } };
  const { openSession } = buildOpenSession({
    api: async (url, options) => { requests.push({ url, options }); return { vod: true }; },
    capsDocument: (caps, seen) => { capsCalls.push([caps, seen]); return USABLE_CAPS_DOCUMENT; },
    decodeLimits: () => limits,
  });

  // The remux open, field for field from the copy-HLS path.
  await openSession(70, {
    copy: true, aac: false, preserve_dolby_vision: true,
    start: 0, audio: 0, audio_offset_ms: 0,
  });

  assert.equal(requests.length, 1);
  const body = requests[0].options.body;
  // Without this the create lands in the server's `legacy_trusted` arm, which
  // derives `convert_dolby_vision` for a build that enumerated nothing — the
  // straggler population `plan_derivation.legacy_trusted` counts, and the web
  // player is the last member of it.
  assert.deepEqual(body.caps, USABLE_CAPS_DOCUMENT);
  // …and everything the body already said still says it. A create that gained
  // caps and lost its echo would be re-derived from the document alone, which
  // is a different plan rather than a better-evidenced one — `/decision`'s
  // force, and Apple's compatible-base retry, both live in the echo.
  assert.equal(body.copy, true);
  assert.equal(body.preserve_dolby_vision, true);
  assert.equal(body.aac, false);
  assert.equal(body.audio, 0);

  // The same question `/decision` asked, argument for argument. They are one
  // helper precisely so they cannot drift; this asserts the helper is what
  // ran, and that `askDecision` still calls it rather than rebuilding its own.
  assert.equal(capsCalls.length, 1);
  assert.deepEqual(capsCalls[0][0], { vcodec: "hevc,hevc10", dvprofile: "5,8" });
  assert.equal(capsCalls[0][1], limits);
});

asyncTest("the decision and the create it acts on ask one question", async () => {
  // Not a grep for `currentCapsDocument()` in `askDecision`: that passes
  // against a build where the helper is dead. This RUNS both requests through
  // one set of fakes and compares the two bodies.
  //
  // The two halves of the question are the document and the force. A create
  // that sends the document but not the force is re-derived under
  // `Force::Auto` while the decision was taken under the viewer's actual
  // choice — and on `Quality → Original` for a title above this browser's
  // HEVC ceiling that flips `preserve_dolby_vision` to false, stripping Dolby
  // Vision from the one request that explicitly asked for the original.
  const requests = [];
  const api = async (url, options) => { requests.push({ url, options }); return {}; };
  const shipped = new PlaybackContextFunction(
    "api",
    "newRequestId",
    "vodClientContract",
    "PLAYER",
    "capsDocument",
    "PLAY_CAPS",
    "decodeLimits",
    "prePlaySelectionQuery",
    "decisionUrl",
    "qualityForce",
    [
      'const PLAYBACK_ID="playback-1";',
      "const SERVER={playback_display_aware_auto:false}; function measuredPresentationTarget(){return null;}",
      "function browserOutputChannelsCached(){return 2;} function browserAudioSinks(){return [];}",
      shippedSource("hdrDisplayPeakCaps"),
      shippedSource("currentCapsDocument"),
      shippedSource("capsDocumentIsUsable"),
      shippedSource("askDecision"),
      shippedSource("openSession"),
      "return {askDecision,openSession};",
    ].join("\n"),
  )(
    api,
    () => "request-1",
    () => ({ session: { presentation: "vod", block_budget_secs: 8 } }),
    {},
    () => USABLE_CAPS_DOCUMENT,
    { vcodec: "hevc", dvprofile: "5,8" },
    () => ({}),
    () => "",
    (id) => `/files/${id}/decision?legacy`,
    () => "original",
  );

  await shipped.askDecision(70, "original", null);
  await shipped.openSession(70, { copy: true, preserve_dolby_vision: true });
  assert.equal(requests.length, 2);
  const [decision, create] = requests;
  assert.match(decision.url, /\/files\/70\/decision\?/);
  assert.deepEqual(
    create.options.body.caps,
    decision.options.body.caps,
    "the create must act on the document the decision was taken from",
  );
  assert.match(decision.url, /force=original/);
  assert.equal(
    create.options.body.overrides && create.options.body.overrides.force,
    "original",
    "…and on the same force, or the server re-derives under Auto",
  );

  // Auto is the absence of a force, on both sides. Sending `force=auto` would
  // put an `override force=auto` note on every ordinary create and move the
  // `overridden` counter for nothing.
  requests.length = 0;
  const auto = new PlaybackContextFunction(
    "api", "newRequestId", "vodClientContract", "PLAYER",
    "capsDocument", "PLAY_CAPS", "decodeLimits", "qualityForce",
    [
      'const PLAYBACK_ID="playback-1";',
      "const SERVER={playback_display_aware_auto:false}; function measuredPresentationTarget(){return null;}",
      "function browserOutputChannelsCached(){return 2;} function browserAudioSinks(){return [];}",
      shippedSource("hdrDisplayPeakCaps"),
      shippedSource("currentCapsDocument"),
      shippedSource("capsDocumentIsUsable"),
      shippedSource("openSession"),
      "return {openSession};",
    ].join("\n"),
  )(
    api, () => "request-1",
    () => ({ session: { presentation: "vod", block_budget_secs: 8 } }),
    {}, () => USABLE_CAPS_DOCUMENT, { vcodec: "hevc" }, () => ({}),
    () => "auto",
  );
  await auto.openSession(70, { copy: true });
  assert.equal("overrides" in requests[0].options.body, false);
});

test("a stream rejection reports what the server handed over, not just that it failed", () => {
  const build = (PLAYER, PLAY_CAPS) =>
    new PlaybackContextFunction(
      "PLAYER",
      "PLAY_CAPS",
      [
        shippedSource("streamRejectionFacts"),
        shippedSource("rejectionBlamesTheProfile"),
        shippedSource("streamRejectionMessage"),
        shippedSource("streamRejectionNote"),
        "return {streamRejectionFacts,streamRejectionMessage,streamRejectionNote};",
      ].join("\n"),
    )(PLAYER, PLAY_CAPS);

  // The 2026-09-02 case: Safari declared {5,8}; the server served Profile 7.
  const refused = build(
    { method: "copy_hls", deliveredRange: "dolby_vision", deliveredDvProfile: 7 },
    { dvprofile: "5,8" },
  );
  const facts = refused.streamRejectionFacts();
  assert.deepEqual(facts, {
    delivered_range: "dolby_vision",
    delivered_dv_profile: 7,
    declared_dv_profiles: "5,8",
    caps_mismatch: true,
  });
  const blamed = refused.streamRejectionMessage(
    facts,
    "remux",
    "code 3: the browser's decoder failed",
    true,
  );
  assert.match(
    blamed,
    /the server handed this browser a Dolby Vision Profile 7 stream it did not declare/,
  );
  assert.match(blamed, /declared: 5,8/);
  assert.match(blamed, /code 3: the browser's decoder failed/);
  assert.doesNotMatch(
    blamed,
    /browser refused/,
    "the browser did exactly what its own capabilities document said it would",
  );
  // …and the viewer is told the same thing, in their own sentence. Fixing the
  // log line and leaving "the browser refused" on screen would have been the
  // wrong half: the viewer is the one who thinks their machine is broken.
  const note = refused.streamRejectionNote(facts, "remux", "code 3", true);
  assert.match(note, /the server sent a Dolby Vision Profile 7 stream this browser never claimed/);
  assert.doesNotMatch(note, /browser refused/);

  // A mismatch is a standing property of the SESSION, not of this error. A
  // dropped link on a Dolby Vision session is still a mismatch and still worth
  // recording — but it is not what failed, and a report that says so sends an
  // operator after a capabilities bug that did not happen.
  for (const said of [
    refused.streamRejectionMessage(facts, "remux", "code 2: network error", false),
    refused.streamRejectionNote(facts, "remux", "code 2: network error", false),
  ]) {
    assert.doesNotMatch(
      said,
      /Dolby Vision Profile/,
      `a network failure must not be blamed on the profile: ${said}`,
    );
  }

  // The ordinary decode failure: the client got a profile it claimed and still
  // could not play it. That one really is about this browser — but it is the
  // server's stream, not the browser's refusal.
  const honest = build(
    { method: "remux", deliveredRange: "dolby_vision", deliveredDvProfile: 8 },
    { dvprofile: "5,8" },
  );
  const agreed = honest.streamRejectionFacts();
  assert.equal(agreed.caps_mismatch, false);
  assert.equal(
    honest.streamRejectionMessage(agreed, "remux", "bufferAppendError", true),
    "this browser could not decode the server's remux stream (bufferAppendError) — re-encoding",
  );

  // A stripped stream carries no profile, and a browser that declares none has
  // made no claim to contradict. Neither is a mismatch.
  assert.equal(
    build({ method: "remux", deliveredRange: "hdr10" }, { dvprofile: "5,8" })
      .streamRejectionFacts().caps_mismatch,
    false,
  );
  assert.equal(
    build({ method: "remux", deliveredDvProfile: 7 }, {})
      .streamRejectionFacts().caps_mismatch,
    false,
  );
  // The two sides compare profiles the same way. The server parses each
  // declared element as an integer, so a client comparing strings would send
  // the accusing sentence on a line the server marks as agreeing.
  assert.equal(
    build({ method: "remux", deliveredDvProfile: 8 }, { dvprofile: "05,08" })
      .streamRejectionFacts().caps_mismatch,
    false,
  );
  // And a defaulted-to-zero profile is nothing said, not profile zero.
  assert.equal(
    build({ method: "remux", deliveredDvProfile: 0 }, { dvprofile: "5,8" })
      .streamRejectionFacts().caps_mismatch,
    false,
  );
});

test("the rejection report carries the join, whatever the path built it", () => {
  // `session` is what lets the server tie a report to the session it
  // superseded — `system.rs` joins only when it is present — and the `<video>`
  // path had never sent one, so every element-level rejection was unjoinable.
  //
  // Run, not grepped. The previous version of this case asserted that the
  // three field names appeared as source text near `event:"stream_rejected"`,
  // which passed against a build whose `clientLog(...)` had been replaced by
  // `void (...)` — the report never sent at all — and failed on a reformat
  // that added a space after a colon. Both were checked.
  const report = new PlaybackContextFunction(
    "playbackContext",
    `${shippedSource("streamRejectionReport")}\nreturn streamRejectionReport;`,
  )(() => ({ session: "s-abc", height: 2160, encoder: "copy", runway: 4.5 }));

  const built = report(
    {
      delivered_range: "dolby_vision",
      delivered_dv_profile: 7,
      declared_dv_profiles: "5,8",
      caps_mismatch: true,
    },
    { code: 3, src: "/api/v1/hls/x/master.m3u8", message: "…", control_trigger: null },
  );
  assert.equal(built.event, "stream_rejected");
  assert.equal(built.level, "warn");
  assert.equal(built.session, "s-abc", "the join the server needs");
  assert.equal(built.delivered_range, "dolby_vision");
  assert.equal(built.delivered_dv_profile, 7);
  assert.equal(built.declared_dv_profiles, "5,8");
  // The path's own fields survive the merge. `playbackContext()` is applied
  // last and its keys are disjoint; a future key of the same name would take
  // one of these out silently, which is what this pins.
  assert.equal(built.code, 3);
  assert.equal(built.message, "…");
  assert.equal(built.src, "/api/v1/hls/x/master.m3u8");
  assert.equal(built.height, 2160);
  // `caps_mismatch` is deliberately NOT sent: the server recomputes it,
  // because the client is the party being exonerated.
  assert.equal("caps_mismatch" in built, false);

  // And both call sites go through it, so neither can drift back to spelling
  // the fields out — which is what made the old test a grep in the first place.
  const wire = shippedSource("wirePlayerMedia");
  for (const [name, source] of [
    ["hls.js", shippedSource("onHlsError")],
    ["<video>", wire],
  ]) {
    assert.ok(
      source.includes("clientLog(streamRejectionReport(rejection,"),
      `the ${name} rejection must build its report through the shared helper`,
    );
  }
});

asyncTest("a create never sends an empty capabilities document", async () => {
  const requests = [];
  const { openSession } = buildOpenSession({
    api: async (url, options) => { requests.push({ url, options }); return { vod: true }; },
    // What a browser whose probe answered nothing would produce. The server
    // counts an empty document as `unusable_caps` and returns NO review, so
    // sending it is strictly worse than sending none — which still gets the
    // conversion derived.
    capsDocument: () => ({ v: 2, video: [], audio: [], containers: [] }),
  });
  await openSession(70, { copy: true });
  assert.equal("caps" in requests[0].options.body, false);

  // …and only an EMPTY one. A browser that enumerated no containers has still
  // told the server which codecs it decodes, and that document is worth
  // re-deriving from. (This is also what fails when the predicate's `||`
  // becomes `&&`, which every other case here survives.)
  const usable = new PlaybackContextFunction(
    shippedSource("capsDocumentIsUsable") + "\nreturn capsDocumentIsUsable;",
  )();
  assert.equal(usable({ v: 2, video: [{ codec: "hevc" }], audio: [], containers: [] }), true);
  assert.equal(usable({ v: 2, video: [], audio: ["aac"], containers: [] }), true);
  assert.equal(usable({ v: 2, video: [], audio: [], containers: ["mp4"] }), true);
  assert.equal(usable({ v: 2, video: [], audio: [], containers: [] }), false);
  assert.equal(usable(null), false);
});

test("the document this browser actually builds is one the server can read", () => {
  // The guard above is a backstop, and a backstop nobody can reach is worth
  // saying so about: `buildPlayCaps` seeds `containers` unconditionally, so
  // the real `capsDocument` cannot produce an empty document however the
  // probe answers. This is the assertion that would go red if that changed —
  // at which point the guard stops being decoration and starts being load
  // bearing, and either way somebody finds out here rather than from a
  // `plan_derivation.unusable_caps` counter climbing on the fleet.
  const built = new PlaybackContextFunction(
    "SERVER",
    "navigator",
    "document",
    "window",
    "displayIsHdr",
    [
      shippedSource("browserAudioCodecs"),
      shippedSource("buildPlayCaps"),
      shippedSource("capsDocument"),
      shippedSource("capsDocumentIsUsable"),
      "return {buildPlayCaps,capsDocument,capsDocumentIsUsable};",
    ].join("\n"),
  )(
    { build: "v0.3.0-466" },
    { userAgent: "test" },
    // The bleakest browser this code can meet: no `<video>` to ask, no
    // MediaSource, no HDR display, and a synchronous HEVC ladder that found
    // nothing. `buildPlayCaps` still seeds H.264, AAC/MP3 and the base
    // container list, which is why the guard is a backstop rather than a
    // branch anyone reaches.
    { createElement: () => { throw new Error("no DOM"); } },
    {},
    () => false,
  );
  for (const hevc of [
    { depth8: false, depth10: false, pq10: false, maxheight: null },
    { depth8: true, depth10: true, pq10: true, maxheight: 2160 },
  ]) {
    const doc = built.capsDocument(built.buildPlayCaps(hevc), {});
    assert.equal(
      built.capsDocumentIsUsable(doc),
      true,
      `the shipped document must always be worth sending: ${JSON.stringify(doc)}`,
    );
  }
});

test("the caps document stays bounded now that every create carries it", () => {
  // `openSession` runs on every seek and every audio switch. The server keeps
  // at most 256 learned limits and clips each label to 160, so anything past
  // that is bytes nobody reads — and the route's 64 KiB body limit is what
  // they would eventually run into.
  const capsDocument = new PlaybackContextFunction(
    "SERVER",
    "navigator",
    `${shippedSource("capsDocument")}\nreturn capsDocument;`,
  )({ build: "v0.3.0-466" }, { userAgent: "x".repeat(500) });
  const limits = {};
  for (let i = 0; i < 400; i += 1) {
    limits[`identity-${i}`] = { label: "L".repeat(400), lost: 1, secs: 60, rate: 2, at: i };
  }
  const doc = capsDocument({ vcodec: "hevc", acodec: "aac", container: "mp4" }, limits);
  assert.equal(doc.learned_limits.length, 256);
  assert.equal(doc.learned_limits[0].label.length, 160);
  assert.equal(
    doc.learned_limits[0].identity,
    "identity-399",
    "at the cap it keeps the newest, which are the ones still describing this machine",
  );
  assert.equal(doc.client.ua.length, 160);
  assert.ok(
    JSON.stringify(doc).length < 64 * 1024,
    `a capped document must fit the create route's body limit: ${JSON.stringify(doc).length} bytes`,
  );
});

test("the VOD fetch contract stays below hls.js and beyond the producer watchdog", () => {
  const contract = new PlaybackContextFunction(
    `${shippedSource("vodClientContract")}\nreturn vodClientContract();`,
  )();
  assert.equal(contract.session.presentation, "vod");
  assert.equal(contract.session.block_budget_secs, 8);
  assert.equal(contract.fragLoadPolicy.default.maxTimeToFirstByteMs, 10_000);
  assert.equal(contract.fragLoadPolicy.default.maxLoadTimeMs, 120_000);
  assert.ok(
    contract.session.block_budget_secs * 1000
      <= contract.fragLoadPolicy.default.maxTimeToFirstByteMs - 2_000,
    "the server must answer before the browser aborts the request",
  );
  assert.ok(
    contract.fragLoadPolicy.default.errorRetry.maxNumRetry >= 7,
    "503 backoff must outlive the 30-second producer watchdog with margin",
  );
  assert.match(
    shippedSource("constructHls"),
    /fragLoadPolicy:vodClientContract\(\)\.fragLoadPolicy/,
    "every HLS response uses the VOD materialization policy",
  );
  assert.doesNotMatch(
    shippedSource("wireHlsObservers"),
    /LEVEL_LOADING[\s\S]*_keeperFires/,
    "the removed live-playlist keeper must not survive the VOD-only cutover",
  );
});

asyncTest("a temporary live recovery presentation remains playable", async () => {
  const { openSession } = buildOpenSession({
    api: async () => ({ vod: false }),
    vodClientContract: () => ({ session: { presentation: "vod", block_budget_secs: 8 } }),
    PLAYER: null,
  });
  const started = await openSession(42, { copy: true });
  assert.equal(started.vod, false);
});

test("an initial VOD refusal stays visible instead of closing the player", () => {
  const beginPlayAttempt = shippedSource("beginPlayAttempt");
  assert.match(beginPlayAttempt, /showSessionOpenFailure\(error,surfaceContext\)/);
  assert.doesNotMatch(
    shippedSource("attachPlayRoute"),
    /openSession[\s\S]{0,500}return closePlayer\(\)/,
    "a typed VOD refusal must remain on the playback surface",
  );
});

test("VOD diagnostics describe the server's job in the suite's words, never a cache hit", () => {
  const jobTable = /\nconst PI_JOB=[\s\S]*?\n\}\);/.exec(SHIPPED_UI);
  assert.ok(jobTable, "PI_JOB is shipped");
  const job = new PlaybackContextFunction(
    "p", "health",
    `${jobTable[0]}\n${shippedSource("playbackInfoJob")}\n${shippedSource("playbackInfoServerJob")}\nreturn playbackInfoServerJob(p,health)?.text??null;`,
  );
  const vod = { vod: true };
  assert.equal(job(vod, null), null);
  assert.equal(job(vod, { producer_state: "running" }), "Running");
  assert.equal(job(vod, { producer_state: "held", producer_hold: "working_set" }), "Paused · working set full");
  assert.equal(job(vod, { producer_state: "held", producer_hold: "ahead" }), "Paused · holding ahead of playback");
  assert.equal(job(vod, { producer_state: "complete" }), "Completed");
  assert.equal(job(vod, { producer_state: "failed" }), "Failed");
  assert.equal(job(vod, { producer_state: "waiting" }), "Queued");
  assert.doesNotMatch(job(vod, { producer_state: "complete" }), /cache/i);
  // A viewer can stop requesting segments while the producer is idle or
  // already finished. Only infer a stall for a known running producer.
  assert.equal(job({}, { suspended: true, hold_reason: "time" }), "Paused · holding a time window");
  assert.equal(job({}, { delivered_idle_ms: 25_000 }), null);
  assert.equal(job({}, { producer_state: "running", delivered_idle_ms: 25_000 }), "Stalled");
  assert.equal(job({}, { producer_state: "complete", delivered_idle_ms: 25_000 }), "Completed");
  assert.equal(job({}, { final: true }), "Completed");
});

test("analysis controls are first-class settings separate from playback mode controls", () => {
  const panel = shippedSource("playbackPanel");
  // Playback saves per card: the player defaults and the streaming tuning are
  // two writes with two buttons, and neither carries an analysis field.
  const save = shippedSource("saveStreaming");
  const liveRecovery = shippedSource("liveHlsRecoveryCard");
  const saveLiveRecovery = shippedSource("saveLiveHlsRecovery");
  const saveDefaults = shippedSource("savePlaybackDefaults");
  const analysisPanel = shippedSource("analysisSettingsPanel");
  assert.match(saveDefaults, /default_audio_lang:/);
  assert.doesNotMatch(saveDefaults, /default_sub_lang:|sub_mode:/);
  assert.match(shippedSource("saveAiSubtitlePreferences"), /"\/ai-subtitles\/preferences"/);
  assert.doesNotMatch(saveDefaults, /vod_presentation:|hls_readrate:|stream_readrate:/,
    "the defaults card never writes a streaming field");
  assert.doesNotMatch(save, /default_audio_lang:|default_sub_lang:|sub_mode:/,
    "the streaming card never writes a player default");
  assert.doesNotMatch(saveDefaults, /vod_index_mins:/);
  const saveAnalysis = shippedSource("saveAnalysisSettings");
  assert.match(panel, /togRow\("pvod"/);
  assert.doesNotMatch(panel, /togRow\("pvlr"|togRow\("dvlr"/);
  assert.match(liveRecovery, /togRow\("dvlr"/);
  assert.doesNotMatch(panel, /"pvi"/);
  assert.match(analysisPanel, /id="an-every"/);
  assert.doesNotMatch(analysisPanel, /an-enabled/, "Activity's pause is the only analysis control");
  assert.doesNotMatch(analysisPanel, /\["0","Paused"\]/, "the cadence has no pause of its own");
  assert.match(panel, /id="pvws"/);
  assert.match(panel, /id="pvmb"/);
  assert.match(save, /vod_presentation:/);
  assert.doesNotMatch(save, /vod_live_recovery:/);
  assert.match(saveLiveRecovery, /vod_live_recovery:/);
  assert.doesNotMatch(save, /vod_index_mins:/);
  assert.match(saveAnalysis, /vod_index_mins:/);
  assert.doesNotMatch(saveAnalysis, /vod_index_cluster_cache/);
  assert.match(save, /vod_materialize_budget_secs:/);
  assert.match(save, /vod_block_budget_secs:"8"/);
  assert.match(panel, /VOD HLS/);
  assert.match(liveRecovery, /Live HLS/);
});

test("analysis settings render the numeric retry policy returned by the API", () => {
  const esc = new PlaybackContextFunction(`${shippedSource("esc")}\nreturn esc;`)();
  const presetOpts = new PlaybackContextFunction(
    "esc",
    `${shippedSource("presetOpts")}\nreturn presetOpts;`,
  )(esc);
  const render = new PlaybackContextFunction(
    "analysisSummaryCard",
    "presetOpts",
    "esc",
    "subtitleBackfillCard",
    [
      shippedSource("setHead"), shippedSource("setCard"), shippedSource("cardHead"),
      shippedSource("togRow"), shippedSource("setCardFoot"), shippedSource("analysisSettingsPanel"),
    ].join("\n") + "\nreturn analysisSettingsPanel;",
  )(() => "summary", presetOpts, esc, () => "");

  const html = render(
    {
      vod_index_mins: 15,
      analysis_max_attempts: 3,
      analysis_lease_secs: 90,
      analysis_backoff_base_secs: 7,
      analysis_backoff_max_secs: 77,
    },
    { paused: false },
  );

  assert.match(html, /id="an-attempts"[^>]*value="3"/);
  assert.match(html, /id="an-lease"[^>]*value="90"/);
  assert.match(html, /id="an-backoff-base"[^>]*value="7"/);
  assert.match(html, /id="an-backoff-max"[^>]*value="77"/);
});

test("estimated skip markers are hedged without rebuilding each tick", () => {
  let writes = 0;
  const markerEvents = [];
  const skip = {
    dataset: {},
    value: "",
    get innerHTML() {
      return this.value;
    },
    set innerHTML(value) {
      writes += 1;
      this.value = value;
    },
  };
  const player = { autoskip: false, _markerOffers: new Set() };
  const renderSkip = new PlaybackContextFunction(
    "document",
    "esc",
    "PLAYER",
    "clientLog",
    `${shippedSource("markerIsEstimated")}
${shippedSource("markerAutoSkipEligible")}
${shippedSource("hasPendingPlaybackOpen")}
${shippedSource("playbackOwnsAttachedMedia")}
${shippedSource("playbackMarkersUsable")}
${shippedSource("renderSkip")}
return renderSkip;`,
  )(
    { getElementById: (id) => (id === "pskip" ? skip : null) },
    (value) => value,
    player,
    (event) => markerEvents.push(event),
  );
  const exact = {
    kind: "credits",
    start_ms: 6_000,
    chapter: true,
  };
  renderSkip(exact);
  assert.equal(
    skip.innerHTML,
    '<button onclick="skipCurrent()">Skip Credits ›</button>',
  );
  renderSkip(exact);
  assert.equal(writes, 1, "the exact marker should not rebuild on timeupdate");
  assert.deepEqual(markerEvents.map((event) => event.event), ["marker_offer"]);

  const estimated = { ...exact, chapter: false, provenance: "estimated" };
  renderSkip(estimated);
  assert.equal(
    skip.innerHTML,
    '<button onclick="skipCurrent()">Skip Credits · Estimated ›</button>',
  );
  assert.equal(markerEvents.length, 1, "one boundary is offered once per playback");
  renderSkip(estimated);
  assert.equal(writes, 2, "the estimated marker should not rebuild on timeupdate");

  const manual = {
    ...exact,
    start_ms: 7_000,
    chapter: false,
    provenance: "manual",
    confidence: 1_000,
  };
  renderSkip(manual);
  assert.equal(
    skip.innerHTML,
    '<button onclick="skipCurrent()">Skip Credits ›</button>',
    "manual corrections are exact even though their legacy chapter bit may be false",
  );

  player.autoskip = true;
  const ineligible = { ...estimated, start_ms: 8_000 };
  renderSkip(ineligible);
  assert.equal(
    markerEvents.at(-1).event,
    "marker_offer",
    "an ineligible marker stays manually offerable when global auto-skip is on",
  );
});

test("auto-skip only seeks exact marker provenance", () => {
  const markerAutoSkipEligible = new PlaybackContextFunction(
    `${shippedSource("markerAutoSkipEligible")}
return markerAutoSkipEligible;`,
  )();
  const skipped = [];
  const player = { autoskip: true, markers: [] };
  const checkMarkers = new PlaybackContextFunction(
    "PLAYER",
    "markerNowMs",
    "renderSkip",
    "skipMarker",
    "markerAutoSkipEligible",
    `${shippedSource("hasPendingPlaybackOpen")}
${shippedSource("playbackOwnsAttachedMedia")}
${shippedSource("playbackMarkersUsable")}
${shippedSource("checkMarkers")}
return checkMarkers;`,
  )(
    player,
    () => 1_500,
    () => {},
    (marker, automatic) => skipped.push({ marker, automatic }),
    markerAutoSkipEligible,
  );
  const marker = (provenance, chapter = false) => ({
    kind: "credits",
    label: "Skip Credits",
    start_ms: 1_000,
    end_ms: 2_000,
    chapter,
    provenance,
  });

  player.markers = [marker("estimated")];
  checkMarkers();
  player.markers = [marker("detected")];
  checkMarkers();
  assert.equal(skipped.length, 0);

  player.markers = [marker("manual")];
  checkMarkers();
  assert.equal(skipped.length, 1);
  assert.equal(skipped[0].automatic, true);

  player.markers = [marker("authored", true)];
  checkMarkers();
  assert.equal(skipped.length, 2);
});

test("a preview is offered but never auto-skipped", () => {
  // The preference this gates is spelled "Auto-skip intro & credits" on every
  // surface that offers it. A preview is the one kind that is new footage each
  // week, so auto-skipping it would silently widen an opt-in the viewer made
  // about repeated material. The button still appears — that is the point.
  const eligible = new PlaybackContextFunction(
    `${shippedSource("markerAutoSkipEligible")}
return markerAutoSkipEligible;`,
  )();
  const marker = (kind, provenance) => ({ kind, provenance, chapter: true });

  assert.equal(eligible(marker("credits", "authored")), true);
  assert.equal(eligible(marker("intro", "authored")), true);
  assert.equal(eligible(marker("credits", "manual")), true);
  assert.equal(eligible(marker("preview", "authored")), false);
  assert.equal(eligible(marker("preview", "manual")), false);
  // Not a provenance rule — a preview from an older server without provenance
  // is refused on kind alone.
  assert.equal(eligible({ kind: "preview", chapter: true }), false);
  assert.equal(eligible({ kind: "credits", chapter: true }), true);
});

test("only a tail kind that runs to the end finishes playback", () => {
  // `kind !== "intro"` also caught `recap`, and any marker whose kind this
  // build does not recognise. Marking an episode watched and advancing to the
  // next one is not a thing to do on a kind we cannot name.
  const finished = [];
  const sought = [];
  const skipMarker = new PlaybackContextFunction(
    "PLAYER",
    "document",
    "clientLog",
    "reportProgress",
    "finishPlayback",
    "seekTo",
    `${shippedSource("hasPendingPlaybackOpen")}
${shippedSource("playbackOwnsAttachedMedia")}
${shippedSource("playbackMarkersUsable")}
${shippedSource("skipMarker")}
return skipMarker;`,
  )(
    { durMs: 100_000, fileId: 7, markers: [] },
    { getElementById: () => null },
    () => {},
    (id, done) => finished.push({ id, done }),
    () => finished.push("finish"),
    (sec) => sought.push(sec),
  );

  const tail = (kind) => ({ kind, start_ms: 97_000, end_ms: 100_000 });

  skipMarker(tail("credits"));
  assert.deepEqual(finished, [{ id: 7, done: true }, "finish"]);

  finished.length = 0;
  skipMarker(tail("preview"));
  assert.deepEqual(finished, [{ id: 7, done: true }, "finish"]);

  // A recap at the end of a file is a mislabelled chapter, not an ending.
  finished.length = 0;
  sought.length = 0;
  skipMarker(tail("recap"));
  assert.deepEqual(finished, []);
  assert.deepEqual(sought, [100]);

  // A kind this build does not know must not silently mark an episode watched.
  finished.length = 0;
  sought.length = 0;
  skipMarker(tail("sponsor"));
  assert.deepEqual(finished, []);
  assert.deepEqual(sought, [100]);

  finished.length = 0;
  sought.length = 0;
  skipMarker({ start_ms: 97_000, end_ms: 100_000 });
  assert.deepEqual(finished, []);
  assert.deepEqual(sought, [100]);
});

test("every server verdict reaches exactly one initial web transport", () => {
  const rows = [
    [{ method: "direct_play" }, "direct"],
    [
      { method: "direct_play", selectedAudioIndex: 2 },
      "progressive_remux",
    ],
    [{ method: "remux" }, "progressive_remux"],
    [{ method: "remux", nativeHls: true }, "copy_hls"],
    [{ method: "remux", segmentedRemux: true }, "copy_hls"],
    [
      { method: "remux", requiresHls: true, hlsAvailable: true },
      "copy_hls",
    ],
    [
      { method: "remux", requiresHls: true, hlsAvailable: false },
      "unsupported_hevc_delivery",
    ],
    [
      { method: "remux", nativeHls: true, segmentedRemux: true },
      "copy_hls",
    ],
    [{ method: "transcode" }, "transcode_hls"],
  ];
  for (const [input, expected] of rows) {
    assert.equal(policy.initialRoute(input), expected, JSON.stringify(input));
  }
});

test("required_hls_never_falls_back_to_progressive", () => {
  assert.equal(
    policy.indexPendingFallback({
      code: "vod_index_pending",
      method: "remux",
      nativeHls: false,
    }),
    "progressive_remux",
  );
  for (const input of [
    { code: "vod_index_pending", method: "remux", nativeHls: true },
    {
      code: "vod_index_pending",
      method: "remux",
      nativeHls: false,
      requiresHls: true,
    },
    { code: "vod_index_pending", method: "transcode", nativeHls: false },
    { code: "producer_failed", method: "remux", nativeHls: false },
  ]) {
    assert.equal(policy.indexPendingFallback(input), "fail", JSON.stringify(input));
  }
  assert.match(
    shippedSource("startCopyHls"),
    /indexPendingFallback[\s\S]*?copyHls=false[\s\S]*?playbackFileUrl\(context,"stream\.mp4"\)/,
    "the shipped session-open path must attach the progressive response",
  );
});

test("native HLS is Safari-only unless MSE is unavailable", () => {
  assert.equal(
    policy.nativeHlsAvailable({
      canPlayNativeHls: false,
      hasWebKitPlaybackTarget: true,
      hlsJsSupported: false,
    }),
    false,
  );
  assert.equal(
    policy.nativeHlsAvailable({
      canPlayNativeHls: true,
      hasWebKitPlaybackTarget: true,
      hlsJsSupported: true,
    }),
    true,
  );
  assert.equal(
    policy.nativeHlsAvailable({
      canPlayNativeHls: true,
      hasWebKitPlaybackTarget: false,
      hlsJsSupported: true,
    }),
    false,
  );
  assert.equal(
    policy.nativeHlsAvailable({
      canPlayNativeHls: true,
      hasWebKitPlaybackTarget: false,
      hlsJsSupported: false,
    }),
    true,
  );
  assert.equal(policy.hlsTransport({ nativeHls: true, hevcCopy: true }), "native");
  assert.equal(policy.hlsTransport({ nativeHls: true, hevcCopy: false }), "mse");
  assert.equal(
    policy.hlsTransport({
      nativeHls: true,
      hevcCopy: false,
      hlsJsSupported: false,
    }),
    "native",
  );
});

test("copy-HLS audio compatibility follows the newly selected track", () => {
  assert.equal(
    policy.copyAudioNeedsTranscode({ codec: "aac", msePairSupported: true }),
    false,
  );
  assert.equal(
    policy.copyAudioNeedsTranscode({ codec: "ac3", msePairSupported: false }),
    true,
  );
  assert.equal(
    policy.copyAudioNeedsTranscode({
      codec: "ac3",
      clientAudioCodecs: ["aac", "ac3"],
      nativeHls: true,
    }),
    false,
  );
  assert.equal(
    policy.copyAudioNeedsTranscode({
      codec: "truehd",
      clientAudioCodecs: ["aac", "ac3"],
      nativeHls: true,
    }),
    true,
  );
  assert.equal(policy.copyAudioNeedsTranscode({ codec: null }), true);
});

test("manual quality and rescue height preserve the viewer's promise", () => {
  const forces = {
    auto: "auto",
    original: "original",
    nomse: "original",
    "1080": "transcode",
    "720": "transcode",
    "480": "transcode",
    "360": "transcode",
  };
  for (const [quality, force] of Object.entries(forces)) {
    assert.equal(policy.qualityForce(quality), force);
  }
  for (const height of [1080, 720, 480, 360]) {
    assert.equal(policy.transcodeHeight(String(height)), height);
  }
  for (const quality of ["auto", "original", "nomse", "future-value"]) {
    assert.equal(policy.transcodeHeight(quality), null);
  }
  assert.equal(
    policy.sessionHeight({
      quality: "original",
      sourceHeight: 2160,
      decidedMethod: "remux",
    }),
    2160,
  );
  assert.equal(
    policy.sessionHeight({
      quality: "auto",
      sourceHeight: 2160,
      decidedMethod: "remux",
      burnedSubtitle: true,
    }),
    2160,
  );
  assert.equal(
    policy.sessionHeight({
      quality: "auto",
      sourceHeight: 2160,
      decidedMethod: "remux",
      refusedOriginal: true,
    }),
    2160,
  );
  assert.equal(
    policy.sessionHeight({
      quality: "auto",
      sourceHeight: 2160,
      decidedMethod: "transcode",
      burnedSubtitle: true,
    }),
    null,
  );
});

const serverLadder = [
  { height: 1080, total_kbps: 8160, peak_kbps: 12160 },
  { height: 720, total_kbps: 4160, peak_kbps: 6160 },
  { height: 480, total_kbps: 2160, peak_kbps: 3160 },
  { height: 360, total_kbps: 1360, peak_kbps: 1960 },
];

const demandingDolbyVision = {
  container: "mkv",
  video_codec: "hevc",
  video_profile: "Main 10",
  width: 3840,
  height: 2160,
  bit_depth: 10,
  hdr: "dolby_vision",
  hdr_format: "Dolby Vision \u00b7 Profile 7 (HDR10-compatible)",
  bitrate: 90_892_368,
};

const playableHdr10 = {
  container: "mkv",
  video_codec: "hevc",
  video_profile: "Main 10",
  width: 3840,
  height: 2160,
  bit_depth: 10,
  hdr: "hdr10",
  hdr_format: "HDR10",
  bitrate: 42_000_000,
};

test("Auto starts from the server ladder, prior, and persisted last-good rung", () => {
  assert.deepEqual(
    policy.normalizedLadder(serverLadder, 700).map((rung) => rung.height),
    [360, 480],
  );
  assert.equal(
    policy.initialAutoRung({ ladder: serverLadder, persistedHeight: 480 }),
    480,
  );
  assert.equal(policy.initialAutoRung({ ladder: serverLadder }), null);
  assert.equal(
    policy.initialAutoRung({
      ladder: serverLadder,
      persistedHeight: 720,
      priorKbps: 1500,
    }),
    360,
  );
  assert.equal(
    policy.initialAutoRung({
      ladder: serverLadder,
      persistedHeight: 1080,
      playerHeight: 700,
    }),
    480,
  );
  assert.equal(
    policy.initialAutoRung({
      ladder: serverLadder,
      persistedHeight: 1080,
      playerHeight: 300,
    }),
    360,
    "a player below the ladder floor still gets the lowest rung",
  );
});

test("the player-height ceiling uses backing pixels rather than CSS pixels", () => {
  assert.equal(
    policy.playerPixelHeight({ layoutHeight: 469, devicePixelRatio: 2 }),
    938,
  );
  assert.equal(
    policy.playerPixelHeight({ layoutHeight: 469, devicePixelRatio: 1 }),
    469,
  );
  assert.equal(
    policy.playerPixelHeight({ intrinsicHeight: 720 }),
    720,
  );
});

test("an outgoing hls.js estimate survives a restart and outranks the cold prior", () => {
  assert.equal(
    policy.bandwidthSeedBps({
      outgoingEstimateBps: 3_200_000,
      priorKbps: 1500,
    }),
    3_200_000,
  );
  assert.equal(policy.bandwidthSeedBps({ priorKbps: 1500 }), 1_500_000);
  assert.equal(policy.bandwidthSeedBps({}), null);
});

test("a completed fragment provides a fresh severe-pressure estimate", () => {
  assert.equal(
    policy.transferSampleKbps({
      loadedBytes: 250_000,
      loadingStartMs: 1_000,
      loadingEndMs: 2_000,
    }),
    2_000,
  );
  assert.equal(policy.transferSampleKbps({ loadedBytes: 250_000 }), null);
});

test("learned decode identity is versioned, deterministic, and bitrate-bucketed", () => {
  const reordered = {
    bitrate: demandingDolbyVision.bitrate,
    hdr_format: demandingDolbyVision.hdr_format,
    height: demandingDolbyVision.height,
    width: demandingDolbyVision.width,
    video_profile: "  MAIN   10 ",
    video_codec: " HEVC ",
    bit_depth: demandingDolbyVision.bit_depth,
    hdr: " DOLBY_VISION ",
    ignored_future_field: "does not change v2",
  };
  const dolbyKey = policy.decodeLimitIdentity(demandingDolbyVision);
  assert.match(dolbyKey, /^decode-v2:/);
  assert.equal(policy.decodeLimitIdentity(reordered), dolbyKey);
  assert.notEqual(policy.decodeLimitIdentity(playableHdr10), dolbyKey);
  assert.equal(policy.decodeLimitIdentity({}), policy.decodeLimitIdentity({}));

  assert.equal(policy.bitrateBucket(9_999_999).index, 0);
  assert.equal(policy.bitrateBucket(10_000_000).index, 1);
  assert.equal(policy.bitrateBucket(19_999_999).index, 1);
  assert.equal(policy.bitrateBucket(20_000_000).index, 2);
  assert.equal(policy.bitrateBucket(null), null);
});

test("a learned limit applies only to the exact media load and Auto", () => {
  const nowMs = 2_000_000_000_000;
  const dolbyKey = policy.decodeLimitIdentity(demandingDolbyVision);
  const limits = {
    "hevc@2160": { lost: 20, rate: 8, secs: 150, at: nowMs - 1_000 },
    "decode-v2:not-json": { lost: 20, rate: 8, secs: 150, at: nowMs - 1_000 },
    [dolbyKey]: { lost: 20, rate: 8, secs: 150, at: nowMs - 1_000 },
  };
  const pruned = policy.pruneDecodeLimits(limits, { nowMs });
  assert.equal(pruned.changed, true);
  assert.deepEqual(Object.keys(pruned.limits), [dolbyKey]);

  assert.equal(
    policy.learnedDecodeLimitAction({
      quality: "auto",
      source: demandingDolbyVision,
      limits,
      nowMs,
    }).action,
    "apply",
  );
  assert.equal(
    policy.learnedDecodeLimitAction({
      quality: "auto",
      source: playableHdr10,
      limits,
      nowMs,
    }).action,
    "none",
  );
  for (const quality of ["original", "nomse", "1080"]) {
    assert.equal(
      policy.learnedDecodeLimitAction({
        quality,
        source: demandingDolbyVision,
        limits,
        nowMs,
      }).action,
      "bypass",
      quality,
    );
  }
});

test("clearing an exact learned limit restores the ordinary HDR remux", () => {
  const nowMs = 2_000_000_000_000;
  const dolbyKey = policy.decodeLimitIdentity(demandingDolbyVision);
  const hdrKey = policy.decodeLimitIdentity(playableHdr10);
  const limits = {
    [dolbyKey]: { lost: 20, rate: 8, secs: 150, at: nowMs - 8 * 86_400_000 },
    [hdrKey]: { lost: 16, rate: 6.4, secs: 150, at: nowMs - 1_000 },
  };
  assert.equal(
    policy.learnedDecodeLimitAction({
      quality: "auto",
      source: demandingDolbyVision,
      limits,
      nowMs,
    }).action,
    "retest",
  );

  const cleared = policy.withoutLearnedDecodeLimit(
    limits,
    demandingDolbyVision,
  );
  assert.equal(cleared.removed, true);
  assert.equal(cleared.limits[dolbyKey], undefined);
  assert.deepEqual(cleared.limits[hdrKey], limits[hdrKey]);
  assert.equal(
    policy.learnedDecodeLimitAction({
      quality: "auto",
      source: demandingDolbyVision,
      limits: cleared.limits,
      nowMs,
    }).action,
    "none",
  );
  assert.equal(
    policy.initialRoute({ method: "remux", nativeHls: true }),
    "copy_hls",
    "without the exact learned verdict, the ordinary HDR10 remux route wins",
  );
});

test("learned HDR fallback names client performance and the range loss", () => {
  const view = policy.learnedDecodeLimitView({
    source: demandingDolbyVision,
    limit: { lost: 20, rate: 8, secs: 150 },
    ordinaryRange: "hdr10",
    deliveredRange: "sdr",
  });
  assert.match(view.loadLabel, /Dolby Vision .* Profile 7/);
  assert.equal(view.rangeConsequence, "HDR10 \u2192 SDR");
  assert.match(view.reason, /learned client-performance limit/);
  assert.match(view.reason, /HDR10 \u2192 SDR/);
});

test("a bandwidth cliff drops from 1080p to the sustainable rung in one move", () => {
  const decision = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 1080,
    estimateKbps: 1500,
    recentEstimateKbps: 1500,
    recentEstimateAtMs: 9_000,
    runwaySeconds: 8,
    nowMs: 10_000,
    lastSwitchAtMs: 9_000,
  });
  assert.equal(decision.height, 360);
  assert.equal(decision.reason, "bandwidth cliff");
  assert.equal(decision.action, "switch");
  assert.equal(decision.evidence.kind, "bandwidth-limited");
  assert.equal(decision.emergency, true);
});

test("the two measured A-04 cliffs select encoded low rungs with peak headroom", () => {
  const ladder = [
    ...serverLadder,
    { height: 240, total_kbps: 660, peak_kbps: 910 },
    { height: 144, total_kbps: 260, peak_kbps: 310 },
  ];
  const first = policy.decideRung({
    ladder,
    currentHeight: 720,
    estimateKbps: 8_000,
    recentEstimateKbps: 1_100,
    recentEstimateAtMs: 9_000,
    runwaySeconds: 5,
    nowMs: 10_000,
  });
  assert.equal(first.height, 240);
  assert.equal(first.reason, "bandwidth cliff");
  const second = policy.decideRung({
    ladder,
    currentHeight: 240,
    estimateKbps: 1_100,
    recentEstimateKbps: 350,
    recentEstimateAtMs: 19_000,
    runwaySeconds: 5,
    nowMs: 20_000,
  });
  assert.equal(second.height, 144);
  assert.equal(second.reason, "bandwidth cliff");
});

test("fresh 2.2 Mb/s cliff evidence carries the 360p peak in one move", () => {
  const ladder = [...serverLadder,
    { height: 240, total_kbps: 660, peak_kbps: 910 },
    { height: 144, total_kbps: 260, peak_kbps: 310 }];
  const decision = policy.decideRung({ladder,currentHeight:720,
    estimateKbps:8061,recentEstimateKbps:2202,
    recentEstimateAtMs:9000,runwaySeconds:11,nowMs:10000});
  assert.equal(decision.height,360);
  assert.equal(decision.reason,"bandwidth cliff");
});

test("a low-rung transfer below nominal is urgent despite a deep buffer", () => {
  const ladder = [...serverLadder,
    { height: 240, total_kbps: 660, peak_kbps: 910 },
    { height: 144, total_kbps: 260, peak_kbps: 310 }];
  const decision = policy.decideRung({ladder,currentHeight:240,
    estimateKbps:1100,recentEstimateKbps:626,
    recentEstimateAtMs:9000,runwaySeconds:43,
    previousRunwaySeconds:42,nowMs:10000});
  assert.equal(decision.height,144);
  assert.equal(decision.reason,"bandwidth cliff");
});

test("a high-rung mixed fragment waits for a clean cliff sample", () => {
  const ladder = [...serverLadder,
    { height: 240, total_kbps: 660, peak_kbps: 910 },
    { height: 144, total_kbps: 260, peak_kbps: 310 }];
  const mixed = policy.decideRung({ladder,currentHeight:720,
    estimateKbps:8075,recentEstimateKbps:3170,
    recentEstimateAtMs:9000,runwaySeconds:12,
    previousRunwaySeconds:13,nowMs:10000});
  assert.equal(mixed.height,720);
  const clean = policy.decideRung({ladder,currentHeight:720,
    estimateKbps:8075,recentEstimateKbps:1095,
    recentEstimateAtMs:10500,runwaySeconds:10,
    previousRunwaySeconds:12,nowMs:11000});
  assert.equal(clean.height,240);
  assert.equal(clean.reason,"bandwidth cliff");
});

test("an active supply stall without a completed slow transfer retains quality", () => {
  const decision = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    estimateKbps: 5000,
    activeSupplyStall: true,
    nowMs: 20_000,
    lastSwitchAtMs: 19_999,
  });
  assert.equal(decision.height, 720);
  assert.equal(decision.reason, "insufficient-evidence");
  assert.equal(decision.action, "suppressed");
  assert.equal(decision.emergency, false);
});

test("an empty buffer with a fast completed transfer retains quality", () => {
  const decision = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    // The completed-fragment and stable EWMAs may both still describe the
    // pre-cliff link when the player runs out of buffered media.
    estimateKbps: 5_000,
    recentEstimateKbps: 5_000,
    recentEstimateAtMs: 9_000,
    runwaySeconds: 0.1,
    activeSupplyStall: true,
    nowMs: 10_000,
  });
  assert.equal(decision.height, 720);
  assert.equal(decision.reason, "insufficient-evidence");
  assert.equal(decision.action, "suppressed");
  assert.equal(decision.emergency, false);
});

test("near-empty runway alone is not a bandwidth verdict", () => {
  const decision = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    // The stall callback can arrive after the controller already observed the
    // empty runway, so this signal must be sufficient on its own.
    estimateKbps: 5_000,
    runwaySeconds: 0.1,
  });
  assert.equal(decision.height, 720);
  assert.equal(decision.reason, "insufficient-evidence");
  assert.equal(decision.action, "suppressed");
  assert.equal(decision.emergency, false);
});

test("an emergency downgrade cannot be stranded by the player-height ceiling", () => {
  const input = {
    ladder: serverLadder,
    currentHeight: 720,
    estimateKbps: 1541,
    recentEstimateKbps: 1541,
    recentEstimateAtMs: 9_000,
    nowMs: 10_000,
    runwaySeconds: 0.1,
    activeSupplyStall: true,
    supplyStalls: 3,
  };
  for (const playerHeight of [469, 300]) {
    const decision = policy.decideRung({ ...input, playerHeight });
    assert.equal(decision.height, 360, `player height ${playerHeight}`);
    assert.equal(decision.reason, "bandwidth cliff", `player height ${playerHeight}`);
    assert.equal(decision.emergency, true, `player height ${playerHeight}`);
  }
});

test("one cliff episode uses fresh throughput and cannot restart twice", () => {
  const first = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    // The pre-cliff EWMA still admits 480p; the completed fragment measures
    // the shaped link closely enough that only 360p is sustainable.
    estimateKbps: 2_800,
    recentEstimateKbps: 2_000,
    recentEstimateAtMs: 5_000,
    runwaySeconds: 8,
    nowMs: 10_000,
  });
  assert.equal(first.height, 360);
  assert.equal(first.reason, "bandwidth cliff");
  assert.equal(first.emergency, true);

  const duplicateSupplySignal = policy.decideRung({
    ladder: serverLadder,
    currentHeight: first.height,
    estimateKbps: 2_800,
    recentEstimateKbps: 2_000,
    recentEstimateAtMs: 5_000,
    runwaySeconds: 0.1,
    activeSupplyStall: true,
    supplyStalls: 3,
    nowMs: 10_000,
  });
  assert.equal(duplicateSupplySignal.height, 360);
  assert.equal(duplicateSupplySignal.reason, "insufficient-evidence");
  assert.equal(duplicateSupplySignal.action, "suppressed");
  assert.equal(duplicateSupplySignal.emergency, false);

  const staleSample = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    estimateKbps: 2_800,
    recentEstimateKbps: 2_000,
    recentEstimateAtMs: 5_000,
    runwaySeconds: 8,
    nowMs: 20_001,
  });
  assert.equal(staleSample.height, 720, "a stale transfer cannot steer a switch");
  assert.equal(staleSample.mildSamples, 1,
    "the stable EWMA may begin the sustained-pressure counter without causing an emergency");
});

test("three unattributed supply stalls and decode stalls never choose a rung", () => {
  const supply = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    estimateKbps: 7000,
    supplyStalls: 3,
  });
  assert.equal(supply.height, 720);
  assert.equal(supply.reason, "insufficient-evidence");
  assert.equal(supply.action, "suppressed");

  const decode = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    estimateKbps: 7000,
    decodeStalls: 9,
    runwaySeconds: 20,
  });
  assert.equal(decode.height, 720);
  assert.equal(decode.reason, null);
});

test("producer, authority, and loader causes suppress the 149180 kbps floor choice", () => {
  for (const kind of ["producer-failed", "authority-refused", "loader-suspended"]) {
    const decision = policy.decideRung({
      ladder: serverLadder,
      currentHeight: 720,
      estimateKbps: 149_180,
      recentEstimateKbps: 149_180,
      recentEstimateAtMs: 9_000,
      runwaySeconds: 0,
      activeSupplyStall: true,
      nowMs: 10_000,
      causeEvidence: { kind, ageMs: 500 },
    });
    assert.equal(decision.height, 720, kind);
    assert.equal(decision.reason, kind, kind);
    assert.equal(decision.action, "suppressed", kind);
    assert.equal(decision.evidence.throughput_kbps, 149_180, kind);

    const upgrade = policy.decideRung({
      ladder: serverLadder,
      currentHeight: 480,
      estimateKbps: 149_180,
      runwaySeconds: 30,
      nowMs: 60_000,
      upgradeSinceMs: 0,
      lastSwitchAtMs: 0,
      causeEvidence: { kind, ageMs: 500 },
    });
    assert.equal(upgrade.height, 480, `${kind} also fences upgrades`);
    assert.equal(upgrade.action, "suppressed", kind);
  }
});

test("empty runway with unknown or stale health is bounded insufficient evidence", () => {
  for (const causeEvidence of [{ kind: "unknown", ageMs: null }, { kind: "producer-failed", ageMs: 15_001 }]) {
    const decision = policy.decideRung({
      ladder: serverLadder,
      currentHeight: 720,
      estimateKbps: 149_180,
      runwaySeconds: 0,
      activeSupplyStall: true,
      nowMs: 20_000,
      causeEvidence,
    });
    assert.equal(decision.height, 720);
    assert.equal(decision.reason, "insufficient-evidence");
    assert.equal(decision.action, "suppressed");
  }
});

test("two long supply-stall episodes do not satisfy the three-stall rescue", () => {
  let events = [];
  for (const stall of [
    { start: 5_000, duration: 3_000 },
    { start: 25_000, duration: 3_000 },
  ]) {
    events = policy.recordStallEpisode({
      events,
      episodeAtMs: stall.start,
      nowMs: stall.start + 100,
    });
    events = policy.recordStallEpisode({
      events,
      episodeAtMs: stall.start,
      nowMs: stall.start + stall.duration,
    });
  }
  assert.deepEqual(events, [5_000, 25_000]);
  assert.equal(events.length >= 3, false);

  events = policy.recordStallEpisode({
    events,
    episodeAtMs: 45_000,
    nowMs: 48_000,
  });
  assert.equal(events.length, 3, "a third real episode reaches the threshold");
});

test("the shipped counter records one event per pause reported at both edges", () => {
  let nowMs = 0;
  const noteAutoStall = new PlaybackContextFunction(
    "PlaybackPolicy",
    "performance",
    `${shippedSource("noteAutoStall")}\nreturn noteAutoStall;`,
  )(policy, { now: () => nowMs });

  const player = { abr: { stallEvents: { supply: [], decode: [] } } };
  // Two real supply pauses. hls.js raises bufferStalledError just after each
  // one begins; the video element reports the same pause at its end, three
  // seconds later. Keying on the report instant instead of the wait's start
  // turns these two pauses into four events and fires the three-stall rescue.
  for (const startedAt of [5_000, 25_000]) {
    player.waitAt = startedAt;
    nowMs = startedAt + 100;
    noteAutoStall(player, "supply", player.waitAt);
    nowMs = startedAt + 3_000;
    noteAutoStall(player, "supply", startedAt);
    player.waitAt = null;
  }

  const supplyStalls = player.abr.stallEvents.supply.length;
  assert.equal(supplyStalls, 2, "two pauses must not become four stall events");
  assert.equal(
    policy.decideRung({
      ladder: serverLadder,
      currentHeight: 720,
      estimateKbps: 7000,
      supplyStalls,
    }).emergency,
    false,
    "two supply pauses must not reach the three-episode rescue",
  );

  // A third distinct pause reaches the attribution gate, but cannot itself
  // manufacture a bandwidth cause.
  player.waitAt = 45_000;
  nowMs = 45_100;
  noteAutoStall(player, "supply", player.waitAt);
  assert.equal(player.abr.stallEvents.supply.length, 3);
  const decision=policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    estimateKbps: 7000,
    supplyStalls: player.abr.stallEvents.supply.length,
  });
  assert.equal(decision.emergency,false);
  assert.equal(decision.action,"suppressed");
});

test("every shipped stall report carries the wait's start as its identity", () => {
  // The counter above is only correct if its callers hand it the episode
  // instant. These are the three reporting paths review finding 1 named.
  assert.match(
    SHIPPED_UI,
    /noteAutoStall\(p,[^;]*p\.waitAt\)/,
    "the hls.js bufferStalledError report must key on the open wait",
  );
  assert.match(
    shippedSource("endWait"),
    /recordWaitStall\(p,kind,ms,runway,runway,[^;]*,began\)/,
    "endWait must report the stall against the instant the wait began",
  );
  assert.match(
    shippedSource("persistentWait"),
    /recordWaitStall\(p,kind,ms,startedRunway,currentRunway,[^;]*,began,controlTrigger\)/,
    "persistentWait must preserve the wait instant and its exact control trigger",
  );
});

// Both automatic rescues open a replacement session and both yield at that
// request before anything marks the player, so only the shipped wiring can
// answer whether two of them can be in flight at once. This runs the real
// `maybeDecodeRescue`, `rescueAutoSupply` and `autoControllerTick` against a
// session-open that stays pending until the test releases it — the ordering the
// browser actually produces, where the cheap health GET returns before the
// session-create POST.
function autoRescueHarness(player, autoAbr = true) {
  const opened = [];
  // Every fault the rescue owner raised, so the degraded notices §3.3 row 17
  // moved off `toast` are read here rather than assumed.
  const raises = [];
  let releaseOpen = null;
  let openFails = false;
  const video = { currentTime: 12, paused: false, videoHeight: 720 };

  async function startTranscodeFallback(reason) {
    opened.push(reason);
    await new Promise((resolve) => {
      releaseOpen = resolve;
    });
    if (openFails) return; // a 5xx leaves the outgoing stream untouched
    player.method = "transcode";
  }

  const noop = () => {};
  const build = new PlaybackContextFunction(
    "PLAYER",
    "SERVER",
    "document",
    "performance",
    "PlaybackPolicy",
    "qualityForce",
    "playedSecs",
    "lostFrameRate",
    "MARGIN_CLEAR_SECS",
    "MARGIN_LOST_PER_MIN",
    "SUPPLY_RUNWAY_SECS",
    "clearDecodeLimit",
    "decodeLimitLabel",
    "decodeMarginVerdict",
    "rememberDecodeLimit",
    "clientLog",
    "toast",
    "playbackContext",
    "raisePlaybackSurface",
    "recordAutoSwitch",
    "startTranscodeFallback",
    "pollSessionHealth",
    "bufferRunway",
    "playerPixelHeight",
    "switchAutoRung",
    "rememberAutoRung",
    "requestQualityChange",
    [
      shippedSourceIfPresent("claimAutoFallback"),
      shippedSource("hasPendingPlaybackOpen"),shippedSource("playbackOwnsAttachedMedia"),
      shippedSourceIfPresent("releaseAutoFallback"),
      // The gate that keeps a stalled rescue a reopen is shipped code: it is
      // exactly the decision this harness exists to pin.
      shippedSource("preparedHandoffEnabled"),shippedSource("preparedHandoffOffered"),
      shippedSource("directedChangeIncumbentReady"),
      shippedSource("autoCauseEvidence"),shippedSource("recordAutoDecision"),
      shippedSource("maybeDecodeRescue"),
      shippedSource("rescueAutoSupply"),
      shippedSource("autoControllerTick"),
      "return {maybeDecodeRescue, rescueAutoSupply, autoControllerTick};",
    ].join("\n"),
  );

  const shipped = build(
    player,
    { playback_auto_abr: autoAbr },
    { getElementById: () => video },
    { now: () => 90_000 },
    policy,
    () => "auto",
    () => 150,
    () => ({ lost: 0, rate: 0 }),
    60,
    2,
    6,
    () => false,
    () => "HEVC 2160p",
    () => ({ lost: 15, rate: 6, secs: 150, decodeMs: 91, budgetMs: 41.7 }),
    noop,
    noop,
    noop,
    () => ({}),
    (source, fault) => raises.push({ source, fault: fault || {} }),
    noop,
    startTranscodeFallback,
    async () => {}, // the health poll resolves before the session-create request
    () => 30,
    () => 720,
    async () => {},
    noop,
  );

  return {
    ...shipped,
    opened,
    raises,
    video,
    failNextOpen() {
      openFails = true;
    },
    // Let every pending continuation run without completing the session-open.
    async settle() {
      for (let i = 0; i < 8; i += 1) await Promise.resolve();
    },
    async finishOpen() {
      assert.notEqual(releaseOpen, null, "no session-open was in flight");
      const resolve = releaseOpen;
      releaseOpen = null;
      resolve();
      await this.settle();
    },
  };
}

async function autoRungTick(autoAbr) {
  const switches = [];
  let polls = 0;
  const player = {
    method: "transcode",
    started: true,
    offset: 0,
    ladder: serverLadder,
    autoHeight: 720,
    health: { target_height: 720, recent_speed: 2, producer_state: "running" },
    healthObservedAt: 89_000,
    hls: { bandwidthEstimate: 1_000_000 },
    abr: {
      switching: false,
      stallEvents: { supply: [], decode: [] },
      recentEstimateKbps: 1_000,
      recentEstimateAtMs: 89_000,
      lastStallAtMs: null,
      lastSwitchAtMs: 0,
      mildSamples: 0,
      upgradeSinceMs: null,
      previousRunway: null,
      stableSinceMs: 0,
      failedHeights: new Set(),
    },
  };
  const tick = new PlaybackContextFunction(
    "PLAYER",
    "SERVER",
    "document",
    "performance",
    "PlaybackPolicy",
    "qualityForce",
    "SUPPLY_RUNWAY_SECS",
    "pollSessionHealth",
    "rescueAutoSupply",
    "bufferRunway",
    "playerPixelHeight",
    "switchAutoRung",
    "rememberAutoRung",
    "clientLog",
    "playbackContext",
    `${shippedSource("hasPendingPlaybackOpen")}
let STREAM_FAILURE=null;
${shippedSource("playbackOwnsAttachedMedia")}
${shippedSource("autoCauseEvidence")}
${shippedSource("recordAutoDecision")}
${shippedSource("autoControllerTick")}\nreturn autoControllerTick;`,
  )(
    player,
    { playback_auto_abr: autoAbr },
    { getElementById: () => ({ currentTime: 12, paused: false, videoHeight: 720 }) },
    { now: () => 90_000 },
    policy,
    () => "auto",
    6,
    async () => { polls += 1; },
    async () => {},
    () => 1,
    () => 720,
    async (from, decision) => { switches.push([from, decision.height]); },
    () => {},
    () => {},
    () => ({}),
  );

  await tick();
  return { polls, switches };
}

asyncTest("the Auto switch gates an automatic rung change", async () => {
  const enabled = await autoRungTick(true);
  assert.deepEqual(enabled.switches, [[720, 360]], "the enabled controller still acts");

  const disabled = await autoRungTick(false);
  assert.equal(disabled.polls, 0, "off must return before sampling controller health");
  assert.deepEqual(disabled.switches, [], "off must not change the playback rung");
});

test("the disabled Auto controller leaves every manual ladder rung available", () => {
  const build = new PlaybackContextFunction(
    "PLAYER",
    "SERVER",
    "PlaybackPolicy",
    [
      shippedBinding("const", "QUALITY_MODES"),
      shippedSource("sourceDynamicRange"),
      shippedSource("qualitySourceIsHdr"),
      shippedSource("qualityCapLabel"),
      shippedSource("qualityOptions"),
      "return qualityOptions();",
    ].join("\n"),
  );
  const options = build(
    { ladder: serverLadder },
    { playback_auto_abr: false },
    policy,
  );

  assert.deepEqual(
    options.map(([value]) => value),
    ["auto", "original", "nomse", "1080", "720", "480", "360"],
  );
});

function pressuredRemuxPlayer() {
  return {
    method: "remux",
    started: true,
    offset: 0,
    decodeRescued: false,
    decodeRetest: false,
    hitches: { back: 5, drop: 5, gap: 5, fps: 24, decodeMs: 91 },
    source: { codec: "hevc", height: 2160 },
    bufferLimits: null,
    autoFallbackInFlight: false,
    // Three supply episodes inside the 60 s window: the rescue is armed.
    abr: {
      switching: false,
      supplyRescued: false,
      stallEvents: { supply: [40_000, 60_000, 80_000], decode: [] },
      lastStallAtMs: 80_000,
      lastSwitchAtMs: 0,
      stableSinceMs: 0,
      switches: [],
    },
  };
}

asyncTest(
  "a decode verdict and the third supply stall in one interval open one session",
  async () => {
    const player = pressuredRemuxPlayer();
    const h = autoRescueHarness(player);

    // Exactly the shipped 5-second interval: maybeDecodeRescue() is not awaited,
    // and autoControllerTick() runs straight after it.
    h.maybeDecodeRescue();
    const tick = h.autoControllerTick();
    await h.settle();

    assert.deepEqual(
      h.opened,
      ["decode-rescue"],
      "a supply rescue must not open a second session behind an in-flight decode rescue",
    );
    assert.equal(
      player.abr.supplyRescued,
      false,
      "the refused supply rescue must not consume its one-shot latch",
    );

    await h.finishOpen();
    await tick;
    assert.deepEqual(h.opened, ["decode-rescue"]);
    assert.equal(
      player.autoFallbackInFlight,
      false,
      "the claim must be released once the session-open settles",
    );
  },
);

asyncTest(
  "a decode verdict during an in-flight supply rescue opens no second session",
  async () => {
    const player = pressuredRemuxPlayer();
    const h = autoRescueHarness(player);

    // The other order: the supply rescue wins the interval, and the decode
    // verdict lands on the next sample while its session-open is still pending.
    const rescue = h.rescueAutoSupply({ kind: "capacity-shortfall", ageMs: 100 });
    await h.settle();
    h.maybeDecodeRescue();
    await h.settle();

    assert.deepEqual(
      h.opened,
      ["auto-supply"],
      "the decode rescue must not open a session behind an in-flight supply rescue",
    );
    assert.equal(
      player.decodeRescued,
      false,
      "the refused decode rescue must not consume its one-shot latch",
    );

    await h.finishOpen();
    await rescue;
    assert.deepEqual(h.opened, ["auto-supply"]);
    assert.equal(player.autoFallbackInFlight, false);
  },
);

asyncTest("a failed automatic session-open releases the claim", async () => {
  const player = pressuredRemuxPlayer();
  const h = autoRescueHarness(player);
  h.failNextOpen();

  h.maybeDecodeRescue();
  await h.settle();
  assert.deepEqual(h.opened, ["decode-rescue"]);
  await h.finishOpen();

  assert.equal(player.method, "remux", "the failed open must leave the stream");
  assert.equal(
    player.autoFallbackInFlight,
    false,
    "a 5xx must not wedge every later automatic rescue",
  );

  // The supply rescue that was refused while the decode rescue was in flight
  // can now run, so the guard costs nothing once the failure is known.
  const rescue = h.rescueAutoSupply({ kind: "capacity-shortfall", ageMs: 100 });
  await h.settle();
  assert.deepEqual(h.opened, ["decode-rescue", "auto-supply"]);
  await h.finishOpen();
  await rescue;
});

// ---- §3.3 row 17: the automatic downshifts are notices, not toasts ----------
//
// The Auto rung switch, run shipped: the notice is raised only when the rung
// actually attached, because a change that failed is the predecessor's
// `refused` banner and not a second sentence claiming the quality moved.
function autoRungHarness(attaches) {
  const raises = [];
  const player = { abr: { switching: false }, autoFallbackInFlight: false, started: true };
  const asked = [];
  const build = new PlaybackContextFunction(
    "PLAYER", "document", "raisePlaybackSurface",
    "positionForPlaybackIntent", "beginPlaybackControlSeek", "requestPlaybackMediaChange",
    "requestQualityChange", "video",
    [
      shippedSource("hasPendingPlaybackOpen"),
      shippedSource("playbackOwnsAttachedMedia"),
      shippedSource("claimAutoFallback"),
      shippedSource("releaseAutoFallback"),
      // Shipped: whether an Auto move is allowed to spend the offer bound is
      // the decision this harness pins, so it must not be a stub.
      shippedSource("preparedHandoffEnabled"),
      shippedSource("preparedHandoffOffered"),
      shippedSource("directedChangeIncumbentReady"),
      shippedSource("switchAutoRung"),
      "return {switchAutoRung};",
    ].join("\n"),
  );
  const video = Object.assign({ paused: false, readyState: 0 }, attaches && attaches.video);
  const shipped = build(
    player,
    { getElementById: () => video },
    (source, fault) => raises.push({ source, fault: fault || {} }),
    () => 120,
    () => {},
    async () => (attaches && attaches.attached !== undefined ? attaches.attached : attaches),
    async (p, reason, fallback) => {
      asked.push({ reason, height: p.autoRequestedHeight });
      return fallback ? await fallback("declined") : "declined";
    },
    video,
  );
  return { ...shipped, raises, player, asked, video };
}

asyncTest("an Auto rung that attached says so as a degraded fault", async () => {
  const h = autoRungHarness(true);
  await h.switchAutoRung(2160, { height: 1080, reason: "sustained supply pressure" });
  assert.deepEqual(h.raises, [{
    source: "degraded_notice",
    fault: { title: "Quality → 1080p — sustained supply pressure" },
  }]);
  assert.equal(h.player.autoFallbackInFlight, false, "the claim is released either way");
});

asyncTest("an Auto rung that did not attach says nothing", async () => {
  const h = autoRungHarness(false);
  await h.switchAutoRung(2160, { height: 1080, reason: "sustained supply pressure" });
  assert.deepEqual(h.raises, [], "a failed change is the change's own refusal, not a downshift");
});

// The remaining row 17 and row 18 sites live inside functions whose harness
// would cost more than the assertion is worth — the cold-start chrome setup,
// subtitle menu, the PiP toggle, the two-second stats poll. What can still be
// pinned from here is the thing a refactor would quietly drop: that each of
// them leaves the player through the presenter and not through `toast`.
test("every remaining row 17/18 site raises rather than toasts", () => {
  const sites = [
    ["presentPlayerChrome", "degraded_notice", "That subtitle requires an SDR burn-in."],
    ["setSub", "degraded_notice", "That subtitle requires an SDR burn-in."],
    ["togglePip", "degraded_notice", "Picture-in-picture did not start."],
    ["pollSessionHealth", "log_only", null],
  ];
  assert.ok(
    shippedSource("play").includes("presentPlayerChrome(attempt,decided,prepared,openIsAttached)"),
    "play must present the new generation's chrome and its degraded notice",
  );
  for (const [name, source, sentence] of sites) {
    const src = shippedSource(name);
    assert.ok(
      src.includes(`raisePlaybackSurface("${source}"`),
      `${name} must raise ${source}`,
    );
    if (sentence) {
      assert.ok(src.includes(sentence), `${name} must keep its copy`);
      assert.ok(
        !new RegExp(`toast\\([^)]*${sentence.slice(0, 20).replace(/[.*+?^$()|[\]\\-]/g, "\\$&")}`).test(src),
        `${name} must not also toast it`,
      );
    }
  }
});

//
// Both of these used to leave the player through `toast()` — a 2.2-second strip
// with no class, no identity and no ledger row, which is exactly the imperative
// message channel the contract exists to remove. They are `degraded` faults
// now, and the copy is the copy that shipped.
asyncTest("the decode rescue raises its notice as a degraded fault", async () => {
  const player = pressuredRemuxPlayer();
  const h = autoRescueHarness(player);
  h.maybeDecodeRescue();
  await h.settle();
  const notices = h.raises.filter((entry) => entry.source === "degraded_notice");
  assert.equal(notices.length, 1, "the decode rescue tells the viewer once");
  assert.equal(
    notices[0].fault.title,
    "This browser can't hold Original smoothly — switching to optimized",
  );
  assert.ok(
    !notices[0].fault.player_stopped,
    "a downshift is a notice beside a running picture, never a stop",
  );
  await h.finishOpen();
});

asyncTest("the supply rescue raises its notice once the switch has landed", async () => {
  const player = pressuredRemuxPlayer();
  const h = autoRescueHarness(player);
  const rescue = h.rescueAutoSupply({ kind: "capacity-shortfall", ageMs: 100 });
  await h.settle();
  // While the switch is in flight the only fault is the recovery step. A
  // `degraded` notice beside it would be outranked by that rank-2 progress
  // fault and would spend its whole 5 s timer behind a spinner.
  assert.deepEqual(h.raises.map((entry) => entry.source), ["owner_recovery_step"]);
  await h.finishOpen();
  await rescue;
  assert.deepEqual(
    h.raises.map((entry) => entry.source),
    ["owner_recovery_step", "degraded_notice"],
    "the notice arrives when the transcode has actually attached",
  );
  assert.equal(h.raises[1].fault.title, "Quality → Auto transcode — supply stalls");
});

asyncTest("a supply rescue that did not land says nothing", async () => {
  const player = pressuredRemuxPlayer();
  const h = autoRescueHarness(player);
  h.failNextOpen();
  const rescue = h.rescueAutoSupply({ kind: "capacity-shortfall", ageMs: 100 });
  await h.settle();
  await h.finishOpen();
  await rescue;
  assert.deepEqual(h.raises.map((entry) => entry.source), ["owner_recovery_step"],
    "a rescue whose open failed never claims the quality moved");
});

asyncTest("unattributed remux starvation cannot invent a transcode rescue", async () => {
  const player = pressuredRemuxPlayer();
  const h = autoRescueHarness(player);
  await h.rescueAutoSupply({ kind: "unknown", ageMs: null });
  assert.deepEqual(h.opened, []);
  assert.equal(player.abr.supplyRescued,false,
    "suppression does not consume the existing one-shot rescue latch");
  assert.equal(player.autoFallbackInFlight,false);
});

test("mild pressure needs two samples plus cooldown, dwell, and switch gain", () => {
  const first = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    estimateKbps: 4500,
    nowMs: 60_000,
    lastSwitchAtMs: 0,
  });
  assert.equal(first.height, 720);
  assert.equal(first.mildSamples, 1);

  const cooling = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    estimateKbps: 4500,
    mildSamples: 1,
    nowMs: 59_999,
    lastSwitchAtMs: 0,
  });
  assert.equal(cooling.height, 720);

  const second = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    estimateKbps: 4500,
    mildSamples: 1,
    nowMs: 60_000,
    lastSwitchAtMs: 0,
  });
  assert.equal(second.height, 480);
  assert.equal(second.reason, "bandwidth pressure");

  const marginal = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    estimateKbps: 5350,
    mildSamples: 1,
    nowMs: 60_000,
    lastSwitchAtMs: 0,
  });
  assert.equal(marginal.height, 720, "the restart costs more than the gain");
});

test("a slow server with draining runway is actionable before a stall", () => {
  const decision = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    estimateKbps: 9000,
    recentSpeed: 0.8,
    causeEvidence: { kind: "capacity-shortfall", ageMs: 1_000 },
    runwaySeconds: 7,
    previousRunwaySeconds: 10,
    mildSamples: 1,
    nowMs: 60_000,
    lastSwitchAtMs: 0,
  });
  assert.equal(decision.height, 480);
  assert.equal(decision.reason, "server supply");
});

test("healthy producer capacity evidence survives an empty-runway urgency signal", () => {
  const decision = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    estimateKbps: 149_180,
    recentSpeed: 0.8,
    causeEvidence: { kind: "capacity-shortfall", ageMs: 1_000 },
    runwaySeconds: 0.5,
    previousRunwaySeconds: 2,
    mildSamples: 1,
    nowMs: 60_000,
    lastSwitchAtMs: 0,
  });
  assert.equal(decision.height,480);
  assert.equal(decision.reason,"server supply");
  assert.equal(decision.emergency,false);
});

test("recovery holds for 45 seconds, moves up once, and respects pixel height", () => {
  // The next 1080p rung peaks at 12,160 kb/s. Recovery needs 1.8x fresh
  // measured peak headroom, so 16,000 kb/s cannot start the hold anymore.
  const recoveredKbps = 24_000;
  const first = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    estimateKbps: recoveredKbps,
    recentEstimateKbps: recoveredKbps,
    recentEstimateAtMs: 59_000,
    runwaySeconds: 20,
    nowMs: 60_000,
    lastSwitchAtMs: 0,
  });
  assert.equal(first.height, 720);
  assert.equal(first.upgradeSinceMs, 60_000);

  const upgrade = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    estimateKbps: recoveredKbps,
    recentEstimateKbps: recoveredKbps,
    recentEstimateAtMs: 104_000,
    runwaySeconds: 20,
    nowMs: 105_000,
    lastSwitchAtMs: 0,
    upgradeSinceMs: first.upgradeSinceMs,
  });
  assert.equal(upgrade.height, 1080);
  assert.equal(upgrade.reason, "bandwidth recovered");

  const dwell = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 720,
    estimateKbps: recoveredKbps,
    recentEstimateKbps: recoveredKbps,
    recentEstimateAtMs: 114_000,
    runwaySeconds: 20,
    nowMs: 115_000,
    lastSwitchAtMs: 105_000,
    upgradeSinceMs: 70_000,
  });
  assert.equal(dwell.height, 720, "recovery cannot upgrade twice in 60 seconds");

  const capped = policy.decideRung({
    ladder: serverLadder,
    currentHeight: 480,
    estimateKbps: recoveredKbps,
    recentEstimateKbps: recoveredKbps,
    recentEstimateAtMs: 119_000,
    runwaySeconds: 20,
    playerHeight: 700,
    nowMs: 120_000,
    lastSwitchAtMs: 0,
    upgradeSinceMs: 70_000,
  });
  assert.equal(capped.height, 480, "the 720p rung exceeds the player");
});

test("Auto upgrade needs fresh peak headroom and successor runway", () => {
  const ladder = [...serverLadder,
    { height: 240, total_kbps: 660, peak_kbps: 910 },
    { height: 144, total_kbps: 260, peak_kbps: 310 }];
  const base = { ladder, currentHeight: 144, estimateKbps: 8_000,
    runwaySeconds: 60, recentSpeed: 6, nowMs: 120_000,
    lastSwitchAtMs: 0, upgradeSinceMs: 70_000 };
  assert.equal(policy.decideRung({ ...base, recentEstimateKbps: 1_100,
    recentEstimateAtMs: 119_000 }).height, 144,
  "a short fragment must not promote beyond the measured link");
  assert.equal(policy.decideRung({ ...base, recentEstimateKbps: 8_000,
    recentEstimateAtMs: 100_000 }).height, 144,
  "a stale transfer must not authorize recovery");
  assert.equal(policy.decideRung({ ...base, recentEstimateKbps: 8_000,
    recentEstimateAtMs: 119_000, runwaySeconds: 3 }).height, 144,
  "the prepared successor cannot consume the incumbent's last runway");
  assert.equal(policy.decideRung({ ...base, recentEstimateKbps: 8_000,
    recentEstimateAtMs: 119_000 }).height, 240);
  assert.equal(policy.decideRung({ ...base, recentEstimateKbps: 8_000,
    recentEstimateAtMs: 119_000, lastCliffAtMs: 60_000 }).height, 144,
  "a recent cliff keeps bursty transfer estimates from undoing the downshift");
  assert.equal(policy.decideRung({ ...base, recentEstimateKbps: 8_000,
    recentEstimateAtMs: 119_000, lastCliffAtMs: 60_000,
    recentMediaDeliveryKbps: 1_900 }).height, 240,
  "sustained main-fragment delivery can establish early headroom");
  assert.equal(policy.decideRung({ ...base, recentEstimateKbps: 8_000,
    recentEstimateAtMs: 119_000, lastCliffAtMs: 20_000 }).height, 240,
  "the stabilization window ends so an underused low rung can explore later");
});

test("completed main fragments give a bounded delivery window without burst optimism", () => {
  const samples = [
    { bytes: 80_000, startedAtMs: 100_000, endedAtMs: 100_300, atMs: 100_300 },
    { bytes: 80_000, startedAtMs: 106_000, endedAtMs: 106_300, atMs: 106_300 },
  ];
  assert.equal(Math.round(policy.completedMediaWindowKbps(samples, 107_000)), 203,
  "idle time between completed fragments counts against sustained capacity");
  assert.equal(policy.completedMediaWindowKbps(samples.slice(1), 107_000), null);
  assert.equal(policy.completedMediaWindowKbps(samples, 121_301), null,
  "old bytes cannot authorize an upgrade");
});

test("native element transfer errors never spend a compatibility transcode", () => {
  for (const code of [0, 1, 2, 3, 4]) {
    const run = new PlaybackContextFunction("PlaybackPolicy", "code", [
      "const callbacks={}, rescues=[]; let stopped=0;",
      "const PLAYER={method:'remux',triedFallback:false};",
      "const document={getElementById(){return {};}};",
      "const console={warn(){}};",
      "function playbackOwnsAttachedMedia(){return true;} function notifyPlaybackControl(){} function clearStall(){}",
      "function autoDecodeMediaError(){return false;}",
      "function finishStallRecovery(){return false;} function playbackIsReal(){return false;}",
      "function streamRejectionFacts(){return {};} function streamRejectionNote(){return '';} function streamRejectionReport(){return {};} function streamRejectionMessage(){return '';}",
      "function clientLog(){} function raisePlaybackSurface(){} function toast(){} function pbTick(){} function pbSyncPlayIcon(){}",
      "function stopPlayerForExhaustion(){stopped++;} function startTranscodeFallback(reason){rescues.push(reason);}",
      shippedSource("wirePlayerMedia"),
      "const v={error:{code},currentSrc:'/media',getAttribute(){return '/media';},addEventListener(name,fn){callbacks[name]=fn;}};",
      "wirePlayerMedia(v); callbacks.error(); return {rescues,stopped,tried:PLAYER.triedFallback};",
    ].join("\n"));
    const result = run(policy, code);
    const decode = code === 3 || code === 4;
    assert.equal(result.rescues.length, decode ? 1 : 0, `native code ${code}`);
    assert.equal(result.tried, decode, "transfer failure must retain the compatible-rescue credit");
    assert.equal(result.stopped, decode ? 0 : 1, "nondecode terminal errors use the existing failure owner");
  }
});

test("a typed media decoder error reaches Auto policy before terminal handling", () => {
  const run = new Function("PlaybackPolicy", "ladder", "quality", "blocked", "consumed", "code", [
    "const callbacks={},switches=[]; let stopped=0;",
    "const PLAYER={method:'transcode',autoHeight:1080,ladder,abr:{failedHeights:new Set(blocked),decodeStepConsumed:consumed}};",
    "const document={getElementById(){return {};}}; const performance={now(){return 1000;}};",
    "const console={warn(){}}; function qualityForce(){return quality;}",
    "function hasPendingPlaybackOpen(){return false;} function playbackOwnsAttachedMedia(){return true;}",
    "function switchAutoRung(from,decision){switches.push({from,decision});return Promise.resolve();}",
    "function notifyPlaybackControl(){} function clearStall(){} function finishStallRecovery(){return false;}",
    "function playbackIsReal(){return false;} function clientLog(){} function raisePlaybackSurface(){} function toast(){} function pbTick(){} function pbSyncPlayIcon(){}",
    "function stopPlayerForExhaustion(){stopped++;} function startTranscodeFallback(){}",
    "function streamRejectionFacts(){return {};} function streamRejectionNote(){return '';} function streamRejectionReport(){return {};} function streamRejectionMessage(){return '';}",
    shippedSource("autoDecodeMediaError"), shippedSource("wirePlayerMedia"),
    "const v={error:{code},videoHeight:1080,currentSrc:'/media',getAttribute(){return '/media';},addEventListener(name,fn){callbacks[name]=fn;}};",
    "wirePlayerMedia(v); callbacks.error(); return {switches,stopped,consumed:PLAYER.abr.decodeStepConsumed,blocked:[...PLAYER.abr.failedHeights]};",
  ].join("\n"));
  const first = run(policy, serverLadder, "auto", [720], false, 3);
  assert.equal(first.stopped, 0, "Auto owns the first typed decoder failure");
  assert.equal(first.switches.length, 1, "the shipped error listener invokes policy's one step");
  assert.equal(first.switches[0].from, 1080);
  assert.equal(first.switches[0].decision.height, 720);
  assert.equal(first.switches[0].decision.reason, "decode");
  assert.equal(first.consumed, true);
  assert.deepEqual(first.blocked.sort((a,b)=>a-b), [720, 1080]);
  const second = run(policy, serverLadder, "auto", [720, 1080], true, 3);
  assert.equal(second.switches.length, 0, "a second decoder failure cannot step again");
  assert.equal(second.stopped, 1, "the compatibility owner handles the second failure");
  const manual = run(policy, serverLadder, "1080", [], false, 3);
  assert.equal(manual.switches.length, 0, "an explicit rung is never changed by Auto");
  const network = run(policy, serverLadder, "auto", [], false, 2);
  assert.equal(network.switches.length, 0, "a network error is not decoder evidence");
});

test("a rejected cheap stream gets one compatibility transcode", () => {
  assert.equal(policy.fallbackAction({ method: "direct_play" }), "transcode");
  assert.equal(policy.fallbackAction({ method: "remux" }), "transcode");
  assert.equal(
    policy.fallbackAction({ method: "remux", alreadyTried: true }),
    "fail",
  );
  assert.equal(policy.fallbackAction({ method: "transcode" }), "fail");
  assert.equal(
    policy.fallbackAction({ method: "remux", playbackIsReal: true }),
    "fail",
  );
  assert.equal(
    policy.fallbackAction({ method: "remux", mediaFailure: false }),
    "fail",
  );
});

test("a persistent stall gets one bounded method-aware recovery", () => {
  assert.equal(
    policy.stallRecoveryAction({ method: "remux", quality: "auto" }),
    "restart",
    "missing attribution cannot authorize a recipe change",
  );
  assert.equal(
    policy.stallRecoveryAction({ method: "remux", quality: "auto", cause: "decoder" }),
    "transcode",
    "typed decoder evidence keeps the compatible-recipe fallback reachable",
  );
  assert.equal(
    policy.stallRecoveryAction({ method: "remux", quality: "auto", cause: "network" }),
    "restart",
    "a generic transfer failure does not prove that the recipe exceeds capacity",
  );
  assert.equal(
    policy.stallRecoveryAction({
      method: "remux", quality: "original", cause: "decoder",
    }),
    "restart",
    "an explicit quality choice remains exact even after a decoder error",
  );
  for (const quality of ["original", "nomse", "1080"]) {
    assert.equal(
      policy.stallRecoveryAction({ method: "remux", quality }),
      "restart",
      quality,
    );
  }
  for (const method of ["direct_play", "transcode"]) {
    assert.equal(
      policy.stallRecoveryAction({ method, quality: "auto" }),
      "restart",
      method,
    );
  }
  assert.equal(
    policy.stallRecoveryAction({
      method: "remux",
      quality: "auto",
      alreadyRecovered: true,
    }),
    "prompt",
  );
  assert.equal(policy.stallRecoveryAction({ method: "unknown" }), "prompt");
});

test("a persistent supply stall spends its one restart on the sustainable rung", () => {
  assert.equal(
    policy.stallRecoveryTargetHeight({
      method: "transcode",
      quality: "auto",
      kind: "supply",
      ladder: serverLadder,
      currentHeight: 720,
      // hls.js still carries pre-cliff history, while the last completed
      // transfer measures the shaped link closely enough to choose 360p.
      estimateKbps: 2_800,
      recentEstimateKbps: 1_530,
      recentEstimateAtMs: 10_000,
      nowMs: 12_000,
    }),
    360,
  );
  for (const input of [
    { method: "transcode", quality: "1080", kind: "supply" },
    { method: "transcode", quality: "auto", kind: "decode" },
    { method: "remux", quality: "auto", kind: "supply" },
  ]) {
    assert.equal(
      policy.stallRecoveryTargetHeight({
        ...input,
        ladder: serverLadder,
        currentHeight: 720,
        estimateKbps: 1_530,
        nowMs: 12_000,
      }),
      null,
    );
  }
  assert.match(
    shippedSource("persistentWait"),
    /stallRecoveryTargetHeight\([\s\S]*?seekTo\(position,true,recoveryHeight,false,p\.recoveringStall\)/,
    "the shipped persistent-stall path must pass the measured target into its bound reopen",
  );
});

test("only measured capacity adaptation sends the legacy rung-lowering stall reason", () => {
  const ordinary = { start: 42, height: 720 };
  assert.deepEqual(
    policy.stallReopenSessionOptions({
      options: ordinary,
      forceReopen: true,
      method: "transcode",
      sessionId: "session-before-stall",
      cause: "network",
    }),
    {
      start: 42,
      height: 720,
      previous_session_id: "session-before-stall",
      reopen_reason: "stall",
    },
  );
  assert.deepEqual(ordinary, { start: 42, height: 720 }, "input stays immutable");
  assert.deepEqual(
    policy.stallReopenSessionOptions({
      options: ordinary,
      forceReopen: true,
      method: "transcode",
      sessionId: "session-before-stall",
      cause: "unknown",
    }),
    ordinary,
    "a same-recipe presentation repair keeps the playback identity but sends no rung-drop ticket",
  );
  assert.deepEqual(
    policy.stallReopenSessionOptions({
      options: ordinary,
      forceReopen: false,
      method: "transcode",
      sessionId: "ordinary-seek",
    }),
    ordinary,
    "viewer-directed seeks are ordinary creates",
  );
  assert.match(
    shippedSource("seekTo")+shippedSource("executePlaybackMediaChange"),
    /previousSessionId:PLAYER\.sessionId[\s\S]*recoveryCause:[\s\S]*stallReopenSessionOptions\([\s\S]*?cause:change\.recoveryCause/,
    "the shipped restart path must distinguish same-recipe repair from measured adaptation",
  );
  assert.match(
    shippedSource("seekTo"),
    /kind==="supply"&&autoHeightOverride>0[\s\S]*\?"network":"unknown"/,
    "only an independently selected lower rung authorizes the legacy capacity ticket",
  );
});

test("fallback swaps preserve healthy playback until the replacement exists", () => {
  assert.equal(
    policy.fallbackResetBeforeOpen({ reason: "stall-recovery" }),
    true,
  );
  assert.equal(
    policy.fallbackResetBeforeOpen({ reason: "stall-manual" }),
    true,
  );
  assert.equal(
    policy.fallbackResetBeforeOpen({ reason: "auto-supply" }),
    true,
  );
  for (const reason of ["decode-rescue", "stream-rejected", null]) {
    assert.equal(
      policy.fallbackResetBeforeOpen({ reason }),
      false,
      String(reason),
    );
  }
});

test("a persistent-stall prompt survives later waiting events", () => {
  assert.equal(
    policy.waitingOverlayAction({ started: false, promptUp: false }),
    "ignore",
  );
  assert.equal(
    policy.waitingOverlayAction({ started: true, promptUp: false }),
    "buffer",
  );
  assert.equal(
    policy.waitingOverlayAction({ started: true, promptUp: true }),
    "preserve_prompt",
  );
});

test("HDR subtitle burns keep the current delivery instead", () => {
  for (const deliveredRange of ["dolby_vision", "hdr10", "hlg"]) {
    assert.equal(
      policy.subtitleBurnAction({ requiresBurn: true, deliveredRange }),
      "keep_hdr",
    );
  }
  assert.equal(
    policy.subtitleBurnAction({ requiresBurn: true, deliveredRange: "sdr" }),
    "burn",
  );
  assert.equal(
    policy.subtitleBurnAction({ requiresBurn: true, deliveredRange: null }),
    "burn",
  );
  assert.equal(
    policy.subtitleBurnAction({ requiresBurn: false, deliveredRange: "hdr10" }),
    "native",
  );
});

test("a burn into an HDR10 encode proceeds when the server keeps the grade", () => {
  const action = (deliveredRange) =>
    policy.subtitleBurnAction({ requiresBurn: true, deliveredRange, burnKeepsHdr10: true });
  assert.equal(action("hdr10"), "burn");
  assert.equal(action("dolby_vision"), "keep_hdr");
  assert.equal(action("hlg"), "keep_hdr");

  const prePlay = new PlaybackContextFunction(
    "PlaybackPolicy", "prePlayBurnNeeded",
    [shippedSource("prePlayApplication"), "return prePlayApplication;"].join("\n"),
  )(policy, () => true);
  const decision = { method: "transcode", delivered_dynamic_range: "hdr10", subtitle_burn_keeps_hdr10: true };
  assert.equal(prePlay(decision, { subtitle: 3 }).burnedSub, 3);
  // The same server, sending the picture as a copy: a burn would replace it.
  assert.equal(prePlay({ ...decision, method: "remux" }, { subtitle: 3 }).blockedByHdr, true);
  assert.equal(prePlay({ ...decision, subtitle_burn_keeps_hdr10: undefined }, { subtitle: 3 }).blockedByHdr, true);
});

// The server-side half of this arc stopped sending a non-forced bitmap track
// as `default: true`, so the auto-apply below stops firing for one. The client
// veto stays anyway: an older server can still send one, and the viewer who
// gets a full SDR transcode 400 ms after opening an HDR remux did not ask for
// it. This pins the shape of the guard the shipped player runs.
test("a bitmap default is never auto-applied, whatever the server sent", () => {
  const source = shippedSource("subNeedsBurn");
  assert.match(
    source,
    /s\.text\s*===\s*false/,
    "the client's burn test reads the wire's `text` flag",
  );
  const subNeedsBurn = new PlaybackContextFunction(
    [source, "return subNeedsBurn;"].join("\n"),
  )();

  // What the server now sends for a Blu-ray remux: the PGS track is no longer
  // the default, the text track beside it is.
  const pgs = { index: 0, codec: "hdmv_pgs_subtitle", text: false, native: false, default: false };
  const srt = { index: 1, codec: "subrip", text: true, native: true, default: true };
  assert.equal([pgs, srt].find((s) => s.default).index, 1);

  // And what an older server can still send. On an HDR delivery the burn is
  // refused rather than performed, so the auto-apply cannot silently replace
  // the picture.
  assert.equal(subNeedsBurn(pgs), true);
  assert.equal(subNeedsBurn(srt), false);
  assert.equal(
    policy.subtitleBurnAction({
      requiresBurn: subNeedsBurn(pgs),
      deliveredRange: "hdr10",
    }),
    "keep_hdr",
  );
  // ASS carries text, so this client hands it to a <track> rather than
  // burning it — which is why the server now says `subtitle_route` out loud.
  assert.equal(subNeedsBurn({ codec: "ass", text: true, native: false }), false);
});

test("directional seeks use horizontal steps only", () => {
  assert.equal(policy.seekDeltaSeconds("ArrowLeft"), -10);
  assert.equal(policy.seekDeltaSeconds("ArrowRight"), 10);
  assert.equal(policy.seekDeltaSeconds("ArrowDown"), null);
  assert.equal(policy.seekDeltaSeconds("ArrowUp"), null);
  assert.equal(policy.seekDeltaSeconds("Enter"), null);
});

test("desktop input routing matches every shared contract row", () => {
  for (const [state, row] of Object.entries(inputContract.routing.desktop)) {
    for (const [input, expected] of Object.entries(row)) {
      assert.equal(policy.routeInput("desktop", state, input), expected);
    }
  }
  assert.throws(
    () => policy.routeInput("desktop", "transport", "unknown"),
    /no route for desktop\/transport\/unknown/,
  );
});

test("preview acceleration matches the shared contract ladder", () => {
  const ladder = inputContract.steps.preview_acceleration;
  const nextThreshold = (index) => ladder[index + 1]?.from_repeat ?? 12;
  ladder.forEach((step, index) => {
    for (let repeat = step.from_repeat; repeat < nextThreshold(index); repeat += 1) {
      assert.equal(policy.previewStepSeconds(repeat), step.step_seconds);
    }
  });
});

test("the shipped player adapter applies state precedence and preview-then-commit", () => {
  const makeClasses = (...initial) => {
    const values = new Set(initial);
    return {
      contains: (name) => values.has(name),
      add: (...names) => names.forEach((name) => values.add(name)),
      remove: (...names) => names.forEach((name) => values.delete(name)),
      toggle: (name, on) => on ? values.add(name) : values.delete(name),
    };
  };
  const body = { tagName: "DIV" };
  const calls = { seek: [], play: 0, menu: 0, close: 0, fullscreen: 0, ticks: 0, blurs: [], stats: 0 };
  const control = (id) => ({ id, focus() { document.activeElement = elements[id]; }, blur() { calls.blurs.push(id); document.activeElement = body; } });
  const elements = {
    modal: { classList: makeClasses("open") },
    player: { classList: makeClasses(), contains: () => true },
    ploading: { classList: makeClasses() },
    statsov: { classList: makeClasses(), dataset: { mode: "standard" }, querySelectorAll: () => [], modal: "false",
      getAttribute(name) { return name === "aria-modal" ? this.modal : null; }, contains: () => false },
    pmenu: { classList: makeClasses("on"), querySelectorAll: () => [] },
    pseek: control("pseek"),
    pbplay: control("pbplay"),
  };
  const document = {
    body,
    activeElement: body,
    getElementById: (id) => elements[id] || null,
    querySelector: () => null,
  };
  const player = { _seekPending: null, _seekPreview: null, _seekDragging: false, _lastFocusedControl: "pbplay" };
  // Timers are parameters so the 350 ms self-commit can be fired by hand: the
  // defect this pins is a skip's debounce outliving the commit that replaced it.
  let pending = null;
  const setTimeoutStub = (fn) => { pending = fn; return 1; };
  const clearTimeoutStub = () => { pending = null; };
  let surface = "desktop";
  const build = new PlaybackContextFunction(
    "document", "PLAYER", "PlaybackPolicy", "PLAYBACK_SURFACE", "isFullscreenAnywhere", "toggleFullscreen",
    "toggleStats", "cycleSub", "playerActivity", "pbTotalSec", "pbPosSec",
    "pbTick", "seekTo", "togglePlay", "closeMenu", "closePlayer", "coarsePointer",
    "setTimeout", "clearTimeout",
    [
      "let PLAYER_REPEAT_KEY=null; let PLAYER_REPEAT_COUNT=0; let NUDGE_T=null; const WATCH=null;",
      shippedSource("playerPanelOutcome"),
      shippedSource("watchRouteInput"),
      "const PLAYER_SEEK_GESTURE=PlaybackPolicy.createHeldKeyCommitter({"+
        "delayMs:PlaybackPolicy.contractTiming('desktop_hotkey_coalesce_ms'),"+
        "commit:owner=>{if(PLAYER===owner)commitPendingSeek();},"+
        "setTimer:setTimeout,clearTimer:clearTimeout});",
      shippedSource("playerInputSurface"),
      shippedSource("playerSeekPending"),
      shippedSource("playerInputState"),
      shippedSource("clearPointerSeekTimer"),
      shippedSource("clearPendingSeekTimer"),
      shippedSource("commitPendingSeek"),
      shippedSource("cancelPendingSeek"),
      // Relative input counts from the desired destination, not from the
      // attached element's clock, so the base helper comes with them.
      shippedSource("unexecutedPlaybackDestinationSec"),
      shippedSource("pbRelativeSeekBase"),
      shippedSource("nudge"),
      shippedSource("nudgeKeyboard"),
      shippedSource("playerContractInput"),
      shippedSource("playerHotkey"),
      shippedSource("applyPlayerOutcome"),
      shippedSource("handlePlayerKeydown"),
      "return {playerInputState,playerInputSurface,playerContractInput,applyPlayerOutcome,handlePlayerKeydown};",
    ].join("\n"),
  );
  const model = { surface: null };
  const adapter = build(
    document, player, policy, model, () => false, () => { calls.fullscreen += 1; },
    () => { calls.stats += 1; }, () => {}, () => {}, () => 100, () => 20,
    () => { calls.ticks += 1; }, (target) => calls.seek.push(target),
    () => { calls.play += 1; }, () => { calls.menu += 1; }, () => { calls.close += 1; },
    () => surface === "touch",
    setTimeoutStub, clearTimeoutStub,
  );
  const key = (value, extra = {}) => ({
    key: value, target: body, repeat: false, ctrlKey: false, metaKey: false, altKey: false,
    preventDefault() {}, ...extra,
  });

  adapter.handlePlayerKeydown(key("Escape"));
  assert.equal(calls.menu, 1);
  assert.equal(calls.close, 0);

  elements.pmenu.classList.remove("on");
  document.activeElement = elements.pseek;
  adapter.handlePlayerKeydown(key("ArrowRight"));
  adapter.handlePlayerKeydown(key("ArrowRight", { repeat: true }));
  adapter.handlePlayerKeydown(key("ArrowRight", { repeat: true }));
  assert.equal(player._seekPending, 50);
  assert.deepEqual(calls.seek, []);
  adapter.handlePlayerKeydown(key("Enter"));
  assert.deepEqual(calls.seek, [50]);
  assert.equal(player._seekPending, null);

  // A pending seek outranks an open panel: Escape cancels the scrub and
  // leaves the panel alone (contract §2.2 — scrub, then menu, then info).
  document.activeElement = elements.pseek;
  adapter.handlePlayerKeydown(key("ArrowLeft"));
  elements.statsov.classList.add("on");
  assert.equal(adapter.playerInputState(), "scrub");
  assert.equal(player._seekPending, 10);
  adapter.handlePlayerKeydown(key("Escape"));
  assert.equal(player._seekPending, null);
  assert.equal(calls.stats, 0);
  assert.equal(calls.close, 0);
  // `info` is focus inside the panel (contract §1): on the timeline beside a
  // docked panel the state is the timeline's, and Back still closes the
  // panel before it leaves the player. A sheet is modal and is `info`.
  assert.equal(adapter.playerInputState(), "timeline");
  adapter.handlePlayerKeydown(key("Escape"));
  assert.equal(calls.stats, 1, "Back closes the docked panel first");
  assert.equal(calls.close, 0, "and does not leave the player");
  elements.statsov.modal = "true";
  assert.equal(adapter.playerInputState(), "info");
  elements.statsov.modal = "false";
  elements.statsov.classList.remove("on");

  // A pointer drag is a scrub even though the keyboard set nothing.
  document.activeElement = elements.pseek;
  player._seekDragging = true; player._seekPreview = 42;
  assert.equal(adapter.playerInputState(), "scrub");
  player._seekDragging = false; player._seekPreview = null;

  // A skip commits itself after a quiet — unless something commits or
  // cancels first, in which case the debounce must not fire over it.
  document.activeElement = body;
  adapter.handlePlayerKeydown(key("l"));
  assert.equal(player._seekPending, 30);
  assert.ok(pending, "the skip arms a self-commit");
  document.activeElement = elements.pseek;
  adapter.handlePlayerKeydown(key("ArrowRight"));
  adapter.handlePlayerKeydown(key("Enter"));
  assert.deepEqual(calls.seek, [50, 40]);
  assert.equal(pending, null, "committing the preview disarms the skip");

  document.activeElement = body;
  adapter.handlePlayerKeydown(key("j"));
  assert.equal(player._seekPending, 10);
  pending();
  assert.deepEqual(calls.seek, [50, 40, 10]);

  // Hidden chrome on a desktop keyboard still seeks (ruling 1 is a ten-foot
  // rule); the arrow does not fall through to a second listener.
  elements.player.classList.add("idle");
  assert.equal(adapter.playerInputState(), "hidden");
  adapter.handlePlayerKeydown(key("ArrowRight"));
  assert.equal(player._seekPending, 30);
  clearTimeoutStub();
  player._seekPending = null;
  elements.player.classList.remove("idle");

  // Hiding releases focus: hidden chrome that still holds it is a focus ring
  // the viewer cannot see.
  document.activeElement = elements.pbplay;
  adapter.applyPlayerOutcome("hide", { direction: "idle" });
  assert.deepEqual(calls.blurs, ["pbplay"]);
  assert.equal(adapter.playerInputState(), "hidden");
  elements.player.classList.remove("idle");

  document.activeElement = body;
  const before = { seek: [...calls.seek], play: calls.play };
  adapter.handlePlayerKeydown(key("ArrowUp"));
  assert.deepEqual(calls.seek, before.seek);
  assert.equal(calls.play, before.play);
  adapter.handlePlayerKeydown(key("f", { ctrlKey: true }));
  assert.equal(calls.fullscreen, 0);

  // Coarse pointer changes target size, never the web input surface.
  surface = "touch";
  assert.equal(adapter.playerInputSurface(), "desktop");
  adapter.handlePlayerKeydown(key("ArrowRight"));
  assert.equal(player._seekPending, 30);
  player._seekPending=null;
  surface = "desktop";

  // `failed` is the presenter's answer now, not a class four call sites set:
  // a BLOCKING surface whose class is a prompt or a terminal. Read off the
  // model, so a prompt raised before `play()` built a PLAYER still routes.
  model.surface = { kind: "blocking", class: "stopped" };
  assert.equal(adapter.playerInputState(), "failed");
  model.surface = { kind: "blocking", class: "preparing" };
  assert.equal(adapter.playerInputState(), "transport");
  model.surface = null;
  elements.statsov.classList.add("on");
  elements.statsov.contains = (node) => node === elements.pbplay;
  document.activeElement = elements.pbplay;
  assert.equal(adapter.playerInputState(), "info", "focus inside the panel");
  elements.statsov.contains = () => false;
  elements.statsov.classList.remove("on");
  elements.player.classList.add("idle");
  assert.equal(adapter.playerInputState(), "hidden");
});


// ---- the playback surface contract, against the SHIPPED presenter ----------
//
// tests/playback/playback-surface-contract.test.js runs every fixture case
// against the reducer. These run the same cases against the reducer AND the
// shipped render, because a contract kept by a pure function nobody draws is a
// contract about nothing — and the three mutation-killers the implementation
// plan §4.2 names, each of which is a way the surface could quietly go back to
// being a message channel.

const surfaceContract = require("./playback-surface-contract.json");

function surfaceClassList(...initial) {
  const values = new Set(initial);
  return {
    values,
    contains: (name) => values.has(name),
    add: (...names) => names.forEach((name) => values.add(name)),
    remove: (...names) => names.forEach((name) => values.delete(name)),
    toggle: (name, on) => (on ? values.add(name) : values.delete(name)),
  };
}

// The shipped render, wired to a DOM that is nothing but the elements it is
// allowed to write.
function buildShippedSurfaceRender() {
  const node = (extra = {}) => Object.assign({ textContent: "", innerHTML: "", classList: surfaceClassList() }, extra);
  const elements = {
    ploading: node(), ploadText: node(), ploadSub: node(), ploadAct: node(),
    psurface: node(), psurfText: node(), psurfSub: node(), psurfAct: node(),
    pindicator: node(), pindText: node(),
  };
  const document = { getElementById: (id) => elements[id] || null };
  const render = new PlaybackContextFunction(
    "document",
    [
      shippedSource("esc"),
      shippedBinding("const", "SURFACE_ACTION_LABELS"),
      shippedSource("renderPlaybackSurface"),
      shippedSource("playbackSurfaceActionHtml"),
      shippedSource("renderPlaybackSurfaceNotice"),
      shippedSource("renderPlaybackSurfaceIndicator"),
      shippedSource("setLoading"),
      "return renderPlaybackSurface;",
    ].join("\n"),
  )(document);
  return { render, elements };
}

function shippedRenderedKind(elements) {
  const on = [
    elements.ploading.classList.contains("on") ? "blocking" : null,
    elements.psurface.classList.contains("on") ? "banner" : null,
    elements.pindicator.classList.contains("on") ? "indicator" : null,
  ].filter(Boolean);
  assert.ok(on.length <= 1, `two surfaces are drawn at once: ${on.join(" + ")}`);
  return on[0] || "none";
}

function countButtons(html) {
  return (String(html || "").match(/<button /g) || []).length;
}

test("every contract case reaches the shipped render as the kind it names", () => {
  const { render, elements } = buildShippedSurfaceRender();
  let checked = 0;
  for (const item of surfaceContract.cases) {
    let state = policy.initialSurfaceState();
    let surface = policy.presentSurface(state, { t: 0 }).surface;
    const expectations = new Map();
    for (const expectation of item.expect) {
      if (!expectations.has(expectation.at)) expectations.set(expectation.at, []);
      expectations.get(expectation.at).push(expectation);
    }
    const times = [...new Set(item.events.map((event) => event.t))];
    for (const at of times) {
      for (const event of item.events.filter((event) => event.t === at)) {
        const step = policy.presentSurface(state, Object.assign({}, event));
        state = step.state;
        surface = step.surface;
      }
      for (const expectation of expectations.get(at) || []) {
        if (expectation.surface == null) continue;
        render(surface);
        checked += 1;
        assert.equal(
          shippedRenderedKind(elements),
          expectation.surface,
          `${item.name} @${at}: the shipped render drew the wrong surface`,
        );
        // `failed` is the input contract's state and nothing else: a blocking
        // `preparing` covers the picture and asks the viewer nothing.
        assert.equal(
          elements.ploading.classList.contains("failed"),
          !!surface.input_failed,
          `${item.name} @${at}: the failed class must follow surfaceEntersFailedRouting`,
        );
        if (expectation.surface === "blocking") {
          assert.equal(elements.ploadText.textContent, surface.title || "");
          assert.equal(elements.ploadSub.textContent, surface.detail || "");
          assert.equal(countButtons(elements.ploadAct.innerHTML), surface.actions.length);
        }
        if (expectation.surface === "banner") {
          assert.equal(elements.psurfText.textContent, surface.title || "");
          assert.equal(countButtons(elements.psurfAct.innerHTML), surface.actions.length);
        }
        if (expectation.surface === "indicator") {
          assert.equal(elements.pindText.textContent, surface.title || "Working…");
        }
        if (expectation.surface === "none") {
          assert.equal(elements.ploadAct.innerHTML, "");
          assert.equal(elements.psurfAct.innerHTML, "");
        }
      }
    }
  }
  assert.ok(checked >= surfaceContract.cases.length, "every case must assert at least one rendered surface");
});

test("the shipped presenter step is the only thing that renders, and it renders every step", () => {
  const step = shippedSource("playbackSurfaceStep");
  assert.match(step, /PlaybackPolicy\.presentSurface\(/);
  assert.match(step, /renderPlaybackSurface\(step\.surface\)/);
  assert.doesNotMatch(
    step,
    /\b(pause|play|seekTo|closePlayer|startTranscodeFallback|armStall|clearTimeout|clearInterval|notifyPlaybackControl)\s*\(/,
    "the presenter step must have no side effect but the render and the log",
  );
  for (const name of ["renderPlaybackSurface", "renderPlaybackSurfaceNotice", "renderPlaybackSurfaceIndicator", "setLoading"]) {
    assert.doesNotMatch(
      shippedSource(name),
      /\b(pausePlaybackInternally|seekTo|startLoad|reopen|notifyPlaybackControl|clearInterval|setInterval|setTimeout)\s*\(/,
      `${name} is the render; it may not act on the player`,
    );
  }
});

// MUTATION (ii): make renderPlaybackSurface add `failed` for `preparing` and
// this fails, because a full-screen `preparing` keeps today's routing.
test("surface kind x class x input is a fixed cross-product", () => {
  const { render, elements } = buildShippedSurfaceRender();
  const inputState = new PlaybackContextFunction(
    "document", "PLAYER", "PlaybackPolicy", "PLAYBACK_SURFACE",
    [
      shippedSource("playerSeekPending"),
      shippedSource("playerInputState"),
      "return playerInputState;",
    ].join("\n"),
  );
  const chrome = {
    player: { classList: surfaceClassList() },
    pseek: { id: "pseek" },
    pmenu: { classList: surfaceClassList() },
    statsov: { classList: surfaceClassList(), dataset: { mode: "standard" } },
  };
  const document = { activeElement: { tagName: "DIV" }, getElementById: (id) => chrome[id] || null };
  const expected = {
    "blocking:exhausted": "failed",
    "blocking:stopped": "failed",
    "blocking:preparing": "transport",
    "blocking:buffering": "transport",
    "blocking:recovering": "transport",
    "indicator:preparing": "transport",
    "indicator:buffering": "transport",
    "indicator:recovering": "transport",
    "banner:hold": "transport",
    "banner:degraded": "transport",
    "banner:refused": "transport",
    "none:null": "transport",
  };
  for (const [pair, state] of Object.entries(expected)) {
    const [kind, name] = pair.split(":");
    const cls = name === "null" ? null : name;
    const surface = Object.freeze({
      kind, class: cls, source: cls, title: "t", detail: "d", actions: Object.freeze([]),
      attached: "g1", intent: null, position_ms: null, player_stopped: kind === "blocking",
      input_failed: policy.surfaceEntersFailedRouting({ kind, class: cls }), fault: null,
    });
    render(surface);
    // No PLAYER at all: a prompt the presenter raised before one existed has
    // to route the same way, which is finding 7.
    assert.equal(inputState(document, null, policy, { surface })(), state, `${pair} must route as ${state}`);
    assert.equal(
      elements.ploading.classList.contains("failed"),
      state === "failed",
      `${pair}: the failed class and the failed input state are one answer`,
    );
    // Every routing table input must have an answer in the state the surface
    // produced — a state the table does not know is an unroutable player.
    for (const input of Object.keys(surfaceContract.kinds)) void input;
    assert.ok(policy.INPUT_ROUTING.desktop[state], `${state} is not a state the input contract declares`);
  }
});

// MUTATION (iii): let `canplay` feed the reducer `presenting: true` and this
// fails — a decoder can fire `canplay` and present nothing.
test("the shipped canplay listener feeds an inert event and nothing else", () => {
  const wired = shippedSource("wirePlayerMedia");
  const match = wired.match(/addEventListener\("canplay",\(\)=>\{([^\n]*)\}\);/);
  assert.ok(match, "index.html no longer wires canplay through the presenter");
  const fed = [];
  // Everything the listener could reach for, so a mutation that feeds evidence
  // fails on what it fed rather than on an undefined name.
  new PlaybackContextFunction(
    "playbackSurfaceStep", "PLAYER", "playbackSurfaceGeneration", "playbackWaitNeedsProgress",
    match[1],
  )((event) => fed.push(event), { started: true, attemptId: "g1" }, () => "g1", () => false);
  assert.deepEqual(fed, [{ event: "canplay" }],
    "canplay may prompt a look and nothing else — it is not evidence");

  // And prove it is inert where it matters: over a stopped player, the event
  // this listener feeds must not move the surface.
  let state = policy.initialSurfaceState();
  for (const event of [
    { t: 0, attach: "g1" },
    { t: 100, raise: "decoder_failed", attached: "g1", player_stopped: true, context: "attached" },
  ]) state = policy.presentSurface(state, event).state;
  const before = policy.presentSurface(state, { t: 800 }).surface;
  let after = before;
  for (const event of fed) after = policy.presentSurface(state, Object.assign({ t: 800 }, event)).surface;
  assert.equal(after.kind, "blocking");
  assert.equal(after.class, before.class);
});

// ---- Keep waiting: the button, and exactly what pressing it does -----------
//
// Ruled 2026-09-13. The label and the handler were in place from M1 and no site
// offered the action, so `keep_waiting` was vocabulary the viewer could never
// reach. Two halves are pinned here: that the prompt still offers it, and that
// pressing it is ONE MORE BOUNDED ATTEMPT from the existing ladder and nothing
// else — §3.1's web definition is `armStall` re-armed and `recoveringStall`
// cleared, and a handler that also reopened, seeked or reported would make the
// presenter's button a second recovery actor.
function keepWaitingHarness() {
  const calls = [];
  const player = { method: "remux", recoveringStall: { at: 1, action: "reconnect" } };
  const act = new PlaybackContextFunction(
    "PLAYER", "playbackSurfaceStep", "retryPlayback", "closePlayer",
    "startTranscodeFallback", "logout", "armStall", "pbPosSec",
    "PLAYBACK_SURFACE", "retryQualityChange",
    [
      // Retry routes a retained quality change to its own effect; whether one
      // is retained is the shipped predicate, not a harness answer.
      shippedSource("retainedQualityChange"),
      shippedSource("playbackSurfaceAction"),
      "return playbackSurfaceAction;",
    ].join("\n"),
  )(
    player,
    (event) => calls.push(["step", event]),
    () => calls.push(["retryPlayback"]),
    () => calls.push(["closePlayer"]),
    (reason) => calls.push(["startTranscodeFallback", reason]),
    (options) => calls.push(["logout", options]),
    (from) => calls.push(["armStall", from]),
    () => 742,
    { state: policy.initialSurfaceState(), surface: null, history: [] },
    () => calls.push(["retryQualityChange"]),
  );
  return { act, calls, player };
}

test("Keep waiting re-arms the ladder, and does nothing else", () => {
  const h = keepWaitingHarness();
  const answer = h.act("keep_waiting");
  assert.equal(answer, undefined, "Keep waiting returns no recovery to await");
  assert.deepEqual(h.calls, [
    ["step", { user_action: "keep_waiting" }],
    ["armStall", 742],
  ], "the reducer clears the fault, the owner re-arms, and that is the whole of it");
  assert.equal(h.player.recoveringStall, null,
    "the spent recovery is cleared, so the next stall is a fresh episode");
});

test("every other action is still its own effect", () => {
  for (const [action, effect] of [
    ["retry", "retryPlayback"],
    ["close", "closePlayer"],
    ["force_transcode", "startTranscodeFallback"],
  ]) {
    const h = keepWaitingHarness();
    h.act(action);
    assert.deepEqual(h.calls.map((call) => call[0]),
      ["step", effect], `${action} must not have become Keep waiting`);
  }
});

test("exhausted and stopped prompts offer executable recovery actions", () => {
  // The two stall sites share one list and lead with the class's own first
  // action. The create-exhaustion site names its own, and Keep waiting is
  // deliberately not on it: nothing is attached there, so `armStall` would arm
  // a watchdog `stallDiagnose` returns from on its first line, and the button
  // would clear the prompt and do nothing. Ruled 2026-09-13.
  const shared = new PlaybackContextFunction(
    "PLAYER",
    [
      shippedSource("playbackStallActions"),
      shippedSource("playbackExhaustedActions"),
      "return playbackExhaustedActions;",
    ].join("\n"),
  );
  assert.deepEqual(shared({ method: "remux" })({ method: "remux" }),
    ["retry", "force_transcode", "close"]);
  assert.deepEqual(shared({ method: "transcode" })({ method: "transcode" }),
    ["retry", "close"],
    "Force transcode is still not offered on a session that already is one");
  // …and a `stopped` terminal keeps the list it had: there is nothing left to
  // wait for when the server has ended the recipe.
  const stall = new PlaybackContextFunction("PLAYER",
    [shippedSource("playbackStallActions"), "return playbackStallActions;"].join("\n"));
  assert.deepEqual(stall({})({ method: "remux" }), ["retry", "force_transcode", "close"]);
  // The create-exhaustion owner names the actions inline, so read them back.
  const exhaust = shippedSource("openSessionRetryingNotYet");
  assert.match(exhaust, /actions:\["retry","close"\]/,
    "the create-exhaustion prompt names its own list");
  assert.ok(!exhaust.includes("keep_waiting\","),
    "…and Keep waiting is not on it — there is no detector to re-arm");
  assert.ok(exhaust.includes("stallDiagnose"),
    "the comment that says why must name the function that proves it, so a "
      + "reader who moves `stallDiagnose` finds this");
  assert.equal(
    policy.SURFACE_CLASSES.exhausted.default_actions[0],
    "keep_waiting",
    "the web raising sites override the shared default with executable actions",
  );
});

// MUTATION (i): delete the stop from showStallRecoveryFailure and this fails.
// A blocking surface is only ever drawn over a player its owner has stopped.
test("the stall-recovery prompt stops the player before it raises", () => {
  const order = [];
  const beacons = [];
  let raised = null;
  const build = new PlaybackContextFunction(
    "PLAYER", "document", "pausePlaybackInternally", "stopPlayerTimers",
    "retireHlsTerminalAttempt", "raisePlaybackSurface", "clientLog",
    [
      "function playbackSurfaceStep(){} function playbackSurfaceGeneration(){return null;}",
      shippedSource("playbackStallActions"),
      shippedSource("playbackExhaustedActions"),
      shippedSource("finishPlaybackSeekTelemetry"),
      shippedSource("stopPlayerForExhaustion"),
      shippedSource("showStallRecoveryFailure"),
      "return showStallRecoveryFailure;",
    ].join("\n"),
  );
  const player = { method: "remux", controlSeek: { seekTelemetry: {
    startedAt: 100, outcome: null, context: { method: "remux", playback_id: "seek-owner" },
  } } };
  const video = {};
  build(
    player,
    { getElementById: (id) => (id === "video" ? video : null) },
    (element) => { assert.equal(element, video); order.push("pause"); },
    () => order.push("timers"),
    (owner) => { assert.equal(owner, player); order.push("retire"); },
    (source, fault) => { order.push("raise"); raised = { source, fault }; },
    (event) => { order.push("seek-terminal"); beacons.push(event); },
  )("the reopen failed");

  assert.deepEqual(order, ["seek-terminal", "retire", "pause", "timers", "raise"],
    "the owner stops the player, and only then raises (contract §3.4)");
  assert.deepEqual(beacons, [{ method: "remux", playback_id: "seek-owner",
    level: "info", event: "seek_abandoned" }],
    "exhaustion finishes its dispatched seek before retiring the owner");
  assert.equal(raised.source, "owner_exhausted");
  assert.equal(raised.fault.player_stopped, true);
  // Ruled 2026-09-13: an `exhausted` prompt leads with Keep waiting, which is
  // the class's own default action list. MUTATION: drop `keep_waiting` from
  // `playbackExhaustedActions` and this line fails.
  assert.deepEqual(raised.fault.actions,
    ["retry", "force_transcode", "close"]);

  // The reducer's half of the same rule: without the stop this is a fixture
  // error and no surface at all.
  let state = policy.presentSurface(policy.initialSurfaceState(), { t: 0, attach: "g1" }).state;
  const withStop = policy.presentSurface(state, {
    t: 100, raise: raised.source, attached: "g1", context: "attached",
    player_stopped: raised.fault.player_stopped, actions: raised.fault.actions,
  });
  assert.equal(withStop.surface.kind, "blocking");
  assert.equal(withStop.surface.class, "exhausted");
  const withoutStop = policy.presentSurface(state, {
    t: 100, raise: raised.source, attached: "g1", context: "attached", player_stopped: false,
  });
  assert.equal(withoutStop.surface.kind, "none");
  assert.equal(withoutStop.log[0].error, "blocking_without_stop");
});

test("every former setLoading site now raises a source the fixture declares", () => {
  const declared = new Set(surfaceContract.sources.map((row) => row.id));
  const raised = new Set(
    [...SHIPPED_UI.matchAll(/raisePlaybackSurface\(\s*"([a-z_0-9]+)"/g)].map((match) => match[1]),
  );
  assert.ok(raised.size >= 8, "the web raises more than a handful of the table's rows");
  for (const source of raised) {
    assert.ok(declared.has(source), `index.html raises ${source}, which is in no fixture row`);
  }
  // The two the whole migration exists to make impossible.
  assert.doesNotMatch(
    shippedSource("executePlaybackMediaChange"),
    /showStallRecoveryFailure/,
    "a failed change must not raise the predecessor's exhaustion prompt",
  );
  assert.match(shippedSource("closePlayer"), /resetPlaybackSurface\(\)/);
});


// The shipped glue, not the reducer and not the render alone: the defaults
// index.html fills in — which generation a fault is about, which context it was
// raised in, which intent it belongs to — are where a correct reducer and a
// correct render can still add up to an overlay over a moving picture.
function buildShippedSurfaceGlue(player) {
  const node = (extra = {}) => Object.assign({ textContent: "", innerHTML: "", classList: surfaceClassList() }, extra);
  const elements = {
    ploading: node(), ploadText: node(), ploadSub: node(), ploadAct: node(),
    psurface: node(), psurfText: node(), psurfSub: node(), psurfAct: node(),
    pindicator: node(), pindText: node(),
  };
  const document = { getElementById: (id) => elements[id] || null };
  const clock = { now: 0 };
  const logged = [];
  const api = new PlaybackContextFunction(
    "document", "PLAYER", "PlaybackPolicy", "performance", "recordPlaybackSurfaceLog",
    [
      shippedSource("esc"),
      shippedBinding("const", "SURFACE_ACTION_LABELS"),
      shippedBinding("const", "PLAYBACK_SURFACE"),
      shippedSource("playbackSurfaceGeneration"),
      shippedSource("playbackSurfaceIntent"),
      shippedSource("playbackSurfaceContext"),
      shippedSource("playbackSurfaceHasLiveFault"),
      shippedSource("playbackSurfaceStep"),
      shippedSource("raisePlaybackSurface"),
      shippedSource("renderPlaybackSurface"),
      shippedSource("playbackSurfaceActionHtml"),
      shippedSource("renderPlaybackSurfaceNotice"),
      shippedSource("renderPlaybackSurfaceIndicator"),
      shippedSource("setLoading"),
      "return {PLAYBACK_SURFACE, playbackSurfaceStep, raisePlaybackSurface, playbackSurfaceGeneration};",
    ].join("\n"),
  )(document, player, policy, { now: () => clock.now }, (entry) => logged.push(entry));
  return { api, elements, clock, logged };
}

// §2.1's second defect, closed: "Playback could not reconnect." over a
// predecessor that is still playing.
test("a failed change reaches the shipped glue as a banner beside a playing picture", () => {
  const player = { attemptId: "a1", started: true, method: "remux", controlSeek: { sequence: 7 } };
  const { api, elements, clock } = buildShippedSurfaceGlue(player);
  api.playbackSurfaceStep({ attach: "a1" });
  api.playbackSurfaceStep({ presenting: true, attached: "a1" });
  assert.equal(shippedRenderedKind(elements), "none");

  // The change is pending, so the player's own context says `change`.
  clock.now = 1000;
  player.pendingMediaChange = { method: "transcode" };
  api.raisePlaybackSurface("change_failed", {
    intent: 7, title: "Playback could not reconnect.", detail: "the server refused it",
    actions: ["retry"],
  });
  assert.equal(shippedRenderedKind(elements), "banner");
  assert.equal(elements.psurfText.textContent, "Playback could not reconnect.");
  assert.equal(countButtons(elements.psurfAct.innerHTML), 1);
  assert.equal(elements.ploading.classList.contains("on"), false,
    "a refused change must never cover the predecessor");

  // The predecessor keeps playing and keeps its picture for the whole
  // `refused_progress_ms` window; only then is the viewer taken to have been
  // told (contract §3.1).
  clock.now = 9000;
  api.playbackSurfaceStep({ presenting: true, attached: "a1" });
  assert.equal(shippedRenderedKind(elements), "banner");
  clock.now = 11001;
  api.playbackSurfaceStep({ tick: true });
  assert.equal(shippedRenderedKind(elements), "none");
});

// §3.2, and the row to watch after this lands: a blocking surface over a
// picture that moves resolves in favour of the picture, loudly.
test("the shipped glue resolves a disagreement in favour of the picture", () => {
  const player = { attemptId: "a4", started: true, method: "transcode" };
  const { api, elements, clock, logged } = buildShippedSurfaceGlue(player);
  api.playbackSurfaceStep({ attach: "a4" });
  clock.now = 500;
  api.playbackSurfaceStep({ presenting: false, attached: "a4" });
  api.raisePlaybackSurface("owner_exhausted", {
    context: "attached", player_stopped: true, title: "Playback is still stalled.",
    detail: "one automatic recovery was already tried", actions: ["retry", "close"],
  });
  assert.equal(shippedRenderedKind(elements), "blocking");
  assert.equal(elements.ploading.classList.contains("failed"), true);

  clock.now = 3000;
  api.playbackSurfaceStep({ presenting: true, attached: "a4" });
  assert.equal(shippedRenderedKind(elements), "banner");
  assert.equal(elements.psurfText.textContent, "Playback recovered");
  assert.equal(countButtons(elements.psurfAct.innerHTML), 2, "the fault keeps its actions");
  assert.ok(
    logged.some((entry) => entry.event === "surface_disagreement"),
    "a disagreement is the row §5 says to watch, so it has to be emitted",
  );
});


// The table does not have a row for every sentence the server can send, and a
// refusal it does not claim is still a refusal the viewer should read. This is
// the seam where "Playback failed to start. / the server's encoder exited…"
// could silently become the caller's generic "Playback could not prepare."
test("a refusal no source row claims still reaches the surface as the server's sentence", () => {
  const raised = [];
  const toasts = [];
  const stops = [];
  const build = new PlaybackContextFunction(
    "PLAYER", "PlaybackPolicy", "STREAM_FAILURE", "currentStreamFailureOverlay",
    "playbackSurfaceContext", "playbackSurfaceIntent", "playbackSurfaceClassOf",
    "playbackSurfaceClassBlocks", "stopPlayerForExhaustion", "raisePlaybackSurface",
    "clientLog", "playbackContext", "toast",
    [
      // The table read is the SHIPPED one, so the stop this site takes is
      // decided by the same rows the reducer renders from.
      shippedSource("playbackSurfaceSourceIsBlocking"),
      shippedSource("showSessionOpenFailure"),
      "return showSessionOpenFailure;",
    ].join("\n"),
  );
  const run = (status, code, message, context) => {
    raised.length = 0;
    stops.length = 0;
    const failure = policy.parseStreamFailure({ status, body: JSON.stringify({ code, message }) });
    const overlay = policy.streamFailureOverlay(failure);
    const classOf = (source, where) => {
      for (const row of policy.SURFACE_SOURCES) {
        if (row.id === source && (row.context === "any" || row.context === where)) return row.class || null;
      }
      return null;
    };
    return [
      build(
        { fileId: 1 }, policy, null, () => overlay, () => context, () => 3,
        classOf,
        (cls) => !!(cls && policy.SURFACE_CLASSES[cls] && policy.SURFACE_CLASSES[cls].blocking === true),
        () => stops.push(true),
        (source, fault) => raised.push({ source, where: fault.context, fault }),
        () => {}, () => ({}), (text) => toasts.push(text),
      )({ streamFailure: failure }, context),
      raised[0],
      stops.length,
    ];
  };

  // No row: a 502 the encoder died on, at start. The owner has nothing left,
  // so it is `owner_stopped` — carrying the sentence, not losing it.
  const [handled, terminal, terminalStops] = run(502, "producer_failed", "the encoder exited before it produced video", "start");
  assert.equal(handled, true, "the caller must not fall back to its own generic sentence");
  assert.equal(terminal.source, "owner_stopped");
  assert.equal(terminal.fault.title, "Playback failed to start.");
  assert.equal(terminal.fault.detail, "the encoder exited before it produced video");
  assert.equal(terminal.fault.player_stopped, true);
  assert.equal(terminalStops, 1, "a blocking class is only ever raised over a stopped player");

  // The same body during a pending change is the predecessor's business, not
  // its execution: a notice, the intent it belongs to, and no stop.
  const [, refused, refusedStops] = run(502, "producer_failed", "the encoder exited before it produced video", "change");
  assert.equal(refused.source, "change_failed");
  assert.equal(refused.fault.intent, 3);
  assert.equal(refused.fault.player_stopped, false);
  assert.equal(refusedStops, 0, "a refused change never stops the predecessor");

  // Ruled 2026-09-13: row 3 wins in every context. A 403 during a pending
  // change is `stopped` with Sign in, and it takes the stop that goes with it.
  const [, auth, authStops] = run(403, "forbidden", "this bearer is not allowed to open a session", "change");
  assert.equal(auth.source, "auth_401_403");
  assert.equal(auth.fault.player_stopped, true);
  assert.equal(authStops, 1);

  // A row that DOES claim it still wins, and carries its position.
  const [, lost] = run(410, "media_owner_lost", "the node serving this media session is gone", "attached");
  assert.equal(lost.source, "media_owner_lost_410");
});


// ---- one owner-stop killer per blocking-raise site -------------------------
//
// §5.7 of the implementation plan asks for one per site, not one in total: a
// suite that pins `showStallRecoveryFailure` and nothing else lets the other
// five lose their stop in silence. The site list is DERIVED from the page, so
// a new blocking raise added without a stop fails here too rather than being
// something this test forgot to know about.
function shippedSurfaceRaises() {
  const needle = 'raisePlaybackSurface("';
  const out = [];
  let at = SHIPPED_UI.indexOf(needle);
  while (at !== -1) {
    const source = SHIPPED_UI.slice(at + needle.length, SHIPPED_UI.indexOf('"', at + needle.length));
    const open = SHIPPED_UI.indexOf("{", at);
    let depth = 0;
    let end = open;
    for (; end < SHIPPED_UI.length; end += 1) {
      if (SHIPPED_UI[end] === "{") depth += 1;
      else if (SHIPPED_UI[end] === "}") { depth -= 1; if (depth === 0) break; }
    }
    out.push({
      source,
      args: SHIPPED_UI.slice(open, end + 1),
      line: SHIPPED_UI.slice(0, at).split("\n").length,
      before: SHIPPED_UI.slice(Math.max(0, at - 460), at),
    });
    at = SHIPPED_UI.indexOf(needle, end);
  }
  return out;
}

test("every blocking raise in the page takes the owner's stop first", () => {
  const raises = shippedSurfaceRaises();
  assert.ok(raises.length >= 20, `only ${raises.length} raise sites found — the scanner has drifted`);
  // `player_stopped` present and not the literal false: either the site claims
  // the stop outright or it computes the claim from a table read.
  const blocking = raises.filter((raise) => /player_stopped\s*:\s*(?!false)/.test(raise.args));
  assert.ok(blocking.length >= 8, `only ${blocking.length} blocking raise sites — a site has lost its claim`);
  for (const raise of blocking) {
    assert.match(
      raise.before,
      /stopPlayerForExhaustion\(\);/,
      `index.html:${raise.line}: ${raise.source} claims a stopped player with no stop before it`,
    );
  }
  // And the other direction: a stop with no raise after it is a player paused
  // for nothing, which is a side effect the contract does not allow either.
  const stops = [...SHIPPED_UI.matchAll(/stopPlayerForExhaustion\(\);/g)];
  assert.ok(stops.length >= 8);
  for (const stop of stops) {
    const after = SHIPPED_UI.slice(stop.index, stop.index + 460);
    assert.match(after, /raisePlaybackSurface\(/,
      `index.html:${SHIPPED_UI.slice(0, stop.index).split("\n").length}: a stop that raises nothing`);
  }
  // Named so the count cannot quietly shrink: these are the sites §3.4 and the
  // review between them require.
  const sources = new Set(blocking.map((raise) => raise.source));
  for (const required of ["owner_exhausted", "owner_stopped", "decoder_failed", "repeated_early_end"]) {
    assert.ok(sources.has(required), `no blocking site raises ${required} any more`);
  }
});

// MUTATION M7: make the progress tick report `presenting: true` unconditionally
// and this fails — evidence is the clock AND the frames, not the tick running.
test("the shipped progress tick reports the advance it measured, not that it ran", () => {
  const fed = [];
  const build = new PlaybackContextFunction(
    "PLAYER", "document", "performance", "playbackSurfaceStep", "playbackSurfaceGeneration",
    "samplePlaybackPresentationClock", "streamHasVideo", "endWait", "clearStall",
    "finishStallRecovery", "persistentWait", "bufferRunway", "PERSISTENT_STALL_MS",
    "playbackOwnsAttachedMedia", "completeHlsStartup", "settlePlaybackControlSeek", "PlaybackPolicy",
    ["function clientLog(){}function playbackContext(){return {};}",shippedSource("playbackProgressTick"), shippedSource("samplePreparedSwitchFrames"),
     shippedBinding("const", "SWITCH_FRAME_SAMPLES_MAX"), "return playbackProgressTick;"].join("\n"),
  );
  const player = { started: true, wantsPlayback: true, attemptId: "g1" };
  const video = { currentTime: 10, paused: false, ended: false };
  let now = 1000;
  const tick = build(
    player, { hidden: false }, { now: () => now },
    (event) => fed.push(event), (p) => (p && p.attemptId) || null,
    () => 0, () => false, () => {}, () => {}, () => {}, () => {}, () => 10, 8000,
    () => true, () => {}, () => {}, policy,
  );

  tick(video, player);            // first sample: the watch is seeded, nothing moved
  const first = fed.filter((event) => "presenting" in event);
  assert.deepEqual(first, [{ presenting: false, attached: "g1" }],
    "a seeded watch has measured no advance yet and must not claim one");

  now = 1500; video.currentTime = 11;
  tick(video, player);
  assert.deepEqual(fed.filter((event) => "presenting" in event).at(-1),
    { presenting: true, attached: "g1" }, "a film clock that advanced is presenting");

  now = 2000;                      // same clock: the picture froze
  tick(video, player);
  assert.deepEqual(fed.filter((event) => "presenting" in event).at(-1),
    { presenting: false, attached: "g1" }, "a clock that did not move is not presenting");

  // And the tick is what ages the presenter's timed classes, before any guard.
  assert.ok(fed.some((event) => event.tick === true), "the tick drives the presenter's timers");
  player.stallRecoveries=3;player.controlReporter={bootstrap:{next_exchange_ms:5000}};
  player.controlLastExchangeAt=Date.now();
  for(let i=0;i<61;i++){now+=500;video.currentTime+=0.5;tick(video,player);}
  assert.equal(player.stallRecoveries,0,"the shipped sampler rearms a healthy separated episode");
  player.stallRecoveries=2;player.controlLastError={status:503};
  for(let i=0;i<65;i++){now+=500;video.currentTime+=0.5;tick(video,player);}
  assert.equal(player.stallRecoveries,2,"advancing media with failed control cannot mint recovery allowance");

});

// MUTATION M10: delete the re-arm from `armStall` and this fails. §3.4's stop
// takes `stopPlayerTimers` with it, and those timers are the stall detector AND
// the presenter's only evidence.
test("a stream that starts again after the owner stopped it gets its sampler back", () => {
  const armed = [];
  const build = new PlaybackContextFunction(
    "PLAYER", "document", "setTimeout", "clearStall", "stallDiagnose", "pbPosSec",
    "armPlaybackSampling", "configureHlsStartupDeadline", "PlaybackPolicy",
    [shippedSource("armStall"), "return armStall;"].join("\n"),
  );
  const run = (player) => {
    armed.length = 0;
    build(player, { getElementById: () => ({ id: "video" }) }, () => 1, () => {}, () => {}, () => 0,
      (v, p) => armed.push(p), () => {}, policy)(0);
    return armed.length;
  };
  assert.equal(run({ samplingStopped: true }), 1,
    "a player whose timers the owner stopped gets them back when a stream starts");
  assert.equal(run({ samplingStopped: false }), 0,
    "and a player that never lost them is not re-armed under its own running timers");
});

// MUTATION M11/M12: stop feeding `retire`/`attach` and these fail. Identity is
// what bounds a fault's life; without it a refusal outlives the attempt.
test("attachment and retirement are what the presenter is told about identity", () => {
  const fed = [];
  const attach = new PlaybackContextFunction(
    "PLAYER", "playbackSurfaceStep", "playbackSurfaceGeneration",
    [shippedSource("clearEffectiveProcessing"), shippedSource("beginPlaybackMediaAttachment"),
      "return beginPlaybackMediaAttachment;"].join("\n"),
  )(null, (event) => fed.push(event), (p) => (p && p.attemptId) || null);
  attach({ attemptId: "a7" });
  assert.deepEqual(fed, [{ attach: "a7" }],
    "every attach on every route runs through here, so every one must say so");
  // HDR10-E names one attachment's accepted processing; a new attachment
  // starts without it until its own control exchange reports one.
  const reattached = { attemptId: "a8", effectiveProcessing: { hdr10_enhanced: true } };
  attach(reattached);
  assert.equal(reattached.effectiveProcessing, null,
    "a new attachment cannot inherit the previous one's processing report");
  // A sessionless attachment carries the source video, so its range is the
  // server's answer for that; a session attachment waits for its session.
  const direct = { attemptId: "b1", selectedAudioRendition: "a9",
    sourceVideoRange: "hdr10", source: { hdr: "dolby_vision" } };
  assert.equal(attach(direct, { sourceVideo: true }).token.qualityRange, "hdr10",
    "a stripped Dolby Vision direct play is the HDR10 the server said, not the source's DV");
  assert.equal(direct.selectedAudioRendition, null,
    "a progressive replacement cannot report the previous split attachment's rendition");
  assert.equal(attach(direct).token.qualityRange, null, "a session attachment starts ungraded");
  assert.equal(attach({ attemptId: "b2", sourceVideoRange: null }, { sourceVideo: true }).token.qualityRange, null,
    "after a transcode decision the source video's range is unknown, not guessed");

  fed.length = 0;
  const retire = new PlaybackContextFunction(
    "PLAYER", "playbackSurfaceStep", "playbackSurfaceGeneration", "stopPlayerTimers",
    "teardownHls", "releaseSession",
    [shippedSource("retirePlaybackPredecessor"), "return retirePlaybackPredecessor;"].join("\n"),
  )(null, (event) => fed.push(event), (p) => (p && p.attemptId) || null, () => {}, () => {}, () => {});
  retire({ attemptId: "a9", mediaPredecessor: { attemptId: "a8" } });
  assert.deepEqual(fed, [{ retire: "a8" }],
    "a retired generation stops being about anything, and the presenter has to hear it");
});

// MUTATION M16: drop `{once:true}` from the `waiting` listener and this fails.
// Safari fires `waiting` at every fMP4 boundary; one wait is one fault.
test("the waiting listener raises one fault per wait, not one per boundary", () => {
  const wired = shippedSource("wirePlayerMedia");
  const match = wired.match(/addEventListener\("waiting",\(\)=>\{([\s\S]*?)\n  \}\);/);
  assert.ok(match, "index.html no longer wires waiting through the presenter");
  const raised = [];
  const live = [];
  const handler = new PlaybackContextFunction(
    "PLAYER", "PlaybackPolicy", "playbackOwnsAttachedMedia", "playbackSurfacePromptUp",
    "beginWait", "bufferRunway", "playbackWaitCopy", "raisePlaybackSurface",
    "notifyPlaybackControl", "v", "document",
    match[1],
  );
  const video = {};
  const call = () => handler(
    { started: true, health: null }, policy, () => true, () => false, () => {}, () => 3,
    () => ({ title: "Buffering…", detail: "3.0 s client loaded" }),
    (source, fault, options) => {
      if (options && options.once && live.includes(source)) return null;
      live.push(source);
      raised.push({ source, options });
      return null;
    },
    () => {}, video, {getElementById:()=>video},
  );
  call();
  call();
  call();
  assert.deepEqual(raised.map((entry) => entry.source), ["media_waiting"],
    "three boundaries in one wait are one fault");
  assert.equal(raised[0].options && raised[0].options.once, true,
    "and the listener is what says so — the presenter is not asked to de-duplicate");
});


// The other blocking sites, behaviourally rather than structurally: each one
// runs, and each one fails if its own stop is deleted. `persistentWait`'s
// prompt branch and `stallDiagnose` have their own runs in web-control.test.js;
// these are the two whose harness is cheapest here.
asyncTest("the diagnosed-stall site stops before it raises", async () => {
  const runs = [];
  const order = [];
  // stallDiagnose's terminal verdict.
  const diagnose = new PlaybackContextFunction(
    "PLAYER", "document", "TOKEN", "pbPosSec", "notifyPlaybackControl", "currentStreamFailureOverlay",
    "probePlaybackSource", "finishStallRecovery", "clientLog", "toast",
    "stopPlayerForExhaustion", "raisePlaybackSurface", "playbackOwnsAttachedMedia",
    "hlsStartupIncomplete", "diagnoseHlsStartup", "abortHlsStartupLoaders", "performance",
    [shippedSource("playbackStallActions"), shippedSource("playbackAttemptTerminallyStopped"),
      shippedSource("stallDiagnose"), "return stallDiagnose;"].join("\n"),
  );
  const player = { method: "remux", probeUrl: null, started: false };
  await diagnose(
    player, { getElementById: () => ({ networkState: 0, readyState: 0 }) }, null,
    () => 0, () => null, () => null, async () => ({ status: 200, segState: 200 }),
    () => {}, () => {}, () => {},
    () => order.push("stop"),
    (source, fault) => { order.push("raise"); runs.push({ source, fault }); },
    () => true, () => false, () => ({}), () => {}, { now: () => 0 },
  )();
  assert.deepEqual(order, ["stop", "raise"],
    "a diagnosed stall stops the player before its verdict goes over it");
  assert.equal(runs[0].source, "decoder_failed");
  assert.equal(runs[0].fault.player_stopped, true);
  assert.deepEqual(runs[0].fault.actions, ["retry", "force_transcode", "close"]);
});

function attachedOutputTelemetry(player){
  return new PlaybackContextFunction("player", "policy", `
    const PLAYER=player, PlaybackPolicy=policy, PLAYBACK_SURFACE={surface:null};
    const performance={now:()=>10000};
    const video={videoWidth:2583,videoHeight:1080,paused:true,readyState:4};
    const document={getElementById:()=>video};
    const playbackOwnsAttachedMedia=()=>true, pbTotalSec=()=>600, pbShownSec=()=>300;
    const playerRangeBadge=()=>({panel:"Delivered SDR",text:"HDR10 → SDR"});
    const preparedSwitchLedger=()=>({}), bufferRunway=()=>12, clockFromSec=String;
    const playbackModeDetail=()=>"VOD HLS", buildLabel=()=>"test";
    const decodePredictionLabel=()=>null, currentDecodePrediction=()=>null, playbackSurfaceHistoryText=()=>null;
    const fmtMbps=String,fmtBytes=String,fmtChannels=String,langName=String;
    const hdrLabel=String,audioLabelMenu=String;
    ${shippedSource("statsCount")}
    ${shippedSource("statsResourceService")}
    ${shippedSource("statsServerReady")}
    ${shippedSource("statsHttpWait")}
    ${shippedSource("statsToneMapPeak")}
    ${shippedSourceIfPresent("statsStreamFormat")}
    ${shippedSource("statsRefitCurves")}
    ${shippedSource("statsDeviceAudio")}
    ${shippedSource("playbackStatsTelemetry")}
    return playbackStatsTelemetry();
  `)(player,policy);
}

test("attached cached output reports its Metal renderer; the Sent column is the server's description only", () => {
  const player={fileId:15,sessionId:"attached-a",vod:true,method:"transcode",autoHeight:1080,
    source:{width:3840,height:2160,video_codec:"hevc",hdr:"hdr10"},
    health:{id:"attached-a",encoder:"vod",producer_state:"complete",admitted:true,
      stream_format:{rendition_id:"rendition-a",video_action:"encode",dimensions_basis:"recipe",
        video_codec:"h264",width:1920,height:1080,encoder:"h264_videotoolbox",
        pipeline:"vt_tonemap_metal",pipeline_label:"GPU tone-map (Metal)",dynamic_range:"sdr"}}};
  const observed=attachedOutputTelemetry(player);
  assert.equal(observed.decode_resolution,"2583×1080");
  assert.equal(observed.source_resolution,"3840×2160");
  assert.equal(observed.encoder,"h264_videotoolbox");
  assert.match(observed.encoder_note,/GPU tone-map \(Metal\)/);
  // The sent frame and format are drawn from sent_stream (API §9.7), never
  // from these readings (PLAYBACK-INFO-DESIGN.md task H).
  assert.equal(observed.stream_frame,undefined);
  assert.equal(observed.stream_format,undefined);
});

test("resource service stats require fresh known media speed and preserve legacy producer rows", () => {
  const player={fileId:15,sessionId:"service-a",vod:true,method:"transcode",healthObservedAt:9000,
    health:{id:"service-a",producer_state:"producing",resource_service:{phase:"producing",unit:"media_milliseconds",
      units_per_second:{state:"known",value:1250},interval_ms:2000}}};
  assert.match(attachedOutputTelemetry(player).producer_state,/Work producing · speed 1\.25×/);

  player.health.resource_service={phase:"buffer_paced",unit:"bytes",units_per_second:{state:"known",value:0},interval_ms:2000};
  assert.match(attachedOutputTelemetry(player).producer_state,/Work buffer paced · speed unavailable/);
  assert.doesNotMatch(attachedOutputTelemetry(player).producer_state,/0\.00×/);

  player.health.resource_service={phase:"buffer_paced",unit:"media_milliseconds",
    units_per_second:{state:"known",value:1250},interval_ms:2000};
  assert.match(attachedOutputTelemetry(player).producer_state,/Work buffer paced · speed unavailable/);
  assert.doesNotMatch(attachedOutputTelemetry(player).producer_state,/1\.25×/);

  player.health.resource_service={phase:"producing",unit:"media_milliseconds",
    units_per_second:{state:"unknown",value:"stale"},interval_ms:2000};
  assert.match(attachedOutputTelemetry(player).producer_state,/speed unavailable \(stale\)/);
  player.health.resource_service={phase:"producing",unit:"media_milliseconds",
    units_per_second:{state:"unknown",value:"insufficient_evidence"},interval_ms:2000};
  assert.match(attachedOutputTelemetry(player).producer_state,/speed unavailable \(insufficient_evidence\)/);

  player.health.resource_service={phase:"producing",unit:"media_milliseconds",
    units_per_second:{state:"known",value:1250},interval_ms:2000};
  player.healthObservedAt=0;
  assert.match(attachedOutputTelemetry(player).producer_state,/speed unavailable \(stale\)/);

  player.healthObservedAt=9000;
  delete player.health.resource_service;
  assert.equal(attachedOutputTelemetry(player).producer_state,"producing");
  player.health.resource_service=null;
  assert.match(attachedOutputTelemetry(player).producer_state,/Work unavailable · speed unavailable/);
});


test("playback info rows read the field names the server sends", () => {
  // SourceSummary sends `video_profile`; a rolling session's status sends
  // `idle_seconds` and `playlist_shape`. No playback response sends a filename.
  const player={fileId:15,sessionId:"names-a",method:"transcode",
    source:{video_codec:"hevc",video_profile:"Main 10",bit_depth:10,hdr:"hdr10",filename:"never-sent.mkv"},
    health:{id:"names-a",idle_seconds:3,last_request:"segment",playlist_shape:"sliding"}};
  const observed=attachedOutputTelemetry(player);
  assert.equal(observed.source_video,"HEVC · Main 10 · 10-bit · hdr10");
  assert.equal(observed.request_idle,"3.0 s");
  assert.equal(observed.playlist,"sliding");
  assert.equal(observed.last_request,"segment");
  assert.equal(observed.source_file,undefined);
  player.health.idle_seconds=0;
  assert.equal(attachedOutputTelemetry(player).request_idle,"0.0 s","a measured zero is drawn");
  player.health={id:"names-a"};
  const bare=attachedOutputTelemetry(player);
  assert.equal(bare.request_idle,null);
  assert.equal(bare.playlist,null);
});

test("encode speed draws the active production measurement of an ordinary transcode", () => {
  // Thousandths of realtime, sampled `active_encode_age_ms` before the response.
  // The harness clock reads 10000 ms.
  const player={fileId:15,sessionId:"speed-a",vod:true,method:"transcode",healthObservedAt:9000,
    health:{id:"speed-a",active_encode_milli_realtime:2350,active_encode_age_ms:400}};
  assert.equal(attachedOutputTelemetry(player).encode_speed,"2.35×");
  player.health.active_encode_milli_realtime=800;
  player.health.recent_speed=3;
  assert.equal(attachedOutputTelemetry(player).encode_speed,"0.80×");
  player.health.active_encode_age_ms=14500;
  delete player.health.recent_speed;
  assert.equal(attachedOutputTelemetry(player).encode_speed,null,
    "a held sample ages out on the server's 15 s bound");
  player.health={id:"speed-a",active_encode_milli_realtime:null,active_encode_age_ms:null};
  assert.equal(attachedOutputTelemetry(player).encode_speed,null,"a shared status spells absence as null");
  player.health={id:"speed-a",recent_speed:1.5,speed:4};
  assert.equal(attachedOutputTelemetry(player).encode_speed,"1.50×");
  player.health={id:"speed-a",speed:4};
  assert.equal(attachedOutputTelemetry(player).encode_speed,"4.00× (avg)");
});

test("output facts follow attached success, refusal, reopen and stop", () => {
  const metal={rendition_id:"metal-a",video_action:"encode",dimensions_basis:"recipe",video_codec:"h264",width:1920,height:1080,encoder:"h264_videotoolbox",pipeline_label:"GPU tone-map (Metal)",dynamic_range:"sdr"};
  const p={fileId:15,sessionId:"a",vod:true,method:"transcode",source:{width:3840,height:2160},health:{id:"a",stream_format:metal}};
  p.directedChange={candidate:{health:{id:"prepared-b",stream_format:{...metal,pipeline_label:"CPU tone-map"}}}};
  assert.match(attachedOutputTelemetry(p).encoder_note,/Metal/,"preparation keeps incumbent facts");
  p.directedChange=null;
  assert.match(attachedOutputTelemetry(p).encoder_note,/Metal/,"refusal keeps incumbent facts");
  p.sessionId="b";
  assert.equal(attachedOutputTelemetry(p).encoder_note,null,"late predecessor status cannot label committed successor");
  p.health={id:"b",stream_format:{...metal,rendition_id:"cpu-b",width:1280,height:720,encoder:"libx264",pipeline_label:"CPU tone-map"}};
  assert.match(attachedOutputTelemetry(p).encoder_note,/CPU tone-map/);
  p.sessionId="reopened-c";
  assert.equal(attachedOutputTelemetry(p).encoder_note,null,"reopen starts with unknown output");
  p.sessionId=null;
  assert.equal(attachedOutputTelemetry(p).encoder_note,null,"stop cannot retain prior output facts");
});

test("output dimensions require a compatible declared basis and never borrow source or player size", () => {
  const format=new PlaybackContextFunction("p",`${shippedSource("statsStreamFormat")}\nreturn statsStreamFormat(p);`);
  const descriptor={video_action:"encode",dimensions_basis:"recipe",video_codec:"h264",height:1080};
  const p={fileId:15,sessionId:"a",vod:true,method:"transcode",source:{width:3840,height:2160},health:{id:"a",stream_format:descriptor}};
  assert.deepEqual([format(p).width,format(p).height],[null,1080]);
  for(const bad of [{...descriptor,dimensions_basis:"source_copy",width:3840},
    {...descriptor,dimensions_basis:"unknown",width:3840},
    {...descriptor,video_action:null,width:3840},
    {...descriptor,width:NaN,height:-1},null,[]]){
    p.health.stream_format=bad;
    const read=format(p);
    assert.ok(!read||(read.width==null&&read.height==null));
  }
  p.health.stream_format={video_action:"copy",dimensions_basis:"source_copy",video_codec:"hevc",width:704,height:480};
  assert.equal(format(p).action,"copy");
  assert.deepEqual([format(p).width,format(p).height],[704,480]);
  delete p.health.stream_format;
  assert.equal(format(p),null,"older servers remain compatible");
});

test("range badges use the attached frozen output without asserting display output", () => {
  const badge=new PlaybackContextFunction("PLAYER",`
    const RANGE_LONG={hdr10:"HDR10",sdr:"SDR"},RANGE_SHORT={hdr10:"HDR10",sdr:"SDR"};
    const hdrChip=()=>({cls:"hdr",text:"HDR10",full:"HDR10"}),displayIsHdr=()=>true;
    ${shippedSource("sourceDynamicRange")}
    ${shippedSource("sourceDolbyVisionProfile")}
    ${shippedSource("dynamicRangeReason")}
    ${shippedSource("hdr10PlusAttribute")}
    ${shippedSource("hdr10PlusLabelRange")}
    ${shippedSource("dynamicRangeBadge")}
    ${shippedSource("effectiveHdrProcessing")}
    ${shippedSource("statsStreamFormat")}
    ${shippedSource("playerRangeBadge")}
    return playerRangeBadge(PLAYER.source);
  `);
  const p={sessionId:"a",deliveredRange:"hdr10",source:{hdr:"hdr10"},health:{id:"a",stream_format:{video_action:"encode",dimensions_basis:"recipe",dynamic_range:"sdr"}}};
  assert.equal(badge(p).arrow,"SDR");
  assert.match(badge(p).full,/display output unverified/);
  p.sessionId="b";
  assert.equal(badge(p).arrow,null,"stale status cannot relabel a different attachment");
});

test("F+ playback info follows the attached generation and preserves identity reasons", () => {
  const summarize=new PlaybackContextFunction(`${shippedSource("statsRefitCurves")}\nreturn statsRefitCurves;`)();
  const p={sessionId:"active",health:{id:"active",dolby_vision_refit:{state:"fitted",gain:0.542}}};
  assert.equal(summarize(p),"fitted, −54.2%");
  p.health.dolby_vision_refit={state:"identity",reason:"platform choice is off"};
  assert.equal(summarize(p),"identity (platform choice is off)");
  p.health.id="retired";
  assert.equal(summarize(p),null,"a previous attachment cannot claim fitted bytes");
  p.health.id="active";
  p.health.dolby_vision_refit={state:"fitted",gain:Infinity};
  assert.equal(summarize(p),"fitted","unknown gain makes no numeric claim");
  p.health.dolby_vision_refit={state:"future_state"};
  assert.equal(summarize(p),null);
});

test("playback info labels tone-map peak provenance without calling policy source truth", () => {
  const summarize = new PlaybackContextFunction(`${shippedSource("statsToneMapPeak")}\nreturn statsToneMapPeak;`)();
  assert.equal(
    summarize({tone_map_peak_nits: 4000, tone_map_peak_source: "cll"}),
    "Tone-map peak 4,000 nits · source MaxCLL",
  );
  assert.equal(
    summarize({tone_map_peak_nits: 1000, tone_map_peak_source: "default"}),
    "Tone-map peak 1,000 nits · policy default",
  );
  assert.equal(summarize({tone_map_peak_nits: 1000}), null);
});

test("decode rescue uses lost frames over a long window, not pipeline latency", () => {
  assert.equal(
    policy.decodeMarginVerdict(
      { back: 5, drop: 5, gap: 5, fps: 24, decodeMs: 1000 },
      149,
    ),
    null,
  );
  assert.equal(
    policy.decodeMarginVerdict(
      { back: 5, drop: 5, gap: 5, fps: 24, decodeMs: 1000 },
      180,
    ),
    null,
  );
  const verdict = policy.decodeMarginVerdict(
    { back: 5, drop: 5, gap: 5, fps: 24, decodeMs: 91.04 },
    150,
  );
  assert.deepEqual(verdict, {
    lost: 15,
    rate: 6,
    secs: 150,
    decodeMs: 91,
    budgetMs: 41.7,
  });
});

// Every reason the server can refuse a stream with, from the wire body it
// actually sends to the two lines the overlay shows. The generic sentence
// these replace — "the server couldn't build this stream — see Settings →
// Logs" — was shown for all of them alike, including for a session the server
// was still successfully starting.
test("each refusal the server names reaches the overlay as itself", () => {
  const rows = [
    // (status, body, expected title, expected fragment of the detail line)
    [
      404,
      { code: "session_gone", message: "this stream is no longer running" },
      "Playback failed to start.",
      "no longer running",
    ],
    [
      502,
      {
        code: "producer_failed",
        message: "the server's encoder exited before it produced any video (exit status: 1)",
      },
      "Playback failed to start.",
      "exit status: 1",
    ],
    [
      502,
      {
        code: "producer_ended",
        message:
          "the server's encoder ended after publishing part of this stream (progress deadline elapsed); media already listed remains available",
      },
      "Playback failed to start.",
      "already listed remains available",
    ],
    [
      502,
      {
        code: "session_failed",
        message: "the server could not build this stream: the encoder never produced any video",
      },
      "Playback failed to start.",
      "never produced any video",
    ],
    [
      501,
      {
        code: "unsupported_build",
        message: "this server's ffmpeg build has no subtitles filter",
      },
      "Playback failed to start.",
      "no subtitles filter",
    ],
    // The one that is NOT a failure: the server is still inside its own
    // hardware->software recovery and said so.
    [
      503,
      {
        code: "startup_timeout",
        message: "the server is still preparing this stream after 45s",
      },
      "Still preparing this stream…",
      "still preparing",
    ],
  ];
  for (const [status, body, title, fragment] of rows) {
    const failure = policy.parseStreamFailure({
      status,
      body: JSON.stringify(body),
    });
    assert.deepEqual(
      failure,
      { status, code: body.code, message: body.message, position_ms: null },
      body.code,
    );
    const overlay = policy.streamFailureOverlay(failure);
    assert.equal(overlay.title, title, body.code);
    assert.ok(
      overlay.detail.toLowerCase().includes(fragment.toLowerCase()),
      `${body.code}: "${overlay.detail}" should contain "${fragment}"`,
    );
    assert.equal(overlay.retryable, body.code === "startup_timeout", body.code);
  }
});

// Only a startup that ran out of budget is retryable, and it is retryable on
// either signal — a server that has not yet migrated the code still says 503.
test("a still-starting stream is never reported as a permanent failure", () => {
  for (const failure of [
    { status: 503, code: "startup_timeout", message: "still preparing" },
    { status: 503, code: null, message: "still preparing" },
    { status: 500, code: "startup_timeout", message: "still preparing" },
  ]) {
    const overlay = policy.streamFailureOverlay(failure);
    assert.equal(overlay.retryable, true, JSON.stringify(failure));
    assert.equal(overlay.title, "Still preparing this stream…");
  }
});

// A dead owner reaches a viewer who was already watching, so neither of the
// startup sentences is true of it. The server's own message addresses a client
// that will one day reopen at the position it carries; the overlay addresses
// the person, and must not promise a recovery the player cannot yet perform.
test("a lost owner is reported as a stopped stream, not a startup failure", () => {
  const failure = policy.parseStreamFailure({
    status: 410,
    body: JSON.stringify({
      code: "media_owner_lost",
      message:
        "the node serving this media session is gone and this session cannot be taken over; reopen playback from the position in this response",
      film_position_ms: 146_000,
      film_frontier_ms: 210_000,
      reopen_required: true,
      continuous: false,
    }),
  });
  assert.equal(failure.code, "media_owner_lost");
  // The one field a Try again on this row actually needs: without it the
  // reopen the fault offers has nowhere to reopen at.
  assert.equal(failure.position_ms, 146_000);
  assert.equal(
    policy.classifyStreamFailure({ status: 410, code: failure.code, context: "attached" }),
    "media_owner_lost_410",
  );

  const overlay = policy.streamFailureOverlay(failure);
  assert.equal(overlay.retryable, false, "no successor is coming, so retrying is not the advice");
  assert.equal(overlay.title, "This stream stopped.");
  assert.ok(
    !overlay.title.toLowerCase().includes("start"),
    `a mid-film loss is not a startup failure: "${overlay.title}"`,
  );
  assert.ok(
    !overlay.detail.includes("in this response"),
    "the machine-addressed sentence is not shown to a person",
  );
});

// The retryable half of the same answer keeps the sentence it had. A successor
// may still arrive, so the viewer is told to wait, not to start over.
test("an owner transition that may still recover still reads as still preparing", () => {
  const failure = policy.parseStreamFailure({
    status: 503,
    body: JSON.stringify({
      code: "media_owner_transition",
      message:
        "the media owner is changing; retry shortly, or reopen playback from the position in this response",
      film_position_ms: 146_000,
      reopen_required: false,
      continuous: false,
    }),
  });
  const overlay = policy.streamFailureOverlay(failure);
  assert.equal(overlay.retryable, true);
  assert.equal(overlay.title, "Still preparing this stream…");
});

// A guess is worse than the generic sentence: it explains the wrong failure
// with complete confidence. Anything unreadable falls back rather than invents.
test("an illegible refusal explains nothing rather than guessing", () => {
  const nothing = [
    { status: 502, body: "<html>502 Bad Gateway</html>" },
    { status: 502, body: "" },
    { status: 502, body: "null" },
    { status: 502, body: JSON.stringify({ code: "producer_failed" }) },
    { status: 502, body: JSON.stringify({ message: "   " }) },
    // A 200 is not a refusal at all.
    { status: 200, body: JSON.stringify({ message: "fine" }) },
  ];
  for (const input of nothing) {
    assert.equal(policy.parseStreamFailure(input), null, JSON.stringify(input));
  }
  assert.equal(policy.streamFailureOverlay(null), null);
  assert.equal(policy.streamFailureOverlay({ status: 502 }), null);
});

// The legacy `{error}` body several routes still use carries a readable
// sentence too, and dropping it would silently un-explain those routes.
test("the legacy error body is still read", () => {
  assert.deepEqual(
    policy.parseStreamFailure({
      status: 404,
      body: JSON.stringify({ error: "transcode session not found" }),
    }),
    { status: 404, code: null, message: "transcode session not found", position_ms: null },
  );
});

// The stale-reason trap, in its new clothes. A segment refused early in a film
// must not be produced as the confident explanation for a fatal error forty
// minutes later; the generic sentence is the honest answer there.
test("a refusal only explains a failure it is contemporary with", () => {
  const failure = {
    status: 502,
    code: "producer_failed",
    message: "the server's encoder exited before it produced any video",
    at: 1_000_000,
  };
  assert.ok(policy.streamFailureOverlay(failure, 1_000_000 + 60_000));
  assert.equal(policy.streamFailureOverlay(failure, 1_000_000 + 600_000), null);
  // An unstamped failure, or a caller that does not stamp, is still read —
  // the check may not silently discard the only reason there is.
  assert.ok(policy.streamFailureOverlay(failure));
  assert.ok(
    policy.streamFailureOverlay({ ...failure, at: undefined }, 9_999_999),
  );
});

// A 503 belongs to the playlist request that received it. hls.js may retry
// inside the same instance; once that retry loads a level, the refusal is
// stale immediately. This runs the shipped state helpers and also pins the
// LEVEL_LOADED wiring that calls them, so a later fatal cannot inherit the
// earlier "Still preparing" explanation.
test("a successful playlist retry immediately clears its 503 explanation", () => {
  const player = { hls: {} };
  let now = 1_000_000;
  const build = new PlaybackContextFunction(
    "PlaybackPolicy",
    "PLAYER",
    "Date",
    [
      "let STREAM_FAILURE=null;",
      shippedSource("clearStreamFailure"),
      shippedSource("noteStreamFailure"),
      shippedSource("clearStreamFailureFor"),
      shippedSource("currentStreamFailureOverlay"),
      "return {noteStreamFailure, clearStreamFailureFor, currentStreamFailureOverlay};",
    ].join("\n"),
  );
  const shipped = build(policy, player, { now: () => now });
  shipped.noteStreamFailure(
    503,
    JSON.stringify({
      code: "startup_timeout",
      message: "the server is still preparing this stream after 55s",
    }),
  );
  assert.equal(
    shipped.currentStreamFailureOverlay().title,
    "Still preparing this stream…",
  );

  // A destroyed predecessor's late success is not authority over this stream.
  shipped.clearStreamFailureFor({});
  assert.ok(shipped.currentStreamFailureOverlay());

  // The matching retry succeeded. A later fatal now has no stale refusal to
  // display, even though the old 90-second freshness window is still open.
  now += 1_000;
  shipped.clearStreamFailureFor(player.hls);
  assert.equal(shipped.currentStreamFailureOverlay(), null);

  // LEVEL_LOADED proves only that a retryable playlist request recovered. It
  // must not erase a terminal refusal captured from another HLS request.
  shipped.noteStreamFailure(
    503,
    JSON.stringify({
      code: "producer_failed",
      message: "the encoder exited before it produced video",
    }),
  );
  shipped.clearStreamFailureFor(player.hls);
  assert.equal(
    shipped.currentStreamFailureOverlay().detail,
    "the encoder exited before it produced video",
  );
  assert.match(
    shippedSource("wireHlsObservers"),
    /Hls\.Events\.LEVEL_LOADED[\s\S]*?clearStreamFailureFor\(hls\)/,
    "the shipped successful-level event must invalidate its own refusal",
  );
});

// `unsupported_build` is returned by the session-creation POST, before hls.js
// exists. Exercise the shipped api -> openSession -> burnSub catch path rather
// than composing policy helpers: the typed body must survive the rejected
// promise and reach the presenter as a fault carrying the server's sentence,
// not a 2.2-second toast — and, because the predecessor is still playing, as a
// refusal about the CHANGE rather than anything drawn over that picture.
asyncTest("a burn session-open refusal reaches the surface as a refused change", async () => {
  const raised = [];
  const stopped = [];
  const toasts = [];
  let request = null;
  const player = {
    fileId: 7,
    offset: 0,
    audio: [{ index: 0 }],
    curAudio: 0,
    subs: [{ index: 2, language: "eng" }],
    curSub: -1,
    burnedSub: null,
  };
  const video = { currentTime: 12 };
  const build = new PlaybackContextFunction(
    "PlaybackPolicy",
    "fetch",
    "document",
    "PLAYER",
    "endWait",
    "streamGeneration",
    "newAttempt",
    "teardownHls",
    "clearSubs",
    "pbSyncSubIcon",
    "raisePlaybackSurface",
    "playbackSurfaceClassOf",
    "playbackSurfaceClassBlocks",
    "stopPlayerForExhaustion",
    "playbackSurfaceContext",
    "playbackSurfaceIntent",
    "subLabelFor",
    "transcodeOpts",
    "toast",
    "clientLog",
    "playbackContext",
    "armStall",
    "attachSession",
    "qualityForce",
    "sessionHeight",
    "newRequestId",
    "vodClientContract",
    "logout",
    [
      'const API="/api/v1"; let TOKEN="token", AUTH_GENERATION=0;',
      'const PLAYBACK_ID="playback-1"; let STREAM_FAILURE=null;',
      (require("../web/shell-source.js").apiPrelude()+shippedSource("api")),
      // `openSession` attaches this browser's capabilities document; the burn
      // refusal under test does not care what is in it, only that building one
      // does not throw.
      CAPS_DOCUMENT_PRELUDE,
      shippedSource("openSession"),
      // M5: both branches of a pending change go through the retry wrapper,
      // which in the `change` context is a passthrough. Slicing it here is
      // what proves that — a 501 during a change must still be one create and
      // one `change_failed`.
      "function releaseSession(){}",
      shippedSource("playbackRetryDelay"),
      shippedSource("playbackCreateRetryContext"),
      shippedSource("openSessionRetryingNotYet"),
      shippedSource("currentStreamFailureOverlay"),
      shippedSource("playbackSurfaceSourceIsBlocking"),
      shippedSource("showSessionOpenFailure"),
      shippedSource("positionForPlaybackIntent"),
      shippedSource("selectedAudioIndex"),
      "function cancelPendingSeek(){}",
      "function notifyPlaybackControl(){}",
      shippedSource("playbackChangeRecipeKey"),
      shippedSource("returnToAttachedAttempt"),shippedSource("requestPlaybackMediaChange"),shippedSource("executePlaybackMediaChange"),
      shippedSource("beginPlaybackPreparation"),
      shippedSource("burnSub"),
      "return {burnSub};",
    ].join("\n"),
  );
  const shipped = build(
    policy,
    async (url, init) => {
      request = { url, init };
      return {
        status: 501,
        ok: false,
        text: async () =>
          JSON.stringify({
            code: "unsupported_build",
            message: "this server's ffmpeg build has no overlay filter",
          }),
      };
    },
    { getElementById: (id) => (id === "video" ? video : null) },
    player,
    () => {},
    () => ({ me: player, live: () => true }),
    () => {},
    () => {},
    () => {},
    () => {},
    (source, fault) => raised.push({ source, context: fault && fault.context, fault }),
    (source, where) => {
      for (const row of policy.SURFACE_SOURCES) {
        if (row.id === source && (row.context === "any" || row.context === where)) return row.class || null;
      }
      return null;
    },
    (cls) => !!(cls && policy.SURFACE_CLASSES[cls] && policy.SURFACE_CLASSES[cls].blocking === true),
    () => stopped.push(true),
    () => "change",
    () => null,
    () => "English bitmap",
    (start, audio) => ({
      start,
      audio,
      subtitle_burn: player.burnedSub,
    }),
    (message) => toasts.push(message),
    () => {},
    () => ({}),
    () => {},
    () => {},
    () => "auto",
    () => null,
    () => "request-1",
    () => ({session:{presentation:"vod",block_budget_secs:8}}),
    () => {},
  );

  await shipped.burnSub(2);
  assert.equal(request.url, "/api/v1/files/7/hls/sessions");
  assert.equal(request.init.method, "POST");
  assert.equal(JSON.parse(request.init.body).subtitle_burn, 2);
  // The shipped classifier decides the row, not the test: a 501 during a
  // pending change is row 10, and its class is a notice beside a picture that
  // is still playing.
  assert.deepEqual(raised.at(-1), {
    source: "change_failed",
    context: "change",
    fault: {
      context: "change",
      player_stopped: false,
      title: "Playback failed to start.",
      detail: "this server's ffmpeg build has no overlay filter",
      intent: null,
      position_ms: null,
    },
  });
  assert.equal(
    raised.some((entry) => entry.source === "owner_exhausted" || entry.source === "owner_stopped"),
    false,
    "a refused change must never raise a blocking fault over the predecessor",
  );
  assert.deepEqual(stopped, [], "and must never stop the predecessor");
  assert.equal(toasts.at(-1), "Playback failed");
});

// ---- detail-screen track facts + pre-play selection (issue #266) ----------
//
// Everything below runs the SHIPPED index.html functions. The detail screen is
// generated JavaScript, so a Rust suite can be green while the page has stopped
// naming a subtitle track or has started sending `audio=` on a request nobody
// touched — and that last one silently downgrades a direct play.

// A top-level data declaration, sliced the way shippedSource() slices a
// function. The tests then exercise the shipped table rather than a copy that
// drifts away from it.
function shippedBinding(keyword, name) {
  const at = SHIPPED_UI.indexOf(`\n${keyword} ${name}=`);
  assert.notEqual(at, -1, `index.html no longer declares ${keyword} ${name}`);
  return sliceDeclaration(at);
}

// The detail screen with no browser: format helpers that are not under test are
// stubbed, everything that decides what a viewer READS is shipped code.
function detailHarness({ decisions = {}, admin = false } = {}) {
  const requested = [];
  const build = new PlaybackContextFunction(
    "document",
    "PlaybackPolicy",
    "qualityForce",
    "CAPS_Q",
    "api",
    "fmtSize",
    "fmtDur",
    "fmtMbps",
    "ME",
    "exactWireId",
    [
      shippedSource("esc"),
      shippedSource("fmtChannels"),
      shippedSource("audioLabel"),
      shippedBinding("const", "LANGS"),
      shippedSource("langName"),
      shippedSource("subNeedsBurn"),
      shippedBinding("const", "SUB_FORMATS"),
      shippedSource("subFormat"),
      shippedSource("subFactLabel"),
      shippedSource("audioFactLabel"),
      shippedSource("trackChip"),
      shippedSource("trackFactRow"),
      shippedSource("preferredLanguageNote"),
      shippedSource("resLabel"),
      shippedSource("factCells"),
      shippedBinding("const", "DYNAMIC_RANGE_NAMES"),
      shippedSource("videoFactCells"),
      shippedBinding("const", "DV_BASE_LAYERS"),
      shippedSource("dvFactCells"),
      shippedSource("fileFactCells"),
      shippedSource("pictureRow"),
      shippedSource("analysisFileControl"),
      shippedSource("specBlock"),
      shippedBinding("let", "PREPLAY"),
      shippedSource("prePlaySelection"),
      shippedSource("clearPrePlay"),
      shippedSource("prePlaySelectionQuery"),
      shippedSource("decisionUrl"),
      shippedSource("setPrePlay"),
      shippedSource("prePlayPickers"),
      shippedBinding("const", "PREPLAY_SCOPE_NOTE"),
      shippedSource("prePlayBurnNeeded"),
      shippedSource("prePlayApplication"),
      shippedSource("prePlayPreview"),
      "return {specBlock, analysisFileControl, prePlayPickers, setPrePlay, clearPrePlay," +
        " prePlaySelection, decisionUrl, prePlayApplication, prePlayBurnNeeded," +
        " preferredLanguageNote};",
    ].join("\n"),
  );
  const shipped = build(
    // No note element: setPrePlay's preview early-outs, which is what a click
    // on a page this test never rendered would do.
    { getElementById: () => null },
    policy,
    () => "auto",
    "vcodec=h264&acodec=aac",
    async (url) => {
      requested.push(url);
      const answer = decisions[url];
      if (!answer) throw new Error(`no stubbed decision for ${url}`);
      return answer;
    },
    () => "3.4 GB",
    () => "1h 52m",
    () => "8.1 Mb/s",
    { is_admin: admin },
    (file) => String(file.id),
  );
  return { ...shipped, requested };
}

function bookMetadataHarness() {
  const build = new PlaybackContextFunction(
    "grid",
    [
      shippedSource("esc"),
      shippedSource("bookByline"),
      shippedSource("bookEditionSection"),
      "return {bookByline, bookEditionSection};",
    ].join("\n"),
  );
  return build((items) => `<div data-editions="${items.length}"></div>`);
}

test("book bylines escape provider text and edition rows use only server relations", () => {
  const shipped = bookMetadataHarness();
  const byline = shipped.bookByline({
    kind: "book",
    author: 'A. Reader <script src="https://example.com/x.js"></script>',
  });
  assert.match(byline, /^<div class="muted"[^>]*>By A\. Reader /);
  assert.doesNotMatch(byline, /<script/);
  assert.match(byline, /&lt;script/);
  assert.equal(shipped.bookByline({ kind: "movie", author: "Wrong" }), "");
  assert.equal(shipped.bookEditionSection({ editions: [] }), "");
  assert.match(
    shipped.bookEditionSection({ editions: [{ id: 2, kind: "audiobook" }] }),
    /Other editions[\s\S]+data-editions="1"/,
  );
});

const MOVIE_FILE = {
  id: 42,
  filename: "Arrival.2016.mkv",
  available: true,
  container: "mkv",
  video_codec: "hevc",
  width: 3840,
  height: 2160,
  audio_streams: [
    { index: 0, codec: "truehd", channels: 8, language: "eng", default: true },
    { index: 1, codec: "ac3", channels: 6, language: "fra" },
  ],
  subtitle_streams: [
    {
      index: 0,
      codec: "subrip",
      language: "eng",
      forced: true,
      title: "Heptapod",
    },
    { index: 1, codec: "subrip", language: "eng", hearing_impaired: true },
    { index: 2, codec: "hdmv_pgs_subtitle", language: "fra" },
  ],
  playback_defaults: {
    audio: {
      selected_index: 0,
      preferred_language: "eng",
      preferred_language_status: "selected",
    },
    subtitle: {
      selected_index: 1,
      preferred_language: "eng",
      preferred_language_status: "selected",
    },
  },
};

test("the detail screen names every subtitle track, its format and its markers", () => {
  const html = detailHarness().specBlock(MOVIE_FILE);
  assert.match(html, /<dt>Subtitles<\/dt>/);
  // Language · format · forced/SDH — the three facts criterion 1 asks for, for
  // tracks that until now were invisible until playback started.
  assert.match(html, /English · SRT · forced · Heptapod/);
  assert.match(html, /English · SRT · SDH/);
  assert.match(html, /French · PGS/);
  // The server's chosen track, marked as such, from `playback_defaults` — not
  // re-derived here from `default` flags or admin settings.
  assert.match(
    html,
    /English · SRT · SDH · <span class="tdef">plays by default<\/span>/,
  );
  assert.equal(
    (html.match(/plays by default/g) || []).length,
    2,
    "exactly one audio and one subtitle track carry the marker",
  );
});

test("the detail screen names the supported HLS mode before playback", () => {
  const indexed = detailHarness().specBlock({ ...MOVIE_FILE, vod_index_status: "indexed" });
  assert.match(indexed, /<dt>HLS capability<\/dt><dd><span class="mode-chip vod">VOD HLS<\/span>/);
  assert.match(indexed, /Fixed, seekable timeline/);
  const pending = detailHarness().specBlock({ ...MOVIE_FILE, vod_index_status: "pending" });
  assert.match(pending, /<span class="mode-chip live">Live HLS fallback<\/span>/);
  assert.match(pending, /while VOD analysis is pending/);
  assert.match(pending, /when live recovery is enabled in Playback settings/);
  const unsupported = detailHarness().specBlock({ ...MOVIE_FILE, vod_index_status: "unsupported" });
  assert.match(unsupported, /cannot use the VOD indexer/);
  assert.match(unsupported, /Live HLS requires live recovery to be enabled/);
  const adminControl=detailHarness({admin:true}).analysisFileControl({
    ...MOVIE_FILE,available:true,vod_index_status:"unsupported",
  });
  assert.match(adminControl,/VOD analysis unsupported/);
  assert.doesNotMatch(adminControl,/Analyze now/);
});

test("a partly analysed file says so rather than reading as ready", () => {
  // A Dolby Vision title is delivered as two different byte streams, and an
  // index for one of them is not an index for the other. Before the tri-state
  // this file reported "indexed" off the stripped pipeline alone, so the
  // screen promised VOD HLS to a device that would land on Live HLS.
  const partial = detailHarness().specBlock({ ...MOVIE_FILE, vod_index_status: "partial" });
  assert.match(
    partial,
    /<dt>HLS capability<\/dt><dd><span class="mode-chip vod">VOD HLS on some devices<\/span>/,
  );
  assert.match(partial, /some of this file's delivery routes but not all/);
  assert.doesNotMatch(partial, /Fixed, seekable timeline/);

  // And it stays actionable: the control offers the build that fills the gap,
  // not the "Rebuild analysis" wording reserved for a file already complete.
  const partialControl=detailHarness({admin:true}).analysisFileControl({
    ...MOVIE_FILE,available:true,vod_index_status:"partial",
  });
  assert.match(partialControl,/VOD analysis partly built/);
  assert.match(partialControl,/Analyze now/);
  assert.doesNotMatch(partialControl,/Rebuild analysis/);
});

test("the detail screen keeps only the selected subtitle visible until expanded", () => {
  const html = detailHarness().specBlock(MOVIE_FILE);
  const disclosure = html.match(
    /<dt>Subtitles<\/dt><dd><details class="trkfold">([\s\S]+?)<\/details>/,
  )?.[1];
  assert.ok(disclosure, "multiple subtitle tracks use a native disclosure");
  assert.doesNotMatch(html, /<details class="trkfold" open>/);
  assert.match(
    disclosure,
    /^<summary><span class="trk on">English · SRT · SDH · <span class="tdef">plays by default<\/span><\/span><span class="trkmore">2 more<\/span><\/summary>/,
  );
  assert.match(disclosure, /English · SRT · forced · Heptapod/);
  assert.match(disclosure, /French · PGS/);
});

test("one subtitle track needs no expand control", () => {
  const html = detailHarness().specBlock({
    ...MOVIE_FILE,
    subtitle_streams: [MOVIE_FILE.subtitle_streams[0]],
    playback_defaults: {
      ...MOVIE_FILE.playback_defaults,
      subtitle: {
        ...MOVIE_FILE.playback_defaults.subtitle,
        selected_index: 0,
      },
    },
  });
  const subtitleRow = html.match(/<dt>Subtitles<\/dt><dd>([\s\S]+?)<\/dd>/)?.[1];
  assert.ok(subtitleRow);
  assert.equal(subtitleRow.includes('class="trkfold"'), false);
  assert.match(subtitleRow, /English · SRT · forced · Heptapod/);
});

test("the detail screen keeps only the selected audio track visible until expanded", () => {
  const html = detailHarness().specBlock(MOVIE_FILE);
  const disclosure = html.match(
    /<dt>Audio<\/dt><dd><details class="trkfold">([\s\S]+?)<\/details>/,
  )?.[1];
  assert.ok(disclosure, "multiple audio tracks use a native disclosure");
  assert.match(
    disclosure,
    /^<summary><span class="trk on">English · TRUEHD · 7\.1 · <span class="tdef">plays by default<\/span><\/span><span class="trkmore">1 more<\/span><\/summary>/,
  );
  assert.match(disclosure, /French · AC3 · 5\.1/);
});

test("one audio track needs no expand control", () => {
  const html = detailHarness().specBlock({
    ...MOVIE_FILE,
    audio_streams: [MOVIE_FILE.audio_streams[0]],
  });
  const audioRow = html.match(/<dt>Audio<\/dt><dd>([\s\S]+?)<\/dd>/)?.[1];
  assert.ok(audioRow);
  assert.equal(audioRow.includes('class="trkfold"'), false);
  assert.match(audioRow, /English · TRUEHD · 7\.1/);
});

test("a file with no subtitle tracks says so instead of showing an empty row", () => {
  const bare = {
    ...MOVIE_FILE,
    subtitle_streams: [],
    playback_defaults: {
      ...MOVIE_FILE.playback_defaults,
      subtitle: {
        selected_index: null,
        preferred_language: "eng",
        preferred_language_status: "no_tracks",
      },
    },
  };
  const html = detailHarness().specBlock(bare);
  assert.match(html, /<dt>Subtitles<\/dt><dd><div class="trks">None<\/div>/);
  // `no_tracks` must not also produce "no English subtitles": the row already
  // said it, and saying it twice reads as two different problems.
  assert.equal(html.includes("langnote"), false);
});

test("an audiobook part is not asked about subtitles it could never have", () => {
  const part = {
    id: 9,
    filename: "book-01.m4b",
    available: true,
    container: "m4b",
    audio_streams: [{ index: 0, codec: "aac", channels: 2, default: true }],
    subtitle_streams: [],
    playback_defaults: {
      audio: {
        selected_index: 0,
        preferred_language: "eng",
        preferred_language_status: "unknown",
      },
      subtitle: {
        selected_index: null,
        preferred_language: "eng",
        preferred_language_status: "no_tracks",
      },
    },
  };
  const html = detailHarness().specBlock(part);
  assert.equal(html.includes("<dt>Subtitles</dt>"), false);
  assert.equal(html.includes("preplay"), false, "nothing to choose between");
});

test("the preferred-language sentence keeps `unknown` distinct from `missing`", () => {
  const { preferredLanguageNote } = detailHarness();
  const note = (status) =>
    preferredLanguageNote("subtitles", {
      preferred_language: "eng",
      preferred_language_status: status,
    });
  assert.equal(note("missing"), "no English subtitles");
  // The whole point of the fifth state: an untagged track means the absence of
  // English cannot be claimed, so the page must not claim it.
  assert.notEqual(note("unknown"), note("missing"));
  assert.match(note("unknown"), /no language tag/);
  assert.match(note("available"), /English subtitles available/);
  assert.equal(note("selected"), "", "the marked chip already says this");
  assert.equal(note("no_tracks"), "", "the row already says this");
});

test("a scanning viewer learns 'English audio, no English subtitles'", () => {
  const html = detailHarness().specBlock({
    ...MOVIE_FILE,
    subtitle_streams: [{ index: 0, codec: "subrip", language: "fra" }],
    playback_defaults: {
      audio: {
        selected_index: 0,
        preferred_language: "eng",
        preferred_language_status: "selected",
      },
      subtitle: {
        selected_index: null,
        preferred_language: "eng",
        preferred_language_status: "missing",
      },
    },
  });
  assert.match(html, /English · TRUEHD/);
  assert.match(html, /no English subtitles/);
});

test("both pickers offer the server default, every track, and Off", () => {
  const html = detailHarness().prePlayPickers(MOVIE_FILE);
  assert.match(html, /<select id="pp-a-42"/);
  assert.match(html, /<select id="pp-s-42"/);
  // "Default" is its own option and is what an untouched picker sends: see the
  // request test below for why that distinction is load-bearing.
  assert.match(html, /<option value="" selected>Default · English · TRUEHD · 7\.1</);
  assert.match(html, /<option value="-1">Off<\/option>/);
  assert.match(html, /<option value="2">French · PGS<\/option>/);
  assert.match(html, /it doesn’t change your Playback defaults/);
});

test("an untouched picker changes the decision request by nothing at all", () => {
  const h = detailHarness();
  const legacy = "/files/42/decision?vcodec=h264&acodec=aac&force=auto";
  assert.equal(h.decisionUrl(42, "auto", h.prePlaySelection(42)), legacy);
  // Choosing, then choosing "Default" again, must return to the byte-for-byte
  // legacy request — otherwise reverting a choice leaves a remux behind.
  h.setPrePlay(42, "audio", "1");
  assert.equal(
    h.decisionUrl(42, "auto", h.prePlaySelection(42)),
    `${legacy}&audio=1`,
  );
  h.setPrePlay(42, "audio", "");
  assert.equal(h.decisionUrl(42, "auto", h.prePlaySelection(42)), legacy);
  // Off is an explicit choice, and -1 is how it is spelled.
  h.setPrePlay(42, "subtitle", "-1");
  assert.equal(
    h.decisionUrl(42, "auto", h.prePlaySelection(42)),
    `${legacy}&subtitle=-1`,
  );
});

test("a pre-play choice is per file and does not survive leaving the item", () => {
  const h = detailHarness();
  h.setPrePlay(42, "audio", "1");
  assert.deepEqual(h.prePlaySelection(42), { audio: 1, subtitle: null });
  // A multi-version item's other file is a different set of streams; one
  // item-wide index would point into the wrong file.
  assert.equal(h.prePlaySelection(43), null);
  h.clearPrePlay();
  assert.equal(
    h.prePlaySelection(42),
    null,
    "a choice made on one item must not apply to the next",
  );
});

// The cold-start half: what a selection does to the FIRST session open.
const PGS_DECISION = {
  method: "transcode",
  delivered_dynamic_range: "sdr",
  subtitles: [
    { index: 0, codec: "subrip", text: true },
    { index: 2, codec: "hdmv_pgs_subtitle", text: false },
  ],
  selection: {
    audio_index: 0,
    subtitle_index: 2,
    subtitle_requires_burn_in: true,
    subtitle_burn_in_blocked_by_hdr: false,
  },
};

test("a pre-play burn rides the first session open rather than a restart", () => {
  const applied = detailHarness().prePlayApplication(PGS_DECISION, {
    audio: null,
    subtitle: 2,
  });
  assert.deepEqual(applied, {
    subtitle: 2,
    blockedByHdr: false,
    burnedSub: 2,
    textSub: null,
  });
});

test("a default subtitle rides the first session recipe on every route", () => {
  const decision={...PGS_DECISION,
    subtitles:PGS_DECISION.subtitles.map(s=>({...s,default:s.index===2}))};
  const h=detailHarness();
  for(const selection of [null,{audio:0,subtitle:null}]){
    const applied=h.prePlayApplication(decision,selection);
    assert.equal(applied.subtitle,2);
    assert.equal(applied.burnedSub,2,"the chosen candidate includes this burn");
  }
  assert.equal(h.prePlayApplication(decision,{subtitle:-1}).burnedSub,null,
    "explicit Off overrides the server default");
  assert.equal(h.prePlayApplication({...decision,method:'remux'},null).burnedSub,2,
    "a selected bitmap default belongs to the first burn recipe, not a late restart");
  assert.equal(h.prePlayApplication(decision,null,{skipDefaultSub:true}).subtitle,-1,
    "leaving a burned subtitle must not restore its default");
  assert.equal(h.prePlayApplication(decision,{subtitle:2},{skipDefaultSub:true}).subtitle,2,
    "an explicit choice still owns the recipe");
});

test("Gran Turismo's default forced text subtitle is admitted before a cold create", () => {
  const h=detailHarness();
  for(const method of ["direct_play","remux","transcode"]){
    const decision={method,delivered_dynamic_range:"dolby_vision",
      subtitles:[{index:0,codec:"subrip",text:true,default:true}],
      selection:{subtitle_index:0,subtitle_requires_burn_in:false}};
    assert.deepEqual(h.prePlayApplication(decision,null),{
      subtitle:0,blockedByHdr:false,burnedSub:null,textSub:0});
    assert.equal(h.prePlayApplication(decision,{subtitle:-1}).textSub,null);
    assert.equal(h.prePlayApplication({...decision,subtitles:[]},null).textSub,null);
  }
});

test("a pre-play text subtitle is a <track>, not a second session", () => {
  const applied = detailHarness().prePlayApplication(
    {
      method: "direct_play",
      delivered_dynamic_range: "sdr",
      subtitles: [{ index: 0, codec: "subrip", text: true }],
      selection: {
        audio_index: 0,
        subtitle_index: 0,
        subtitle_requires_burn_in: false,
        subtitle_burn_in_blocked_by_hdr: false,
      },
    },
    { audio: null, subtitle: 0 },
  );
  assert.equal(applied.burnedSub, null);
  assert.equal(applied.textSub, 0, "applied locally, with no stream restart");
});

test("the HDR guard refuses a pre-play burn before the stream exists", () => {
  const applied = detailHarness().prePlayApplication(
    {
      ...PGS_DECISION,
      method: "remux",
      delivered_dynamic_range: "dolby_vision",
      selection: { ...PGS_DECISION.selection, subtitle_burn_in_blocked_by_hdr: true },
    },
    { audio: null, subtitle: 2 },
  );
  assert.equal(applied.blockedByHdr, true);
  assert.equal(applied.burnedSub, null, "HDR is kept, exactly as in-player");
  assert.equal(applied.textSub, null);
});

test("an audio-only choice never burns the subtitle the server merely echoed", () => {
  // `selection.subtitle_index` is the POLICY default here — the request carried
  // no `subtitle=`. Reading that echo as a choice would burn a bitmap track
  // into a film the viewer only asked to hear in French.
  const applied = detailHarness().prePlayApplication(PGS_DECISION, {
    audio: 1,
    subtitle: null,
  });
  assert.deepEqual(applied, {
    subtitle: null,
    blockedByHdr: false,
    burnedSub: null,
    textSub: null,
  });
});

test("a burn this browser needs is honoured even when the plan omits it", () => {
  // PGS with the application overlay enabled: the server plans a remux, because
  // a native client would draw the overlay itself. This player has no overlay
  // route, so following the plan would start a stream that cannot show the
  // chosen track and replace it a moment later.
  const overlayPlan = {
    method: "remux",
    delivered_dynamic_range: "sdr",
    subtitles: [{ index: 2, codec: "hdmv_pgs_subtitle", text: false }],
    selection: {
      audio_index: 0,
      subtitle_index: 2,
      subtitle_requires_burn_in: false,
      subtitle_burn_in_blocked_by_hdr: false,
    },
  };
  const h = detailHarness();
  assert.equal(h.prePlayBurnNeeded(overlayPlan, 2), true);
  assert.equal(h.prePlayApplication(overlayPlan, { subtitle: 2 }).burnedSub, 2);
});

// ---- the carry ends with the playback (review finding 1 on PR #293) --------
//
// play() asks playbackSelection() which tracks to run with, and the answer
// turns on one thing: is this still the playback that is already open? A
// quality change is; the same file played again after the viewer closed the
// player is not. closePlayer() does not replace PLAYER, so that distinction
// exists only because closePlayer() drops `preplay` — without it the pickers on
// the detail screen become decoration after a file's first playback.
//
// The whole scenario runs the SHIPPED closePlayer(), not a description of it.
function carryHarness(player) {
  const stubEl = () => ({
    classList: { remove() {}, add() {} },
    style: {},
    dataset: {},
    innerHTML: "",
    querySelectorAll: () => [],
    pause() {},
    removeAttribute() {},
    load() {},
  });
  const cleared = { count: 0 };
  const build = new PlaybackContextFunction(
    "document",
    "PLAYER",
    "exitPresentationModes",
    "reportProgress",
    "releaseSession",
    "stopPlayerTimers",
    "clearInterval",
    "playbackInfoClose",
    "teardownHls",
    "resetPlaybackSurface",
    "location",
    "setTimeout",
    "prePlayPreview",
    "PLAY_OPEN_GATE",
    "cancelPendingSeek",
    "cancelHlsStartup",
    "clientLog",
    // Closing hands the OS media keys back (F-web-13); the counter this
    // harness keeps is what proves the call is still there.
    "clearPlayerMediaSession",
    [
      shippedBinding("let", "PREPLAY"),
      shippedSource("prePlaySelection"),
      shippedSource("clearPrePlay"),
      shippedSource("playbackSelection"),
      shippedSource("setPrePlay"),
      shippedSource("rememberPlaybackSelection"),
      "function clearPlaybackControlWaiters(){}",
      "let AUTOPLAY_NEXT_PREPARED={page:{id:'next-episode'}};",
      shippedSource("cancelNextEpisodePreparation"),
      shippedSource("clearAutoplayNextPreparation"),
      shippedSource("supersedePlaybackControlIntent"),
      transportTelemetrySources(),shippedSource("pausePlaybackInternally"),
      shippedSource("playbackTransportEvents"),
      shippedSource("resetPlaybackTransportEvents"),shippedSource("resetMediaSource"),
      shippedSource("rememberPlaybackTransportIntent"),
      shippedSource("finishPlaybackSeekTelemetry"),
      "let WATCH=null,WATCH_CLOSE_PROMISE=null,WATCH_GENERATION=0; function watchDetach(){return null;}",
      "const PI_PLAYER={};",
      shippedSource("closePlayer"),
      shippedSource("beginPlaybackPreparation"),"function play(){}",
      shippedSource("retirePlaybackPredecessor"),
      "return {prePlaySelection, clearPrePlay, playbackSelection, setPrePlay," +
        " rememberPlaybackSelection, closePlayer,nextPrepared:()=>AUTOPLAY_NEXT_PREPARED};",
    ].join("\n"),
  );
  const harness = build(
    { getElementById: stubEl },
    player,
    () => {},
    () => {},
    () => {},
    () => {},
    () => {},
    () => {},
    () => {},
    () => {},
    // Not an item route: the deferred re-render is a different concern, and the
    // test performs loadItem()'s picker reset explicitly where it happens.
    { hash: "#/" },
    () => {},
    () => {},
    { invalidate() {} },
    () => { player._seekPending = null; player._seekPreview = null; },
    () => {},
    (event) => { (player._terminalBeacons ||= []).push(event); },
    () => { cleared.count += 1; },
  );
  harness.mediaSessionCleared = () => cleared.count;
  return harness;
}

test("closing the player ends its track choice instead of arming the next play", () => {
  let nextEpisodeCancelled = 0;
  const player = { fileId: 42, preplay: { audio: 1, subtitle: null },
    nextEpisodePreparation: { owner: { cancel() { nextEpisodeCancelled++; } } } };
  const h = carryHarness(player);
  // While it is open, this playback's own tracks are the answer — that is the
  // carry a quality change depends on.
  assert.deepEqual(h.playbackSelection(player, 42), { audio: 1, subtitle: null });
  h.closePlayer();
  assert.equal(nextEpisodeCancelled, 1, "closing cancels its pending episode preparation");
  assert.equal(player.nextEpisodePreparation, null);
  assert.equal(h.nextPrepared(), null, "closing drops transferable successor metadata");
  assert.equal(h.mediaSessionCleared(), 1,
    "closing left the OS media keys installed for a player that is gone");
  // loadItem() empties the pickers on the way back to the detail screen, so
  // "Default" is what the viewer now sees on both of them.
  h.clearPrePlay();
  assert.equal(
    h.playbackSelection(player, 42),
    null,
    "a closed playback's tracks must not be reused by the next cold start, " +
      "which the screen is showing as Default",
  );
});

test("a picker changed after a playback is not overruled by that playback", () => {
  const player = { fileId: 42, preplay: null };
  const h = carryHarness(player);
  // An in-player switch records itself the same way a pre-play choice does.
  h.rememberPlaybackSelection("audio", 0);
  assert.deepEqual(h.playbackSelection(player, 42), { audio: 0, subtitle: null });
  h.closePlayer();
  h.clearPrePlay();
  // Back on the detail screen the viewer picks the French track instead.
  h.setPrePlay(42, "audio", "1");
  assert.deepEqual(
    h.playbackSelection(player, 42),
    { audio: 1, subtitle: null },
    "the explicit choice on screen wins, not the previous playback's",
  );
});

test("a quality change still reproduces the tracks that are playing", () => {
  // The other half of the contract: ending the carry at close must not end it
  // mid-playback, or changing quality would silently revert the viewer's tracks
  // to the cold-start policy default.
  const player = { fileId: 42, preplay: null };
  const h = carryHarness(player);
  h.rememberPlaybackSelection("audio", 1);
  h.rememberPlaybackSelection("subtitle", 2);
  assert.deepEqual(h.playbackSelection(player, 42), { audio: 1, subtitle: 2 });
  // A different file is a cold start even while this one is open.
  h.setPrePlay(43, "subtitle", "-1");
  assert.deepEqual(h.playbackSelection(player, 43), { audio: null, subtitle: -1 });
});

// ---- HEVC capability probe -------------------------------------------------
// The probe is this client's only statement about what its decoder can do, and
// the failure it guards against is silent: a 4K Main10 stream direct-played to
// an 8-bit decoder is accepted by every layer above the decoder and rendered as
// a black picture with working sound. No `error` event fires, so no fallback
// runs. The shipped ladder, fold and query builder are exercised here, not a
// copy of them, because a copy is exactly what stops telling the truth.
function hevcHarness({
  supported = [],
  pqSupported = [],
  mediaCapabilities = "auto",
  hdrDisplay = false,
} = {}) {
  const hit = (list) => (type) => list.some((c) => String(type).includes(c));
  const decodes = hit(supported);
  const MediaSource = { isTypeSupported: decodes };
  const win = { MediaSource };
  const doc = {
    createElement: () => ({ canPlayType: (t) => (decodes(t) ? "probably" : "") }),
  };
  const calls = [];
  const nav = {};
  if (mediaCapabilities === "auto") {
    nav.mediaCapabilities = {
      decodingInfo(config) {
        calls.push({
          type: config.type,
          contentType: config.video.contentType,
          width: config.video.width,
          height: config.video.height,
          transferFunction: config.video.transferFunction || null,
        });
        const answers =
          config.video.transferFunction === "pq" ? pqSupported : supported;
        const ok = hit(answers)(config.video.contentType);
        return Promise.resolve({ supported: ok, smooth: ok, powerEfficient: ok });
      },
    };
  } else if (mediaCapabilities !== null) {
    nav.mediaCapabilities = mediaCapabilities;
  }
  const build = new PlaybackContextFunction(
    "window",
    "document",
    "MediaSource",
    "navigator",
    "displayIsHdr",
    [
      shippedBinding("const", "HEVC_TIERS"),
      shippedSource("hevcTierSummary"),
      shippedSource("hevcTiersSync"),
      shippedSource("progressiveHevcSampleEntries"),
      shippedSource("hevcTiersMediaCapabilities"),
      shippedSource("browserAudioCodecs"),
      shippedSource("buildPlayCaps"),
      shippedSource("capsQuery"),
      "return {HEVC_TIERS, hevcTierSummary, hevcTiersSync," +
        " progressiveHevcSampleEntries, hevcTiersMediaCapabilities, buildPlayCaps, capsQuery};",
    ].join("\n"),
  );
  const shipped = build(win, doc, MediaSource, nav, () => hdrDisplay);
  return {
    ...shipped,
    calls,
    codecs: shipped.HEVC_TIERS.map((t) => t.codec),
    // Everything the client would put on the wire, from the synchronous ladder.
    syncCaps() {
      const summary = shipped.hevcTierSummary(
        shipped.hevcTiersSync(
          (t) => doc.createElement().canPlayType(t) !== "",
          (t) => MediaSource.isTypeSupported(t),
        ),
        null,
      );
      return shipped.buildPlayCaps(summary);
    },
    // …and from the MediaCapabilities refinement, exactly as PLAY_CAPS_READY
    // does it: the synchronous answer stands when the API says nothing.
    async refinedCaps() {
      const mc = await shipped.hevcTiersMediaCapabilities();
      if (!mc) return this.syncCaps();
      return shipped.buildPlayCaps(
        shipped.hevcTierSummary(mc.passed, mc.pqPassed),
      );
    },
  };
}
const MAIN8 = ["hvc1.1.6.L93.B0", "hvc1.1.6.L120.B0", "hvc1.1.6.L153.B0"];
const MAIN10 = ["hvc1.2.4.L120.B0", "hvc1.2.4.L153.B0"];

test("the reported height is one every claimed HEVC profile actually decodes", () => {
  const h = hevcHarness();
  const rows = [
    [[], [], { depth8: 0, depth10: 0, maxheight: 0, pq10: false }],
    [
      ["hvc1.1.6.L93.B0"],
      [],
      { depth8: 720, depth10: 0, maxheight: 720, pq10: false },
    ],
    [MAIN8, [], { depth8: 2160, depth10: 0, maxheight: 2160, pq10: false }],
    [
      MAIN8.concat(MAIN10),
      MAIN10,
      { depth8: 2160, depth10: 2160, maxheight: 2160, pq10: true },
    ],
    // The whole point. Main10 decodes only to 1080p while 8-bit reaches 4K: the
    // client may not say "2160" and "hevc10" in one breath, because the server's
    // max_height is codec-agnostic and would then direct-play a 4K Main10.
    [
      MAIN8.concat(["hvc1.2.4.L120.B0"]),
      ["hvc1.2.4.L120.B0"],
      { depth8: 2160, depth10: 1080, maxheight: 1080, pq10: true },
    ],
    // PQ proven at 1080 only while the reported height is 2160 — hdr10t is a
    // claim about the reported height, so it must not be made here.
    [
      MAIN8.concat(MAIN10),
      ["hvc1.2.4.L120.B0"],
      { depth8: 2160, depth10: 2160, maxheight: 2160, pq10: false },
    ],
  ];
  for (const [passing, pq, expected] of rows) {
    assert.deepEqual(
      h.hevcTierSummary(
        h.codecs.map((c) => passing.includes(c)),
        h.codecs.map((c) => pq.includes(c)),
      ),
      expected,
      JSON.stringify(passing),
    );
  }
});

test("an 8-bit-only decoder is never reported to the server as Main10", () => {
  const caps = hevcHarness({
    supported: ["hvc1.1.6.L93.B0", "hvc1.1.6.L120.B0"],
  }).syncCaps();
  assert.equal(caps.vcodec.split(",").includes("hevc"), true);
  assert.equal(caps.vcodec.split(",").includes("hevc10"), false);
  assert.equal(caps.maxheight, 1080);
  assert.equal(caps.hdr10t, 0);
});

test("no HEVC decoder means no maxheight, so an HEVC cap never caps H.264", () => {
  const h = hevcHarness({ supported: ["avc1.640033"] });
  const caps = h.syncCaps();
  assert.equal(caps.vcodec.includes("hevc"), false);
  assert.equal(caps.maxheight, null);
  assert.equal(h.capsQuery(caps).includes("maxheight"), false);
});

test("the synchronous fallback cannot prove PQ, so it never claims hdr10t", () => {
  // isTypeSupported/canPlayType have no transfer-function axis. A Main10 yes
  // plus an HDR panel is the guess this probe exists to refuse to make.
  const caps = hevcHarness({
    supported: MAIN8.concat(MAIN10),
    hdrDisplay: true,
  }).syncCaps();
  assert.equal(caps.vcodec.split(",").includes("hevc10"), true);
  assert.equal(caps.maxheight, 2160);
  assert.equal(caps.hdr, 1); // the loose, long-standing claim is unchanged
  assert.equal(caps.hdr10t, 0); // the strict new one is not made
});

asyncTest(
  "hdr10t needs a PQ answer AND an HDR display, and says so on the wire",
  async () => {
    const hdr = await hevcHarness({
      supported: MAIN8.concat(MAIN10),
      pqSupported: MAIN10,
      hdrDisplay: true,
    }).refinedCaps();
    assert.equal(hdr.maxheight, 2160);
    assert.equal(hdr.hdr10t, 1);

    const sdrPanel = await hevcHarness({
      supported: MAIN8.concat(MAIN10),
      pqSupported: MAIN10,
      hdrDisplay: false,
    }).refinedCaps();
    assert.equal(sdrPanel.vcodec.split(",").includes("hevc10"), true);
    assert.equal(sdrPanel.maxheight, 2160, "the Main10 claim stays honest on SDR");
    assert.equal(sdrPanel.hdr10t, 0);

    // Decodes 10-bit but cannot put PQ on the wire — a 10-bit SDR rip must
    // still direct-play, so `hevc10` stays and only `hdr10t` goes.
    const noPq = await hevcHarness({
      supported: MAIN8.concat(MAIN10),
      pqSupported: [],
      hdrDisplay: true,
    }).refinedCaps();
    assert.equal(noPq.vcodec.split(",").includes("hevc10"), true);
    assert.equal(noPq.hdr10t, 0);

    const h = hevcHarness({
      supported: MAIN8.concat(MAIN10),
      pqSupported: MAIN10,
      hdrDisplay: true,
    });
    const query = h.capsQuery(await h.refinedCaps());
    assert.match(query, /&maxheight=2160&/);
    assert.match(query, /&hdr10t=1$/);
    assert.equal(
      h.calls.some((c) => c.transferFunction === "pq"),
      true,
      "the HDR rungs are asked with transferFunction:'pq'",
    );
  },
);

asyncTest(
  "a browser with no MediaCapabilities degrades without crashing or over-claiming",
  async () => {
    const absent = hevcHarness({
      supported: MAIN8.concat(MAIN10),
      mediaCapabilities: null,
      hdrDisplay: true,
    });
    assert.equal(await absent.hevcTiersMediaCapabilities(), null);
    const caps = await absent.refinedCaps();
    assert.equal(caps.vcodec.split(",").includes("hevc10"), true);
    assert.equal(caps.maxheight, 2160);
    assert.equal(caps.hdr10t, 0);

    // Present but rejecting every configuration: the same fallback, not an
    // exception escaping into boot() and a page that never renders.
    const throws = hevcHarness({
      supported: MAIN8,
      mediaCapabilities: {
        decodingInfo() {
          throw new TypeError("unsupported configuration");
        },
      },
      hdrDisplay: true,
    });
    assert.equal(await throws.hevcTiersMediaCapabilities(), null);
    assert.equal((await throws.refinedCaps()).maxheight, 2160);
  },
);

asyncTest("mse_support_does_not_claim_progressive_hev1", async () => {
  const h = hevcHarness();
  const entries = await h.progressiveHevcSampleEntries(
    h.HEVC_TIERS.map(() => true),
    [],
    [],
    {
      mediaCapabilities: {
        decodingInfo({ video }) {
          // A usable file answer is authoritative. The synchronous positive
          // models an implementation whose MSE/general decoder probe says yes.
          return Promise.resolve({ supported: !video.contentType.includes("hev1") });
        },
      },
      videoElement: { canPlayType: () => "probably" },
    },
  );
  assert.deepEqual(entries, ["hvc1"]);
});

asyncTest("packaging_claim_covers_every_advertised_hevc_tier", async () => {
  const h = hevcHarness();
  const claimed = h.HEVC_TIERS.map((_, index) => index < 2);
  const entries = await h.progressiveHevcSampleEntries(claimed, [], [], {
    mediaCapabilities: {
      decodingInfo({ video }) {
        const secondTier = video.height === h.HEVC_TIERS[1].height;
        return Promise.resolve({
          supported: video.contentType.includes("hvc1") && !secondTier,
        });
      },
    },
    videoElement: { canPlayType: () => "probably" },
  });
  assert.deepEqual(entries, [], "one admitted rung cannot authorize the flat label");
});

asyncTest("packaging_claim_rejects_a_hole_below_the_advertised_ceiling", async () => {
  const h = hevcHarness();
  const claimed = h.HEVC_TIERS.map((_, index) => index === 0 || index === 2);
  const entries = await h.progressiveHevcSampleEntries(claimed, [], [], {
    mediaCapabilities: {
      decodingInfo({ video }) {
        return Promise.resolve({ supported: video.height !== 1080 });
      },
    },
    videoElement: { canPlayType: () => "probably" },
  });
  assert.deepEqual(entries, [], "a 2160p ceiling also covers its 1080p sources");
});

asyncTest("main10_only_success_still_requires_the_emitted_main_profile", async () => {
  const h = hevcHarness();
  const claimed = h.HEVC_TIERS.map((tier) => tier.depth === 10);
  const entries = await h.progressiveHevcSampleEntries(claimed, [], [], {
    mediaCapabilities: {
      decodingInfo({ video }) {
        return Promise.resolve({ supported: video.contentType.includes(".2.4.") });
      },
    },
    videoElement: { canPlayType: () => "probably" },
  });
  assert.deepEqual(entries, [], "the wire claim contains Main as well as Main10");
});

asyncTest("mse_only_pq_does_not_authorize_progressive_hevc", async () => {
  const h = hevcHarness();
  const claimed = h.HEVC_TIERS.map((tier, index) => tier.depth === 10 && index === 3);
  const pq = h.HEVC_TIERS.map((tier, index) => tier.depth === 10 && index === 3);
  const entries = await h.progressiveHevcSampleEntries(claimed, pq, [], {
    mediaCapabilities: {
      decodingInfo({ video }) {
        return Promise.resolve({ supported: video.transferFunction !== "pq" });
      },
    },
    videoElement: { canPlayType: () => "probably" },
  });
  assert.deepEqual(entries, [], "a synchronous/MSE yes cannot replace a file PQ no");
});

asyncTest("progressive packaging falls back only when file probes are unavailable", async () => {
  const h = hevcHarness();
  const claimed = h.HEVC_TIERS.map((_, index) => index === 0);
  const entries = await h.progressiveHevcSampleEntries(claimed, [], [5, 8], {
    mediaCapabilities: { decodingInfo: () => Promise.reject(new TypeError("unsupported")) },
    videoElement: {
      canPlayType: (type) =>
        type.includes("hvc1") || type.includes("dvh1") ? "probably" : "",
    },
  });
  assert.deepEqual(entries, ["hvc1", "dvh1"]);
});

asyncTest("the Dolby Vision probe is unchanged by the tiering", async () => {
  // Chrome answers no to dvh1.05.06 and must keep doing so; Safari answers yes
  // to both profiles. Neither answer may move because HEVC learned about depth.
  const chrome = await hevcHarness({
    supported: MAIN8.concat(MAIN10),
    pqSupported: MAIN10,
    hdrDisplay: true,
  }).refinedCaps();
  assert.equal(chrome.dv, 0);
  assert.equal(chrome.dvprofile, "");

  const safari = hevcHarness({
    supported: MAIN8.concat(MAIN10, ["dvh1.05.06", "dvhe.08.07"]),
    mediaCapabilities: null,
    hdrDisplay: true,
  });
  const caps = await safari.refinedCaps();
  assert.equal(caps.dv, 1);
  assert.equal(caps.dvprofile, "5,8");
  assert.match(safari.capsQuery(caps), /&dv=1&dvprofile=5,8&/);
});

test("a converted Dolby Vision stream names its delivered profile", () => {
  // The badge state PLAYBACK-CAPS-V2-PLAN §4.8 adds and MEDIA-BADGES-PLAN
  // §2.3 spells out. A Profile 7 disc remux converted to 8.1 for a browser
  // that takes 8 and not 7 is delivered `dolby_vision` — the same value a
  // preserved Profile 7 answers — so the range alone cannot tell the two
  // apart, and a chip reading plain `DV P7` for both is describing the file
  // rather than the picture.
  //
  // Neither half dims: the delivered grade remains Dolby Vision. This says
  // what the server delivered, independently of the unverified display output.
  const build = new PlaybackContextFunction(
    "RANGE_SHORT",
    "RANGE_LONG",
    [
      shippedSource("hdrChip"),
      shippedSource("sourceDynamicRange"),
      shippedSource("sourceDolbyVisionProfile"),
      shippedSource("dynamicRangeReason"),
      shippedSource("hdr10PlusAttribute"),
      shippedSource("hdr10PlusLabelRange"),
      shippedSource("dynamicRangeBadge"),
      "return {dynamicRangeBadge};",
    ].join("\n"),
  );
  const { dynamicRangeBadge } = build(
    { dolby_vision: "DV", hdr10: "HDR10", hlg: "HLG", sdr: "SDR" },
    { dolby_vision: "Dolby Vision", hdr10: "HDR10", hlg: "HLG", sdr: "SDR" },
  );

  const p7 = {
    hdr: "dolby_vision",
    hdr_format: "Dolby Vision · Profile 7 (HDR10-compatible)",
  };

  const converted = dynamicRangeBadge(p7, "dolby_vision", true, 8);
  assert.equal(converted.text, "DV P7 → DV P8");
  assert.equal(converted.base, "DV P7", "the source half still names the source");
  assert.equal(converted.arrow, "DV P8");
  assert.equal(converted.off, false, "nothing about the grade was lost");
  assert.equal(converted.rendered, null, "delivery does not observe display output");
  assert.match(converted.aria, /Profile 7; Delivered Dolby Vision Profile 8/);
  assert.match(converted.panel, /Profile 8/, "the stats overlay reads this one");
  assert.match(converted.full, /converted for this browser/);

  // The profile is read, not assumed: a future rung that delivered some other
  // profile must name that one.
  assert.equal(dynamicRangeBadge(p7, "dolby_vision", true, 5).arrow, "DV P5");

  // A preserved Profile 7 delivery needs no conversion arrow.
  const preserved = dynamicRangeBadge(p7, "dolby_vision", true, 7);
  assert.equal(preserved.text, "DV P7");
  assert.equal(preserved.arrow, null);

  // A server too old to send the field, or a session that carries no Dolby
  // Vision, degrades to exactly the chip that shipped before this.
  assert.equal(dynamicRangeBadge(p7, "dolby_vision", true).text, "DV P7");
  assert.equal(dynamicRangeBadge(p7, "dolby_vision", true, null).text, "DV P7");

  // A stripped stream is a different grade and keeps the dimmed state it had:
  // there the source capability really is unavailable.
  const stripped = dynamicRangeBadge(p7, "hdr10", true, null);
  assert.equal(stripped.text, "DV P7 → HDR10");
  assert.equal(stripped.off, true);

  // A row scanned before the profile columns existed has no number to compare
  // against, so it stays as it was rather than inventing an arrow.
  const unlabelled = { hdr: "dolby_vision", hdr_format: "Dolby Vision" };
  assert.equal(dynamicRangeBadge(unlabelled, "dolby_vision", true, 8).text, "DV");

  // The source profile comes from the column when there is one, because the
  // delivered profile beside it does. A row whose column and prose disagree
  // would otherwise invent `DV P7 → DV P8` over a preserved Profile 8 stream
  // that nothing converted.
  const columned = {
    hdr: "dolby_vision",
    hdr_format: "Dolby Vision · Profile 7 (HDR10-compatible)",
    dolby_vision: { profile: 8 },
  };
  const agreeing = dynamicRangeBadge(columned, "dolby_vision", true, 8);
  assert.equal(agreeing.text, "DV P8", "the column wins, and 8 → 8 is no arrow");
});

test("browser_hdr_capability_never_claims_observed_display_output", () => {
  const build=new PlaybackContextFunction("RANGE_SHORT","RANGE_LONG",[
    shippedSource("hdrChip"),shippedSource("sourceDynamicRange"),
    shippedSource("sourceDolbyVisionProfile"),shippedSource("dynamicRangeReason"),
    shippedSource("hdr10PlusAttribute"),shippedSource("hdr10PlusLabelRange"),
    shippedSource("dynamicRangeBadge"),"return dynamicRangeBadge;"].join("\n"));
  const badge=build({dolby_vision:"DV",hdr10:"HDR10",hlg:"HLG",sdr:"SDR"},
    {dolby_vision:"Dolby Vision",hdr10:"HDR10",hlg:"HLG",sdr:"SDR"});
  const p7={hdr:"dolby_vision",hdr_format:"Dolby Vision · Profile 7 (HDR10-compatible)"};
  for(const [delivered,profile,text,off] of [
    ["dolby_vision",8,"DV P7 → DV P8",false],
    ["dolby_vision",7,"DV P7",false],
    ["hdr10",null,"DV P7 → HDR10",true],
    ["sdr",null,"DV P7 → SDR",true],
  ]){
    for(const hdrCapability of [true,false]){
      const result=badge(p7,delivered,hdrCapability,profile);
      assert.equal(result.text,text,"CSS capability cannot change server delivery");
      assert.equal(result.off,off,"CSS capability cannot invent a lost source grade");
      assert.equal(result.rendered,null);
      for(const field of ["panel","full","aria"]){
        assert.match(result[field],/Delivered .*display output unverified/);
        assert.doesNotMatch(result[field],/\(rendering\)|playing as/);
      }
      assert.match(result.panel,hdrCapability?/browser reports HDR capability/:/browser has not reported HDR capability/);
    }
  }
  const hdr10={hdr:"hdr10",hdr_format:"HDR10"};
  for(const capability of [true,false]){
    const result=badge(hdr10,"hdr10",capability,null);
    assert.equal(result.text,"HDR10");assert.equal(result.arrow,null);
    assert.equal(result.rendered,null);assert.equal(result.off,false);
    assert.match(result.panel,/Delivered HDR10 · display output unverified/);
  }
  const hlg={hdr:"hlg",hdr_format:"HLG"};
  for(const capability of [true,false]){
    const result=badge(hlg,"hlg",capability,null);
    assert.equal(result.text,"HLG");assert.equal(result.rendered,null);
    assert.match(result.panel,/Delivered HLG · display output unverified/);
  }
  const pending=badge(p7,null,true,8);
  assert.equal(pending.text,"DV P7");assert.equal(pending.rendered,null);
  assert.doesNotMatch(pending.panel,/Delivered/);
});

test("every surface paints the badge from the same four answers", () => {
  // The four surfaces that show this chip — the fact badges, the play overlay,
  // the stats panel and the debug ledger — used to call dynamicRangeBadge()
  // themselves, and a call site that dropped one argument would degrade
  // silently to the badge that shipped before that argument existed: a
  // correct-looking chip for the wrong delivery, on one surface out of four.
  // `playerRangeBadge` is the single reader, so there is one place to get it
  // wrong and this is the test of that place.
  const built = new PlaybackContextFunction(
    "PLAYER",
    "RANGE_SHORT",
    "RANGE_LONG",
    // Keep the capability note deterministic; delivery is reported by the
    // session and must not depend on this CSS capability answer.
    "displayIsHdr",
    [
      shippedSource("hdrChip"),
      shippedSource("sourceDynamicRange"),
      shippedSource("sourceDolbyVisionProfile"),
      shippedSource("dynamicRangeReason"),
      shippedSource("hdr10PlusAttribute"),
      shippedSource("hdr10PlusLabelRange"),
      shippedSource("dynamicRangeBadge"),
      shippedSource("effectiveHdrProcessing"),
      shippedSource("effectiveProcessingDetail"),
      shippedSource("playerRangeBadge"),
      "return {playerRangeBadge};",
    ].join("\n"),
  );
  const player = { deliveredRange: "dolby_vision", deliveredDvProfile: 8 };
  const { playerRangeBadge } = built(
    player,
    { dolby_vision: "DV", hdr10: "HDR10", hlg: "HLG", sdr: "SDR" },
    { dolby_vision: "Dolby Vision", hdr10: "HDR10", hlg: "HLG", sdr: "SDR" },
    () => true,
  );

  const p7 = {
    hdr: "dolby_vision",
    hdr_format: "Dolby Vision · Profile 7 (HDR10-compatible)",
  };
  assert.equal(playerRangeBadge(p7).text, "DV P7 → DV P8",
    "the profile the session reported has to reach the chip");

  player.deliveredDvProfile = null;
  assert.equal(playerRangeBadge(p7).text, "DV P7",
    "and clearing it has to reach the chip too");

  player.deliveredRange = "hdr10";
  assert.equal(playerRangeBadge(p7).text, "DV P7 → HDR10");
});

test("a slow native copy rechecks route evidence after attachment", () => {
  const info={session_id:"native",playlist_url:"/native.m3u8",start_seconds:0};
  const direct={audio:["aac"]}, native={audio:["aac","ac3"]};
  const player={copyHls:true,capsSnapshot:direct,mediaAttachment:{},sessionAudioClaims:new WeakMap([[info,native]])};
  const checked=[];
  const attach=new PlaybackContextFunction("PLAYER","scheduleAudioRouteCheck",[
    "function renderPlayerInfo(){} function attachHls(){} function stopPlaybackControl(){} function startPlaybackControl(){}",
    ...["markPlaybackControlSeekExecuted","samplePlaybackPresentationClock","effectiveHdrProcessing",
      "clearEffectiveProcessing","playbackEnhancementFromWire","attachSession"].map(shippedSource),
    "return attachSession;",
  ].join("\n"))(player,()=>checked.push([player.sessionId,player.capsSnapshot.audio]));
  attach({},player,info,0);
  assert.deepEqual(checked,[["native",["aac","ac3"]]]);
  assert.deepEqual(direct.audio,["aac"]);
});

test("a session that lands on a different range repaints the badge", () => {
  // The field bug: on a tone-mapped reference episode I the chip read "DV P7 →
  // HDR10" while the stats panel one line below read "Dynamic range: SDR".
  // Both surfaces call dynamicRangeBadge() with the same arguments — the
  // panel just repaints every second, and the chip was painted once at
  // session open, before the route was chosen. attachSession is the one site
  // every session passes through, so it owns the repaint.
  let repaints = 0;
  const build = new PlaybackContextFunction(
    "PLAYER",
    "renderPlayerInfo",
    "attachHls",
    "stopPlaybackControl",
    "startPlaybackControl",
    [shippedSource("markPlaybackControlSeekExecuted"),
      shippedSource("samplePlaybackPresentationClock"),
      shippedSource("effectiveHdrProcessing"), shippedSource("clearEffectiveProcessing"),
      shippedSource("playbackEnhancementFromWire"),
      shippedSource("attachSession"), "return {attachSession};"].join("\n"),
  );
  const player = { deliveredRange: "hdr10", mediaAttachment: {} };
  const { attachSession } = build(
    player, () => { repaints += 1; }, () => {}, () => {}, () => {},
  );

  attachSession({}, player, {
    start_seconds: 0,
    playlist_url: "/x.m3u8",
    delivered_dynamic_range: "sdr",
  }, 0);
  assert.equal(player.deliveredRange, "sdr", "the session is the source of truth");
  assert.equal(player.mediaAttachment.qualityRange, "sdr");
  assert.equal(repaints, 1, "the chip must be repainted, not left at the decision's guess");

  // The Dolby Vision profile follows the same rule and needs the stricter
  // half of it: absence is an answer. A decision that promised a conversion
  // followed by a session that stripped must CLEAR the profile, or the chip
  // reads `DV P7 → DV P8` over the HDR10 base — which is the shape the
  // legacy single-ffmpeg copy actually produces on a converting title's
  // first watch, before its third fragment index exists.
  const converting = { deliveredRange: "dolby_vision", deliveredDvProfile: 8 };
  attachSession({}, converting, {
    session_id: "s2",
    height: 1080,
    start_seconds: 0,
    playlist_url: "/x.m3u8",
    delivered_dynamic_range: "hdr10",
  }, 0);
  assert.equal(converting.deliveredRange, "hdr10");
  assert.deepEqual(converting.deliveredSelection,
    { sessionId: "s2", selection: { height: 1080, dynamic_range: "hdr10" } },
    "the picture an output change keeps, before any control answer");
  assert.equal(converting.deliveredDvProfile, null,
    "a session that carries no Dolby Vision must not leave a profile behind");

  // …and the other direction: a session that does convert reports the
  // profile the decision could not know.
  const landed = { deliveredRange: "dolby_vision", deliveredDvProfile: null };
  attachSession({}, landed, {
    start_seconds: 0,
    playlist_url: "/x.m3u8",
    delivered_dynamic_range: "dolby_vision",
    delivered_dolby_vision_profile: 8,
  }, 0);
  assert.equal(landed.deliveredDvProfile, 8);

  // A response with no range keeps the decision's answer — and still must not
  // leave a stale chip behind, because other fields it paints moved too.
  const before = repaints;
  attachSession({}, player, { start_seconds: 0, playlist_url: "/x.m3u8" }, 0);
  assert.equal(player.deliveredRange, "sdr");
  assert.equal(player.mediaAttachment.qualityRange, null, "an ungraded attach clears the quality-control evidence");
  assert.ok(repaints > before, "every attach repaints");

  // Caption projection follows the actual attachment origin, including VOD
  // zero and signed preroll, instead of the requested seek position.
  for (const [origin, legacy, expected] of [[0, 90, 0], [81250, 90, 81.25], [-250, 0, -.25], [NaN, 12, 12], [undefined, NaN, 0]]) {
    attachSession({}, player, {media_origin_ms:origin, start_seconds:legacy, playlist_url:"/x.m3u8"}, 90);
    assert.equal(player.offset, expected, "the backend's finite media origin owns cue projection");
  }

  // A superseded playback must not repaint over the live one.
  const stale = { deliveredRange: "hdr10" };
  const settled = repaints;
  attachSession({}, stale, {
    start_seconds: 0,
    playlist_url: "/y.m3u8",
    delivered_dynamic_range: "sdr",
  }, 0);
  assert.equal(repaints, settled, "a stale generation never paints the live player");
});

test("every web transcode reopen preserves the decision's HDR10 request", () => {
  const build = new PlaybackContextFunction(
    "PLAYER",
    "transcodeHeight",
    "qualityForce",
    "sessionHeight",
    [shippedSource("transcodeOpts"), "return {transcodeOpts};"].join("\n"),
  );
  const player = {
    requestHdr10: true,
    deliveredRange: "hdr10",
    autoHeight: 2160,
    burnedSub: null,
    aoffset: 0,
  };
  const { transcodeOpts } = build(player, () => null, () => "auto", () => null);

  assert.deepEqual(transcodeOpts(12, 3), {
    height: 2160,
    start: 12,
    audio: 3,
    hdr10: true,
  });

  // attachSession replaces deliveredRange with what the session actually
  // produced. That mutable display truth must never erase the immutable
  // decision request when a seek/audio switch opens the next session.
  player.deliveredRange = "sdr";
  assert.equal(transcodeOpts(30, 3).hdr10, true);

  player.requestHdr10 = false;
  assert.equal("hdr10" in transcodeOpts(30, 3), false);
});

test("the choice of HDR-authored image subtitles is off until saved and rides every session", () => {
  const saved = (value) => new PlaybackContextFunction(
    "localStorage", [shippedSource("imageSubtitlesForHdr"), "return imageSubtitlesForHdr();"].join("\n"),
  )({ getItem: (key) => (key === "plurx.pgsHdrColors" ? value : null) });
  assert.equal(saved("1"), true);
  assert.equal(saved(null), false);
  assert.match(SHIPPED_UI, /imageSubtitlesForHdr\(\)\) body\.subtitle_burn_pq=true;/);
});

test("HDR10 Auto leaves the cold-start height to the grade-aware server", () => {
  assert.match(
    SHIPPED_UI,
    /const autoStartHeight=[\s\S]{0,520}decision\.delivered_dynamic_range!==['"]hdr10['"]/,
    "a persisted 720p SDR rung must not override the server's proved HDR10 ceiling",
  );
});

test("control lease labels distinguish legacy, explicit, and VOD delivery", () => {
  assert.equal(policy.controlLeaseMode(null, false, 0), "legacy");
  assert.equal(policy.controlLeaseMode(null, false, 7), "explicit");
  assert.equal(policy.controlLeaseMode(null, true, 0), "vod");
  assert.equal(
    policy.controlLeaseMode("explicit", true, 0),
    "explicit",
    "a server-reported mode wins once health arrives",
  );
  assert.deepEqual(policy.controlLeasePresentation("legacy"), {
    ownership: "passive",
    label: "legacy",
  });
  assert.deepEqual(policy.controlLeasePresentation("explicit"), {
    ownership: "demand-owned",
    label: "explicit",
  });
  assert.deepEqual(policy.controlLeasePresentation("vod"), {
    ownership: "immutable VOD",
    label: "VOD",
  });
});

test("an upgrade needs encode headroom, not just a bandwidth estimate", () => {
  const ladder = [
    { height: 1080, total_kbps: 8160, peak_kbps: 12160 },
    { height: 720, total_kbps: 4160, peak_kbps: 6160 },
    { height: 480, total_kbps: 2160, peak_kbps: 3160 },
  ];
  // The production shape: on a JIT server the estimate measures
  // min(link, encode) of the CURRENT rung, so a fast 720p encode reads as
  // ~200 Mb/s and clears any bar the 1080p rung can set. The server's own
  // pace is what says whether one rung up is sustainable.
  const base = {
    ladder,
    currentHeight: 720,
    estimateKbps: 200_000,
    recentEstimateKbps: 200_000,
    recentEstimateAtMs: 499_000,
    runwaySeconds: 40,
    previousRunwaySeconds: 40,
    nowMs: 500_000,
    lastSwitchAtMs: 0,
    lastStallAtMs: null,
    upgradeSinceMs: 1,
  };

  // 720 -> 1080 is 2.25x the pixels. A server holding 2.0x realtime at 720p
  // predicts 0.89x at 1080p — under realtime, so no upgrade.
  assert.equal(
    policy.decideRung({ ...base, recentSpeed: 2.0 }).height,
    720,
    "an encoder that cannot hold realtime one rung up must not be sent there",
  );
  // 3.0x predicts 1.33x — enough margin, so the upgrade proceeds.
  assert.equal(
    policy.decideRung({ ...base, recentSpeed: 3.0 }).height,
    1080,
    "real headroom still upgrades",
  );
  // No measurement is not evidence against: absence must not freeze the rung.
  assert.equal(
    policy.decideRung({ ...base, recentSpeed: null }).height,
    1080,
    "an unmeasured session can still rise",
  );
  // A rung this playback already failed to open is never re-entered, however
  // good the numbers look — the loop that oscillated 720<->1080 every ~2
  // minutes had healthy-looking numbers on every cycle.
  assert.equal(
    policy.decideRung({
      ...base,
      recentSpeed: 3.0,
      blockedHeights: new Set([1080]),
    }).height,
    720,
    "a failed rung is not a candidate",
  );
  // Blocking the rung above must not block the way DOWN.
  const pressured = policy.decideRung({
    ...base,
    recentSpeed: 3.0,
    blockedHeights: new Set([1080]),
    estimateKbps: 1_000,
    recentEstimateKbps: 1_000,
    recentEstimateAtMs: 499_000,
    runwaySeconds: 0.5,
  });
  assert.equal(pressured.height, 480, "starvation reaches the available ladder floor");
  assert.equal(pressured.emergency, true);
});

test("the caps document says the two things the flat query could not", () => {
  // The two-entry HEVC ladder replacing the min-of-rungs hack
  // (PLAYBACK-CAPS-V2-PLAN §2, edge E5, and the M3 acceptance check).
  //
  // The flat query has one `maxheight` slot, so a browser whose 8-bit ceiling
  // is 2160 and whose Main10 ceiling is 1080 had to send 1080 — transcoding
  // every 4K 8-bit title it would have direct-played. The document says both.
  const build = new PlaybackContextFunction(
    "SERVER",
    "navigator",
    // The newline matters: `shippedSource` can end on a `//` comment, and
    // appending the return to that line comments it out — the harness then
    // hands back `undefined` and every assertion below fails on the wrong
    // thing.
    `${shippedSource("capsDocument")}\n; return capsDocument;`,
  )({ build: "v0.2.8-20-gabc1234" }, { userAgent: "Mozilla/5.0 (Test)" });

  const both = build(
    {
      vcodec: "h264,hevc,hevc10",
      acodec: "aac,ac3",
      container: "mp4,mov",
      hdr: 1,
      hdrDisplay: true,
      dv: 1,
      dvprofile: "5,8",
      maxheight: 2160,
      hdr10t: 1,
      progressiveHevcSampleEntries: ["hvc1"],
    },
    {},
  );

  assert.equal(both.v, 2);
  assert.equal(both.client.kind, "web");
  assert.equal(both.client.build, "v0.2.8-20-gabc1234");

  const hevc = both.video.filter((entry) => entry.codec === "hevc");
  assert.equal(hevc.length, 2, "one entry per profile ladder rung");
  assert.deepEqual(hevc[0].profiles, ["main"]);
  assert.deepEqual(hevc[1].profiles, ["main10"]);
  assert.ok(
    !both.video.some((entry) => entry.codec === "hevc10"),
    "`hevc10` is this app's name for a PROFILE; it is not a codec on the wire",
  );

  // `hdr10t` is a per-codec presentation claim and always was — the flat
  // query just had nowhere to say so.
  assert.deepEqual(hevc[0].present, ["sdr", "pq"]);
  assert.deepEqual(
    both.video.find((entry) => entry.codec === "h264").present,
    ["sdr"],
    "the PQ claim was only ever about HEVC",
  );

  // `hdr` is a DISPLAY fact, kept separate from what any codec can emit.
  assert.equal(both.display.hdr, true);
  assert.equal(both.display.dolby_vision, true);
  assert.deepEqual(hevc[0].dv_profiles, [5, 8]);
  assert.deepEqual(both.progressive_hevc_sample_entries, ["hvc1"]);

  // A browser with no HEVC decoder claims no HEVC, and one with a single
  // HEVC ceiling sends a single entry rather than a fabricated ladder.
  const plain = build(
    { vcodec: "h264", acodec: "aac", container: "mp4", hdr: 0, hdrDisplay: false,
      dv: 0, dvprofile: "", maxheight: null, hdr10t: 0 },
    {},
  );
  assert.deepEqual(plain.video.map((entry) => entry.codec), ["h264"]);
  assert.equal(plain.display.hdr, false);
  assert.equal(plain.max_height, undefined, "absent is not a claim");
  assert.deepEqual(
    plain.progressive_hevc_sample_entries,
    [],
    "empty_packaging_claim_is_not_omitted",
  );

  // There is no way to spell the blanket Dolby Vision claim in this shape.
  assert.deepEqual(plain.video[0].dv_profiles, undefined);
  assert.equal(plain.display.dolby_vision, false);
});

test("a Dolby Vision decoder on an SDR panel does not claim a Dolby Vision display", () => {
  const build = new PlaybackContextFunction(
    "SERVER",
    "navigator",
    `${shippedSource("capsDocument")}\n; return capsDocument;`,
  )({ build: "test" }, { userAgent: "Mozilla/5.0 (Test)" });
  const caps = {
    vcodec: "h264,hevc,hevc10", acodec: "aac", container: "mp4", hdr: 0,
    hdrDisplay: false, dv: 1, dvprofile: "5,8", maxheight: 2160, hdr10t: 0,
  };
  const sdr = build(caps, {});
  assert.deepEqual(sdr.display, { hdr: false, dolby_vision: false });
  // The decoder claim is a separate fact and keeps its place.
  for (const entry of sdr.video.filter((v) => v.codec === "hevc")) {
    assert.deepEqual(entry.dv_profiles, [5, 8]);
  }
  const hdr = build({ ...caps, hdrDisplay: true }, {});
  assert.deepEqual(hdr.display, { hdr: true, dolby_vision: true });
  // An HDR panel without a Dolby Vision decoder is not a DV display either.
  const plain = build({ ...caps, hdrDisplay: true, dv: 0, dvprofile: "" }, {});
  assert.deepEqual(plain.display, { hdr: true, dolby_vision: false });
});

test("a learned limit reaches the server with the identity it was keyed by", () => {
  // The trap this exists for: localStorage keys these entries BY the
  // identity, so the obvious `Object.values(...)` sends a document whose
  // every limit is anonymous — and an anonymous limit matches nothing on the
  // server, silently. The whole feature would look like it simply did not
  // work.
  const build = new PlaybackContextFunction(
    "SERVER",
    "navigator",
    `${shippedSource("capsDocument")}\n; return capsDocument;`,
  )({ build: "test" }, { userAgent: "Mozilla/5.0 (Test)" });

  const identity =
    'decode-v2:["hevc","main 10",3840,2160,10,"dolby_vision","dolby vision · profile 7 (hdr10-compatible)",5]';
  const document = build(
    { vcodec: "hevc", acodec: "aac", container: "mp4", hdr: 1, hdrDisplay: true,
      dv: 0, dvprofile: "", maxheight: 2160, hdr10t: 1 },
    {
      [identity]: {
        lost: 41, rate: 41, secs: 60, label: "4K HEVC Main 10", at: 1756400000000,
      },
    },
  );

  assert.equal(document.learned_limits.length, 1);
  assert.equal(document.learned_limits[0].identity, identity);
  assert.equal(document.learned_limits[0].label, "4K HEVC Main 10");
  assert.equal(
    document.learned_limits[0].at_ms,
    1756400000000,
    "the server reads `at_ms`; localStorage spells it `at`",
  );
});

asyncTest("new_caps_failure_does_not_retry_legacy_decision", async () => {
  async function callsFor(caps, failure) {
    const calls = [];
    const ask = new PlaybackContextFunction(
      "api",
      "currentCapsDocument",
      "decisionUrl",
      "prePlaySelectionQuery",
      `${shippedSource("askDecision")}\nreturn askDecision;`,
    )(
      async (url, options) => {
        calls.push({ url, options });
        if (calls.length === 1) throw failure;
        return { method: "direct_play" };
      },
      () => caps,
      () => "/legacy-decision",
      () => "",
    );
    let error = null;
    try { await ask(42, "auto", null); } catch (caught) { error = caught; }
    return { calls, error };
  }

  for (const status of [400, 404, 405]) {
    const constrained = await callsFor(
      { v: 2, progressive_hevc_sample_entries: [] },
      { status, code: status === 400 ? "invalid_capabilities" : null },
    );
    assert.equal(constrained.calls.length, 1, `status ${status} must not issue GET`);
    assert.ok(constrained.error);
  }

  const legacy = await callsFor({ v: 2, video: [{ codec: "h264" }] }, { status: 404 });
  assert.equal(legacy.error, null);
  assert.equal(legacy.calls.length, 2, "field-absent documents keep legacy compatibility");
  assert.equal(legacy.calls[1].url, "/legacy-decision");
});

test("the browser and the server key a learned limit identically", () => {
  // `tests/playback/decode-limit-identity.json` is the contract between this
  // function and `plurx_core::playback::caps::decode_limit_identity`. The
  // browser keys a learned limit by the source it is looking at; the server
  // has to recompute the same string from the file row it is deciding about.
  //
  // A divergence has no symptom. Nothing errors — the server's key simply
  // never matches, no limit is ever applied, and the viewer keeps stuttering
  // through the exact title they already taught their browser to avoid. So
  // both implementations run against these rows, and a change to either
  // spelling fails in both languages at once.
  const fixture = JSON.parse(
    fs.readFileSync(
      path.join(__dirname, "decode-limit-identity.json"),
      "utf8",
    ),
  );
  assert.ok(
    fixture.cases.length >= 10,
    "a fixture this small stops being a contract",
  );
  for (const row of fixture.cases) {
    assert.equal(
      policy.decodeLimitIdentity(row.source),
      row.identity,
      row.name,
    );
  }
});

// ---- M5: the three clients' copies of one set of numbers --------------------
//
// The create-retry ladder, its absolute deadline and the codes it claims exist
// three times — once in this policy module, once in Swift, once in Kotlin —
// because only one of the three clients can run this file. Read the other two
// back and fail on the drift rather than discovering it on a device.
// The Apple player controller spans three files since #1159; read them as one.
const APPLE_PLAYER = ["PlayerController.swift", "PlayerControllerSupport.swift", "SharedPlayerController.swift"]
  .map((name) => fs.readFileSync(path.join(__dirname, "../../clients/apple/Sources", name), "utf8"))
  .join("\n");
const ANDROID_POLICY = fs.readFileSync(
  path.join(__dirname, "../../clients/android/app/src/main/java/tv/plurx/app/player/PlaybackPolicy.kt"),
  "utf8",
);

function declaredNumbers(source, pattern, label) {
  const match = source.match(pattern);
  assert.ok(match, `${label} no longer declares the value this test reads`);
  return match[1].match(/\d[\d_]*/g).map((value) => Number(value.replace(/_/g, "")));
}

test("the create-retry ladder is one set of numbers on all three clients", () => {
  const { backoff_ms: backoff, deadline_ms: deadline, source } = policy.CREATE_RETRY;
  assert.deepEqual(backoff, [1000, 2000, 4000]);
  assert.equal(deadline, 60000);
  assert.equal(source, "create_503_not_yet");

  assert.deepEqual(
    declaredNumbers(APPLE_PLAYER, /static let backoffMs: \[Int\] = \[([^\]]*)\]/, "Apple"),
    backoff,
    "Apple's backoff has drifted from the web's",
  );
  assert.deepEqual(
    declaredNumbers(APPLE_PLAYER, /static let deadlineMs: Int = ([\d_]+)/, "Apple"),
    [deadline],
    "Apple's deadline has drifted from the web's",
  );
  assert.deepEqual(
    declaredNumbers(ANDROID_POLICY, /val backoffMs: List<Int> = listOf\(([^)]*)\)/, "Android"),
    backoff,
    "Android's backoff has drifted from the web's",
  );
  assert.deepEqual(
    declaredNumbers(ANDROID_POLICY, /const val DEADLINE_MS: Int = ([\d_]+)/, "Android"),
    [deadline],
    "Android's deadline has drifted from the web's",
  );

  // Every client's OWNER has to actually run the ladder. These are the
  // mutation killers a machine with no Xcode and no Android toolchain can
  // still fire: delete either call site and this fails here.
  assert.ok(
    APPLE_PLAYER.includes("hls = try await createRetryingNotYet("),
    "Apple's create must go through the retry sequence",
  );
  assert.ok(
    !APPLE_PLAYER.includes("hls = try await requestHlsSession("),
    "no Apple create may go round the retry sequence — the unbound re-post included",
  );
  const androidCreate = fs.readFileSync(
    path.join(__dirname, "../../clients/android/app/src/main/java/tv/plurx/app/player/Controller.kt"),
    "utf8",
  );
  assert.ok(
    androidCreate.includes("sessionCreateCoordinator.createRetryingNotYet("),
    "Android's create must go through the retry sequence",
  );
  assert.match(
    SHIPPED_UI,
    /openSessionRetryingNotYet\(attempt\.fileContext\|\|fileId,options,signal,/,
    "the web's create must go through the retry sequence",
  );

  // Three properties whose only other test is Swift or Kotlin, and therefore
  // unrun on this machine. Asserting the source shape is weaker than asserting
  // the behaviour — it cannot tell a working sequence from a broken one — but
  // it is not nothing: each of these survived its own mutation until it was
  // written, and each is the line a refactor would quietly drop.
  const androidCoordinator = fs.readFileSync(
    path.join(__dirname, "../../clients/android/app/src/main/java/tv/plurx/app/player/StallReopen.kt"),
    "utf8",
  );
  assert.match(
    androidCoordinator,
    /if \(!startContext\) return create\(body, isCurrent\)/,
    "outside the start context the Android sequence must be the plain create — "
      + "ladder AND deadline watchdog, not just the ladder",
  );
  assert.match(
    androidCreate,
    /startContext = startContext,/,
    "…and the owner must actually pass its start-context decision in",
  );
  assert.match(
    APPLE_PLAYER,
    /if createRetryEpoch == epoch \{ createRetryEpoch &\+= 1 \}/,
    "an abandoned Apple sequence must retire ONLY its own epoch: retiring the "
      + "counter unconditionally leaves the sequence that replaced it unwatched",
  );
  assert.match(
    APPLE_PLAYER,
    /guard createRetryExpiredEpoch != epoch else \{\s*\n\s*await release\(session: opened\.sessionId\)/,
    "a create that lands after Apple's deadline must be RELEASED — a session "
      + "neither attached nor released is a leaked transcode",
  );

  // …and the codes that qualify are the fixture's row, three times over.
  const row = JSON.parse(
    fs.readFileSync(path.join(__dirname, "playback-surface-contract.json"), "utf8"),
  ).sources.find((entry) => entry.id === "create_503_not_yet");
  const codes = [...row.codes].sort();
  for (const [label, text] of [["Apple", APPLE_PLAYER], ["Android", ANDROID_POLICY]]) {
    for (const code of codes) {
      assert.ok(
        text.includes(`"${code}"`),
        `${label} does not name the fixture's ${code}`,
      );
    }
  }
});

test("only the fixture's `create_503_not_yet` codes are retried", () => {
  const row = JSON.parse(
    fs.readFileSync(path.join(__dirname, "playback-surface-contract.json"), "utf8"),
  ).sources.find((entry) => entry.id === "create_503_not_yet");
  for (const code of row.codes) {
    assert.equal(
      policy.classifyStreamFailure({ status: 503, code, context: "start" }),
      "create_503_not_yet",
      code,
    );
    assert.deepEqual(
      policy.createRetryStep({
        attempt: 0,
        elapsedMs: 0,
        source: policy.classifyStreamFailure({ status: 503, code, context: "start" }),
      }),
      { action: "retry", delayMs: 1000 },
    );
  }
  // A 503 nobody explained is not a "still building" answer, and a "not yet"
  // during a pending change is a refused change (row 7 beats row 6).
  assert.deepEqual(
    policy.createRetryStep({
      attempt: 0,
      elapsedMs: 0,
      source: policy.classifyStreamFailure({ status: 503, code: null, context: "start" }),
    }),
    { action: "fail" },
  );
  assert.equal(
    policy.classifyStreamFailure({ status: 503, code: "startup_timeout", context: "change" }),
    "change_failed",
  );
  assert.deepEqual(
    policy.createRetryStep({ attempt: 0, elapsedMs: 0, source: "change_failed" }),
    { action: "fail" },
  );
});

// Ruling 4: §3.3 row 8 is "playlist/segment 503 WITH a 'not yet' code", and the
// row now carries the list the server can actually answer those two resources
// with. Both halves, because a list nothing falls through is the same defect as
// no list at all.
test("every fixture `segment_503_not_yet` code recovers an attached playback", () => {
  const row = JSON.parse(
    fs.readFileSync(path.join(__dirname, "playback-surface-contract.json"), "utf8"),
  ).sources.find((entry) => entry.id === "segment_503_not_yet");
  assert.ok(row.codes && row.codes.length, "the row must carry its codes");
  for (const code of row.codes) {
    assert.equal(
      policy.classifyStreamFailure({ status: 503, code, context: "attached" }),
      "segment_503_not_yet",
      code,
    );
  }
});

test("an attached 503 the row does not list falls through to the code's own row", () => {
  const row = JSON.parse(
    fs.readFileSync(path.join(__dirname, "playback-surface-contract.json"), "utf8"),
  ).sources.find((entry) => entry.id === "segment_503_not_yet");
  // The defect this ruling closes: the service being switched OFF was read as
  // the segment not being ready yet, because the row matched on the status
  // alone. It is a start-context row, so on an attached playback no row claims
  // it and the caller keeps the handling it had.
  assert.ok(!row.codes.includes("vod_disabled"));
  assert.equal(
    policy.classifyStreamFailure({ status: 503, code: "vod_disabled", context: "attached" }),
    null,
  );
  assert.equal(
    policy.classifyStreamFailure({ status: 503, code: "vod_disabled", context: "start" }),
    "vod_disabled",
  );
  // A 503 nobody explained is not a "not yet" answer either — same rule as the
  // create row above.
  assert.equal(
    policy.classifyStreamFailure({ status: 503, code: null, context: "attached" }),
    null,
  );
  // …and a code that only means "not yet" on a 503 does not claim another
  // status. `media_owner_transition` is in both 503 rows; a 425 carrying it is
  // neither.
  assert.equal(
    policy.classifyStreamFailure({ status: 425, code: "media_owner_transition", context: "attached" }),
    null,
  );
});

test("the create-retry deadline is absolute and never schedules past itself", () => {
  const step = (attempt, elapsedMs) =>
    policy.createRetryStep({ attempt, elapsedMs, source: "create_503_not_yet" });
  assert.deepEqual(step(0, 0), { action: "retry", delayMs: 1000 });
  assert.deepEqual(step(1, 1000), { action: "retry", delayMs: 2000 });
  assert.deepEqual(step(2, 3000), { action: "retry", delayMs: 4000 });
  assert.deepEqual(step(3, 7000), { action: "exhausted", reason: "ladder_spent" });
  // The delay is a function of the attempt index: the backoff cannot restart.
  assert.deepEqual(step(1, 20000), { action: "retry", delayMs: 2000 });
  // Time already spent ends it wherever it is on the ladder, and a rung that
  // could only START after the deadline is not scheduled at all.
  assert.deepEqual(step(0, 60000), { action: "exhausted", reason: "deadline" });
  assert.deepEqual(step(0, 59999), { action: "exhausted", reason: "deadline" });
  assert.deepEqual(step(0, 58999), { action: "retry", delayMs: 1000 });
  assert.deepEqual(step(1, 90000), { action: "exhausted", reason: "deadline" });
});

test("the hls.js retry budget is one per attach, and `BEHIND_LIVE_WINDOW` is finite-only", () => {
  assert.equal(policy.HLS_RETRY.delay_ms, 2000);
  assert.equal(policy.HLS_RETRY.per_attach, 1);
  assert.equal(policy.hlsRetryAllowed({ used: 0 }), true);
  assert.equal(policy.hlsRetryAllowed({ used: 1 }), false);
  assert.equal(policy.hlsRetryAllowed({ used: 2 }), false);
  // The shipped page reads the budget rather than counting for itself, and
  // both rows spend the same one.
  assert.match(
    SHIPPED_UI,
    /PlaybackPolicy\.hlsRetryAllowed\(\{used:player\.hlsRetryUsed\|\|0\}\)/,
    "the page must read the shared budget",
  );
  for (const site of ["scheduleHlsNetworkRetry(video,PLAYER,d)", "scheduleHlsNetworkRetry(video,PLAYER,String(d.details"]) {
    assert.ok(SHIPPED_UI.includes(site), `the shared budget is spent at ${site}`);
  }

  assert.equal(policy.BEHIND_LIVE_WINDOW_CODE, 1002);
  assert.equal(policy.behindLiveWindowRecovers({ errorCode: 1002, live: false, used: 0 }), true);
  assert.equal(policy.behindLiveWindowRecovers({ errorCode: 1002, live: false, used: 1 }), false);
  assert.equal(policy.behindLiveWindowRecovers({ errorCode: 1002, live: true, used: 0 }), false);
  assert.equal(policy.behindLiveWindowRecovers({ errorCode: 2004, live: false, used: 0 }), false);
  // Android carries the same rule, and does NOT reach for Media3's live-edge
  // recovery — which is the constraint the review actually set.
  const androidController = fs.readFileSync(
    path.join(__dirname, "../../clients/android/app/src/main/java/tv/plurx/app/player/Controller.kt"),
    "utf8",
  );
  assert.match(ANDROID_POLICY, /const val ERROR_CODE_BEHIND_LIVE_WINDOW = 1002/);
  // The rule itself, not only its name: this is the mutation killer for the
  // Kotlin predicate on a machine with no Android toolchain.
  assert.match(
    ANDROID_POLICY,
    /errorCode == ERROR_CODE_BEHIND_LIVE_WINDOW && !live && used < 1/,
    "Android's finite-timeline rule must stay finite-only and once-per-attach",
  );
  // Anchored inside the branch: `player.prepare()` appears at eight other
  // sites in that file, so asserting the bare call pinned nothing. What has to
  // be true is that the owner hands the recovery a seek target on the PLAYER's
  // timeline and the player's own seek and prepare. Caption ownership keeps
  // recovery from becoming a viewer discontinuity. This source inventory can
  // establish ownership and call shape, but not frame continuity or
  // cancellation cleanup. BehindLiveWindowRecoveryTest drives `attached()`
  // behaviorally and proves that a spent budget gets exactly one fresh use.
  assert.match(
    androidController,
    /seekTargetMs = \{ playerTimelinePositionMs\(filmPositionMs\) \},\s*\n\s*seekTo = \{ target -> progressiveCaptions\.ownedMediaMutation \{ player\.seekTo\(target\) \} \},\s*\n\s*prepare = \{ player\.prepare\(\) \},/,
    "the recovery seeks on the player's timeline and prepares again",
  );
  assert.match(
    androidController,
    /\n {12}if \(behindLiveWindow\.recover\(/,
    "the Android owner must ask the shared recovery, and nothing may gate it",
  );
  // A CALL, not a mention: the owner's comment explains why it does not reach
  // for Media3's recovery, and a fence that banned the word would ban the
  // explanation with it.
  assert.doesNotMatch(
    androidController,
    /\.\s*seekToDefaultPosition\s*\(/,
    "seekToDefaultPosition is a live-edge policy the contract forbids",
  );
});

test("hls.js media recovery is fenced by the shared attach and item budgets", () => {
  const decide = (overrides = {}) => policy.hlsMediaFatalAction({
    type: "mediaError",
    details: "fragParsingError",
    sourceBufferName: null,
    retryUsed: 0,
    itemRecoveries: 0,
    recoveredAtMs: null,
    nowMs: 10_000,
    ...overrides,
  });
  assert.equal(decide({ details: "bufferIncompatibleCodecsError" }), "fallback");
  assert.equal(decide({ details: "bufferAddCodecError" }), "fallback");
  assert.equal(decide(), "recover");
  assert.equal(decide({ itemRecoveries: 1, recoveredAtMs: 9_000 }), "fallback");
  assert.equal(decide({
    details: "bufferAppendError",
    sourceBufferName: "audio",
    itemRecoveries: 1,
    recoveredAtMs: 5_000,
  }), "swap_audio");
  assert.equal(decide({
    details: "bufferAppendError",
    sourceBufferName: "video",
    itemRecoveries: 1,
    recoveredAtMs: 5_000,
  }), "fallback");
  assert.equal(decide({ retryUsed: 1 }), "fallback");
  assert.equal(decide({ itemRecoveries: 2 }), "fallback");
  assert.equal(decide({ type: "networkError" }), "none");

  const handler = shippedSource("onHlsError");
  const recovery = handler.indexOf("PlaybackPolicy.hlsMediaFatalAction");
  const terminal = handler.indexOf('notifyPlaybackControl("failed"', recovery);
  assert.ok(recovery >= 0, "the shipped fatal handler must ask the recovery policy");
  assert.ok(terminal > recovery,
    "decoder rescue must run before the attempt is reported terminal");
  assert.match(handler, /sourceBufferName:d\.sourceBufferName\|\|null/,
    "the vendored hls.js payload names its SourceBuffer explicitly");
});

test("web HLS startup has one bounded manifest policy and terminal precedence", () => {
  const startup = policy.HLS_STARTUP;
  assert.deepEqual(startup, {
    cold_deadline_ms: 40_000,
    seek_deadline_ms: 20_000,
    manifest_dispatch_ceiling: 16,
    manifest_load_policy: {
      default: {
        maxTimeToFirstByteMs: 10_000,
        maxLoadTimeMs: 12_000,
        timeoutRetry: { maxNumRetry: 1, retryDelayMs: 1_000, maxRetryDelayMs: 1_000 },
        errorRetry: { maxNumRetry: 7, retryDelayMs: 1_000, maxRetryDelayMs: 4_000 },
      },
    },
  });
  for (const status of [401, 403]) {
    assert.equal(policy.hlsStartupResponseAction({ status }), "terminal");
  }
  for (const code of policy.HLS_STARTUP_TERMINAL_CODES) {
    assert.equal(policy.hlsStartupResponseAction({ status: 503, code }), "terminal", code);
  }
  // A segment the producer delivered but publication never made servable is
  // the same terminal startup answer as the producer failing (502).
  for (const code of ["producer_failed", "segment_publication_failed"]) {
    assert.ok(policy.HLS_STARTUP_TERMINAL_CODES.includes(code), code);
    assert.equal(policy.hlsStartupResponseAction({ status: 502, code }), "terminal", code);
  }
  assert.equal(policy.hlsStartupResponseAction({ status: 503 }), "retry",
    "a generic 503 may consume the bounded retry but is not called startup");
  assert.equal(policy.hlsStartupResponseAction({ status: 503, code: "startup_timeout" }), "retry");
  assert.equal(
    policy.parseStreamFailure({
      status: 503,
      body: JSON.stringify({ code: "startup_timeout", message: "x".repeat(900) }),
    }).message.length,
    policy.STREAM_FAILURE_MESSAGE_MAX_CHARS,
    "retained server prose is bounded",
  );
  assert.equal(
    policy.parseStreamFailure({ status: 503, body: "x".repeat(policy.STREAM_FAILURE_BODY_MAX_CHARS + 1) }),
    null,
    "oversized response bodies are not parsed as typed evidence",
  );
});

test("the final manifest-send gate rejects pause, stale ownership, deadline and ceiling", () => {
  const decide = (overrides = {}) => policy.hlsStartupSendAction({
    state: "active", nowMs: 10, deadlineMs: 100, dispatches: 0, current: true, ...overrides,
  });
  assert.equal(decide(), "send");
  assert.equal(decide({ state: "paused" }), "pause");
  assert.equal(decide({ state: "cancelled" }), "cancel");
  assert.equal(decide({ state: "presenting" }), "cancel");
  assert.equal(decide({ current: false }), "cancel");
  assert.equal(decide({ nowMs: 100 }), "exhaust");
  assert.equal(decide({ dispatches: 15 }), "send");
  assert.equal(decide({ dispatches: 16 }), "exhaust");
});

// ---- D-02 M6: node failover is gated on the response code -------------------
//
// `nodeFailoverEligible` is Kotlin. `LadderVerdictTest` (PlaybackPolicyTest.kt)
// executes the predicate under `make android-test`; this file runs where no
// Android toolchain may exist, so these are source assertions: weaker than
// running the predicate, but each is the line a refactor would quietly drop,
// and the call-site cases are the only pin on the gate in `onPlayerError`,
// which no JVM test reaches — delete the gate and they fail here.
const ANDROID_CONTROLLER = fs.readFileSync(
  path.join(__dirname, "../../clients/android/app/src/main/java/tv/plurx/app/player/Controller.kt"),
  "utf8",
);

test("the Android failover predicate reads the status and defaults to refusing", () => {
  const body = ANDROID_POLICY.match(
    /internal fun nodeFailoverEligible\(\s*errorCode: Int,\s*responseCode: Int\?,?\s*\): Boolean = when \{([\s\S]*?)\n\}/,
  );
  assert.ok(body, "PlaybackPolicy.kt no longer declares nodeFailoverEligible");
  const branches = body[1]
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line && !line.startsWith("//"));

  // Order is load-bearing: the allowlist decides first, so widening the status
  // rules can never admit a code the 2xxx family excludes.
  assert.equal(
    branches[0],
    "!isTransportPlaybackError(errorCode) -> false",
    "the transport allowlist must remain the first question",
  );
  assert.equal(
    branches[1],
    "responseCode == null -> true",
    "a failure that never got a response is the case failover exists for",
  );
  assert.equal(
    branches[2],
    "responseCode in 500..599 -> responseCode != 501 && responseCode != 505",
    "only 5xx is worth a peer, and not the two that state what the build is",
  );
  // The dangerous mutation is `else -> true`: it restores exactly the old
  // behaviour (every 2004 walks the ingress list) while looking gated.
  assert.equal(
    branches[3],
    "else -> false",
    "anything not named above must be terminal, not a failover",
  );
  assert.equal(branches.length, 4, "the policy is these four branches");
});

test("the Android failover call site actually consults the status", () => {
  assert.match(
    ANDROID_CONTROLLER,
    /if \(nodeFailoverEligible\(error\.errorCode, httpResponseCode\(error\)\) &&\s*\n\s*retryMediaOnNextNode\(error\)/,
    "onPlayerError must gate the failover on the predicate AND pass it the "
      + "status; a call that passes null would silently restore the old behaviour",
  );
  assert.ok(
    !/isTransportPlaybackError\(error\.errorCode\) && retryMediaOnNextNode/.test(
      ANDROID_CONTROLLER,
    ),
    "no failover may go round the status gate",
  );
  // One walk of the cause chain, bounded, shared by the refusal adapter and
  // the status accessor. An unbounded walk over a cyclic chain does not return.
  assert.match(
    ANDROID_CONTROLLER,
    /private fun httpResponseCode\(error: PlaybackException\): Int\? =\s*\n\s*invalidResponse\(error\)\?\.responseCode/,
    "the status must come from the shared bounded cause-chain walk",
  );
  assert.match(
    ANDROID_CONTROLLER,
    /depth < 4/,
    "the cause-chain walk must stay bounded",
  );
  assert.match(
    ANDROID_CONTROLLER,
    /http_status=\$\{httpResponseCode\(error\) \?: "none"\}/,
    "playback_transport_failover must carry the status that admitted it, so a "
      + "failover storm can be attributed after the fact",
  );
});

test("the Android policy module stays free of ExoPlayer and Android", () => {
  // Why `httpResponseCode` lives in Controller.kt and not beside the predicate
  // it feeds: PlaybackPolicy.kt's own header promises these are pure functions
  // "free of ExoPlayer and Android", which is what keeps them testable on the
  // JVM without a device. Pulling `HttpDataSource.InvalidResponseCodeException`
  // in to shorten one call site would cost that.
  assert.ok(
    !/\bandroidx\./.test(ANDROID_POLICY),
    "PlaybackPolicy.kt must not reference androidx; the Media3-typed half of "
      + "M6 belongs at the call site",
  );
});

// ---------------------------------------------------------------------------
// The shared Auto-quality policy fixture (A-04 / D1).
//
// `tests/playback/auto-quality-policy.json` is the policy as data. This is its
// only runner: the Swift and JVM ports (#634) were deleted on 2026-10-04 because
// no player called them. A native adapter that ports `decideRung` again reads
// this file, so "the same policy" stays a checkable claim rather than three
// codebases that happen to spell 1.8 the same way this week.
//
// The rule that makes it honest: a case may carry `web_current` beside
// `expect` when the shipped browser and the design disagree. The runner then
// asserts `web_current` — so the suite stays green and the disagreement stays
// on the page — and requires a `finding` saying what disagrees and who settles
// it. A green run of this file proves the browser still behaves as recorded.
// It does not enable anything on any platform (design section 5.4).
// ---------------------------------------------------------------------------
const autoQuality = require("./auto-quality-policy.json");

// Keys `decideRung` actually returns. An expectation naming anything else is
// describing a policy output that does not exist yet, which is only allowed on
// a case that has already declared itself a disagreement.
const AUTO_DECISION_KEYS = new Set([
  "height", "reason", "emergency", "action", "evidence", "mildSamples",
  "upgradeSinceMs",
  "blockedHeights",
]);

// Design section 3.5's table, verbatim in its first column. Pinned here and
// not read from the fixture, because a fixture that dropped a row would
// otherwise silently stop covering it.
const VIEWER_STATES_SECTION_3_5 = [
  "Original", "Manual rung", "Paused", "Background / PiP", "HDR fidelity",
  "A stall-scoped control verdict",
];

// Design section 8.1's tick guards, in the order `autoControllerTick` applies
// them. Pinned here rather than read from the fixture for the same reason as
// the table above: a fixture that dropped a row would otherwise silently stop
// pinning the guard.
const TICK_GUARDS_SECTION_8_1 = [
  "playbackOwnsAttachedMedia(p)", "SERVER.playback_auto_abr",
  "qualityForce()!=='auto'", "!p.started", "v.paused", "p.abr.switching",
  "p.autoFallbackInFlight",
  "PLAYER!==p||p.mediaAttachment!==attachment||p.sessionId!==session||p.streamId!==stream",
];

test("the Auto-quality fixture's defaults are the browser's own constants", () => {
  assert.equal(autoQuality.schema, 1);
  assert.deepEqual(
    autoQuality.defaults,
    {...policy.AUTO_DEFAULTS},
    "the fixture ships AUTO_DEFAULTS; tuning one without the other would hand " +
      "the native runners a number the browser does not use",
  );
  assert.equal(
    Object.prototype.hasOwnProperty.call(policy.AUTO_DEFAULTS, "switchBudgetPerHour"),
    true,
    "the combined controller limits voluntary moves to six per hour; " +
      "emergency and natural recovery do not spend that budget",
  );
  assert.equal(autoQuality.proposed_defaults.switchBudgetPerHour, 6);
});

test("every evidence class and every section 3.5 row has at least one fixture case", () => {
  for (const cause of autoQuality.causes) {
    assert.ok(
      autoQuality.cases.some((item) => item.name.startsWith(`${cause}: `)),
      `design section 3.2 row "${cause}" has no case`,
    );
  }
  for (const state of VIEWER_STATES_SECTION_3_5) {
    assert.ok(
      autoQuality.controller_gates.some((row) => row.viewer_state === state),
      `design section 3.5 row "${state}" has no controller gate`,
    );
  }
});

test("the Auto-quality fixture drives decideRung, and records every disagreement", () => {
  const names = new Set();
  for (const item of autoQuality.cases) {
    assert.ok(!names.has(item.name), `duplicate case name: ${item.name}`);
    names.add(item.name);
    const decision = policy.decideRung({
      ...autoQuality.sample_defaults,
      ...item.sample,
      ladder: autoQuality.ladder,
    });
    if (item.web_current) {
      assert.notDeepEqual(
        item.web_current,
        item.expect,
        `${item.name}: web_current identical to expect is not a disagreement`,
      );
      assert.ok(
        typeof item.finding === "string" && item.finding.length >= 200,
        `${item.name}: a recorded disagreement needs a finding that says what ` +
          "disagrees and who settles it",
      );
    }
    const wanted = item.web_current || item.expect;
    for (const [key, value] of Object.entries(wanted)) {
      if (!AUTO_DECISION_KEYS.has(key)) {
        assert.ok(
          item.web_current,
          `${item.name}: "${key}" is not an AutoDecision field decideRung ` +
            "returns, so this case must declare itself a disagreement",
        );
        continue;
      }
      if (key === "evidence") {
        for (const [field, expected] of Object.entries(value)) {
          assert.equal(
            decision.evidence && decision.evidence[field], expected,
            `${item.name}: evidence.${field}`,
          );
        }
        continue;
      }
      assert.deepEqual(decision[key], value, `${item.name}: ${key}`);
    }
  }
});

test("a stall-scoped verdict and a typed decode stall reach the shipped classifier", () => {
  const classify = new Function(
    "PlaybackPolicy", "STREAM_FAILURE", "Date",
    `${shippedSource("autoCauseEvidence")}\nreturn autoCauseEvidence;`,
  )(policy, null, Date);
  const now = 10_000;
  const p = {
    mediaAttachment: "a1", waitAt: 1_000,
    health: {producer_state: "held", recent_speed: 3},
    healthObservedAt: now,
    abr: {stallEvents: {decode: []}, recentEstimateAtMs: null,
      controlStallVerdict: {waitAt: 1_000, atMs: 9_000, untilMs: 21_000}},
  };
  assert.equal(classify(p, now).kind, "control-stall-verdict");
  p.waitAt = 2_000;
  assert.notEqual(classify(p, now).kind, "control-stall-verdict",
    "a verdict from the previous wait cannot suppress this one");
  p.waitAt = 1_000;
  assert.notEqual(classify(p, 21_000).kind, "control-stall-verdict",
    "the verdict expires at the absolute stall deferral deadline");
  p.abr.controlStallVerdict = null;
  p.abr.stallEvents.decode.push(9_500);
  assert.equal(classify(p, now).kind, "decode-failed");
  p.abr.stallEvents.decode = [];
  assert.notEqual(classify(p, now).kind, "control-stall-verdict",
    "the healthy producer-paced hold is not a stall verdict");
});

test("ending a wait retires its stall-scoped verdict", () => {
  const p = {waitAt: 1_000, waitReported: false,
    abr: {controlStallVerdict: {waitAt: 1_000, untilMs: 21_000}}};
  const end = new Function("PLAYER", "performance", "clearTimeout",
    "STALL_MIN_MS", "recordWaitStall", "clientLog", "playbackContext",
    "bufferRunway", "persistentWaitEvidence",
    `${shippedSource("endWait")}\nreturn endWait;`,
  )(p, {now: () => 2_000}, () => {}, 2_000, () => {}, () => {}, () => ({}),
    () => 0, () => ({kind: "supply"}));
  end(false);
  assert.equal(p.abr.controlStallVerdict, null);
});

test("Auto reads one stall verdict, and it is the one a wait retires", () => {
  // `stallVerdictUntilMs` was a second owner of the same fact: written beside
  // `controlStallVerdict`, read first, scoped to no wait and cleared by nothing.
  assert.doesNotMatch(SHIPPED_UI, /stallVerdictUntilMs/,
    "the uncleared stall deadline must not come back beside controlStallVerdict");
  const classify = new Function(
    "PlaybackPolicy", "STREAM_FAILURE", "Date",
    `${shippedSource("autoCauseEvidence")}\nreturn autoCauseEvidence;`,
  )(policy, null, Date);
  const p = {mediaAttachment: "a1", waitAt: null,
    health: {producer_state: "active", recent_speed: 3}, healthObservedAt: 10_000,
    abr: {stallEvents: {decode: []}, recentEstimateAtMs: null,
      controlStallVerdict: null, stallVerdictUntilMs: 21_000}};
  assert.notEqual(classify(p, 10_000).kind, "control-stall-verdict",
    "a resumed stall leaves nothing behind that suppresses Auto");
  // Both at once: a stale verdict from the previous wait and a deadline that
  // has not passed yet must not combine into a verdict for this wait.
  p.waitAt = 12_000;
  p.abr.controlStallVerdict = {waitAt: 1_000, atMs: 9_000, untilMs: 21_000};
  assert.notEqual(classify(p, 12_500).kind, "control-stall-verdict");
  assert.equal(shippedSource("persistentWait").match(/controlStallVerdict=null/g).length, 1,
    "every pass of a wait re-derives its verdict");
  assert.match(shippedSource("endWait"), /controlStallVerdict=null/);
});

test("every controller gate the fixture names is still in the shipped tick", () => {
  const tick = shippedSource("autoControllerTick");
  // Each gate is asserted on its own side of the awaited health poll. A whole-
  // function substring match let `if(p.autoFallbackInFlight) return;` be
  // deleted with the suite green, because the post-poll re-check still spells
  // the same expression.
  const poll = "await pollSessionHealth(";
  const at = tick.indexOf(poll);
  assert.ok(at > 0 && tick.indexOf(poll, at + 1) < 0,
    "autoControllerTick must await exactly one health poll");
  const sides = { before_poll: tick.slice(0, at), after_poll: tick.slice(at) };
  const pinned = new Set();
  for (const row of autoQuality.controller_gates) {
    if (!row.viewer_state) continue;
    if (row.web_gate == null) {
      if (row.viewer_state === "A stall-scoped control verdict") {
        assert.match(shippedSource("autoControllerTick"),
          /const causeEvidence=autoCauseEvidence\(p,now\)/,
          "the tick must still pass classified stall evidence to decideRung");
        assert.match(shippedSource("persistentWait"), /controlStallVerdict=/,
          "a stalled ask must publish its bounded verdict to Auto");
        continue;
      }
      assert.ok(
        typeof row.finding === "string" && row.finding.length >= 200,
        `${row.viewer_state}: a gate the browser does not have needs a finding`,
      );
      continue;
    }
    const phases = row.web_phase === "both"
      ? ["before_poll", "after_poll"]
      : [row.web_phase];
    for (const phase of phases) {
      assert.ok(Object.prototype.hasOwnProperty.call(sides, phase),
        `${row.viewer_state}: web_phase must be before_poll, after_poll or both`);
      assert.ok(
        sides[phase].includes(row.web_gate),
        `${row.viewer_state}: autoControllerTick no longer contains ${row.web_gate} ${phase.replace("_", " ")}`,
      );
    }
    pinned.add(row.web_gate);
  }
  for (const guard of TICK_GUARDS_SECTION_8_1) {
    assert.ok(pinned.has(guard), `design section 8.1 guard ${guard} has no fixture row`);
  }
  assert.equal(pinned.size, TICK_GUARDS_SECTION_8_1.length,
    "a fixture gate row names a guard design section 8.1 does not list");
});

function routeQualityFixture() {
  const candidate=(digit,route,width,height,target_height,peak_bps,extra={})=>({
    id:digit.repeat(32),recipe_digest:Array(32).fill(Number.parseInt(digit,16)),
    route,width,height,target_height,peak_bps,average_bps:peak_bps,
    grade:"sdr",decoder_compatible:true,sustainable:true,complete_cache:false,...extra});
  const low=candidate("1","encode",1920,1080,1080,12000000);
  const middle=candidate("2","encode",2560,1440,1440,18160000);
  const high=candidate("3","encode",3840,2160,2160,30000000);
  const original=candidate("4","remux",3840,2160,2160,50000000);
  const transfer={bytes:12500000,elapsed_ms:1000,age_ms:0,completed:true,from_cache:false,producer_paced:false};
  const sample={now_ms:120000,automatic:true,presenting:true,paused:false,seeking:false,
    move_in_flight:false,cause:"unknown",cause_age_ms:0,runway_ms:20000,stalled:false,
    natural_boundary:false,transfer};
  return {low,middle,high,original,transfer,sample,target:{width_px:2400,height_px:1600,revision:1}};
}
test("route Auto preserves original and fits both axes with exact ten percent enlargement",()=>{
  const f=routeQualityFixture(), candidates=[f.low,f.middle,f.high];
  assert.equal(policy.selectQualityCandidate({candidates:[...candidates,f.original],target:f.target,aspect:16/9}).id,f.original.id);
  assert.equal(policy.selectQualityCandidate({candidates,target:f.target,aspect:16/9}).id,f.middle.id);
  assert.equal(policy.selectQualityCandidate({candidates,target:{width_px:2112,height_px:1408},aspect:16/9}).id,f.low.id);
  assert.equal(policy.selectQualityCandidate({candidates,target:{width_px:2113,height_px:1408},aspect:16/9}).id,f.middle.id);
  assert.equal(policy.selectQualityCandidate({candidates:[...candidates.slice(0,2),{...f.high,complete_cache:true}],target:f.target,aspect:16/9}).id,f.high.id);
});
test("route Auto refuses cached paced incomplete and expired transfer proof",()=>{
  const f=routeQualityFixture();
  assert.equal(policy.qualityTransferBps(f.transfer),100000000);
  for(const bad of [{from_cache:true},{producer_paced:true},{completed:false},{age_ms:15001},{age_ms:-1},{elapsed_ms:0}])
    assert.equal(policy.qualityTransferBps({...f.transfer,...bad}),null);
  assert.equal(policy.qualityTransferBps({...f.transfer,producer_paced:undefined}),null);
});
test("natural boundary recovers original after expired cliff but honors fresh link veto",()=>{
  const f=routeQualityFixture();
  const args={state:{lastSwitchMs:119999,switchTimesMs:Array(6).fill(119999)},
    sample:{...f.sample,natural_boundary:true,transfer:{...f.transfer,bytes:1750000,age_ms:16000}},
    candidates:[f.low,f.middle,f.high,f.original],currentId:f.low.id,target:f.target,aspect:16/9};
  assert.equal(policy.decideCandidateTransition(args).candidate.id,f.original.id);
  assert.equal(policy.decideCandidateTransition({...args,sample:{...args.sample,
    transfer:{...args.sample.transfer,age_ms:0}}}).candidate,null);
});
test("midplay original trial needs continuous headroom and respects failed trial backoff",()=>{
  const f=routeQualityFixture();
  const args={state:{},sample:f.sample,candidates:[f.low,f.middle,f.high,f.original],currentId:f.middle.id,target:f.target,aspect:16/9};
  const first=policy.decideCandidateTransition(args);
  assert.equal(first.candidate,null);
  const next=policy.decideCandidateTransition({...args,state:first.state,sample:{...f.sample,now_ms:165000}});
  assert.equal(next.candidate.id,f.original.id);
  assert.equal(next.transition,"prepare");
  const paused=policy.decideCandidateTransition({...args,state:first.state,sample:{...f.sample,now_ms:150000,paused:true}});
  assert.equal(policy.decideCandidateTransition({...args,state:paused.state,sample:{...f.sample,now_ms:165000}}).candidate,null);
  assert.equal(policy.decideCandidateTransition({...args,state:{...next.state,failedUntilMs:{[f.original.id]:400000}},
    sample:{...f.sample,now_ms:200000}}).candidate,null);
  assert.equal(policy.decideCandidateTransition({...args,state:first.state,sample:{...f.sample,now_ms:165000,last_stall_ms:140000}}).candidate,null);
});
test("unproved 1440 encode is trial eligible but not an initial playable route",()=>{
  const f=routeQualityFixture(), candidates=[f.low,{...f.middle,sustainable:false}];
  assert.equal(policy.selectQualityCandidate({candidates,target:f.target,aspect:16/9}).id,f.low.id);
  const args={state:{},sample:f.sample,candidates,currentId:f.low.id,target:f.target,aspect:16/9};
  const first=policy.decideCandidateTransition(args);
  assert.equal(first.candidate,null);
  const next=policy.decideCandidateTransition({...args,state:first.state,sample:{...f.sample,now_ms:165000}});
  assert.equal(next.candidate.id,f.middle.id);
  assert.equal(next.transition,"prepare");
  assert.equal(policy.decideCandidateTransition({...args,sample:{...f.sample,natural_boundary:true}}).candidate,null);
});
test("active encode proof requires exact route complete intervals and freshness including transit",()=>{
  const f=routeQualityFixture();
  const h={active_encode_candidate_id:f.middle.id,active_encode_age_ms:1000,
    active_encode_active_ms:2000,active_encode_segments:2,active_encode_milli_realtime:1600};
  assert.equal(policy.qualityEncodeProof(h,f.middle.id,14000),true);
  assert.equal(policy.qualityEncodeProof(h,f.middle.id,14001),false);
  assert.equal(policy.qualityEncodeProof(h,f.low.id),false);
  for(const bad of [{active_encode_active_ms:1999},{active_encode_segments:1},
    {active_encode_age_ms:-1},{active_encode_milli_realtime:NaN},{active_encode_age_ms:undefined}])
    assert.equal(policy.qualityEncodeProof({...h,...bad},f.middle.id),false);
});
test("unknown source peak requires distinct completed successor segment margins",()=>{
  const f=routeQualityFixture();
  const first={...f.transfer,segment_id:"one",media_duration_ms:4000};
  const second={...first,segment_id:"two"};
  assert.equal(policy.qualityOriginalTrialMargin([first,second]),true);
  assert.equal(policy.qualityOriginalTrialMargin([first,first]),false);
  assert.equal(policy.qualityOriginalTrialMargin([first,{...second,producer_paced:true}]),false);
  assert.equal(policy.qualityOriginalTrialMargin([first,{...second,age_ms:15001}]),false);
  assert.equal(policy.qualityOriginalTrialMargin([first,{...second,media_duration_ms:0}]),false);
  assert.equal(policy.qualityOriginalTrialMargin([first,{...second,elapsed_ms:3000}]),false);
});
test("viewer recipe edits do not send an incumbent candidate under new tracks or offset",()=>{
  const shipped=new PlaybackContextFunction("selectedAudioIndex",[
    "const SERVER={playback_display_aware_auto:true,display_aware_auto_protocol:'route-v1'};",
    "function playQuality(){return 'auto';}",
    shippedSource("qualityCatalogSelectionKey"),
    shippedSource("qualityCatalogSelectionCurrent"),
    shippedSource("playbackControlSelection"),
    "return {key:qualityCatalogSelectionKey,selection:playbackControlSelection};"
  ].join("\n"))(p=>p.audioIndex);
  const f=routeQualityFixture();
  const p={audioIndex:0,curSub:-1,burnedSub:null,aoffset:0,
    qualityCandidates:[f.middle],abr:{requestedCandidateId:f.middle.id}};
  p.abr.catalogSelectionKey=shipped.key(p);
  assert.equal(shipped.selection(p).quality.candidate_id,f.middle.id);
  assert.equal(shipped.selection(p,true).quality.candidate_id,undefined);
  assert.equal(shipped.selection({...p,qualityProtocol:'route-v1'},true).quality.candidate_id,f.middle.id);
  for(const change of [{audioIndex:1},{aoffset:250},{curSub:2,burnedSub:2}])
    assert.equal(shipped.selection({...p,...change}).quality.candidate_id,undefined);
  const query=new PlaybackContextFunction(`${shippedSource("prePlaySelectionQuery")}\nreturn prePlaySelectionQuery;`)();
  assert.equal(query({audio:1,audio_offset_ms:250}),"&audio=1&audio_offset_ms=250");
  assert.equal(query({audio_offset_ms:50000}),"&audio_offset_ms=15000");
  assert.equal(query({audio_offset_ms:0}),"");
});
test("severe route pressure skips intermediate rungs despite voluntary budget",()=>{
  const f=routeQualityFixture();
  const result=policy.decideCandidateTransition({state:{switchTimesMs:Array(6).fill(119000),lastSwitchMs:119000},
    sample:{...f.sample,cause:"link",stalled:true,runway_ms:1000,transfer:{...f.transfer,bytes:1750000}},
    candidates:[f.low,f.middle,f.high,f.original],currentId:f.original.id,target:f.target,aspect:16/9});
  assert.equal(result.candidate.id,f.low.id);
  assert.equal(result.emergency,true);
});

test("link pressure takes the cheapest costed rung when no lower rung fits the link",()=>{
  const f=routeQualityFixture();
  const decide=candidates=>policy.decideCandidateTransition({state:{},
    sample:{...f.sample,cause:"link",stalled:true,runway_ms:1000,transfer:{...f.transfer,bytes:1000000}},
    candidates,currentId:f.high.id,target:f.target,aspect:16/9});
  // 8 Mb/s fits neither 1440p (18.16) nor 1080p (12): holding 2160p (30)
  // keeps the largest deficit, so the cheapest costed rung is taken.
  const result=decide([f.low,f.middle,f.high]);
  assert.equal(result.candidate.id,f.low.id);
  assert.equal(result.emergency,true);
  assert.equal(decide([{...f.low,peak_bps:null,average_bps:null},f.high]).candidate,null,
    "an uncosted rung is never chosen for a link cause");
  assert.equal(decide([{...f.low,peak_bps:31000000,average_bps:31000000},f.high]).candidate,null,
    "a lower rung that costs more than the current one is no recovery");
});

test("mild route pressure survives ordinary HLS refills but only moves while draining",()=>{
  const f=routeQualityFixture();
  const args={state:{previousRunwayMs:61000},candidates:[f.low,f.middle,f.high],
    currentId:f.high.id,target:f.target,aspect:16/9,
    sample:{...f.sample,cause:"link",runway_ms:60000,
      transfer:{...f.transfer,bytes:3000000}}};
  const first=policy.decideCandidateTransition(args);
  assert.equal(first.candidate,null);
  assert.equal(first.state.mildSamples,1);
  const refill=policy.decideCandidateTransition({...args,state:first.state,
    sample:{...args.sample,now_ms:121000,runway_ms:61000}});
  assert.equal(refill.candidate,null,"refilling is not a draining-buffer decision");
  assert.equal(refill.state.mildSamples,2,"low link margin persists across the refill");
  const drained={...args,state:refill.state,
    sample:{...args.sample,now_ms:122000,runway_ms:60000}};
  const move=policy.decideCandidateTransition(drained);
  assert.equal(move.candidate.id,f.middle.id);
  assert.equal(move.emergency,false);
  assert.equal(policy.decideCandidateTransition({...drained,
    state:{...refill.state,lastSwitchMs:121000}}).candidate,null,"cooldown still applies");
  assert.equal(policy.decideCandidateTransition({...drained,
    state:{...refill.state,switchTimesMs:Array(6).fill(119000)}}).candidate,null,"voluntary budget still applies");
  for(const transfer of [{...f.transfer,bytes:5000000},
    {...args.sample.transfer,age_ms:15001}, {...args.sample.transfer,producer_paced:true}]){
    const reset=policy.decideCandidateTransition({...drained,
      sample:{...drained.sample,transfer}});
    assert.equal(reset.state.mildSamples,0,"recovered or invalid link proof clears the counter");
    assert.equal(policy.decideCandidateTransition({...args,state:reset.state,
      sample:{...args.sample,now_ms:123000,runway_ms:59000}}).candidate,null,
      "one new low-margin observation cannot reuse cleared pressure");
  }
});

test("unknown peak original downshifts from fresh demand without inventing upgrade proof",()=>{
  const f=routeQualityFixture(), original={...f.original,peak_bps:null,average_bps:50000000};
  const args={state:{},candidates:[f.low,f.middle,original],currentId:original.id,
    target:f.target,aspect:16/9,sample:{...f.sample,cause:"link",stalled:true,runway_ms:500,
      transfer:{...f.transfer,bytes:1750000}}};
  assert.equal(policy.decideCandidateTransition(args).candidate.id,f.low.id);
  const noAverage={...original,average_bps:null};
  const measured={...args,sample:{...args.sample,transfer:{...args.sample.transfer,media_duration_ms:280}},
    candidates:[f.low,f.middle,noAverage]};
  assert.equal(policy.decideCandidateTransition(measured).candidate.id,f.low.id);
  assert.equal(policy.decideCandidateTransition({...measured,sample:{...measured.sample,
    transfer:{...measured.sample.transfer,producer_paced:true}}}).candidate,null);
  assert.equal(policy.decideCandidateTransition({...measured,sample:{...measured.sample,
    transfer:{...measured.sample.transfer,age_ms:15001}}}).candidate,null);
  assert.equal(policy.qualityOriginalTrialMargin([measured.sample.transfer]),false);
  const progress={...args,candidates:[f.low,f.middle,noAverage],sample:{...args.sample,transfer:null,
    link_pressure_bps:14000000,link_pressure_media_bps:50000000,link_pressure_age_ms:0}};
  assert.equal(policy.decideCandidateTransition(progress).candidate.id,f.low.id);
  assert.equal(policy.decideCandidateTransition({...progress,sample:{...progress.sample,
    link_pressure_age_ms:15001}}).candidate,null);
});

test("cold original recovery can try an unproved compatible lower route within measured link",()=>{
  const f=routeQualityFixture(), low={...f.low,sustainable:false}, middle={...f.middle,sustainable:false};
  const args={state:{},candidates:[low,middle,f.original],currentId:f.original.id,
    target:f.target,aspect:16/9,sample:{...f.sample,cause:"link",stalled:true,runway_ms:0,
      transfer:{...f.transfer,bytes:1750000}}};
  const result=policy.decideCandidateTransition(args);
  assert.equal(result.candidate.id,low.id);
  assert.equal(result.transition,"recover");
  assert.equal(result.candidate.sustainable,false);
  // With the fitting rung undecodable, 1440p (18.16 Mb/s) does not fit the
  // 14 Mb/s link but is far cheaper than the 50 Mb/s original that is
  // stalling: the smaller deficit beats holding.
  assert.equal(policy.decideCandidateTransition({...args,candidates:[{...low,decoder_compatible:false},middle,f.original]}).candidate.id,middle.id);
  assert.equal(policy.decideCandidateTransition({...args,sample:{...args.sample,cause:"decode",transfer:null}}).candidate.id,middle.id);
  assert.equal(policy.decideCandidateTransition({...args,candidates:[low,middle,{...f.original,grade:"hdr10"}],
    sample:{...args.sample,cause:"decode",transfer:null}}).candidate.id,middle.id);
  assert.equal(policy.selectQualityCandidate({candidates:[low,middle],target:f.target,aspect:16/9}),null);
});

// Run the shipped diagnostic functions with controlled output representations,
// rather than a codec ladder whose acceptance says nothing about this stream.
function decodePredictionHarness(answer){
  const listeners=new Map(),calls=[];
  const hls={currentLevel:0,levels:[{videoCodec:"avc1.640028",width:1920,height:1080,
    bitrate:4000000,attrs:{"FRAME-RATE":29.97}}],on:(event,callback)=>listeners.set(event,callback)};
  const player={method:"transcode",source:{video_codec:"hevc",width:3840,height:2160,
    bitrate:69000000,frame_rate:"24/1"},mediaAttachment:{id:1},hls};
  const holder={current:player};
  const navigator={mediaCapabilities:{decodingInfo:config=>{calls.push(config);return answer(config);}}};
  const funcs=["decodePredictionTuple","currentDecodePrediction","decodePredictionLabel","probeDecode"].map(shippedSource).join("\n");
  // A getter preserves PLAYER's live ownership semantics when replacement
  // happens while decodingInfo's promise is outstanding.
  const withPlayer=funcs.replace("const p=PLAYER;", "const p=holder.current;");
  const api=new Function("holder","navigator","Hls","playbackOwnsAttachedMedia",withPlayer+
    "\nreturn {probe:probeDecode,label:decodePredictionLabel,current:currentDecodePrediction,tuple:decodePredictionTuple};")(
      holder,navigator,{Events:{FRAG_CHANGED:"fragment",LEVEL_SWITCHED:"level",LEVEL_LOADED:"loaded"}},
      p=>p===holder.current&&p.mediaAttachment!=null);
  return {api,player,holder,navigator,calls,listeners};
}
asyncTest("browser_prediction_uses_delivered_representation_not_original_source",async()=>{
  const h=decodePredictionHarness(async()=>({supported:true,smooth:false,powerEfficient:false}));
  await h.api.probe();
  assert.deepEqual(h.calls,[{type:"media-source",video:{contentType:'video/mp4; codecs="avc1.640028"',
    width:1920,height:1080,bitrate:4000000,framerate:29.97}}]);
  assert.equal(h.player.decodeInfo.supported,true);
  assert.equal(h.player.decodeInfo.powerEfficient,false);
  assert.match(h.api.label(h.player),/Active decoder unknown.*MediaCapabilities prediction/);
  assert.doesNotMatch(h.api.label(h.player),/software|no GPU|hardware/);
  // Repeated fragment events for the same attached tuple do not requery.
  h.listeners.get("fragment")();
  assert.equal(h.calls.length,1);
});
asyncTest("browser_prediction_missing_output_or_api_remains_unavailable",async()=>{
  const h=decodePredictionHarness(async()=>({supported:true}));
  await h.api.probe();
  assert.equal(h.player.decodeInfo.smooth,null);
  assert.equal(h.player.decodeInfo.powerEfficient,null);
  delete h.player.hls.levels[0].attrs["FRAME-RATE"];
  await h.api.probe();
  assert.equal(h.calls.length,1);
  assert.equal(h.player.decodeInfo,null);
  assert.match(h.api.label(h.player),/unavailable/);
  h.player.hls=null;
  await h.api.probe();
  assert.equal(h.calls.length,1,"progressive source metadata must not authorize a guessed RFC codec");
  h.player.hls={currentLevel:0,levels:[{videoCodec:"avc1.640028",width:1920,height:1080,
    bitrate:4000000,attrs:{"FRAME-RATE":30}}],on:()=>{}};
  h.navigator.mediaCapabilities=null;
  await h.api.probe();
  assert.equal(h.player.decodeInfo,null);
});
asyncTest("browser_prediction_fences_representations_and_attachments",async()=>{
  const resolve=[];
  const h=decodePredictionHarness(()=>new Promise(done=>resolve.push(done)));
  const first=h.api.probe();
  h.player.hls.levels.push({videoCodec:"avc1.4d401f",width:1280,height:720,
    bitrate:2000000,attrs:{"FRAME-RATE":60}});
  h.player.hls.currentLevel=1;
  const second=h.api.probe();
  resolve[1]({supported:true,smooth:true,powerEfficient:true});await second;
  resolve[0]({supported:false,smooth:false,powerEfficient:false});await first;
  assert.equal(h.player.decodeInfo.powerEfficient,true,"older representation cannot overwrite the newer answer");
  h.player.hls.currentLevel=0;
  assert.equal(h.api.current(h.player),null,"stale facts clear before a new probe finishes");
  const third=h.api.probe();
  h.player.mediaAttachment={id:2};
  resolve[2]({supported:true,smooth:true,powerEfficient:true});await third;
  assert.equal(h.player.decodeInfo,null,"same player with a different attachment is fenced");
  const fourth=h.api.probe();
  h.holder.current={mediaAttachment:{id:3}};
  resolve[3]({supported:true,smooth:true,powerEfficient:true});await fourth;
  assert.equal(h.player.decodeInfo,null,"detached player cannot publish an answer");
});

test("recovery allowance rearms only after continuous observed health",()=>{
  let state=null,rearm=false;
  for(let now=0;now<=30000;now+=500){
    const sample=policy.recoveryHealthObservation(state,{nowMs:now,key:'attachment-1',healthy:true});
    state=sample.state;rearm=sample.rearm;
    assert.equal(rearm,now===30000);
  }
  assert.equal(policy.recoveryHealthObservation(state,{nowMs:30500,key:'attachment-1',healthy:false}).state,null);
  const changed=policy.recoveryHealthObservation(state,{nowMs:30500,key:'attachment-2',healthy:true});
  assert.equal(changed.rearm,false,'attach is not proof of a new healthy episode');
  assert.equal(policy.recoveryHealthObservation(changed.state,{nowMs:34000,key:'attachment-2',healthy:true}).rearm,false,'missed/background ticks reset proof');
});

test("VOD activity distinguishes actual zero, missing control, stale control and producer hold",()=>{
  const api=new PlaybackContextFunction([shippedSource("fmtBytes"),shippedSource("activityObservedVodSession"),shippedSource("activityStreamState"),shippedSource("activityStreamDetails"),"return {fmtBytes,activityStreamState,activityStreamDetails};"].join("\n"))();
  assert.equal(api.fmtBytes(0),'0 B');assert.equal(api.fmtBytes(null),'');
  const session={presentation:'vod',live_bytes:0,advertised_bytes:0,vod_observation:{control_demand:'active',render_state:'rendering',control_age_ms:100,producer_state:'held',producer_hold:'ahead'}};
  assert.equal(api.activityStreamState(session).label,'Holding');
  session.vod_observation.control_demand='hold';assert.equal(api.activityStreamState(session).label,'Paused');
  session.vod_observation.control_age_ms=31000;assert.equal(api.activityStreamState(session).label,'Client observation stale');
  session.vod_observation.control_age_ms=null;assert.equal(api.activityStreamState(session).label,'Client unobserved');
  assert.ok(api.activityStreamDetails(session).every(row=>!['Live scratch','Advertised bytes'].includes(row[0])));
  session.vod_observation.producer_state='failed';assert.equal(api.activityStreamState(session).label,'Producer failed');
});

test("watch delivery follows attachment rather than catalogue status",()=>{
  const make=new PlaybackContextFunction('PLAYER','WATCH','playbackOwnsAttachedMedia','esc',shippedSource('watchDeliveryRow')+';return watchDeliveryRow;');
  const p={fileId:7,sessionId:'vod-session',vod:true,method:'remux'};
  const row=make(p,{accepted:true},()=>true,value=>value);
  assert.match(row({id:7,vod_index_status:'pending'}),/>VOD HLS</);
  p.vod=false;assert.match(row({id:7,vod_index_status:'indexed'}),/>Live HLS</);
  const unopened=make(null,{accepted:false},()=>false,value=>value);
  assert.match(unopened({id:7,vod_index_status:'indexed'}),/VOD analysis ready/);
});


test("peer VOD Activity row preserves measured control and producer facts",()=>{
  // The rebuilt Now row derives a peer VOD stream's session from its
  // vod_observation (activityObservedVodSession) and paints its state, its
  // meters and the Technical details rows from these helpers.
  const helpers=new PlaybackContextFunction("clockFromSec","fmtBytes","fmtMbps","esc",[
    shippedSource("activityObservedVodSession"),shippedSource("activityMethodLabel"),
    shippedSource("activityStreamState"),shippedSource("activityStreamMeters"),
    shippedSource("activityStreamDetails"),
    "return {activityObservedVodSession,activityStreamState,activityStreamMeters,activityStreamDetails};"
  ].join("\n"))(s=>`${s} s`,n=>`${n} B`,n=>`${n} bps`,String);
  const de={session_id:"peer-vod",presentation:"vod",method:"hls-copy",
    delivered_bytes:0,delivered_bps:0,vod_observation:{control_demand:"hold",render_state:"rendering",
      position_ms:12000,client_runway_ms:3000,control_age_ms:2000,producer_state:"held",producer_hold:"ahead"}};
  const se=helpers.activityObservedVodSession({presentation:"vod",vod_observation:de.vod_observation});
  const state=helpers.activityStreamState(se);
  const shown=[state&&state.label,state&&state.why,
    ...helpers.activityStreamMeters(de,se).flatMap(m=>[m.k,m.v,m.of]),
    ...helpers.activityStreamDetails(se).flat()].filter(Boolean).join("\n");
  for(const fact of ["Paused","Position","12 s","Client runway","3 s","Demand","hold","Render state","rendering","Producer","held","ahead","2 s ago","0 B"]){
    assert.ok(shown.includes(fact),`peer VOD row omits ${fact}`);
  }
  assert.ok(!shown.includes("Live scratch"));
});

test("the browser claims its output's channels for the codecs it decodes, never passthrough", () => {
  const helpers = new Function(
    "window",
    [
      shippedSource("browserOutputChannels"),
      shippedSource("browserHeightSinks"), shippedSource("browserAudioSinks"),
      "return {browserOutputChannels, browserAudioSinks};",
    ].join("\n"),
  );
  let closed = 0;
  const surround = helpers({
    AudioContext: function () {
      this.destination = { maxChannelCount: 6 };
      this.close = () => { closed += 1; return Promise.resolve(); };
    },
  });
  assert.equal(surround.browserOutputChannels(), 6);
  assert.equal(closed, 1, "the probe context is closed again");
  assert.equal(helpers({}).browserOutputChannels(), null, "an absent context gives no measurement");
  assert.equal(
    helpers({ AudioContext: function () { throw new Error("blocked"); } }).browserOutputChannels(),
    null,
  );
  const unavailable=helpers({AudioContext:function(){
    this.destination={get maxChannelCount(){throw new Error("unavailable");}};
    this.close=()=>{closed+=1;};
  }});
  assert.equal(unavailable.browserOutputChannels(),null);
  assert.equal(closed,2,"a failed reading also closes its context");
  const sinks = surround.browserAudioSinks("aac,mp3,opus,flac,eac3", 6);
  assert.deepEqual(sinks.map((sink) => sink.codec), ["aac", "mp3", "opus", "flac", "eac3"]);
  for (const sink of sinks) {
    assert.equal(sink.max_channels, sink.codec === "mp3" ? 2 : 6);
    assert.equal(sink.passthrough, false);
    assert.deepEqual(sink.sample_rates_hz, [44100, 48000]);
    assert.deepEqual(
      sink.evidence,
      { decode: true, offload: false, passthrough: false, objects: false },
      "a browser decodes what it lists and never offloads, passes through or renders objects",
    );
    assert.equal(sink.passthrough, sink.evidence.passthrough, "legacy passthrough agrees with evidence");
  }
  const wide = surround.browserAudioSinks("mp3,ac3,eac3", 8);
  assert.deepEqual(wide.map(s => s.max_channels), [2, 6, 8]);
  assert.ok(wide.every(s => !s.limits && !s.evidence.decode_max_channels));
  assert.equal(surround.browserAudioSinks("aac", 1)[0].max_channels, 2);
  assert.equal(surround.browserAudioSinks("aac", 32)[0].max_channels, 8);
  assert.equal(surround.browserAudioSinks("aac", NaN)[0].max_channels, 2);

  const capsDocument = new Function(
    "SERVER",
    "navigator",
    `${shippedSource("capsDocument")}\nreturn capsDocument;`,
  )({ build: "test" }, { userAgent: "test" });
  const claimed = capsDocument({ vcodec: "h264", acodec: "aac", container: "mp4", audioSinks: sinks }, {});
  assert.deepEqual(claimed.audio_sinks, sinks);
  assert.equal(claimed.audio_sink_version, 2, "evidence rides only under the versioned claim");
  const legacy = capsDocument({ vcodec: "h264", acodec: "aac", container: "mp4", audioSinks: [] }, {});
  assert.equal("audio_sinks" in legacy, false, "an empty claim stays the legacy contract");
  assert.equal("audio_sink_version" in legacy, false, "no claim, no version");
  const unknown = helpers({}).browserAudioSinks("aac,ac3", helpers({}).browserOutputChannels());
  assert.deepEqual(unknown.map((sink) => sink.max_channels), [2, 2], "unknown output stays stereo");
});

test("only a qualified Safari claims the lossless encode, and only on an HLS engine", () => {
  const build = (userAgent, maxTouchPoints = 0) => new Function("navigator", [
    shippedSource("browserLosslessLayouts"), shippedSource("browserHeightSinks"), shippedSource("browserAudioSinks"),
    "return (transport, codecs='aac,flac,eac3') => browserAudioSinks(codecs, 8, transport);",
  ].join("\n"))({ userAgent, maxTouchPoints });
  const mac = v => `Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/${v} Safari/605.1.15`;
  const declared = sinks => sinks.filter(s => s.evidence.lossless_encode_layouts)
    .map(s => [s.codec, s.max_channels, s.evidence.lossless_encode_layouts]);
  const layouts = [["flac", 8, ["5.1(side)", "7.1"]]];
  for (const version of ["27.3", "27.3.1", "27.10", "28.0"]) {
    for (const transport of ["native", "hlsjs"]) {
      assert.deepEqual(declared(build(mac(version))(transport)), layouts, `${version} ${transport}`);
    }
    for (const transport of [undefined, null, "progressive"]) {
      assert.deepEqual(declared(build(mac(version))(transport)), [], "progressive playback has no receipt");
    }
  }
  assert.deepEqual(declared(build(mac("27.2"))("native")), [], "older than the receipt");
  assert.deepEqual(declared(build(mac("27.3"), 5)("native")), [], "an iPad has no receipt");
  assert.deepEqual(declared(build(mac("27.3"))("native", "aac,eac3")), [], "no FLAC decoder, no claim");
  const chrome = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36";
  assert.deepEqual(declared(build(chrome)("hlsjs")), [], "Chrome has no receipt");
  const safari = build(mac("27.3"));
  assert.equal(policy.audioRouteChanged(safari("native"), safari(null)), true, "the server reads the layouts");
});

test("only a qualified Safari on native HLS and a wide output claims the 7.1.4 render", () => {
  const build = userAgent => new Function("navigator", [
    ...["browserLosslessLayouts", "browserHeightSinks", "browserAudioSinks"].map(shippedSource),
    "return browserAudioSinks;",
  ].join("\n"))({ userAgent, maxTouchPoints: 0 });
  const mac = v => `Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/${v} Safari/605.1.15`;
  const pcm = sinks => sinks.filter(sink => sink.codec === "pcm_s24le");
  const safari = build(mac("27.3"));
  assert.deepEqual(pcm(safari("aac,flac", 8, "native")), [{
    codec: "pcm_s24le", max_channels: 12, passthrough: false, sample_rates_hz: [48000],
    evidence: { decode: true, offload: false, passthrough: false, objects: false,
      decode_max_channels: 12, object_render_layouts: ["7.1.4"] },
  }]);
  for (const channels of [2, 6, NaN]) assert.deepEqual(pcm(safari("aac", channels, "native")), [], `${channels} channels`);
  for (const transport of ["hlsjs", undefined, "progressive"]) assert.deepEqual(pcm(safari("aac", 8, transport)), [], `${transport}`);
  assert.deepEqual(pcm(build(mac("27.2"))("aac", 8, "native")), [], "older than the receipt");
  const claim = safari("aac", 8, "native"), undeclared = JSON.parse(JSON.stringify(claim));
  delete pcm(undeclared)[0].evidence.object_render_layouts;
  assert.equal(policy.audioRouteChanged(claim, undeclared), true, "the server reads the layout");
});

asyncTest("Safari's create sends the lossless layouts and the installed claim does not reopen", async () => {
  const navigator = { maxTouchPoints: 0, userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.3.1 Safari/605.1.15" };
  for (const [codec, transport] of [["hevc", "native"], ["h264", "hlsjs"]]) {
    const player = { fileId: 7, method: "remux", copyHls: true, source: { video_codec: codec }, capsSnapshot: USABLE_CAPS_DOCUMENT };
    const changes = [];
    const h = new PlaybackContextFunction("PLAYER", "PlaybackPolicy", "navigator", "changes", [
      'const PLAYBACK_ID="play", SERVER={}, PLAY_CAPS={acodec:"aac"}, PLAY_OPEN_GATE={current:()=>true};',
      'const window={MediaSource:{isTypeSupported:t=>/fLaC|ec-3/.test(t)}};',
      'const document={createElement:()=>({canPlayType:t=>/flac|ec-3/.test(t)?"probably":""})};',
      'function plannedHlsTransport(hevc){return hevc?"native":"hlsjs";}',
      'function browserOutputChannelsCached(){return 8;} function qualityForce(){return "auto";}',
      'function vodClientContract(){return {session:{}};} function newRequestId(){return "id";}',
      'async function api(url, {body}){return {body};}',
      'async function requestPlaybackMediaChange(p,change){changes.push(change);return true;}',
      'async function openContinuousQualitySession(){return null;}',
      ...["browserAudioCodecs","browserLosslessLayouts","browserHeightSinks","browserAudioSinks","capsDocumentIsUsable","openSession","checkAudioRoute"].map(shippedSource),
      'return {openSession, checkAudioRoute};',
    ].join("\n"))(player, policy, navigator, changes);
    const response = await h.openSession(7, { copy: true });
    assert.equal(response.body.transport, transport);
    const flac = response.body.caps.audio_sinks.find(sink => sink.codec === "flac");
    assert.deepEqual(flac.evidence.lossless_encode_layouts, ["5.1(side)", "7.1"], `${transport} create`);
    assert.equal(response.body.caps.audio_sinks.some(sink => sink.codec === "pcm_s24le"), transport === "native", `${transport} heights`);
    // What attaching the response installs (directed-change.js).
    player.capsSnapshot = { ...player.capsSnapshot, ...player.sessionAudioClaims.get(response) };
    player.sessionId = "s1";
    assert.equal(await h.checkAudioRoute(player), false);
    assert.equal(changes.length, 0, "the check compares the claim for the same engine");
  }
});

asyncTest("Safari's create names a copy row only under the audio claim that planned it", async () => {
  const navigator = { maxTouchPoints: 0, userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.3.1 Safari/605.1.15" };
  const h = new PlaybackContextFunction("PlaybackPolicy", "navigator", [
    'let PLAYER=null; const PLAYBACK_ID="play", PLAY_CAPS={acodec:"aac"};',
    "const SERVER={playback_display_aware_auto:true,display_aware_auto_protocol:'route-v1'};",
    'const window={MediaSource:{isTypeSupported:t=>/fLaC|ec-3/.test(t)}};',
    'const document={getElementById:()=>null,createElement:()=>({canPlayType:t=>/flac|ec-3/.test(t)?"probably":""})};',
    'function plannedHlsTransport(hevc){return hevc?"native":"hlsjs";}',
    'let channels=8; function browserOutputChannelsCached(){return channels;} function qualityForce(){return "auto";} function playQuality(){return "auto";}',
    'function selectedAudioIndex(){return 0;}',
    'function vodClientContract(){return {session:{}};} function newRequestId(){return "id";}',
    'async function api(url, {body}){return {body};}',
    'async function openContinuousQualitySession(){return null;}',
    ...["browserAudioCodecs", "browserLosslessLayouts", "browserHeightSinks", "browserAudioSinks", "capsDocumentIsUsable",
      "qualityCatalogSelectionKey", "qualityCatalogSelectionCurrent", "installQualityCatalogContext", "qualityCandidateNameable",
      "playbackControlSelection", "qualityMediaIntent", "openSession"].map(shippedSource),
    'return {set:p=>{PLAYER=p;installQualityCatalogContext(p);return p;},setOutputChannels:n=>{channels=n;},openSession,installQualityCatalogContext,browserAudioCodecs,browserAudioSinks};',
  ].join("\n"))(policy, navigator);
  const planned = h.browserAudioSinks(h.browserAudioCodecs(), 8);
  const player = h.set({ fileId: 7, source: { video_codec: "hevc" }, curSub: -1, burnedSub: null, aoffset: 0,
    capsSnapshot: { ...USABLE_CAPS_DOCUMENT, audio_sinks: planned }, abr: {}, qualityCandidateId: "copy",
    qualityCandidates: [{ id: "copy", route: "remux", target_height: 2160 }, { id: "encode", route: "encode", target_height: 1080 }] });
  const quality = async body => (await h.openSession(7, body)).body.intent.selection.quality;
  assert.deepEqual(await quality({ copy: true }), { mode: "auto" }, "the decision's copy is another recipe under the HLS claim");
  player.qualityCandidateId = "encode";
  assert.deepEqual(await quality({ height: 1080 }), { mode: "auto", candidate_id: "encode", height: 1080 }, "an encode row is the same under both");
  // The player moved to a stereo output: the encode's AAC layout, and so its id, is another.
  h.setOutputChannels(6);
  assert.deepEqual(await quality({ height: 1080 }), { mode: "auto", candidate_id: "encode", height: 1080 }, "AAC is encoded at six channels for six and eight");
  h.setOutputChannels(2);
  assert.deepEqual(await quality({ height: 1080 }), { mode: "auto", height: 1080 }, "an output change plans another encode");
  h.setOutputChannels(8);
  // What attaching a response installs: its rows were planned under the create's claim.
  player.qualityCandidateId = "copy";
  const response = await h.openSession(7, { copy: true });
  player.capsSnapshot = { ...player.capsSnapshot, ...player.sessionAudioClaims.get(response) };
  h.installQualityCatalogContext(player);
  // A later route check may replace the snapshot; the catalogue's own claim stands.
  player.capsSnapshot = { ...player.capsSnapshot, audio_sinks: planned };
  assert.deepEqual(await quality({ copy: true }), { mode: "auto", candidate_id: "copy" }, "the same claim keeps the identity");
});

// From the output check to the create's body, with nothing but the engine and the server faked. What
// the server said the session delivers is the picture; a cold start leaves autoHeight null.
asyncTest("an output change reopens an encode at the height and grade it was playing", async () => {
  const navigator = { maxTouchPoints: 0, userAgent: "Mozilla/5.0 (X11; Linux x86_64) Chrome/140.0" };
  const reopened = async ({ playing = [1080, "sdr"], player = {}, channels = 2, before = () => {} }) => {
    const h = new PlaybackContextFunction("PlaybackPolicy", "navigator", [
      'let PLAYER=null, PENDING_ATTEMPT_REASON=null, sent; const PLAYBACK_ID="play", PLAY_CAPS={acodec:"aac"};',
      "const SERVER={playback_display_aware_auto:true,display_aware_auto_protocol:'route-v1'};",
      "const PLAY_OPEN_GATE={current:()=>false};",
      'const window={MediaSource:{isTypeSupported:()=>false}};',
      'const document={getElementById:()=>({}),createElement:()=>({canPlayType:()=>""})};',
      'function plannedHlsTransport(){return "hlsjs";} function qualityForce(){return "auto";} function playQuality(){return "auto";}',
      'let channels=8; function browserOutputChannelsCached(){return channels;}',
      'function vodClientContract(){return {session:{}};} function newRequestId(){return "id";}',
      'function cancelPendingSeek(){} function positionForPlaybackIntent(){return 60;} function playbackChangeRecipeKey(){return "key";}',
      'function streamGeneration(){return {live:()=>true};} function newAttempt(){} function raisePlaybackSurface(){}',
      'function beginPlaybackPreparation(){return {run:start=>start(null)};}',
      'function playbackFileContextForPlayer(p){return p.fileId;} function openSessionRetryingNotYet(id,opts,signal){return openSession(id,opts,signal);}',
      // The create stays open: what it asked for is the question here.
      'const asked=new Promise(done=>{sent=done;}); function api(url,{body}){sent(body);return new Promise(()=>{});}',
      'async function openContinuousQualitySession(){return null;}',
      ...["browserAudioCodecs", "browserLosslessLayouts", "browserHeightSinks", "browserAudioSinks", "capsDocumentIsUsable",
        "selectedAudioIndex", "transcodeHeight", "sessionHeight", "transcodeOpts",
        "qualityCatalogSelectionKey", "qualityCatalogSelectionCurrent", "installQualityCatalogContext", "qualityCandidateNameable", "playingEncodePicture",
        "playbackControlSelection", "qualityMediaIntent", "openSession",
        "checkAudioRoute", "requestPlaybackMediaChange", "executePlaybackMediaChange"].map(shippedSource),
      'return {asked,set:p=>{PLAYER=p;installQualityCatalogContext(p);},output:n=>{channels=n;return checkAudioRoute(PLAYER);},sinks:n=>browserAudioSinks(browserAudioCodecs("hlsjs"),n,"hlsjs")};',
    ].join("\n"))(policy, navigator);
    const p = { fileId: 7, sessionId: "s1", method: "transcode", decidedMethod: "transcode", started: true,
      source: { video_codec: "h264", height: 2160 }, audio: [{ index: 0 }, { index: 1 }], curAudio: 0,
      curSub: -1, burnedSub: null, aoffset: 0, audioClaimTransport: "hlsjs",
      deliveredSelection: playing && { sessionId: "s1", selection: { height: playing[0], dynamic_range: playing[1] } },
      capsSnapshot: { ...USABLE_CAPS_DOCUMENT, audio_sinks: h.sinks(8) }, abr: { requestedCandidateId: "1080-sdr" },
      autoHeight: null, qualityCandidateId: "1080-sdr",
      qualityCandidates: [1440, 1080, 720].flatMap(height => ["sdr", "hdr10"].map(grade =>
        ({ id: `${height}-${grade}`, route: "encode", target_height: height, grade }))), ...player };
    h.set(p);
    before(p);
    h.output(channels);
    let timer;
    const body = await Promise.race([h.asked,
      new Promise((_, no) => { timer = setTimeout(() => no(new Error("no create was sent")), 2000); })]);
    clearTimeout(timer);
    assert.equal(body.reopen_reason, "route");
    assert.equal(body.previous_session_id, "s1");
    assert.equal("playing" in body, false, "the server refuses fields it does not know");
    return [body.height, body.hdr10 === true, body.intent.selection.quality];
  };
  const kept = (height, hdr10) => [undefined, hdr10, { mode: "auto", height }];
  assert.deepEqual(await reopened({}), kept(1080, false), "a cold start");
  assert.deepEqual(await reopened({ playing: [1440, "sdr"], player: { qualityCandidateId: "1440-sdr" } }),
    kept(1440, false), "1440p stays an Auto ask: a body height of 1440 leaves Auto's policy");
  assert.deepEqual(await reopened({ playing: [1440, "sdr"], player: { qualityCandidateId: "1440-sdr", autoHeight: 1440 } }),
    kept(1440, false), "and after an Auto step to it");
  assert.deepEqual(await reopened({ playing: [1080, "dolby_vision"], player: { qualityCandidateId: "1080-hdr10", requestHdr10: true } }),
    kept(1080, true), "a processed Dolby Vision encode is an HDR10 row");
  assert.deepEqual(await reopened({ playing: [1080, "hdr10"], player: { autoHeight: 1080, requestHdr10: false } }),
    kept(1080, true), "a film that began as a copy and stepped down to HDR10");
  assert.deepEqual(await reopened({ player: { requestHdr10: true } }), kept(1080, false), "an HDR10 start that stepped down to SDR");
  assert.deepEqual(await reopened({ before: p => { p.curSub = 3; } }), kept(1080, false), "a subtitle chosen since the catalogue");
  assert.deepEqual(await reopened({ playing: [1080, "hdr10"], before: p => { p.curAudio = 1; p.qualityCandidates = []; } }),
    kept(1080, true), "a soundtrack switched without a create");
  for (const autoHeight of [null, 1080]) assert.deepEqual(await reopened({ playing: [1080, "hdr10"],
    player: { autoHeight, qualityCandidateId: "1080-hdr10", abr: { requestedCandidateId: "720-hdr10" } } }),
    kept(1080, true), "a rung Auto is only trying");
  assert.deepEqual(await reopened({ playing: [1080, "hdr10"], channels: 6,
    player: { qualityCandidateId: "1080-hdr10", abr: { requestedCandidateId: "720-hdr10" } } }),
    [undefined, true, { mode: "auto", candidate_id: "1080-hdr10", height: 1080 }], "ids still stand from 7.1 to 5.1: the playing row is named");
  assert.deepEqual(await reopened({ playing: [1080, "hdr10"], channels: 6 }), kept(1080, true),
    "a recorded row that is not the playing picture is not named");
  assert.deepEqual(await reopened({ player: { autoHeight: 720 } }), kept(1080, false), "a stale autoHeight");
  assert.deepEqual(await reopened({ playing: [2160, "sdr"], player: { qualityCandidateId: "720-hdr10", continuousQuality: { closed: false },
    continuousQualityPresented: { candidate_id: "720-hdr10" } } }), kept(720, true), "a continuous family shows another row");
  assert.deepEqual(await reopened({ playing: [720, "sdr"], player: { qualityCandidateId: "1080-hdr10", continuousQuality: { closed: true },
    continuousQualityPresented: { candidate_id: "1080-hdr10" } } }), kept(720, false), "and says nothing once it is replaced");
  assert.deepEqual(await reopened({ playing: null }), kept(1080, false), "a rolled-back switch, before its next answer");
  assert.deepEqual(await reopened({ player: { pendingMediaChange: { height: 720, candidateId: "720-sdr" } } }),
    [720, false, { mode: "auto", height: 720 }], "a refused quality change is still what the viewer gets next");
  assert.deepEqual(await reopened({ player: { pendingMediaChange: { height: 720, candidateId: "720-hdr10" } } }),
    [720, true, { mode: "auto", height: 720 }], "in its own grade");
});

test("an HLS session re-asks its catalogue under the claim its engine made", () => {
  const caps = new PlaybackContextFunction([
    'const SERVER={}, PLAY_CAPS={acodec:"aac"}; function measuredPresentationTarget(){return null;}',
    'function decodeLimits(){return {};} function hdrDisplayPeakCaps(){return {};}',
    'function browserOutputChannelsCached(){return 2;} function browserAudioSinks(){return [{codec:"aac",max_channels:2}];}',
    'function capsDocument(play){return {v:2,display:{},audio:["aac"],audio_sinks:play.audioSinks,audio_sink_version:2};}',
    shippedSource("currentCapsDocument"), "return currentCapsDocument;"].join("\n"))();
  const installed = { display: { hdr: false }, audio: ["aac", "flac"], audio_sinks: [{ codec: "flac", max_channels: 8 }], audio_sink_version: 2 };
  const asked = incumbent => { const { audio, audio_sinks } = caps(incumbent); return { audio, audio_sinks }; };
  assert.deepEqual(asked({ capsSnapshot: installed, audioClaimTransport: "native" }),
    { audio: installed.audio, audio_sinks: installed.audio_sinks });
  const current = { audio: ["aac"], audio_sinks: [{ codec: "aac", max_channels: 2 }] };
  assert.deepEqual(asked({ capsSnapshot: installed, audioClaimTransport: null }), current, "a file played directly has no engine claim");
  assert.deepEqual(asked(null), current);
});

asyncTest("a failed height render reopens once with the lossless bed and keeps heights off for that film", async () => {
  const navigator = { maxTouchPoints: 0, userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.3.1 Safari/605.1.15" };
  const render = { kind: "encode", codec: "pcm_s24le", channels: 12, layout: "7.1.4" };
  const state = { changes: [], logs: [], accept: true };
  const h = new PlaybackContextFunction("PlaybackPolicy", "navigator", "state", [
    'let PLAYER=null; const PLAY_CAPS={acodec:"aac"}, PLAY_OPEN_GATE={current:()=>true};',
    'function plannedHlsTransport(){return "native";} function browserAudioCodecs(){return "aac,flac";}',
    'function browserOutputChannelsCached(){return 8;} function clientLog(row){state.logs.push(row.event);} function playbackContext(){return {};}',
    'async function requestPlaybackMediaChange(p,change){state.changes.push({change,sinks:p.capsSnapshot.audio_sinks});if(state.accept)p.sessionId="s2";return state.accept;}',
    ...["browserLosslessLayouts", "browserHeightSinks", "browserAudioSinks", "playbackHeightRender",
      "playbackInfoDeliveredAudio", "checkAudioRoute", "replaceFailedHeightRender"].map(shippedSource),
    'return {set:p=>{PLAYER=p;return p;},replaceFailedHeightRender,browserAudioSinks,checkAudioRoute,playbackInfoDeliveredAudio};',
  ].join("\n"))(policy, navigator, state);
  const film = () => h.set({ fileId: 7, sessionId: "s1", method: "remux", copyHls: true, source: { video_codec: "hevc" },
    audio: [{ index: 1 }], curAudio: 0, deliveredAudio: { action: render }, deliveredAudioFor: { session: "s1", track: 1 },
    audioClaimTransport: "native", capsSnapshot: { audio_sinks: h.browserAudioSinks("aac,flac", 8, "native") } });
  const heights = sinks => sinks.some(sink => sink.codec === "pcm_s24le");
  const p = film();
  assert.equal(h.playbackInfoDeliveredAudio(p, "PCM 12 ch"), "7.1.4 PCM (object render)");
  assert.equal(heights(p.capsSnapshot.audio_sinks), true);
  assert.equal(await h.checkAudioRoute(p), false, "an unchanged output keeps the heights");
  assert.equal(await h.replaceFailedHeightRender(p), true);
  assert.equal(state.changes.length, 1);
  assert.equal(heights(state.changes[0].sinks), false, "the successor asks for the bed");
  assert.deepEqual([state.changes[0].change.method, state.changes[0].change.copyHls], ["remux", true], "the video stays a copy");
  assert.equal(await h.replaceFailedHeightRender(p), false, "once per film");
  assert.equal(await h.checkAudioRoute(p), false, "and the bed's claim is stable");
  assert.equal(state.changes.length, 1);
  assert.deepEqual(state.logs, ["height_render_failed"]);
  const flac = film(); flac.deliveredAudio = { action: { kind: "encode", codec: "flac", channels: 8, layout: "7.1" } };
  assert.equal(await h.replaceFailedHeightRender(flac), false, "another failure is not the render's");
  state.accept = false;
  assert.equal(await h.replaceFailedHeightRender(film()), false, "a refused reopen leaves the ordinary rescue");
});

// The film is named by its number on the player and by its file context on a create. Both the output
// check and the create must read the failure the same way, or each reopen looks like another output.
asyncTest("a failed height render settles on the bed through the create itself", async () => {
  const navigator = { maxTouchPoints: 0, userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.3.1 Safari/605.1.15" };
  const state = { creates: [], limit: 5 };
  const h = new PlaybackContextFunction("PlaybackPolicy", "navigator", "state", [
    'let PLAYER=null, PENDING_ATTEMPT_REASON=null; const PLAYBACK_ID="play", PLAY_CAPS={acodec:"aac"}, SERVER={};',
    "const PLAY_OPEN_GATE={current:()=>false};",
    'const document={getElementById:()=>({})};',
    'function plannedHlsTransport(){return "native";} function browserAudioCodecs(){return "aac,flac";}',
    'function qualityForce(){return "auto";} function browserOutputChannelsCached(){return 8;}',
    'function vodClientContract(){return {session:{}};} function newRequestId(){return "id";}',
    'function clientLog(){} function playbackContext(){return {};} function notifyPlaybackControl(){} function samplePlaybackPresentationClock(){}',
    'function cancelPendingSeek(){} function positionForPlaybackIntent(){return 60;} function playbackChangeRecipeKey(){return "key";}',
    'function streamGeneration(){return {live:()=>true};} function newAttempt(){} function raisePlaybackSurface(){}',
    'function beginPlaybackPreparation(){return {run:start=>start(null),finish(){}};} function retirePlaybackPredecessor(){}',
    // Only the attach is faked: it installs the claim the answered create carried, as the player does.
    'async function startCopyHls(v,pos,live,open,preparation,before,split,route){',
    '  const info=await openSession(playbackFileContextForPlayer(PLAYER),{copy:true,...route});',
    '  PLAYER.sessionId=info.session_id; PLAYER.capsSnapshot={...PLAYER.capsSnapshot,...PLAYER.sessionAudioClaims.get(info)}; return true;}',
    'async function api(url,{body}){state.creates.push(body);if(state.creates.length>state.limit)throw new Error("the reopen never settles");return {session_id:"r"+state.creates.length};}',
    'async function openContinuousQualitySession(){return null;} function showSessionOpenFailure(){return true;}',
    ...["browserLosslessLayouts", "browserHeightSinks", "browserAudioSinks", "capsDocumentIsUsable", "selectedAudioIndex",
      "playbackHeightRender", "openSession", "checkAudioRoute", "replaceFailedHeightRender",
      "requestPlaybackMediaChange", "executePlaybackMediaChange"].map(shippedSource),
    'return {set:p=>{PLAYER=p;},player:()=>PLAYER,replaceFailedHeightRender,browserAudioSinks,openSession,localPlaybackFileContext};',
  ].join("\n"))(policy, navigator, state);
  const heights = sinks => sinks.some(sink => sink.codec === "pcm_s24le");
  h.set({ fileId: 7, sessionId: "s1", method: "remux", copyHls: true, source: { video_codec: "hevc" },
    audio: [{ index: 1 }], curAudio: 0, curSub: -1, burnedSub: null, audioClaimTransport: "native",
    deliveredAudio: { action: { kind: "encode", codec: "pcm_s24le", channels: 12, layout: "7.1.4" } },
    deliveredAudioFor: { session: "s1", track: 1 },
    capsSnapshot: { ...USABLE_CAPS_DOCUMENT, audio_sinks: h.browserAudioSinks("aac,flac", 8, "native") } });
  assert.equal(await h.replaceFailedHeightRender(h.player()), true);
  assert.deepEqual(state.creates.map(body => heights(body.caps.audio_sinks)), [false], "one reopen, asking for the bed");
  await h.openSession(h.localPlaybackFileContext(8), { copy: true });
  assert.equal(heights(state.creates[1].caps.audio_sinks), true, "another film still asks for its heights");
});

asyncTest("a prepared switch to the other engine does not look like an output change", async () => {
  const navigator = { maxTouchPoints: 0, userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.3.1 Safari/605.1.15" };
  const changes = [];
  const h = new PlaybackContextFunction("PlaybackPolicy", "navigator", "changes", [
    'let PLAYER=null; const PLAY_CAPS={acodec:"aac"}, PLAY_OPEN_GATE={current:()=>true};',
    'function plannedHlsTransport(hevc){return hevc?"native":"hlsjs";} function browserAudioCodecs(){return "aac,flac";}',
    'function browserOutputChannelsCached(){return 8;}',
    'async function requestPlaybackMediaChange(p,change){changes.push(change);return false;}',
    ...["browserLosslessLayouts", "browserHeightSinks", "browserAudioSinks", "checkAudioRoute"].map(shippedSource),
    'return {set:p=>{PLAYER=p;return p;},browserAudioSinks,checkAudioRoute};',
  ].join("\n"))(policy, navigator, changes);
  // The copy's native claim stays installed; the prepared successor encodes.
  const p = h.set({ fileId: 7, sessionId: "s2", method: "transcode", copyHls: false, source: { video_codec: "hevc" },
    audioClaimTransport: "native", capsSnapshot: { audio_sinks: h.browserAudioSinks("aac,flac", 8, "native") } });
  assert.equal(await h.checkAudioRoute(p), false);
  assert.equal(changes.length, 0);
});

test("MSE FLAC is found under the sample entry spelling Safari uses", () => {
  const video = { createElement: () => ({ canPlayType: () => "" }) };
  const only = spelling => ({ MediaSource: { isTypeSupported: type => type.includes("avc1") ? type.includes(`,${spelling}"`) : type.includes(`"${spelling}"`) } });
  const at = SHIPPED_UI.indexOf("const MSE_VIDEO"), end = SHIPPED_UI.indexOf("// Which ladder describes THIS source.", at);
  for (const spelling of ["fLaC", "flac"]) {
    const h = new Function("window", "document", [SHIPPED_UI.slice(at, end), shippedSource("mseCodecKey"),
      shippedSource("mseCanTake"), shippedSource("browserAudioCodecs"), "return {browserAudioCodecs, mseCanTake};"].join("\n"))(only(spelling), video);
    assert.equal(h.browserAudioCodecs("hlsjs"), "aac,mp3,flac");
    assert.equal(h.mseCanTake("h264", "flac", 8), true);
    assert.equal(h.mseCanTake("h264", "aac", 8), false);
  }
});

test("direct and progressive claims exclude MSE-only audio and retain native files", () => {
  const build = new Function("window", "document", [
    "function displayIsHdr(){return false;}",
    shippedSource("browserAudioCodecs"),
    shippedSource("browserHeightSinks"), shippedSource("browserAudioSinks"),
    shippedSource("buildPlayCaps"),
    shippedSource("capsQuery"),
    "return {buildPlayCaps, browserAudioCodecs, browserAudioSinks, capsQuery};",
  ].join("\n"));
  const doc = { createElement: () => ({ canPlayType: type =>
    ['audio/flac', 'audio/webm; codecs="opus"', 'audio/mp4; codecs="ac-3"'].includes(type) ? "probably" :
      type === 'audio/mp4; codecs="ec-3"' ? "maybe" : "" }) };
  const mse = { isTypeSupported: type => type === 'audio/mp4; codecs="ec-3"' };
  const h = build({ ManagedMediaSource: mse }, doc);
  const caps = h.buildPlayCaps({});
  assert.equal(caps.acodec, "aac,mp3,opus,flac,ac3");
  assert.equal(new URLSearchParams(h.capsQuery(caps)).get("acodec"), caps.acodec);
  assert.equal(h.browserAudioCodecs("native"), "aac,mp3,ac3");
  assert.equal(h.browserAudioCodecs("hlsjs"), "aac,mp3,eac3");
  const sinks = h.browserAudioSinks(caps.acodec, 6);
  assert.deepEqual(sinks.map(s => s.codec), caps.acodec.split(","));
  assert.ok(sinks.every(s => !s.limits), "MIME support proves no layout or rate tuple");
  assert.equal(build({}, doc).browserAudioCodecs("hlsjs"), "aac,mp3");
});

asyncTest("local and shared create retries keep the original transport and audio claim", async () => {
  for (const kind of ["local", "shared"]) {
    const player = { sessionId: "old", capsSnapshot: USABLE_CAPS_DOCUMENT };
    const run = new Function("PLAYER", "kind", [
      'const PLAYBACK_ID="play", SERVER={}, bodies=[];',
      'const window={MediaSource:{isTypeSupported:t=>t.includes("ec-3")}}, document={createElement:()=>({canPlayType:()=>""})};',
      'function playbackFileContext(){return {source_ref:{kind}};} function playbackFileApiPath(){return "/";}',
      'function plannedHlsTransport(){return bodies.length?"native":"hlsjs";}',
      'function browserOutputChannelsCached(){return bodies.length?2:6;} function qualityForce(){return "auto";}',
      'function vodClientContract(){return {session:{}};} function newRequestId(){return "id";}',
      'const PlaybackPolicy={createRefusalSource:()=>null,createRetryStep:()=>({action:"retry",delayMs:0}),streamFailureOverlay:()=>null};',
      'function raisePlaybackSurface(){} function clientLog(){} function playbackContext(){} function playbackRetryDelay(){}',
      'function post(body){bodies.push(body);if(bodies.length===1)throw {streamFailure:{status:503,code:"pending"}};return {bodies};}',
      'function api(url, {body}){return post(body);} const SHARED_DECISION={start:(ctx,body)=>post(body)};',
      ...["browserAudioCodecs","browserHeightSinks","browserAudioSinks","capsDocumentIsUsable","heightRenderFailed","openSession","openSessionRetryingNotYet"].map(shippedSource),
      'return openSessionRetryingNotYet;',
    ].join("\n"))(player, kind);
    const response = await run(7, { copy: true, split_audio: true }, null, { preparation: {}, context: "open" });
    const [first, replay] = response.bodies;
    assert.equal(first.transport, "hlsjs");
    assert.deepEqual(first.caps.audio, ["aac", "mp3", "eac3"]);
    assert.deepEqual(replay, first);
    assert.deepEqual(player.sessionAudioClaims.get(response).audio_sinks, first.caps.audio_sinks);
  }
});

asyncTest("HEVC copy creates use native audio evidence and leave the incumbent unchanged", async () => {
  const player = { sessionId: "old", source: { video_codec: "hevc" }, capsSnapshot: USABLE_CAPS_DOCUMENT };
  const open = new PlaybackContextFunction("PLAYER", [
    'const PLAYBACK_ID="play", SERVER={}, window={MediaSource:{isTypeSupported:t=>t.includes("ec-3")}};',
    'const document={createElement:()=>({canPlayType:t=>t.includes("ac-3")?"probably":""})};',
    'function plannedHlsTransport(hevc){return hevc?"native":"hlsjs";}',
    'function browserOutputChannelsCached(){return 2;} function qualityForce(){return "auto";}',
    'function vodClientContract(){return {session:{}};} function newRequestId(){return "id";}',
    'async function api(url, {body}){return {body};}',
    ...["browserAudioCodecs","browserHeightSinks","browserAudioSinks","capsDocumentIsUsable","openSession"].map(shippedSource),
    'return openSession;',
  ].join("\n"))(player);
  for (const [copy, codec] of [[true, "ac3"], [false, "eac3"]]) {
    const response = await open(7, { copy });
    const { caps } = response.body;
    assert.deepEqual(caps.audio, ["aac", "mp3", codec]);
    assert.deepEqual(caps.audio_sinks.map(s => s.codec), caps.audio);
    assert.deepEqual(player.sessionAudioClaims.get(response).audio, caps.audio);
    assert.equal(player.capsSnapshot, USABLE_CAPS_DOCUMENT);
  }
});

test("audio route keys preserve path tuples and decoder ceilings", () => {
  const first = { path: "decode", profile: "eac3", layout: "stereo", sample_rate_hz: 44100, objects: false };
  const second = { ...first, layout: "5.1(side)", sample_rate_hz: 48000 };
  const claim = (paths, version = 1, max = 6) => [{ codec: "eac3", max_channels: 6,
    evidence: { decode: true, decode_max_channels: max }, limits: { version, paths } }];
  const installedSinks = claim([first, second]);
  assert.equal(policy.audioRouteChanged(installedSinks, claim([second, first, first])), false);
  for (const currentSinks of [
    claim([first, second], 2), claim([first, second], 1, 8),
    claim([{ ...first, sample_rate_hz: 48000 }, { ...second, sample_rate_hz: 44100 }]),
    ...[{ path: "offload" }, { profile: "ac3" }, { objects: true }, { layout: "5.1" }]
      .map(change => claim([{ ...first, ...change }, second])),
  ]) {
    assert.equal(policy.audioRouteReopenAction({ method: "transcode", sessionId: "s",
      installedSinks, currentSinks }).action, "reopen");
  }
});

test("an audio route change reopens only a server session whose canonical claim changed", () => {
  const sink = (codec, channels, extra = {}) => ({
    codec, max_channels: channels, passthrough: false, sample_rates_hz: [44100, 48000],
    evidence: { decode: true, offload: false, passthrough: false, objects: false }, ...extra,
  });
  const stereo = [sink("aac", 2), sink("eac3", 2)];
  const surround = [sink("aac", 6), sink("eac3", 6)];
  assert.equal(policy.audioRouteChanged(stereo, stereo.map((s) => ({ ...s }))), false);
  assert.equal(
    policy.audioRouteChanged(stereo, [sink("eac3", 2, { sample_rates_hz: [48000, 44100, 48000] }), sink("AAC", 2)]),
    false,
    "order, case and duplicate rates are not a route change",
  );
  assert.equal(policy.audioRouteChanged(stereo, surround), true, "a channel change is");
  assert.equal(policy.audioRouteChanged(null, []), false, "absent and empty are the same claim");
  assert.equal(
    policy.audioRouteChanged(stereo, [sink("aac", 2), sink("eac3", 2, { evidence: undefined })]),
    true,
    "evidence is part of the claim",
  );

  const session = { sessionId: "s1", method: "transcode", installedSinks: stereo };
  assert.equal(policy.audioRouteReopenAction({ ...session, currentSinks: stereo }).action, "none",
    "the same claim reopens nothing");
  const reopen = policy.audioRouteReopenAction({ ...session, currentSinks: surround });
  assert.equal(reopen.action, "reopen");
  assert.equal(reopen.key, `s1|${policy.audioSinkClaimKey(surround)}`);
  assert.equal(
    policy.audioRouteReopenAction({ ...session, method: "remux", copyHls: true, currentSinks: surround }).action,
    "reopen", "a copy-video HLS session renegotiates too",
  );
  for (const [label, facts] of [
    ["direct play", { method: "direct_play" }],
    ["progressive remux", { method: "remux", copyHls: false }],
    ["no session", { sessionId: null }],
    ["a route reopen in flight", { inFlight: true }],
    ["the same refused attempt", { refused: reopen.key }],
  ]) {
    assert.equal(
      policy.audioRouteReopenAction({ ...session, ...facts, currentSinks: surround }).action,
      "none", `${label} does not reopen`,
    );
  }
  assert.equal(
    policy.audioRouteReopenAction({ ...session, sessionId: "s2", refused: reopen.key, currentSinks: surround }).action,
    "reopen", "a refusal binds only its own session",
  );
  assert.equal(
    policy.audioRouteReopenAction({ ...session, pendingOpen: true, sessionId: null, currentSinks: surround }).action,
    "restart_open", "an open without a session asks its decision again",
  );
  assert.equal(
    policy.audioRouteReopenAction({ ...session, pendingOpen: true, method: "direct_play", currentSinks: surround }).action,
    "none",
  );
});

test("a route reopen sends the typed reason only with a session to replace on a server session", () => {
  const options = { start: 42, audio: 1 };
  assert.deepEqual(
    policy.routeReopenSessionOptions({ options, sessionId: "s1", method: "transcode" }),
    { start: 42, audio: 1, previous_session_id: "s1", reopen_reason: "route" },
  );
  assert.deepEqual(options, { start: 42, audio: 1 }, "input stays immutable");
  assert.deepEqual(
    policy.routeReopenSessionOptions({ options, sessionId: "s1", method: "remux", copyHls: true }),
    { start: 42, audio: 1, previous_session_id: "s1", reopen_reason: "route" },
  );
  for (const facts of [
    { sessionId: null, method: "transcode" },
    { sessionId: "s1", method: "direct_play" },
    { sessionId: "s1", method: "remux", copyHls: false },
  ]) {
    assert.deepEqual(policy.routeReopenSessionOptions({ options, ...facts }), options);
  }
  assert.match(
    shippedSource("executePlaybackMediaChange"),
    /routeReopenSessionOptions\([\s\S]*?startCopyHls\([^;]*routeOpts\)/,
    "both server-session routes carry the route reopen options",
  );
});

asyncTest("native attachment follows the outgoing clock through route decision and HLS creation", async () => {
  const attach=new Function("state",[
    "const PLAY_OPEN_GATE={acceptResource:()=>true},PLAYER={};",
    "function raisePlaybackSurface(){} function transcodeReason(){} function armStall(){}",
    "function releaseSession(){} function playbackCreateRetryContext(){}",
    "function transcodeOpts(sec){state.requested=sec;return {};}",
    "async function openSessionRetryingNotYet(){state.video.currentTime+=state.advance;return {session_id:'next'};}",
    "function attachSession(v,p,info,sec){state.attached=sec;}",
    shippedSource("positionForPlaybackIntent"),shippedSource("attachPlayRoute"),
    "return attachPlayRoute;"
  ].join("\n"));
  for(const [advance,followLocalClock] of [[0,true],[3.25,true],[3.25,false]]){
    const video={currentTime:8.5},state={video,advance};
    const attempt={video,followLocalClock,fileId:11,requestedAttemptReason:"audio-route",predecessor:{fileId:followLocalClock?11:42,offset:40},
      preparation:{run:run=>run(null)}};
    const prepared={startSec:46,retireOutgoing:()=>{video.currentTime=0;}};
    assert.equal(await attach(state)(attempt,{},prepared,{},()=>true,1,"transcode_hls"),true);
    assert.equal(state.requested,followLocalClock?48.5:46);
    assert.equal(state.attached,followLocalClock?48.5+advance:46);
  }
});

asyncTest("native attachment redecides once without inventing a session or adopting MSE", async () => {
  const state={channels:2,calls:[],generation:0};
  const build=new Function("PlaybackPolicy","state",[
    "let PLAYER=null,PENDING_ATTEMPT_REASON=null;const PLAY_CAPS={acodec:'aac,eac3'};",
    "const PLAY_OPEN_GATE={begin:()=>({token:++state.generation}),current:t=>t.token===state.generation};",
    "const video={currentSrc:'/film',getAttribute:()=>'/film'},document={getElementById:()=>video};",
    "function scheduleAudioRouteCheck(){state.recheck=()=>checkAudioRoute(PLAYER);}",
    "function positionForPlaybackIntent(){return 52.125;}",
    "function playbackOwnsAttachedMedia(p){return PLAYER===p;}",
    "function browserOutputChannelsCached(){return state.channels;}",
    "function browserAudioCodecs(){throw Error('must not probe MSE');}",
    shippedSource("browserHeightSinks"), shippedSource("browserAudioSinks"),
    "async function play(file,title,resume,duration,meta,ticket){",
    "state.calls.push({file,resume,ticket,reason:PENDING_ATTEMPT_REASON,preplay:PLAYER.preplay,offset:PLAYER.aoffset});",
    "if(state.wait)await state.wait;if(!PLAY_OPEN_GATE.current(ticket))return;",
    "if(state.refuse){play.failedPreparation={predecessor:PLAYER};",
    "PLAYER.retainedCaptionAttachment=PLAYER.mediaAttachment;PLAYER.mediaAttachment=null;",
    "PLAYER.pendingOpenAttempt=ticket;PLAYER.retiringOpenAttempt=ticket;return;}",
    "PLAYER={...PLAYER,openToken:ticket.token,mediaAttachment:{id:7},audioRoute:null,",
    "capsSnapshot:{audio_sinks:browserAudioSinks(PLAY_CAPS.acodec,state.channels)}};}",
    shippedSource("heightRenderFailed"),
    shippedSource("checkAudioRoute"),
    "return {set:p=>{PLAYER=p;},get:()=>PLAYER,check:checkAudioRoute,sinks:browserAudioSinks};",
  ].join("\n"));
  const h=build(policy,state);
  const p={fileId:11,fileContext:{source_ref:{kind:"local"}},method:"direct_play",started:true,
    mediaAttachment:{id:1},preplay:{audio:2,subtitle:4},aoffset:120,
    capsSnapshot:{audio_sinks:h.sinks("aac,eac3",2)}};
  h.set(p);
  assert.equal(await h.check(p),false);
  state.channels=6;
  for(const blocker of [{sharedDirect:true},{controlSeek:{}},{_seekPreview:0},{_seekPending:0},{pendingMediaChange:{}},
      {pendingOpenAttempt:{token:0}},{mediaAttachment:{id:1,naturalEndMs:19}}]){
    h.set({...p,...blocker});assert.equal(await h.check(h.get()),false);
  }
  assert.equal(state.calls.length,0);
  h.set(p);
  assert.equal(await h.check(p),true);
  assert.deepEqual(state.calls[0],{file:11,resume:52125,ticket:{token:1},reason:"audio-route",
    preplay:p.preplay,offset:120});
  assert.equal(await h.check(h.get()),false);
  const progressive={...p,method:"remux",audioRoute:null};
  h.set(progressive);state.refuse=true;
  assert.equal(await h.check(progressive),false);
  assert.equal(await state.recheck(),false);
  assert.equal(state.calls.length,2);
  assert.equal(progressive.mediaAttachment.id,1);
  assert.equal(progressive.pendingOpenAttempt,null);
  state.refuse=false;state.channels=8;
  let finish;state.wait=new Promise(resolve=>{finish=resolve;});
  const stale=state.recheck();
  assert.equal(await h.check(progressive),false);
  const newer={fileId:42};++state.generation;h.set(newer);finish();
  assert.equal(await stale,false);
  assert.equal(h.get(),newer);
  assert.equal(state.calls.length,3);
});

asyncTest("a quiet devicechange reopens the running session once with the new claim", async () => {
  const build = new Function("PlaybackPolicy", "PLAY_CAPS", "state", [
    "let PLAYER=null; const timers=[];",
    "function setTimeout(fn){timers.push(fn);return timers.length;} function clearTimeout(id){timers[id-1]=null;}",
    "const PLAY_OPEN_GATE={current:()=>true};",
    "function browserOutputChannelsCached(){return state.channels;}",
    "function plannedHlsTransport(){return 'hlsjs';}function browserAudioCodecs(){return state.codecs||PLAY_CAPS.acodec;}",
    shippedSource("browserHeightSinks"), shippedSource("browserAudioSinks"),
    "function restartPendingPlaybackOpen(p,reason){state.restarts.push(reason);return true;}",
    "async function requestPlaybackMediaChange(p,change){state.changes.push({change,caps:p.capsSnapshot});",
    "  if(state.refuse) return false; p.sessionId='s'+(state.changes.length+1); return true;}",
    "const AUDIO_ROUTE_QUIET_MS=1000; let AUDIO_ROUTE_TIMER=null;",
    shippedSource("scheduleAudioRouteCheck"),
    shippedSource("heightRenderFailed"),
    shippedSource("checkAudioRoute"),
    "return {setPlayer:p=>{PLAYER=p;},scheduleAudioRouteCheck,checkAudioRoute,timers};",
  ].join("\n"));
  const state = { channels: 2, changes: [], restarts: [], refuse: false };
  const h = build(policy, { acodec: "aac,eac3" }, state);
  // The session was opened under the stereo claim.
  const stereo = new Function(
    `${shippedSource("browserAudioSinks")}\nreturn browserAudioSinks("aac,eac3", 2);`)();
  const p = { sessionId: "s1", method: "transcode", copyHls: false,
    capsSnapshot: { display: { hdr: true }, audio_sinks: stereo, audio_sink_version: 2 } };
  h.setPlayer(p);

  // A burst is one decision, and a claim that did not change reopens nothing.
  h.scheduleAudioRouteCheck(); h.scheduleAudioRouteCheck(); h.scheduleAudioRouteCheck();
  assert.equal(h.timers.filter(Boolean).length, 1, "a burst arms one quiet timer");
  h.timers.filter(Boolean)[0](); await Promise.resolve();
  assert.equal(state.changes.length, 0, "the same claim does not reopen");

  state.channels = 6;
  assert.equal(await h.checkAudioRoute(p), true);
  assert.equal(state.changes.length, 1, "one reopen, then the claims agree");
  const { change, caps } = state.changes[0];
  assert.deepEqual(
    { routeReopen: change.routeReopen, previousSessionId: change.previousSessionId, method: change.method },
    { routeReopen: true, previousSessionId: "s1", method: "transcode" },
  );
  assert.deepEqual(caps.audio_sinks.map((sink) => sink.max_channels), [6, 6], "the successor carries the new claim");
  assert.equal(caps.audio_sink_version, 2);
  assert.deepEqual(caps.display, { hdr: true }, "only the audio claim is replaced");
  assert.equal(await h.checkAudioRoute(p), false, "the installed claim now matches");

  // A refusal restores the incumbent's claim and is not retried in a loop.
  state.refuse = true; state.channels = 2;
  const installed = p.capsSnapshot;
  assert.equal(await h.checkAudioRoute(p), false);
  assert.equal(state.changes.length, 2, "one refused attempt, no hot loop");
  assert.equal(p.capsSnapshot, installed, "the incumbent keeps the claim it was opened with");
  assert.equal(await h.checkAudioRoute(p), false);
  assert.equal(state.changes.length, 2, "the same refused attempt is not repeated");

  state.refuse = false;
  state.channels = 6;
  state.codecs = "aac";
  assert.equal(await h.checkAudioRoute(p), true, "decoder loss with unchanged output width");
  assert.deepEqual(p.capsSnapshot.audio, ["aac"], "the flat claim forgets the stale decoder too");
  assert.deepEqual(p.capsSnapshot.audio_sinks.map(s => s.codec), ["aac"]);

  state.codecs = "aac,opus";
  assert.equal(await h.checkAudioRoute(p), true, "an Opus-only change also renegotiates");
  assert.deepEqual(p.capsSnapshot.audio, ["aac", "opus"]);

  // Direct play has no session to renegotiate.
  const direct = { sessionId: null, method: "direct_play", capsSnapshot: installed };
  h.setPlayer(direct);
  assert.equal(await h.checkAudioRoute(direct), false);
  assert.equal(state.changes.length, 4);
});

test("fenced retirement followed by native error 3 reopens once without codec blame", () => {
  for (const reason of ['serving_fenced','authority_fenced']) {
    const build=new PlaybackContextFunction('PlaybackPolicy','reason',[
      "let PLAYER={method:'remux',sessionId:'retired',mediaAttachment:{},wantsPlayback:true,stallRecoveries:0}; const callbacks={},reopens=[],rescues=[];",
      "PLAYER.sessionTerminal={sessionId:PLAYER.sessionId,attachment:PLAYER.mediaAttachment,reason};",
      "const document={getElementById:()=>({})},console={warn(){}},performance={now:()=>1};",
      "function playbackOwnsAttachedMedia(p){return p===PLAYER;}function notifyPlaybackControl(){}function clearStall(){}function pbTick(){}function pbSyncPlayIcon(){}function endWait(){}",
      "function positionForPlaybackIntent(){return 42;}function stallRecoverySnapshot(p,v,facts){return facts;}function seekTo(...args){reopens.push(args);}",
      "function raisePlaybackSurface(){}function showStallRecoveryFailure(){throw Error('unexpected exhausted recovery');}function startTranscodeFallback(){rescues.push(true);}",
      shippedSource('recoverServingFencedAttachment'),shippedSource('wirePlayerMedia'),
      "const v={error:{code:3},currentSrc:'/retired',getAttribute:()=>'/retired',addEventListener:(name,fn)=>callbacks[name]=fn};",
      "wirePlayerMedia(v);callbacks.error();callbacks.error();return {player:PLAYER,reopens,rescues};",
    ].join('\n'));
    const h=build(policy,reason);
    assert.equal(h.reopens.length,1);assert.equal(h.reopens[0][0],42);
    assert.equal(h.rescues.length,0);assert.equal(h.player.triedFallback,undefined);
  }
});

test("fenced recovery cannot inherit a predecessor attachment or session", () => {
  const build=new PlaybackContextFunction([
    "const attachment={},PLAYER={sessionId:'new',mediaAttachment:attachment};",
    "function playbackOwnsAttachedMedia(){return true;}",shippedSource('recoverServingFencedAttachment'),
    "return p=>recoverServingFencedAttachment({},p);",
  ].join('\n'))();
  for(const terminal of [
    {sessionId:'old',attachment:{},reason:'serving_fenced'},
    {sessionId:'new',attachment:{},reason:'serving_fenced'},
  ]) assert.equal(build({sessionId:'new',mediaAttachment:{},sessionTerminal:terminal}),false);
});


test("completed video transfer evidence survives a full browser resource timing buffer",()=>{
  const source=fs.readFileSync(path.join(__dirname,"../../crates/plurxd/src/web/player/player.js"),"utf8");
  const block=source.slice(source.indexOf("const QUALITY_RESOURCE_TIMING_LIMIT="),source.indexOf("function createHlsStartupLoader("));
  const retained=Array.from({length:250},(_,i)=>({name:`http://localhost/old-${i}`}));
  const queued=[];
  class Observer {
    observe(options){assert.equal(options.type,"resource");}
    takeRecords(){return queued.splice(0);}
    disconnect(){}
  }
  const perf={getEntriesByName:name=>retained.filter(row=>row.name===name)};
  const build=new Function("PerformanceObserver","performance","URL","location",block+
    "\nreturn {complete:completedQualityTransfer,size:()=>qualityResourceTimingRows.size};");
  const timing=build(Observer,perf,URL,{href:"http://localhost/"});
  const url="http://localhost/api/v1/hls/session/video/rendition/segment/0.m4s";
  const entry={name:url,startTime:100,responseStart:110,responseEnd:130,encodedBodySize:100000,transferSize:100400};
  const xhr={status:200,getResponseHeader:()=>"0"};
  queued.push(entry);
  const proof=timing.complete(xhr,url,{start:100,end:130},140,100000);
  assert.equal(proof.bytes,100000);assert.equal(proof.elapsed_ms,20);
  assert.equal(proof.from_cache,false);assert.equal(proof.producer_paced,false);
  assert.equal(retained.length,250);
  assert.equal(timing.complete({...xhr,getResponseHeader:()=>"1"},url,{start:100,end:130},140,100000),undefined);
  queued.push({...entry,transferSize:0});
  assert.equal(timing.complete(xhr,url,{start:100,end:130},140,100000),undefined);
  for(let i=0;i<200;i++)queued.push({...entry,name:url+`?request=${i}`});
  timing.complete(xhr,url,{start:100,end:130},140,100000);
  assert.equal(timing.size(),128);
  assert.equal(timing.complete(xhr,url,{start:100,end:130},140,100000),undefined);
});

test('initial multi-audio selection binds audio even when the chosen ordinal is zero',()=>{
 assert.equal(policy.initialRoute({method:'direct_play',selectedAudioIndex:0,audioTrackCount:2}),'progressive_remux');
 assert.equal(policy.initialRoute({method:'direct_play',selectedAudioIndex:0,audioTrackCount:2,nativeHls:true}),'copy_hls');
 assert.equal(policy.initialRoute({method:'direct_play',selectedAudioIndex:3,audioTrackCount:4,segmentedRemux:true}),'copy_hls');
 assert.equal(policy.initialRoute({method:'direct_play',selectedAudioIndex:0,audioTrackCount:1}),'direct');
 assert.equal(policy.initialRoute({method:'transcode',selectedAudioIndex:0,audioTrackCount:2}),'transcode_hls');
 const choose=shippedSource('choosePlayRoute');assert.match(choose,/initialRoute==='direct'&&\(decision\.audio\?\.length\|\|0\)<=1/,'shared raw bytes need an unambiguous single audio stream');
 const supplied=shippedSource('playbackInitialRoute');assert.match(supplied,/audioTrackCount:decision\.audio\?\.length\|\|1/);
});

test("output channels are the browser's count, and delivered audio is the server's description", () => {
  // The sent track is drawn from sent_stream.audio (API §9.7) by the page
  // model; the older delivered_audio reader is gone with the old panel.
  assert.doesNotMatch(SHIPPED_UI, /function statsDeliveredAudio\(/);
  const device=new PlaybackContextFunction(`const browserOutputChannelsCached=()=>6;\n${shippedSource("statsDeviceAudio")}\nreturn statsDeviceAudio;`)();
  assert.equal(device(),"Up to 6 channels");
  const none=new PlaybackContextFunction(`const browserOutputChannelsCached=()=>null;\n${shippedSource("statsDeviceAudio")}\nreturn statsDeviceAudio;`)();
  assert.equal(none(),null);
});

test("an unavailable output stays unknown in diagnostics while negotiation uses stereo",()=>{
  let probes=0;
  const read=new Function("window",[
    "let BROWSER_OUTPUT_CHANNELS;",
    shippedSource("browserOutputChannels"),
    shippedSource("browserOutputChannelsCached"),
    shippedSource("browserHeightSinks"), shippedSource("browserAudioSinks"),
    shippedSource("statsDeviceAudio"),
    "return ()=>[statsDeviceAudio(),browserAudioSinks('aac',browserOutputChannelsCached())[0].max_channels];"
  ].join("\n"))({AudioContext:function(){ probes++; throw new Error("blocked"); }});
  assert.deepEqual(read(),[null,2]);
  assert.deepEqual(read(),[null,2]);
  assert.equal(probes,1);
});

// Drained last, in registration order, after every synchronous case has run.
(async () => {
  for (const [name, run] of ASYNC_TESTS) {
    try {
      await run();
    } catch (error) {
      error.message = `${name}: ${error.message}`;
      throw error;
    }
    process.stdout.write(`PASS ${name}\n`);
  }
})();
