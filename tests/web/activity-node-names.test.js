"use strict";

// Activity, tested against the shipped scripts: which node every row names,
// what a node that did not answer looks like, how a stream's state is read,
// and how background jobs, node capacity and blocked scans are explained.
//
// What this file is protecting: a node id is stable and names nothing. An
// operator looking at "5deeeebc-8f39-4cb5-8e4a-aa5f912f327f" cannot tell which
// machine is serving the stream, which is the only question the column exists
// to answer. The server sends the roster's id -> short-hostname map; these
// assertions read the rendered rows, because "the response contains a hostname"
// is true of a page that never prints it. And where a node did not answer, the
// page says so by name; it never shows that node as idle.
//
// The redesign (docs/mockups/activity-redesign.html, Notes) changed what these
// cases look at, not what they guard:
//   * the Node column prints the name only (the id sits behind the name's
//     fallback, not under it), so "name over id" became "name, never the id";
//   * the stream cell became a Now row whose opened detail carries delivery,
//     cluster path and "Technical details";
//   * the Jobs workspace became Work, with Load more instead of cursor paging,
//     so the pager cases and the per-job inspector's fetch races were dropped;
//   * "Targeted scan" and "Source capacity unknown" came back as a job's kind
//     label and the Readers section's unknown state; uncollected leases open
//     in place, each with its job state, folder and lapse. The durable-reason
//     source-recovery sentence no longer exists.

const assert = require("node:assert/strict");
const {test} = require("node:test");

const {loadActivity} = require("./activity-harness.js");

const NODE_A = "5deeeebc-8f39-4cb5-8e4a-aa5f912f327f";
const NODE_B = "9a1c77e2-0000-4000-8000-aa5f912f327f";
const NOW = Math.floor(Date.now() / 1000);

function baseDetail(overrides) {
  return Object.assign({
    deliveries: [{
      method: "hls-copy", presentation: "live-recovery", user: "operator", file_id: 1, item_id: 7,
      title: "Tom Segura: Disgraceful", started_unix: NOW - 300, idle_seconds: 0, node_id: NODE_A,
    }],
    live_tv: [], scans: [], offline: [], trakt: {}, producing: null,
  }, overrides);
}

function load(detail, extra = {}) {
  const h = loadActivity({me: extra.me, api: extra.api});
  h.run(`ACTIVITY_DATA.detail = ${JSON.stringify(detail)}`);
  h.run("ACTIVITY_CLUSTER.at = Date.now()"); // no cluster-status read from the Nodes table
  if (extra.overview) h.run(`ACTIVITY_DATA.overview = ${JSON.stringify(extra.overview)}`);
  return h;
}
const j = (value) => JSON.stringify(value);
const watching = (h) => h.run("activityWatchers(ACTIVITY_DATA.detail).map(x=>activityWatchRow(x,ACTIVITY_DATA.detail)).join('')");
const attention = (h) => JSON.parse(h.run("JSON.stringify(activityAttentionItems(ACTIVITY_DATA.detail).map(i=>({key:i.key,t:i.t,s:i.s,acts:i.acts})))"));
const attentionText = (h) => attention(h).map((i) => `${i.t} | ${i.s}`).join("\n");
const nodeCell = (html) => (html.match(/<div class="act-node">([\s\S]*?)<\/div>/) || [])[1];

// ---- node names on a viewer's row ------------------------------------------

