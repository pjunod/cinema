"use strict";

// Activity's row controls, read from the shipped scripts.
//
// What this file is protecting: a row offers only the actions that can apply
// to it right now (the owner's review: "Move to front" on the job already
// first, or "Run on…" on work that is not blocked, are noise); a node that
// declined to start work reads as "Refused" with its reason in words, never
// as a raw code and never as a spent try; a bulk repair shows the exact rows
// it will touch before anything runs; and a pre-transcode on another node is
// controlled on that node, not on the one serving the page.

const assert = require("node:assert/strict");
const {test} = require("node:test");

const {loadActivity} = require("./activity-harness.js");

const NODE_A = "5deeeebc-8f39-4cb5-8e4a-aa5f912f327f";
const NODE_B = "9a1c77e2-0000-4000-8000-aa5f912f327f";

function load(detail) {
  const h = loadActivity({});
  h.run(`ACTIVITY_DATA.detail = ${JSON.stringify(Object.assign({
    deliveries: [], live_tv: [], scans: [], offline: [], trakt: {}, producing: null,
  }, detail))}`);
  h.run("ACTIVITY_CLUSTER.at = Date.now()");
  return h;
}
const clustered = () => load({
  clustered: true, local_node_id: NODE_A,
  node_hostnames: {[NODE_A]: "nas", [NODE_B]: "source"},
});
const buttons = (html) => [...html.matchAll(/>([^<>]+)<\/(?:button|a)>/g)].map((m) => m[1].trim());
const actions = (h, job, inDetail = false) =>
  buttons(h.run(`activityJobActions(${JSON.stringify(job)}, ${inDetail})`));

test("each job state offers only the actions that can apply to it", () => {
  const h = clustered();
  assert.deepEqual(actions(h, {id: "r", state: "running"}), ["Cancel"]);
  assert.deepEqual(actions(h, {id: "q", state: "queued", position: 4}), ["Move to front", "Cancel"]);
  assert.deepEqual(actions(h, {id: "q1", state: "queued", position: 1}), ["Cancel"],
    "the job already next has no Move to front");
  assert.deepEqual(actions(h, {id: "qf", state: "queued", front: true, position: 3}), ["Cancel"]);
  assert.deepEqual(actions(h, {id: "b", state: "queued", blocked: true, refused_by: NODE_B, position: 2}),
    ["Run on…", "Cancel"], "blocked work is moved to a node that can run it, not to the front");
  assert.deepEqual(actions(h, {id: "f", state: "failed", retry_supported: true}), ["Retry"]);
  assert.deepEqual(actions(h, {id: "f", state: "failed", retry_supported: true}, true),
    ["Retry", "Retry on another node"]);
});

test("a standalone server never offers to run work on another node", () => {
  const h = load({local_node_id: NODE_A});
  assert.deepEqual(actions(h, {id: "b", state: "queued", blocked: true, position: 2}, true), ["Cancel"]);
});

test("a refusal reads as Refused with its reason in words, and is not a try", () => {
  const h = clustered();
  const job = {id: "j", state: "queued", blocked: true, refused_by: NODE_B,
    reason: "source can’t read /mnt/media/4k. It will run when a node that can is free."};
  const words = JSON.parse(h.run(`JSON.stringify(activityAttemptWords(${JSON.stringify(
    {outcome: "yielded", yield_reason: "node_local_refusal", node_id: NODE_B})}, ${JSON.stringify(job)}))`));
  assert.equal(words.outcome, "Refused");
  assert.equal(words.reason, "Can’t read /mnt/media/4k");
  assert.equal(words.code, "node_local_refusal", "the code is kept for the title and Copy details");

  h.run(`ACTIVITY_DATA.jobDetail.set("j", {at: Date.now(), detail: {job: ${JSON.stringify(
    Object.assign({yield_count: 2}, job))}, attempts: [
      {outcome: "yielded", yield_reason: "node_local_refusal", node_id: "${NODE_B}"},
      {outcome: "yielded", yield_reason: "node_local_refusal", node_id: "${NODE_B}"}]}})`);
  const html = h.run(`activityJobDetailHtml(${JSON.stringify(job)})`);
  assert.match(html, /0 · refused 2 times/, "two refusals are not two tries");
  const visible = html.replace(/title="[^"]*"/g, "");
  assert.doesNotMatch(visible, /node_local_refusal/, "no raw code in the visible text");
});

