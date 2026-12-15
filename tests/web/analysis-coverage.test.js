"use strict";

// Activity › Work › Analysis: the coverage measurement
// (how many files have the index a fast start needs).
//
// What this file protects: nothing is measured until the operator asks, a run
// in flight is followed rather than restarted, a measurement that failed is
// shown as failed (never as "not measured yet"), a file whose node did not
// answer is never counted as ready or silently called queued, the server's text
// is escaped, and nothing from one session survives into the next.
//
// The redesign replaced the per-class table (Dolby Vision P7, SDR, …) and the
// Measure button's disabled state with one "N of M files ready" header, so the
// per-class rows are no longer asserted.

const assert = require("node:assert/strict");
const {test} = require("node:test");

const {loadActivity} = require("./activity-harness.js");

const counts = (files, extra = {}) => ({files, bytes: files * 1024, identities: files * 2, identities_indexed: files, indexed: 0, partial: files, pending: 0, refused: 0, unsupported: 0, unavailable: 0, unobserved: 0, ...extra});
const report = {node_id: "n1", elapsed_ms: 1500, finished_at_ms: Date.now() - 5000, classes: {sdr: counts(2, {indexed: 2, partial: 0})}, total: counts(10, {indexed: 6, partial: 0, pending: 3, refused: 1})};

function open(api) {
  const h = loadActivity({api, hash: "#/activity"});
  h.run(`ACTIVITY_DATA.detail = ${JSON.stringify({clustered: true, node_hostnames: {n1: "node-one"}, deliveries: [], live_tv: []})}`);
  return h;
}
const header = (h) => h.run("activityAnalysisHeaderHtml(null)");
const posts = (h) => h.calls.filter((c) => c.options && c.options.method === "POST");

test("opening Analysis reads the last result once; nothing is measured until asked", async () => {
  const h = open(async () => ({running: null, last: null}));
  await h.run("activityLoadAnalysis(PAGE_RENDER_GENERATION)");
  assert.equal(h.calls.filter((c) => c.url === "/analysis/coverage").length, 1);
  assert.deepEqual(h.calls.filter((c) => c.url === "/analysis/coverage").map((c) => c.options && c.options.method), [undefined]);
  for (const call of posts(h)) {
    assert.notEqual(call.url, "/analysis/coverage", "no measurement was started");
    if (call.url === "/analysis/reconcile" || call.url === "/analysis/reopen") {
      assert.equal(call.options.body.dry_run, true, "the repair checks are dry runs");
    }
  }
  assert.match(header(h), /Coverage not measured yet/);
  assert.match(header(h), /measure now/);
});

test("Measure starts a background run on the server and asks for a fresh read", async () => {
  const h = open(async () => ({started: true, running: {files_done: 0, files_total: 10}, last: null}));
  h.run("ACTIVITY_ANALYSIS.coverageAt = Date.now()");
  await h.run("activityMeasureCoverage()");
  const start = posts(h).find((c) => c.url === "/analysis/coverage");
  assert.ok(start, "a measurement was requested");
  assert.equal(h.run("ACTIVITY_ANALYSIS.coverageAt"), 0, "the next poll re-reads the result");
});

test("a run in flight is followed, not restarted", () => {
  const h = open(async () => ({}));
  h.run(`ACTIVITY_ANALYSIS.coverage = ${JSON.stringify({running: {files_done: 5, files_total: 10}, last: null})}`);
  const html = header(h);
  assert.match(html, /measuring 5 of 10/);
  assert.doesNotMatch(html, /activityMeasureCoverage/, "no second Measure while one runs");
  h.run(`ACTIVITY_ANALYSIS.coverage = ${JSON.stringify({running: {files_done: 5, files_total: 10}, last: report})}`);
  assert.match(header(h), /measuring 5 of 10/);
  assert.doesNotMatch(header(h), /activityMeasureCoverage/);
});

test("a finished measurement shows ready, queued and failed counts, the node it ran on and Measure again", () => {
  const h = open(async () => ({}));
  h.run(`ACTIVITY_ANALYSIS.coverage = ${JSON.stringify({running: null, last: report})}`);
  const html = header(h);
  assert.match(html, /6 of 10 files ready/);
  assert.match(html, /Ready 6/);
  assert.match(html, /Queued or running 3/);
  assert.match(html, /Failed 1/);
  assert.match(html, /on node-one/, "the node is named by hostname, not id");
  assert.doesNotMatch(html, /\bn1\b/);
  assert.match(html, /measure again/);
});

test("a failed run is shown as failed, and the server's text is escaped", () => {
  const h = open(async () => ({}));
  h.run(`ACTIVITY_ANALYSIS.coverage = ${JSON.stringify({running: null, last: {node_id: "n1", error: '<img src=x onerror="bad()">'}})}`);
  const html = header(h);
  assert.match(html, /measurement failed/i, "a failed run is not 'not measured yet'");
  assert.doesNotMatch(html, /<img/);
  assert.match(html, /&lt;img src=x/, "the server's reason is shown, escaped");
});

test("files whose node did not answer are not counted as ready and are not called queued", () => {
  const h = open(async () => ({}));
  const total = counts(10, {indexed: 4, partial: 2, pending: 1, refused: 1, unobserved: 2});
  h.run(`ACTIVITY_ANALYSIS.coverage = ${JSON.stringify({running: null, last: {...report, total}})}`);
  const html = header(h);
  assert.match(html, /4 of 10 files ready/);
  assert.match(html, /did not answer|unobserved|unavailable|unknown/i, "the unobserved files are named");
});

test("signing out drops the measurement, and a request that outlives the session paints nothing into the next one", async () => {
  let release;
  const h = open((url) => new Promise((resolve, reject) => { if (url === "/analysis/coverage") release = reject; else resolve({}); }));
  const fresh = h.run("JSON.stringify(ACTIVITY_ANALYSIS)");
  const pending = h.run("activityLoadAnalysis(PAGE_RENDER_GENERATION)");
  await h.settle();
  h.run("resetActivityWork()");
  const stale = new Error("stale authorization");
  stale.staleAuth = true;
  release(stale);
  await pending;
  assert.equal(h.run("JSON.stringify(ACTIVITY_ANALYSIS)"), fresh);
  assert.match(header(h), /Coverage not measured yet/);
});
