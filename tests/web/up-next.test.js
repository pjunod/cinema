"use strict";
// The Up next card (crates/plurxd/src/web/player/up-next.js): its four states,
// the countdown that runs only when the next episode is Ready and autoplay is
// on, a failed binge read that still gives Ready, Skip moving the card on, and
// the card going away with its player.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const ROOT = path.join(__dirname, "../..");
const WEB = path.join(ROOT, "crates/plurxd/src/web");
const fixture = name => JSON.parse(fs.readFileSync(path.join(ROOT, "tests/contracts/binge", `${name}.json`), "utf8"));

function episode(id, season, number, {playable = true, offloaded = false} = {}) {
  return {id: String(id), item: {id, kind: "episode", title: `Episode ${number}`, season_number: season, episode_number: number, offloaded},
    playable: playable ? {id: `f${id}`, available: true} : null, ancestors: [{id: 100, kind: "show"}, {id: 200 + season, kind: "season"}]};
}

function harness({status = null, autoplay = true, read = null} = {}) {
  const timers = [], opened = [], posts = [], toasts = [];
  const host = {children: [], appendChild(el) { this.children.push(el); el.parent = this; }};
  const element = () => ({
    attrs: {}, html: "", className: "", id: "",
    setAttribute(k, v) { this.attrs[k] = v; },
    set innerHTML(v) { this.html = v; }, get innerHTML() { return this.html; },
    contains: () => false, querySelector: () => null,
    remove() { if (this.parent) this.parent.children = this.parent.children.filter(c => c !== this); this.removed = true; },
  });
  const ctx = vm.createContext({
    ME: {id: 2, is_admin: false},
    esc: v => String(v ?? "").replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;"),
    exactWireId: it => String(it.id),
    document: {getElementById: id => (id === "player" ? host : null), createElement: element, activeElement: null, hidden: false},
    HTMLElement: function HTMLElement() {},
    setInterval: fn => { timers.push(fn); return timers.length; }, clearInterval: () => {},
    autoNextOn: () => autoplay,
    bingeCached: () => status,
    bingeShow: async () => (read ? read() : status),
    api: async (path, options) => { posts.push([options && options.method, path]); return {skipped: true, new: true}; },
    libsCached: async () => [], itemPageModel: (id, data) => data,
    openNextEpisodePage: async page => { opened.push(page.id); return true; },
    beginPlaybackPreparation: () => ({run: fn => fn(), finish() {}}),
    resolveNextEpisodePage: async id => (id === "8" ? episode(9, 1, 9) : null),
    resolvePreparedNextEpisode: async () => null, resolveEndedEpisode: async () => null,
    setTimeout: () => 0, playbackContinuation: () => () => true,
    toast: text => toasts.push(text),
  });
  vm.runInContext(fs.readFileSync(path.join(WEB, "pages/binge-model.js"), "utf8"), ctx);
  vm.runInContext(fs.readFileSync(path.join(WEB, "player/up-next.js"), "utf8"), ctx);
  const card = () => vm.runInContext("UP_NEXT", ctx);
  const tick = (n = 1) => { for (let i = 0; i < n; i++) timers[timers.length - 1](); };
  return {ctx, host, card, tick, opened, posts, toasts};
}
const flush = () => new Promise(resolve => setImmediate(resolve));

