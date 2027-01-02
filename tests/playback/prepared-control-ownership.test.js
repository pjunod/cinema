"use strict";
const assert = require("node:assert/strict");
const test = require("node:test");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const acorn = require("../vendor/acorn.js");
const control = require("../../crates/plurxd/src/web/playback-control.js");
const root = path.resolve(__dirname, "../../crates/plurxd/src/web");
const ownerGeneration = "11111111-1111-4111-8111-111111111111";
const oldSession = "22222222-2222-4222-8222-222222222222";
const nextSession = "33333333-3333-4333-8333-333333333333";
const actionId = "44444444-4444-4444-8444-444444444444";
function source(file, name) {
  const text = fs.readFileSync(path.join(root, file), "utf8");
  const declaration = acorn.parse(text, { ecmaVersion: "latest" }).body.find(node =>
    node.type === "FunctionDeclaration" ? node.id.name === name :
      node.type === "VariableDeclaration" && node.declarations.some(item => item.id.name === name));
  assert.ok(declaration, name);
  return text.slice(declaration.start, declaration.end);
}
function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}
function answer(request, extra = {}) {
  return { protocol: control.PROTOCOL, generation: request.generation,
    control_epoch: request.control_epoch, accepted_sequence: request.sequence,
    action: { type: "none" }, ...extra };
}
async function flush() { for (let i = 0; i < 12; i++) await Promise.resolve(); }

// Only browser rendering/first-frame delivery and HTTP are simulated. Exposure,
// capture, snapshot, ACK queue, settlement, retirement and rollback are shipped
// functions, connected through the real Reporter and a deterministic clock.
function harness({ native = true, send = request => Promise.resolve(answer(request)), shared = false,
  successorBootstrap = null } = {}) {
  let now = 100000, timerId = 0, frameProof, frameId = 0;
  const frameCallbacks = new Map();
  const timers = new Map(), sent = [], handled = [], recovered = [], logs = [];
  function setTimer(fn, ms) { timers.set(++timerId, { fn, at: now + ms }); return timerId; }
  function clearTimer(id) { timers.delete(id); }
  class Reporter extends control.Reporter {
    constructor(options) { super({ ...options, now: () => now, setTimer, clearTimer }); }
  }
  const nodes = [];
  function element(id, currentTime, ranges, readyState) {
    const node = Object.assign(new EventTarget(), { id, currentTime, ranges, readyState, paused: false, seeking: false,
      ended: false, error: null, muted: false, volume: 1, playbackRate: 1, defaultPlaybackRate: 1,
      style: {}, attributes: {}, src: "fixture", parentNode: null,
      setAttribute(key, value) { this.attributes[key] = value; },
      removeAttribute(key) { delete this.attributes[key]; if (key === "src") this.src = null; },
      pause() { this.paused = true; }, play() { this.paused = false; return Promise.resolve(); },
      load() { this.currentTime = 0; this.readyState = 0; },
      requestVideoFrameCallback() {},
      buffered: { get length() { return ranges.length; }, start: i => ranges[i][0], end: i => ranges[i][1] },
    });
    node.parentNode = { removeChild(retired) { nodes.splice(nodes.indexOf(retired), 1); retired.parentNode = null; } };
    nodes.push(node); return node;
  }
  const incumbent = element("video", 57, [[50, 90]], 4);
  const successor = element("video-prepared", 2317, [], 2);
  const oldHls = native ? null : { bandwidthEstimate: 9000000 };
  const p = { fileId: 7757, sessionId: oldSession, offset: 2200, vod: false, rangePresentation: true,
    hls: oldHls, method: "remux", copyHls: true, started: true, wantsPlayback: true,
    durMs: 7200000, mediaAttachment: { nativePositionPending: false }, controlIntentGeneration: 0,
    fileContext: shared ? { source_ref: { kind: "shared" }, session_id: oldSession } : null };
  const state = { actionId, sessionId: nextSession, playlistUrl: `/api/v1/hls/${nextSession}/index.m3u8`,
    mediaOriginMs: 0, offeredOriginMs: 0, vod: false, selection: { dynamic_range: "dolby_vision" },
    controlBootstrap: successorBootstrap, hls: native ? null : { bandwidthEstimate: 1000000 },
    sharedContext: shared ? { source_ref: { kind: "shared" }, session_id: nextSession } : null,
    stageAtMs: now, state: "buffer_ready" };
  const capabilities = { platform: "web", max_height: 2160, codecs: ["hevc"],
    dynamic_ranges: ["sdr", "dolby_vision"], dual_player_preparation: true };
  const context = vm.createContext({ console, PLAYER: p, window: { PlurxPlaybackControl: { ...control, Reporter } },
    PlurxPlaybackControl: { ...control, Reporter }, CONTROL_CLIENT_ID: "55555555-5555-4555-8555-555555555555",
    document: { getElementById: id => nodes.find(node => node.id === id) || null },
    setTimeout: setTimer, clearTimeout: clearTimer, performance: { now: () => now }, Date,
    ENDED_SLACK_SEC: 5, PERSISTENT_STALL_MS: 8000, SERVER: {}, PlaybackPolicy: { isPauseGraceExpiry: () => false },
    raisePlaybackSurface() {}, playbackSurfaceGeneration: () => null,
    clearEffectiveProcessing(player) { player.effectiveProcessing = null; },
    hasPendingPlaybackOpen: () => false, playbackControlCapabilities: () => capabilities,
    playbackControlSelection: () => ({ quality: { mode: "auto" }, audio_track: 0,
      subtitle: { mode: "off", track: null }, audio_offset_ms: 0, codec: "auto", dynamic_range: "auto" }),
    qualityControlSupported: () => false, settlePlaybackControlWaiters() {}, clearPlaybackControlWaiters() {},
    effectiveHdrProcessing: value => value || null, processingSkipFromWire: value => value || null,
    renderPlayerInfo() {}, candidateLinkReceipt: () => null,
    async sendPlaybackControl(url, request) { sent.push({ url, request }); return send(request, sent.length); },
    handlePreparedReplacementAction(player, action) { handled.push(action); },
    recoverSharedCommittedReplacement(player, pending) { recovered.push(pending); },
    detachPreparedOverlapListeners() {}, restorePreparedOverlap() {},
    adoptPlaybackMediaElement() {}, resetPlaybackTransportEvents() {}, preferNativeHls: () => native,
    notePreparedSwitchCommit() {}, notePreparedSwitchFirstFrame() {}, adoptPreparedHls() {},
    streamHasVideo: () => true,
    requestPlaybackVideoFrame(video, fn) { frameCallbacks.set(++frameId, fn); return frameId; },
    settleDirectedChange() {}, fallBackDirectedChange() {}, reportPreparedSeamAfterWindow() {},
    playbackContext: () => ({}), clientLog: event => logs.push(event),
    resumePreparedIncumbentLoad() {}, destroyHlsInstance(player, hls) { if (hls) hls.destroyed = true; },
    freePreparedReplacement() {}, markPreparedSettlement() {},
    cancelPlaybackVideoFrame(video, id) { frameCallbacks.delete(id); },
  });
  for (const name of ["PREPARED_TERMINAL_STATES", "PREPARED_ACK_QUEUE_MAX", "PREPARED_FINALIZATION_MS", "PREPARED_FIRST_FRAME_MS"])
    vm.runInContext(source("player/prepared-replacement.js", name), context);
  for (const name of ["PREPARED_RETIRE_MAX_MS", "PREPARED_RETIRE_IDLE_TIMEOUT_MS", "PREPARED_RETIRE_ADVANCING_FRAMES"])
    vm.runInContext(source("player/prepared-replacement.js", name), context);
  for (const [file, names] of [
    ["player/player.js", ["sharedPlaybackActive", "playbackAttemptTerminallyStopped", "showSharedRecovery"]],
    ["player/stall-diagnosis.js", ["playbackOwnsAttachedMedia"]],
    ["player/session.js", ["playbackControlBufferedRange", "playbackControlObservationOverride", "playbackControlSnapshot"]],
    ["player/prepared-replacement.js", ["preparedState", "pendingPlaybackControlAcknowledgement",
      "queuePlaybackControlAcknowledgement", "finishPreparedPredecessor", "settlePlaybackControlAcknowledgement", "exposePreparedReplacement",
      "notePreparedDeadlineReply"]],
    ["player/prepared-switch-measurement.js", ["disposeRetiredMediaElement", "deferPreparedPredecessorRetirement",
      "retirePreparedPredecessor", "rollbackPreparedReplacement", "abandonPreparedReplacement", "preparedFirstFrame", "cancelPreparedFirstFrame",
      "flushPreparedSettlement", "endingPlaybackControlSnapshot", "finishStoppingPlaybackControl",
      "continueStoppingPlaybackControl", "stopPlaybackControl", "notifyPlaybackControl"]],
    ["player/directed-change.js", ["startPlaybackControl"]],
  ]) for (const name of names) vm.runInContext(source(file, name), context);
  const reporter = context.startPlaybackControl(incumbent, p, { protocol: control.PROTOCOL,
    url: `/api/v1/hls/${oldSession}/control`, generation: ownerGeneration,
    control_epoch: 1, next_exchange_ms: 1000, lease_timeout_ms: 300000 });
  assert.ok(reporter);
  return { p, state, reporter, incumbent, successor, sent, handled, recovered, context, logs,
    expose() {
      assert.equal(context.exposePreparedReplacement(p, state, incumbent, successor, 2317000), true);
      frameProof = frameCallbacks.get(state.frameCallbackId);
      assert.ok(frameProof, "actual first-frame owner registered its rendering callback");
    },
    prove() { frameProof(now, { mediaTime: successor.currentTime }); },
    rollback() {
      const deadline = timers.get(state.frameTimer);
      assert.ok(deadline); timers.delete(state.frameTimer); now = deadline.at; deadline.fn();
    },
    retire() { context.retirePreparedPredecessor(p, state); },
    async advance(ms) {
      now += ms;
      for (const [id, timer] of [...timers]) if (timer.at <= now) { timers.delete(id); timer.fn(); }
      await flush();
    },
  };
}

