"use strict";
const test = require("node:test");
const assert = require('node:assert/strict');
const fs = require('node:fs');
const {shellSource} = require("./shell-source.js");
// The shipped app twice over: its script, for the painters these features
// would need, and its CSS, for the class names they would style. Neither
// half may come back.
const shell = shellSource();
const source = shell.bodyScript + shell.css;
function declaration(name) {
  const start = source.indexOf(`function ${name}(`);
  assert.notEqual(start, -1);
  const tail = source.slice(start);
  return tail.slice(0, tail.indexOf('\n}') + 2);
}
// The item page is the original one on every layout: no per-layout dispatch to a
// shared "viewing" body, no calm-item hero, no collapsible track lists. Each
// layout's item body starts at its own model line, so a dispatch inserted above
// it would move that line and fail here.
for (const [name, first] of [['classicItemBody', 'const d={files:p.files, ancestors:p.ancestors, children:p.children};'],
                             ['catalogItemBody', 'const d={files:p.files, ancestors:p.ancestors, children:p.children};'],
                             ['theaterItemBody', 'const it=p.item;']]) {
  const body = declaration(name);
  assert.equal(body.split('\n')[1].trim(), first, `${name} opens with its own model, not a dispatch`);
}
assert.doesNotMatch(source, /function viewingItemBody\(|function viewingKind\(|function loadSeriesContinuation\(|function itemTrackSummary\(|function englishTrackNote\(/);
assert.doesNotMatch(source, /calm-item|watch-hero|watch-resume|item-quality|media-tracks|series-continue/);
assert.match(declaration('specBlock'), /\$\{audRow\}\n\s*\$\{subRow\}\n\s*\$\{hlsRow\}/);
console.log('Item pages use the original per-layout bodies with open track facts.');

test("episode item labels include their number across all layouts", () => {
  const vm = require("node:vm");
  const context = vm.createContext({
    ME: null, NAV_ORIGIN: null, esc: value => String(value ?? ""),
    pageHead: () => "", itemManageMenu: () => "", itemPlayInfo: () => "", artHtml: () => "", bookByline: () => "", bookEditionSection: () => "",
  });
  const renderers = ["classicItemBody", "catalogItemBody", "theaterItemBody"];
  for (const name of ["itemKindLabel", "itemTitleHtml", "itemSpanText", "ratingsSlot", "itemManageSlot", ...renderers]) vm.runInContext(declaration(name), context);
  for (const renderer of renderers) {
    for (const [kind, number, expected] of [
      ["episode", 10, "episode 10"], ["episode", 0, "episode 0"],
      ["episode", null, "episode"], ["episode", undefined, "episode"], ["movie", 10, "movie"],
    ]) {
      const markup = context[renderer]({
        item: {id: 1, kind, episode_number: number, title: "The Beast in Me"},
        files: [], children: [], ancestors: [], shape: "empty",
      });
      const label = renderer === "classicItemBody"
        ? markup.match(/class="chips"><span>([^<]*)<\/span>/)
        : markup.match(/class="(?:px|th)-kick">([^<]*)<\/div>/);
      assert.equal(label?.[1], expected, `${renderer}: ${kind} ${number}`);
    }
  }
});

test("a season page shows its air dates in every layout", () => {
  const vm = require("node:vm");
  const context = vm.createContext({
    ME: null, NAV_ORIGIN: null, esc: value => String(value ?? ""),
    pageHead: () => "", itemManageMenu: () => "", itemPlayInfo: () => "", artHtml: () => "", bookByline: () => "", bookEditionSection: () => "",
  });
  const renderers = ["classicItemBody", "catalogItemBody", "theaterItemBody"];
  for (const name of ["fmtDate", "itemKindLabel", "itemTitleHtml", "itemSpanText", "ratingsSlot", "itemManageSlot", ...renderers]) {
    vm.runInContext(declaration(name), context);
  }
  const season = {
    item: {id: 1, kind: "season", year: 2021, title: "Season 1"},
    files: [], children: [], ancestors: [], shape: "empty", years: {from: 2021, to: 2021},
  };
  for (const renderer of renderers) {
    assert.match(context[renderer]({...season, aired: {from: "2021-11-14", to: "2022-01-16"}}),
      /Nov 14, 2021 – Jan 16, 2022/, renderer);
    assert.match(context[renderer]({...season, aired: null}), /\b2021\b/, `${renderer}: year fallback`);
  }
});

// One context that can render every layout's item page for the shapes that
// have a runtime to state, with the real Manage menu and the real time line.
function itemPageContext(me) {
  const vm = require("node:vm");
  const blank = () => "";
  const context = vm.createContext({
    ME: me, NAV_ORIGIN: null, APP_NAME: "Cinema", PHOTO_SET: [],
    esc: value => String(value ?? "").replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`),
    exactWireId: value => String(value.id),
    fmtDur: ms => `${Math.round(ms / 60000)}m`, endsAt: ms => ms > 0 ? "9:00 PM" : "",
    pageHead: () => "",
    artHtml: blank, bookByline: blank, bookEditionSection: blank, watchControls: blank,
    specBadges: blank, specBlock: blank, unprobedNote: blank, dvFileActionMount: blank,
    playCall: blank, playbackMetaFor: () => ({}), offloadActions: blank, watchOffload: () => {},
    bingeStripSlot: blank, offloadContainerActions: blank, grid: blank, chapterList: blank,
    dvFileOfferMount: file => `<div id="dv-offer-${file.id}"></div>`,
  });
  for (const name of ["itemKindLabel", "itemTitleHtml", "itemSpanText", "ratingsSlot", "playInfoHtml",
    "itemPlayInfo", "itemManageMenu", "itemManageSlot", "classicItemBody", "catalogItemBody", "theaterItemBody"]) {
    vm.runInContext(declaration(name), context);
  }
  return context;
}
const ITEM_RENDERERS = ["classicItemBody", "catalogItemBody", "theaterItemBody"];
const RUNTIME_MS = 156 * 60000;
function itemPage(shape, extra = {}, itemExtra = {}) {
  const file = {id: 7, available: true, probed: true, duration_ms: RUNTIME_MS, dv_profile: 7, filename: "film.mkv"};
  return {
    id: "9", item: {id: 9, kind: shape === "audiobook" ? "audiobook" : "movie", title: "A <Film>", runtime_ms: RUNTIME_MS, ...itemExtra},
    files: [file], children: [], ancestors: [], best: file, playable: file, multi: false,
    shape, runtime: RUNTIME_MS, resume: 0, playStart: 0, meta: {}, editable: true, canFixMatch: true, ...extra,
  };
}

test("an item page states its runtime exactly once in every layout", () => {
  const context = itemPageContext({is_admin: false});
  const missing = {id: 7, available: false, duration_ms: RUNTIME_MS, missing_path: "/gone"};
  const cases = [
    ["unstarted film", itemPage("versions"), /156m · ends ~9:00 PM/],
    ["part-watched film", itemPage("versions", {resume: 60 * 60000}), /96m left<\/b> of 156m · ends ~9:00 PM/],
    ["missing file", itemPage("versions", {files: [missing], best: missing, playable: null}), /<span>156m<\/span>/],
    ["offloaded film", itemPage("versions", {}, {offloaded: true}), /<span>156m<\/span>/],
    ["audiobook", itemPage("audiobook"), /156m/],
    ["season", itemPage("children", {files: [], best: null, playable: null, childLabel: "Episodes"}), /<span>156m<\/span>/],
  ];
  for (const renderer of ITEM_RENDERERS) {
    for (const [label, page, expected] of cases) {
      const markup = context[renderer](page);
      assert.equal(markup.split("156m").length - 1, 1, `${renderer}: ${label} states the runtime once`);
      // The audiobook's line belongs to the layout that draws its play lockup;
      // the other two keep the pill.
      if (label !== "audiobook") assert.match(markup, expected, `${renderer}: ${label}`);
    }
    const partWatched = context[renderer](itemPage("versions", {resume: 60 * 60000}));
    assert.match(partWatched, /role="progressbar"[^>]*aria-valuenow="38"/, `${renderer}: the bar reports how far in`);
    assert.doesNotMatch(context[renderer](itemPage("versions")), /role="progressbar"/, `${renderer}: no bar before it is started`);
  }
});

test("a title's admin tools are one Manage menu, and only for those who have any", () => {
  const admin = itemPageContext({is_admin: true});
  for (const renderer of ITEM_RENDERERS) {
    const markup = admin[renderer](itemPage("versions"));
    assert.equal(markup.split('<details class="manage ').length - 1, 1, `${renderer}: one menu`);
    const menu = markup.slice(markup.indexOf('<details class="manage '), markup.indexOf("</details>"));
    for (const action of ["Edit details", "Fix Match", "Refresh artwork", "Reanalyze", "Re-evaluate M7"]) {
      assert.equal(markup.split(`>${action}</button>`).length - 1, 1, `${renderer}: ${action} is offered once`);
      assert.ok(menu.includes(`>${action}</button>`), `${renderer}: ${action} is in the menu`);
    }
    assert.ok(menu.includes('id="dv-offer-7"'), `${renderer}: the conversion offer mounts in the menu`);
    assert.match(menu, /class="manage nav-disclosure px-admin th-admin"/, `${renderer}: hidden on television surfaces`);
    assert.match(menu, /aria-label="Manage A &#60;Film&#62;"/, `${renderer}: the title is escaped in the button's name`);
    assert.match(markup, /<div class="actions">\s*<button class="btnplay"(?:(?!<\/div>)[\s\S])*<details class="manage /, `${renderer}: the menu is in the play lockup's row`);
    assert.match(markup.slice(markup.indexOf("</details>")), /^<\/details><\/div>/, `${renderer}: and is that row's last control`);
    // These pages draw no action row of their own here (the stubs give them no
    // watch controls), so the menu gets a row to itself — one that leaves a
    // television surface along with the menu it holds.
    for (const [label, page] of [
      ["offloaded film", itemPage("versions", {}, {offloaded: true})],
      ["empty folder", itemPage("folder", {files: [], best: null, playable: null}, {kind: "folder"})],
      ["season", itemPage("children", {files: [], best: null, playable: null, childLabel: "Episodes"})],
    ]) {
      const page_markup = admin[renderer](page);
      assert.equal(page_markup.split('<details class="manage ').length - 1, 1, `${renderer}: ${label} keeps its one menu`);
      assert.match(page_markup, /<div class="actions px-admin th-admin"><details class="manage /, `${renderer}: ${label} holds it in a row of its own`);
    }
    const sdr = admin[renderer](itemPage("versions", {files: [{id: 7, available: true, probed: true}]}));
    assert.doesNotMatch(sdr, /Re-evaluate M7/, `${renderer}: M7 is for Profile 7 files only`);
    const unread = admin[renderer](itemPage("versions", {files: [{id: 7, available: true, probed: false}]}));
    assert.doesNotMatch(unread, />Reanalyze<\/button>/, `${renderer}: a never-read file offers Reanalyze in its own card`);
  }
  const viewer = itemPageContext({is_admin: false});
  for (const renderer of ITEM_RENDERERS) {
    assert.doesNotMatch(viewer[renderer](itemPage("versions", {editable: false, canFixMatch: false})),
      /class="manage |Refresh artwork|Reanalyze/, `${renderer}: a viewer with nothing to manage sees no menu`);
  }
});

const hero = new Function(
  `const THEATER_HERO_KINDS={movie:1,episode:1,video:1}; ${declaration('theaterHeroPick')}; return theaterHeroPick;`)();
const continued = {id:'continue',kind:'episode',title:'The episode I was watching'};
assert.equal(hero({hubs:{continue_watching:[continued]}}).item,continued);
assert.equal(hero({hubs:{continue_watching:[continued]}}).resuming,true);
assert.equal(hero({hubs:{recently_added:[],next_up:[continued]}}),null);
assert.match(declaration('theaterHomeBody'), /theaterHeroHtml/);
assert.match(declaration('theaterHomeBody'), /data-home-slot="hero"/);
// Every layout draws its shelves through the one ordered composition
// (CUSTOM-TAGS-PLAN.md §2.2), which keeps the original rails and watch cards.
for (const name of ['classicHomeBody', 'catalogHomeBody', 'theaterHomeBody']) {
  const body = declaration(name);
  assert.match(body, /homeRegions\(p,\w+LibraryRow\)/);
  assert.doesNotMatch(body, /calmHomeBody|<details/);
}
{
  const body = declaration('homeRegions');
  assert.match(body, /rail\("Continue watching"/);
  assert.match(body, /rail\("Next up"/);
  assert.match(body, /card\(i,true\)/);
}
assert.doesNotMatch(source, /function viewingHubs\(|function viewingCard\(|function homeSavedHtml\(/);
assert.doesNotMatch(source, /calm-home|resume-strip|home-explore|watch-cards|watch-next/);
console.log('All three Home layouts retain their original shelves and Theater feature.');

// ---------------------------------------------------------------------------
// The library view's incremental draw (F-web-11), and the shared reduced-motion
// rule (F-web-15). Both live here because this file already holds the shipped
// body rows and the shipped stylesheet, which is what each of them needs.

// A grid that can be extended is a grid whose nodes survive, so this harness
// has to be able to tell one node from another. The mini-DOM below models only
// what `libraryView`'s draw touches: innerHTML replaces a node's children,
// insertAdjacentHTML("beforeend") adds to them, and every card parsed out of
// either is a distinct object whose identity the test can compare. Cards are
// stubbed to `<i:ID>` so the parse is exact rather than a guess at markup.
function libraryHarness(pages, state) {
  const nodes = {};
  const parse = (html) => [...html.matchAll(/<i:([^>]+)>/g)].map((m) => ({ id: m[1] }));
  const makeNode = (id) => {
    const node = {
      id, children: [], grid: null, classList:{remove(){}},
      set innerHTML(html) {
        this.children = [];
        this.grid = html.includes('<div class="grid">')
          ? { children: parse(html),
              insertAdjacentHTML(where, more) {
                assert.equal(where, "beforeend");
                this.children.push(...parse(more));
              } }
          : null;
      },
      get innerHTML() { return ""; },
      querySelector(selector) {
        assert.equal(selector, ".grid");
        return this.grid;
      },
      // The browse tools are mounted after the toolbar and are not this test's
      // subject; only their landing place has to exist.
      insertAdjacentHTML(where) { assert.equal(where, "afterend"); },
      scrollIntoView() {},
    };
    nodes[id] = node;
    return node;
  };
  ["main", "libbar", "libbody", "libpager", "librail", "libcount"].forEach(makeNode);
  const api = new Function(
    "assert", "document", "state", "pages", "nodes",
    [
      "let LIB_LOAD=0,LIB_PAGE_AT=0,LIB_VIEW=null,PHOTO_SET=null,LIB_GROUP='',LIB_PRESENTATION='grid';",
      "const location={hash:'#/library/1'};",
      "function libraryGroups(){return [];} function libraryPaintControls(){}",
      "const LIB_PER_PAGE=200;",
      // The three filter globals and the page size are the state a case sets.
      "let LIB_SCOPE=state.scope||'',LIB_FIND=state.find||'',LIB_FILTER=state.filter||'all',LIB_PER=state.per||'all';",
      "function layoutChrome(){} function setOrigin(){} function restoreScroll(){}",
      // Layout recomposition after a layout switch is not this test's subject.
      "function registerLayoutPresentation(){}",
      "function libraryBrowseTools(){return '';}",
      "function curationLibraryTools(){return '';} function libraryTagFilter(items){return items;} function libraryTagFilterActive(){return false;} function curationRepaintPicks(){}",
      "async function libsCached(){return [{id:1}];}",
      // Only "unwatched" is modelled: enough to hide some cards and show them again.
      "function matchWatch(it,f){return f==='unwatched'?!it.watched:true;}",
      "function libPageCount(n){return LIB_PER==='all'?1:Math.max(1,Math.ceil(n/LIB_PER));}",
      "function pagerHtml(){return '';} function alphaRailHtml(){return '';}",
      "function tagAlpha(){} function exactWireId(i){return i.id;}",
      // The shipped painters, with only the card stubbed.
      "function card(i){return `<i:${i.id}>`;}",
      declaration("rememberGridPhotos"),
      declaration("grid"),
      declaration("classicLibraryItems"),
      "function resSections(items){return `<div class=\"res\">${items.map(card).join('')}</div>`;}",
      "function layoutRegion(name,region,m){assert.equal(name,'library');"
        + "return region==='items'?classicLibraryItems(m):'';}",
      // Two batches, delivered the way eachItemPage delivers them.
      "async function eachItemPage(ids,sort,gen,onBatch){for(const batch of pages){onBatch(batch,0);await Promise.resolve();}return true;}",
      // `declaration` slices from `function <name>(`, which drops the `async`
      // keyword in front of it; put it back or the body's `await` is an
      // identifier.
      `async ${declaration("libraryView")}`,
      // The shipped pager, and the three narrowing globals, so a case can do
      // what the viewer does after the load: page, filter, scope, find.
      declaration("libGoPage"),
      "return {libraryView, libGoPage, redraw(){LIB_VIEW.draw(LIB_VIEW.done);},"
        + "narrow(n){if('find' in n)LIB_FIND=n.find;if('filter' in n)LIB_FILTER=n.filter;if('scope' in n)LIB_SCOPE=n.scope;}};",
    ].join("\n"),
  )(assert, { getElementById: (id) => nodes[id] || null,
    querySelector: (selector) => { assert.equal(selector, "#main .libbar"); return nodes.libbar; } }, state, pages, nodes);
  return { run: api.libraryView, api, nodes };
}
// Titles, libraries and watched state exist so the find, scope and filter
// cases below can hide batch A and show it again.
const batchA = [{ id: "a1", title: "a1", library_id: 1, watched: true }, { id: "a2", title: "a2", library_id: 1, watched: true }];
const batchB = [{ id: "b1", title: "b1", library_id: 2 }, { id: "b2", title: "b2", library_id: 2 }, { id: "b3", title: "b3", library_id: 2 }];

(async () => {
  // A single library, unfiltered, one page: the second batch extends the grid
  // the first batch painted. The first card is the SAME object afterwards —
  // an innerHTML rebuild would have replaced it — and every card is present.
  {
    const { run, nodes } = libraryHarness([batchA, batchB], {});
    let first = null;
    const view = { title: "Films", href: "#/lib/1", libIds: [1], sort: "title", resort: null,
      onBatch: null };
    const painting = run(view);
    // Capture the first card's identity as soon as batch one has painted.
    await Promise.resolve(); await Promise.resolve(); await Promise.resolve();
    first = nodes.libbody.grid && nodes.libbody.grid.children[0];
    await painting;
    const cards = nodes.libbody.grid.children;
    assert.equal(cards.length, batchA.length + batchB.length, "the grid did not grow to hold both batches");
    assert.deepEqual(cards.map((c) => c.id), ["a1", "a2", "b1", "b2", "b3"], "the batches are out of order");
    assert.ok(first, "the first batch painted no card");
    assert.equal(cards[0], first, "the second batch rebuilt the grid instead of extending it");
  }
  // A category re-sorts the merged set, so a later batch may belong BEFORE the
  // cards already on screen: it must rebuild. `resort` reverses here, which is
  // enough to prove the rebuild happened — an append could not produce it.
  {
    const { run, nodes } = libraryHarness([batchA, batchB], {});
    const view = { title: "Movies", href: "#/cat/movie", libIds: [1], sort: "title",
      resort: (items) => items.slice().reverse() };
    const painting = run(view);
    await Promise.resolve(); await Promise.resolve(); await Promise.resolve();
    const first = nodes.libbody.grid && nodes.libbody.grid.children[0];
    await painting;
    const cards = nodes.libbody.grid.children;
    assert.deepEqual(cards.map((c) => c.id), ["b3", "b2", "b1", "a2", "a1"], "the category did not re-sort the merged set");
    assert.notEqual(cards[0], first, "a category view appended instead of rebuilding");
  }
  // A paged view's window moves as the list grows and as the viewer pages, so
  // it rebuilds too. Two cards a page over five items: page 2 is as long as
  // page 1, which is exactly the draw an append would claim (`page.length >=
  // painted`) and then leave page 1's cards on screen under page 2's pager.
  {
    const { run, api, nodes } = libraryHarness([batchA, batchB], { per: 2 });
    const view = { title: "Films", href: "#/lib/1", libIds: [1], sort: "title", resort: null };
    await run(view);
    assert.deepEqual(nodes.libbody.grid.children.map((c) => c.id), ["a1", "a2"], "the page slice was not applied");
    api.libGoPage(1);
    assert.deepEqual(nodes.libbody.grid.children.map((c) => c.id), ["b1", "b2"],
      "paging after the load kept page 1's cards: a paged view appended instead of rebuilding");
    api.libGoPage(2);
    assert.deepEqual(nodes.libbody.grid.children.map((c) => c.id), ["b3"]);
  }
  // Filter, scope and find change WHICH cards are visible, not how many
  // arrived. Narrow after the load, then clear: the grid must be the whole
  // list again, in order and once each. An append would have kept the narrowed
  // cards and added the tail of the full list after them.
  for (const [what, narrow, clear] of [
    ["find", { find: "b" }, { find: "" }],
    ["filter", { filter: "unwatched" }, { filter: "all" }],
    ["scope", { scope: "2" }, { scope: "" }],
  ]) {
    const { run, api, nodes } = libraryHarness([batchA, batchB], {});
    const view = { title: "Films", href: "#/lib/1", libIds: [1, 2], sort: "title", resort: null };
    await run(view);
    assert.deepEqual(nodes.libbody.grid.children.map((c) => c.id), ["a1", "a2", "b1", "b2", "b3"]);
    api.narrow(narrow); api.redraw();
    assert.deepEqual(nodes.libbody.grid.children.map((c) => c.id), ["b1", "b2", "b3"], `${what} did not narrow the grid`);
    api.narrow(clear); api.redraw();
    assert.deepEqual(nodes.libbody.grid.children.map((c) => c.id), ["a1", "a2", "b1", "b2", "b3"],
      `clearing the ${what} appended to the narrowed grid instead of rebuilding it`);
  }
  console.log("Library batches extend the grid they own and rebuild the one they do not.");

  // F-web-15. One rule, in the base stylesheet, covering both properties the
  // hover animates — and no per-layout copy of it left to drift.
  const css = shell.css;
  const reduce = [...css.matchAll(/@media \(prefers-reduced-motion: reduce\)\{([\s\S]*?)\n  \}/g)];
  assert.equal(reduce.length, 1, "there is more than one poster reduced-motion rule");
  assert.match(reduce[0][1], /\n\s*\.poster\{transition:none\}/, "the shared rule does not stop the transition");
  assert.match(reduce[0][1], /\n\s*\.poster:hover\{transform:none\}/, "the shared rule does not stop the transform");
  assert.doesNotMatch(css, /\[data-layout=(?:catalog|theater)\] \.poster\{transition:none\}/,
    "a per-layout reduced-motion override survived the shared rule");
  // The rule it opts out of must still be the unconditional one, or the opt-out
  // is guarding something that no longer moves.
  assert.match(css, /\.poster\{[^}]*transition:transform \.12s,border-color \.12s/);
  assert.match(css, /\.poster:hover\{transform:translateY\(-3px\)/);
  console.log("One shared reduced-motion rule covers the poster hover on every layout.");

  // F-web-11's sibling: a poster image decodes off the paint path.
  assert.match(declaration("artHtml"), /<img class="art \$\{cls\|\|''\}" loading="lazy" decoding="async"/,
    "the poster image lost decoding=\"async\"");
  console.log("Poster images decode asynchronously.");
})().catch((error) => { console.error(error); process.exit(1); });
