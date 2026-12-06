"use strict";

// Activity › Now: the cluster path of one stream
// (docs/cluster/CLUSTER-FEATURE-VISIBILITY.md, "Activity roles").
//
// What this file protects: two of three nodes once refused every remote
// placement and the page still showed one "Serving node" per row, so nobody
// could see that work was leaving the viewer's node or why. A viewer's row now
// names the worker and, when the viewer's own node handed the work on, says
// "via" that node; the opened row carries a Cluster path section (viewer's
// node, worker, why this worker). A peer that predates those fields must keep
// its single serving node rather than gain a guessed path.
//
// The redesign drew the path as a "Cluster path" table, not as hop pills, and
// dropped the control-relay sentence and the per-stream cluster-events list, so
// those two are no longer asserted.

const assert = require("node:assert/strict");
const {test} = require("node:test");

const {loadActivity} = require("./activity-harness.js");

const NAMES = {"node-a": "lab1", "node-b": "lab2", "node-c": "lab3"};
const NOW = Math.floor(Date.now() / 1000);

function delivery(overrides) {
  return Object.assign(
    {
      method: "transcode", user: "viewer", file_id: 1, item_id: 7, title: "Fixture title",
      started_unix: NOW - 840, idle_seconds: 0, session_id: "s-" + "a".repeat(64), node_id: "node-b",
    },
    overrides,
  );
}

// The row, opened, the way an operator sees it.
function paint(de) {
  const h = loadActivity();
  h.run(`ACTIVITY_DATA.detail = ${JSON.stringify({deliveries: [de], sessions: [], node_hostnames: NAMES, local_node_id: "node-a"})}`);
  const key = h.run("activityWatchers(ACTIVITY_DATA.detail)[0].key");
  h.run(`ACTIVITY_UI.open.add(${JSON.stringify(key)})`);
  return h.run("activityWatchers(ACTIVITY_DATA.detail).map(x=>activityWatchRow(x,ACTIVITY_DATA.detail)).join('')");
}

// [viewer's node, worker, why] cells of the Cluster path section.
function path(html) {
  const section = html.match(/<b>Cluster path<\/b><span>([^<]*)<\/span><\/div><table[\s\S]*?<tbody><tr>([\s\S]*?)<\/tr>/);
  assert.ok(section, "the opened row draws a Cluster path section");
  const cells = [...section[2].matchAll(/<td>([\s\S]*?)<\/td>/g)].map((m) => m[1]);
  return {label: section[1], cells};
}

test("a remote placement names the worker, says it came via the viewer's node, and says why", () => {
  const html = paint(delivery({
    ingress_node_id: "node-a", worker_node_id: "node-b", via: "remote_placement",
    placement_attempts: [
      {unix: NOW - 840, node_id: "node-c", outcome: "admission_refused", detail: "memory capacity unknown"},
      {unix: NOW - 839, node_id: "node-b", outcome: "placed"},
    ],
  }));
  assert.match(html, /<div class="act-node">lab2<small>[^<]*via lab1<\/small>/, "worker first, viewer's node as the via");
  const p = path(html);
  assert.equal(p.label, "remote placement");
  assert.deepEqual(p.cells, ["lab1", "lab2", "lab3: refused, memory capacity unknown."]);
  assert.doesNotMatch(html, /Serving node/);
});

test("a local stream is one node, with no via", () => {
  const html = paint(delivery({ingress_node_id: "node-b", worker_node_id: "node-b", via: "local"}));
  assert.doesNotMatch(html, /via lab/);
  const p = path(html);
  assert.equal(p.label, "local");
  assert.deepEqual(p.cells, ["lab2", "lab2", "First node asked took it"]);
});

test("a takeover names the owner it replaced and does not guess the viewer's node", () => {
  const html = paint(delivery({worker_node_id: "node-b", via: "takeover", predecessor_node_id: "node-c"}));
  const p = path(html);
  assert.equal(p.label, "taken over from lab3");
  assert.equal(p.cells[0], "—", "no ingress was reported");
  assert.equal(p.cells[1], "lab2");
  assert.doesNotMatch(html, /via lab/);
});

test("both sharing forwards read as a sharing forward", () => {
  for (const via of ["source_forward", "receiver_forward"]) {
    const html = paint(delivery({ingress_node_id: "node-b", worker_node_id: "node-a", via}));
    const p = path(html);
    assert.equal(p.label, "sharing forward");
    assert.deepEqual(p.cells.slice(0, 2), ["lab2", "lab1"]);
    assert.match(html, /via lab2/);
  }
});

test("an older peer keeps its single serving node and draws no path", () => {
  const html = paint(delivery());
  assert.doesNotMatch(html, /Cluster path/);
  assert.match(html, /<div class="act-node">lab2/, "the node it reports is still named");
  assert.doesNotMatch(html, /via lab/);
});

test("peer text is escaped in the path", () => {
  const html = paint(delivery({
    ingress_node_id: "node-a", worker_node_id: "<b>x</b>", via: "remote_placement",
    placement_attempts: [
      {unix: NOW, node_id: "node-c", outcome: "worker_failed", detail: "<img src=x>"},
      {unix: NOW, node_id: "node-a", outcome: "constructor"},
    ],
  }));
  assert.doesNotMatch(html, /function|native code/, "peer text never indexes into a prototype");
  assert.doesNotMatch(html, /<b>x<\/b>|<img src=x>/);
  assert.match(html, /&lt;img src=x&gt;/);
});
