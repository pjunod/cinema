"use strict";
// The binge strip, episode badges, Skip control, dialogs and Home rail
// (crates/plurxd/src/web/pages/binge.js) as HTML, per role, over the shared
// fixtures. Every control must carry an accessible name, and the consent line
// must be in the start dialog and in both openings of the join card.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const ROOT = path.join(__dirname, "../..");
const WEB = path.join(ROOT, "crates/plurxd/src/web");
const fixture = name => JSON.parse(fs.readFileSync(path.join(ROOT, "tests/contracts/binge", `${name}.json`), "utf8"));
const COPY = fixture("copy");

function context(extra = {}) {
  const dialogs = [];
  const ctx = vm.createContext(Object.assign({
    ME: {id: 2, is_admin: false},
    esc: v => String(v ?? "").replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;"),
    exactWireId: it => String(it.id),
    artHtml: it => `<img class="art" alt="" src="/p/${it.id}">`,
    rail: (heading, cards, kind) => `<h2 class="section">${heading}</h2><div class="rowscroll" data-shelf-kind="${kind}">${cards}</div>`,
    api: async path => { throw Object.assign(new Error(`unexpected ${path}`), {status: 500}); },
    toast() {},
    location: {hash: "#/item/100"},
    document: {getElementById: () => null, querySelector: () => null, querySelectorAll: () => [], addEventListener() {}, removeEventListener() {}},
    curationDialog(id, title, body) {
      const d = {id, title, body, open: true, dataset: {}, classList: {add() {}}, addEventListener() {}, querySelector: () => null, close() { this.open = false; }};
      dialogs.push(d);
      return d;
    },
    PAGE_RENDER_GENERATION: 1, WATCH_ITEM_PAGE: null,
    setInterval: () => 1, clearInterval() {}, Date,
  }, extra));
  vm.runInContext(fs.readFileSync(path.join(WEB, "pages/binge-model.js"), "utf8"), ctx);
  vm.runInContext(fs.readFileSync(path.join(WEB, "pages/binge.js"), "utf8"), ctx);
  ctx.dialogs = dialogs;
  ctx.$BINGE = vm.runInContext("BINGE", ctx);
  return ctx;
}

// Every <button> and <a> has visible text or an aria-label.
function assertNamed(html, where) {
  for (const match of html.matchAll(/<(button|a)\b([^>]*)>([\s\S]*?)<\/\1>/g)) {
    const label = /aria-label="([^"]+)"/.exec(match[2]);
    const text = match[3].replace(/<[^>]*>/g, "").trim();
    assert.ok((label && label[1].trim()) || text, `${where}: unnamed control ${match[0].slice(0, 80)}`);
  }
}
const actions = html => [...html.matchAll(/data-binge-action="([^"]+)"/g)].map(m => m[1]);

