"use strict";

const assert = require("node:assert/strict");
const { test } = require("node:test");
const vm = require("node:vm");
const { shellSource } = require("./shell-source.js");

function source(name) {
  const html = shellSource().bodyScript;
  const start = html.search(new RegExp(`(?:async )?function ${name}\\(`));
  assert.ok(start >= 0, `missing shipped ${name}`);
  return html.slice(start, html.indexOf("\n}", start) + 2);
}

test("AI completion selects the stable track after subtitle indices move", async () => {
  const selected = [], retired = [];
  const tracks = [
    { index: 4, downloaded_subtitle_id: "different" },
    { index: 6, downloaded_subtitle_id: "completed" },
  ];
  const session = { file: { id: 3 }, player: {}, controller: new AbortController() };
  const context = vm.createContext({
    AbortController, setTimeout, clearTimeout,
    askDecision: async () => ({ subtitles: tracks }),
    subUrl: (index, track) => { assert.equal(track, tracks[1]); return "/saved"; },
    fetch: async () => ({ ok: true, text: async () => "WEBVTT\n" }),
    renderPlaybackVtt: () => true,
    translationSelectSource: (_, index) => selected.push(index),
    rememberPlaybackSelection() {}, notifyPlaybackControl() {}, aiCaptionRetirePlayback: () => retired.push(true),
  });
  vm.runInContext(source("aiCaptionUseStored"), context);
  assert.equal(await context.aiCaptionUseStored(session, {
    state: "complete", track_id: "completed", track_index: 4,
  }, () => true), true);
  assert.deepEqual(selected, [6]);
  assert.deepEqual(retired, [true]);
  assert.equal(session.player.subs, tracks);
});

test("item refresh preserves a provider selection across an unrelated AI deletion", async () => {
  const provider = { index: 1, native: true, text: true, downloaded_subtitle_id: "provider:42" };
  const player = { started: true, curSub: 1, captionIntentSerial: 5, preplay: { subtitle: 1 },
    subs: [provider, { index: 2, downloaded_subtitle_id: "deleted" }] };
  const file = { id: 3, subtitle_streams: [{ index: 2, track_id: "deleted" }] };
  const itemRows = [{ index: 1, codec: "webvtt" }];
  const fresh = [{ ...provider, default: false }];
  const actions = {};
  const panel = { replaceChildren() {}, appendChild(button) { actions[button.textContent] = button.invoke; } };
  const control = { dataset: { aiCaptionTrack: "2" }, addEventListener(_, fn) { actions.manage = fn; } };
  const status = { isConnected: true };
  const mount = { isConnected: true,
    querySelector: selector => ({ "[data-ai-caption-actions]": panel, "[data-ai-caption-status]": status })[selector],
    querySelectorAll: () => [control] };
  const c = vm.createContext({
    PLAYER: player, WATCH: { page: { id: 5 } }, AUTH_GENERATION: 1,
    AI_CAPTION_ITEM: new WeakMap(), AI_CAPTION_OPTIONS: new WeakMap(), aiCaptionLocal: () => true,
    aiCaptionActive: () => false, watchCurrentFile: () => file, watchRenderLedger() {},
    playbackFileApiPath: (_, path) => path, document: { createElement: () => ({
      addEventListener(_, fn) { this.invoke = fn; },
    }) },
    api: async (path, options) => {
      if (options) { assert.equal(options.method, "DELETE"); assert.equal(path, "subtitles/2"); return; }
      assert.equal(path, "/items/5"); return { files: [{ id: 3, subtitle_streams: itemRows }] };
    },
    samePlaybackFile: () => true, playbackFileContextForFile: file => file.id,
    askDecision: async (_file, _force, selection) => { assert.equal(selection.subtitle, -1); return { subtitles: fresh }; },
    setSub: () => assert.fail("provider selected a different track"),
  });
  vm.runInContext(source("aiCaptionRefreshPlayerTracks"), c);
  vm.runInContext(source("aiCaptionBindItem"), c);
  c.aiCaptionBindItem({ querySelector: () => mount }, file);
  actions.manage();
  await actions.Delete();
  assert.equal(file.subtitle_streams, itemRows);
  assert.equal(player.subs, fresh);
  assert.equal(player.curSub, 1);
  assert.equal(player.captionIntentSerial, 5);
});

