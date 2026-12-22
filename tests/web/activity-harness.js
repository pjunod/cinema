"use strict";

// Loads the shipped Activity scripts into one vm context, the way the browser
// shares one global scope between plain scripts, with the few neighbours they
// call (esc, formatters, the DVR/live-TV helpers, api) either sliced from the
// shell by name or stubbed. Tests then set ACTIVITY_DATA / ACTIVITY_UI through
// run() and assert on the rendered markup and on the requests the actions send.
//
//   const {loadActivity} = require("./activity-harness.js");
//   const h = loadActivity({api: async (url, opts) => ({})});
//   h.run(`ACTIVITY_DATA.detail = ${JSON.stringify(detail)}`);
//   h.run("activityNowHtml()");

const vm = require("node:vm");
const {shellSource} = require("./shell-source.js");

const SHELL = shellSource();
const PAGES = [
  "pages/activity-ui.js", "pages/activity-stream.js", "pages/analysis.js",
  "pages/activity.js", "pages/activity-now.js", "pages/activity-work.js",
  "pages/activity-starts.js", "pages/activity-nodes.js",
];
const NEIGHBOURS = [
  "esc", "fmtBytes", "fmtAgo", "fmtMbps", "clockFromSec", "statusText",
  "liveTvClock", "liveTvNowSeconds", "dvrEventLabel", "dvrSavedLabel",
];

function shipped(name) {
  const source = SHELL.bodyScript;
  const start = source.search(new RegExp(`\\n(?:async )?function ${name}\\(`));
  if (start < 0) throw new Error(`the shell no longer declares ${name}`);
  const tail = source.slice(start + 1);
  const end = tail.slice(1).search(/\n(?:async )?function /);
  return end < 0 ? tail : tail.slice(0, end + 1);
}

function loadActivity(options = {}) {
  const calls = [];
  const toasts = [];
  const sandbox = {
    console,
    Date, Math, JSON, Object, Array, Set, Map, Number, String, Promise, URLSearchParams,
    Error, RegExp, Symbol, isFinite, parseInt, parseFloat, encodeURIComponent,
    setTimeout, clearTimeout, performance: {now: () => Date.now()},
    // Not "#/activity", so activityRepaint() paints nothing and needs no DOM.
    location: {hash: options.hash || "#/elsewhere"},
    history: {state: null, replaceState() {}},
    document: {visibilityState: "visible", addEventListener() {}, getElementById: () => null, querySelector: () => null},
    crypto: {randomUUID: () => "uuid-1"},
    ME: options.me || {is_admin: true},
    PAGE_RENDER_GENERATION: 1,
    TOKEN: null,
    confirm: () => true,
    prompt: () => null,
    toast: (message) => { toasts.push(message); },
    calls, toasts,
    api: async (url, opts) => {
      // Cloned into this realm so deepEqual compares structure, not prototypes.
      calls.push({url, options: opts && JSON.parse(JSON.stringify(opts))});
      return options.api ? options.api(url, opts) : {};
    },
    layoutChrome() {}, setPagePhase() {}, setPageTimer() {}, paintActivity() {},
    paintRecordingsPage() {}, loadDvrRecent() {}, liveTvStopRecording() {},
    dvrSetOverview() {},
  };
  const context = vm.createContext(sandbox);
  vm.runInContext(NEIGHBOURS.map(shipped).join("\n"), context, {filename: "neighbours.js"});
  for (const rel of PAGES) {
    const file = SHELL.files.find((f) => f.path === rel);
    if (!file) throw new Error(`the shell no longer serves ${rel}`);
    vm.runInContext(file.source, context, {filename: rel});
  }
  return {
    context, calls, toasts,
    run: (code) => vm.runInContext(code, context),
    // Wait for the microtasks an action's finally-block schedules.
    settle: () => new Promise((resolve) => setImmediate(resolve)),
  };
}

module.exports = {loadActivity};