function captionHarness() {
  const h = harness({ native: false }), c = h.context;
  for (const video of [h.incumbent, h.successor]) {
    video.textTracks = [];
    video.addTextTrack = () => {
      const track = { mode: "disabled", cues: [], addCue(cue) { this.cues.push(cue); },
        removeCue(cue) { this.cues.splice(this.cues.indexOf(cue), 1); } };
      video.textTracks.push(track);
      return track;
    };
    video.querySelectorAll = () => [];
    video.appendChild = node => { video.appended = node; };
  }
  c.document.createElement = () => ({ dataset: {}, track: {} });
  c.window.VTTCue = class {
    constructor(start, end, text) { Object.assign(this, { startTime: start, endTime: end, text }); }
  };
  Object.assign(c, { AbortController, URLSearchParams, AUTH_GENERATION: 1,
    wirePlayerMedia() {}, armHitchDetector() {}, setupAirplay() {}, probeDecode() {},
    clearInterval() {}, setInterval() {}, pbTick() {}, pbSyncPlayIcon() {}, pbSyncSubIcon() {},
    closeMenu() {}, toast() {}, translationLiteral: String,
    tok: value => value, subLabelFor: () => "English" });
  vm.runInContext(fs.readFileSync(path.join(root, "core/file-context.js"), "utf8"), c);
  vm.runInContext(fs.readFileSync(path.join(root, "player/ai-subtitles.js"), "utf8"), c);
  for (const [file, names] of [
    ["player/prepared-switch-measurement.js", ["adoptPlaybackMediaElement"]],
    ["player/audio-sync.js", ["subUrl", "clearSubs", "attachPlaybackSubtitle", "renderPlaybackVtt",
      "vttTime", "vttParse", "rememberPlaybackSelection"]],
    ["player/subtitle-translation.js", ["translationSelectSource", "translationAudioOrdinal",
      "playbackCaptionAttachment", "translationAttachedAudioOrdinal", "translationOwnsPlayer"]],
    ["player/session.js", ["selectedAudioIndex"]],
    ["player/directed-change.js", ["nativeHlsSubtitleOrdinal"]],
    ["player/transport.js", ["positionForPlaybackIntent"]],
  ]) for (const name of names) vm.runInContext(source(file, name), c);
  let ordinal = 0;
  Object.assign(c, { aiCaptionPlayerFile: () => ({ id: h.p.fileId }), aiCaptionLocal: () => true,
    aiCaptionPath: () => "/start", translationUuid: () => String(++ordinal),
    setSub: async index => { c.PLAYER.curSub = index; c.translationSelectSource(c.PLAYER, index); } });
  h.p.captionIntentSerial = 0;
  h.p.curAudio = 0;
  h.p.audio = [{ index: 0 }];
  h.p.mediaAttachment.audioOrdinal = 0;
  return h;
}

function enableCaptionReplacement(h) {
  const c = h.context;
  const getElement = c.document.getElementById;
  c.document.getElementById = id => id === "modal" ? { classList: { contains: () => true } } : getElement(id);
  Object.assign(c, {
    play() {}, WATCH_CLOSE_PROMISE: null, PENDING_LIBRARY_CHANNEL_PLAYBACK: null,
    PLAY_OPEN_GATE: { begin: () => ({}), current: () => true },
    cancelNextEpisodePreparation() {}, beginPlaybackPreparation: () => ({ finish() {} }),
    samePlaybackFile: (p, id) => p?.fileId === id, playbackSelection: p => p.preplay,
    rememberPlaybackTransportIntent() {}, returnToAttachedAttempt() {}, showSessionOpenFailure: () => true,
  });
  vm.runInContext(source("player/decode-tiers.js", "beginPlayAttempt"), c);
}

test("refusing a replacement open preserves incumbent cue reads and heartbeats until actual source teardown", async () => {
  const h = captionHarness(), c = h.context, renewals = [], releases = [];
  const operation = { id: "live", route: "audio", state: "working" }, read = deferred();
  let reads = 0;
  enableCaptionReplacement(h);
  c.Date = { now: c.performance.now };
  c.api = async (_path, { method, body } = {}) => {
    if (method === "POST") return operation;
    if (method === "PUT") { renewals.push([c.Date.now(), body]); return operation; }
    if (method === "DELETE") { releases.push(body); return; }
    if (++reads === 1) await read.promise;
    return { ...operation, cues: [{ start_ms: 2256000, end_ms: 2319000, text: String(reads) }] };
  };
  await c.aiCaptionStartPlayback(); await flush();
  const replacement = c.beginPlayAttempt(9, "Next", 0, 120000, {});
  assert.equal(h.p.mediaAttachment, null, "the old command owner is fenced");
  c.PLAYER = { fileId: 9, mediaPredecessor: h.p };
  read.resolve(); await flush();
  assert.equal(h.incumbent._aiCaptionTrack.cues[0].text, "1");
  for (let tick = 0; tick < 5; tick++) await h.advance(2500);
  replacement.failPreparation(Error("refused"), {});
  assert.equal(c.PLAYER, h.p);
  for (let tick = 0; tick < 5; tick++) await h.advance(2500);
  assert.equal(reads, 11);
  assert.equal(h.incumbent._aiCaptionTrack.cues[0].text, "11");
  assert.deepEqual(renewals.map(([when]) => when), [100000, 110000, 120000]);
  assert.equal(new Set(renewals.map(([, body]) => body.playback_id)).size, 1);
  assert.equal(releases.length, 0);
  Object.assign(c, { cancelHlsStartup() {}, pausePlaybackInternally() {} });
  vm.runInContext(source("player/decode-margin.js", "resetMediaSource"), c);
  c.resetMediaSource(h.incumbent);
  await h.advance(15000);
  assert.equal(reads, 11);
  assert.equal(renewals.length, 3);
});

