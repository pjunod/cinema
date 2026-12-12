"use strict";

// Activity › Work › Analysis: which node every analysis row names.
//
// Same defect as the Now rows', one tab over: every row here is attributed to a
// node by id, and `298849e0-92fa-4c36-9186-da8b0c1dc01d` names no machine. The
// server sends the roster's id -> short-hostname map and the rows must print
// the hostname, falling back to the id only when the roster could not name it.
//
// Analysis is a group in Work. Check the Work table, the opened job's live
// progress and the failure causes.

const assert = require("node:assert/strict");
const {test} = require("node:test");

const {loadActivity} = require("./activity-harness.js");
const {shellSource} = require("./shell-source.js");

const OWNER = "298849e0-92fa-4c36-9186-da8b0c1dc01d";
const TARGET = "75813686-9927-41d0-97e0-18d152f9efa2";

function job(overrides) {
  return Object.assign({
    id: "job-1", kind: "fragment_index_build", group: "analysis", state: "running", title: "Movie",
    owner_node_id: OWNER, target_node_id: TARGET, priority: 1, requested_by: "schedule",
    created_at_ms: Date.now() - 60000, observed_at_ms: Date.now(), lease_expires_ms: Date.now() + 30000,
  }, overrides);
}

function page(names, extra = {}) {
  const h = loadActivity();
  const detail = {clustered: true, deliveries: [], live_tv: [], ...(names === undefined ? {} : {node_hostnames: names}), ...extra};
  h.run(`ACTIVITY_DATA.detail = ${JSON.stringify(detail)}`);
  return h;
}
const row = (h, j) => h.run(`activityWorkRowHtml(${JSON.stringify(j)})`);
// The "Where" cell is the fifth column of a Work row.
const where = (html) => html.split("</td>")[4].replace(/^.*<td>/s, "");

