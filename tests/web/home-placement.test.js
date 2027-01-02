"use strict";
// Home library placement (docs/features/HOME-LIBRARY-PLACEMENT.md): a
// library's place follows from the layout, the editor sends that layout back,
// and Home draws it, ignoring the compatibility `libraries` entry.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const WEB = path.join(__dirname, "../../crates/plurxd/src/web");
const SOURCE = fs.readFileSync(path.join(WEB, "pages/curation.js"), "utf8");
const SHARED = "shared:6f1c2a9e-3b7d-4c55-9a10-2d8e4f6b7c01:9223372036854775807";

function setup() {
  const context = vm.createContext({
    window: { addEventListener() {} },
    document: { getElementById: () => null },
    localStorage: { getItem: () => null, setItem() {} },
    ME: { id: 1, is_admin: false },
    esc: String,
    tok: String,
    card: (item) => `<card ${item.id}>`,
    grid: () => "<grid>",
    rail: (heading, cards) => `<rail>${heading}|${cards}</rail>`,
    comingCard: () => "",
    bingeRailHtml: () => "",
    installBannerHtml: () => "",
    featureVisible: (tab) => tab !== "recordings",
  });
  vm.runInContext(SOURCE, context);
  const run = (code) => vm.runInContext(code, context);
  run(`HOME_EDIT={entries:[{key:"library:1",hidden:false},{key:"recently_added",hidden:false},
    {key:"library:4",hidden:true},{key:"${SHARED}",hidden:true},{key:"row:3",hidden:false}],
    shortcuts:["library:4","row:3"],libraries:[],destinations:[],sharedNames:{},
    rows:[{id:3,scope:"private",title:"Mine"}]};`);
  return { context, run, body: (household) => JSON.parse(run(`JSON.stringify(homeLayoutBody(HOME_EDIT,${household}))`)) };
}

test("a library's place is derived from the layout", () => {
  const { run } = setup();
  assert.equal(run(`homePlace(HOME_EDIT,"library:1")`), "row");
  assert.equal(run(`homePlace(HOME_EDIT,"library:4")`), "shortcut");
  assert.equal(run(`homePlace(HOME_EDIT,"${SHARED}")`), "off");
  assert.equal(run(`homePlace(HOME_EDIT,"library:99")`), "off");
});

test("each place is sent the way the layout API says", () => {
  for (const [place, hidden, shortcut] of [["row", false, false], ["shortcut", true, true], ["off", true, false]]) {
    for (const key of ["library:1", "library:4", SHARED]) {
      const { run, body } = setup();
      run(`homeSetPlace(HOME_EDIT,"${key}","${place}")`);
      const sent = body(false);
      assert.deepEqual(sent.entries.filter((e) => e.key === key), [{ key, hidden }], `${key} ${place}`);
      assert.equal(sent.shortcuts.includes(key), shortcut, `${key} ${place}`);
      assert.deepEqual(sent.entries.map((e) => e.key),
        ["library:1", "recently_added", "library:4", SHARED, "row:3"], "a change of place keeps the position");
    }
  }
  const { run, body } = setup();
  run(`homeSetPlace(HOME_EDIT,"library:8","row")`);
  assert.deepEqual(body(false).entries.at(-1), { key: "library:8", hidden: false }, "no entry yet: appended");
});

test("the household default leaves out the admin's private rows", () => {
  const sent = setup().body(true);
  assert.equal(sent.entries.some((e) => e.key === "row:3"), false);
  assert.deepEqual(sent.shortcuts, ["library:4"]);
});

test("the Rows list shows a library only while it is a row, and moves past the others", () => {
  const { run } = setup();
  assert.equal(run(`JSON.stringify(HOME_EDIT.entries.filter(e=>homeListed(HOME_EDIT,e)).map(e=>e.key))`),
    JSON.stringify(["library:1", "recently_added", "row:3"]));
  run("paintCustomizeHome=()=>{}; moveHomeEntry(4,-1)");
  assert.equal(run("HOME_EDIT.entries.map(e=>e.key).join()"), `library:1,row:3,library:4,${SHARED},recently_added`);
  run("showHomeEntry(0,false)");
  assert.equal(run(`homePlace(HOME_EDIT,"library:1")`), "off");
});