test("a completed predecessor cannot select its saved track on the next playback", async () => {
  const h = captionHarness(), c = h.context, body = deferred(), releases = [];
  const operation = { id: "old", route: "audio", state: "working" };
  enableCaptionReplacement(h);
  const saved = "a".repeat(64);
  c.api = async (path, { method } = {}) => {
    if (method === "POST" || method === "PUT") return operation;
    if (method === "DELETE") { releases.push(path); return; }
    return { ...operation, state: "complete", track_id: saved, cues: [] };
  };
  c.askDecision = async () => ({ subtitles: [{ downloaded_subtitle_id: saved, index: 3 }] });
  c.fetch = async () => ({ ok: true, text: () => body.promise });
  await c.aiCaptionStartPlayback(); await flush();
  c.beginPlayAttempt(9, "Next", 0, 120000, {});
  c.PLAYER = { fileId: 9, mediaPredecessor: h.p };
  body.resolve("WEBVTT\n"); await flush();
  assert.equal(h.incumbent._vsubs, undefined);
  assert.equal(c.PLAYER.preplay, undefined);
  c.aiCaptionAttachmentWillChange(c.PLAYER);
  c.PLAYER.mediaAttachment = {};
  await h.advance(15000);
  assert.equal(releases.length, 1);
  assert.equal(vm.runInContext("AI_CAPTION_PLAYBACK", c), null);
});

test("the requested AI soundtrack changes only on a confirmed in-place HLS switch", async () => {
  const h = captionHarness(), c = h.context, p = h.p, starts = [];
  p.audio.push({ index: 4 });
  const hls = p.hls;
  p.requestedAudio = { index: 1, track: 2, hls };
  c.langName = () => "French";
  vm.runInContext(source("player/audio-sync.js", "splitAudioSwitched"), c);
  c.splitAudioSwitched(p, hls, 1);
  assert.equal(c.translationAttachedAudioOrdinal(p), 0);
  c.splitAudioSwitched(p, hls, 2);
  assert.equal(c.translationAttachedAudioOrdinal(p), 4);
  c.api = async (_path, { method, body }) => {
    assert.equal(method, "POST");
    starts.push(body.audio_index);
    throw Error("capacity");
  };
  await c.aiCaptionStartPlayback();
  assert.deepEqual(starts, [4]);
});

test("refusing a pending AI start during a same-source rebind clears the selection", async () => {
  const h = captionHarness(), c = h.context, start = deferred(), messages = [];
  c.api = () => start.promise;
  c.toast = message => messages.push(message);
  const pending = c.aiCaptionStartPlayback(); await flush();
  c.aiCaptionAttachmentWillChange(h.p);
  assert.equal(vm.runInContext("AI_CAPTION_PLAYBACK.rebinding", c), true);
  start.reject(Object.assign(Error("Capacity reached"), { status: 429 }));
  await pending;
  assert.equal(vm.runInContext("AI_CAPTION_PLAYBACK", c), null);
  assert.deepEqual(messages, ["Capacity reached"]);
});

test("live AI cues follow prepared exposure and rollback with one viewer receipt", async () => {
  const h = captionHarness(), c = h.context, attachment = h.p.mediaAttachment;
  const operation = { id: "caption-operation", route: "audio", state: "working" };
  const starts = [], renewals = [], releases = [], decision = deferred();
  let cueRead = 0, decisionSignal;
  c.api = async (path, { method, body } = {}) => {
    if (method === "POST") { starts.push(body); return operation; }
    if (method === "PUT") { renewals.push(body); return operation; }
    if (method === "DELETE") { releases.push(path); return; }
    assert.match(path, /^\/ai-subtitles\/operations\/caption-operation\/cues\?/);
    cueRead++;
    const result = { ...operation, cues: [{ start_ms: 2256000, end_ms: 2319000, text: "live" }] };
    return cueRead === 2 ? { ...result, state: "complete", track_id: "stored" } : result;
  };
  c.askDecision = (_file, _method, _preplay, signal) => { decisionSignal = signal; return decision.promise; };
  await c.aiCaptionStartPlayback();
  await flush();
  const originalTrack = h.incumbent._aiCaptionTrack;
  assert.equal(originalTrack.cues[0].startTime, 56);
  h.expose();
  await flush();
  assert.equal(originalTrack.mode, "disabled");
  const promoted = h.successor._aiCaptionTrack;
  assert.equal(promoted.mode, "showing");
  assert.equal(promoted.cues[0].startTime, 2256);
  assert.ok(decisionSignal && !decisionSignal.aborted);
  h.rollback();
  assert.equal(decisionSignal.aborted, true);
  assert.equal(promoted.mode, "disabled");
  assert.equal(originalTrack.mode, "showing");
  assert.equal(originalTrack.cues[0].startTime, 56);
  const painted = [];
  const addCue = originalTrack.addCue;
  originalTrack.addCue = function(cue) { painted.push(cue.text); addCue.call(this, cue); };
  decision.resolve({ subtitles: [{ index: 9, downloaded_subtitle_id: "stored" }] });
  await flush();
  assert.deepEqual(painted, [], "a stale stored-track decision cannot replace or repaint the current cues");
  assert.equal(h.p.curSub, -1);
  assert.equal(h.p.mediaAttachment, attachment);
  assert.equal(h.incumbent.textTracks.length, 1, "rollback reuses the original element's track");
  assert.deepEqual(renewals.map(row => row.position_ms), [2257000, 2317000, 2257000]);
  assert.equal(starts.length, 1);
  assert.ok(renewals.every(row => row.playback_id === starts[0].playback_id));
  h.successor.dispatchEvent(new Event("seeked"));
  await flush();
  assert.equal(cueRead, 3);
  h.incumbent.currentTime = 60;
  h.incumbent.dispatchEvent(new Event("seeked"));
  await flush();
  assert.equal(renewals.at(-1).position_ms, 2260000);
  assert.equal(cueRead, 4);
  assert.equal(releases.length, 0);
  c.aiCaptionStopPlayback();
  assert.deepEqual(releases, [`/ai-subtitles/operations/caption-operation/viewer?playback_id=${starts[0].playback_id}`]);
  assert.equal(originalTrack.mode, "disabled");
});

test("a pending AI start uses the promoted clock and releases its late receipt once after stop", async () => {
  const h = captionHarness(), c = h.context;
  const deselect = deferred(), start = deferred(), calls = [];
  c.setSub = index => { h.p.curSub = index; h.p.captionIntentSerial++; return deselect.promise; };
  c.api = (path, { method, body }) => {
    calls.push({ path, method, body });
    if (method === "POST") return start.promise;
    assert.equal(method, "DELETE");
    return Promise.resolve();
  };
  const pending = c.aiCaptionStartPlayback();
  h.expose();
  deselect.resolve();
  await flush();
  assert.equal(calls[0].body.position_ms, 2317000);
  h.prove();
  h.retire();
  assert.equal(h.incumbent.parentNode, null);
  c.aiCaptionStopPlayback();
  assert.equal(calls.length, 1);
  start.resolve({ id: "late", route: "audio", state: "working" });
  await pending;
  assert.deepEqual(calls.map(row => [row.method, row.path]), [
    ["POST", "/start"], ["DELETE", `/ai-subtitles/operations/late/viewer?playback_id=${calls[0].body.playback_id}`],
  ]);
});