test("the strip offers each role's actions, and nothing when binge is off", () => {
  const ctx = context();
  const strip = (name, me = {id: 2, is_admin: false}) => ctx.bingeStripHtml(fixture(name), {me, people: fixture("people").people, now: 1765600000, showTitle: "Severance"});
  assert.equal(strip("show-unsupported"), "");
  assert.deepEqual(actions(strip("show-none")), ["start"]);
  assert.deepEqual(actions(strip("show-starting")), ["withdraw"]);
  assert.deepEqual(actions(strip("show-declined")), [], "a declined request is not asked again at once");
  assert.match(strip("show-declined"), /This binge was declined[\s\S]*Reason: No room until January/);
  assert.match(strip("show-starting"), new RegExp(COPY["local.starting"]));
  assert.deepEqual(actions(strip("show-invited")), ["accept", "decline"]);
  assert.match(strip("show-invited"), /sam invited you to binge Severance/);
  assert.deepEqual(actions(strip("show-outsider")), ["ask"]);
  assert.deepEqual(actions(strip("show-outsider", {id: 5, is_admin: true})), ["ask", "end"], "an admin outsider may end, never leave");
  // A plan the owner opened: Join, taken at once, never "Ask to join".
  assert.deepEqual(actions(strip("show-open")), ["join"]);
  assert.match(strip("show-open"), />Join</);
  assert.doesNotMatch(strip("show-open"), new RegExp(COPY["act.ask_join"]));
  assert.match(strip("show-open"), /Open binge · anyone can join[\s\S]*Waiting for someone to join/);
  assert.deepEqual(actions(strip("show-open", {id: 5, is_admin: true})), ["join", "end"], "an admin may still end an opened plan");
  assert.deepEqual(actions(strip("show-open-joining")), ["withdraw"]);
  assert.match(strip("show-open-joining"), new RegExp(COPY["local.joining"]));
  assert.doesNotMatch(strip("show-open-joining"), new RegExp(COPY["local.asked"]));
  const member = strip("show-member-active");
  assert.deepEqual(actions(member), ["take_back", "leave"]);
  assert.match(member, /You · next S1 E7/);
  assert.match(member, /sam · next S1 E6/);
  assert.match(member, /Invited jo/);
  assert.match(member, /You'll stop holding episodes in 2 days/);
  assert.deepEqual(actions(strip("show-member-paused")), ["pick_up", "leave"]);
  assert.match(strip("show-member-paused"), /Pick up at S1 E3/);
  assert.deepEqual(actions(strip("show-pending-approval")), ["leave", "end"], "the requester may end their own plan");
  const leaving = fixture("show-member-active");
  leaving.local.leaving = [41];
  assert.deepEqual(actions(ctx.bingeStripHtml(leaving, {me: {id: 2}})), []);
  assert.match(ctx.bingeStripHtml(leaving, {me: {id: 2}}), /Leaving/);
  for (const name of ["show-none", "show-starting", "show-invited", "show-outsider", "show-open", "show-open-joining", "show-member-active", "show-member-paused", "show-pending-approval", "show-waiting-group"]) {
    const html = strip(name);
    assertNamed(html, name);
    assert.match(html, /<p class="binge-error" role="alert">/, `${name}: errors are announced`);
    assert.match(html, /aria-live="polite"/, `${name}: pending changes are announced`);
  }
});

test("a declined plan shows its reason before the poller has cleared it, as text", () => {
  const ctx = context(), me = {id: 2};
  const with_ = local => { const s = fixture("show-declined"); Object.assign(s.local, local); return s; };
  for (const local of [{joined: [41]}, {starting: [{show: 100, accepted: true, leaving: false}]}]) {
    const html = ctx.bingeStripHtml(with_(local), {me});
    assert.match(html, /Reason: No room until January/);
    assert.deepEqual(actions(html), []);
  }
  const newer = ctx.bingeStripHtml(with_({starting: [{show: 100, accepted: false, leaving: false}]}), {me});
  assert.deepEqual(actions(newer), ["withdraw"], "a request still on its way is a newer one");
  const markup = fixture("show-declined");
  markup.declined_reason = "<img src=x>";
  assert.doesNotMatch(ctx.bingeStripHtml(markup, {me}), /<img/);
});

test("an inline strip error is drawn inside the strip", () => {
  const html = context().bingeStripHtml(fixture("show-starting"), {me: {id: 2}, error: COPY["err.curator_unreachable"]});
  assert.match(html, /role="alert">Curator can&#39;t|role="alert">Curator can't be reached right now/);
});

test("badges are text with an icon; Skip is for active members only", () => {
  const ctx = context();
  const status = fixture("show-member-active");
  assert.match(ctx.bingeBadgeHtml(status, "1:8", "1108"), /aria-hidden="true">↓<\/span>Downloading 62%/);
  assert.equal(ctx.bingeBadgeHtml(status, "1:99", "1199"), "");
  assert.match(ctx.bingeBadgeHtml(status, "1:11", "1110"), /Skipped/);
  assert.deepEqual(actions(ctx.bingeSkipHtml(status, "1108", {id: 2})), ["skip"]);
  assert.deepEqual(actions(ctx.bingeSkipHtml(status, "1110", {id: 2})), ["unskip"]);
  assert.equal(ctx.bingeSkipHtml(fixture("show-member-paused"), "1108", {id: 2}), "");
  assert.equal(ctx.bingeSkipHtml(fixture("show-outsider"), "1108", {id: 5}), "");
  assert.equal(ctx.bingeSkipHtml(fixture("show-unsupported"), "1108", {id: 2}), "");
});

test("slots exist only on shows, regular seasons and regular episodes", () => {
  const ctx = context();
  assert.match(ctx.bingeStripSlot({kind: "show"}), /id="binge-strip"/);
  assert.match(ctx.bingeStripSlot({kind: "season", season_number: 2}), /id="binge-strip"/);
  assert.equal(ctx.bingeStripSlot({kind: "season", season_number: 0}), "", "season 0 never shows binge UI");
  assert.equal(ctx.bingeStripSlot({kind: "movie"}), "", "movies never show binge UI");
  assert.match(ctx.bingeBadgeSlot({id: 7, season_number: 1, episode_number: 3}), /data-binge-ep="1:3" data-binge-item="7"/);
  assert.equal(ctx.bingeBadgeSlot({id: 7, season_number: 0, episode_number: 3}), "");
  assert.match(ctx.bingeSkipSlot({id: 7, kind: "episode", season_number: 1}), /data-binge-skip="7"/);
  assert.equal(ctx.bingeSkipSlot({id: 7, kind: "episode", season_number: 0}), "");
  const page = {id: "300", item: {id: 300, kind: "episode", season_number: 1, episode_number: 4}, ancestors: [{id: 100, kind: "show", title: "Severance"}, {id: 200, kind: "season"}]};
  assert.deepEqual(JSON.parse(JSON.stringify(ctx.bingePageContext(page))), {showId: "100", showTitle: "Severance", kind: "episode", itemId: "300", pageId: "300", season: 1, episode: 4});
  assert.equal(ctx.bingePageContext({id: "9", item: {id: 9, kind: "movie"}}), null);
});

test("every layout reserves the strip, and episode rows and pages their slots", () => {
  const read = rel => fs.readFileSync(path.join(WEB, rel), "utf8");
  const classic = read("detail/preplay-selection.js");
  assert.equal((classic.match(/\$\{bingeStripSlot\(it\)\}/g) || []).length, 2, "classic: children and episodes");
  assert.match(classic, /bits\.push\(bingeBadgeSlot\(ep\)\)/);
  assert.match(classic, /paintBingeStrip\(id,generation\)/);
  for (const layout of ["layouts/catalog.js", "layouts/theater.js"]) {
    assert.equal((read(layout).match(/acts=bingeStripSlot\(it\)\+/g) || []).length, 2, layout);
  }
  // Meridian and Marquee draw classic's body.
  assert.match(read("layouts/meridian.js"), /classicItemBody\(page\)/);
  assert.match(read("layouts/marquee.js"), /classicItemBody\(page\)/);
  assert.match(read("detail/edit.js"), /watchedControls\(it\)\+bingeSkipSlot\(it\)/);
  assert.match(read("layouts/renderers.js"), /bingeRepaint\(page\)/, "a layout change refills the slots");
});

test("the consent line is in the start dialog and every opening of the join card", async () => {
  const ctx = context({api: async path => {
    if (path === "/binge/people") return fixture("people");
    throw Object.assign(new Error("no"), {status: 500});
  }});
  ctx.$BINGE.current = {ctx: {showId: "100", showTitle: "Severance", pageId: "100"}, status: fixture("show-none")};
  await ctx.openBingeStart(null);
  ctx.$BINGE.people = fixture("people").people;
  ctx.openBingeJoin(null, {mode: "ask", showId: "100", showTitle: "Severance"});
  ctx.openBingeJoin(null, {mode: "accept", showId: "100", showTitle: "Severance", invitation: fixture("show-invited").local.invitations[0]});
  ctx.openBingeJoin(null, {mode: "open", showId: "101", showTitle: "Pluribus"});
  const [start, ask, accept, open] = ctx.dialogs;
  for (const d of [start, ask, accept, open]) {
    assert.ok(d.body.includes(ctx.esc(COPY.consent)), `${d.id}: consent, unabridged`);
    assert.match(d.body, /<p class="binge-consent">[^<]+<\/p>\s*<p class="binge-error" role="alert"><\/p>\s*<div class="binge-dialog-actions"><button type="submit"/, `${d.id}: directly above the primary button, errors announced`);
    assertNamed(d.body, d.id);
    assert.match(d.body, /aria-labelledby="binge-(start|join)-label"/, `${d.id}: the Start at picker is a labelled group`);
  }
  assert.equal(start.title, "Binge Severance");
  assert.ok(start.body.includes(ctx.esc(COPY["rules.removal"])), "what is removed, before starting");
  assert.ok(start.body.includes(ctx.esc(COPY["rules.approval_unnamed"])), "who has to approve");
  assert.match(start.body, />Start<\/button>/, "no approver yet: the button reads Start");
  assert.match(start.body, /Keeps 3 episodes ready ahead of each person, and 1 episode behind\./);
  assert.match(ask.body, new RegExp(ctx.esc(COPY.what_comes_back).replace(/[.?*+^$()[\]{}|\\]/g, "\\$&")));
  assert.match(ask.body, /Just watch, don&#39;t join|Just watch, don't join/);
  assert.match(accept.body, /sam invited you to binge Severance/);
  assert.match(accept.body, /data-binge-decline/);
  assert.match(open.body, /Open binge · join Pluribus/);
  assert.match(open.body, /data-binge-primary>Join</, "an opened plan's card joins, it does not ask");
  assert.match(open.body, new RegExp(ctx.esc(COPY.what_comes_back).replace(/[.?*+^$()[\]{}|\\]/g, "\\$&")), "backfill is said before joining");
});

test("confirmations start on the safe choice", () => {
  const ctx = context();
  ctx.$BINGE.current = {ctx: {showId: "100", showTitle: "Severance", pageId: "100"}, status: fixture("show-member-active")};
  ctx.openBingeConfirm(null, "leave");
  ctx.openBingeConfirm(null, "end");
  const [leave, end] = ctx.dialogs;
  assert.match(leave.body, /data-binge-safe[^>]*>Stay</);
  assert.match(end.body, /data-binge-safe[^>]*>Keep</);
  assert.match(end.body, /Episodes already downloaded stay in the library/);
});

test("refusals keep the dialog open with the message, or close it with a toast", () => {
  const toasts = [];
  const ctx = context({toast: text => toasts.push(text)});
  const line = {textContent: ""}, primary = {disabled: true, textContent: "Ask Paul", focused: false, focus() { this.focused = true; }};
  const d = {open: true, close() { this.open = false; }, querySelector: sel => sel === ".binge-error" ? line : sel === "[data-binge-primary]" ? primary : null};
  ctx.bingeDialogRefused(d, {status: 502, code: "curator_unreachable"}, "start");
  assert.equal(d.open, true);
  assert.equal(line.textContent, COPY["err.curator_unreachable"]);
  assert.equal(primary.disabled, false);
  assert.equal(primary.focused, true, "focus on the message's nearest action");
  assert.equal(primary.textContent, COPY["act.try_again"]);
  ctx.bingeDialogRefused(d, {status: 409, code: "plan_exists"}, "start");
  assert.equal(d.open, false);
  assert.deepEqual(toasts, [COPY["err.plan_exists"]]);
});

test("the Home rail draws plans, invitations and open plans, and nothing without them", () => {
  const ctx = context();
  const overview = fixture("overview");
  const items = {"100": {id: 100, kind: "show", title: "Severance"}, "101": {id: 101, kind: "show", title: "Pluribus"}, "102": {id: 102, kind: "show", title: "Slow Horses"},
    "103": {id: 103, kind: "show", title: "Andor"}, "104": {id: 104, kind: "show", title: "Shogun"}};
  const html = ctx.bingeRailHtml({overview, items, people: fixture("people").people});
  assert.match(html, /<h2 class="section">Binging<\/h2>/);
  assert.match(html, /sam invited you to binge Slow Horses/);
  assert.match(html, /data-binge-key="open-42"[^>]*aria-label="Open binge · join Pluribus"[\s\S]*Open to join/);
  assert.doesNotMatch(html, /open-46|Andor/, "an open plan the person already asked to join is not offered again");
  assert.doesNotMatch(html, /open-47|Shogun/, "nor one on a show they are starting a binge on");
  assert.ok(html.indexOf("Severance") < html.indexOf("Pluribus"), "open plans come after the person's own");
  assert.match(html, /href="#\/item\/100"[\s\S]*Binging · keeping 3 episodes ready[\s\S]*Next S1 E7/);
  assert.match(html, /Next S1 E7<\/span><span class="s binge-card-line">With sam and guest</, "who else is watching along");
  assert.doesNotMatch(html, /plan-45/, "a plan with no local show has no card");
  assert.ok(html.indexOf("Slow Horses") < html.indexOf("Severance"), "invitations come first");
  assertNamed(html, "rail");
  const held = {...overview, plans: [{...overview.plans[0], waiting: "group", waiting_for: [3]}]};
  assert.match(ctx.bingeRailHtml({overview: held, items, people: []}), /binge-card-line">Waiting for sam to catch up</, "what the plan waits for");
  assert.equal(ctx.bingeRailHtml(null), "");
  assert.equal(ctx.bingeRailHtml({overview: {supported: true, plans: [], local: {}}, items: {}, people: []}), "");
});

test("Home orders and names the rail like the other built-in rows", () => {
  const curation = fs.readFileSync(path.join(WEB, "pages/curation.js"), "utf8");
  assert.match(curation, /const HOME_BUILTIN=\["continue_watching","next_up","binging",/);
  assert.match(curation, /binging:"Binging"/);
  assert.match(curation, /binging:\["binge",bingeRailHtml\(p\.binge\)\]/);
  const home = fs.readFileSync(path.join(WEB, "pages/home.js"), "utf8");
  assert.match(home, /bingeWatchHome\(page,current\)/);
});

// ---- adversarial review of PR-W ----------------------------------------------

test("a re-render of the same item gets a live poll, not the dead one", () => {
  const ctx = context();
  let oldAlive = true;
  ctx.bingeStartPoll("show:100:1", () => oldAlive, async () => {});
  const first = ctx.$BINGE.poll;
  ctx.bingeStartPoll("show:100:1", () => true, async () => {});
  assert.equal(ctx.$BINGE.poll, first, "a poll still serving its page is kept");
  oldAlive = false;   // the player closed, an edit saved, or A -> B -> A re-rendered
  ctx.bingeStartPoll("show:100:1", () => true, async () => {});
  assert.notEqual(ctx.$BINGE.poll, first, "a poll whose page is gone is replaced");
  assert.equal(ctx.$BINGE.poll.alive(), true);
  assert.match(fs.readFileSync(path.join(WEB, "pages/binge.js"), "utf8"), /bingeStartPoll\(`show:\$\{ctx\.pageId\}:\$\{generation\}`/,
    "each render's poll is keyed by its generation");
});

test("a slow read overtaken by a newer one is neither cached nor painted", async () => {
  const pending = [];
  const ctx = context({api: path => new Promise(resolve => pending.push({path, resolve}))});
  const slow = ctx.bingeShow("100", {force: true});      // the poll
  const reread = ctx.bingeShow("100", {force: true});    // the write's re-read
  pending[1].resolve({supported: true, state: "active", tag: "after-write", local: {}});
  assert.equal((await reread).tag, "after-write");
  pending[0].resolve({supported: true, state: "none", tag: "before-write", local: {}});
  assert.equal(await slow, null, "the overtaken answer is dropped");
  assert.equal(ctx.bingeCached("100").tag, "after-write", "and never replaces the newer one");
  const home = ctx.bingeOverview(), again = ctx.bingeOverview();
  pending[3].resolve({supported: true, plans: [], tag: "new"});
  pending[2].resolve({supported: true, plans: [], tag: "old"});
  assert.equal((await again).tag, "new");
  assert.equal((await home).stale, true, "an overtaken overview is marked stale, and Home keeps its rail");
  assert.equal(ctx.$BINGE.overview.tag, "new");
});

test("binge forgets one person's plans before another person's first read", async () => {
  const ctx = context({api: async () => ({supported: true, state: "active", local: {}, plans: [], people: [{id: 4, username: "jo"}]})});
  await ctx.bingeShow("100");
  await ctx.bingeOverview();
  await ctx.bingePeople();
  ctx.$BINGE.current = {ctx: {}, status: {}};
  assert.ok(ctx.bingeCached("100"));
  ctx.ME = {id: 3, is_admin: false};   // another account on this browser
  assert.equal(ctx.bingeCached("100"), null);
  assert.equal(ctx.$BINGE.overview, null);
  assert.equal(ctx.$BINGE.people, null);
  assert.equal(ctx.$BINGE.current, null);
  await ctx.bingeShow("100");
  ctx.bingeRetire();
  assert.equal(ctx.bingeCached("100"), null, "sign-out empties every cache");
  const auth = fs.readFileSync(path.join(WEB, "core/auth.js"), "utf8");
  const end = auth.slice(auth.indexOf("function clearLocalSession"), auth.indexOf("stopLiveTv()"));
  assert.match(end, /bingeRetire\(\)/, "sign-out retires binge");
  assert.equal((auth.match(/if\(typeof bingeRetire==="function"\)bingeRetire\(\);\n  TOKEN=r\.token;/g) || []).length, 1,
    "the shared sign-in step retires the previous person's binge state");
  assert.equal((auth.match(/await signInWith\(/g) || []).length, 2,
    "setup and password sign-in both finish through it");
});

test("a write in flight keeps its button disabled through any repaint", () => {
  const ctx = context();
  const strip = () => ctx.bingeStripHtml(fixture("show-starting"), {me: {id: 2}});
  assert.doesNotMatch(strip(), /data-binge-action="withdraw"[^>]*disabled/);
  ctx.$BINGE.busy.add("withdraw");
  assert.match(strip(), /data-binge-action="withdraw"[^>]*disabled>/, "a poll's markup carries disabled while the write runs");
  const member = ctx.bingeStripHtml(fixture("show-member-active"), {me: {id: 2}});
  assert.doesNotMatch(member, /data-binge-action="take_back"[^>]*disabled/);
  ctx.$BINGE.busy.add("take_back:inv-9");
  assert.match(ctx.bingeStripHtml(fixture("show-member-active"), {me: {id: 2}}), /data-binge-invite="inv-9"[^>]*disabled>/);
});

test("the starter of a plan Curator accepted but the poller has not absorbed sees only Withdraw", () => {
  const ctx = context();
  const html = ctx.bingeStripHtml(fixture("show-start-accepted"), {me: {id: 2}});
  assert.deepEqual(actions(html), ["withdraw"], "never Start again (409) or Ask to join");
});

test("a Home re-read keeps the rail's scroll arrows", () => {
  const source = fs.readFileSync(path.join(WEB, "pages/binge.js"), "utf8");
  const refresh = source.slice(source.indexOf("async function bingeHomeRefresh"), source.indexOf("function openBingeInvitation"));
  assert.match(refresh, /bingeMorph\(slot,[\s\S]*wireRails\(\)[\s\S]*railSync\(box\)/, "kept rail boxes are re-synced after the morph");
  assert.match(refresh, /value===BINGE_STALE\)return/, "an overtaken read never repaints the rail");
});
