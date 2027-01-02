"use strict";

// What this server serves over a share: which title, which server, which
// viewer, and that a stream appears once however many lists carry it.

const assert = require("node:assert/strict");
const {test} = require("node:test");

const {loadActivity} = require("./activity-harness.js");

const NOW = Math.floor(Date.now() / 1000);
const STOP = `source-s-${"a".repeat(64)}`;

function shared(overrides) {
  return Object.assign({
    stop_id: STOP, title: "Paper Lanterns", recipient_name: "Riley <server>", viewer: "3F9A", library: "Films", open: true,
  }, overrides);
}
function delivery(facts, overrides) {
  return Object.assign({
    method: "direct", user: "Shared viewer", title: "Shared playback", file_id: 1, item_id: 7,
    started_unix: NOW - 600, idle_seconds: 0, node_id: "node-a", stop_kind: "shared", stop_id: STOP, shared: facts,
  }, overrides);
}
function page(detail, me) {
  const h = loadActivity(me ? {me} : {});
  h.run(`ACTIVITY_DATA.detail=${JSON.stringify({live_tv: [], scans: [], offline: [], sessions: [], ...detail})};ACTIVITY_DATA.overview={groups:[]}`);
  return h;
}
const rows = h => h.run("activityWatchers(ACTIVITY_DATA.detail).map(x=>activityWatchRow(x,ACTIVITY_DATA.detail)).join('')");

test("a shared stream names its title, the server and the viewer's code", () => {
  const html = rows(page({deliveries: [delivery(shared())]}));
  assert.match(html, /Paper Lanterns/);
  assert.match(html, /<span class="act-st">Shared<\/span> Riley &lt;server&gt; · viewer 3F9A/);
  assert.match(html, /Position not reported/);
  assert.match(html, /Playing/);
  assert.doesNotMatch(html, /Shared viewer|Shared playback/);
});

test("a shared stream is stopped by the id on its row, on its node", () => {
  const h = page({deliveries: [delivery(shared())]});
  assert.deepEqual(JSON.parse(h.run(`JSON.stringify(activityStopHandle(ACTIVITY_DATA.detail.deliveries[0],"node-a"))`)),
    {kind: "shared", id: STOP, node: "node-a"});
});

test("a shared stream that stopped reading says how long it has been idle", () => {
  const html = rows(page({deliveries: [delivery(shared({open: false}), {idle_seconds: 245})]}));
  assert.match(html, /Idle 4 min/);
  assert.doesNotMatch(html, /Playing/);
});

test("a processed upgrade is a fact on the shared row, not a second row", () => {
  const session_id = `s-${"b".repeat(64)}`;
  const reason = "Processed Dolby Vision upgrade; Source setting";
  const h = page({
    deliveries: [delivery(shared({upgrade: reason}), {method: "hls-copy", session_id})],
    source_processed: [{stop_id: STOP, session_id, node_id: "node-a", title: "paper.mkv", viewer: "c".repeat(64), grant: "g", file_id: 1, item_id: 7, started_unix: NOW, reason}],
  });
  assert.equal(h.run("activityWatchers(ACTIVITY_DATA.detail).length"), 1);
  const html = rows(h);
  assert.match(html, /Dolby Vision upgrade/);
  assert.doesNotMatch(html, /cccc|paper\.mkv/);
});

test("an upgrade still being prepared keeps its own row", () => {
  const h = page({deliveries: [], source_processed: [{stop_id: STOP, session_id: null, node_id: "node-a", title: "paper.mkv", viewer: "v", grant: "g", reason: "r", started_unix: NOW}]});
  assert.equal(h.run("activityWatchers(ACTIVITY_DATA.detail).length"), 1);
});

test("the strip counts viewers on shares, and says nothing without any", () => {
  const with_shares = page({deliveries: [delivery(shared()), delivery(undefined, {user: "paul", title: "Own", stop_id: "direct-1"})]});
  assert.match(with_shares.run("activityStripHtml(ACTIVITY_DATA.detail)"), /2 titles · 1\/8 shared slots/);
  const without = page({deliveries: [delivery(undefined, {user: "paul", title: "Own"})]});
  assert.doesNotMatch(without.run("activityStripHtml(ACTIVITY_DATA.detail)"), /shared slots/);
});

test("an opened shared row lists the share's facts", () => {
  const h = page({deliveries: [delivery(shared())]});
  const html = h.run("activityStreamDetailHtml(ACTIVITY_DATA.detail.deliveries[0],null,'',{})");
  for (const fact of [/Shared with/, /Riley &lt;server&gt;/, /3F9A/, /Library/, /Films/]) assert.match(html, fact);
  assert.doesNotMatch(html, /Shared viewer/);
});

test("a household reader's shared row has no link to the title and no Stop", () => {
  const {stop_kind, stop_id, shared: _facts, ...member} = delivery(undefined, {file_id: 0, item_id: 0});
  const h = page({deliveries: [member]}, {is_admin: false});
  const html = rows(h) + h.run("activityStreamDetailHtml(ACTIVITY_DATA.detail.deliveries[0],null,'',{})");
  assert.match(html, /Shared playback/);
  assert.doesNotMatch(html, /#\/item\/|>Stop/);
});

test("shared occupancy counts unrelated files from the same account separately", () => {
  const h = page({deliveries: [delivery(shared()), delivery(shared({title:"Another film"}), {file_id: 2, item_id: 8})]});
  assert.match(h.run("activityStripHtml(ACTIVITY_DATA.detail)"), /2 titles · 2\/8 shared slots/);
});

test("shared occupancy counts a predecessor and successor once", () => {
  const h = page({deliveries: [delivery(shared()), delivery(shared({stop_id: STOP + "2"})), delivery(shared({viewer:"7654"}))]});
  assert.equal(h.run("activityViewerCount(activityWatchers(ACTIVITY_DATA.detail))"), 2);
  assert.match(h.run("activityStripHtml(ACTIVITY_DATA.detail)"), /2 titles · 2\/8 shared slots/);
});