test("preplay Delete resolves a retained provider and leaves the latest manual Off alone", async () => {
  const first={index:3,track_id:"ai"}, spanish={index:4,track_id:"provider:9"}, french={index:5,track_id:"provider:10"};
  const before=[first,spanish,french], after=[{...spanish,index:3},{...french,index:4}];
  const file={id:3,subtitle_streams:before}, page={id:5,files:[file]};
  const actions={}, panel={replaceChildren(){},appendChild(button){actions[button.textContent]=button.invoke;}};
  const control={dataset:{aiCaptionTrack:"3"},addEventListener(_,fn){actions.manage=fn;}};
  const mount={isConnected:true,querySelector:selector=>({"[data-ai-caption-actions]":panel,
    "[data-ai-caption-status]":{isConnected:true}})[selector],querySelectorAll:()=>[control]};
  let itemRead;
  const c=vm.createContext({
    PREPLAY:{},PLAYER:null,WATCH:{},WATCH_ITEM_PAGE:page,location:{hash:"#/item/5"},AUTH_GENERATION:1,
    AI_CAPTION_ITEM:new WeakMap(),AI_CAPTION_OPTIONS:new WeakMap(),aiCaptionLocal:()=>true,aiCaptionActive:()=>false,
    playbackFileKey:String,playbackFileContextForFile:f=>f.id,prePlayPreview(){},
    playbackFileApiPath:(_,path)=>path,document:{createElement:()=>({addEventListener(_,fn){this.invoke=fn;}})},
    api:async(path,options)=>{if(options){assert.equal(path,"subtitles/3");return;} return new Promise(resolve=>{itemRead=()=>resolve({files:[{id:3,subtitle_streams:after}]});});},
  });
  for(const fn of ["setPrePlay","aiCaptionRefreshPreplay","aiCaptionRefreshPlayerTracks","aiCaptionBindItem"])
    vm.runInContext(source(fn),c);
  c.aiCaptionBindItem({querySelector:()=>mount},file,page);
  const remove=async manualOff=>{
    actions.manage();
    const done=actions.Delete();
    await new Promise(resolve=>setImmediate(resolve));
    if(manualOff)c.setPrePlay(3,"subtitle","-1");
    itemRead();
    await done;
  };
  c.setPrePlay(3,"audio","1");
  c.setPrePlay(3,"subtitle","4","provider:9");
  await remove(false);
  assert.deepEqual({...c.PREPLAY["3"]},{audio:1,subtitle:3,subtitleTrackId:"provider:9"});
  file.subtitle_streams=before;
  c.setPrePlay(3,"subtitle","4","provider:9");
  await remove(true);
  assert.deepEqual({...c.PREPLAY["3"]},{audio:1,subtitle:-1});

  c.setPrePlay(3,"subtitle","3","ai");
  c.aiCaptionRefreshPreplay(file,before,after,3);
  assert.deepEqual({...c.PREPLAY["3"]},{audio:1,subtitle:-1});
  c.setPrePlay(3,"subtitle","4");
  c.aiCaptionRefreshPreplay(file,[first,{index:4}],after,3);
  assert.deepEqual({...c.PREPLAY["3"]},{audio:1,subtitle:-1});
});

