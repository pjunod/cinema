#!/usr/bin/env node
"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const {shellSource} = require("./shell-source.js");
// The shipped app is a tree now, so the string these assertions slice is
// the app's body rows, joined in served order. See tests/web/shell-source.js.
const UI = shellSource().bodyScript;

function shippedFunction(name) {
  const marker = new RegExp(`\\n(?:async )?function ${name}\\(`);
  const match = marker.exec(UI);
  const start = match?.index ?? -1;
  assert.notEqual(start, -1, `index.html declares ${name}`);
  const rest = UI.slice(start + 1);
  const next = /\n(?:async )?function /.exec(rest.slice(1));
  const end = next ? next.index + 1 : rest.length;
  return rest.slice(0, end).trimEnd();
}

const esc = (value) => String(value)
  .replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;")
  .replaceAll('"', "&quot;").replaceAll("'", "&#39;");

test("content analysis failures retain distinct truthful operator guidance", () => {
  const info = new Function(`${shippedFunction("analysisErrorInfo")}\nreturn analysisErrorInfo;`)();
  const timeout = info("index_budget_exceeded");
  const unverified = info("index_completion_unverified");
  const shortfall = info("source_video_short");
  const legacy = info("truncated");

  assert.match(timeout.title, /timed out/i);
  assert.match(timeout.next, /retry cycle/i);
  assert.match(unverified.detail, /could not prove/i);
  assert.doesNotMatch(unverified.detail, /damaged|corrupt/i);
  assert.match(shortfall.detail, /process exited successfully/i);
  // A clean-exit shortfall is a verdict about the file: the guidance offers no retry.
  assert.match(shortfall.next, /nothing to retry/i);
  assert.doesNotMatch(shortfall.next, /new generation/i);
  const damaged = info("source_video_damaged");
  assert.match(damaged.next, /nothing to retry/i);
  assert.match(damaged.next, /replace the file/i);
  assert.match(legacy.detail, /did not preserve enough detail/i);
  assert.equal(new Set([timeout.title, unverified.title, shortfall.title, damaged.title, legacy.title]).size, 5);
});

test("Analysis settings offer no analysis switch: Activity's pause is the one control", () => {
  const card = new Function(
    "setHead", "setCard", "cardHead", "togRow", "setCardFoot", "esc", "presetOpts", "analysisSummaryCard", "subtitleBackfillCard",
    `${shippedFunction("analysisSettingsPanel")}\nreturn analysisSettingsPanel;`,
  )(
    () => "", (html) => html, () => "",
    (id, title, detail, checked) => `<input id="${id}" type="checkbox"${checked ? " checked" : ""}>`,
    (save) => `<button data-save="${save}">Save</button>`, esc, () => "", () => "", () => "",
  );
  assert.doesNotMatch(card({}), /an-enabled|type="checkbox"/);
  assert.match(card({}), /data-save="saveAnalysisSettings"/);
  assert.doesNotMatch(shippedFunction("developerPanel"), /contentAnalysisEnableCard|ca-enabled/);
  const save = shippedFunction("saveAnalysisSettings");
  assert.doesNotMatch(save, /vod_index_cluster_cache|an-enabled/);
  assert.doesNotMatch(save, /readiness|requirements|compatibility_inventory/);
});