test("AI completion retains live cues and the viewer until this element acquires saved WebVTT", async () => {
  const h = captionHarness(), c = h.context;
  const operation = { id: "op", route: "audio", state: "working" }, id = "a".repeat(64);
  let complete = false, releases = 0;
  const reads = [];
  c.api = async (path, { method } = {}) => {
    if (method === "POST" || method === "PUT") return operation;
    if (method === "DELETE") { releases++; return; }
    return complete ? { state: "complete", track_id: id, cues: [] } :
      { state: "working", cues: [{ start_ms: 2256000, end_ms: 2319000, text: "live" }] };
  };
  c.askDecision = async () => ({ subtitles: [{ index: 7, downloaded_subtitle_id: id, native: true }] });
  c.fetch = (url, { signal }) => {
    assert.ok(url.endsWith(`/subs/stored.vtt?track_id=${id}`));
    const read = { ...deferred(), signal }; reads.push(read); return read.promise;
  };
  await c.aiCaptionStartPlayback();
  await flush();
  const live = h.incumbent._aiCaptionTrack;
  complete = true;
  await h.advance(2500);
  assert.equal(reads.length, 1);
  assert.equal(live.mode, "showing");
  assert.equal(releases, 0);
  reads[0].resolve({ ok: false, status: 404 });
  await flush();
  assert.equal(live.cues[0].text, "live");
  assert.equal(live.mode, "showing");
  assert.equal(releases, 0);
  await h.advance(2500);
  h.expose();
  assert.equal(reads[1].signal.aborted, true);
  reads[1].resolve({ ok: true, text: async () => "WEBVTT\n" });
  await flush();
  assert.equal(releases, 0, "a late success on the predecessor cannot transfer the viewer");
  assert.equal(h.successor._aiCaptionTrack.mode, "showing");
  reads[2].resolve({ ok: true, text: async () => "WEBVTT\n" });
  await flush();
  assert.equal(h.successor._aiCaptionTrack.mode, "disabled");
  assert.equal(h.successor._vsubs.mode, "showing");
  assert.equal(h.successor._vsubs.cues.length, 0, "valid empty WebVTT was acquired");
  assert.equal(h.p.preplay.subtitle, 7);
  assert.equal(releases, 1);
});

test("a live timing adjustment follows only its exact saved track across element swaps", async () => {
  const h = captionHarness(), c = h.context, id = "a".repeat(64);
  const operation = { id: "op", route: "audio", state: "working" };
  const track = { index: 7, downloaded_subtitle_id: id, native: true };
  const cue = { start_ms: 2256000, end_ms: 2319000, text: "Caption" };
  let complete = false, releases = 0;
  c.api = async (path, { method } = {}) => {
    if (method === "POST" || method === "PUT") { assert.ok(!path.includes("/timing")); return operation; }
    if (method === "DELETE") { releases++; return; }
    return complete ? { state: "complete", track_id: id, cues: [cue] } : { state: "working", cues: [cue] };
  };
  c.askDecision = async () => ({ subtitles: [track] });
  c.fetch = async () => ({ ok: true, text: async () => "WEBVTT\n\n00:37:36.000 --> 00:38:39.000\nCaption" });
  await c.aiCaptionStartPlayback(); await flush();
  c.aiCaptionShift(500);
  assert.equal(h.incumbent._aiCaptionTrack.cues[0].startTime, 56.5);
  complete = true;
  await h.advance(2500);
  assert.equal(releases, 1);
  assert.equal(h.incumbent._vsubs.cues[0].startTime, 56.5);
  h.expose(); await flush();
  assert.equal(h.successor._vsubs.cues[0].startTime, 2256.5);
  h.rollback(); await flush();
  assert.equal(h.incumbent._vsubs.cues[0].startTime, 56.5);
  c.AUTH_GENERATION++;
  await c.attachPlaybackSubtitle(h.incumbent, h.p, 7);
  assert.equal(h.incumbent._vsubs.cues[0].startTime, 56, "a new account has its own timing");
  c.AUTH_GENERATION--;
  h.p.subs = [{ ...track, downloaded_subtitle_id: "b".repeat(64) }];
  c.rememberPlaybackSelection("subtitle", 7);
  await c.attachPlaybackSubtitle(h.incumbent, h.p, 7);
  assert.equal(h.incumbent._vsubs.cues[0].startTime, 56, "a different track at this ordinal has its own timing");
});

test("page hide sends one authenticated keepalive for the viewer, including a late start receipt", async () => {
  for (const scenario of ["stop", "pagehide", "late", "new account"]) {
    const h = captionHarness(), c = h.context, start = deferred(), requests = [];
    Object.assign(c, {
      API: "/api/v1", TOKEN: "test-viewer", WATCH_CLOSE_PROMISE: Promise.resolve(), beginPlaybackPreparation() {},
      readAfterRequest: () => ({ index: "" }), forgetReadAfter() {}, observeDiagnosticRequest() {}, releaseWaitingSessions() {},
      fetch: async (url, options) => { requests.push({ url, ...options }); return { ok: true, status: 204 }; },
    });
    for (const [file, name] of [["core/api.js", "startupRemainingHeaders"], ["core/api.js", "diagnosticRouteFor"],
      ["core/api.js", "observeDiagnosticResponse"], ["core/api.js", "api"],
      ["player/stats.js", "closePlayer"], ["player/transport.js", "closeVodForPageHide"]])
      vm.runInContext(source(file, name), c);
    const release = c.api, operation = { id: "caption-op", route: "audio", state: "working" };
    let playbackId;
    c.api = async (path, options = {}) => {
      if (options.method === "POST") { playbackId = options.body.playback_id; return start.promise; }
      if (options.method === "DELETE") return release(path, options);
      return { ...operation, cues: [] };
    };
    const starting = c.aiCaptionStartPlayback(); await flush();
    if (scenario === "stop" || scenario === "pagehide") { start.resolve(operation); await starting; }
    if (scenario === "stop") c.aiCaptionStopPlayback(); else c.closeVodForPageHide();
    if (scenario === "new account") c.AUTH_GENERATION++;
    start.resolve(operation); await starting; await flush();
    if (scenario === "new account") { assert.equal(requests.length, 0); continue; }
    assert.equal(requests.length, 1);
    const [request] = requests;
    assert.equal(request.url, `/api/v1/ai-subtitles/operations/caption-op/viewer?playback_id=${playbackId}`);
    assert.equal(request.method, "DELETE");
    assert.equal(request.headers.authorization, "Bearer test-viewer");
    assert.equal(request.body, null);
    assert.equal(request.keepalive, scenario !== "stop");
  }
});

test("a stalled saved response body expires while live cues and the viewer keep advancing", async () => {
  const h = captionHarness(), c = h.context, id = "a".repeat(64), reads = [], renewals = [];
  const operation = { id: "op", route: "audio", state: "complete" };
  let polls = 0, releases = 0;
  c.Date = { now: c.performance.now };
  c.api = async (_path, { method } = {}) => {
    if (method === "POST") return operation;
    if (method === "PUT") { renewals.push(c.Date.now()); return operation; }
    if (method === "DELETE") { releases++; return; }
    return { ...operation, track_id: id, cues: [{ start_ms: 2256000, end_ms: 2319000, text: String(++polls) }] };
  };
  c.askDecision = async () => ({ subtitles: [{ index: 1, downloaded_subtitle_id: id }] });
  c.fetch = async (_, { signal }) => {
    const body = deferred(); reads.push({ signal, body });
    return { ok: true, text: () => body.promise };
  };
  await c.aiCaptionStartPlayback();
  await flush();
  for (let n = 0; n < 3; n++) {
    assert.equal(h.incumbent._aiCaptionTrack.cues[0].text, String(n + 1));
    await h.advance(2000);
    assert.equal(reads[n].signal.aborted, true);
    await h.advance(2500);
  }
  assert.equal(renewals.length, 2);
  assert.ok(renewals[1] - renewals[0] < 15000);
  reads[0].body.resolve("WEBVTT\n");
  await flush();
  assert.equal(releases, 0);
  assert.equal(h.incumbent._vsubs, undefined);
  assert.equal(h.incumbent._aiCaptionTrack.mode, "showing");
  c.aiCaptionStopPlayback();
  assert.equal(reads.at(-1).signal.aborted, true);
});