test("an AI track reorder carries the current stable choice into a quality reopen", async () => {
  const provider = { index: 2, downloaded_subtitle_id: "provider:42" };
  const ai = { index: 3, downloaded_subtitle_id: "generated" };
  const fresh = [{ ...ai, index: 2 }];
  const player = { started: true, curSub: 2, captionIntent: { kind: "source", index: 2 },
    captionIntentSerial: 5, preplay: { audio: 7, subtitle: 2 }, subs: [provider, ai] };
  let finish;
  const c = vm.createContext({ PLAYER: player, samePlaybackFile: () => true,
    playbackFileContextForFile: file => file.id,
    askDecision: () => new Promise(resolve => { finish = resolve; }),
    document: { getElementById: () => ({ textTracks: [{ mode: "showing" }] }) },
  });
  for (const name of ["aiCaptionRefreshPlayerTracks", "rememberPlaybackSelection", "playbackSelection"])
    vm.runInContext(source(name), c);
  const pending = c.aiCaptionRefreshPlayerTracks(player, { id: 3 }, () => true);
  player.curSub = 3; player.captionIntent = { kind: "source", index: 3 };
  player.captionIntentSerial++; player.preplay.subtitle = 3;
  finish({ subtitles: fresh });
  await pending;
  assert.equal(player.curSub, 2);
  assert.equal(player.captionIntent.index, 2);
  assert.equal(player.captionIntentSerial, 6, "remapping does not issue a new viewer selection");
  assert.equal(c.playbackSelection(player, 3).subtitle, 2);
  assert.equal(c.playbackSelection(player, 3).audio, 7);
});

test("quality reopen resolves a saved subtitle against its own decision after an external catalog change", async () => {
  const id = "a".repeat(64);
  const saved = { index: 3, downloaded_subtitle_id: id, native: true };
  const embedded = { index: 0, native: true };
  const player = { fileId: 3, fileContext: { source_ref: { kind: "local" } }, subs: [saved, embedded] };
  const sent = [];
  let catalog;
  const c = vm.createContext({ PLAYER: player, samePlaybackFile: () => true, qualityForce: () => "auto",
    askDecision: async (_file, _force, selection) => {
      sent.push(selection.subtitle); return { method: "transcode", subtitles: catalog, quality_candidates: [] };
    },
  });
  for (const name of ["rememberPlaybackSelection", "playbackSelection", "decideForPlay",
    "preparePlayOutgoing", "prePlayApplication", "prePlayBurnNeeded", "subNeedsBurn", "nativeHlsSubtitleOrdinal"]) {
    vm.runInContext(source(name), c);
  }
  c.rememberPlaybackSelection("subtitle", 3);
  const timing = { auth: 1, fileId: 3, trackId: id, delayMs: 500 };
  player.preplay.subtitleTiming = timing;
  c.rememberPlaybackSelection("audio", 7);
  const reopen = async () => {
    const attempt = { fileId: 3, selection: c.playbackSelection(player, 3),
      openIsCurrent: () => true, preparation: { run: fn => fn() } };
    const decided = await c.decideForPlay(attempt);
    return c.preparePlayOutgoing(attempt, decided.decision, decided.selection);
  };
  catalog = [{ ...saved, index: 4 }, { ...saved, downloaded_subtitle_id: "other" }, embedded];
  const moved = await reopen();
  assert.equal(moved.applied.textSub, 4);
  assert.equal(moved.preplay.subtitleTrackId, id);
  assert.equal(moved.preplay.subtitleTiming, timing);
  assert.equal(moved.preplay.audio, 7);
  assert.equal(c.nativeHlsSubtitleOrdinal({ ...player, preplay: moved.preplay, subs: catalog }, 4), -1);
  catalog = [catalog[1], embedded];
  const gone = await reopen();
  assert.equal(gone.applied.subtitle, -1);
  assert.equal(gone.preplay.subtitleTrackId, undefined);
  assert.equal(gone.preplay.subtitleTiming, undefined);
  c.rememberPlaybackSelection("subtitle", 0);
  assert.equal((await reopen()).applied.textSub, 0);
  c.rememberPlaybackSelection("subtitle", -1);
  assert.equal((await reopen()).applied.subtitle, -1);
  assert.deepEqual(sent, [-1, -1, 0, -1]);
});

