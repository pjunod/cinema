"use strict";

// Activity → Watching: the cluster path of one stream
// (docs/cluster/CLUSTER-FEATURE-VISIBILITY.md, "Activity roles").
//
// What this file protects: two of three nodes once refused every remote
// placement and the page still showed one "Serving node" per row, so nobody
// could see that work was leaving the viewer's node or why. Each row now draws
// viewer's node → how → worker, and the selected row says who asked whom.
// A peer that predates those fields must keep its single serving node rather
// than gain a guessed path.
//
// The painter is the shipped one, sliced out of the served shell by name.

const assert = require("node:assert/strict");
const test = require("node:test");

const {shellSource} = require("./shell-source.js");
const SHIPPED_UI = shellSource().bodyScript;

const DECLARATIONS = ["\nfunction ", "\nasync function ", "\nconst "];
function shippedSource(name, kind = "function") {
  const marker = kind === "const" ? `\nconst ${name}=` : null;
  const start = marker
    ? SHIPPED_UI.indexOf(marker)
    : ["\nfunction ", "\nasync function "]
        .map((prefix) => SHIPPED_UI.indexOf(`${prefix}${name}(`))
        .find((at) => at !== -1);
  assert.ok(start !== undefined && start !== -1, `the shell no longer declares ${name}`);
  const rest = SHIPPED_UI.slice(start + 1);
  const ends = DECLARATIONS.map((prefix) => rest.indexOf(prefix, 1)).filter((at) => at !== -1);
  return (ends.length ? rest.slice(0, Math.min(...ends)) : rest).trimEnd();
}

const FUNCTIONS = [
  "esc",
  "fmtAgo",
  "nodeLabel",
  "activityNodeCell",
  "activityRoute",
  "activityViaLabel",
  "activityHopsHtml",
  "activityAttemptTime",
  "activityPlacementOutcome",
  "activityAttemptText",
  "activityWhyWorker",
  "activityRouteSpecsHtml",
  "activityClusterEventsHtml",
  "activityWatchingHtml",
];
const CONSTANTS = ["ACTIVITY_VIA_LABELS", "ACTIVITY_PLACEMENT_OUTCOMES"];

const painter = new Function(
  "return (function(){" +
    // Neighbours that decide nothing asserted here.
    "let ACTIVITY_VIEWING_ID=null;const ME={is_admin:false};" +
    "function activityStreamCell(){return '';}" +
    CONSTANTS.map((name) => shippedSource(name, "const")).join("\n") +
    "\n" +
    FUNCTIONS.map((name) => shippedSource(name)).join("\n") +
    "\nreturn {watching:activityWatchingHtml,select:(key)=>{ACTIVITY_VIEWING_ID=key;}};})()",
)();

const NAMES = {"node-a": "lab1", "node-b": "lab2", "node-c": "lab3"};
const NOW = Math.floor(Date.now() / 1000);

function delivery(overrides) {
  return Object.assign(
    {
      method: "transcode",
      user: "viewer",
      file_id: 1,
      item_id: 7,
      title: "Fixture title",
      started_unix: NOW - 840,
      idle_seconds: 0,
      session_id: "s-" + "a".repeat(64),
      node_id: "node-b",
    },
    overrides,
  );
}

function paint(de) {
  painter.select(`delivery:${de.session_id}`);
  return painter.watching([de], [], NAMES, {}, new Set(), "node-a");
}

function hops(html) {
  const match = html.match(/<span class="activity-hops">(.*?<\/span>)<\/span><\/span><\/button>/);
  assert.ok(match, "the row draws a hop path");
  return [...match[1].matchAll(/<span class="(activity-hop(?: work)?|activity-hop-via)">([^<]*)<\/span>/g)]
    .map(([, kind, label]) => `${kind === "activity-hop work" ? "*" : kind === "activity-hop-via" ? "~" : ""}${label}`);
}

test("a remote placement reads viewer's node → placement → highlighted worker", () => {
  const html = paint(delivery({
    ingress_node_id: "node-a",
    worker_node_id: "node-b",
    via: "remote_placement",
    placement_attempts: [
      {unix: NOW - 840, node_id: "node-c", outcome: "admission_refused", detail: "memory capacity unknown"},
      {unix: NOW - 839, node_id: "node-b", outcome: "placed"},
    ],
  }));
  assert.deepEqual(hops(html), ["lab1", "~remote placement", "*lab2"]);
  assert.match(html, /<dt>Viewer’s node<\/dt><dd><div class="nodename">lab1<\/div>/);
  assert.match(html, /<dt>Worker<\/dt><dd><div class="nodename">lab2<\/div>/);
  assert.match(html, /<dt>Why this worker<\/dt><dd>lab3: refused, memory capacity unknown\.<\/dd>/);
  assert.match(html, /<dt>Control<\/dt><dd>Quality and seek requests relay lab1 → lab2<\/dd>/);
  assert.match(html, /<b>Cluster events for this stream<\/b>/);
  assert.match(html, /lab1 asked lab3: refused, memory capacity unknown/);
  assert.match(html, /lab1 asked lab2: placed/);
  assert.doesNotMatch(html, /Serving node/);
});

test("a local stream is one highlighted node and a local pill", () => {
  const html = paint(delivery({ingress_node_id: "node-b", worker_node_id: "node-b", via: "local"}));
  assert.deepEqual(hops(html), ["*lab2", "~local"]);
  assert.doesNotMatch(html, /Why this worker|<dt>Control<\/dt>|Cluster events/);
  assert.match(html, /Accepted the request and serves it/);
});

test("a takeover names the owner it replaced and does not guess the relay", () => {
  const html = paint(delivery({worker_node_id: "node-b", via: "takeover", predecessor_node_id: "node-c"}));
  assert.deepEqual(hops(html), ["*lab2", "~taken over from lab3"]);
  assert.doesNotMatch(html, /<dt>Viewer’s node<\/dt>/, "no ingress was reported");
  assert.match(html, /<dt>Worker<\/dt>/);
});

test("both sharing forwards read as a sharing forward", () => {
  for (const via of ["source_forward", "receiver_forward"]) {
    const html = paint(delivery({ingress_node_id: "node-b", worker_node_id: "node-a", via}));
    assert.deepEqual(hops(html), ["lab2", "~sharing forward", "*lab1"]);
  }
});

test("an older peer keeps its single serving node and draws no path", () => {
  const html = paint(delivery());
  assert.doesNotMatch(html, /activity-hops/);
  assert.match(html, /<dt>Serving node<\/dt><dd><div class="nodename">lab2<\/div>/);
});

test("peer text is escaped in the path and the events", () => {
  const html = paint(delivery({
    ingress_node_id: "node-a",
    worker_node_id: "<b>x</b>",
    via: "remote_placement",
    placement_attempts: [
      {unix: NOW, node_id: "node-c", outcome: "worker_failed", detail: "<img src=x>"},
      {unix: NOW, node_id: "node-a", outcome: "constructor"},
    ],
  }));
  assert.doesNotMatch(html, /function|native code/, "peer text never indexes into a prototype");
  assert.doesNotMatch(html, /<b>x<\/b>|<img src=x>/);
  assert.match(html, /&lt;img src=x&gt;/);
});