test("Home draws library rows and shortcuts, and ignores the key `libraries`", () => {
  const { context, run } = setup();
  context.page = {
    hubs: {}, lists: {}, libs: [{ id: 1, name: "Movies" }, { id: 2, name: "Empty" }, { id: 4, name: "Clips" }],
    sections: [
      { key: "1", name: "Movies", href: "#/library/1", total: 2, items: [{ id: 10 }] },
      { key: "2", name: "Empty", href: "#/library/2", total: 0, items: [] },
      { key: "4", name: "Clips", href: "#/library/4", total: 1, items: [{ id: 40, kind: "video", backdrop: "/art/40" }] },
    ],
    shared: {},
    homeRows: {
      layout: [{ key: "shortcuts", kind: "shortcuts" }, { key: "library:1", kind: "library", library_id: 1 },
        { key: "library:2", kind: "library", library_id: 2 }, { key: "libraries", kind: "builtin" }],
      shortcuts: [{ key: "library:4", kind: "library", library_id: 4, title: "Clips" },
        { key: "dest:live_tv", kind: "destination" }, { key: "dest:recordings", kind: "destination" }],
      rows: {},
    },
  };
  const html = run("homeRegions(page,s=>`<lib ${s.title} ${s.href}>`)");
  assert.equal((html.match(/<lib /g) || []).length, 1, "only the row with titles; `libraries` draws nothing");
  assert.match(html, /<lib Movies #\/library\/1>/);
  assert.match(html, /<a class="shortcut-tile" href="#\/library\/4"><span class="shortcut-art" data-count="1" aria-hidden="true"><img [^>]*src="\/art\/40" alt=""><\/span><span class="shortcut-label"><strong>Clips<\/strong><span>On this server/);
  assert.match(html, /<a class="shortcut-tile shortcut-plain" href="#\/live-tv"><svg class="shortcut-icon" aria-hidden="true"/,
    "a destination is a tile with its icon");
  assert.doesNotMatch(html, /#\/recordings/, "a switched-off destination has no tile");
  assert.ok(html.indexOf("Shortcuts|") < html.indexOf("<lib "), "drawn in the layout's order");
});

test("a tile shows its newest titles: three posters, or one picture", () => {
  const { run } = setup();
  const art = (items) => JSON.parse(run(`JSON.stringify(homeTileArt(${JSON.stringify(items)},it=>it.art||""))`));
  const movie = (n, has = true) => ({ kind: "movie", art: has ? `p${n}` : "" });
  assert.deepEqual(art([movie(1), movie(2, false), movie(3), movie(4), movie(5)]), ["p1", "p3", "p4"],
    "titles without artwork are skipped; three posters at most");
  assert.deepEqual(art([movie(1)]), ["p1"]);
  assert.deepEqual(art([{ kind: "video", art: "v1" }, { kind: "video", art: "v2" }]), ["v1"],
    "a library of clips shows its newest one whole");
  assert.deepEqual(art([{ kind: "show", art: "s1" }, { kind: "folder", art: "f1" }, { kind: "book", art: "b1" }]), ["s1", "b1"],
    "posters are not mixed with other pictures");
  assert.deepEqual(art([movie(1, false)]), []);
  assert.deepEqual(art(undefined), []);
  assert.deepEqual(JSON.parse(run(`JSON.stringify(homeTileArt([{kind:"movie"}],()=>{throw new Error("changed")}))`)), [],
    "a Source that changed under the page draws no picture");
});

test("a tile pictures a poster title by its poster and any other by its wide picture", () => {
  const { run } = setup();
  const src = (it) => /src="([^"]*)"/.exec(run(`homeTileSource(${JSON.stringify(it)})`) || 'src=""')[1];
  assert.equal(src({ id: 1, kind: "movie", poster: "/p", backdrop: "/b" }), "/p");
  assert.equal(src({ id: 1, kind: "movie", backdrop: "/b" }), "/b");
  assert.equal(src({ id: 1, kind: "video", poster: "/p", backdrop: "/b" }), "/b");
  assert.equal(src({ id: 1, kind: "episode", poster: "/p" }), "/p");
  assert.equal(src({ id: 1, kind: "folder" }), "");
});

test("a custom row's tile is drawn from the page the server sends for it", () => {
  const { context, run } = setup();
  context.page = { libs: [], sections: [], shared: {}, homeRows: { layout: [{ key: "shortcuts", kind: "shortcuts" }],
    shortcuts: [{ key: "row:3", kind: "row", row_id: 3, title: "Date night" }, { key: "row:5", kind: "row", row_id: 5, title: "Empty" }],
    rows: { 3: { title: "Date night", total: 12, items: [{ id: 7, kind: "movie", poster: "/art/7" }, { id: 8, kind: "movie", poster: "/art/8" }] } } } };
  const html = run("homeShortcutsRail(page)");
  assert.match(html, /href="#\/row\/3"><span class="shortcut-art" data-count="2" aria-hidden="true"><img [^>]*src="\/art\/7" alt=""><img [^>]*src="\/art\/8" alt=""><\/span><span class="shortcut-label"><strong>Date night<\/strong><span>12 titles<\/span>/);
  assert.match(html, /<a class="shortcut-tile shortcut-plain" href="#\/row\/5"><svg [^>]*>.*?<\/svg><span class="shortcut-label"><strong>Empty<\/strong><\/span><\/a>/,
    "a row with nothing in it keeps a full tile");
});