test("AI completion drops a decision that returns after playback changes", async () => {
  let finish;
  let current = true;
  const session = { file: { id: 3 }, player: {}, controller: new AbortController() };
  const context = vm.createContext({
    AbortController, setTimeout, clearTimeout,
    askDecision: () => new Promise(resolve => { finish = resolve; }),
    setSub: () => assert.fail("the retired playback must not attach a subtitle"),
  });
  vm.runInContext(source("aiCaptionUseStored"), context);
  const pending = context.aiCaptionUseStored(session, {
    state: "complete", track_id: "completed",
  }, () => current);
  current = false;
  finish({ subtitles: [{ index: 4, downloaded_subtitle_id: "completed" }] });
  assert.equal(await pending, false);
  assert.equal(session.player.subs, undefined);
});


test("item subtitle actions follow the account's chosen language", () => {
  const context = vm.createContext({
    aiCaptionLocal: () => true,
    langName: language => ({ en: "English", fr: "French", fra: "French" })[language],
    esc: String,
  });
  vm.runInContext(source("aiCaptionItemMarkup"), context);
  const file = {
    id: 3,
    playback_defaults: { subtitle: { preferred_language: "fr" } },
    subtitle_streams: [{ language: "en", forced: false }],
  };
  assert.match(context.aiCaptionItemMarkup(file), /\+ French/);
  assert.doesNotMatch(context.aiCaptionItemMarkup(file), /\+ English/);
  file.subtitle_streams.push({ language: "fra", forced: true });
  assert.match(context.aiCaptionItemMarkup(file), /\+ French/);
  file.subtitle_streams.push({ language: "fra", forced: false });
  assert.doesNotMatch(context.aiCaptionItemMarkup(file), /data-ai-caption-open/);
});

test("newly published WebVTT uses a sidecar until a manifest includes it", () => {
  const embedded = { index: 0, native: true };
  const stored = { index: 1, native: true, downloaded_subtitle_id: "older" };
  const completed = { index: 1, native: true, downloaded_subtitle_id: "completed" };
  const moved = { ...stored, index: 2 };
  const player = {
    subs: [embedded, completed, moved],
    mediaAttachment: { nativeSubtitles: [embedded, stored] },
  };
  const context = vm.createContext({});
  vm.runInContext(source("nativeHlsSubtitleOrdinal"), context);
  assert.equal(context.nativeHlsSubtitleOrdinal(player, completed.index), -1);
  assert.equal(context.nativeHlsSubtitleOrdinal(player, moved.index), 1);
  player.mediaAttachment.nativeSubtitles = player.subs;
  assert.equal(context.nativeHlsSubtitleOrdinal(player, completed.index), 1);
});

test("item AI description and start use the file's selected audio", async () => {
  const handlers = {};
  const calls = [];
  const panel = {
    replaceChildren() {},
    appendChild(button) { handlers.start = button.click; },
    get childElementCount() { return Number(!!handlers.start); },
  };
  const status = { isConnected: true };
  const mount = {
    isConnected: true,
    querySelector: selector => ({
      "[data-ai-caption-actions]": panel,
      "[data-ai-caption-status]": status,
      "[data-ai-caption-open]": {
        addEventListener: (_, callback) => { handlers.open = callback; },
      },
    })[selector],
    querySelectorAll: () => [],
  };
  const file = { id: 3, playback_defaults: { audio: { selected_index: 0 } } };
  const fileContext = { source_ref: { kind: "local", file_id: 3 } };
  const context = vm.createContext({
    AI_CAPTION_ITEM: new WeakMap(),
    AI_CAPTION_OPTIONS: new WeakMap(),
    AUTH_GENERATION: 1,
    WATCH: {},
    watchCurrentFile: () => file,
    aiCaptionLocal: () => true,
    aiCaptionPath: (_, query) => query,
    aiCaptionActive: () => false,
    playbackFileContextForFile: () => fileContext,
    prePlaySelection: key => {
      assert.equal(key, fileContext);
      return { audio: 2 };
    },
    translationUuid: () => "request",
    api: async (query, options) => {
      calls.push(options ? [options.method, options.body.audio_index] : ["GET", query.audio_index]);
      return options ? { state: "failed" } : { allowed: true, route: "audio" };
    },
    document: {
      createElement: () => ({
        addEventListener(_, callback) { this.click = callback; },
      }),
    },
  });
  vm.runInContext(source("aiCaptionReadOptions"), context);
  vm.runInContext(source("aiCaptionBindItem"), context);
  context.aiCaptionBindItem({ querySelector: () => mount }, file);
  await handlers.open();
  handlers.start();
  assert.deepEqual(calls, [["GET", 2], ["POST", 2]]);
});

