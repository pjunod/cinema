"use strict";
// Binge plans' pure model (crates/plurxd/src/web/pages/binge-model.js) over
// the shared fixtures in tests/contracts/binge/, which the Apple and Android
// clients decode and derive from too. A change to a role, a status line, an
// Up next state or a string fails here and in every client that reads them.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const {shellSource} = require("./shell-source.js");

const ROOT = path.join(__dirname, "../..");
const FIXTURES = path.join(ROOT, "tests/contracts/binge");
const fixture = name => JSON.parse(fs.readFileSync(path.join(FIXTURES, `${name}.json`), "utf8"));
const expected = fixture("expected");

function model() {
  const ctx = vm.createContext({});
  vm.runInContext(fs.readFileSync(path.join(ROOT, "crates/plurxd/src/web/pages/binge-model.js"), "utf8"), ctx);
  return ctx;
}
const m = model();
const call = (name, ...args) => JSON.parse(JSON.stringify(m[name](...args) ?? null));

test("the model is served, before the screens that use it", () => {
  const shell = shellSource();
  const html = shell.html;
  const at = file => html.indexOf(`/assets/${file}"`);
  assert.ok(at("pages/binge-model.js") > 0, "binge-model.js is a shell row");
  assert.ok(at("pages/binge-model.js") < at("pages/binge.js"), "model before screens");
  assert.ok(at("pages/binge.js") < at("player/up-next.js"), "screens before the Up next card");
  assert.ok(at("player/up-next.js") < at("router.js"), "every binge row before the router");
});

test("the copy table is copy.json, key for key", () => {
  assert.deepEqual(JSON.parse(JSON.stringify(vm.runInContext("BINGE_COPY", m))), fixture("copy"));
});

test("every show fixture derives the expected role, lines and pause notice", () => {
  for (const [name, want] of Object.entries(expected.shows)) {
    const status = fixture(name);
    const me = expected.viewer;
    assert.equal(m.bingeRole(status, me), want.role, `${name}: role`);
    assert.equal(m.bingeJoinKind(status), want.join_kind, `${name}: join kind`);
    if (want.member_state) assert.equal(m.bingeMemberState(status, me), want.member_state, `${name}: member state`);
    assert.equal(m.bingeCanEnd(status, me), want.can_end, `${name}: can_end`);
    assert.equal(m.bingeCanSkip(status, me), want.can_skip, `${name}: can_skip`);
    const line = call("bingeStatusLine", status);
    assert.equal(line.state, want.state_line, `${name}: state line`);
    assert.equal(line.waiting, want.waiting_line, `${name}: waiting line`);
    const pause = m.bingePauseNotice(status, me, expected.now);
    assert.equal(pause ? pause.text : null, want.pause, `${name}: pause notice`);
    for (const [key, text] of Object.entries(want.badges || {})) {
      const [s, e] = key.split(":").map(Number);
      const badge = m.bingeBadge(status, s, e, null);
      assert.equal(badge ? badge.text : null, text, `${name}: badge ${key}`);
      if (badge) assert.ok(badge.icon, `${name}: badge ${key} carries an icon, not colour alone`);
    }
  }
});

test("every show fixture gives the expected Up next state", () => {
  for (const [name, want] of Object.entries(expected.shows)) {
    const card = call("bingeUpNextState", fixture(name), want.up_next.next, expected.viewer);
    assert.equal(card.state, want.up_next.state, `${name}: state`);
    assert.equal(card.line, want.up_next.line, `${name}: line`);
    assert.equal(card.reason, want.up_next.reason, `${name}: reason`);
    assert.equal(card.canSkip, want.up_next.can_skip, `${name}: can skip`);
    assert.equal(card.countdown, card.state === "ready", `${name}: the countdown runs only when ready`);
  }
});

test("a failed or slow binge read leaves the card Ready from the library", () => {
  for (const status of [null, {supported: false, reason: "upgrading"}]) {
    assert.equal(m.bingeUpNextState(status, {season: 1, episode: 2, playable: true}).state, "ready");
  }
  // A playable file is never held back by what the read says about it.
  const downloading = fixture("show-member-active");
  assert.equal(m.bingeUpNextState(downloading, {season: 1, episode: 8, playable: true}, {}).state, "ready");
});

test("refusals render as the plan's error table says", () => {
  for (const row of expected.errors) {
    const error = Object.assign(new Error("server words"), {status: row.status, code: row.code});
    const plan = call("bingeErrorPlan", error, row.op);
    assert.equal(plan.mode, row.mode, `${row.op} ${row.status} ${row.code}: mode`);
    assert.equal(plan.text, row.text, `${row.op} ${row.status} ${row.code}: text`);
    assert.equal(plan.close, row.mode === "toast", `${row.op}: a toast closes the dialog, inline keeps it open`);
  }
  const accept = call("bingeErrorPlan", {status: 409, code: "no_open_plan"}, "accept");
  assert.equal(accept.keep, true, "the invitation is kept to try again");
  assert.equal(call("bingeErrorPlan", {status: 400, message: "from needs a season"}, "start").text, "from needs a season");
});