for (const route of ["viewer", "cues"]) for (const [status, code] of [[409, "source_changed"], [404, null]])
test(`${code || status} on ${route} retires the exact live viewer`, async () => {
  const h = captionHarness(), c = h.context, releases = [];
  const operation = { id: "changed", route: "audio", state: "working" };
  let changed = false, reads = 0, playbackId;
  c.api = async (path, { method, body } = {}) => {
    if (method === "POST") { playbackId = body.playback_id; return operation; }
    if (method === "DELETE") { releases.push(path); return; }
    if (changed && path.includes("/" + route))
      throw Object.assign(new Error("This operation is unavailable"), { status, code });
    if (method === "PUT") return operation;
    reads++;
    return { ...operation, cues: [{ start_ms: 2256000, end_ms: 2319000, text: "old source" }] };
  };
  await c.aiCaptionStartPlayback(); await flush();
  assert.equal(h.incumbent._aiCaptionTrack.mode, "showing");
  changed = true;
  if (route === "viewer") h.incumbent.dispatchEvent(new Event("seeked"));
  else await h.advance(2500);
  await flush();
  assert.deepEqual(releases, [`/ai-subtitles/operations/changed/viewer?playback_id=${playbackId}`]);
  assert.equal(h.incumbent._aiCaptionTrack.mode, "disabled");
  await h.advance(20000);
  assert.equal(reads, 1);
});

test("a downloaded track that disappears ends selection without renewing a viewer", async () => {
  const h = captionHarness(), c = h.context;
  const operation = { id: "downloaded", route: "download", state: "complete", track_index: 4 };
  const methods = [];
  c.api = async (_path, { method = "GET" } = {}) => {
    methods.push(method);
    return operation;
  };
  c.askDecision = async () => ({ subtitles: [{ index: 4 }] });
  c.fetch = async () => ({ ok: false, status: 404 });
  await c.aiCaptionStartPlayback(); await flush();
  await h.advance(20000);
  assert.deepEqual(methods, ["POST", "GET"]);
  assert.equal(vm.runInContext("AI_CAPTION_PLAYBACK", c), null);
});

for (const accepted of [false, true]) test(`selecting AI over a burn waits for its ${accepted ? "accepted" : "refused"} subtitle-off reopen`, async () => {
  const h = captionHarness(), c = h.context, starts = [];
  enableCaptionReplacement(h);
  Object.assign(h.p, { burnedSub: 2, curSub: 2, subs: [{ index: 2 }], meta: {} });
  const attachment = h.p.mediaAttachment;
  Object.assign(c, { PENDING_ATTEMPT_REASON: "", PENDING_DEFAULT_SUB_OFF: false, endWait() {},
    beginPlaybackControlSeek() {}, supersedePlaybackControlIntent() {}, restartPendingPlaybackOpen: () => false,
    watchAccept() {}, samplePlaybackPresentationClock() {}, armPlaybackSampling() {}, playerActivity() {} });
  c.PlaybackPolicy.subtitleBurnAction = () => "off";
  for (const name of ["setSub", "burnSub"]) vm.runInContext(source("player/audio-sync.js", name), c);
  vm.runInContext(source("player/decode-tiers.js", "finishPlayAttach"), c);
  let attempt;
  c.play = (id, title, resume, duration, meta) => {
    attempt = c.beginPlayAttempt(id, title, resume, duration, meta);
  };
  c.api = async (_path, { method, body }) => {
    assert.equal(method, "POST");
    starts.push(body);
    throw Error("Capacity");
  };
  await c.aiCaptionStartPlayback("audio", "fr");
  assert.equal(c.PENDING_ATTEMPT_REASON, "subtitle-off");
  assert.equal(starts.length, 0);
  const next = { ...h.p, mediaAttachment: { audioOrdinal: 0 }, retainedCaptionAttachment: null,
    curSub: -1, burnedSub: null, captionIntentSerial: 0 };
  c.PLAYER = next;
  if (accepted) {
    c.finishPlayAttach({ ...attempt, fileId: next.fileId, video: h.incumbent }, { applied: {} }, next, () => true);
    await flush();
    assert.equal(starts.length, 1);
    assert.equal(starts[0].spoken_language, "fr");
    assert.equal(starts[0].route, "audio");
  } else {
    attempt.failPreparation(Error("refused"), {});
    await flush();
    assert.equal(starts.length, 0);
    assert.equal(c.playbackCaptionAttachment(c.PLAYER), attachment);
  }
});

for (const playlist of ["index", "master"]) test(`prepared ${playlist} uses stable WebVTT and restores the predecessor's rendition on rollback`, async () => {
  const h = captionHarness(), { p } = h;
  h.state.playlistUrl = `/api/v1/hls/${h.state.sessionId}/${playlist}.m3u8`;
  const saved = { index: 7, native: true, downloaded_subtitle_id: "a".repeat(64) };
  const catalog = [saved];
  p.subs = catalog; p.curSub = saved.index; p.mediaAttachment.nativeSubtitles = catalog;
  h.expose();
  await flush();
  assert.equal(h.successor.appended.src, `/api/v1/files/${p.fileId}/subs/stored.vtt?track_id=${saved.downloaded_subtitle_id}`);
  assert.equal(p.hls.subtitleTrack, -1, "the successor shows none of its own renditions");
  h.rollback();
  assert.equal(p.mediaAttachment.nativeSubtitles, catalog);
  assert.equal(p.hls.subtitleTrack, 0);
});

for (const native of [true, false]) test(`${native ? "native" : "MSE"} successor waiting does not replace healthy incumbent observations or its origin`, async () => {
  const h = harness({ native }); await flush(); h.expose();
  assert.equal(h.context.document.getElementById("video"), h.successor);
  const captured = h.reporter.capture().snapshot;
  assert.equal(captured.render_state, "rendering");
  assert.equal(captured.position_ms, 2257000);
  assert.equal(captured.buffered_through_ms, 2290000);
  assert.equal(captured.observed_download_bps, native ? null : 9000000);
  h.context.notifyPlaybackControl("stalled", { decoder_state: "starved" });
  await h.advance(250);
  assert.equal(h.sent[1].request.render_state, "rendering");
  assert.equal(h.sent[1].request.position_ms, 2257000);
  assert.equal(h.sent[1].request.generation, ownerGeneration);
  h.reporter.stop();
});

test("actual incumbent waiting remains visible and advances to stalled during successor exposure", async () => {
  const h = harness(); await flush();
  h.incumbent.readyState = 2; h.p.waitAt = 93000;
  h.expose();
  assert.equal(h.reporter.capture().snapshot.render_state, "waiting");
  await h.advance(1100);
  assert.equal(h.reporter.capture().snapshot.render_state, "stalled");
  h.incumbent.readyState = 4;
  assert.equal(h.reporter.capture().snapshot.render_state, "rendering");
  h.reporter.stop();
});