test("an expired item operation frees the control for another explicit request", async () => {
  const file = { id: 3 }, status = { isConnected: true };
  const mount = { isConnected: true, querySelectorAll: () => [],
    querySelector: selector => selector === "[data-ai-caption-status]" ? status : null };
  const state = { operation: { id: "expired", state: "working" } };
  const options = new WeakMap([[file, {}]]);
  const c = vm.createContext({
    AUTH_GENERATION: 1, WATCH: {}, watchCurrentFile: () => file,
    AI_CAPTION_ITEM: new WeakMap([[file, state]]), AI_CAPTION_OPTIONS: options,
    aiCaptionLocal: () => true, aiCaptionOperationPath: id => id,
    api: async id => {
      assert.equal(id, "expired");
      throw Object.assign(Error("Operation expired"), { status: 404 });
    },
    setTimeout: () => assert.fail("an expired operation must not retry"),
  });
  for (const name of ["aiCaptionActive", "aiCaptionTerminalError", "aiCaptionBindItem"])
    vm.runInContext(source(name), c);
  c.aiCaptionBindItem({ querySelector: () => mount }, file);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(state.operation, null);
  assert.equal(state.polling, false);
  assert.equal(options.has(file), false);
  assert.equal(status.textContent, "Operation expired");
});

test("a viewer waiting for the first caption polls every second", async () => {
  const pauses = [];
  let window;
  const player = {}, session = { player, playbackId: "p", video: { playbackRate: 1 }, window: 0,
    heartbeat: Number.MAX_SAFE_INTEGER, controller: new AbortController(),
    operation: { id: "o", route: "text", state: "queued" } };
  const c = vm.createContext({
    PLAYER: player, URLSearchParams, clearTimeout() {},
    setTimeout: (_, delay) => { pauses.push(delay); return 1; },
    aiCaptionPlaybackCurrent: () => true, aiCaptionPosition: () => 600_000,
    aiCaptionOperationPath: id => id, aiCaptionTerminalError: () => false,
    aiCaptionCoverage() {}, aiCaptionPaint() {}, aiCaptionPoll() {},
    api: async () => { if (window) return window; throw Error("offline"); },
  });
  for (const fn of ["aiCaptionActive", "aiCaptionCovers", "aiCaptionPollDelay", "aiCaptionPollWindow"]) vm.runInContext(source(fn), c);
  for (window of [
    { state: "queued", cues: [], ready_to_ms: 0 },
    { state: "working", cues: [], ready_to_ms: 600_000 },
    { state: "working", cues: [], ready_to_ms: 640_000 },
    { state: "working", cues: [], ready_from_ms: 620_000, ready_to_ms: 640_000 },
    { state: "complete", cues: [], ready_to_ms: 0 },
    null,
  ]) await c.aiCaptionPollWindow(session);
  assert.deepEqual(pauses, [1000, 1000, 2500, 1000, 2500, 2500]);
});
