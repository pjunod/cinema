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
  const selected = [];
  const tracks = [
    { index: 4, downloaded_subtitle_id: "different" },
    { index: 6, downloaded_subtitle_id: "completed" },
  ];
  const session = { file: { id: 3 }, player: {}, controller: new AbortController() };
  const context = vm.createContext({
    askDecision: async () => ({ subtitles: tracks }),
    setSub: async index => selected.push(index),
  });
  vm.runInContext(source("aiCaptionUseStored"), context);
  assert.equal(await context.aiCaptionUseStored(session, {
    state: "complete", track_id: "completed", track_index: 4,
  }, () => true), true);
  assert.deepEqual(selected, [6]);
  assert.equal(session.player.subs, tracks);
});

test("AI completion drops a decision that returns after playback changes", async () => {
  let finish;
  let current = true;
  const session = { file: { id: 3 }, player: {}, controller: new AbortController() };
  const context = vm.createContext({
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