test("names never guess: unknown people are counted, known ones named", () => {
  const status = fixture("show-member-active");
  assert.equal(m.bingeNameText(m.bingeNames(status, [3])), "sam");
  assert.equal(m.bingeNameText(m.bingeNames(status, [3, 2])), "sam and mia");
  assert.equal(m.bingeNameText(m.bingeNames(status, [null])), null);
  assert.equal(m.bingeNameText(m.bingeNames(status, [4], fixture("people").people)), "jo");
  assert.equal(m.bingeJoinNames(["a", "b", "c"]), "a, b and c");
});

test("a rail card says what the plan waits for, else its state, and who is watching along", () => {
  assert.equal(m.bingeRailLine(fixture("show-waiting-group")), "Waiting for sam to catch up");
  assert.equal(m.bingeRailLine(fixture("show-member-active")), "Binging · keeping 3 episodes ready");
  assert.equal(m.bingeRailLine(fixture("show-pending-approval")), expected.shows["show-pending-approval"].state_line, "the approver is named");
  assert.equal(m.bingeRailLine(fixture("show-declined")), "This binge was declined", "not the reason alone");
  const person = (user_id, user, state) => ({user_id, user, state});
  const plan = {members: [person(2, "mia", "active"), person(3, "sam", "active"), person(4, "jo", "paused"), person(5, "al", "left"), person(null, "guest", "active")]};
  assert.equal(m.bingeRailWith(plan, 2), "With sam and guest", "not the viewer, nor anyone paused or gone");
  assert.equal(m.bingeRailWith({members: [person(2, "mia", "active")]}, 2), null);
  assert.equal(m.bingeRailWith({}, 2), null);
});

test("an almost ready card says whether it plays by itself", () => {
  const next = expected.shows["show-member-active"].up_next.next;
  const reason = autoplay => m.bingeUpNextState(fixture("show-member-active"), next, expected.viewer, [], autoplay).reason;
  assert.equal(reason(true), "Plays by itself once it's ready.");
  assert.equal(reason(false), "You can play it once it's ready.");
});

test("the person the group waits for is not told to wait for themselves", () => {
  const status = {...fixture("show-waiting-group"), waiting_for: [2]};
  const card = m.bingeUpNextState(status, expected.shows["show-waiting-group"].up_next.next, expected.viewer);
  assert.equal(card.state, "group");
  assert.equal(card.reason, null);
});

test("a skip shows on the row, and unknown states or reasons give no badge", () => {
  const status = fixture("show-member-active");
  assert.equal(m.bingeBadge(status, 1, 11, 1110).text, "Skipped");
  const odd = {supported: true, episodes: [{season: 1, episode: 1, state: "teleporting"}, {season: 1, episode: 2, state: "kept", reason: "mystery"}]};
  assert.equal(m.bingeBadge(odd, 1, 1), null);
  assert.equal(m.bingeBadge(odd, 1, 2), null);
  assert.equal(m.bingeBadge(status, 0, 1), null, "season 0 never shows binge state");
});

test("a pause is announced at most three days ahead and only to the member", () => {
  const status = fixture("show-member-active");
  const now = expected.now;
  status.members[0].pauses_at = now + 4 * 86400;
  assert.equal(m.bingePauseNotice(status, {}, now), null);
  status.members[0].pauses_at = new Date((now + 3600) * 1000).toISOString();
  assert.equal(m.bingePauseNotice(status, {}, now).text, "You'll stop holding episodes in 1 day");
  assert.equal(m.bingePauseNotice(fixture("show-outsider"), {}, now), null);
});

test("open plans: offered unless the person is already in, asking, leaving or starting", () => {
  const overview = fixture("overview");
  assert.deepEqual(m.bingeOpenPlans(overview).map(p => p.plan_id), [42]);
  assert.equal(fixture("show-open").requested_by, null, "an opened plan has no requester");
  assert.equal(m.bingeCanEnd(fixture("show-open"), {is_admin: false}), false, "nobody's own plan to end");
  assert.deepEqual(JSON.parse(JSON.stringify(m.bingeOpenPlans({supported: true, local: {}}))), [], "an older Curator sends no open_plans");
  assert.deepEqual(JSON.parse(JSON.stringify(m.bingeOpenPlans({supported: false, open_plans: [{plan_id: 1, state: "active"}]}))), []);
  const ended = {supported: true, local: {}, open_plans: [{plan_id: 9, state: "ended", open: true}]};
  assert.deepEqual(JSON.parse(JSON.stringify(m.bingeOpenPlans(ended))), [], "an ended plan is not offered");
  // Only an open, opened plan is joined at once.
  assert.equal(m.bingeJoinKind({state: "ended", open: true}), "ask");
  assert.equal(m.bingeJoinKind({state: "active", open: false}), "ask");
});

test("an admin outsider may end the plan; the requester may end their own", () => {
  assert.equal(m.bingeCanEnd(fixture("show-outsider"), {is_admin: true}), true);
  assert.equal(m.bingeCanEnd(fixture("show-none"), {is_admin: true}), false, "nothing open to end");
  assert.equal(m.bingeCanEnd(fixture("show-pending-approval"), {is_admin: false}), true);
});
