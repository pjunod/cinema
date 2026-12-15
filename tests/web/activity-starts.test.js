"use strict";

// Activity › Starts, against the shipped scripts.
//
// What this file protects: a start is one row per media-session create, and
// two devices starting one title through two different ingresses are two
// rows. The page is also the only place a missing observation can show up —
// a node that did not answer, a client that never reported — so those are
// asserted as rendered text, not as fields in a response. And "Index now" only
// ever sends the request the server itself offered for that row.
//
// The redesign dropped the old observation summary paragraph (its counts live
// in the tiles and the missing-nodes banner), the keyboard arrow navigation of
// the tab bar and the old pager's 25-row page size (100 now); everything else
// the old file protected is asserted below.

const assert = require("node:assert/strict");
const {test} = require("node:test");

const {loadActivity} = require("./activity-harness.js");

const NODE_A = "5deeeebc-8f39-4cb5-8e4a-aa5f912f327f";
const NODE_B = "9a1c77e2-0000-4000-8000-aa5f912f327f";
const NODE_C = "c0ffee00-0000-4000-8000-aa5f912f327f";
const HOSTNAMES = {[NODE_A]: "lab1", [NODE_B]: "lab2", [NODE_C]: "lab3"};

function row(overrides) {
  return {
    attempt: "claim-a", at_unix_ms: 1_700_000_000_000, node_id: NODE_A, user_id: 1, user: "paul",
    file_id: 9, title: "Avatar", client_build: "web/Chrome", route: "rolling", refusal: null,
    refusal_message: null, retryable: false, phases: [{name: "plan", ms: 12, authority_reads: 1, local_reads: 2, mutations: 0}],
    owner_node: NODE_B, elapsed_ms: 40, authority_reads: 1, local_reads: 2, mutations: 0, store_ms: 3,
    ttff_ms: 1500, outcome: "presented", failure: null,
    index: {status: "indexed", refusal: null, identities: 2, present: 2, action: {kind: "none"}},
    ...overrides,
  };
}

// A page of starts on a clustered install; every row opened unless told not to.
function page(rows, extra = {}, options = {}) {
  const h = loadActivity(options.load);
  h.run(`ACTIVITY_DATA.detail = ${JSON.stringify({clustered: true, node_hostnames: HOSTNAMES, local_node_id: NODE_A, deliveries: [], live_tv: []})}`);
  h.run(`ACTIVITY_DATA.starts = ${JSON.stringify({rows, nodes: [], node_hostnames: HOSTNAMES, ...extra})}`);
  if (options.open !== false) {
    for (const r of rows) h.run(`ACTIVITY_UI.open.add(${JSON.stringify("start:" + r.attempt)})`);
  }
  return {h, html: () => h.run("activityStartsTabHtml()")};
}

const rowCount = (html) => (html.match(/<tr class="nrow"/g) || []).length;