test("the Where column names the machine that owns a running row", () => {
  const html = row(page({[OWNER]: "lab3"}), job());
  assert.equal(where(html), "lab3");
  assert.doesNotMatch(html.replace(/(data-key|data-row-key|data-open-key|onclick|aria-label)=("[^"]*"|'[^']*')/g, ""), /298849e0/, "the id is not what the column shows");
});

test("a queued row is attributed to its target, and a failed one to the node that last tried it", () => {
  const h = page({[TARGET]: "lab6", [OWNER]: "lab3"});
  assert.equal(where(row(h, job({state: "queued", owner_node_id: null}))), "lab6");
  assert.match(where(row(h, job({state: "failed", error_code: "x"}))), /^lab3<div class="d">last tried<\/div>$/);
});

test("an unnamed node keeps the id it always showed, in the row and in the opened detail", () => {
  const h = page(undefined);
  h.run("ACTIVITY_UI.open.add('job:job-1')");
  const html = row(h, job());
  assert.equal(where(html), OWNER);
  assert.match(html, new RegExp(`<span>Runs on</span>${OWNER}`));
  assert.doesNotMatch(html, /undefined|\bnull\b/);
});

test("the opened job names its owner and its attempts' nodes", () => {
  const h = page({[OWNER]: "lab3", [TARGET]: "lab6"});
  const running = job();
  h.run(`ACTIVITY_DATA.jobDetail.set("job-1", {detail: {job: ${JSON.stringify(running)}, waiters: [], attempts: [{node_id: "${OWNER}", started_at_ms: ${Date.now() - 2000}, outcome: null}, {node_id: "${TARGET}", started_at_ms: ${Date.now() - 9000}, finished_at_ms: ${Date.now() - 5000}, outcome: "failed", error_code: "source_unavailable"}]}, at: Date.now()})`);
  h.run("ACTIVITY_UI.open.add('job:job-1')");
  const html = row(h, running);
  assert.match(html, /<span>Runs on<\/span>lab3/);
  assert.match(html, /<tbody><tr><td>lab6<\/td>/, "history: the node of the older attempt");
  assert.match(html, /<tr><td>lab3<\/td>/);
  assert.doesNotMatch(html.replace(/(data-key|data-row-key|data-open-key|onclick|aria-label)=("[^"]*"|'[^']*')/g, ""), /298849e0|75813686/);
  h.run("ACTIVITY_DATA.jobDetail.clear()");
  const queued = row(h, job({state: "queued", owner_node_id: null}));
  assert.match(queued, /<span>Runs on<\/span>lab6/, "a queued job runs on its target");
});

test("a row attributed to nobody is not a name and not undefined", () => {
  const h = page({[OWNER]: "lab3"});
  const running = row(h, job({owner_node_id: "", target_node_id: ""}));
  assert.equal(where(running), "—");
  assert.doesNotMatch(running, /lab3|undefined/);
  const queued = row(h, job({state: "queued", owner_node_id: "", target_node_id: ""}));
  assert.equal(where(queued), "Any node");
});

test("a hostile hostname and a hostile id are both escaped", () => {
  const hostile = '"><img src=x onerror=alert(1)>';
  const named = row(page({[hostile]: "<script>alert(2)</script>"}), job({owner_node_id: hostile}));
  assert.doesNotMatch(named, /<img src=x/);
  assert.doesNotMatch(named, /<script>alert\(2\)/);
  assert.equal(where(named), "&lt;script&gt;alert(2)&lt;/script&gt;");
  const unnamed = row(page({}), job({owner_node_id: hostile}));
  assert.doesNotMatch(unnamed, /<img src=x/);
  assert.equal(where(unnamed), "&quot;&gt;&lt;img src=x onerror=alert(1)&gt;");
});

test("a non-string name is refused rather than printed", () => {
  const html = row(page({[OWNER]: ["lab3"]}), job());
  assert.equal(where(html), OWNER);
  assert.doesNotMatch(html, /\[object Object\]|lab3/);
});

test("names never survive into a snapshot that did not carry them", () => {
  const h = page({[OWNER]: "lab3"});
  assert.equal(where(row(h, job())), "lab3");
  h.run("ACTIVITY_DATA.detail = {clustered: true, deliveries: [], live_tv: []}");
  const html = row(h, job());
  assert.doesNotMatch(html, /lab3/);
  assert.equal(where(html), OWNER);
});

test("failure causes name the node they all happened on", () => {
  const h = page({[OWNER]: "lab3", [TARGET]: "lab6"});
  const where1 = (nodes) => h.run(`activityCauseWhere(${JSON.stringify({group: "analysis", code: "source_unavailable", nodes})})`);
  assert.match(where1([OWNER]), /^All on lab3\. /);
  assert.match(where1([OWNER, TARGET]), /^On lab3, lab6\. /);
  assert.doesNotMatch(where1([OWNER, TARGET]), /298849e0|75813686/);
});

test("analysis rows render their stored priority and who asked", () => {
  const h = page({});
  const detail = (j) => {
    h.run(`ACTIVITY_UI.open.clear(); ACTIVITY_UI.open.add(${JSON.stringify("job:" + j.id)})`);
    return row(h, j);
  };
  const background = detail(job({id: "bg", priority: 1, requested_by: "schedule"}));
  assert.match(background, /<span>Requested by<\/span>Schedule/);
  assert.match(background, /<span>Priority<\/span>Normal/);
  const foreground = detail(job({id: "fg", priority: 3, requested_by: "playback"}));
  assert.match(foreground, /<span>Requested by<\/span>Playback/);
  assert.match(foreground, /<span>Priority<\/span>Foreground/);
  const manual = detail(job({id: "m", priority: 2, requested_by: "manual"}));
  assert.match(manual, /<span>Requested by<\/span>You/);
  assert.match(manual, /<span>Priority<\/span>Manual/);
  assert.doesNotMatch(foreground + background, /Operator request|Background build/);
});

test("the node label wears a class nothing else in the sheet styles", () => {
  // A label class that is also a card class (`.clnode` once was) inherits the
  // card's border and background when both rules sit at equal specificity.
  const rule = /\.([a-z][\w-]*)(?![\w-])\s*(?=[,{])/g;
  const defined = new Map();
  for (const match of shellSource().css.matchAll(rule)) defined.set(match[1], (defined.get(match[1]) || 0) + 1);
  assert.equal(defined.get("act-node"), 1, `.act-node is defined ${defined.get("act-node")} times; a label class must be its own`);
  assert.doesNotMatch(shellSource().bodyScript.match(/function actNode\([\s\S]*?\n/)[0], /class="clnode"/);
});

test("every Activity tab names nodes through one helper", () => {
  const h = loadActivity();
  const body = (name) => h.run(`${name}.toString()`);
  assert.match(body("activityNodeName"), /nodeLabel\(activityNames\(\),id\)/);
  assert.match(body("activityStartsNode"), /nodeLabel\(activityStartsNames\(\),id\)/);
  assert.match(body("activityWhyWorker"), /nodeLabel\(names,/);
});

function liveProgress(progress) {
  const now = Date.now();
  const running = job({fence: 1});
  const h = page({[OWNER]: "lab3"}, {analysis: {now_ms: now, progress: [{
    durable_job_id: running.id, durable_fence: running.fence, node_id: OWNER, updated_at_ms: now,
    component: "fragment_index", stage: "reading", ...progress,
  }]}});
  h.run(`ACTIVITY_UI.open.add(${JSON.stringify("job:" + running.id)})`);
  return row(h, running);
}

test("a live index row names the PGS tracks its pass is also keeping", () => {
  assert.match(liveProgress({pgs_tracks: 2, pgs_bytes_written: 19000}), /also keeping 2 PGS tracks, 19 KB written/);
  assert.doesNotMatch(liveProgress({pgs_tracks: 0}), /PGS/);
  assert.doesNotMatch(liveProgress({}), /PGS/);
});

test("a live index row says its pass is also observing the copy index", () => {
  assert.match(liveProgress({copy_index_riding: true, copy_index_rows: 12}), /copy index from the same read · 12 rows/);
  assert.match(liveProgress({copy_index_riding: true}), /copy index from the same read · 0 rows/, "a ride with no rows yet still shows");
  const both = liveProgress({pgs_tracks: 1, pgs_bytes_written: 10, copy_index_riding: true, copy_index_rows: 1});
  assert.match(both, /also keeping 1 PGS track,[^<]*copy index from the same read · 1 row</, "both rides show, tracks first");
  const abandoned = liveProgress({copy_index_riding: true, copy_index_rows: 7, copy_index_abandoned: true});
  assert.match(abandoned, /Copy index observation ended\. Fragment indexing continues\./);
  assert.doesNotMatch(abandoned, /from the same read/, "an abandoned ride no longer reads as observing");
  assert.doesNotMatch(liveProgress({}), /[Cc]opy index/);
});

test("a subtitle_source progress row names text and PGS tracks and bytes read", () => {
  const html = liveProgress({component: "subtitle_source", bytes_read: 31200000000, total_bytes: 79500000000, text_tracks: 4, pgs_tracks: 1});
  assert.match(html, /for 4 text \+ 1 PGS tracks/);
  assert.match(html, /31 GB of 80 GB/);
  assert.doesNotMatch(html, /0 fragments/);
});
