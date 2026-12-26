"use strict";
// Tagging from the web UI, with the ids a real library has: title ids are
// 64-bit, and a JavaScript number rounds the large ones to another title.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const WEB = path.join(__dirname, "../../crates/plurxd/src/web");
const SOURCE = fs.readFileSync(path.join(WEB, "pages/curation.js"), "utf8");
const BIG = "3709357290608609363";
const ITEM = JSON.parse(`{"id":${BIG},"id_text":"${BIG}","kind":"movie","parent_id":null}`);

function setup({ api, elements = {} }) {
  const calls = [];
  const host = { dataset: {}, innerHTML: "" };
  const context = vm.createContext({
    window: { addEventListener() {} },
    document: {
      getElementById: (id) => elements[id] || { "item-tags": host, main: {} }[id] || null,
      querySelectorAll: () => [],
    },
    api(url, options = {}) {
      calls.push({ url, method: options.method || "GET", body: options.body });
      return api(url, options);
    },
    exactWireId: (v) => String(v.id_text != null ? v.id_text : v.id),
    esc: String,
    card: () => "",
    render() {},
    toast(message) { calls.push({ toast: message }); },
    location: { hash: `#/item/${BIG}` },
    PAGE_RENDER_GENERATION: 1,
    WATCH_ITEM_PAGE: { item: ITEM },
  });
  vm.runInContext(SOURCE, context);
  return { calls, host, run: (code) => vm.runInContext(code, context) };
}

function picker(name) {
  const status = { textContent: "" };
  const input = { value: name };
  const list = { innerHTML: "" };
  return {
    status, list, open: true, dataset: { tags: "[]" },
    close() { this.open = false; },
    querySelector(selector) {
      return { "#tag-picker-q": input, "#tag-picker-error": status, "#tag-picker-list": list }[selector] || null;
    },
  };
}

test("the fixture's id really is one Number() cannot hold", () => {
  assert.notEqual(String(Number(BIG)), BIG);
});

test("picking an existing tag updates the title on screen, not a rounded id", async () => {
  const dialog = picker("");
  dialog.dataset.tags = JSON.stringify([{ id: 3, name: "abc", item_count: 0 }]);
  const { calls, host, run } = setup({
    elements: { "tag-picker": dialog },
    api: async (url) => (url === "/tags" ? { tags: [] } : { tags: [{ id: 1, name: "seen", editable: true }] }),
  });
  await run(`paintItemTags("${BIG}",1)`);
  // Follow the ids the page actually renders, from "+ Add tag" to the option.
  const open = /openTagPicker\(([^)]*)\)/.exec(host.innerHTML)[1];
  run(`paintTagPicker(${open})`);
  const pick = /onclick="(setItemTag\([^)]*\))/.exec(dialog.list.innerHTML)[1];
  await run(pick);
  const put = calls.find((c) => c.method === "PUT");
  assert.equal(put.url, `/items/${BIG}/tags`);
  assert.deepEqual([...put.body.tag_ids], [1, 3]);
  const remove = /onclick="(setItemTag\([^)]*false\))/.exec(host.innerHTML)[1];
  assert.ok(remove.includes(`'${BIG}'`), remove);
});

test("Create shows progress, sends one request and tags the title", async () => {
  const dialog = picker("Rewatch");
  const created = Promise.withResolvers();
  const { calls, run } = setup({
    elements: { "tag-picker": dialog },
    api: async (url, options) => (options.method === "POST" ? created.promise : { tags: [] }),
  });
  const first = run(`tagPickerEnter("${BIG}")`);
  assert.equal(dialog.status.textContent, "Creating…");
  await run(`tagPickerEnter("${BIG}")`);
  assert.equal(calls.filter((c) => c.method === "POST").length, 1);
  created.resolve({ id: 9, name: "Rewatch" });
  await first;
  assert.equal(dialog.open, false);
  const put = calls.find((c) => c.method === "PUT");
  assert.equal(put.url, `/items/${BIG}/tags`);
  assert.deepEqual([...put.body.tag_ids], [9]);
});

test("a refused create says why and can be tried again", async () => {
  const dialog = picker("Rewatch");
  const { calls, run } = setup({
    elements: { "tag-picker": dialog },
    api: async () => { throw new Error("A tag with that name already exists."); },
  });
  await run(`tagPickerEnter("${BIG}")`);
  assert.equal(dialog.open, true);
  assert.equal(dialog.status.textContent, "A tag with that name already exists.");
  await run(`tagPickerEnter("${BIG}")`);
  assert.equal(calls.length, 2);
});

test("the grid's selection, filter and suggestions keep exact ids", async () => {
  const { calls, run } = setup({
    api: async () => ({ item_ids: [Number(BIG)], item_ids_text: [BIG] }),
  });
  await run("tagItemIds(3)");
  run("LIB_TAGS.include.add(3)");
  run(`globalThis.kept=libraryTagFilter([{id:Number("${BIG}"),id_text:"${BIG}"},{id:Number("${BIG}"),id_text:"3709357290608609300"}])`);
  assert.equal(run("kept.length"), 1, "a neighbour that rounds to the same number is not tagged");
  assert.deepEqual([...run("LIB_TAGS.shown")], [BIG]);
  const host = { innerHTML: "" };
  const page = setup({ api: async () => ({ total: 1, suggestions: [{ item: ITEM, matched: ["x"] }] }) });
  page.run("globalThis.paint=paintSuggestions");
  await page.run("paint")({ id: 3, suggest_terms: ["x"] }, host);
  assert.ok(host.innerHTML.includes(`{accept:['${BIG}']}`), host.innerHTML);
  assert.equal(calls.length, 1);
});
