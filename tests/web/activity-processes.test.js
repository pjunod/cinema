"use strict";

// The Processes table of Activity › Nodes (plan P-02 §3.2), tested against the
// shipped scripts: every child the server runs is listed with what it is, the
// priority it runs at and whether the kernel applied it, and a stop that asks
// the server to kill exactly that pid on exactly that node. Each row also says
// why the process runs (the server's reason) and its OOM score adjustment, as
// the old standalone table did.

const assert = require("node:assert/strict");
const {test} = require("node:test");

const {loadActivity} = require("./activity-harness.js");

const now = Date.now();
const processes = [
  {
    pid: 4242, class: "background", purpose: "library scan thumbnail", program: "ffmpeg", reason: "Thumbnails for 12 new files in Movies",
    started_at_ms: now - 90_000,
    requested: {nice: 15, io_level: 7, oom_score_adj: 800},
    observed: {nice: 15, io_class: "best_effort", io_level: 7, oom_score_adj: 800},
    applied: true, stoppable: true,
  },
  {
    pid: 4343, class: "realtime", purpose: "playback transcode <b>", program: "ffmpeg",
    started_at_ms: now - 5_000,
    requested: {nice: 5, io_level: 4, oom_score_adj: 500},
    observed: {nice: 0, io_class: "best_effort", io_level: 4, oom_score_adj: 500},
    applied: false, stoppable: false,
  },
];

function drawer(detail, me) {
  const h = loadActivity({me});
  h.run(`ACTIVITY_DATA.detail = ${JSON.stringify(detail)}`);
  return {h, html: h.run("activityNodeDetailHtml(activityNodeFacts('n1'), true)")};
}

test("every child process is listed with what it is, its priority and what the kernel applied", () => {
  const {html} = drawer({local_node_id: "n1", processes}, {is_admin: true});
  assert.match(html, /<b>Processes<\/b>/);
  assert.match(html, /library scan thumbnail/, "what it is");
  assert.match(html, /<td[^>]*>ffmpeg<\/td>/, "which program");
  assert.match(html, /<td[^>]*>4242<\/td>/, "which pid");
  assert.match(html, /Background · nice 15 · I\/O 7 · OOM 800/, "the class and what the kernel reports");
  assert.match(html, /Playback · nice 0 · I\/O 4 · OOM 500 · priority not applied/, "a refused priority is said out loud");
  assert.match(html, /Thumbnails for 12 new files in Movies/, "why it runs");
  assert.doesNotMatch(html.split("library scan thumbnail")[1].split("</tr>")[0], /priority not applied/);
});

test("a stop is offered only where the server can stop safely, and purposes are escaped", () => {
  const {html} = drawer({local_node_id: "n1", processes}, {is_admin: true});
  assert.equal((html.match(/activityStopProcess\(/g) || []).length, 1, "no stop where the server cannot stop safely");
  assert.match(html, /activityStopProcess\(&quot;n1&quot;,4242,&quot;library scan thumbnail&quot;\)/);
  assert.doesNotMatch(html, /transcode <b>/, "purposes are escaped");
  assert.match(html, /transcode &lt;b&gt;/);
});

test("a non-admin gets no stop button", () => {
  const {html} = drawer({local_node_id: "n1", processes}, {is_admin: false});
  assert.doesNotMatch(html, /activityStopProcess\(/);
});

test("a node with no child processes says so, and one that did not report is not called empty", () => {
  const empty = drawer({local_node_id: "n1", processes: []}, {is_admin: true}).html;
  assert.match(empty, /No child processes\./);
  // A clustered peer whose per-node block is missing: unknown, not "none".
  const h = loadActivity();
  h.run(`ACTIVITY_DATA.detail = ${JSON.stringify({clustered: true, local_node_id: "n1", node_hostnames: {n1: "lab1", n2: "lab2"}, workers: {}, nodes: {}})}`);
  const html = h.run("activityNodeDetailHtml(activityNodeFacts('n2'), false)");
  assert.match(html, /Not reported by this node\./);
  assert.doesNotMatch(html, /No child processes\./);
});

test("stopping a process asks the server to kill that pid on that node", async () => {
  const h = loadActivity();
  await h.run("activityStopProcess('n1', 4242, 'library scan thumbnail')");
  const stop = h.calls.find((call) => call.url === "/activity/processes/stop");
  assert.ok(stop, "the stop endpoint was asked");
  assert.equal(stop.options.method, "POST");
  assert.deepEqual(stop.options.body, {node_id: "n1", pid: 4242});
});

test("declining the confirmation sends nothing", async () => {
  const h = loadActivity();
  h.context.confirm = () => false;
  await h.run("activityStopProcess('n1', 4242, 'x')");
  assert.equal(h.calls.length, 0);
});