test("first-frame commit freezes the incumbent capture before its actual physical retirement", async () => {
  const held = deferred();
  const h = harness({ send: (request, count) => count === 1 ? Promise.resolve(answer(request)) : held.promise });
  await flush(); h.expose(); h.prove();
  const final = h.reporter.terminalCapture;
  assert.ok(final); assert.equal(final.snapshot.acknowledgement.state, "committed");
  assert.equal(final.snapshot.position_ms, 2257000);
  assert.equal(final.snapshot.acknowledgement.committed_media_origin_ms, 0);
  h.retire();
  assert.equal(h.incumbent.readyState, 0); assert.equal(h.incumbent.currentTime, 0);
  assert.equal(h.state.predecessor, null);
  assert.strictEqual(h.reporter.capture(), final);
  h.context.notifyPlaybackControl("stalled");
  await h.advance(250);
  assert.equal(h.sent[1].request.position_ms, 2257000);
  assert.equal(h.sent[1].request.render_state, "rendering");
  held.resolve(answer(h.sent[1].request)); await flush();
  assert.equal(h.p.controlReporter, null, "accepted commit detaches the old reporter synchronously");
  await h.advance(250);
  assert.deepEqual(h.sent.slice(2).map(item => item.request.acknowledgement?.state), ["switched"]);
  assert.equal(h.sent[2].request.position_ms, 2257000);
  assert.equal(h.reporter.stopped, true);
});

test("an incumbent FEL receipt cannot settle the prepared successor's enhancement chip", async () => {
  const bootstrap = { protocol: control.PROTOCOL, generation: "77777777-7777-4777-8777-777777777777",
    url: `/api/v1/hls/${nextSession}/control`, control_epoch: 1,
    next_exchange_ms: 1000, lease_timeout_ms: 300000 };
  let successorApplied = false;
  const h = harness({ successorBootstrap: bootstrap, send: request => Promise.resolve(answer(request,
    request.generation === ownerGeneration || successorApplied
      ? { effective_processing: { fel_contributed: true } } : {})) });
  for (const name of ["clearEffectiveProcessing", "nextEnhancementStatus", "setPlayerEnhancementStatus"])
    vm.runInContext(source("detail/dynamic-range.js", name), h.context);
  h.state.enhancementStatus = { stage: "preparing" };
  h.state.enhancementIntent = h.p.controlIntentGeneration;
  h.state.enhancement = { active: ["FEL"], requires_effective_processing: true };
  await flush();
  assert.equal(h.p.effectiveProcessing.fel_contributed, true);
  assert.equal(h.p.enhancementStatus, null);
  h.expose();
  assert.equal(h.p.effectiveProcessing, null);
  assert.equal(h.p.enhancementStatus.stage, "preparing");
  h.prove(); h.retire();
  await h.advance(250); await h.advance(0);
  assert.equal(h.p.controlReporter.bootstrap.generation, bootstrap.generation);
  assert.equal(h.p.enhancementStatus.stage, "preparing");
  successorApplied = true;
  await h.advance(1100);
  assert.equal(h.p.effectiveProcessing.fel_contributed, true);
  assert.equal(h.p.enhancementStatus, null);
  h.p.controlReporter.stop();
});

for (const status of [403, 409]) test(`a control ${status} retires the old owner's enhancement chip`, async () => {
  const generation = "77777777-7777-4777-8777-777777777777";
  const failure = Object.assign(new Error("owner lost"), status === 409
    ? { status, code: "owner_changed", generation, controlEpoch: 2 }
    : { status });
  const h = harness({ send: (request, count) => count === 2
    ? Promise.reject(failure) : Promise.resolve(answer(request)) });
  for (const name of ["clearEffectiveProcessing", "nextEnhancementStatus", "setPlayerEnhancementStatus"])
    vm.runInContext(source("detail/dynamic-range.js", name), h.context);
  await flush();
  h.context.setPlayerEnhancementStatus(h.p, { stage: "preparing" });
  await h.advance(1100);
  assert.equal(h.p.enhancementStatus, null);
  assert.equal(h.reporter.stopped, status === 403);
  if (status === 409) assert.equal(h.reporter.bootstrap.generation, generation);
  h.reporter.stop();
});

for (const proven of [false, true]) test(`old progress responses cannot publish predecessor processing or prepare actions after ${proven ? "first-frame proof and retirement" : "exposure"}`, async () => {
  const held = deferred(); const h = harness({ send: () => held.promise }); h.expose();
  if (proven) { h.prove(); h.retire(); }
  const visibleReport = { successor: true }; h.p.effectiveProcessing = visibleReport;
  const request = h.sent[0].request;
  held.resolve(answer(request, { effective_processing: { predecessor: true }, action: {
    type: "prepare", action_id: actionId, session_id: nextSession,
    playlist_url: `/api/v1/hls/${nextSession}/index.m3u8`, media_origin_ms: 0,
    effective_selection: { quality_auto: true, height: 2160, audio_track: null, subtitle_burn: null,
      audio_offset_ms: 0, codec: "server_selected", dynamic_range: "dolby_vision" },
  } })); await flush();
  assert.strictEqual(h.p.effectiveProcessing, visibleReport);
  assert.equal(h.handled.length, 0);
  assert.equal(h.reporter.stopped, false);
  h.reporter.stop();
});

test("Shared lost commit response retries the exact final instead of reopening", async () => {
  let attempts = 0;
  const h = harness({ shared: true, send: request => {
    if (request.acknowledgement?.state === "committed" && ++attempts === 1)
      return Promise.reject(Object.assign(new Error("lost response"), { retryAfterMs: 250 }));
    return Promise.resolve(answer(request));
  } });
  await flush(); h.expose(); h.prove(); h.retire(); await h.advance(250);
  assert.equal(h.recovered.length, 0);
  assert.equal(h.reporter.stopped, false);
  await h.advance(250);
  assert.strictEqual(h.sent[1].request, h.sent[2].request);
  assert.equal(h.recovered.length, 0);
  assert.equal(h.reporter.stopped, true);
  assert.equal(h.p.fileContext.session_id, nextSession);
});

test("teardown settles frozen commit then end despite a lost commit response and disposed incumbent", async () => {
  let attempts = 0;
  const h = harness({ send: request => {
    if (request.acknowledgement?.state === "committed" && ++attempts === 1)
      return Promise.reject(Object.assign(new Error("lost response"), { retryAfterMs: 250 }));
    return Promise.resolve(answer(request));
  } });
  await flush(); h.expose(); h.prove(); h.retire();
  h.context.stopPlaybackControl(h.p);
  h.p.mediaAttachment = null; h.p.sessionId = null;
  await h.advance(250);
  assert.equal(h.sent.length, 2);
  assert.equal(h.sent[1].request.demand, "active");
  await h.advance(250);
  assert.strictEqual(h.sent[1].request, h.sent[2].request);
  await h.advance(250);
  const ending = h.sent[3].request;
  assert.equal(ending.demand, "end"); assert.equal(ending.acknowledgement, null);
  assert.equal(ending.position_ms, 2257000); assert.equal(ending.render_state, "rendering");
  assert.equal(ending.generation, ownerGeneration);
  assert.equal(h.reporter.stopped, true);
  const sent = h.sent.length; await h.advance(5000); assert.equal(h.sent.length, sent);
});

test("failed first-frame proof rolls observation ownership back to the incumbent", async () => {
  const h = harness(); await flush();
  h.p.mediaAttachment.qualityRange = "hdr10";
  h.p.qualityCandidates = [{ id: "planned", grade: "sdr", route: "encode" }];
  h.state.selection = { candidate_id: "planned" };
  h.expose();
  assert.equal(h.p.deliveredRange, "sdr", "legacy playback metadata retains the catalog estimate");
  assert.equal(h.p.mediaAttachment.qualityRange, null, "an ungraded successor cannot borrow its catalog estimate");
  h.rollback();
  assert.equal(h.p.mediaAttachment.qualityRange, "hdr10", "rollback restores the incumbent's range evidence");
  assert.equal(h.context.document.getElementById("video"), h.incumbent);
  assert.equal(h.p.sessionId, oldSession); assert.equal(h.p.offset, 2200);
  assert.equal(h.p.preparedCommitting, null);
  const view = h.reporter.capture().snapshot;
  assert.equal(view.render_state, "rendering"); assert.equal(view.position_ms, 2257000);
  assert.equal(view.acknowledgement.state, "failed");
  assert.equal(h.reporter.terminalCapture, null);
  h.reporter.stop();
});