test("two devices on one title through different ingresses are two rows", () => {
  const {html} = page([
    row({attempt: "claim-b", node_id: NODE_B, owner_node: NODE_C, client_build: "apple/86", ttff_ms: 4200, at_unix_ms: 1_700_000_005_000}),
    row({attempt: "claim-a", node_id: NODE_A}),
  ], {}, {open: false});
  const out = html();
  assert.equal(rowCount(out), 2);
  assert.match(out, /data-open-key="start:claim-a"/);
  assert.match(out, /data-open-key="start:claim-b"/);
  assert.match(out, /web\/Chrome/);
  assert.match(out, /apple\/86/);
  assert.match(out, /lab2 <span class="muted">via lab1<\/span>/, "the node that handled the create is named beside the owner");
  assert.match(out, /lab3 <span class="muted">via lab2<\/span>/);
  assert.match(out, /1\.5 s/);
  assert.match(out, /4\.2 s/);
  assert.doesNotMatch(out, /undefined|\[object/);
});

test("a retried refusal folds under the start that followed it, and only that", () => {
  const {html} = page([
    row({attempt: "ok", at_unix_ms: 1_700_000_010_000}),
    row({attempt: "no", outcome: "refused", refusal: "transcode_capacity_pending", refusal_message: "all encoders busy", retryable: true, ttff_ms: null, at_unix_ms: 1_700_000_005_000}),
    row({attempt: "other-title", file_id: 77, outcome: "refused", refusal: "x", ttff_ms: null, at_unix_ms: 1_700_000_004_000}),
  ], {}, {open: false});
  const out = html();
  assert.equal(rowCount(out), 2, "the retry and its refusal are one start; another title is another");
  assert.match(out, /2nd try/);
  assert.doesNotMatch(out, /data-open-key="start:no"/);
});

test("a slow, a failed and a cross-node start are each explained on the page", () => {
  const {html} = page([
    row({attempt: "slow", file_id: 1, ttff_ms: 31_000, elapsed_ms: 9200, phases: [{name: "plan", ms: 12, authority_reads: 1, local_reads: 2, mutations: 0}, {name: "worker", ms: 9100, authority_reads: 4, local_reads: 0, mutations: 3}], index: {status: "pending", refusal: null, identities: 2, present: 0, action: {kind: "enqueue", method: "POST", path: "/api/v1/files/1/analysis", body: {components: ["fragment_index"]}}}}),
    row({attempt: "failed", file_id: 2, outcome: "failed", failure: "hls_fatal", ttff_ms: null, index: {status: "refused", refusal: "unsupported_codec: no keyframes", identities: 2, present: 0, action: {kind: "retry", request_id: "req-7", state: "failed", method: "POST", path: "/api/v1/analysis/jobs/req-7/retry"}}}),
    row({attempt: "cross", file_id: 3, node_id: NODE_B, owner_node: NODE_C, outcome: "refused", refusal: "transcode_capacity_pending", refusal_message: "all encoders busy", retryable: true, ttff_ms: null, index: {status: "pending", action: {kind: "joining", request_id: "req-8", state: "running"}}}),
  ]);
  const out = html();
  assert.match(out, /31 s/, "time to first frame");
  assert.match(out, /Slow<\/span>/, "a slow start is marked");
  assert.match(out, /worker <span class="muted">· Producer start<\/span><\/td><td[^>]*>9\.1 s/, "the phase the time went in");
  assert.match(out, /Where the time went<\/b><span>31 s/);
  assert.match(out, /hls_fatal/, "the failure the client reported");
  assert.match(out, /transcode_capacity_pending/);
  assert.match(out, /all encoders busy/, "the refusal's own explanation");
  assert.match(out, /lab3 <span class="muted">via lab2<\/span>/, "the owner of the cross-node start and the node that took the request");
  // The three index states, each with the one action that fits.
  assert.match(out, /activityStartsIndex\(&quot;slow&quot;\)[^>]*>Index now</);
  assert.match(out, /activityStartsIndex\(&quot;failed&quot;\)[^>]*>Index now \(retry the failed job\)</);
  assert.match(out, /Indexing · <a[^>]*>job →<\/a>/, "an index already being built is a link to its job");
  assert.match(out, /activityStartsJob\(&quot;req-8&quot;\)[^>]*>Indexing job →/);
  assert.equal((out.match(/activityStartsIndex\(/g) || []).length, 2, "joining an active job offers no second one");
  assert.match(out, /unsupported_codec: no keyframes/);
});

test("a node that did not answer, and a start with no client report, are said out loud", () => {
  const {html, h} = page(
    [row({outcome: "unobserved", ttff_ms: null}), row({attempt: "w", file_id: 5, outcome: "pending", ttff_ms: null})],
    {nodes: [{node_id: NODE_A, status: "answered", rows: 2}, {node_id: NODE_C, status: "unavailable", reason: "timed_out"}]},
  );
  const out = html();
  assert.match(out, /Starts are incomplete\.<\/b> lab3 timed out\. Starts handled by those nodes are missing/);
  assert.match(out, /1 of 2 nodes answered/);
  assert.match(out, /No client report<\/div><div class="v ">1<\/div><div class="s">unknown, not a failure/);
  // The row itself says why: the report and the create landed on different nodes.
  const unobserved = out.split('data-key="det:start:claim-a"')[1].split('<tr class="nrow"')[0];
  assert.match(unobserved, /No first-frame report reached the node that handled this start[\s\S]*another node[\s\S]*Unknown, not a failure/);
  const pending = out.split('data-key="det:start:w"')[1].split('<tr class="nrow"')[0];
  assert.doesNotMatch(pending, /No first-frame report/, "a pending start is not explained as unobserved");
  h.run("ACTIVITY_DATA.starts.directory_unavailable = true");
  assert.match(h.run("activityStartsTabHtml()"), /cluster directory could not be read/);
});

test("a page where every other node was unreachable never reads as 'no starts happened'", () => {
  const {html} = page([], {nodes: [{node_id: NODE_B, status: "unavailable", reason: "unreachable"}]});
  const out = html();
  assert.match(out, /Starts are incomplete\.<\/b> lab2 unreachable/);
  assert.match(out, /No starts recorded on the nodes that answered\./);
});

test("a direct or progressive start shows its route and no invented breakdown", () => {
  const {html} = page([row({attempt: "remux", route: "progressive", phases: [], elapsed_ms: 0, authority_reads: 0, local_reads: 0, mutations: 0, store_ms: 0, ttff_ms: null, outcome: "presented"})]);
  const out = html();
  assert.match(out, /<td>progressive<\/td>/);
  assert.match(out, /This start has no create to break down/);
  assert.doesNotMatch(out, /class="act-dtab"[^>]*>(?:(?!<\/table>)[\s\S])*Authorize/);
});

test("everything from the wire is escaped", () => {
  const {html} = page([row({title: "<img src=x onerror=alert(1)>", client_build: "<b>web</b>", user: "\"><script>", refusal: "<x>", outcome: "refused", refusal_message: "<y>", ttff_ms: null})]);
  const out = html();
  assert.doesNotMatch(out, /<img |<script>|<b>web|<x>|<y>/);
  assert.match(out, /&lt;img src=x/);
});

test("Starts is a tab for administrators only", () => {
  const detail = {clustered: true, node_hostnames: HOSTNAMES, local_node_id: NODE_A, deliveries: [], live_tv: []};
  const admin = loadActivity();
  admin.run(`ACTIVITY_DATA.detail = ${JSON.stringify(detail)}`);
  assert.match(admin.run("activityPageHtml()"), /role="tab" data-key="tab:starts"[^>]*onclick="activitySetTab\('starts'\)">Starts</);
  const guest = loadActivity({me: {is_admin: false}});
  guest.run(`ACTIVITY_DATA.detail = ${JSON.stringify(detail)}`);
  guest.run("ACTIVITY_UI.tab = 'starts'");
  const html = guest.run("activityPageHtml()");
  assert.doesNotMatch(html, /act-tabs|tab:starts/);
  assert.doesNotMatch(html, /Starts are incomplete|act-starts/, "a non-admin never gets the pane even if the view state says starts");
});

test("selecting the tab shows its pane and reads the page", async () => {
  const h = loadActivity({
    hash: "#/activity",
    api: async (url) => (url.startsWith("/activity/starts")
      ? {rows: [row({})], nodes: [{node_id: NODE_A, status: "answered", rows: 1}], next_before: null, node_hostnames: HOSTNAMES}
      : {}),
  });
  h.run("activitySetTab('starts')");
  await h.settle(); await h.settle();
  assert.equal(h.run("ACTIVITY_UI.tab"), "starts");
  const reads = h.calls.filter((c) => c.url.startsWith("/activity/starts"));
  assert.equal(reads.length, 1);
  assert.equal(reads[0].url, "/activity/starts?limit=100");
  h.run(`ACTIVITY_DATA.detail = ${JSON.stringify({clustered: true, node_hostnames: HOSTNAMES, deliveries: [], live_tv: []})}`);
  assert.match(h.run("activityStartsTabHtml()"), /data-open-key="start:claim-a"/);
});

test("paging asks for strictly older starts and Newer returns", async () => {
  const h = loadActivity({hash: "#/activity", api: async () => ({rows: [row({})], nodes: [], next_before: 1_699_999_000_000})});
  await h.run("activityStartsPage(null)");
  assert.equal(h.run("ACTIVITY_DATA.starts.next_before"), 1_699_999_000_000);
  await h.run("activityStartsPage(ACTIVITY_DATA.starts.next_before)");
  const urls = h.calls.map((c) => c.url);
  assert.equal(urls[1], "/activity/starts?limit=100&before=1699999000000");
  assert.deepEqual(JSON.parse(h.run("JSON.stringify(ACTIVITY_STARTS.history)")), [null]);
  await h.run("activityStartsNewer()");
  assert.equal(h.calls[2].url, "/activity/starts?limit=100");
});

test("Index now sends the server's own offered request, and only that", async () => {
  const offered = [
    row({attempt: "a", index: {status: "pending", action: {kind: "enqueue", method: "POST", path: "/api/v1/files/9/analysis", body: {components: ["fragment_index"]}}}}),
    row({attempt: "b", index: {status: "refused", action: {kind: "retry", method: "POST", path: "/api/v1/analysis/jobs/req-7/retry"}}}),
    row({attempt: "c", index: {status: "pending", action: {kind: "enqueue", method: "POST", path: "https://elsewhere.example/steal", body: {}}}}),
    row({attempt: "d", index: {status: "pending", action: {kind: "enqueue", method: "POST", path: "/other/route", body: {}}}}),
    row({attempt: "e", index: {status: "pending", action: {kind: "none"}}}),
  ];
  const h = loadActivity({api: async () => ({rows: [], nodes: []})});
  h.run(`ACTIVITY_DATA.starts = ${JSON.stringify({rows: offered, nodes: []})}`);
  for (const attempt of ["a", "b", "c", "d", "e", "unknown"]) {
    await h.run(`activityStartsIndex(${JSON.stringify(attempt)})`);
  }
  const posts = h.calls.filter((c) => c.options && c.options.method === "POST");
  assert.deepEqual(posts.map((c) => c.url), ["/files/9/analysis", "/analysis/jobs/req-7/retry"]);
  assert.deepEqual(posts[0].options.body, {components: ["fragment_index"]});
});

test("a non-admin cannot send an index request even from a stale button", async () => {
  const h = loadActivity({me: {is_admin: false}});
  h.run(`ACTIVITY_DATA.starts = ${JSON.stringify({rows: [row({index: {status: "pending", action: {kind: "enqueue", method: "POST", path: "/api/v1/files/9/analysis", body: {}}}})], nodes: []})}`);
  await h.run("activityStartsIndex('claim-a')");
  assert.equal(h.calls.length, 0);
});

test("a refused request is shown, not swallowed", async () => {
  const h = loadActivity({api: async (url) => { if (url.startsWith("/files/")) throw new Error("analysis queue is disabled"); return {}; }});
  h.run(`ACTIVITY_DATA.starts = ${JSON.stringify({rows: [row({index: {status: "pending", action: {kind: "enqueue", method: "POST", path: "/api/v1/files/9/analysis", body: {}}}})], nodes: []})}`);
  await h.run("activityStartsIndex('claim-a')");
  assert.ok(h.toasts.some((t) => /analysis queue is disabled/.test(t)), `toasts: ${h.toasts}`);
});

test("a failed read keeps the last page and says the refresh failed", async () => {
  const h = loadActivity({hash: "#/activity", api: async () => { throw new Error("boom"); }});
  h.run(`ACTIVITY_DATA.starts = ${JSON.stringify({rows: [row({})], nodes: []})}`);
  await h.run("activityLoadStarts(PAGE_RENDER_GENERATION)");
  const out = h.run("activityStartsTabHtml()");
  assert.match(out, /Could not refresh: boom · showing what was last read/);
  assert.match(out, /data-open-key="start:claim-a"/);
});

test("an open start names its engine, why it missed the index, and its media", async () => {
  const h = loadActivity();
  const rolling = row({engine: "copy", encoder: "copy", rolling_reason: "vod_index_pending", rolling_detail: "no fragment index matches this recipe", start_kind: "resume", source: {container: "mkv", video_codec: "h264", height: 1080, hdr: null, hdr_format: null}});
  assert.equal(h.run(`activityStartsEngine(${JSON.stringify(rolling)})`), `${h.run(`activityStartsRoute(${JSON.stringify(rolling)})`)} · copy · not from the index: vod_index_pending (no fragment index matches this recipe)`);
  assert.equal(h.run(`activityStartsMedia(${JSON.stringify(rolling)})`), "SDR · h264 · 1080p · mkv");
  const dolby = row({route: "vod", engine: "transcode", encoder: "Intel QuickSync", source: {container: "mkv", video_codec: "hevc", height: 2160, hdr: "dolby_vision", hdr_format: "Dolby Vision · Profile 8"}});
  assert.match(h.run(`activityStartsEngine(${JSON.stringify(dolby)})`), / · transcode · Intel QuickSync$/);
  assert.equal(h.run(`activityStartsMedia(${JSON.stringify(dolby)})`), "Dolby Vision · Profile 8 · hevc · 2160p · mkv");
  // A row from a node that predates the fields still renders.
  assert.equal(h.run(`activityStartsMedia(${JSON.stringify(row({}))})`), "—");
  assert.equal(h.run(`activityStartsFirstPlaylist(${JSON.stringify(row({}))})`), "—");
  const published = row({first_publication_ms: 9000, startup_policy: "native", first_publication_media_ms: 51000, first_publication_bytes: 54000000});
  assert.equal(h.run(`activityStartsFirstPlaylist(${JSON.stringify(published)})`), "9.0 s after the request · native window · 51 s of media · 6.0 MB/s output");
  h.run(`ACTIVITY_DATA.starts = ${JSON.stringify({rows: [rolling], nodes: []})}`);
  h.run("ACTIVITY_UI.open.add('start:claim-a')");
  assert.match(h.run("activityStartsTabHtml()"), /not from the index: vod_index_pending/);
});
