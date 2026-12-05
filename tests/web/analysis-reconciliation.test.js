"use strict";

// Activity › Work › Analysis › Repairs: re-creating analysis requests for the
// current engine, and re-indexing files whose older index stopped early.
//
// What this file protects: a repair only ever acts on what the operator was
// shown (the server's own dry run, eligible rows only) and sends exactly those
// request/candidate ids, in batches; it never silently reassigns work away from
// an unavailable node; a half-applied repair is not offered again from a stale
// preview; and signing out stops a batch before it can use another session.
//
// The old reconciliation panel's own flow is gone on purpose: it paged the whole
// backlog by cursor, listed every row with a title, had a "reassign unavailable"
// option and its own Apply-N-repairs counter. Repairs now show the first dry-run
// page and a count ("+" when there is more), so the cursor, preview-completeness
// and option-invalidation cases were dropped; the guarantees that survive are
// the ones below.

const assert = require("node:assert/strict");
const {test} = require("node:test");

const {loadActivity} = require("./activity-harness.js");

const candidate = (i, eligible = true) => ({request_id: `r${i}`, candidate_id: `hash${i}`, title: '<img src=x onerror="bad()">', reason: "engine_changed", eligible, target_node_id: "a", replacement_node_id: "b"});
const candidates = (count, start = 0) => Array.from({length: count}, (_, i) => candidate(start + i));

function withRepairs(api, repairs) {
  const h = loadActivity({api});
  h.run(`ACTIVITY_ANALYSIS.repairs = ${JSON.stringify(repairs)}`);
  return h;
}
const reconcileApplies = (h) => h.calls.filter((c) => c.url === "/analysis/reconcile" && c.options.body.dry_run === false);

test("repairs are read from the server's dry run and offer only eligible rows", async () => {
  const h = loadActivity({api: async (url, options) => {
    if (url === "/analysis/reconcile") return {candidates: [candidate(1), candidate(2, false), candidate(3)], next_cursor: "r3"};
    if (url === "/analysis/reopen") return {candidates: [{file_id: 1, eligibility: "eligible"}, {file_id: 2, eligibility: "completed"}]};
    return {};
  }});
  const repairs = JSON.parse(JSON.stringify(await h.run("activityLoadRepairs()")));
  assert.deepEqual(repairs.reconcile.map((r) => r.request_id), ["r1", "r3"]);
  assert.equal(repairs.reconcileMore, true, "more than one page is said, not hidden");
  assert.deepEqual(repairs.legacy.map((r) => r.file_id), [1]);
  for (const call of h.calls) assert.equal(call.options.body.dry_run, true, "loading changes nothing");
  assert.equal(h.calls.find((c) => c.url === "/analysis/reconcile").options.body.reassign_unavailable, false);
});

test("the repair rows render their counts without echoing server text", () => {
  const h = withRepairs(async () => ({}), {reconcile: candidates(3), reconcileMore: true, legacy: [], names: {}});
  const html = h.run("activityAnalysisHeaderHtml(null)");
  assert.match(html, /3 queued requests\+ were created for an older analysis engine/);
  assert.match(html, /Review the 3/, "the lane offers a review, not the change itself");
  assert.doesNotMatch(html, /Re-create these/, "nothing to apply until the review is open");
  h.run("activityToggle('review:reconcile', true)");
  assert.match(h.run("activityAnalysisHeaderHtml(null)"), /Re-create these 3/);
  assert.doesNotMatch(html, /<img/);
});

test("applying sends exactly the previewed candidates, in batches, without reassigning", async () => {
  const h = withRepairs(async (url, options) => ({results: options.body.candidates.map(({request_id}, i) => ({request_id, status: i === 0 ? "changed" : "reconciled"}))}),
    {reconcile: candidates(137), reconcileMore: false, legacy: [], names: {}});
  await h.run("activityApplyReconcile()");
  const sent = reconcileApplies(h);
  assert.deepEqual(sent.map((c) => c.options.body.candidates.length), [100, 37]);
  assert.deepEqual(sent[1].options.body.candidates[0], {request_id: "r100", candidate_id: "hash100"});
  assert.deepEqual(Object.keys(sent[0].options.body.candidates[0]).sort(), ["candidate_id", "request_id"], "no extra fields ride along");
  for (const call of sent) assert.equal(call.options.body.reassign_unavailable, false);
  assert.ok(h.toasts.some((t) => /135 re-created/.test(t)), `toasts: ${h.toasts}`);
});

test("nothing is sent when there is nothing previewed, or when the review is opened and cancelled", async () => {
  const empty = withRepairs(async () => ({}), {reconcile: [], reconcileMore: false, legacy: [], names: {}});
  await empty.run("activityApplyReconcile()");
  assert.equal(empty.calls.length, 0);
  const declined = withRepairs(async () => ({}), {reconcile: candidates(2), reconcileMore: false, legacy: [], names: {}});
  declined.run("activityToggle('review:reconcile', true)");
  declined.run("activityToggle('review:reconcile', false)");
  assert.equal(declined.calls.length, 0, "opening and cancelling the review sends nothing");
});

test("a partial apply keeps what was acknowledged and requires a fresh preview before the next", async () => {
  let applies = 0;
  const h = withRepairs(async (url, options) => {
    if (++applies === 2) throw Error("connection lost");
    return {results: options.body.candidates.map((x) => ({...x, status: "reconciled"}))};
  }, {reconcile: candidates(101), reconcileMore: false, legacy: [], names: {}});
  h.run("ACTIVITY_ANALYSIS.repairsAt = Date.now()");
  await h.run("activityApplyReconcile()");
  assert.equal(reconcileApplies(h).length, 2);
  assert.ok(h.toasts.some((t) => /connection lost/.test(t)), "the failure is shown");
  assert.equal(h.run("ACTIVITY_ANALYSIS.repairsAt"), 0, "the stale preview is not offered again; the next poll re-reads it");
});

test("signing out stops a batch repair before it can use another session", async () => {
  let h;
  h = withRepairs(async (url, options) => {
    h.run("resetActivityWork()");
    return {results: options.body.candidates.map((x) => ({...x, status: "reconciled"}))};
  }, {reconcile: candidates(101), reconcileMore: false, legacy: [], names: {}});
  await h.run("activityApplyReconcile()");
  assert.equal(reconcileApplies(h).length, 1, "the second batch was never sent");
  assert.equal(h.run("ACTIVITY_ANALYSIS.repairs"), null);
});

test("re-indexing sends the previewed files for the one repair revision, and nothing else", async () => {
  const legacy = [{file_id: 1, eligibility: "eligible"}, {file_id: 2, eligibility: "eligible"}];
  const h = withRepairs(async () => ({results: [{status: "created"}, {status: "created"}]}), {reconcile: [], reconcileMore: false, legacy, names: {}});
  await h.run("activityApplyLegacy()");
  const apply = h.calls.find((c) => c.url === "/analysis/reopen" && c.options.body.dry_run === false);
  assert.ok(apply);
  assert.equal(apply.options.body.component, "fragment_index");
  assert.equal(apply.options.body.repair_revision, "video-completion-v1");
  assert.deepEqual(apply.options.body.candidates, legacy);
});

test("a retained deferral does not assert that playback is active", () => {
  const h = loadActivity();
  const info = JSON.parse(h.run('JSON.stringify(analysisErrorInfo("foreground_preempted"))'));
  assert.equal(info.title, "Analysis deferred");
  assert.match(JSON.stringify(info), /saved interruption reason/);
  assert.doesNotMatch(JSON.stringify(info), /Paused for playback/);
});