test("a queued earlier action ACK settles before the frozen visible commit", async () => {
  const h = harness(); await flush();
  h.context.queuePlaybackControlAcknowledgement(h.p,
    "66666666-6666-4666-8666-666666666666", "aborted");
  h.expose(); h.prove(); h.retire();
  await h.advance(250); await h.advance(250); await h.advance(250);
  assert.deepEqual(h.sent.slice(1).map(item => item.request.acknowledgement?.state),
    ["aborted", "committed", "switched"]);
  assert.equal(h.p.controlAcknowledgements.length, 0);
  assert.equal(h.reporter.stopped, true);
});

for (const failure of ["410", "terminal", "accepted_end"]) test(`${failure} during exposure rolls back and fences a late first frame`, async () => {
  const held = deferred();
  const h = harness({ send: () => held.promise });
  if (failure === "accepted_end") {
    // The held request must be a real END request, authored before exposure.
    h.reporter.stop();
    h.incumbent.ended = true; h.incumbent.currentTime = 5000; h.p.durMs = 7200000;
    h.context.startPlaybackControl(h.incumbent, h.p, { protocol: control.PROTOCOL,
      url: `/api/v1/hls/${oldSession}/control`, generation: ownerGeneration,
      control_epoch: 1, next_exchange_ms: 1000, lease_timeout_ms: 300000 });
    h.reporter = h.p.controlReporter;
    assert.equal(h.sent[1].request.demand, "end");
  }
  h.expose();
  if (failure === "410") held.reject(Object.assign(new Error("ended"), {
    status: 410, code: "session_ended", terminalReason: "replaced",
  }));
  else held.resolve(answer(h.sent.at(-1).request, failure === "terminal"
    ? { action: { type: "terminal", code: "producer_failed", message: "source ended" } } : {}));
  await flush();
  assert.equal(h.p.preparedCommitting, null);
  assert.equal(h.state.frameCancelled, true);
  assert.equal(h.context.document.getElementById("video"), h.incumbent);
  assert.equal(h.p.sessionId, oldSession);
  assert.equal(h.reporter.stopped, true);
  h.prove();
  assert.equal(h.p.preparedControlPending, undefined);
  assert.equal(h.p.controlAcknowledgements.some(ack => ack.state === "committed"), false);
  assert.equal(h.state.state, "failed");
});

test("older queued ACK and ended incumbent remain active until the visible commit settles", async () => {
  const h = harness(); await flush();
  h.context.queuePlaybackControlAcknowledgement(h.p,
    "66666666-6666-4666-8666-666666666666", "aborted");
  h.expose();
  h.incumbent.ended = true; h.incumbent.currentTime = 5000;
  h.prove(); h.retire();
  await h.advance(250); await h.advance(250); await h.advance(250);
  const final = h.sent.slice(1).map(item => item.request);
  assert.deepEqual(final.map(request => request.acknowledgement?.state), ["aborted", "committed", "switched"]);
  assert.deepEqual(final.map(request => request.demand), ["active", "active", "active"]);
  assert.equal(h.p.controlAcknowledgements.length, 0);
  assert.equal(h.reporter.stopped, true);
});

test("owner_changed on the frozen visible commit is surfaced without retargeting", async () => {
  const h = harness({ shared: true, send: request => request.acknowledgement?.state === "committed"
    ? Promise.reject(Object.assign(new Error("owner moved"), { status: 409, code: "owner_changed",
      generation: "77777777-7777-4777-8777-777777777777", controlEpoch: 2 }))
    : Promise.resolve(answer(request)) });
  await flush(); h.expose(); h.prove(); h.retire(); await h.advance(250);
  assert.equal(h.recovered.length, 1);
  assert.equal(h.reporter.bootstrap.generation, ownerGeneration);
  assert.equal(h.reporter.stopped, true);
  assert.equal(h.sent[1].request.generation, ownerGeneration);
});

test("terminal response to the final commit cannot settle or start the successor", async () => {
  const bootstrap = { protocol: control.PROTOCOL, generation: "77777777-7777-4777-8777-777777777777",
    url: `/api/v1/hls/${nextSession}/control`, control_epoch: 1,
    next_exchange_ms: 1000, lease_timeout_ms: 300000 };
  const h = harness({ shared: true, successorBootstrap: bootstrap, send: request =>
    Promise.resolve(answer(request, request.acknowledgement?.state === "committed"
      ? { action: { type: "terminal", code: "producer_failed", message: "source ended" } } : {})) });
  await flush(); h.expose(); h.prove(); h.retire(); await h.advance(250);
  assert.equal(h.recovered.length, 1);
  assert.equal(h.p.fileContext.session_id, oldSession);
  assert.ok(h.p.preparedControlPending, "the terminal answer did not consume the successful-commit settlement");
  assert.equal(h.reporter.stopped, true);
  await h.advance(0);
  assert.equal(h.sent.some(item => item.url === bootstrap.url), false);
});

for (const lost of ["aborted", "committed"]) test(`close drains older ACK then commit then END when ${lost} response is lost`, async () => {
  let lostOnce = false;
  const h = harness({ send: request => {
    if (request.acknowledgement?.state === lost && !lostOnce) {
      lostOnce = true;
      return Promise.reject(Object.assign(new Error("lost response"), { retryAfterMs: 250 }));
    }
    return Promise.resolve(answer(request));
  } });
  await flush();
  h.context.queuePlaybackControlAcknowledgement(h.p,
    "66666666-6666-4666-8666-666666666666", "aborted");
  h.expose(); h.prove(); h.retire(); h.context.stopPlaybackControl(h.p);
  h.p.mediaAttachment = null; h.p.sessionId = null;
  for (let turn = 0; turn < 5; turn++) await h.advance(250);
  const requests = h.sent.slice(1).map(item => item.request);
  const states = requests.map(request => request.acknowledgement?.state || "end");
  assert.deepEqual(states, lost === "aborted"
    ? ["aborted", "aborted", "committed", "end"]
    : ["aborted", "committed", "committed", "end"]);
  const retry = lost === "aborted" ? 0 : 1;
  assert.strictEqual(requests[retry], requests[retry + 1]);
  assert.deepEqual(requests.map(request => request.demand), ["active", "active", "active", "end"]);
  assert.equal(requests.every(request => request.position_ms === 2257000), true);
  assert.equal(requests.every(request => request.generation === ownerGeneration), true);
  assert.equal(h.reporter.stopped, true);
});

test("ready incumbent retains its authored failed HLS observation during successor exposure", async () => {
  const h = harness(); await flush();
  h.p.controlRenderOverride = "failed";
  h.p.controlObservationOverride = { decoder_state: "failed", error_code: "network",
    error_detail: "fragment load fatal" };
  assert.equal(h.incumbent.readyState, 4);
  h.expose();
  const observation = h.reporter.capture().snapshot;
  assert.equal(observation.render_state, "failed");
  assert.equal(observation.observation.decoder_state, "failed");
  assert.equal(observation.observation.error_code, "network");
  assert.equal(observation.observation.error_detail, "fragment load fatal");
  h.reporter.stop();
});

test("ready incumbent retains its authored stalled verdict during successor exposure", async () => {
  const h = harness(); await flush();
  h.p.controlRenderOverride = "stalled";
  assert.equal(h.incumbent.readyState, 4);
  h.expose();
  assert.equal(h.reporter.capture().snapshot.render_state, "stalled");
  h.reporter.stop();
});

