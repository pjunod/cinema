"use strict";

// What the Activity redesign had left out and this pass restored, read from the
// shipped scripts (docs/mockups/activity-redesign.html is the spec: rows open
// in place, each fact once, unknown is never shown as zero or idle).
//
// What this file protects:
//   * a failure cause's "Show" filters Work by the server's own error code,
//     shown as a removable chip that a refresh keeps;
//   * a failed job that was retried says "Retrying" or "Fixed by retry" and
//     offers no second Retry; "Retry all N" counts what it would retry and is
//     absent at zero;
//   * Run / Drain / Pause send the server's own state switches, Drain only
//     where the group can decline new work;
//   * a DVR overview that failed or went stale reads as unknown, not idle;
//   * an opened analysis job shows its index diagnostics;
//   * a standalone server's Server, Now, Work and Starts views never talk
//     about nodes or a cluster;
//   * Settings › Analysis shows the group's state and links to where it is
//     changed; #/activity/analysis opens that group in Work.

const assert = require("node:assert/strict");
const {test} = require("node:test");

const {loadActivity} = require("./activity-harness.js");

const NODE_A = "5deeeebc-8f39-4cb5-8e4a-aa5f912f327f";
const NODE_B = "9a1c77e2-0000-4000-8000-aa5f912f327f";
const j = (value) => JSON.stringify(value);
const posts = (h) => h.calls.filter((c) => c.options && c.options.method === "POST").map((c) => [c.url, c.options.body]);
const text = (html) => html.replace(/<[^>]*>/g, " ").replace(/&[a-z#0-9]+;/g, " ").replace(/\s+/g, " ");

function group(id, extra = {}) {
  return {id, running: 0, queued: 0, blocked: 0, failed_24h: 0, state: "running", paused: false, drainable: true,
    pace_per_min: 0, pace_window_ms: 900000, eta_ms: null, churn: {window_ms: 300000, retries: 0, yields: 0, lost_leases: 0}, ...extra};
}
function overview(extra = {}) {
  return {observed_at_ms: Date.now(), state_all: "running", drainable: true, running_total: 0,
    groups: ["library", "analysis", "dv", "prep", "subtitles", "housekeeping"].map((id) => group(id)),
    churn: {window_ms: 300000, retries: 0, yields: 0, lost_leases: 0}, causes: [], running: [], blocked: [], finished: [],
    oldest_queued_ms: {}, nodes: {}, ...extra};
}
function load(detail = {}, extra = {}) {
  const h = loadActivity({api: extra.api, me: extra.me, hash: extra.hash});
  h.run(`ACTIVITY_DATA.detail = ${j({deliveries: [], live_tv: [], scans: [], offline: [], trakt: {}, producing: null, ...detail})}`);
  h.run(`ACTIVITY_DATA.overview = ${j(extra.overview || overview())}`);
  h.run("ACTIVITY_CLUSTER.at = Date.now(); var LIBS_CACHE = []");
  return h;
}

// ---- causes ---------------------------------------------------------------------
test("Show on a cause filters Work by its error code, as a chip that a refresh keeps", async () => {
  const calls = [];
  const h = load({}, {api: async (url) => { calls.push(url); return {jobs: [], total: 0, next_cursor: null}; }});
  h.run("activityShowCause('analysis', 'source_unavailable')");
  const query = new URLSearchParams(h.run("activityWorkQuery()"));
  assert.equal(query.get("error_code"), "source_unavailable");
  assert.equal(query.get("state"), "failed");
  assert.equal(query.get("group"), "analysis");
  assert.equal(query.get("q"), null, "the cause is not a search");
  h.run("ACTIVITY_DATA.work = {jobs: [], total: 0}");
  const html = h.run("activityWorkTableHtml(ACTIVITY_DATA.overview)");
  assert.match(html, /Cause: Source file is unavailable/);
  assert.match(html, /aria-label="Remove the cause filter"/);
  assert.match(html, /Nothing failed with this cause/);
  // A refresh asks again with the same filter, and the chip is still there.
  await h.run("activityLoadWork(1, true)");
  assert.match(calls.at(-1), /error_code=source_unavailable/);
  assert.match(h.run("activityWorkTableHtml(ACTIVITY_DATA.overview)"), /Cause: Source file is unavailable/);
  // Removing the chip, or choosing another state, drops the filter.
  h.run("activityWorkSet({cause: null})");
  assert.doesNotMatch(h.run("activityWorkQuery()"), /error_code/);
  h.run("activityShowCause('analysis', 'source_unavailable')");
  h.run("activityWorkSet({state: 'queued'})");
  assert.doesNotMatch(h.run("activityWorkQuery()"), /error_code/);
});

test("a cause made only of requests lists them in place, from the analysis history", async () => {
  const cause = {group: "analysis", kind: "fragment_index", code: "copy_publication_retry", count: 2, retry_count: 2, request_only: 2, nodes: [NODE_A], retryable: true, last_ms: Date.now()};
  const row = (id, code, extra = {}) => ({row_key: `request:${id}`, request_id: id, job_id: "", file_id: "7", item_id: "70", title: `Title ${id}`, component: "fragment_index",
    target_node_id: NODE_A, attempts: 5, request_error_code: code, job_error_code: "", updated_at_ms: Date.now() - 60000, ...extra});
  const calls = [];
  const h = load({}, {hash: "#/activity", overview: overview({causes: [cause]}), api: async (url) => {
    calls.push(url);
    // The history's search matches more than the code: a title can contain it.
    return {rows: [row("a", "copy_publication_retry"), row("b", "copy_publication_retry", {item_id: null}), row("c", "index_source_io", {title: "copy_publication_retry the movie"}),
      row("d", "copy_publication_retry", {component: "skip_markers", title: "Another kind of work"})], next_cursor: null};
  }});
  const item = () => JSON.parse(h.run("JSON.stringify(activityAttentionItems(ACTIVITY_DATA.detail).map(a => ({key: a.key, acts: a.acts, det: a.det ? a.det() : null})))"))
    .find((i) => i.key === "attn:cause:analysis:copy_publication_retry");
  const closed = item();
  assert.match(closed.acts, /aria-expanded="false"[^>]*>Show them</);
  assert.doesNotMatch(closed.acts, /activityShowCause/, "the Work list has no rows for requests");
  assert.match(closed.acts, /Retry all 2/);
  assert.match(text(closed.det), /Loading/);

  h.run("activityToggle('attn:cause:analysis:copy_publication_retry')");
  await new Promise((done) => setTimeout(done, 0));
  assert.deepEqual(calls, ["/analysis/jobs?filter=counted&limit=100&q=copy_publication_retry"], "the list reads the requests the cause counts");
  const open = item();
  assert.match(open.acts, /aria-expanded="true"[^>]*>Hide them</);
  assert.match(open.det, /<a href="#\/item\/70">Title a<\/a>/);
  assert.match(text(open.det), /Title b/);
  assert.doesNotMatch(open.det, /the movie/, "another cause's request is not listed");
  assert.doesNotMatch(open.det, /Another kind of work/, "nor the same code under another kind of work");
  assert.match(text(open.det), /2 requests/);
  assert.match(text(open.det), /fragment index/);
  assert.match(text(open.det), /never reached a worker/);

  // Work's own cause list opens the same requests under its own key.
  assert.doesNotMatch(h.run("activityCausesHtml('analysis', ACTIVITY_DATA.overview)"), /Title a/);
  h.run("activityToggle('cause-requests:analysis:copy_publication_retry')");
  const lane = h.run("activityCausesHtml('analysis', ACTIVITY_DATA.overview)");
  assert.match(lane, /aria-expanded="true"[^>]*>Hide</);
  assert.match(lane, /Title a/);
  assert.equal(calls.length, 1, "the list both views share was read once");

  // A cause that has job rows still opens them in Work, and lists nothing here.
  const mixed = load({}, {overview: overview({causes: [{...cause, count: 3}]})});
  const acts = mixed.run("activityAttentionItems(ACTIVITY_DATA.detail)[0].acts");
  assert.match(acts, /activityShowCause\(/);
  assert.doesNotMatch(acts, /aria-expanded/);
});

test("a changed source is explained for every kind of work, not only analysis", () => {
  const h = load();
  const info = JSON.parse(h.run("JSON.stringify(analysisErrorInfo('source_changed'))"));
  assert.equal(info.title, "Source file changed");
  assert.doesNotMatch(`${info.title} ${info.detail} ${info.next}`, /analysis|index/i);
  assert.match(info.detail, /replaced or modified while this work was running/);
  const causes = [{group: "subtitles", kind: "subtitle_extract", code: "source_changed", count: 1, retry_count: 0, request_only: 0, nodes: [], retryable: false, last_ms: Date.now()}];
  const item = JSON.parse(load({}, {overview: overview({causes})}).run("JSON.stringify(activityAttentionItems(ACTIVITY_DATA.detail)[0])"));
  assert.match(item.t, /failed: source file changed$/);
  assert.match(item.s, /Wait for the file copy or replacement to finish/);
});

test("Retry all counts what it would retry and is absent at zero", () => {
  const causes = [
    {group: "analysis", kind: "fragment_index_build", code: "source_unavailable", count: 9, retry_count: 4, nodes: [], retryable: true, last_ms: Date.now()},
    {group: "analysis", kind: "fragment_index_build", code: "unsupported", count: 2, retry_count: 0, nodes: [], retryable: false, last_ms: Date.now()},
  ];
  const h = load({}, {overview: overview({causes})});
  const lane = h.run("activityCausesHtml('analysis', ACTIVITY_DATA.overview)");
  assert.match(lane, /Retry all 4/, "the count is what a retry would act on, not every failure");
  assert.doesNotMatch(lane, /Retry all 9/);
  assert.equal((lane.match(/Retry all/g) || []).length, 1, "no Retry all on a cause with nothing to retry");
  const attention = h.run("activityAttentionItems(ACTIVITY_DATA.detail).map(a => a.acts).join('')");
  assert.match(attention, /Retry all 4/);
  assert.equal((attention.match(/Retry all/g) || []).length, 1);
});

test("failures being retried are said so, and a cause made only of them reads as in progress", () => {
  const cause = (code, count, retry_count, retrying) => ({group: "analysis", kind: "fragment_index_build", code, count, retry_count, retrying, request_only: 0, nodes: [], retryable: retry_count > 0, last_ms: Date.now()});
  const causes = [cause("source_unavailable", 5, 3, 2), cause("index_source_io", 2, 0, 2), cause("index_process_failed", 1, 0, 0)];
  const h = load({}, {overview: overview({causes})});
  const items = JSON.parse(h.run("JSON.stringify(activityAttentionItems(ACTIVITY_DATA.detail))"));
  const [mixed, working, stuck] = ["source_unavailable", "index_source_io", "index_process_failed"].map((code) => items.find((i) => i.key === `attn:cause:analysis:${code}`));
  // Some of a cause being retried: still a failure to attend to, and it says how many are under way.
  assert.equal(mixed.tone, "bad");
  assert.match(mixed.t, /^5 analysis jobs failed: /);
  assert.match(mixed.s, /^2 being retried\. /);
  assert.match(mixed.acts, /Retry all 3/);
  // All of a cause being retried: work in progress, not a failure nothing can retry.
  assert.equal(working.tone, "acc");
  assert.match(working.t, /^2 analysis jobs being retried: /);
  assert.match(working.s, /They failed and are being retried now/);
  assert.doesNotMatch(working.acts, /Retry all/);
  // No retry under way and none offered: unchanged.
  assert.equal(stuck.tone, "bad");
  assert.match(stuck.t, /^1 analysis job failed: /);
  assert.doesNotMatch(stuck.s, /being retried/);
  const lane = h.run("activityCausesHtml('analysis', ACTIVITY_DATA.overview)");
  assert.match(lane, /data-key="cause:index_source_io"><span class="act-dot acc"><\/span><div class="b"><b>[^<]* · 2 jobs · being retried<\/b>/);
  assert.match(lane, /data-key="cause:source_unavailable"><span class="act-dot (bad|warn|)"><\/span><div class="b"><b>[^<]* · 5 jobs<\/b><span>2 being retried\. /);
  // An overview that does not send the count (an older server) changes nothing.
  const old = JSON.parse(load({}, {overview: overview({causes: [{...causes[1], retrying: undefined}]})}).run("JSON.stringify(activityAttentionItems(ACTIVITY_DATA.detail)[0])"));
  assert.equal(old.tone, "bad");
  assert.match(old.t, /jobs failed: /);
  // One in-progress request-only cause reads in the singular.
  const one = JSON.parse(load({}, {overview: overview({causes: [cause("index_source_io", 1, 0, 1)]})}).run("JSON.stringify(activityAttentionItems(ACTIVITY_DATA.detail)[0])"));
  assert.match(one.t, /^1 analysis job being retried: /);
  assert.match(one.s, /It failed and is being retried now/);
});

test("Needs attention counts the causes past the third and opens their groups in Work", () => {
  const cause = (group, code, count) => ({group, kind: "x", code, count, retry_count: 0, request_only: 0, nodes: [], retryable: false, last_ms: Date.now()});
  const causes = [cause("analysis", "a", 9), cause("analysis", "b", 8), cause("analysis", "c", 7), cause("analysis", "d", 6), cause("subtitles", "e", 5), cause("analysis", "f", 4)];
  const items = (list) => JSON.parse(load({}, {overview: overview({causes: list})}).run("JSON.stringify(activityAttentionItems(ACTIVITY_DATA.detail))"));
  const more = items(causes).find((i) => i.key === "attn:causes-more");
  assert.equal(more.t, "And 3 more causes");
  assert.match(more.s, /^15 failed jobs\./);
  assert.equal((more.acts.match(/<button/g) || []).length, 2, "one button per group");
  assert.equal(items(causes.slice(0, 4)).find((i) => i.key === "attn:causes-more").t, "And 1 more cause");
  assert.equal(items(causes.slice(0, 3)).some((i) => i.key === "attn:causes-more"), false);
  // The button opens that group's failures, where every cause is listed.
  const h = load({}, {overview: overview({causes}), api: async () => ({jobs: [], total: 0, next_cursor: null})});
  h.run("activityShowWork('analysis', 'failed')");
  assert.equal(new URLSearchParams(h.run("activityWorkQuery()")).get("group"), "analysis");
  assert.equal((h.run("activityCausesHtml('analysis', ACTIVITY_DATA.overview)").match(/class="act-cause"/g) || []).length, 5);
});

test("a superseded pipeline never tells the operator to retry", () => {
  const info = JSON.parse(load().run('JSON.stringify(analysisErrorInfo("pipeline_superseded"))'));
  assert.match(info.next, /^No action is needed/);
  assert.doesNotMatch(info.next, /^Retry|then retry/i);
});

test("Retry all keeps asking from the server's cursor while it says there is more, even past a page of skips", async () => {
  const bodies = [];
  const h = load({}, {api: async (url, opts) => {
    if (url !== "/cluster/jobs/retry-cause") return {};
    bodies.push(opts.body);
    const n = bodies.length;
    if (n === 1) return {retried: 0, existing: 0, skipped: 500, more: true, cursor: "c1"};
    if (n === 2) return {retried: 500, existing: 0, skipped: 0, more: true, cursor: "c2"};
    return {retried: 12, existing: 1, skipped: 0, more: false, cursor: null};
  }});
  await h.run("activityRetryCause('analysis', 'source_unavailable')");
  assert.equal(bodies.length, 3, "a page of skips does not stop the loop");
  assert.equal(bodies[0].cursor, undefined, "the first call starts from the beginning");
  assert.equal(bodies[1].cursor, "c1");
  assert.equal(bodies[2].cursor, "c2");
  assert.ok(h.toasts.some((t) => /Retried 512 failed jobs; 1 already had a retry; 500 skipped/.test(t)), `toasts: ${h.toasts}`);
});

test("Retry all says a released copy index request is rebuilt at the next play, not that it was retried", async () => {
  const answers = [{retried: 0, released: 3, existing: 0, skipped: 0, more: true, cursor: "c1"}, {retried: 2, released: 1, existing: 0, skipped: 0, more: false, cursor: null}];
  const h = load({}, {api: async (url) => url === "/cluster/jobs/retry-cause" ? answers.shift() : {}});
  await h.run("activityRetryCause('analysis', 'copy_publication_retry')");
  assert.ok(h.toasts.some((t) => /^Retried 2 failed jobs; released 4 failed copy index requests, rebuilt when the title is next played as a copy\.$/.test(t)), `toasts: ${h.toasts}`);

  const only = [{retried: 0, released: 500, existing: 0, skipped: 0, more: true, cursor: "c1"}, {retried: 0, released: 1, existing: 0, skipped: 0, more: false, cursor: null}];
  const g = load({}, {api: async (url) => url === "/cluster/jobs/retry-cause" ? only.shift() : {}});
  await g.run("activityRetryCause('analysis', 'copy_publication_retry')");
  assert.ok(g.toasts.some((t) => /^Released 501 failed copy index requests, rebuilt/.test(t)), `toasts: ${g.toasts}`);
  assert.ok(!g.toasts.some((t) => /Retried/.test(t)), "nothing was retried");

  // A request settled as superseded is not said to be retried either.
  const settled = [{retried: 1, released: 0, superseded: 2, existing: 0, skipped: 0, more: true, cursor: "c1"}, {retried: 0, released: 0, superseded: 1, existing: 0, skipped: 0, more: false, cursor: null}];
  const s = load({}, {api: async (url) => url === "/cluster/jobs/retry-cause" ? settled.shift() : {}});
  await s.run("activityRetryCause('analysis', 'index_source_io')");
  assert.ok(s.toasts.some((t) => /^Retried 1 failed job; settled 3 requests for a retired indexing engine as superseded\.$/.test(t)), `toasts: ${s.toasts}`);

  // One answer carries the server's own note.
  const one = load({}, {api: async (url) => url === "/cluster/jobs/retry-cause" ? {retried: 0, released: 1, existing: 0, skipped: 0, more: false, cursor: null, note: "Released 1 failed copy index request, rebuilt when the title is next played as a copy."} : {}});
  await one.run("activityRetryCause('analysis', 'copy_publication_retry')");
  assert.ok(one.toasts.some((t) => /^Released 1 failed copy index request, rebuilt/.test(t)), `toasts: ${one.toasts}`);
});

test("a failed job with a retry says Retrying or Fixed by retry, and offers no second Retry", () => {
  const h = load();
  const live = {id: "f1", state: "failed", retry_supported: true, retry: {job_id: "f1-r", state: "running"}};
  const fixed = {id: "f2", state: "failed", retry_supported: true, retry: {job_id: "f2-r", state: "succeeded"}};
  const plain = {id: "f3", state: "failed", retry_supported: true, retry: null};
  assert.match(h.run(`activityJobState(${j(live)})`), /Retrying/);
  assert.match(h.run(`activityJobState(${j(fixed)})`), /Fixed by retry/);
  assert.doesNotMatch(h.run(`activityJobActions(${j(live)}, false)`), />Retry</);
  assert.doesNotMatch(h.run(`activityJobActions(${j(fixed)}, true)`), />Retry</);
  assert.match(h.run(`activityJobActions(${j(live)}, true)`), /Open the retry/);
  assert.match(h.run(`activityJobActions(${j(plain)}, false)`), />Retry</);
});

test("a file verdict is shown as settled, in plain tone, and offers no Retry", () => {
  const h = load();
  const verdict = {id: "v1", kind: "fragment_index_build", group: "analysis", state: "failed", error_code: "unsupported", settled: true, retry_supported: false, failed_attempts: 1, retry: null};
  const failure = {...verdict, id: "v2", error_code: "source_unavailable", settled: false, retry_supported: true};
  assert.match(h.run(`activityJobState(${j(verdict)})`), /Settled/);
  assert.doesNotMatch(h.run(`activityJobState(${j(verdict)})`), /Failed|class="[^"]*bad/);
  assert.doesNotMatch(h.run(`activityJobProgressHtml(${j(verdict)})`), /class="d bad"/);
  assert.doesNotMatch(h.run(`activityJobActions(${j(verdict)}, true)`), />Retry</);
  // So is a video that ends before its own declared duration on a clean exit.
  const short = {...verdict, id: "v3", error_code: "source_video_short"};
  assert.match(h.run(`activityJobState(${j(short)})`), /Settled/);
  assert.match(h.run(`activityJobProgressHtml(${j(short)})`), /Selected video ended early/);
  assert.doesNotMatch(h.run(`activityJobProgressHtml(${j(short)})`), /class="d bad"/);
  assert.doesNotMatch(h.run(`activityJobActions(${j(short)}, true)`), />Retry</);
  // And a video whose content does not parse: only another file helps.
  const damaged = {...verdict, id: "v4", error_code: "source_video_damaged"};
  assert.match(h.run(`activityJobState(${j(damaged)})`), /Settled/);
  assert.match(h.run(`activityJobProgressHtml(${j(damaged)})`), /video is damaged/);
  assert.doesNotMatch(h.run(`activityJobActions(${j(damaged)}, true)`), />Retry</);
  assert.match(h.run(`activityJobState(${j(failure)})`), /Failed/);
  assert.match(h.run(`activityJobProgressHtml(${j(failure)})`), /class="d bad"/);
  assert.match(h.run(`activityJobActions(${j(failure)}, false)`), />Retry</);
});

test("jobs that wait for one server are one Needs attention line per server", () => {
  const bound = (id, node) => ({id, kind: "artifact_hydrate", group: "prep", state: "queued", blocked: true, node_bound: true, target_node_id: node, refused_by: node, waits_for_node: node,
    reason: "It can only run on that server, so it waits for it: source is in maintenance and is not taking new work.", created_at_ms: 1});
  const pinned = {id: "p1", kind: "library_scan", group: "library", state: "queued", blocked: true, node_bound: false, target_node_id: NODE_B, refused_by: NODE_B, suggested_node: NODE_A,
    reason: "It is set to run on a node that is not taking work: source is in maintenance and is not taking new work. Run it on another node.", created_at_ms: 1};
  // Bound to the same server, but blocked for another reason: the server did
  // not count it, so it keeps its own line.
  const refused = {id: "r1", kind: "artifact_verify", group: "prep", state: "queued", blocked: true, node_bound: true, target_node_id: NODE_B, refused_by: NODE_B,
    reason: "source turned it down twice (source_unreadable); it waits for another node to take it.", created_at_ms: 1};
  const blocked = [bound("h1", NODE_B), bound("h2", NODE_B), bound("h3", NODE_B), pinned, refused];
  const waiting_on_nodes = [{node_id: NODE_B, count: 3, bound: 3, unreachable: 0, more: false, reason: "source is in maintenance and is not taking new work."}];
  const cluster = {clustered: true, local_node_id: NODE_A, node_hostnames: {[NODE_A]: "nas", [NODE_B]: "source"}};
  const attention = (o) => JSON.parse(load(cluster, {overview: overview(o)}).run("JSON.stringify(activityAttentionItems(ACTIVITY_DATA.detail))"));
  const h = load(cluster, {overview: overview({blocked, blocked_total: 5, waiting_on_nodes}), api: async () => ({jobs: [], total: 0, next_cursor: null})});
  const items = JSON.parse(h.run("JSON.stringify(activityAttentionItems(ACTIVITY_DATA.detail))"));
  assert.deepEqual(items.map((i) => i.key), [`attn:waits:${NODE_B}`, "attn:blocked:p1", "attn:blocked:r1"],
    "the three counted jobs are one line; every other blocked job keeps its own");
  const waits = items[0];
  assert.equal(waits.t, "3 jobs wait for source");
  assert.equal(waits.s, "source is in maintenance and is not taking new work. They can only run on that server.");
  assert.doesNotMatch(waits.t + waits.s + waits.acts, /another node|Run on|serve again/);
  assert.match(items[1].acts, /Run on nas now/, "a job that can move still offers the move");
  // One job, and a sample the server cut short.
  const one = (extra) => attention({blocked: [bound("h1", NODE_B)], waiting_on_nodes: [{...waiting_on_nodes[0], count: 1, bound: 1, ...extra}]})[0];
  assert.equal(one({}).t, "1 job waits for source");
  assert.match(one({}).s, /It can only run on that server\.$/);
  assert.equal(one({count: 50, bound: 50, more: true}).t, "50 jobs or more wait for source");
  // The rows stay reachable: Show them opens that server's queue in Work.
  h.run(`activityShowNodeQueue(${j(NODE_B)})`);
  const query = new URLSearchParams(h.run("activityWorkQuery()"));
  assert.deepEqual([query.get("state"), query.get("node_id"), query.get("group")], ["queued", NODE_B, null]);
  // A bound row offers no move anywhere, in the list or opened.
  for (const inDetail of [false, true]) assert.doesNotMatch(h.run(`activityJobActions(${j(blocked[0])}, ${inDetail})`), /Run on/);
  assert.equal(h.run(`activityRunOnButtons(${j(blocked[0])})`), "");
  // A hydration handed back while its holder is down says what it waits for.
  assert.equal(h.run(`activityAttemptWords(${j({outcome: "yielded", error_code: "artwork_holder_unreachable"})}, ${j(blocked[0])}).reason`), "Waiting for the server that holds the artwork");
  // A bound row the server did not count (an older server) still shows by itself.
  assert.deepEqual(attention({blocked: [bound("h1", NODE_B)]}).map((i) => i.key), ["attn:blocked:h1"]);
});

test("jobs waiting for an unreachable artwork holder are one line for that server, and each row says why", () => {
  const waiting = (id) => ({id, kind: "artifact_hydrate", group: "prep", state: "queued", blocked: true, node_bound: false, refused_by: NODE_B, waits_for_node: NODE_B,
    reason: `It copies artwork that ${NODE_B} holds, and ${NODE_B} cannot be reached; it waits for that server.`, not_before_ms: Date.now() + 60000, created_at_ms: 1});
  const cluster = {clustered: true, local_node_id: NODE_A, node_hostnames: {[NODE_A]: "nas", [NODE_B]: "source"}};
  const h = load(cluster, {overview: overview({blocked: [waiting("a1"), waiting("a2")], blocked_total: 2,
    waiting_on_nodes: [{node_id: NODE_B, count: 2, bound: 0, unreachable: 2, more: false, reason: "source cannot be reached."}]}),
    api: async () => ({jobs: [], total: 0, next_cursor: null})});
  const items = JSON.parse(h.run("JSON.stringify(activityAttentionItems(ACTIVITY_DATA.detail))"));
  assert.deepEqual(items.map((i) => [i.key, i.t, i.s]), [[`attn:waits:${NODE_B}`, "2 jobs wait for source", "source cannot be reached. They copy artwork that server holds."]]);
  // Nothing pins these jobs to the holder, so Show them opens the blocked list.
  assert.match(items[0].acts, /activityShowWork\("all","blocked"\)/);
  // The queued row says why, not only when it is tried next, and offers no move.
  assert.match(h.run(`activityJobProgressHtml(${j(waiting("a1"))})`), /cannot be reached; it waits for that server/);
  assert.doesNotMatch(h.run(`activityJobActions(${j(waiting("a1"))}, true)`), /Run on/);
  // Some of each on one server.
  const mixed = JSON.parse(load(cluster, {overview: overview({blocked: [waiting("a1")],
    waiting_on_nodes: [{node_id: NODE_B, count: 3, bound: 2, unreachable: 1, more: false, reason: "source is in maintenance and is not taking new work."}]})})
    .run("JSON.stringify(activityAttentionItems(ACTIVITY_DATA.detail))"))[0];
  assert.equal(mixed.s, "source is in maintenance and is not taking new work. 2 jobs can only run on that server; 1 job copies artwork that server holds.");
});

// ---- run, drain, pause ----------------------------------------------------------------
test("Run, Drain and Pause send the server's own switches, and Drain shows only where it can apply", async () => {
  const groups = overview().groups.map((g) => g.id === "dv" ? {...g, drainable: false} : g.id === "analysis" ? {...g, state: "paused", paused: true} : g);
  const h = load({}, {overview: overview({groups})});
  const seg = h.run("activityStateSeg('analysis', 'Analysis work', 'paused', true)");
  assert.deepEqual([...seg.matchAll(/>(Run|Drain|Pause)</g)].map((m) => m[1]), ["Run", "Drain", "Pause"]);
  assert.match(seg, /aria-pressed="true"[^>]*>Pause</);
  assert.doesNotMatch(h.run("activityStateSeg('dv', 'Dolby Vision work', 'running', false)"), />Drain</);
  assert.equal(h.run("activityStateSeg('dv', 'x', '', true)"), "", "an unknown state offers nothing");
  // Paused to draining: decline new work first, then lift the pause.
  await h.run("activitySetGroupState('analysis', 'draining')");
  assert.deepEqual(posts(h), [
    ["/cluster/jobs/drain", {group: "analysis", draining: true}],
    ["/cluster/jobs/pause", {group: "analysis", paused: false}],
  ]);
  // All background work uses group null.
  h.calls.length = 0;
  await h.run("activitySetGroupState(null, 'paused')");
  assert.deepEqual(posts(h), [["/cluster/jobs/pause", {group: null, paused: true}]]);
});

test("the All control and the group header show the state the server reports", () => {
  const h = load({}, {overview: overview({state_all: "draining", draining_all: true, causes: [
    {group: "analysis", kind: "fragment_index_build", code: "source_unavailable", count: 3, retry_count: 3, request_only: 0, nodes: [], retryable: true, last_ms: Date.now()},
    {group: "analysis", kind: "skip_markers", code: "source_unavailable_req", count: 2, retry_count: 2, request_only: 2, nodes: [], retryable: true, last_ms: Date.now()}]})});
  const all = h.run("activityAllControlHtml(ACTIVITY_DATA.overview)");
  assert.match(all, /aria-pressed="true"[^>]*>Drain</);
  assert.match(all, /Draining: queued and running work finishes/);
  assert.doesNotMatch(all, /by node/, "a standalone server has no per-node view to link to");
  // While all work drains the server declines retries, so none is offered.
  const lane = h.run("activityCausesHtml('analysis', ACTIVITY_DATA.overview)");
  assert.doesNotMatch(lane, /Retry all/);
  assert.match(lane, /retries are declined while draining/);
  assert.doesNotMatch(h.run(`activityJobActions(${j({id: "f", group: "analysis", state: "failed", retry_supported: true})}, true)`), />Retry</);
  assert.match(h.run("activityGroupHeaderHtml('dv', ACTIVITY_DATA.overview)"), /All background work is draining/);
  // A cause made only of requests that never had a job opens them in place.
  assert.equal((lane.match(/>Show</g) || []).length, 2);
  assert.equal((lane.match(/activityShowCause\(/g) || []).length, 1, "only job rows are in the Work list");
});

// ---- recordings -------------------------------------------------------------------------
test("a DVR overview that failed or went stale reads as unknown, never as nothing recording", () => {
  const h = load();
  h.run("ACTIVITY_DVR.loaded = true; ACTIVITY_DVR.rows = []; ACTIVITY_DVR.error = 'the server did not report recordings'");
  const strip = text(h.run("activityStripHtml(ACTIVITY_DATA.detail)"));
  assert.match(strip, /Recording — status unavailable/);
  const now = h.run("activityNowHtml()");
  assert.match(now, /Recording status unavailable:/);
  assert.doesNotMatch(now, /Nothing recording/);
  // A received overview that has aged past its freshness window is unknown too.
  h.run("ACTIVITY_DVR.error = null; DVR_SHARED.overview = {version: 1, availability: 'complete', observation_age_ms: 0, active: [], counts: {}}; DVR_SHARED.receivedAt = Date.now() - 60000");
  assert.match(h.run("activityDvrUnknown()"), /waiting for a fresh update/);
  h.run("DVR_SHARED.receivedAt = Date.now()");
  assert.equal(h.run("activityDvrUnknown()"), "");
  assert.match(h.run("activityNowHtml()"), /Nothing recording/);
});

test("an opened recording shows attempts, late start and older events, and a finished one opens with its actions", () => {
  const h = load();
  const nowS = Math.floor(Date.now() / 1000);
  const row = {recording_id: "rec-1", title: "Match", episode_title: "Final", guide_number: "4.1", channel_name: "KXTV",
    airing_start: nowS - 600, airing_end: nowS + 600, capture_start: nowS - 660, capture_end: nowS + 660, late_start_s: 42, gap_s: 0,
    display_state: "recording", can_stop: true, can_view_diagnostics: true,
    observation: {owner_node_id: NODE_A, attempt: 2, phase: "writing", observation_age_ms: 1000}};
  h.run(`DVR_SHARED.overview = {version: 1, availability: 'complete', observation_age_ms: 0, active: [${j(row)}], active_total: 70, active_truncated: true, counts: {}}; DVR_SHARED.receivedAt = Date.now(); ACTIVITY_DVR.loaded = true; ACTIVITY_DVR.rows = [${j(row)}]`);
  h.run("ACTIVITY_DATA.recEvents.set('rec-1', {rows: [{occurred_at_ms: Date.now(), kind: 'attempt_started'}], next: 'cursor-1', at: Date.now(), busy: false})");
  h.run("ACTIVITY_UI.open.add('rec:rec-1')");
  const html = h.run("activityRecRow(ACTIVITY_DVR.rows[0])");
  assert.match(html, /Final/, "the episode title");
  assert.match(html, /<span>Attempts<\/span>2/);
  assert.equal((html.match(/>Gaps</g) || []).length, 1, "Gaps is one fact, once");
  assert.match(html, /Late start/);
  assert.match(html, /Runtime phase/);
  assert.match(html, /Load older events/);
  assert.match(html, /69 more active captures/);
  // Load older events asks for the next page with the cursor.
  const pages = [];
  const g = load({}, {api: async (url) => { pages.push(url); return url.includes("before=") ? {rows: [{event_id: 1, occurred_at_ms: 1, kind: "scheduled"}], next: null} : {rows: [{event_id: 2, occurred_at_ms: 2, kind: "attempt_started"}], next: "c1"}; }});
  g.run("location.hash = '#/activity'");
  return g.run("activityRecOlder('rec-1')").then(() => {
    assert.ok(pages.some((u) => /limit=100&before=c1/.test(u)), `pages: ${pages}`);
    assert.equal(g.run("ACTIVITY_DATA.recEvents.get('rec-1').rows.length"), 2);
    // A just-finished recording opens in place with Play, Mark reviewed and Delete.
    const done = {id: "rec-2", title: "Morning Report", state: "done", airing_start: nowS - 3000, airing_end: nowS - 600, item_id: 301, file_id: 401, gap_s: 0, bytes: 2e9};
    h.run(`ACTIVITY_DVR.attention = [{recording: {id: 'rec-2'}, latest_attention_sequence: 7}]; ACTIVITY_UI.open.add('recdone:rec-2')`);
    const opened = h.run(`activityRecDoneRow(${j(done)})`);
    assert.match(opened, /href="#\/item\/301"[^>]*>Play</);
    assert.match(opened, /reviewDvrRecording\(7,&quot;rec-2&quot;\)/);
    assert.match(opened, /liveTvDeleteRecording\(&quot;rec-2&quot;/);
    assert.match(opened, /Open in Recordings/);
  });
});

// ---- analysis -------------------------------------------------------------------------
test("an opened analysis job shows its index diagnostics from the job detail", () => {
  const h = load();
  const job = {id: "job-copper", kind: "fragment_index_build", group: "analysis", state: "failed", error_code: "source_unavailable", failed_attempts: 1, created_at_ms: 1};
  const index_diagnostic = {selected_stream: 0, expectation_provenance: "container_duration", expected_ms: 5400000, covered_ms: 1260000,
    output_bytes: 182000, elapsed_ms: 41000, budget_ms: 600000, exit_category: "source_io", stderr_tail: ["read error <at> 0x3a1f"]};
  h.run(`ACTIVITY_DATA.jobDetail.set('job-copper', {at: Date.now(), detail: ${j({job: {...job, index_diagnostic}, attempts: []})}})`);
  h.run("ACTIVITY_UI.open.add('diag:job-copper')");
  const html = h.run(`activityJobDetailHtml(${j(job)})`);
  assert.match(html, /Index diagnostics/);
  assert.match(html, /container duration/);
  assert.match(html, /stream 0/);
  assert.match(html, /source io/);
  assert.match(html, /read error &lt;at&gt; 0x3a1f/, "the process output is escaped");
  assert.ok(!h.calls.some((c) => c.url.startsWith("/analysis")), "nothing is fetched from /analysis");
});

test("the analysis header splits the queue in one line and opens coverage by picture class", () => {
  const h = load({clustered: true, analysis: {available: true, now_ms: Date.now(), health: {verdict: "healthy", eligible: 40, waiting: 3, incompatible: 2, oldest_queued_at_ms: Date.now() - 3600000}}});
  h.run(`ACTIVITY_ANALYSIS.coverage = ${j({last: {finished_at_ms: Date.now(), elapsed_ms: 94000, total: {files: 10, indexed: 8, refused: 1, unsupported: 0},
    classes: {sdr: {files: 6, indexed: 6}, dolby_vision_p8: {files: 4, indexed: 2, refused: 1}}}})}`);
  let html = h.run("activityAnalysisHeaderHtml(ACTIVITY_DATA.overview)");
  assert.match(html, /In the queue: 40 can start now · 3 waiting to retry · 2 queued for an engine no node runs · oldest queued/);
  assert.doesNotMatch(html, /By picture class/, "closed until opened");
  h.run("ACTIVITY_UI.open.add('cov:classes')");
  html = h.run("activityAnalysisHeaderHtml(ACTIVITY_DATA.overview)");
  assert.match(html, /By picture class/);
  assert.match(html, /Dolby Vision P8/);
  assert.doesNotMatch(html, /Pause analysis/, "the group's switch is Run, Drain or Pause");
  assert.match(html, />Drain</);
});

test("a queue that is not producing is something that needs attention", () => {
  const h = load({analysis: {available: true, now_ms: Date.now(), health: {verdict: "dead", claimed_24h: 0, claimable: 12, ready_24h: 0}}});
  const items = JSON.parse(h.run("JSON.stringify(activityAttentionItems(ACTIVITY_DATA.detail).map(a => [a.key, a.t]))"));
  assert.deepEqual(items.find(([key]) => key === "attn:analysis-health"), ["attn:analysis-health", "The index queue is not producing"]);
  const healthy = load({analysis: {available: true, health: {verdict: "healthy"}}});
  assert.equal(healthy.run("activityAttentionItems(ACTIVITY_DATA.detail).filter(a => a.key === 'attn:analysis-health').length"), 0);
});

test("artifact repairs get their own lane under Preparing, each linking to its job", () => {
  const h = load();
  h.run(`ACTIVITY_DATA.work = ${j({jobs: [], repairs: [{id: "plan-1", job_id: "job-salt", kind: "prepared_copy", phase: "copying", created_at_ms: Date.now() - 60000}]})}`);
  const html = h.run("activityGroupHeaderHtml('prep', ACTIVITY_DATA.overview)");
  assert.match(html, /data-key="lane:artifact-repairs"/);
  assert.match(html, /activityOpenJob\(&quot;job-salt&quot;\)/);
  h.run("ACTIVITY_DATA.work = {jobs: [], repairs: []}");
  assert.doesNotMatch(h.run("activityGroupHeaderHtml('prep', ACTIVITY_DATA.overview)"), /lane:artifact-repairs/);
});

// ---- now --------------------------------------------------------------------------------
test("a lane says when the overview lists fewer running jobs than the group runs", () => {
  const groups = overview().groups.map((g) => g.id === "analysis" ? {...g, running: 5} : g);
  const running = [{id: "a1", group: "analysis", kind: "fragment_index_build", state: "running", owner_node_id: NODE_A}];
  const h = load({}, {overview: overview({groups, running, running_total: 5})});
  const html = h.run("activityBackgroundHtml(ACTIVITY_DATA.detail)");
  assert.match(html, /4 more jobs running, not listed here/);
});

test("a finished library scan says what it added, and only when every scan's result is known", () => {
  const done = {group: "library", kind: "library_scan", count: 1, succeeded: 1, failed: 0, last_ms: Date.now(), title: "Movies scan"};
  const scan = {jobs: 1, added: 3, updated: 1, unchanged: 2114, removed: 0};
  const h = load({});
  const say = (row) => h.run(`activityFinishedDetail(${j(row)})`);
  assert.equal(say({...done, scan}), "Library scan · 3 added, 1 updated, 2,114 unchanged");
  assert.equal(say({...done, scan: null}), "Library · all succeeded");
  assert.equal(say({...done, count: 3, succeeded: 2, failed: 1, scan: {...scan, jobs: 2, removed: 4}}),
    "Library · 2 succeeded, 1 failed · 3 added, 1 updated, 2,114 unchanged, 4 removed");
});

test("an offline download opens with a link to its title, and a stream's detail names its control path", () => {
  const h = load({clustered: true, local_node_id: NODE_A, node_hostnames: {[NODE_A]: "atlas", [NODE_B]: "birch"}});
  h.run("ACTIVITY_UI.open.add('offline:o1')");
  const off = h.run(`activityOfflineRow(${j({id: "o1", kind: "prepare", title: "Paper Moons", user: "Lee", target_height: 720, state: "running", item_id: 77, started_unix: 1, node_id: NODE_A})}, true)`);
  assert.match(off, /href="#\/item\/77"[^>]*>Open title →/);
  const de = {title: "Copper", method: "transcode", node_id: NODE_B, worker_node_id: NODE_B, via: "remote_placement", ingress_node_id: NODE_A,
    placement_attempts: [{node_id: NODE_A, outcome: "admission_refused", detail: "no slot", unix: 1}, {node_id: NODE_B, outcome: "placed", unix: 2}]};
  const detail = h.run(`activityStreamDetailHtml(${j(de)}, null, "", activityNames())`);
  assert.match(detail, /Control: quality and seek requests relay atlas → birch/);
  assert.match(detail, /<b>Placement<\/b>/);
  assert.match(detail, /no slot/, "each node asked, with its own answer");
  assert.match(h.run(`activityStreamDetailHtml(${j({...de, vod_observation: {processing: {delivered: "HDR10", work: "tone map", reason: "x", fel_composed: true}}})}, null, "", activityNames())`), /FEL composed/);
});

test("an analysis job's progress keeps the old workspace's facts", () => {
  const h = load();
  const index = text(h.run(`activityProgressExtras(${j({fragments_indexed: 12, media_ms_examined: 600000, total_media_ms: 5400000, shared_read_identities: 3, pgs_tracks: 2, pgs_bytes_written: 2048})})`));
  assert.match(index, /12 fragments indexed/);
  assert.match(index, /of video examined/);
  assert.match(index, /one read of the source builds 3 copy indexes/);
  assert.match(index, /also keeping 2 PGS tracks, 2(\.0)? KB written/);
  assert.match(text(h.run(`activityProgressExtras(${j({component: "subtitle_source", text_tracks: 1, pgs_tracks: 2})})`)), /Reading for 1 text \+ 2 PGS tracks/);
});

test("source capacity that cannot be judged is said to be unknown, never as no leases", () => {
  const me = {is_admin: true, admin: true};
  const said = (h) => JSON.parse(h.run("JSON.stringify(activityAttentionItems(ACTIVITY_DATA.detail).map(i => i.t))"));
  // The store read behind the summary failed: the server says so.
  const unread = load({analysis: {available: false, error: "store unavailable"}}, {me});
  assert.ok(said(unread).includes("Source capacity unknown"), said(unread).join(" | "));
  const fresh = load({analysis: {available: true, now_ms: Date.now(), source_io_holders: []}}, {me});
  assert.ok(!said(fresh).includes("Source capacity unknown"));
  // A browser clock off the server's, or a paused page, is not the server's answer.
  for (const skew of [45000, -120000]) {
    const skewed = load({analysis: {available: true, now_ms: Date.now() + skew, source_io_holders: []}}, {me});
    assert.ok(!said(skewed).includes("Source capacity unknown"), `skew ${skew}`);
  }
  const none = load({}, {me});
  assert.ok(!said(none).includes("Source capacity unknown"), "no summary at all is not a warning");
});

// ---- standalone ---------------------------------------------------------------------------
test("a standalone server's whole Server tab, with its row opened, never talks about nodes or a cluster", () => {
  const now = Date.now();
  const h = load({
    clustered: false, local_node_id: "solo",
    processes: [{pid: 1, class: "background", purpose: "thumbnail", program: "ffmpeg", started_at_ms: now - 1000, observed: {nice: 10}, stoppable: true}],
    retained_output: [], scans: [{library_id: 1, library: "Movies", status: {running: true, phase: "queued", error: "cannot read /srv/media/movies"}}],
    analysis: {available: true, now_ms: now, source_io_holders: [], source_capacity: {roots: [{root_id: 1, library_name: "Movies", root_path: "/srv/media/movies", readers: 2}]}},
    workers: {solo: {observed_at_ms: now, heavy_limit: 2, heavy_in_use: 0, heavy_available: 2, accepting_work: true, hardware_used: 0, hardware_limit: 1, software_used: 0, software_limit: 8, probe_batch_limit: 16, copy_memory_used: 0, copy_memory_limit: 268435456}},
  });
  h.run("ACTIVITY_UI.open.add('node:solo')");
  const html = h.run("activityNodesHtml()");
  const words = text(html);
  assert.doesNotMatch(words, /\bnodes?\b|\bcluster\b|\bpeers?\b/i, words);
  assert.match(words, /Unreadable from this server/);
  assert.match(words, /Its queue/);
  assert.match(words, /probes 16 files at a time/);
  assert.doesNotMatch(html, /activityNodeIntake/, "no Stop taking new work without other nodes");
  // The Work tab's controls say the same.
  assert.doesNotMatch(text(h.run("activityAllControlHtml(ACTIVITY_DATA.overview)")), /\bnodes?\b/i);
});

test("a standalone server's Now, Work and Starts never talk about nodes either", () => {
  const now = Date.now();
  const solo = {clustered: false, local_node_id: "solo",
    analysis: {available: true, now_ms: now, health: {verdict: "healthy", eligible: 4, waiting: 0, incompatible: 2}, source_io_holders: [], source_capacity: {roots: []}}};
  const h = load(solo, {overview: overview({overdue_manual: 1})});
  // Now: the attention list, a job row's node cell, and uncollected leases.
  const said = text(h.run("activityAttentionItems(ACTIVITY_DATA.detail).map(i => i.t + ' ' + i.s).join(' ')"));
  assert.match(said, /Check this server and its source readers/);
  const leases = text(h.run(`activityLeasesHtml(ACTIVITY_DATA.detail, ${j([{origin_job_kind: "fragment_index_build", work_id: "w1", origin_job_state: "failed", resource_key: "root:1", origin_node_id: "solo", lapsed_at_ms: now - 1000}])})`));
  assert.doesNotMatch(leases, /\bnodes?\b|\bsolo\b/i, leases);
  assert.equal(h.run("actNode(activityNodeName('solo'))"), "", "a row names no node");
  assert.match(h.run("actNode(activityNodeName('solo'), 'Live · nvenc')"), /Live · nvenc/, "a row keeps its note");
  // Work: the queue split, a wait reason, and an opened job with its history.
  assert.match(text(h.run("activityAnalysisHeaderHtml(ACTIVITY_DATA.overview)")), /2 queued for an engine this server doesn’t run/);
  assert.equal(h.run(`activityJobWaitText(${j({waiting_on: "root_unreadable:/srv/media"})})`), "Waiting until this server can read /srv/media");
  assert.equal(h.run(`activityJobWaitText(${j({waiting_on: "output_capacity:solo", target_node_id: "solo"})})`), "Waiting for playback cache space on this server");
  const job = {id: "job-solo", kind: "fragment_index_build", group: "analysis", state: "failed", error_code: "source_unavailable", failed_attempts: 1, created_at_ms: 1};
  h.run(`ACTIVITY_DATA.jobDetail.set('job-solo', {at: Date.now(), detail: ${j({job, attempts: [{node_id: "solo", outcome: "failed", error_code: "source_unavailable", started_at_ms: now - 5000, finished_at_ms: now - 4000}]})}})`);
  const detail = text(h.run(`activityJobDetailHtml(${j(job)})`));
  assert.doesNotMatch(detail, /\bnodes?\b|\bsolo\b/i, detail);
  assert.match(detail, /Runs on This server/);
  // A running job and one pinned to the server's own id never show that id.
  const running = {id: "job-run", kind: "fragment_index_build", group: "analysis", state: "running", owner_node_id: "solo", created_at_ms: 1};
  const pinned = {id: "job-pin", kind: "fragment_index_build", group: "analysis", state: "queued", target_node_id: "solo", refused_by: "solo", blocked: true, created_at_ms: 1};
  h.run(`ACTIVITY_DATA.jobDetail.set('job-run', {at: Date.now(), detail: ${j({job: running, attempts: []})}})`);
  h.run(`ACTIVITY_DATA.jobDetail.set('job-pin', {at: Date.now(), detail: ${j({job: pinned, attempts: []})}})`);
  for (const job of [running, pinned, {...running, id: "job-fail", state: "failed", error_code: "source_unavailable"}]) {
    for (const html of [h.run(`activityWorkRowHtml(${j(job)})`), h.run(`activityJobLaneRow(${j(job)})`), h.run(`activityJobDetailHtml(${j(job)})`), h.run(`activityJobProgressHtml(${j(job)})`)]) {
      assert.doesNotMatch(text(html), /\bnodes?\b|\bsolo\b/i, `${job.id}: ${text(html)}`);
    }
  }
  assert.notEqual(h.run(`activityJobWaitText(${j(pinned)})`), "Waiting for solo");
  // Starts: no Node column, no handled-by, no other node to report to.
  h.run(`ACTIVITY_DATA.starts = ${j({rows: [{attempt: "a1", at_unix_ms: now, node_id: "solo", owner_node: "solo", user: "paul", file_id: 9, title: "Avatar",
    client_build: "web/Chrome", route: "rolling", phases: [], outcome: "unobserved", index: {status: "indexed", action: {kind: "none"}}}], nodes: []})}`);
  h.run("ACTIVITY_UI.open.add('start:a1')");
  const starts = text(h.run("activityStartsTabHtml()"));
  assert.doesNotMatch(starts, /\bnodes?\b|\bsolo\b|Handled by|Stream owner/i, starts);
  assert.match(starts, /No first-frame report reached this server/);
});

// ---- settings and routes -------------------------------------------------------------------
test("Settings › Analysis shows the group's state and links to where it is changed", () => {
  const h = load();
  const draining = h.run(`analysisSummaryCard(${j({group: group("analysis", {state: "draining", running: 2, queued: 40})})})`);
  assert.match(draining, /Analysis work is draining: queued work continues, new requests are declined · 2 running · 40 queued/);
  assert.match(draining, /href="#\/activity\/analysis"/);
  assert.match(h.run(`analysisSummaryCard(${j({group: group("analysis"), allState: "paused"})})`), /Analysis work is running · 0 running · 0 queued · all background work is paused/);
  const unknown = h.run(`analysisSummaryCard(${j({group: null, groupError: "timed out"})})`);
  assert.match(unknown, /state unknown \(timed out\)/);
  assert.doesNotMatch(unknown, /running|paused/, "an unread state is not guessed");
});

test("#/activity/analysis opens the Analysis group in Work", () => {
  const h = load();
  h.run("ACTIVITY_UI.work.cause = {group: 'prep', code: 'x'}; ACTIVITY_UI.work.q = 'old'");
  assert.equal(h.run("normalizeActivityJobRoute('#/activity/analysis')"), "#/activity");
  assert.equal(h.run("ACTIVITY_UI.tab"), "work");
  assert.equal(h.run("ACTIVITY_UI.work.group"), "analysis");
  assert.equal(h.run("ACTIVITY_UI.work.cause"), null);
  assert.equal(h.run("ACTIVITY_UI.work.q"), "");
});

test("a queued output its node has no room for says so, by the node's name", () => {
  const h = load({clustered: true, local_node_id: NODE_A, node_hostnames: {[NODE_A]: "atlas", [NODE_B]: "birch"}});
  const wait = (job) => h.run(`activityJobWaitText(${j(job)})`);
  assert.equal(wait({waiting_on: `output_capacity:${NODE_B}`, target_node_id: NODE_B}), "Waiting for playback cache space on birch");
  assert.equal(wait({target_node_id: NODE_B}), "Waiting for birch");
});

test("Needs attention starts folded, keeps counts and acknowledges only the seen occurrence", () => {
  const h = load({}, {me: {id: "operator", is_admin: true}, overview: overview({overdue_manual: 2})});
  const now = () => h.run("activityNowHtml()");
  h.run("var saved = new Map(); var localStorage = {getItem:k=>saved.get(k), setItem:(k,v)=>saved.set(k,v)}");
  assert.match(now(), /1 warning/);
  assert.match(now(), /aria-expanded="false"[^>]*>Show details/);
  assert.doesNotMatch(now(), /manual library jobs waiting/);
  h.run("activityToggle('lane:attn')");
  assert.match(now(), /2 manual library jobs waiting/);
  h.run("activityAcknowledge('attn:manual')");
  assert.doesNotMatch(now(), /manual library jobs waiting|Show details/);
  assert.doesNotMatch(now(), /lane:attn/);
  assert.match(h.run("activityStripHtml(ACTIVITY_DATA.detail)"), /Restore acknowledged.*1 acknowledged/);
  h.run("activitySeenOwner = ''");
  assert.doesNotMatch(now(), /lane:attn/, "the saved state survives a reload");
  h.run("ME.id='another'");
  assert.match(now(), /1 warning/);
  h.run("ME.id='operator'; ACTIVITY_DATA.overview.overdue_manual=3");
  assert.match(now(), /1 warning/, "a changed count needs review");
  h.run("activityAcknowledge(); activityAcknowledge(null)");
  assert.match(now(), /3 manual library jobs waiting/);
  h.run("activityAcknowledge(); ACTIVITY_DATA.overview.overdue_manual=0");
  assert.doesNotMatch(now(), /lane:attn/);
  h.run("ACTIVITY_DATA.overview.overdue_manual=3");
  assert.match(now(), /1 warning/, "an issue that returns is new");
  assert.equal(h.calls.length, 0);
});

test("acknowledging one cause leaves the others and a newer failure visible", () => {
  const cause = {group: "analysis", kind: "x", code: "source_unavailable", count: 2,
    retry_count: 0, request_only: 0, nodes: [], retryable: false, last_ms: 20};
  const h = load({}, {overview: overview({causes: [cause], overdue_manual: 2})});
  const now = () => h.run("activityNowHtml()");
  assert.match(now(), /1 error · 1 warning/);
  h.run("activityToggle('lane:attn'); activityAcknowledge('attn:cause:analysis:source_unavailable')");
  assert.match(now(), /1 warning · 1 acknowledged/);
  assert.doesNotMatch(now(), /data-alert="attn:cause:/);
  h.run("ACTIVITY_DATA.overview.causes[0].last_ms++");
  assert.match(now(), /data-alert="attn:cause:analysis:source_unavailable"/);
  assert.match(now(), /Show them/);
});

test("the clock alone cannot bring back an acknowledged queue outage", () => {
  const h = load({analysis: {available: true, health: {verdict: "dead", claimable: 5, last_ready_at_ms: 100000}}});
  h.run("var ageLabel = '1 hour ago'; fmtAgo = () => ageLabel; activityNowHtml(); activityAcknowledge(); ageLabel = '2 hours ago'");
  assert.doesNotMatch(h.run("activityNowHtml()"), /lane:attn/);
  h.run("ACTIVITY_DATA.detail.analysis.health.last_ready_at_ms++");
  assert.match(h.run("activityNowHtml()"), /lane:attn/);
});

test("restoring in another tab is picked up on the next poll", () => {
  const h = load({}, {me: {id: "admin", is_admin: true}, overview: overview({overdue_manual: 1})});
  h.run("var memo = new Map(); var localStorage = {getItem:k=>memo.get(k), setItem:(k,v)=>memo.set(k,v)}");
  h.run("activityNowHtml(); activityAcknowledge()");
  assert.doesNotMatch(h.run("activityNowHtml()"), /lane:attn/);
  h.run("memo.clear()");
  assert.match(h.run("activityNowHtml()"), /1 warning/);
});