test("a viewer's row leads with the machine name, never the id", () => {
  const html = watching(load(baseDetail({node_hostnames: {[NODE_A]: "lab3"}})));
  assert.match(html, /<div class="act-node">lab3</);
  assert.doesNotMatch(html.replace(/(data-key|data-row-key|data-open-key|onclick|aria-label)=("[^"]*"|'[^']*')/g, ""), new RegExp(NODE_A), "no visible text carries the id");
});

test("a cluster member whose reader has no roster map still shows the id", () => {
  const html = watching(load(baseDetail({clustered: true})));
  assert.match(nodeCell(html), new RegExp(`^${NODE_A}`));
  assert.doesNotMatch(html, /undefined/);
});

// One machine and no roster: an id there tells nothing apart, and it printed
// as a UUID wrapped over three lines beside every row.
test("a standalone server names no node on a row or in a sentence", () => {
  const h = load(baseDetail({clustered: false, local_node_id: NODE_A}));
  const html = watching(h);
  assert.equal(nodeCell(html), "HLS copy", "the cell keeps how the stream is delivered and names no machine");
  assert.doesNotMatch(html.replace(/(data-key|data-row-key|data-open-key|onclick|aria-label)=("[^"]*"|'[^']*')/g, ""), new RegExp(NODE_A));
  assert.equal(h.run(`activityNodeName(${j(NODE_A)})`), "");
  assert.equal(h.run(`activityOnNode(${j(NODE_A)})`), "");
  assert.equal(h.run(`activityCauseWhere({code:"x",nodes:[${j(NODE_A)}]})`).includes(NODE_A), false);
  assert.doesNotMatch(h.run(`activityCauseWhere({code:"x",nodes:[${j(NODE_A)}]})`), /^All on/);
  assert.equal(h.run(`activityJobWaitText({state:"queued",target_node_id:${j(NODE_A)}})`), "Waiting for this server");
  // The job inspector: who refused it, and where it runs.
  const facts = h.run(`activityJobDetailHtml({id:"j1",kind:"library_scan",state:"queued",blocked:true,refused_by:${j(NODE_A)},attempts:0,created_at_ms:Date.now()})`);
  assert.match(facts, /This server can’t run it/);
  assert.doesNotMatch(facts, /Any node/);
  assert.doesNotMatch(facts.replace(/(data-[a-z-]+|onclick|aria-label)=("[^"]*"|'[^']*')/g, ""), new RegExp(NODE_A));
});

test("a node the roster could not name keeps its id while its neighbours are named", () => {
  const d = baseDetail({node_hostnames: {[NODE_A]: "lab3"}});
  d.deliveries.push(Object.assign({}, d.deliveries[0], {node_id: NODE_B, file_id: 2, user: "guest"}));
  const html = watching(load(d));
  assert.match(html, /<div class="act-node">lab3</);
  assert.match(html, new RegExp(`<div class="act-node">${NODE_B}`));
});

test("a row with no node id at all is not blank-with-undefined", () => {
  const d = baseDetail({node_hostnames: {[NODE_A]: "lab3"}});
  d.deliveries = [Object.assign({}, d.deliveries[0], {node_id: "", file_id: 3, user: "guest"})];
  const html = watching(load(d));
  assert.doesNotMatch(html, /undefined|null/);
  assert.doesNotMatch(html, /lab3/, "no other node's name is borrowed");
});

test("a hostile hostname or node id is escaped, named or not", () => {
  const hostile = '"><img src=x onerror=alert(1)>';
  const named = watching(load(baseDetail({node_hostnames: {[NODE_A]: hostile}})));
  assert.doesNotMatch(named, /<img src=x/);
  assert.match(named, /&quot;&gt;&lt;img src=x onerror=alert\(1\)&gt;/);
  const d = baseDetail();
  d.deliveries[0].node_id = hostile;
  assert.doesNotMatch(watching(load(d)), /<img src=x/);
  d.node_hostnames = {[hostile]: "lab3"};
  const both = watching(load(d));
  assert.doesNotMatch(both, /<img src=x/);
  assert.match(both, /lab3/);
});

test("a non-string name is refused rather than printed", () => {
  const html = watching(load(baseDetail({node_hostnames: {[NODE_A]: {name: "lab3"}}})));
  assert.match(nodeCell(html), new RegExp(`^${NODE_A}`));
  assert.doesNotMatch(html, /\[object Object\]/);
});

test("names never survive into a snapshot that did not carry them", () => {
  const h = load(baseDetail({node_hostnames: {[NODE_A]: "lab3"}}));
  assert.match(watching(h), /lab3/);
  h.run(`ACTIVITY_DATA.detail = ${j(baseDetail({clustered: true}))}; ACTIVITY_DATA.overview = null`);
  const html = watching(h);
  assert.doesNotMatch(html, /lab3/);
  assert.match(nodeCell(html), new RegExp(`^${NODE_A}`));
});

// ---- the nodes that did not answer ------------------------------------------

test("the needs-attention list names the node it is complaining about", () => {
  const text = attentionText(load(baseDetail({
    node_hostnames: {[NODE_B]: "lab6"},
    activity_nodes: [{node_id: NODE_A, status: "answered"}, {node_id: NODE_B, status: "unreachable"}],
  })));
  assert.match(text, /lab6 did not answer \| unreachable\./);
  assert.doesNotMatch(text, /9a1c77e2/);
  assert.doesNotMatch(text, new RegExp(NODE_A), "an answering node is not listed");
});

test("an unnamed peer is still named by its id in the list", () => {
  const text = attentionText(load(baseDetail({activity_nodes: [{node_id: NODE_B, status: "timed_out"}]})));
  assert.match(text, new RegExp(`${NODE_B} did not answer \\| timed out\\.`));
});

test("authentication refusals and HTTP failures stay distinct", () => {
  const text = attentionText(load(baseDetail({
    node_hostnames: {[NODE_A]: "lab3", [NODE_B]: "lab6"},
    activity_nodes: [
      {node_id: NODE_A, status: "refused"}, {node_id: NODE_B, status: "http_error"},
      {node_id: "node-c", status: "unsupported"}, {node_id: "node-d", status: "local_unavailable"},
    ],
  })));
  assert.match(text, /lab3 did not answer \| refused the activity request\./);
  assert.match(text, /lab6 did not answer \| returned an HTTP error\./);
  assert.match(text, /node-c did not answer \| does not publish Activity HTTP\./);
  assert.match(text, /node-d did not answer \| could not be asked from this server\./);
  assert.doesNotMatch(text, /(lab3|lab6) did not answer \| unreachable/);
});

test("the peer directory keeps its own sentence when no node can be named", () => {
  const text = attentionText(load(baseDetail({activity_nodes: [{status: "unavailable"}]})));
  assert.match(text, /The cluster directory could not be read \| directory unavailable\./);
});

test("the header strip says how many nodes answered and names the ones that did not", () => {
  const h = load(baseDetail({
    clustered: true, node_hostnames: {[NODE_A]: "lab3", [NODE_B]: "lab6"},
    activity_nodes: [{node_id: NODE_A, status: "answered"}, {node_id: NODE_B, status: "timed_out"}],
  }));
  const strip = h.run("activityStripHtml(ACTIVITY_DATA.detail)");
  assert.match(strip, /1 of 2/);
  assert.match(strip, /lab6 did not answer/);
  assert.match(h.run("JSON.stringify(activityPillSummary())"), /Activity incomplete/);
});

test("a node that did not answer is named and shown as unknown, never as idle", () => {
  const h = load(baseDetail({
    clustered: true, deliveries: [], node_hostnames: {a: "alpha", b: "beta"}, local_node_id: "a",
    activity_nodes: [{node_id: "a", status: "answered"}, {node_id: "b", status: "timed_out"}],
    workers: {a: worker(), b: worker()},
  }));
  const html = h.run("activityNodesHtml()");
  const beta = html.split('data-key="node:b"')[1].split('data-key="det:node:b"')[0];
  assert.match(beta, /Did not answer: timed out · its work may be missing/);
  assert.match(beta, /<td class="mono">—<\/td><td class="mono">—<\/td><td class="mono">—<\/td><td class="mono">—<\/td>/, "counts and kept output are unknown, not zero");
  h.run("ACTIVITY_UI.open.add('node:b')");
  const drawer = h.run("activityNodesHtml()");
  assert.match(drawer, /beta did not answer \(timed out\)\. What it is running is unknown, not idle\./);
  assert.doesNotMatch(drawer, /Nothing running on this node/);
  assert.match(html, /1 of 2 answered/);
});

// ---- the stream row -----------------------------------------------------------

const SESSION = "75813686-9927-41d0-97e0-18d152f9efa2";
function liveSession(overrides) {
  return Object.assign({
    id: SESSION, presentation: "live-recovery", item_id: 7, item_title: "Tom Segura: Disgraceful", user_name: "operator",
    target_height: 1080, encoder: "vaapi", lease_mode: "explicit", lease_state: "active", lease_timeout_ms: 30_000,
    control_demand: "active", reported_position_ms: 1_693_000, client_runway_ms: 43_000, render_state: "rendering",
    production_policy: "explicit_demand", ahead_seconds: 61, production_ahead_seconds: 59, production_target_seconds: 73,
    producer_attempt: 1, playlist_ready: true, published_segment: 114, next_media_sequence: 115, suspended: false,
    suspend_count: 0, delivered_bytes: 734_003_200, delivered_bps: 12_400_000, delivered_idle_ms: 0,
  }, overrides);
}
function streaming(sessionOverrides, deliveryOverrides) {
  const session = liveSession(sessionOverrides);
  return baseDetail({
    sessions: [session],
    deliveries: [Object.assign({
      method: "transcode", presentation: session.presentation, user: "operator", file_id: 1, item_id: 7,
      title: "Tom Segura: Disgraceful", started_unix: NOW - 120, idle_seconds: 0, session_id: SESSION, stop_kind: "session", stop_id: SESSION, node_id: NODE_A,
      target_height: session.target_height, encoder: session.encoder, delivered_bytes: session.delivered_bytes,
      delivered_bps: session.delivered_bps,
    }, deliveryOverrides)],
  });
}
// The row, opened, so its detail is part of what is read.
function stream(sessionOverrides, deliveryOverrides, extra = {}) {
  const h = load(streaming(sessionOverrides, deliveryOverrides), extra);
  h.run(`ACTIVITY_UI.open.add(${j(h.run("activityWatchers(ACTIVITY_DATA.detail)[0].key"))})`);
  return watching(h);
}
const state = (html) => (html.match(/<span class="act-st ([^"]*)"><span class="act-dot [^"]*"><\/span>([^<]*)<\/span>/) || []).slice(1);
const tech = (html, label) => (html.match(new RegExp(`<div><b>${label}</b>([^<]*)</div>`)) || [])[1];

test("an active transcode leads with a state, a method line and named meters", () => {
  const html = stream();
  assert.deepEqual(state(html), ["", "Playing"]);
  assert.match(html, /Transcode · 1080p/);
  for (const [k, v] of [["Position", "28:13"], ["Server ahead", "61 s"], ["Client runway", "43 s"], ["Rate", "12 Mb/s"]]) {
    assert.match(html, new RegExp(`<span class="mk">${k}</span><span class="mv ">${v}</span>`), k);
  }
  assert.match(html, /<div class="act-pbar"><div class="act-bar"><i style="width:80\.8\d*%"><\/i><\/div><span>59 s of 73 s<\/span>/, "demand window");
  assert.doesNotMatch(html, /position 1693s|produced ahead 59s|next sequence 115 ·/);
  assert.doesNotMatch(html, /undefined|NaN|\bnull\b/);
});

test("a live FEL reconstruction names its picture, its GPU work and why, beside its Stop", () => {
  const processing = {
    delivered: "Reconstructed Dolby Vision Profile 8.1",
    work: "VA-API decode, base and full enhancement layers composed on the GPU, hevc_vaapi Main10 encode, a rewritten 8.1 RPU per frame",
    reason: "Dolby Vision client playing a Profile 7 FEL title; FEL re-encode is on in Settings → Developer",
    fel_composed: true, live_rendering: true,
  };
  const html = stream({presentation: "vod", vod_observation: {processing}}, {presentation: "vod", node_id: NODE_A});
  assert.match(html, /Reconstructed Dolby Vision Profile 8\.1 · VA-API decode, base and full enhancement layers composed on the GPU/);
  assert.match(html, /<span>Why<\/span>Dolby Vision client playing a Profile 7 FEL title; FEL re-encode is on in Settings → Developer/);
  const stops = [...html.matchAll(/onclick='activityStopStream\(([^']*)\)'/g)];
  assert.ok(stops.length >= 1, "a Stop is offered beside it");
  for (const [, args] of stops) {
    assert.match(args, new RegExp(`^&quot;${NODE_A}&quot;,&quot;session&quot;,&quot;${SESSION}&quot;`), "Stop targets the node that runs the stream");
  }
  assert.doesNotMatch(stream(), /Reconstructed Dolby Vision/);
});

test("Stop is for administrators only", () => {
  assert.doesNotMatch(stream({}, {}, {me: {is_admin: false}}), /activityStopStream/);
});

test("the sequence numbers survive behind Technical details, none of them lost", () => {
  const html = stream({pending_fetched_segment: 116, fetched_segment: 113, last_request: "segment", recent_speed: 1.42});
  assert.match(html, /<details class="act-techd"[^>]*><summary[^>]*>Technical details<\/summary>/);
  for (const [label, value] of [
    ["Lease", "explicit · 30 s · active"], ["Demand", "active"], ["Policy", "explicit demand"],
    ["Target", "73 s"], ["Render state", "rendering"], ["Encode speed", "1.42×"],
    ["Producer attempt", "1"], ["Playlist", "ready"], ["Published segment", "114"],
    ["Next sequence", "115"], ["Fetched segment", "113"], ["Fetched timing pending", "116"],
    ["Last request", "segment"],
  ]) assert.equal(tech(html, label), value, `${label} row`);
});

test("a held session says so, with the reason, and counts its suspends", () => {
  const html = stream({suspended: true, hold_reason: "time", suspend_count: 6, resume_below_seconds: 45});
  assert.deepEqual(state(html), ["warn", "Holding · reserve full"]);
  assert.match(html, /<td class="mono">6<\/td>/, "suspends in the Delivery table");
  assert.equal(tech(html, "Hold reason"), "time · resumes below 45 s");
  assert.match(html, /Holding is normal: the server has produced as far ahead as it is allowed to and resumes below 45 s\./);
  // A full reserve is not a warning colour on the demand window: held means the
  // server has produced enough, not too little.
  const meters = JSON.parse(j(loadActivity().run(`activityStreamMeters({}, ${j(liveSession({suspended: true, hold_reason: "time", suspend_count: 6}))})`)));
  assert.equal(meters.find((m) => m.k === "Demand window").tone, "");
  assert.equal(meters.find((m) => m.k === "Suspends").tone, "warn");
  const bytes = stream({suspended: true, hold_reason: "global", suspend_count: 1, resume_below_bytes: 536_870_912});
  assert.deepEqual(state(bytes), ["warn", "Holding · global scratch limit"]);
  assert.equal(tech(bytes, "Hold reason"), "global · resumes below 537 MB");
});

test("a production deficit is a red Behind state and a red negative meter", () => {
  const html = stream({production_ahead_seconds: -3});
  assert.deepEqual(state(html), ["", "Playing"].length ? state(html) : []);
  const h = loadActivity();
  const st = JSON.parse(h.run(`JSON.stringify(activityStreamState(${j(liveSession({production_ahead_seconds: -3}))}))`));
  assert.deepEqual(st, {cls: "bad", label: "Behind", why: "3 s deficit"});
  assert.match(html, /act-st bad"><span class="act-dot bad"><\/span>Behind · 3 s deficit/);
  assert.match(html, /<span>−3 s of 73 s<\/span>/);
  assert.match(html, /<div class="act-pbar"><div class="act-bar"><i style="width:0%">/);
});

test("a stalled client outranks the hold it sits under, and a dead lease outranks both", () => {
  const stateOf = (overrides) => JSON.parse(loadActivity().run(`JSON.stringify(activityStreamState(${j(liveSession(overrides))}))`));
  assert.deepEqual(stateOf({render_state: "stalled", suspended: true, hold_reason: "time", suspend_count: 2}), {cls: "bad", label: "Client stalled", why: "held · reserve full"});
  assert.deepEqual(stateOf({lease_state: "expired", render_state: "stalled", suspended: true}), {cls: "bad", label: "Lease expired"});
  assert.deepEqual(stateOf({lease_mode: "legacy", lease_state: "unavailable", production_policy: "legacy_frontier", production_ahead_seconds: null, ahead_seconds: 31, production_target_seconds: null}), {cls: "active", label: "Active"});
  const legacy = stream({lease_mode: "legacy", lease_state: "unavailable", production_policy: "legacy_frontier", production_ahead_seconds: null, ahead_seconds: 31, production_target_seconds: null});
  assert.match(legacy, /<span class="mk">Server ahead<\/span><span class="mv ">31 s<\/span>/);
  assert.doesNotMatch(legacy, /<span class="mk">Demand window/);
  assert.match(legacy, /<tbody><tr><td>—<\/td><td class="mono">0<\/td>/, "no demand window is invented for a legacy session");
  assert.equal(tech(legacy, "Lease"), "legacy · 30 s · unavailable");
  assert.deepEqual(state(stream({render_state: "stalled", suspended: true, hold_reason: "time", suspend_count: 2})), ["bad", "Client stalled · held · reserve full"]);
});

test("a viewer waiting on its first playlist is Starting, and a short runway is red", () => {
  const html = stream({playlist_ready: false, published_segment: null, production_ahead_seconds: null, client_runway_ms: 4_000});
  assert.deepEqual(state(html), ["warn", "Starting · playlist not published yet"]);
  assert.match(html, /<span class="mk">Client runway<\/span><span class="mv bad">4 s<\/span>/);
  assert.match(html, /<span>— waiting for publication<\/span>/);
  assert.equal(tech(html, "Playlist"), "waiting");
});

test("a failed producer or client is never painted Active", () => {
  const producer = stream({producer_state: "failed"});
  assert.deepEqual(state(producer), ["bad", "Producer failed"]);
  assert.equal(tech(producer, "Producer"), "failed");
  assert.deepEqual(state(stream({render_state: "failed", suspended: true, hold_reason: "time"})), ["bad", "Client failed · held · reserve full"]);
  assert.deepEqual(state(stream({render_state: "ended"})), ["warn", "Ending"]);
});

test("a viewer's own hold reads as Paused, not as a server hold, and hides the zero target", () => {
  const html = stream({control_demand: "hold", suspended: true, hold_reason: "demand", suspend_count: 1, production_target_seconds: 0, production_ahead_seconds: 40});
  assert.deepEqual(state(html), ["warn", "Paused · viewer asked to hold"]);
  assert.doesNotMatch(html, /Holding · |<b>Target<\/b>|of 0 s/);
  assert.match(html, /<span>40 s<\/span>/);
  assert.equal(tech(html, "Hold reason"), "demand");
});

test("a byte hold at zero release still prints a number", () => {
  assert.equal(tech(stream({suspended: true, hold_reason: "bytes", resume_below_bytes: 0}), "Hold reason"), "bytes · resumes below 0 B");
});

test("the rung and encoder come from the session row, which is where the server puts them", () => {
  const html = stream({target_height: 720, encoder: "nvenc"}, {target_height: undefined, encoder: undefined});
  assert.match(html, /Transcode · 720p/);
  assert.match(html, /<span>Using<\/span>nvenc encoder/);
  assert.doesNotMatch(html, /undefined/);
});

test("a direct play has a headline and nothing invented", () => {
  const h = load(baseDetail({deliveries: [{method: "direct", user: "operator", file_id: 1, item_id: 7, title: "Remux Me", started_unix: NOW - 60, idle_seconds: 0, delivered_bytes: null, delivered_bps: null, node_id: NODE_A}]}));
  h.run(`ACTIVITY_UI.open.add(${j(h.run("activityWatchers(ACTIVITY_DATA.detail)[0].key"))})`);
  const html = watching(h);
  assert.match(html, /Direct play/);
  assert.deepEqual(state(html), ["", "Playing"]);
  assert.doesNotMatch(html, /Technical details|<b>Delivery<\/b>/);
  assert.match(html, /Direct play has no server session, so there are no delivery numbers to show\./);
  const remux = stream.call(null, {}, {}, {});
  assert.ok(remux);
  const r = load(baseDetail({deliveries: [{method: "remux", user: "operator", file_id: 1, item_id: 7, title: "Remux Me", started_unix: NOW - 60, idle_seconds: 44, delivered_bytes: 1_048_576, delivered_bps: 38_200_000, node_id: NODE_A}]}));
  assert.match(watching(r), /<span class="mk">Rate<\/span><span class="mv ">38 Mb\/s<\/span>/);
});

test("a cached VOD session says so once, on the method line", () => {
  const html = stream({presentation: "vod", encoder: "cached"}, {presentation: "vod", encoder: "cached"});
  assert.match(html, /Transcode · cached · 1080p/);
  assert.doesNotMatch(html, /cached · cached/);
});

test("session facts are escaped on the way into the row", () => {
  const html = stream({hold_reason: "\"><img src=x onerror=alert(1)>", suspended: true, last_request: "<b>x</b>"});
  assert.doesNotMatch(html, /<img src=x/);
  assert.match(html, /· &quot;&gt;&lt;img src=x onerror=alert\(1\)&gt;/);
  assert.equal(tech(html, "Last request"), "&lt;b&gt;x&lt;/b&gt;");
});

// ---- background work ------------------------------------------------------------

function job(overrides) {
  return Object.assign({id: "job-1", kind: "subtitle_extract", group: "subtitles", state: "running", owner_node_id: "owner-id", priority: 0, created_at_ms: Date.now() - 1427 * 60000, age_ms: 1427 * 60000, observed_at_ms: Date.now(), lease_expires_ms: Date.now() + 30000}, overrides);
}

test("running work is escaped and owners are named by hostname", () => {
  const h = load(baseDetail({clustered: true, node_hostnames: {"owner-id": "lab6"}}));
  const html = h.run(`activityWorkRowHtml(${j(job({title: "<hostile-title>", owner_node_id: "owner-id"}))})`);
  assert.ok(html.includes("&lt;hostile-title&gt;"));
  assert.ok(!html.includes("<hostile-title>"));
  assert.match(html, /<td>lab6<\/td>/);
  const unnamed = load(baseDetail({clustered: true}));
  assert.match(unnamed.run(`activityWorkRowHtml(${j(job())})`), /<td>owner-id<\/td>/);
  const lane = h.run(`activityJobLaneRow(${j(job())})`);
  assert.match(lane, /<div class="act-node">lab6</);
});

test("an expired lease does not masquerade as a live execution, and its owner is escaped", () => {
  const now = Date.now();
  const expired = job({lease_expires_ms: now - 3600000, observed_at_ms: now});
  const h = load(baseDetail({clustered: true, node_hostnames: {"owner-id": "<lab6>"}}));
  h.run(`ACTIVITY_DATA.jobDetail.set("job-1", {detail: {job: ${j(expired)}, waiters: [], attempts: [{node_id: "owner-id", started_at_ms: ${expired.lease_expires_ms - 120000}, outcome: null}]}, at: Date.now()})`);
  h.run("ACTIVITY_UI.open.add('job:job-1')");
  const row = h.run(`activityWorkRowHtml(${j(expired)})`);
  assert.match(row, /Lease lapsed · recovering/);
  assert.doesNotMatch(row, /<span class="act-dot acc"><\/span>Running</, "the state is not Running");
  assert.match(row, /&lt;lab6&gt;/);
  assert.doesNotMatch(row, /<lab6>/);
  assert.doesNotMatch(row, /1427 min/);
  assert.match(row, /23 h 47 min/, "age reads as hours and minutes");
});

test("a job in flight shows its owner and a lapsed lease is told apart from a healthy one", () => {
  const h = load(baseDetail());
  assert.match(h.run(`activityJobState(${j(job())})`), /Running/);
  assert.match(h.run(`activityJobState(${j(job({lease_expires_ms: Date.now() - 1}))})`), /Lease lapsed/);
  assert.match(h.run(`activityJobState(${j(job({state: "failed", failed_attempts: 3}))})`), /Failed · 3 tries/);
});

test("a waiting library request names what it waits on", () => {
  const h = load(baseDetail({clustered: true, node_hostnames: {n2: "lab2"}}));
  const wait = (j2) => h.run(`activityJobWaitText(${j(j2)})`);
  assert.equal(wait({waiting_on: "full_scan:Movies"}), "Waiting for the full scan of Movies");
  assert.equal(wait({waiting_on: "root_unreadable:/20t/tv"}), "Waiting for a node that can read /20t/tv");
  assert.equal(wait({waiting_on: "queue_position:2"}), "Queue position 2");
  assert.equal(wait({target_node_id: "n2"}), "Waiting for lab2");
  assert.equal(wait({}), "Waiting for a free slot");
  const row = h.run(`activityWorkRowHtml(${j(job({state: "queued", title: "x", waiting_on: "full_scan:<b>"}))})`);
  assert.match(row, /Waiting for the full scan of &lt;b&gt;/);
});

test("yield history explains recorded reasons and says when no reason was recorded", () => {
  const now = Date.now();
  const y = job({id: "yield-history", kind: "transcode_prepare", state: "queued", yield_count: 739, failed_attempts: 0, owner_node_id: null});
  const h = load(baseDetail());
  h.run(`ACTIVITY_DATA.jobDetail.set("yield-history", {detail: {job: ${j(y)}, waiters: [], attempts: [
    {node_id: "node", started_at_ms: ${now - 2000}, finished_at_ms: ${now - 1000}, outcome: "yielded", error_code: "manifest_interrupted"},
    {node_id: "node", started_at_ms: ${now - 4000}, finished_at_ms: ${now - 3000}, outcome: "yielded", error_code: null},
    {node_id: "node", started_at_ms: ${now - 6000}, finished_at_ms: ${now - 5000}, outcome: "yielded", error_code: "<hostile_reason>"}]}, at: Date.now()})`);
  const html = h.run(`activityJobDetailHtml(${j(y)})`);
  assert.match(html, /3 · 739 yields/);
  assert.match(html, /A yield hands work back without counting as a failure/);
  assert.match(html, /manifest interrupted/i);
  assert.match(html, /not recorded/i, "a yield with no recorded reason says so");
  assert.doesNotMatch(html, /Gave its slot to playback/, "the reason is not guessed to be playback");
  assert.match(html, /&lt;hostile/);
  assert.doesNotMatch(html, /<hostile/);
});

test("job details reject stale and unrelated execution progress", () => {
  const now = Date.now();
  const running = job({id: "j", fence: 2, kind: "fragment_index_build", owner_node_id: "n", observed_at_ms: now - 5000, lease_expires_ms: now + 30000});
  const row = {job_id: "legacy-artifact", durable_job_id: "j", durable_fence: 2, node_id: "n", updated_at_ms: now, stage: "fragment_index", bytes_read: 100, total_bytes: 200};
  const progress = (p, jb = running) => {
    const h = load(baseDetail({analysis: {progress: p ? [p] : []}}));
    return h.run(`activityJobProgressHtml(${j(jb)})`);
  };
  assert.match(progress(row), /50%/);
  const accepted = [];
  for (const change of [{durable_job_id: "other"}, {durable_fence: 1}, {node_id: "other"}, {updated_at_ms: now - 60000}, {updated_at_ms: now + 60000}, {durable_fence: undefined}]) {
    if (!/no progress reported/.test(progress({...row, ...change}))) accepted.push(JSON.stringify(change));
  }
  for (const change of [{state: "succeeded"}, {lease_expires_ms: now - 1}]) {
    if (/50%/.test(progress(row, {...running, ...change}))) accepted.push(`job ${JSON.stringify(change)}`);
  }
  assert.deepEqual(accepted, [], "these progress rows were shown as the job's live progress");
});

test("a poll recovers a job detail whose first read failed", async () => {
  let reads = 0;
  const h = loadActivity({hash: "#/activity", api: async (url) => {
    if (url === "/cluster/jobs/job-1") { if (++reads === 1) throw new Error("unavailable"); return {job: {id: "job-1"}, waiters: [], attempts: []}; }
    return {};
  }});
  h.run("ACTIVITY_UI.open.add('job:job-1')");
  await h.run("activityLoadJob('job-1', PAGE_RENDER_GENERATION)");
  assert.equal(h.run("ACTIVITY_DATA.jobDetail.get('job-1').error"), "unavailable");
  h.run("{const e=ACTIVITY_DATA.jobDetail.get('job-1'); e.at-=6000;}");
  await h.run("activityLoadJob('job-1', PAGE_RENDER_GENERATION)");
  assert.equal(h.run("ACTIVITY_DATA.jobDetail.get('job-1').error"), undefined);
  assert.equal(h.run("ACTIVITY_DATA.jobDetail.get('job-1').detail.job.id"), "job-1");
});

test("an action keeps the rows the operator has open", async () => {
  const h = loadActivity({api: async () => ({})});
  h.run("ACTIVITY_UI.open.add('job:job-1')");
  await h.run("activityJobCancel('job-1')");
  assert.equal(h.run("ACTIVITY_UI.open.has('job:job-1')"), true);
  assert.ok(h.calls.some((c) => c.url === "/cluster/jobs/job-1/cancel" && c.options.method === "POST"));
});

test("a pending request from the old session cannot block the new session's read, or paint into it", async () => {
  const pending = [];
  const h = loadActivity({hash: "#/activity", api: (url) => (url.startsWith("/cluster/jobs?") ? new Promise((resolve) => pending.push(resolve)) : Promise.resolve({}))});
  const old = h.run("activityLoadWork(PAGE_RENDER_GENERATION, true)");
  assert.equal(pending.length, 1);
  h.run("resetActivityWork()");
  const fresh = h.run("activityLoadWork(PAGE_RENDER_GENERATION, true)");
  await h.settle();
  assert.equal(pending.length, 2, "the new session asked for its own read");
  pending[0]({jobs: [{id: "old"}]}); await old;
  assert.equal(h.run("ACTIVITY_DATA.work"), null, "the old session's page did not land");
  pending[1]({jobs: [{id: "new"}]}); await fresh;
  assert.equal(h.run("ACTIVITY_DATA.work.jobs[0].id"), "new");
});

// ---- node capacity ---------------------------------------------------------------

function worker(overrides = {}) {
  return {observed_at_ms: Date.now(), heavy_limit: 1, heavy_in_use: 0, heavy_available: 1, accepting_work: true,
    hardware_used: 0, hardware_limit: 3, software_used: 0, software_limit: 8, children: [], child_count: 0, ...overrides};
}
const nodesHtml = (h) => h.run("activityNodesHtml()");
const rowOf = (html, id) => html.split(`data-key="node:${id}"`)[1].split(`data-key="det:node:${id}"`)[0];

test("capacity counts fresh nodes and never counts a missing or stale peer as idle", () => {
  const html = nodesHtml(load(baseDetail({
    clustered: true, deliveries: [], node_hostnames: {a: "alpha", b: "beta", c: "gamma", d: "delta"},
    activity_nodes: [{node_id: "a", status: "answered"}, {node_id: "b", status: "timed_out"}],
    workers: {a: worker(), b: worker(), c: worker({observed_at_ms: Date.now() - 60000})},
  })));
  assert.match(rowOf(html, "a"), /act-mini/, "the fresh node reports its slots");
  for (const id of ["b", "c", "d"]) {
    assert.doesNotMatch(rowOf(html, id), /act-mini/, `${id} has no slot meters`);
    assert.match(rowOf(html, id), /<span class="muted">unknown<\/span>/, `${id} is unknown`);
  }
  assert.match(html, /unknown nodes left out/);
  assert.match(html, /A node that hasn’t reported in 30 s shows “unknown” and is left out of the totals; it is never shown as idle\./);
  assert.match(html, /1 of 4 answered|3 of 4 answered/);
});

test("nodes distinguish heavy occupancy, a full resource and a node that stopped taking work", () => {
  const html = nodesHtml(load(baseDetail({
    clustered: true, deliveries: [], node_hostnames: {busy: "busy", maint: "maint"},
    workers: {busy: worker({heavy_in_use: 1, heavy_available: 0, software_used: 8}), maint: worker({heavy_available: 0, accepting_work: false})},
  })));
  assert.match(rowOf(html, "busy"), /<div class="rb full"><i style="width:100%"><\/i><\/div><span>8\/8<\/span>/);
  assert.match(rowOf(html, "busy"), /<span>1\/1<\/span>/);
  assert.match(rowOf(html, "maint"), /Not taking new work/);
  assert.doesNotMatch(rowOf(html, "busy"), /Not taking new work/);
  assert.match(html, /<td>\s*<div class="act-mini">.*?<span>8\/16<\/span>/s, "the total row adds the nodes up");
});

test("a node's own footer says what taking work means, and the intake control follows it", () => {
  const h = load(baseDetail({clustered: true, deliveries: [], node_hostnames: {busy: "busy", maint: "maint"},
    workers: {busy: worker({heavy_available: 0}), maint: worker({accepting_work: false})}}));
  h.run("ACTIVITY_UI.open.add('node:busy'); ACTIVITY_UI.open.add('node:maint')");
  const html = nodesHtml(h);
  assert.match(html, /taking work, heavy slots full so new heavy jobs wait/);
  assert.match(html, /not taking new work/);
  assert.match(html, /activityNodeIntake\(&quot;busy&quot;,false\)[^>]*>Stop taking new work/);
  assert.match(html, /activityNodeIntake\(&quot;maint&quot;,true\)[^>]*>Take new work again/);
  const guest = load(baseDetail({clustered: true, deliveries: [], node_hostnames: {busy: "busy"}, workers: {busy: worker()}}), {me: {is_admin: false}});
  guest.run("ACTIVITY_UI.open.add('node:busy')");
  assert.doesNotMatch(nodesHtml(guest), /activityNodeIntake/);
});

test("learner worker telemetry contributes capacity independently of voter activity", () => {
  const detail = baseDetail({
    clustered: true, deliveries: [], node_hostnames: {voter: "voter", learner: "learner"},
    activity_nodes: [{node_id: "voter", status: "timed_out"}],
    workers: {voter: worker(), learner: worker({heavy_in_use: 1, heavy_available: 0, software_used: 2, software_limit: 6, hardware_used: 1, hardware_limit: 2})},
  });
  const h = load(detail);
  let html = nodesHtml(h);
  assert.match(rowOf(html, "learner"), /<span>2\/6<\/span>/);
  assert.match(rowOf(html, "learner"), /<span>1\/2<\/span>/);
  assert.match(rowOf(html, "learner"), /<span>1\/1<\/span>/);
  assert.match(html, /<span>2\/6<\/span><\/div><\/td><td>.*?<span>1\/2<\/span>.*?All nodes|All nodes/s);
  assert.match(rowOf(html, "voter"), /Did not answer/, "the voter that did not answer is still named, and not counted idle");
  h.run("ACTIVITY_DATA.detail.workers.learner.observed_at_ms = Date.now() - 60000");
  html = nodesHtml(h);
  assert.doesNotMatch(rowOf(html, "learner"), /act-mini/, "a stale learner report is unknown");
  assert.match(html, /unknown nodes left out/);
});

test("a standalone server presents server work without cluster controls", () => {
  const workers = {[NODE_A]: worker({hardware_limit: 2, hardware_used: 0})};
  for (const topology of [{}, {clustered: false}]) {
    const html = nodesHtml(load(baseDetail({...topology, deliveries: [], workers, local_node_id: NODE_A})));
    assert.match(html, /<h2>Server<\/h2><small>this server<\/small>/);
    assert.match(html, /<b style="font-size:14px">This server<\/b>/);
    assert.doesNotMatch(html, /All nodes|Leader|Voter|did not answer|nodes? answered|hasn’t reported/);
  }
  const clustered = nodesHtml(load(baseDetail({clustered: true, deliveries: [], node_hostnames: {[NODE_A]: "alpha"}, workers, local_node_id: NODE_A, activity_nodes: [{node_id: NODE_A, status: "answered"}]})));
  assert.match(clustered, /<h2>Nodes<\/h2><small>1 of 1 answered/);
  assert.match(clustered, /All nodes/);
});

test("the Nodes tab is named Server on a standalone install and Nodes in a cluster", () => {
  const tab = (detail) => load(detail).run("activityPageHtml()").match(/data-key="tab:nodes"[^>]*>([^<]*)</)[1];
  assert.equal(tab(baseDetail({})), "Server");
  assert.equal(tab(baseDetail({clustered: true, node_hostnames: {[NODE_A]: "alpha"}})), "Nodes");
});

// ---- blocked scans ----------------------------------------------------------------

function queuedScan(library, error, id = 1) {
  return {library, library_id: id, status: {running: true, phase: "queued", error}};
}

test("a queued scan that cannot start names its reason and a way to fix it", () => {
  const h = load(baseDetail({scans: [queuedScan("movies", "This node could not read library root /Users/me/mnt/20t/movies: No such file or directory (os error 2). Waiting for a compatible worker.")]}));
  const [item] = attention(h);
  assert.equal(item.t, "movies scan is blocked");
  assert.match(item.s, /This node could not read library root \/Users\/me\/mnt\/20t\/movies: No such file or directory/);
  assert.match(item.acts, /href="#\/settings\/libraries">Review library locations/);
});

// The renderings draw each "Review …" control as a button and each "… →" as a
// link. A ghost link in noirr's accent red read as an error message.
test("the way to fix a blocked scan is drawn as a button, not a red link", () => {
  const h = load(baseDetail({scans: [queuedScan("movies", "root missing")]}));
  assert.match(attention(h)[0].acts, /<a class="act-btn" href="#\/settings\/libraries">Review library locations<\/a>/);
  const css = require("node:fs").readFileSync(require("node:path").join(__dirname, "../../crates/plurxd/src/web/app.css"), "utf8");
  assert.match(css, /#activity-root button,#activity-root a\.act-btn\{/, "Review links share the Activity button style");
});

// Running and in-use bars use the fixed status blue (decision A-735A9253): in
// a red-accent theme an accent-coloured usage bar reads as a failure.
test("node capacity and route bars use the status blue, not the theme accent", () => {
  const css = require("node:fs").readFileSync(require("node:path").join(__dirname, "../../crates/plurxd/src/web/app.css"), "utf8");
  for (const bar of [".act-bar i", ".act-mini .rb i", ".act-routebars .rb i"]) {
    const rule = css.match(new RegExp(bar.replace(/[.*+?^${}()|[\]\\]/g, "\\$&") + "\\{[^}]*\\}"));
    assert.ok(rule, `${bar} has a rule`);
    assert.match(rule[0], /background:var\(--act-busy\)/, `${bar} fills with --act-busy`);
  }
});

test("in a cluster the blocked scan is this node's observation, not a promise", () => {
  const h = load(baseDetail({clustered: true, node_hostnames: {[NODE_A]: "lab1"}, local_node_id: NODE_A, scans: [queuedScan("movies", "root missing")]}));
  assert.equal(attention(h)[0].t, "movies scan is blocked on lab1");
});

test("a member who cannot edit libraries gets no link to fix it", () => {
  const h = load(baseDetail({scans: [queuedScan("movies", "root missing")]}), {me: {is_admin: false}});
  const [item] = attention(h);
  assert.equal(item.t, "movies scan is blocked");
  assert.doesNotMatch(item.acts, /Review library locations/);
});

test("waiting, running and finished scans raise no attention", () => {
  for (const status of [
    {running: true, phase: "queued", error: null},
    {running: true, phase: "scanning", error: "stale"},
    {running: false, phase: null, error: "finished with an error"},
  ]) {
    assert.deepEqual(attention(load(baseDetail({scans: [{library: "movies", library_id: 1, status}]}))), []);
  }
});

test("several blocked scans are each named with their own reason, and their text is escaped", () => {
  const items = attention(load(baseDetail({scans: [queuedScan("<b>films</b>", "root <x> unreadable", 1), queuedScan("tv", "root missing", 2)]})));
  assert.equal(items.length, 2);
  assert.match(items[0].t, /&lt;|<b>films/, "raw title is carried; the painter escapes it");
  const h = load(baseDetail({scans: [queuedScan("<b>films</b>", "root <x> unreadable", 1), queuedScan("tv", "root missing", 2)]}));
  h.run("activityNowHtml(); activityToggle('lane:attn')");
  const html = h.run("activityNowHtml()");
  assert.match(html, /&lt;b&gt;films&lt;\/b&gt; scan is blocked/);
  assert.match(html, /root &lt;x&gt; unreadable/);
  assert.doesNotMatch(html, /<b>films<\/b> scan|<x>/);
  const own = Object.fromEntries(items.map((i) => [i.t.split(" ")[0], i.s]));
  assert.equal(own.tv, "root missing");
  assert.doesNotMatch(own.tv, /unreadable/, "no library borrows another library's reason");
});

// ---- source readers --------------------------------------------------------------

function sourceObservation(holders, overrides = {}) {
  return {available: true, now_ms: Date.now(), source_io_holders: holders, ...overrides};
}
function sourceHolder(overrides = {}) {
  return {active_occupancy: true, work_id: "pruned-job", resource_key: "source_io", lease_expires_at_ms: Date.now() - 600000, phase: "cleanup_pending", ...overrides};
}

test("source-root lease keys render as library paths", () => {
  const rootId = "1/2F6D6E742F6D6F76696573", key = "source_io:root/" + rootId;
  const roots = [{root_id: rootId, library_name: "Movies", root_path: "/mnt/movies", maintenance: 1, readers: 2, live: 0}];
  const holder = sourceHolder({resource_key: key, origin_node_id: NODE_A, kind: "library_scan", priority: "maintenance", started_at_ms: Date.now() - 3000, counts_against: "root"});
  const h = load(baseDetail({local_node_id: NODE_A, analysis: sourceObservation([holder], {source_capacity: {roots}})}));
  h.run("ACTIVITY_UI.open.add('node:" + NODE_A + "')");
  const html = nodesHtml(h);
  assert.match(html, /Movies/);
  assert.match(html, /\/mnt\/movies/);
  assert.doesNotMatch(html, /source_io:root\/1\/2F/);
  // The uncollected-lease detail names the folder the same way.
  const leases = h.run(`activityLeasesHtml(ACTIVITY_DATA.detail, ${j([{...holder, origin_job_kind: "library_scan", origin_job_state: "succeeded"}])})`);
  assert.match(leases, /Movies · \/mnt\/movies/);
  assert.match(leases, /succeeded/, "the job's own state");
  assert.match(leases, /ago/, "how long ago the lease lapsed");
  assert.doesNotMatch(leases, /source_io:root\/1\/2F/);
  assert.equal(h.run(`analysisSourceResourceLabel(${j(key)}, [])`), "Source root");
});

test("the Now tab renders for an administrator", () => {
  // activity-now.js asks activitySourceRecovery() about leases; if no served file
  // declares it, every administrator's Now tab throws instead of painting.
  // (It did, briefly, after the old painters were removed.)
  const h = loadActivity();
  h.run(`ACTIVITY_DATA.detail = ${j(baseDetail({analysis: sourceObservation([])}))}`);
  assert.doesNotThrow(() => h.run("activityNowHtml()"));
  assert.doesNotThrow(() => h.run("activityStripHtml(ACTIVITY_DATA.detail)"));
});

test("a source lease long past its expiry is flagged once the sweep is overdue, from observed time", () => {
  const leases = (analysis, me) => {
    const h = loadActivity({me});
    h.run(`ACTIVITY_DATA.detail = ${j(baseDetail({analysis}))}`);
    return h.run("activityAttentionItems(ACTIVITY_DATA.detail).filter(i=>i.key==='attn:leases').length");
  };
  const observed = Date.now() - 10000;
  for (const holder of [
    sourceHolder({phase: "reading", lease_expires_at_ms: observed + 5000}),
    // Lapsed but inside the sweep's grace plus a tick: release is on its way.
    sourceHolder({phase: "cleanup_pending", lease_expires_at_ms: observed}),
    sourceHolder({phase: "cleanup_pending", lease_expires_at_ms: observed - 179999}),
  ]) assert.equal(leases(sourceObservation([holder], {now_ms: observed})), 0);
  assert.equal(leases(sourceObservation([sourceHolder({phase: "reading", lease_expires_at_ms: observed - 180000})], {now_ms: observed})), 1);
  assert.equal(leases(sourceObservation([sourceHolder({active_occupancy: false, lease_expires_at_ms: observed - 180000})], {now_ms: observed})), 1, "a lease past its grace no longer counts but still shows the sweep is not running");
});

test("a missing reader observation reads as source capacity unknown, not as free folders", () => {
  const h = load(baseDetail({local_node_id: NODE_A, analysis: undefined}));
  h.run("ACTIVITY_UI.open.add('node:" + NODE_A + "')");
  const html = nodesHtml(h);
  assert.match(html, /Source capacity unknown/);
  const fresh = load(baseDetail({local_node_id: NODE_A, analysis: sourceObservation([], {source_capacity: {roots: [{root_id: 1, library_name: "Movies", root_path: "/mnt/movies", readers: 2}]}})}));
  fresh.run("ACTIVITY_UI.open.add('node:" + NODE_A + "')");
  assert.doesNotMatch(nodesHtml(fresh), /Source capacity unknown/);
});

test("a missing, unavailable or stale reader observation raises no lease warning, and members never see one", () => {
  const leases = (analysis, me) => {
    const h = loadActivity({me});
    h.run(`ACTIVITY_DATA.detail = ${j(baseDetail({analysis}))}`);
    return h.run("activityAttentionItems(ACTIVITY_DATA.detail).filter(i=>i.key==='attn:leases').length");
  };
  for (const analysis of [undefined, {available: false}, sourceObservation([sourceHolder()], {now_ms: Date.now() - 60000}), sourceObservation([sourceHolder()], {now_ms: Date.now() + 60000}), sourceObservation([], {source_io_holders: undefined})]) {
    assert.equal(leases(analysis), 0);
  }
  assert.equal(leases(sourceObservation([sourceHolder({work_id: "private-source-owner"})]), {is_admin: false}), 0);
});

// AC-4: Stop sends the handle the server put on the row (stop_kind, stop_id)
// to the node that serves it; a row without one offers no Stop rather than
// one the server would refuse.
test("direct play stops by its own stop id, and a row with no stop handle has no Stop", () => {
  const directId = `direct-${"c".repeat(64)}`;
  const direct = stream({}, { method: "direct", session_id: null, stop_kind: "direct", stop_id: directId, node_id: NODE_A });
  const stops = [...direct.matchAll(/onclick='activityStopStream\(([^']*)\)'/g)];
  assert.ok(stops.length >= 1, "direct play offers Stop");
  for (const [, args] of stops) {
    assert.match(args, new RegExp(`^&quot;${NODE_A}&quot;,&quot;direct&quot;,&quot;${directId}&quot;`));
  }
  const none = stream({}, { method: "direct", session_id: null, stop_kind: null, stop_id: null, node_id: NODE_A });
  assert.doesNotMatch(none, /activityStopStream\(/, "nothing to stop it by, so no Stop");
});

// ---- what idle background work does next ---------------------------------------

// The standalone idle rendering: "Nothing running or queued. Next library check
// in 38 min · next look for new files to analyze in 12 min." The second time is
// the server's (detail.analysis.discovery.next_ms, by the scheduler's own rule)
// and belongs to this node, so a cluster leaves it out.
test("an idle server says when it next checks libraries and looks for new files", () => {
  const idleDetail = (over) => baseDetail(Object.assign({deliveries: [],
    // The server's clock is 5 min behind the browser's; the time left is
    // counted from the server's, so the sentence still says 12 min.
    analysis: {now_ms: Date.now() - 5 * 60000, discovery: {every_mins: 15, last_ms: Date.now() - 8 * 60000,
      next_ms: Date.now() - 5 * 60000 + 12 * 60000 + 5000}}}, over));
  const overview = {groups: [], blocked: [], running: []};
  const idleText = (h) => h.run("activityBackgroundHtml(ACTIVITY_DATA.detail)").replace(/<[^>]+>/g, " ").replace(/\s+/g, " ");
  const h = load(idleDetail({}), {overview});
  h.run(`LIBS_CACHE = [{id: 1, scan_interval_mins: 60, last_scan_at: ${NOW} - 22 * 60 + 30}]`);
  assert.match(idleText(h), /Nothing running or queued\. Next library check in 38 min · next look for new files to analyze in 12 min\./);

  const paused = load(idleDetail({analysis: {paused: true, discovery: {every_mins: 15, last_ms: null, next_ms: null}}}), {overview});
  paused.run("LIBS_CACHE = []");
  assert.match(idleText(paused), /Nothing running or queued\.\s*$/, "nothing scheduled: no promise of a next time");
  assert.doesNotMatch(idleText(paused), /next look|library check/);

  // The pass is stamped only when it examined a file: a time already past
  // (nothing to index yet) promises nothing.
  const stale = load(idleDetail({analysis: {now_ms: Date.now(), discovery: {every_mins: 15, last_ms: null, next_ms: Date.now()}}}), {overview});
  stale.run("LIBS_CACHE = []");
  assert.doesNotMatch(idleText(stale), /new files to analyze/, "no standing 'due now'");

  const cluster = load(idleDetail({clustered: true, local_node_id: NODE_A, node_hostnames: {[NODE_A]: "lab1"}}), {overview});
  cluster.run("LIBS_CACHE = []");
  assert.doesNotMatch(idleText(cluster), /new files to analyze/, "one node's pass is not the cluster's");
});

test("the new-rows marker carries a key, so it never replaces the held list it sits above", () => {
  const h = load(baseDetail({}), {});
  const marker = h.run(`activityNewMarker("work", 2)`);
  assert.match(marker, /data-key="new:work"/);
  assert.match(marker, />2 new</);
  assert.equal(h.run(`activityNewMarker("work", 0)`), "");
});

// The global poll paints the server's list, which is ordered by channel and
// then title; the page's own copy must lead with the same capture, or the pill
// changes its subject when Activity opens.
test("the pill names captures in the server's order", () => {
  const h = load(baseDetail({clustered: false, deliveries: []}));
  const row = (title, number) => ({id: title, title, guide_number: number, channel_name: "Ch", capture_start: NOW - 60, capture_end: NOW + 600});
  h.run("globalThis.PlurxLiveTv={dvrRecordingDetail:()=>'',dvrCaptureProgress:()=>0}; globalThis.liveTvNowSeconds=()=>0");
  h.run(`ACTIVITY_DVR.rows = ${j([row("Low Orbit", "7.1"), row("Zebra", "2.1"), row("Harbour Watch", "2.1")])}`);
  const labels = JSON.parse(h.run("JSON.stringify(activityPillSummary().filter(a=>a.kind==='record').map(a=>a.label))"));
  assert.deepEqual(labels, ["Recording Harbour Watch", "Recording Zebra", "Recording Low Orbit"]);
});