test("paused source keeps hold and zero rate through an older ACK and final commit", async () => {
  const h = harness(); await flush();
  h.context.queuePlaybackControlAcknowledgement(h.p,
    "66666666-6666-4666-8666-666666666666", "aborted");
  h.p.wantsPlayback = false; h.incumbent.paused = true; h.incumbent.playbackRate = 0;
  h.expose(); h.prove(); h.retire();
  await h.advance(250); await h.advance(250); await h.advance(250);
  const requests = h.sent.slice(1).map(item => item.request);
  assert.deepEqual(requests.map(request => request.acknowledgement?.state), ["aborted", "committed", "switched"]);
  assert.deepEqual(requests.map(request => request.demand), ["hold", "hold", "hold"]);
  assert.deepEqual(requests.map(request => request.playback_rate), [0, 0, 0]);
  assert.equal(h.p.controlAcknowledgements.length, 0);
  assert.equal(h.reporter.stopped, true);
});

for (const lost of [false, true]) for (const closing of [false, true])
  test(`Shared in-flight ABORT settles once before commit${closing ? " then close" : ""}${lost ? " with exact retry" : ""}`, async () => {
    const held = deferred();
    let abortedSequence = null, abortedSends = 0;
    const h = harness({ shared: true, send: request => {
      if (request.acknowledgement?.state === "aborted") {
        if (abortedSequence !== null && request.sequence !== abortedSequence)
          return Promise.reject(Object.assign(new Error("duplicate ABORT at new sequence"), { status: 409, code: "stale_control" }));
        abortedSequence = request.sequence;
        if (++abortedSends === 1) return held.promise;
      }
      return Promise.resolve(answer(request));
    } });
    await flush();
    h.context.queuePlaybackControlAcknowledgement(h.p,
      "66666666-6666-4666-8666-666666666666", "aborted");
    await h.advance(250);
    const earlier = h.sent.at(-1).request;
    assert.equal(earlier.acknowledgement.state, "aborted");
    h.expose(); h.prove(); h.retire();
    if (closing) {
      h.context.stopPlaybackControl(h.p);
      h.p.mediaAttachment = null; h.p.sessionId = null;
    }
    if (lost) held.reject(Object.assign(new Error("ABORT answer lost"), {
      status: 429, code: "control_rate_limited", retryAfterMs: 250,
    }));
    else held.resolve(answer(earlier));
    await flush();
    for (let turn = 0; turn < 4; turn++) await h.advance(250);
    const requests = h.sent.slice(1).map(item => item.request);
    const expected = lost ? ["aborted", "aborted", "committed"] : ["aborted", "committed"];
    if (closing) expected.push("end");
    assert.deepEqual(requests.map(request => request.acknowledgement?.state || "end"), expected);
    assert.equal(new Set(requests.filter(request => request.acknowledgement?.state === "aborted")
      .map(request => request.sequence)).size, 1, "Shared never receives a second ABORT sequence");
    if (lost) assert.strictEqual(requests[0], requests[1]);
    assert.equal(h.recovered.length, 0);
    assert.equal(h.reporter.stopped, true);
  });

// The successor's control stays refused, and the predecessor's encoder held,
// until the predecessor is told the viewer has moved.
const successorControl = { protocol: control.PROTOCOL, generation: "77777777-7777-4777-8777-777777777777",
  url: `/api/v1/hls/${nextSession}/control`, control_epoch: 1,
  next_exchange_ms: 1000, lease_timeout_ms: 300000 };
const switchedReports = h => h.sent.filter(item => item.request.acknowledgement?.state === "switched");
async function commitSwitch(h) {
  await flush(); h.expose(); h.prove(); h.retire(); await h.advance(250); await h.advance(0);
}

for (const ended of [false, true]) test(`an accepted commit tells the predecessor once that the viewer switched${ended ? ", even when the title has ended" : ""}`, async () => {
  const h = harness({ successorBootstrap: successorControl });
  await flush(); h.expose();
  if (ended) { h.incumbent.ended = true; h.incumbent.currentTime = 5000; }
  h.prove(); h.retire(); await h.advance(250);
  const commit = h.sent.at(-1).request;
  assert.equal(commit.acknowledgement.state, "committed");
  // The viewer's next choice belongs to the successor, not to this report.
  h.context.playbackControlSelection = () => ({ quality: { mode: "manual", height: 720 }, audio_track: 0,
    subtitle: { mode: "off", track: null }, audio_offset_ms: 0, codec: "auto", dynamic_range: "auto" });
  await h.advance(0);
  assert.equal(h.p.controlReporter.bootstrap.generation, successorControl.generation);
  for (let turn = 0; turn < 20; turn++) await h.advance(250);
  const [report, ...rest] = switchedReports(h);
  assert.ok(report); assert.equal(rest.length, 0);
  assert.equal(report.url, `/api/v1/hls/${oldSession}/control`);
  assert.equal(report.request.generation, ownerGeneration);
  assert.equal(report.request.sequence, commit.sequence + 1);
  assert.deepEqual({ ...report.request.acknowledgement }, { action_id: actionId, state: "switched",
    first_frame_unix_ms: commit.acknowledgement.first_frame_unix_ms });
  assert.deepEqual(report.request.selection, commit.selection);
  assert.equal(report.request.demand, "active", "the server refuses this word beside end");
  assert.deepEqual([...report.request.supported_actions], ["hold", "retry_resource", "terminal"]);
  assert.equal(h.sent.filter(item => item.request.generation === ownerGeneration).at(-1), report,
    "nothing follows it on the predecessor");
  assert.equal(h.reporter.stopped, true);
  h.p.controlReporter.stop();
});

test("an older server refusing the switch report is asked once and the successor is untouched", async () => {
  const h = harness({ successorBootstrap: successorControl, send: request =>
    request.acknowledgement?.state === "switched"
      ? Promise.reject(Object.assign(new Error("bad request"), { status: 400 }))
      : Promise.resolve(answer(request)) });
  await commitSwitch(h);
  for (let turn = 0; turn < 20; turn++) await h.advance(250);
  assert.equal(switchedReports(h).length, 1);
  assert.equal(h.reporter.stopped, true);
  assert.equal(h.p.controlReporter.bootstrap.generation, successorControl.generation);
  assert.equal(h.p.controlReporter.stopped, false);
  assert.equal(h.p.controlLastError, null);
  assert.equal(h.recovered.length, 0);
  h.p.controlReporter.stop();
});

test("a relay's 503 to the switch report is retried unchanged and only for a bounded time", async () => {
  const h = harness({ successorBootstrap: successorControl, send: request =>
    request.acknowledgement?.state === "switched"
      ? Promise.reject(Object.assign(new Error("relay"), { status: 503, code: "control_unavailable", retryAfterMs: 500 }))
      : Promise.resolve(answer(request)) });
  await commitSwitch(h);
  for (let turn = 0; turn < 12; turn++) await h.advance(250);
  const reports = switchedReports(h), first = reports[0].request;
  assert.ok(reports.every(item => item.request === first), "one exchange, replayed exactly");
  assert.equal(h.reporter.stopped, true);
  for (let turn = 0; turn < 20; turn++) await h.advance(250);
  assert.equal(switchedReports(h).length, reports.length);
  h.p.controlReporter.stop();
});

test("a refused commit never claims the viewer switched, and a Shared one has no drain to release", async () => {
  const refused = harness({ successorBootstrap: successorControl, send: request =>
    request.acknowledgement?.state === "committed"
      ? Promise.reject(Object.assign(new Error("gone"), { status: 410, code: "session_ended" }))
      : Promise.resolve(answer(request)) });
  const shared = harness({ shared: true, successorBootstrap: successorControl });
  for (const h of [refused, shared]) {
    await commitSwitch(h);
    for (let turn = 0; turn < 8; turn++) await h.advance(250);
    assert.equal(switchedReports(h).length, 0);
    assert.equal(h.reporter.stopped, true);
    h.p.controlReporter?.stop();
  }
});