test("a repair shows the rows it will change, and nothing runs until its own button", () => {
  const h = clustered();
  const r = {reconcile: [
    {file_id: 1, title: "Heat (1995)", reason: "engine_changed", target_node_id: NODE_B},
    {file_id: 2, title: "Ran (1985)", reason: "source_changed"}], legacy: [], names: {[NODE_B]: "source"}};
  assert.equal(h.run(`activityRepairReviewHtml("reconcile", ${JSON.stringify(r)})`), "",
    "closed until the operator asks to review");
  h.run("activityToggle('review:reconcile', true)");
  const html = h.run(`activityRepairReviewHtml("reconcile", ${JSON.stringify(r)})`);
  assert.match(html, /Heat \(1995\)[\s\S]*Worker version changed/);
  assert.match(html, /Source file changed/);
  assert.deepEqual(buttons(html).filter((b) => b !== "Copy details"), ["Re-create these 2", "Cancel"]);
});

test("a pre-transcode is stopped on the node that runs it", () => {
  const h = clustered();
  assert.deepEqual(buttons(h.run(`activityProducerActs({node_id: "${NODE_A}"}, false)`)), ["Stop pass"]);
  assert.deepEqual(buttons(h.run(`activityProducerActs({node_id: "${NODE_A}"}, true)`)), ["Stop pass", "Skip this title"]);
  const remote = h.run(`activityProducerActs({node_id: "${NODE_B}"}, true)`);
  assert.deepEqual(buttons(remote), ["Stop pass", "Skip this title"]);
  for (const fn of ["activityStopProducer", "activitySkipProducer"])
    assert.ok(remote.includes(`${fn}(&quot;${NODE_B}&quot;)`) || remote.includes(`${fn}("${NODE_B}")`), `${fn} names the node that runs the pass`);
});

test("any job in the shared progress registry shows its stage and elapsed time; without one it says so", () => {
  const h = clustered();
  const job = {id: "dv-1", kind: "dv_title_scan", state: "running", fence: 4, owner_node_id: NODE_B};
  assert.match(h.run(`activityJobProgressHtml(${JSON.stringify(job)})`), /Running · no progress reported/);
  h.run(`ACTIVITY_DATA.detail.analysis = {now_ms: Date.now(), progress: [{durable_job_id: "dv-1", durable_fence: 4,
    node_id: "${NODE_B}", stage: "gpu_render_compare", bytes_read: 0, total_bytes: 0, elapsed_ms: 125000,
    updated_at_ms: Date.now()}]}`);
  const html = h.run(`activityJobProgressHtml(${JSON.stringify(job)})`);
  assert.match(html, /gpu render compare · 2 min 5 s so far|gpu render compare · [^<]*so far/);
  assert.doesNotMatch(html, /no progress reported/);
});

test("a job's opened Stage table has Read and Speed only when the work reports bytes", () => {
  const h = clustered();
  const job = {id: "dv-2", kind: "dv_title_scan", state: "running", fence: 2, owner_node_id: NODE_B, created_at_ms: Date.now()};
  const progress = (extra) => h.run(`ACTIVITY_DATA.detail.analysis = {now_ms: Date.now(), progress: [${JSON.stringify(Object.assign(
    {durable_job_id: "dv-2", durable_fence: 2, node_id: NODE_B, stage: "gpu_render_compare", elapsed_ms: 125000, updated_at_ms: Date.now()}, extra))}]}`);
  const heads = () => [...h.run(`activityJobDetailHtml(${JSON.stringify(job)})`).matchAll(/<th[^>]*>([^<]*)<\/th>/g)].map((m) => m[1]);
  progress({bytes_read: 0, total_bytes: 0});
  const dv = heads();
  assert.ok(dv.includes("Elapsed"), "the stage-only pass keeps its elapsed time");
  assert.ok(!dv.includes("Read") && !dv.includes("Speed"), `no byte columns for a pass that measures none: ${dv}`);
  progress({bytes_read: 1 << 30, total_bytes: 4 << 30, throughput_bps: 80 << 20});
  const index = heads();
  assert.ok(index.includes("Read") && index.includes("Speed"), `a byte-reporting job keeps Read and Speed: ${index}`);
});