test("the card draws each of the four states with its own actions", () => {
  const h = harness();
  const draw = (status, page) => {
    const card = {page, status, countdown: null, error: ""};
    return h.ctx.upNextHtml(card, h.ctx.upNextView(card));
  };
  const ready = draw(null, episode(8, 1, 8));
  assert.match(ready, /data-upnext-state="ready"/);
  assert.match(ready, /S1 E8 · Episode 8/);
  assert.match(ready, /data-upnext-action="play"[^>]*>Play now/);
  assert.match(ready, /data-upnext-action="cancel"[^>]*>Cancel/);
  const almost = draw(fixture("show-member-active"), episode(8, 1, 8, {playable: false}));
  assert.match(almost, /data-upnext-state="almost">Almost ready · 62%/);
  assert.match(almost, /role="progressbar"[^>]*aria-valuenow="62"/);
  assert.match(almost, /upnext-reason">Plays by itself once it's ready\./);
  assert.match(almost, /data-upnext-action="skip"/);
  assert.doesNotMatch(almost, /data-upnext-action="play"/);
  const unavailable = draw(fixture("show-outsider"), episode(21, 2, 1, {playable: false}));
  assert.match(unavailable, /Not available yet/);
  assert.match(unavailable, /upnext-reason">Airs Jan 8, 2027/);
  assert.doesNotMatch(unavailable, /data-upnext-action="skip"/, "only members skip");
  const group = draw(fixture("show-waiting-group"), episode(10, 1, 10, {playable: false}));
  assert.match(group, /data-upnext-state="group">Waiting for sam to catch up/);
  assert.deepEqual([...group.matchAll(/data-upnext-action="([^"]+)"/g)].map(m => m[1]), ["close"]);
  for (const html of [ready, almost, unavailable, group]) {
    assert.match(html, /aria-live="polite"/);
    assert.match(html, /class="upnext-error" role="alert"/);
  }
});

test("Ready counts down ten seconds and then plays the next episode", async () => {
  const h = harness();
  h.ctx.openUpNext(episode(8, 1, 8), () => true);
  await flush();
  assert.equal(h.host.children.length, 1, "the card is inside the player");
  const el = h.host.children[0];
  assert.equal(el.attrs.role, "dialog");
  assert.match(el.html, /Up next in 10/);
  h.tick(9);
  assert.match(el.html, /Up next in 1/);
  assert.deepEqual(h.opened, []);
  h.tick();
  await flush();
  assert.deepEqual(h.opened, ["8"]);
  assert.equal(h.card(), null);
  assert.equal(el.removed, true);
});

test("with autoplay off the card shows with no countdown", async () => {
  const h = harness({autoplay: false});
  h.ctx.openUpNext(episode(8, 1, 8), () => true);
  await flush();
  const el = h.host.children[0];
  assert.doesNotMatch(el.html, /Up next in/);
  h.tick(30);
  await flush();
  assert.deepEqual(h.opened, []);
  await h.ctx.upNextAct("play");
  assert.deepEqual(h.opened, ["8"], "Play now still plays");
  const waiting = harness({autoplay: false, status: fixture("show-member-active")});
  waiting.ctx.openUpNext(episode(8, 1, 8, {playable: false}), () => true);
  await flush();
  assert.match(waiting.host.children[0].html, /You can play it once it's ready\./);
});

test("Almost ready holds the countdown, then turns Ready when the file lands", async () => {
  let page = episode(8, 1, 8, {playable: false});
  const h = harness({status: fixture("show-member-active")});
  h.ctx.api = async (path) => (path.startsWith("/items/") ? page : {});
  h.ctx.openUpNext(page, () => true);
  await flush();
  const el = h.host.children[0];
  assert.match(el.html, /Almost ready · 62%/);
  assert.equal(h.card().countdown, null);
  h.tick(29);
  assert.deepEqual(h.opened, [], "held: no countdown while almost ready");
  page = episode(8, 1, 8);
  h.tick();                        // the 30 s re-read
  await flush(); await flush();
  assert.match(el.html, /Up next in 10/);
  h.tick(10);
  await flush();
  assert.deepEqual(h.opened, ["8"]);
});

test("a failed or slow binge read leaves the card Ready from the library", async () => {
  const h = harness({status: null, read: async () => null});
  h.ctx.openUpNext(episode(8, 1, 8), () => true);
  await flush();
  assert.match(h.host.children[0].html, /data-upnext-state="ready"/);
});

test("Skip skips for the plan and moves the card to the following episode", async () => {
  const h = harness({status: fixture("show-member-active")});
  h.ctx.openUpNext(episode(8, 1, 8, {playable: false}), () => true);
  await flush();
  await h.ctx.upNextAct("skip");
  assert.deepEqual(h.posts.filter(p => p[0] === "POST"), [["POST", "/binge/episodes/8/skip"]]);
  assert.equal(h.card().page.id, "9");
  assert.match(h.host.children[0].html, /S1 E9/);
});

test("the shared cases say when the plan knows an episode the library does not", () => {
  const h = harness();
  for (const row of fixture("expected").up_next_missing) {
    const got = h.ctx.bingeUpNextMissing(fixture(row.show), h.ctx.ME, row.after, row.library, row.landing);
    assert.deepEqual(got && {...got}, row.missing, row.name);
  }
});

const ended = (season, number) => ({itemId: "7", season, episode: number, showId: "100"});

test("at the library's last episode the card names the one still downloading, and plays it when it lands", async () => {
  const h = harness({status: fixture("show-member-active")});
  h.ctx.resolveEndedEpisode = async () => ended(1, 7);
  let library = null;
  h.ctx.resolveNextEpisodePage = async id => (id === "7" ? library : null);
  assert.equal(await h.ctx.showUpNextAtEnd({}), true);
  await flush();
  const el = h.host.children[0];
  assert.match(el.html, /S1 E8</);
  assert.match(el.html, /Almost ready · 62%/);
  assert.doesNotMatch(el.html, /data-upnext-action="skip"/, "there is no item to skip yet");
  h.tick(30);
  await flush(); await flush();
  assert.match(el.html, /Almost ready/, "still not in the library");
  library = episode(8, 1, 8);
  h.tick(30);
  await flush(); await flush();
  assert.match(el.html, /S1 E8 · Episode 8/);
  assert.match(el.html, /Up next in 10/);
  h.tick(10);
  await flush();
  assert.deepEqual(h.opened, ["8"]);
});

const withState = (state) => {
  const status = fixture("show-member-active");
  status.episodes.find(e => e.season === 1 && e.episode === 9).state = state;
  return status;
};

test("an episode on disk that is not scanned yet stays on the card until it is", async () => {
  const h = harness({status: withState("downloading")});
  let library = Object.assign(episode(10, 1, 10), {after: ended(1, 8)});
  h.ctx.resolvePreparedNextEpisode = async () => library;
  h.ctx.resolveNextEpisodePage = async () => library;
  assert.equal(await h.ctx.showUpNextAtEnd({}), true);
  await flush();
  const el = h.host.children[0];
  assert.match(el.html, /S1 E9</);
  h.ctx.bingeShow = async () => withState("ready");
  h.tick(30);
  await flush(); await flush();
  assert.match(el.html, /S1 E9</, "imported, not scanned: episode 10 must not start");
  assert.equal(h.card().countdown, null);
  library = episode(9, 1, 9);
  h.tick(30);
  await flush(); await flush();
  assert.match(el.html, /S1 E9 · Episode 9/);
  assert.match(el.html, /Up next in 10/);
});

test("an episode that never lands gives way to the library's next, or ends the card", async () => {
  for (const at of [10, null]) {
    const h = harness({status: withState("downloading")});
    const library = at && Object.assign(episode(at, 1, at), {after: ended(1, 8)});
    h.ctx.resolvePreparedNextEpisode = async () => library;
    h.ctx.resolveEndedEpisode = async () => ended(1, 8);
    h.ctx.resolveNextEpisodePage = async () => library;
    assert.equal(await h.ctx.showUpNextAtEnd({}), true);
    await flush();
    h.ctx.bingeShow = async () => {
      const status = withState("ready");
      status.episodes = status.episodes.filter(e => e.season === 1 && e.episode <= 9);
      return status;
    };
    for (let poll = 0; poll < 5; poll++) { h.tick(30); await flush(); await flush(); }
    if (at) assert.match(h.host.children[0].html, /S1 E10/);
    else assert.equal(h.card(), null);
  }
});

test("the end of a show with no plan, or a plan read that never answers, raises no card", async () => {
  const none = harness({status: fixture("show-none")});
  none.ctx.resolveEndedEpisode = async () => ended(1, 7);
  assert.equal(await none.ctx.showUpNextAtEnd({}), false);
  const slow = harness();
  slow.ctx.resolveEndedEpisode = async () => ended(1, 7);
  slow.ctx.bingeShow = () => new Promise(() => {});
  slow.ctx.setTimeout = fn => { fn(); return 0; };
  assert.equal(await slow.ctx.showUpNextAtEnd({}), false);
});

test("a plan read that lands after the card opened puts the missing episode first", async () => {
  const h = harness({read: async () => fixture("show-member-active")});
  h.ctx.resolvePreparedNextEpisode = async () => Object.assign(episode(10, 1, 10), {after: ended(1, 8)});
  assert.equal(await h.ctx.showUpNextAtEnd({}), true);
  const el = h.host.children[0];
  assert.match(el.html, /S1 E10/, "the library's episode at once");
  await flush();
  assert.match(el.html, /S1 E9</);
  assert.match(el.html, /Not available yet/);
  assert.equal(h.card().countdown, null, "the countdown to episode 10 stopped");
});

test("Skip lands on an episode only the plan knows", async () => {
  const h = harness({status: fixture("show-member-active")});
  h.ctx.resolveNextEpisodePage = async () => null;
  h.ctx.openUpNext(episode(8, 1, 8, {playable: false}), () => true);
  await flush();
  await h.ctx.upNextAct("skip");
  assert.match(h.host.children[0].html, /S1 E9</);
});

test("the card goes away with its player, and Close takes it down", async () => {
  let alive = true;
  const h = harness();
  h.ctx.openUpNext(episode(8, 1, 8), () => alive);
  await flush();
  alive = false;
  h.tick();
  assert.equal(h.card(), null);
  assert.equal(h.host.children.length, 0);
  const again = harness({autoplay: false});
  again.ctx.openUpNext(episode(8, 1, 8), () => true);
  await again.ctx.upNextAct("cancel");
  assert.equal(again.card(), null);
  assert.deepEqual(again.opened, []);
});

test("every local episode end goes through the card; keys reach it through the one adapter", () => {
  const autoplay = fs.readFileSync(path.join(WEB, "player/autoplay-next.js"), "utf8");
  assert.match(autoplay, /PLAYER\.meta\?\.kind==="episode"&&playbackFileContextForPlayer\(PLAYER\)\.source_ref\.kind==="local"[\s\S]*showUpNextAtEnd\(PLAYER\)/);
  const stats = fs.readFileSync(path.join(WEB, "player/stats.js"), "utf8");
  const adapter = stats.slice(stats.indexOf("// player-input-adapter:begin"), stats.indexOf("// player-input-adapter:end"));
  assert.match(adapter, /closeUpNext\(true\)/, "Back takes the card down from inside the player input adapter");
  assert.match(stats, /function closePlayer\(options=\{\}\)\{\n  if\(typeof closeUpNext==="function"\)closeUpNext\(false\);/);
  const card = fs.readFileSync(path.join(WEB, "player/up-next.js"), "utf8");
  assert.doesNotMatch(card, /keydown|event\.key|addEventListener\(\s*["']key/, "no second key handler");
});
