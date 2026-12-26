#!/usr/bin/env node
"use strict";

// The Settings page after its reorganisation: one route per section, a
// grouped rail, one Save per card, and row drawers instead of controls inside
// table cells. These drive the shipped functions rather than pinning their
// text, so a change that keeps the behaviour is free to change the source.

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const {shellSource} = require("./shell-source.js");
// The cluster settings painters read the model the shell loads before them.
require("../../crates/plurxd/src/web/cluster-panel.js");
// The shipped app is a tree now, so the string these assertions slice is
// the app's body rows, joined in served order. See tests/web/shell-source.js.
const SHIPPED_UI = shellSource().bodyScript;
const DECLARATIONS = ["\nfunction ", "\nasync function "];
// A slice ends at the next top-level declaration of ANY kind, not only the
// next function. A row that declares `const X=…` between two functions used to
// be swallowed into the slice above it, so composing that same const beside the
// function — which this file does for `DEV_READINESS_LABEL` — declared it twice
// and the panel harness died on a SyntaxError instead of an assertion.
const TERMINATORS = DECLARATIONS.concat(["\nconst ", "\nlet ", "\nvar "]);

function shippedSource(name) {
  const start = DECLARATIONS.map((kind) =>
    SHIPPED_UI.indexOf(`${kind}${name}(`),
  ).find((at) => at !== -1);
  assert.notEqual(start, undefined, `index.html no longer declares ${name}`);
  const rest = SHIPPED_UI.slice(start + 1);
  const ends = TERMINATORS.map((kind) => rest.indexOf(kind, 1)).filter((at) => at !== -1);
  const end = ends.length ? Math.min(...ends) : -1;
  return (end === -1 ? rest : rest.slice(0, end)).trimEnd();
}
function shippedConst(name) {
  const match = SHIPPED_UI.match(new RegExp(`\\nconst ${name}=([\\s\\S]*?);\\n`));
  assert.ok(match, `index.html no longer declares const ${name}`);
  return match[0];
}
const esc = (value) => String(value)
  .replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;")
  .replaceAll('"', "&quot;").replaceAll("'", "&#39;");

let failures = 0, started = 0, finished = 0;
const QUEUE = [];
function test(name, run) { QUEUE.push({ name, run }); }
const TEST_FILTER = process.env.SETTINGS_TEST_FILTER;

// Settings › Integrations › Access tokens. The card's whole source runs
// against a two-slot stand-in for its mount and a recording `api`, so every
// assertion is about what the shipped renderer and handlers do.
const TOK_NOW = Math.floor(Date.now() / 1000), TOK_DAY = 86400;
function tokenOverview(overrides = {}) {
  return {
    now: TOK_NOW, current: "51ce09aa",
    personal_access_tokens: [
      { fingerprint: "9c41e07b", user_id: 1, username: "pjunod", is_admin: true, name: "claude-dev-session", created_at: TOK_NOW - 2 * TOK_DAY, last_used_at: TOK_NOW - 180, expires_at: TOK_NOW + 88 * TOK_DAY, expired: false },
      { fingerprint: "1f3a88d2", user_id: 1, username: "pjunod", is_admin: true, name: "codex apple-tv QA", created_at: TOK_NOW - 4 * TOK_DAY, last_used_at: TOK_NOW - 30 * 3600, expires_at: TOK_NOW + 30 * 3600, expired: false },
      { fingerprint: "77b0c5e1", user_id: 2, username: "qa-viewer", is_admin: false, name: "perf-report", created_at: TOK_NOW - 22 * TOK_DAY, last_used_at: TOK_NOW - 8 * TOK_DAY, expires_at: null, expired: false },
      { fingerprint: "e2d94a10", user_id: 1, username: "pjunod", is_admin: true, name: "cluster backup cron", created_at: TOK_NOW - 60 * TOK_DAY, last_used_at: TOK_NOW - 3 * TOK_DAY, expires_at: TOK_NOW - 2 * TOK_DAY, expired: true },
    ],
    api_keys: [
      { id: 7, name: "Curator", scopes: ["scan:trigger", "status:read"], created_at: TOK_NOW - 6 * TOK_DAY, last_used_at: TOK_NOW - 30, disabled: false, expires_at: null },
      { id: 8, name: "old monarr", scopes: ["scan:trigger"], created_at: TOK_NOW - 120 * TOK_DAY, last_used_at: null, disabled: true, expires_at: null },
    ],
    app_connections: [{ id: "c-3", name: "Curator household requests", redirect: "https://curator.lan/api/v1/auth/cinema/callback", generation: 1, people: 4 }],
    join_tokens: [{ fingerprint: "b83f2c66", raft_id: 5, role: "voter", created_at: (TOK_NOW - 120) * 1000, expires_at: (TOK_NOW + 480) * 1000 }],
    sign_ins: [
      { fingerprint: "51ce09aa", user_id: 1, username: "pjunod", is_admin: true, kind: "sign_in", device: "Safari · MacBook Air", created_at: TOK_NOW - 3 * TOK_DAY, last_seen_at: TOK_NOW, expires_at: null, ends_at: TOK_NOW + 90 * TOK_DAY, expired: false, current: true },
      { fingerprint: "0aa4d3b9", user_id: 3, username: "sam", is_admin: false, kind: "sign_in", device: "Android TV · Hisense U7", created_at: TOK_NOW - 40 * TOK_DAY, last_seen_at: TOK_NOW - TOK_DAY - 3600, expires_at: null, ends_at: TOK_NOW + 89 * TOK_DAY, expired: false, current: false },
      { fingerprint: "6d18f0c3", user_id: 3, username: "sam", is_admin: false, kind: "jellyfin", device: "Infuse · iPad", created_at: TOK_NOW - 30 * TOK_DAY, last_seen_at: TOK_NOW - 5 * TOK_DAY, expires_at: null, ends_at: TOK_NOW + 85 * TOK_DAY, expired: false, current: false },
      { fingerprint: "f94b7a25", user_id: 1, username: "pjunod", is_admin: true, kind: "playback_handoff", device: null, created_at: TOK_NOW - 2400, last_seen_at: TOK_NOW - 720, expires_at: TOK_NOW + 5 * 3600 + 20 * 60, ends_at: TOK_NOW + 5 * 3600 + 20 * 60, expired: false, current: false },
      { fingerprint: "2b6e91d0", user_id: 4, username: "kim", is_admin: false, kind: "sign_in", device: "iPhone", created_at: TOK_NOW - 150 * TOK_DAY, last_seen_at: TOK_NOW - 100 * TOK_DAY, expires_at: null, ends_at: TOK_NOW - 10 * TOK_DAY, expired: true, current: false },
    ],
    sign_in_idle_days: 90,
    ...overrides,
  };
}
function tokenHarness(overview = tokenOverview()) {
  const start = SHIPPED_UI.indexOf("\nconst TOK_KINDS=");
  const end = SHIPPED_UI.indexOf("\nasync function openSubtitleProvider(", start);
  assert.ok(start !== -1 && end !== -1, "the Access tokens card source is where the panels are");
  const h = { requests: [], toasts: [], copied: [], signOuts: 0, fields: {}, overview, current: true,
    respond: (path, method) => {
      if (path === "/access-tokens") return h.overview;
      throw new Error(`unexpected ${method} ${path}`);
    } };
  const slots = { panel: { innerHTML: "" }, body: { innerHTML: "" }, open: { disabled: true } };
  const mount = { id: "cinema-api-tokens", dataset: { state: "loading" },
    querySelector: (selector) => ({ "[data-panel-slot]": slots.panel, "[data-tok-body]": slots.body, "[data-generate-open]": slots.open })[selector] || null };
  const document = { getElementById: (id) => id === "cinema-api-tokens" ? (h.attached ? mount : null) : h.fields[id] || null };
  h.attached = true; h.mount = mount; h.slots = slots;
  const api = async (path, options = {}) => {
    const method = options.method || "GET";
    h.requests.push(options.body === undefined || options.body === null ? [method, path] : [method, path, options.body]);
    return h.respond(path, method, options.body);
  };
  h.card = new Function("api", "document", "ME", "PAGE_RENDER_GENERATION", "settingsCurrent", "toast", "logout", "esc", "cardHead", "location", "navigator",
    `${SHIPPED_UI.slice(start, end)}\nreturn {state:()=>ACCESS_TOKENS,accessTokensCard,accessTokensMount,tokClick,tokInput,tokChange};`)(
    api, document, { id: 1, username: "pjunod", is_admin: true }, 1, () => h.current,
    (text) => h.toasts.push(text), () => { h.signOuts += 1; }, esc,
    (title, sub, tools) => `<div class="cardhead"><h2>${title}</h2><p>${sub}</p>${tools || ""}</div>`,
    { origin: "https://cinema.example" }, { clipboard: { writeText: async (text) => { h.copied.push(text); } } });
  h.html = () => slots.panel.innerHTML + slots.body.innerHTML;
  h.writes = () => h.requests.filter(([method]) => method !== "GET");
  h.field = (id, value, extra = {}) => { h.fields[id] = { id, value, focus() { this.focused = true; }, ...extra }; return h.fields[id]; };
  // Press a button the card drew: the needle must be in the painted HTML.
  h.press = (attr, value, { drawn = true } = {}) => {
    const needle = value === undefined ? `data-${attr}` : `data-${attr}="${value}"`;
    if (drawn) assert.ok(h.html().includes(needle), `the card shows no ${needle} button`);
    const key = attr.replace(/-([a-z])/g, (_, c) => c.toUpperCase());
    const button = { dataset: { [key]: value === undefined ? "" : value }, disabled: false };
    h.lastButton = button;
    return h.card.tokClick({ target: { closest: () => button } });
  };
  h.load = async () => { await h.card.accessTokensMount(); return h; };
  return h;
}
const tokRowHtml = (html, id) => {
  const at = html.indexOf(`data-row="${id}"`);
  assert.notEqual(at, -1, `row ${id} is listed`);
  return html.slice(html.lastIndexOf("<tr", at), html.indexOf("</tr>", at));
};

test("Access tokens lists every kind from one read, counts each and folds sign-ins in All", async () => {
  const h = tokenHarness();
  const shell = h.card.accessTokensCard();
  assert.match(shell, /<section class="card tok-card" id="cinema-api-tokens" data-state="loading"/);
  assert.match(shell, /data-generate-open disabled>Generate token/);
  assert.match(shell, /data-panel-slot/);
  await h.load();
  assert.deepEqual(h.requests, [["GET", "/access-tokens"]]);
  assert.equal(h.mount.dataset.state, "ready");
  assert.equal(h.slots.open.disabled, false, "Generate opens once the list is in");
  const html = h.html();
  for (const [kind, label, n] of [["all", "All", 13], ["access", "Personal access tokens", 4], ["key", "API keys", 2], ["app", "App connections", 1], ["join", "Node join tokens", 1], ["signin", "Sign-ins", 5]])
    assert.ok(html.includes(`data-filter="${kind}" aria-pressed="${kind === "all"}">${label} <span>${n}</span>`), `${label} chip counts ${n}`);
  assert.match(html, /class="tok-group tok-fold" data-kind="signin"[\s\S]*5 devices signed in across 3 accounts, including this browser\.[\s\S]*data-filter-go="signin">Show them/);
  assert.doesNotMatch(html, /data-row="signin:/, "sign-ins stay folded to one line in All");
  // Each kind's group, in order, with its own rows.
  const groups = [...html.matchAll(/<tr class="tok-group[^"]*" data-kind="(\w+)"/g)].map((m) => m[1]);
  assert.deepEqual(groups, ["access", "key", "app", "join", "signin"]);
  assert.match(tokRowHtml(html, "access:9c41e07b"), /claude-dev-session[\s\S]*pjunod · admin[\s\S]*3 min ago[\s\S]*class="muted" data-label="Expires">in 88 days[\s\S]*data-open="access:9c41e07b">Manage/);
  assert.match(tokRowHtml(html, "access:1f3a88d2"), /class="tok-warn" data-label="Expires">tomorrow/);
  assert.match(tokRowHtml(html, "access:77b0c5e1"), /qa-viewer · user[\s\S]*data-label="Expires">Never/);
  const expired = tokRowHtml(html, "access:e2d94a10");
  assert.match(expired, /class="tok-row tok-dim"/);
  assert.match(expired, /<span class="pill warn">expired<\/span>/);
  assert.match(expired, /data-label="Expires">Expired /);
  assert.match(expired, /data-remove="access:e2d94a10">Remove/);
  assert.match(tokRowHtml(html, "key:7"), /Trigger scans · Read scan status[\s\S]*just now[\s\S]*Never/);
  const disabled = tokRowHtml(html, "key:8");
  assert.match(disabled, /tok-dim[\s\S]*<span class="pill">disabled<\/span>[\s\S]*Not used yet[\s\S]*data-open="key:8">Manage/);
  assert.match(tokRowHtml(html, "app:c-3"), /Curator household requests[\s\S]*4 people connected[\s\S]*Never/);
  assert.match(tokRowHtml(html, "join:b83f2c66"), /Voter · node 5[\s\S]*Join this cluster as a voter[\s\S]*class="tok-warn" data-label="Expires">in 8 min/);
  assert.match(html, /Sign-ins that go unused for 90 days are signed out · <a href="#\/settings\/users\/sign-ins">change in Users<\/a>/);
  for (const label of ["Name", "Access", "Last used", "Expires"]) assert.ok(html.includes(`data-label="${label}"`), "phones stack each row by its labels");

  await h.press("filter-go", "signin");
  const signIns = h.html();
  assert.match(signIns, /data-filter="signin" aria-pressed="true"/);
  assert.doesNotMatch(signIns, /data-row="access:/);
  assert.match(tokRowHtml(signIns, "signin:1:51ce09aa"), /Safari · MacBook Air[\s\S]*<span class="pill ok">this browser<\/span>[\s\S]*90 days after last use[\s\S]*data-signout>Sign out/);
  assert.doesNotMatch(tokRowHtml(signIns, "signin:1:51ce09aa"), /data-revoke/, "this browser is signed out, never revoked from under itself");
  assert.match(tokRowHtml(signIns, "signin:3:6d18f0c3"), /Infuse · iPad[\s\S]*<small>Jellyfin compatibility<\/small>[\s\S]*sam · user[\s\S]*data-revoke="signin:3:6d18f0c3">Revoke/);
  assert.match(tokRowHtml(signIns, "signin:1:f94b7a25"), /Playback handoff[\s\S]*<small>Open in Player<\/small>[\s\S]*pjunod · one file[\s\S]*in 5 h 20 min/);
  assert.match(tokRowHtml(signIns, "signin:4:2b6e91d0"), /tok-dim[\s\S]*pill warn">expired[\s\S]*Signed out · unused 90 days/);
  await h.press("signout");
  assert.equal(h.signOuts, 1, "Sign out is the ordinary sign-out, not a revoke");
  assert.deepEqual(h.writes(), []);

  await h.press("filter", "all");
  h.card.tokInput({ target: { dataset: { tokSearch: "" }, value: "sam" } });
  const found = h.html();
  assert.doesNotMatch(found, /tok-fold/, "a search unfolds the sign-ins it matches");
  assert.match(found, /data-row="signin:3:0aa4d3b9"/);
  assert.doesNotMatch(found, /data-row="access:9c41e07b"/);
  h.card.tokInput({ target: { dataset: { tokSearch: "" }, value: "b83f2c66" } });
  assert.match(h.html(), /data-row="join:b83f2c66"/, "a fingerprint finds its token");
  h.card.tokInput({ target: { dataset: { tokSearch: "" }, value: "zzz" } });
  assert.match(h.html(), /Nothing matches “zzz”/);
});

test("Access tokens shows the empty state, and offers join tokens only on a cluster", async () => {
  const empty = await tokenHarness(tokenOverview({ personal_access_tokens: [], api_keys: [], app_connections: [], join_tokens: null, sign_ins: [] })).load();
  assert.match(empty.html(), /<div class="tok-empty"><b>No tokens yet\.<\/b><span>Generate one for a development session, a script or another application\.<\/span><\/div>/);
  assert.doesNotMatch(empty.html(), /tok-filter|tok-table/);
  await empty.press("generate-open", undefined, { drawn: false });
  assert.equal(empty.slots.open.disabled, true, "Generate waits while its panel is open");
  const pick = empty.slots.panel.innerHTML;
  assert.match(pick, /What kind of token\?/);
  for (const kind of ["access", "key", "app"]) assert.ok(pick.includes(`data-pick="${kind}"`));
  assert.doesNotMatch(pick, /data-pick="join"/, "a server that is not a cluster has nothing to join");
  assert.match(pick, /href="#\/settings\/sharing"[\s\S]*href="#\/settings\/remotes"/);
  await empty.press("cancel");
  assert.equal(empty.slots.panel.innerHTML, "");
  assert.equal(empty.slots.open.disabled, false);

  const one = await tokenHarness(tokenOverview({ personal_access_tokens: [], api_keys: [], app_connections: [], join_tokens: [], sign_ins: [tokenOverview().sign_ins[0]], sign_in_idle_days: null })).load();
  assert.match(one.html(), /data-row="signin:1:51ce09aa"/, "one sign-in is listed, not folded");
  assert.match(one.html(), /data-label="Expires">in 90 days/, "with no idle window, the end it reports");
  assert.match(one.html(), /Sign-ins stay signed in however long they go unused/);
  await one.press("generate-open", undefined, { drawn: false });
  assert.match(one.slots.panel.innerHTML, /data-pick="join"/);
});

test("Access tokens generates each kind with its own request and shows the secret once", async () => {
  const h = await tokenHarness().load();
  const responses = {
    "POST /me/access-tokens": { token: { fingerprint: "3f9a1c7e", user_id: 1, username: "pjunod", is_admin: true, name: "dev", created_at: TOK_NOW, last_used_at: null, expires_at: null, expired: false }, secret: "plt_secret" },
    "POST /keys": { id: 9, name: "Home Assistant", scopes: ["playback:read"], created_at: TOK_NOW, last_used_at: null, disabled: false, expires_at: TOK_NOW + 30 * TOK_DAY, key_secret: "plx_secret" },
    "POST /delegation/clients": { client: { id: "c-9", name: "Curator", redirect: "https://curator.lan/api/v1/auth/cinema/callback", generation: 1 }, clientSecret: "client-secret", issuer: "inst-1" },
    "POST /cluster/learner-join-tokens": { token: "join-secret-learner", raft_id: 6, expires_at: Date.now() + 300000 },
    "POST /cluster/join-tokens": { token: "join-secret-voter", raft_id: 7, expires_at: Date.now() + 600000 },
  };
  let refuse = null;
  h.respond = (path, method) => {
    if (path === "/access-tokens") return h.overview;
    if (refuse) { const error = Object.assign(new Error("password incorrect"), refuse); refuse = null; throw error; }
    const answer = responses[`${method} ${path}`];
    if (!answer) throw new Error(`unexpected ${method} ${path}`);
    return answer;
  };
  const open = async (kind) => { await h.press("generate-open", undefined, { drawn: false }); await h.press("pick", kind); };

  // Personal access token: password checked inline, then the secret with its paste-ready lines.
  await open("access");
  const form = h.slots.panel.innerHTML;
  assert.match(form, /<b>New personal access token<\/b>/);
  assert.match(form, /<option value="90" selected>After 90 days<\/option>/);
  assert.match(form, /Acts as <b>pjunod · admin<\/b> \(you\)/);
  const error = h.field("tk-err", undefined, { textContent: "" });
  h.field("tk-name", "  dev  "); h.field("tk-exp", "never"); const pw = h.field("tk-pw", "");
  await h.press("generate");
  assert.equal(error.textContent, "Enter your password to confirm.");
  assert.deepEqual(h.writes(), []);
  const warn = h.field("tk-never", undefined, { hidden: true }), date = h.field("tk-exp-date", "", { hidden: true });
  h.card.tokChange({ target: h.fields["tk-exp"] });
  assert.equal(warn.hidden, false, "Never is allowed, with its warning");
  assert.equal(date.hidden, true);
  pw.value = "wrong"; refuse = { status: 403, code: "password_incorrect" };
  await h.press("generate");
  assert.equal(error.textContent, "That password is not right.");
  assert.equal(pw.value, "", "the wrong password is cleared");
  assert.equal(h.signOuts, 0, "a wrong password does not sign anyone out");
  assert.match(h.slots.panel.innerHTML, /data-panel="access"/, "the form stays open to try again");
  pw.value = "hunter2";
  const before = h.requests.length;
  await h.press("generate");
  assert.deepEqual(h.requests.slice(before), [["POST", "/me/access-tokens", { name: "dev", expires_at: null, password: "hunter2" }], ["GET", "/access-tokens"]]);
  const secret = h.slots.panel.innerHTML;
  assert.match(secret, /✓ Personal access token “dev” created/);
  assert.match(secret, /Copy it now\. Cinema keeps only a fingerprint and cannot show it again\./);
  assert.match(secret, /<span>Token<\/span><input readonly value="plt_secret"/);
  assert.ok(secret.includes('value="export PLURX_ADMIN_TOKEN=plt_secret"'));
  assert.ok(secret.includes("<pre>curl -H &quot;Authorization: Bearer $PLURX_ADMIN_TOKEN&quot; https://cinema.example/api/v1/me</pre>"));
  assert.ok(secret.includes("umask 077; printf %s &quot;$PLURX_ADMIN_TOKEN&quot; &gt; ~/.plurx-admin-token\nexport PLURX_ADMIN_TOKEN_FILE=~/.plurx-admin-token"));
  assert.match(secret, /Acts as pjunod · never expires · fingerprint <code>3f9a1c7e<\/code>/);
  // Copy reads the row's own field.
  const copyButton = { dataset: { copy: "" }, disabled: false, closest: () => ({ querySelector: () => ({ tagName: "INPUT", value: "plt_secret" }) }) };
  await h.card.tokClick({ target: { closest: () => copyButton } });
  assert.deepEqual(h.copied, ["plt_secret"]);
  await h.press("cancel");
  assert.equal(h.slots.panel.innerHTML, "");
  assert.equal(h.card.state().secret, null, "Done forgets the secret");

  // An end date counts from now.
  await open("access");
  h.field("tk-name", "dated"); h.field("tk-exp", "30"); h.field("tk-pw", "hunter2");
  const sent = h.requests.length;
  await h.press("generate");
  const body = h.requests[sent][2];
  assert.ok(Math.abs(body.expires_at - (Math.floor(Date.now() / 1000) + 30 * TOK_DAY)) < 5, "30 days from now");
  await h.press("cancel");

  // API key: permissions required; an end date follows the create.
  await open("key");
  assert.match(h.slots.panel.innerHTML, /<b>New API key<\/b>[\s\S]*id="tk-scope-0" value="scan:trigger" checked[\s\S]*id="tk-scope-2" value="playback:read">/);
  h.field("tk-kname", "Home Assistant"); h.field("tk-kexp", "30");
  for (const [i, scope] of ["scan:trigger", "status:read", "playback:read"].entries()) h.field(`tk-scope-${i}`, scope, { checked: false });
  const keyStart = h.requests.length;
  await h.press("generate");
  assert.equal(error.textContent, "Tick at least one permission.");
  assert.equal(h.requests.length, keyStart);
  h.fields["tk-scope-2"].checked = true;
  await h.press("generate");
  // The key and its end date are one request: never a key without its end.
  const made = h.requests.slice(keyStart).filter(([method]) => method !== "GET");
  assert.equal(made.length, 1);
  const [keyMethod, keyPath, keyBody] = made[0];
  assert.equal(keyMethod, "POST"); assert.equal(keyPath, "/keys");
  assert.deepEqual({ name: keyBody.name, scopes: keyBody.scopes }, { name: "Home Assistant", scopes: ["playback:read"] });
  assert.ok(Math.abs(keyBody.expires_at - (Math.floor(Date.now() / 1000) + 30 * TOK_DAY)) < 5);
  const keySecret = h.slots.panel.innerHTML;
  assert.match(keySecret, /✓ API key “Home Assistant” created/);
  assert.match(keySecret, /<span>API key<\/span><input readonly value="plx_secret"/);
  assert.ok(keySecret.includes('value="export PLURX_API_KEY=plx_secret"'));
  assert.ok(keySecret.includes('value="X-Api-Key: plx_secret"'));
  assert.match(keySecret, /Can <code>playback:read<\/code> · expires [^·]+ · key ID <code>9<\/code>/);
  await h.press("cancel");

  // App connection: issuer, client ID and client secret to paste.
  await open("app");
  assert.match(h.slots.panel.innerHTML, /<b>New app connection<\/b>[\s\S]*\/api\/v1\/auth\/cinema\/callback/);
  h.field("tk-aname", "Curator"); h.field("tk-redir", "https://curator.lan/api/v1/auth/cinema/callback");
  const appStart = h.requests.length;
  await h.press("generate");
  assert.deepEqual(h.requests[appStart], ["POST", "/delegation/clients", { name: "Curator", redirect: "https://curator.lan/api/v1/auth/cinema/callback" }]);
  const appSecret = h.slots.panel.innerHTML;
  assert.match(appSecret, /<span>Issuer<\/span><input readonly value="inst-1"/);
  assert.match(appSecret, /<span>Client ID<\/span><input readonly value="c-9"/);
  assert.match(appSecret, /<span>Client secret<\/span><input readonly value="client-secret"/);
  await h.press("cancel");

  // Node join tokens: the role picks the route, the Cluster page's guidance follows.
  for (const [role, ttl, path, token] of [["learner", "300", "/cluster/learner-join-tokens", "join-secret-learner"], ["voter", "600", "/cluster/join-tokens", "join-secret-voter"]]) {
    await open("join");
    assert.match(h.slots.panel.innerHTML, /<b>New node join token<\/b>[\s\S]*<option value="600" selected>10 minutes/);
    h.field("tk-role", role); h.field("tk-ttl", ttl);
    const joinStart = h.requests.length;
    await h.press("generate");
    assert.deepEqual(h.requests[joinStart], ["POST", path, { expires_in_seconds: Number(ttl) }]);
    const joinSecret = h.slots.panel.innerHTML;
    assert.ok(joinSecret.includes(`<input readonly value="${token}"`));
    assert.match(joinSecret, /cluster\.join_token_file/);
    assert.match(joinSecret, new RegExp(`Joins as a ${role}`));
    await h.press("cancel");
  }
});

test("Access tokens revokes only after confirming, through each kind's own route", async () => {
  const h = await tokenHarness().load();
  h.respond = (path, method) => method === "GET" ? h.overview : { ok: true };
  // Your own token can be changed; another account's can only be revoked.
  await h.press("open", "access:9c41e07b");
  let drawer = h.html();
  assert.match(drawer, /<tr class="tok-row setopen" data-kind="access" data-row="access:9c41e07b">/);
  assert.match(drawer, /<span>Fingerprint<\/span><span><code>9c41e07b<\/code><\/span>[\s\S]*Created<\/span><span>[^<]+ by pjunod/);
  for (const tool of ["Rename", "Change expiry", "Replace secret", "Revoke"]) assert.ok(drawer.includes(`>${tool}</button>`), tool);
  assert.doesNotMatch(drawer, /Edit permissions|>Disable</);
  await h.press("open", "access:77b0c5e1");
  drawer = h.html();
  assert.doesNotMatch(drawer, /data-drawer="access:9c41e07b"/, "one drawer at a time");
  assert.doesNotMatch(drawer, />Rename<|>Change expiry<|>Replace secret</);
  await h.press("revoke", "access:77b0c5e1");
  assert.match(h.html(), /role="alertdialog"><b>Revoke “perf-report”\?<\/b><span>Anything using this personal access token stops working on its next request\. This cannot be undone\.<\/span>/);
  assert.deepEqual(h.writes(), [], "nothing is revoked before the confirmation");
  await h.press("keep");
  assert.doesNotMatch(h.html(), /alertdialog/);
  assert.match(h.html(), /data-drawer="access:77b0c5e1"/, "Keep it leaves the drawer open");

  const routes = [
    ["access:77b0c5e1", "/users/2/access-tokens/77b0c5e1"],
    ["access:9c41e07b", "/me/access-tokens/9c41e07b"],
    ["key:7", "/keys/7"],
    ["app:c-3", "/delegation/clients/c-3"],
    ["join:b83f2c66", "/cluster/join-tokens/b83f2c66"],
  ];
  for (const [id, path] of routes) {
    if (h.card.state().open !== id) await h.press("open", id);
    await h.press("revoke", id);
    await h.press("confirm-revoke", id);
    assert.deepEqual(h.writes().at(-1), ["DELETE", path], id);
  }
  assert.match(h.toasts.join("|"), /Node join token revoked/);
  // A sign-in's Revoke goes straight to the confirmation.
  await h.press("filter", "signin");
  await h.press("revoke", "signin:3:0aa4d3b9");
  assert.match(h.html(), /Revoke “Android TV · Hisense U7”\?[\s\S]*Revoke sign-in/);
  await h.press("keep");
  assert.doesNotMatch(h.html(), /data-drawer=/, "Keep it closes a sign-in, which has nothing else to manage");
  await h.press("revoke", "signin:3:0aa4d3b9");
  await h.press("confirm-revoke", "signin:3:0aa4d3b9");
  assert.deepEqual(h.writes().at(-1), ["DELETE", "/users/3/devices/0aa4d3b9"]);
  // An expired token is removed without ceremony: it already works for nobody.
  await h.press("filter", "all");
  await h.press("remove", "access:e2d94a10");
  assert.deepEqual(h.writes().at(-1), ["DELETE", "/me/access-tokens/e2d94a10"]);
});

test("Access tokens manages names, ends, permissions and secrets in the drawer", async () => {
  const h = await tokenHarness().load();
  h.respond = (path, method) => {
    if (method === "GET") return h.overview;
    if (path === "/keys/7/replace") return { id: 7, name: "Curator", scopes: ["scan:trigger"], expires_at: null, key_secret: "plx_new" };
    if (path === "/me/access-tokens/9c41e07b/replace") return { token: { fingerprint: "aa11bb22", user_id: 1, username: "pjunod", name: "claude-dev-session", expires_at: null }, secret: "plt_new" };
    if (path === "/delegation/clients/c-3/secret") return { client: { id: "c-3", name: "Curator household requests", redirect: "https://curator.lan/x" }, clientSecret: "client-new", issuer: "inst-1" };
    return { ok: true };
  };
  const error = h.field("tk-ed-err", undefined, { textContent: "" });
  await h.press("open", "access:9c41e07b");
  await h.press("edit", "rename");
  assert.match(h.html(), /id="tk-ed-name" value="claude-dev-session"/);
  h.field("tk-ed-name", "renamed");
  await h.press("save", "rename");
  assert.deepEqual(h.writes().at(-1), ["PATCH", "/me/access-tokens/9c41e07b", { name: "renamed" }]);
  await h.press("edit", "expiry");
  assert.match(h.html(), /<select id="tk-ed-exp">[\s\S]*<option value="date" selected>On a date…/);
  h.field("tk-ed-exp", "never");
  // Never lasts longer than a dated end: the password is asked for first.
  const writesBeforeNever = h.writes().length;
  await h.press("save", "expiry");
  assert.equal(h.writes().length, writesBeforeNever, "no request without the password");
  assert.match(h.html(), /id="tk-ed-pw"/);
  h.field("tk-ed-pw", "hunter2");
  await h.press("save", "expiry");
  assert.deepEqual(h.writes().at(-1), ["PATCH", "/me/access-tokens/9c41e07b", { expires_at: null, password: "hunter2" }]);
  await h.press("edit", "replace");
  assert.match(h.html(), /Replace the secret of “claude-dev-session”\?[\s\S]*id="tk-ed-pw"/);
  h.field("tk-ed-pw", "hunter2");
  await h.press("save", "replace");
  assert.deepEqual(h.writes().at(-1), ["POST", "/me/access-tokens/9c41e07b/replace", { password: "hunter2" }]);
  assert.match(h.slots.panel.innerHTML, /New secret for “claude-dev-session”[\s\S]*value="plt_new"[\s\S]*fingerprint <code>aa11bb22<\/code>/);
  assert.equal(h.card.state().open, null, "the old fingerprint's drawer closes");
  await h.press("cancel");

  await h.press("open", "key:7");
  assert.match(h.html(), /<span>Key ID<\/span><span><code>7<\/code>[\s\S]*<span>Permissions<\/span><span><code>scan:trigger<\/code> <code>status:read<\/code>/);
  await h.press("toggle", "key:7");
  assert.deepEqual(h.writes().at(-1), ["PATCH", "/keys/7", { disabled: true }]);
  await h.press("edit", "scopes");
  assert.match(h.html(), /id="tk-ed-scope-0" value="scan:trigger" checked[\s\S]*id="tk-ed-scope-2" value="playback:read">/);
  for (const [i, scope] of ["scan:trigger", "status:read", "playback:read"].entries()) h.field(`tk-ed-scope-${i}`, scope, { checked: false });
  await h.press("save", "scopes");
  assert.equal(error.textContent, "Tick at least one permission.");
  h.fields["tk-ed-scope-1"].checked = true;
  await h.press("save", "scopes");
  assert.deepEqual(h.writes().at(-1), ["PATCH", "/keys/7", { scopes: ["status:read"] }]);
  await h.press("edit", "expiry");
  h.field("tk-ed-exp", "date"); h.field("tk-ed-exp-date", "1999-01-01");
  const before = h.writes().length;
  await h.press("save", "expiry");
  assert.equal(error.textContent, "Pick an end date after today.");
  assert.equal(h.writes().length, before);
  await h.press("edit-cancel");
  await h.press("edit", "replace");
  await h.press("save", "replace");
  assert.deepEqual(h.writes().at(-1), ["POST", "/keys/7/replace"]);
  assert.match(h.slots.panel.innerHTML, /value="plx_new"/);
  await h.press("cancel");

  await h.press("open", "app:c-3");
  assert.match(h.html(), /<span>Client<\/span><span><code>c-3<\/code>[\s\S]*<span>In use<\/span><span>4 people connected[\s\S]*<span>Redirect<\/span>/);
  assert.doesNotMatch(h.html(), /data-edit="expiry"/);
  await h.press("edit", "rename");
  h.field("tk-ed-name", "Curator");
  await h.press("save", "rename");
  assert.deepEqual(h.writes().at(-1), ["PATCH", "/delegation/clients/c-3", { name: "Curator" }]);
  await h.press("edit", "replace");
  await h.press("save", "replace");
  assert.deepEqual(h.writes().at(-1), ["POST", "/delegation/clients/c-3/secret"]);
  assert.match(h.slots.panel.innerHTML, /<span>Client secret<\/span><input readonly value="client-new"/);

  await h.press("open", "join:b83f2c66");
  assert.doesNotMatch(h.html(), />Rename<|>Replace secret</, "a join token can only be revoked");
});

test("Access tokens keeps its mount across a repaint and loads only a fresh shell", async () => {
  const h = await tokenHarness().load();
  await h.press("generate-open", undefined, { drawn: false });
  await h.press("pick", "key");
  await h.press("open", "key:7");
  const painted = h.html();
  // A repaint carries this ready node across (SETTINGS_KEPT_MOUNTS); its own
  // mount call then leaves it as it is.
  await h.card.accessTokensMount();
  assert.deepEqual(h.requests, [["GET", "/access-tokens"]], "a kept card is not reloaded");
  assert.equal(h.html(), painted, "its open panel and drawer survive");
  // Only a freshly drawn shell starts over, without anything left open.
  h.mount.dataset.state = "loading";
  await h.card.accessTokensMount();
  assert.equal(h.requests.length, 2);
  assert.equal(h.slots.panel.innerHTML, "");
  assert.doesNotMatch(h.html(), /data-drawer=/);
  // A read that lands after the reader left the section paints nothing.
  h.mount.dataset.state = "loading"; h.current = false; h.slots.body.innerHTML = "stale";
  await h.card.accessTokensMount();
  assert.equal(h.slots.body.innerHTML, "stale");
  assert.equal(h.mount.dataset.state, "loading");
  // A failed first read says so, with a retry, and is kept until it is used.
  h.current = true;
  const failing = tokenHarness();
  failing.respond = () => { throw new Error("cluster unavailable"); };
  await failing.load();
  assert.equal(failing.mount.dataset.state, "error");
  assert.match(failing.slots.body.innerHTML, /Access tokens are unavailable: cluster unavailable[\s\S]*data-retry/);
  failing.respond = (path) => failing.overview;
  await failing.press("retry");
  assert.equal(failing.mount.dataset.state, "ready");
  const render = shippedSource("renderSettings");
  assert.ok(render.indexOf("restoreSettingsMounts(keep)") < render.indexOf('if(tab==="integrations")accessTokensMount();'), "the card fills itself after the kept node is back");
  assert.match(shippedSource("integrationsPanel"), /\$\{accessTokensCard\(\)\}\$\{traktCardHtml\(trakt\)\}/);
});

test("media support warning remains prominent for a working encoder with missing required Metal", () => {
  const render = new Function("esc", `${shippedSource("ffmpegSupportWarning")}\nreturn ffmpegSupportWarning;`)(esc);
  const html=render({encoders:{videotoolbox:true},ffmpeg_support:{executable:'/operator/ffmpeg<wrong>',package_problems:[],rows:[
    {label:"Metal HDR tone mapping",required:true,included:false},
    {label:"NVENC",required:false,included:false}
  ]}});
  assert.match(html,/role="alert"/);
  assert.match(html,/FFmpeg lacks required support/);
  assert.match(html,/Metal HDR tone mapping/);
  assert.doesNotMatch(html,/NVENC/);
  assert.match(html,/ffmpeg&lt;wrong&gt;/);
  assert.equal(render({ffmpeg_support:{executable:"ffmpeg",package_problems:[],rows:[{required:true,included:true}]}}),"");
});

test("media support matrix separates build inclusion from untested execution and unrelated hardware", () => {
  const render = new Function("esc", `${shippedSource("ffmpegSupportCard")}\nreturn ffmpegSupportCard;`)(esc);
  const html=render({ffmpeg_support:{executable:"ffmpeg",checked_at:1,package_verified:true,rows:[
    {id:"metal",label:"Metal",applicable:true,required:true,included:true,runtime:"not_tested",missing:[]},
    {id:"nvenc",label:"NVENC",applicable:false,required:false,included:false,runtime:"not_applicable",missing:["h264_nvenc"]}
  ]}});
  assert.match(html,/✓ Included/);
  assert.match(html,/Not tested/);
  assert.match(html,/Other hardware · not required on this node/);
  assert.doesNotMatch(html,/>Passed</);
  assert.doesNotMatch(html,/h264_nvenc/);
});

test("media support warns when a required included device fails execution", () => {
  const render = new Function("esc", `${shippedSource("ffmpegSupportWarning")}\nreturn ffmpegSupportWarning;`)(esc);
  const html=render({ffmpeg_support:{executable:"ffmpeg",package_problems:[],rows:[
    {label:"VideoToolbox",required:true,included:true,runtime:"failed"}
  ]}});
  assert.match(html,/Required media hardware check failed/);
  assert.match(html,/Execution failed for VideoToolbox/);
  assert.doesNotMatch(html,/Install the complete/);
});

function renderTranscoder(sys){
  const helpers=["systemCapabilityHtml","systemGraphicsHtml","systemToneMapDetails","transcoderCard"].map(shippedSource).join("\n");
  return new Function("esc",`${helpers}\nreturn transcoderCard;`)(esc)(sys);
}
test("node transcoder selector hides unsupported backends and explains the unavailable saved choice", () => {
  const html = renderTranscoder({node_id:'rog"node', hwaccel_pref:"nvenc", hwaccel_requested:"qsv", encoder_selected:"NVIDIA NVENC", encoders:{nvenc:true,qsv:false}});
  assert.doesNotMatch(html, /value="qsv"/);
  assert.match(html, /saved backend is unavailable/);
  assert.match(html, /value="auto" selected/);
  assert.match(html, /waiting for this node to restart/);
  assert.match(html, /data-node-id="rog&quot;node"/);
  assert.doesNotMatch(html, / disabled/);
});

test("transcoder preference keeps available hardware independent of synthetic speed results", () => {
  const html = renderTranscoder({node_id:"node",hwaccel_pref:"auto",encoders:{nvenc:true,videotoolbox:true},transcoder_optimization:{report:{results:[
    {backend:"software",fps:480,relative_to_cpu:1},
    {backend:"videotoolbox",fps:120,relative_to_cpu:.25}
  ]}}});
  assert.match(html, /value="auto" selected>Auto/);
  assert.match(html, /value="software">CPU \(software\)/);
  assert.match(html, /value="videotoolbox">Apple VideoToolbox/);
  assert.match(html, /value="nvenc">NVIDIA · NVENC/);
  assert.doesNotMatch(html, /fps|fastest|benchmark on startup/);
});

test("transcoder polling discards a response from before leaving and reentering System", async () => {
  let generation=1, calls=0, resolve;
  const original={node_id:"node",transcoder_optimization:{running:true}};
  const data={sys:original};
  const poll=new Function("settingsCurrent","api","SETTINGS_DATA","document","transcoderCard",`${shippedSource("pollTranscoderOptimization")}\nreturn pollTranscoderOptimization;`)(
    expected=>generation===expected,
    ()=>{calls++;return new Promise(done=>{resolve=done;});},data,
    {getElementById:()=>{throw Error("stale response touched the page");}},()=>"");
  const pending=poll("node",1);
  generation=3; // leave System, then return to a new System render
  resolve({node_id:"node",transcoder_optimization:{running:false}});
  await pending;
  assert.equal(data.sys,original);
  await poll("node",1);
  assert.equal(calls,1,"obsolete timer generations must not fetch");
  assert.doesNotMatch(shippedSource("pollTranscoderOptimization"),/setTimeout|setInterval/);
});

test("Mac processing card preserves enabled choice with unavailable compatibility and keeps readiness in a collapsed Details", () => {
  const render=new Function("setCard","cardHead","togRow","devReq","setCardFoot",
    `${shippedSource("macosVideoProcessingCard")}\nreturn macosVideoProcessingCard;`)(
      value=>value, title=>title, (id,label,note,on)=>`TOG:${id}:${on}`,
      ()=>"unavailable", name=>`SAVE:${name}`);
  const html=render({macos_video_processing_enabled:true},{unavailable:"not observed"});
  assert.match(html,/TOG:pmacosvideo:true/);
  assert.match(html,/SAVE:saveMacosVideoProcessing/);
  assert.match(html,/<details class="setdetails"><summary>Details<\/summary>/);
  assert.doesNotMatch(html,/<details[^>]* open|Leaves Developer when/);
  assert.doesNotMatch(html,/ disabled(?:[=>\s]|$)/);
});

test("Mac processing save writes only the operator choice despite unavailable readiness", async () => {
  const card={outerHTML:""}, button={disabled:false,closest:()=>card}, calls=[];
  const save=new Function("document","api","cacheSettings","macosVideoProcessingCard","DEVELOPER_READINESS","toast",
    `${shippedSource("saveMacosVideoProcessing")}\nreturn saveMacosVideoProcessing;`)(
      {getElementById:id=>id==="pmacosvideo"?{checked:true}:{textContent:""}},
      async(path,options)=>{calls.push({path,options});return {macos_video_processing_enabled:true};},
      value=>value, settings=>`SAVED:${settings.macos_video_processing_enabled}`,
      {unavailable:"runtime unknown"},()=>{});
  await save(button);
  assert.deepEqual(calls,[{path:"/settings",options:{method:"PUT",body:{macos_video_processing_enabled:true}}}]);
  assert.equal(card.outerHTML,"SAVED:true");
});

test("Mac HEVC output remains enabled with unavailable compatibility and is independent of processing", () => {
  const render=new Function("setCard","cardHead","togRow","devReq","setCardFoot",
    `${shippedSource("macosHevcOutputCard")}\nreturn macosHevcOutputCard;`)(
      value=>value, title=>title, (id,label,note,on)=>`TOG:${id}:${on}`,
      ()=>"unavailable", name=>`SAVE:${name}`);
  const html=render({macos_hevc_output_enabled:true,macos_video_processing_enabled:false},{unavailable:"not observed"});
  assert.match(html,/TOG:pmacoshevc:true/);
  assert.match(html,/SAVE:saveMacosHevcOutput/);
  assert.match(html,/<details class="setdetails"><summary>Details<\/summary>/);
  assert.doesNotMatch(html,/<details[^>]* open|Leaves Developer when/);
  assert.doesNotMatch(html,/ disabled(?:[=>\s]|$)/);
});

test("Mac HEVC output save accepts the operator choice without changing processing", async () => {
  const card={outerHTML:""}, button={disabled:false,closest:()=>card}, calls=[];
  const save=new Function("document","api","cacheSettings","macosHevcOutputCard","DEVELOPER_READINESS","toast",
    `${shippedSource("saveMacosHevcOutput")}\nreturn saveMacosHevcOutput;`)(
      {getElementById:id=>id==="pmacoshevc"?{checked:true}:{textContent:""}},
      async(path,options)=>{calls.push({path,options});return {macos_hevc_output_enabled:true,macos_video_processing_enabled:false};},
      value=>value, settings=>`SAVED:${settings.macos_hevc_output_enabled}:${settings.macos_video_processing_enabled}`,
      {unavailable:"runtime unknown"},()=>{});
  await save(button);
  assert.deepEqual(calls,[{path:"/settings",options:{method:"PUT",body:{macos_hevc_output_enabled:true}}}]);
  assert.equal(card.outerHTML,"SAVED:true:false");
});

test("Mac compatibility reprobe never sends or changes the saved switch", async () => {
  const calls=[], button={disabled:false};
  const reprobe=new Function("document","api","applyDeveloperReadiness","toast",
    `${shippedSource("reprobeMacosVideoProcessing")}\nreturn reprobeMacosVideoProcessing;`)(
      {getElementById:()=>({textContent:""})},async(path,options)=>{calls.push([path,options]);return {};},()=>{},()=>{});
  await reprobe(button);
  assert.deepEqual(calls,[["/developer/macos-video-processing/reprobe",{method:"POST",body:{}}],["/developer/readiness",undefined]]);
  assert.equal(button.disabled,false);
});

test("node transcoder save binds the request to the displayed node and preserves the active backend", async () => {
  const status = {textContent:""}, button = {disabled:false};
  const sys = {node_id:"rog",hwaccel_pref:"nvenc"};
  const calls=[];
  const save = new Function("document","api","SETTINGS_DATA","toast", `${shippedSource("saveNodeHwaccel")}\nreturn saveNodeHwaccel;`)(
    {getElementById:id=>id==="node-hwaccel"?{value:"qsv",dataset:{nodeId:"rog"}}:status},
    // The value api() receives, not a parse of it: api() serializes `body`
    // itself. This fake once JSON.parse'd it, which made the test demand the
    // double-encoded string that broke Save and Optimize (2026-10-11).
    async (url,options)=>{calls.push([url,options.body]);return {restart_required:true};},
    {sys},()=>{});
  await save(button);
  assert.deepEqual(calls, [["/system/transcoder",{node_id:"rog",preference:"qsv"}]]);
  assert.equal(sys.hwaccel_pref,"nvenc");
  assert.equal(sys.hwaccel_requested,"qsv");
  assert.match(status.textContent,/Restart this node/);
  assert.equal(button.disabled,false);
});
async function main() {
  // Test registrations continue below this call site; let the script finish
  // loading before deciding which names to run.
  await Promise.resolve();
  const filters = TEST_FILTER ? TEST_FILTER.split("|") : [];
  let matched = 0;
  for (const { name, run } of QUEUE) {
    if (TEST_FILTER && !filters.some((part) => name.includes(part))) continue;
    matched += 1;
    started += 1;
    try { await run(); process.stdout.write(`PASS ${name}\n`); }
    catch (error) { failures += 1; process.stderr.write(`FAIL ${name}\n${error && error.stack}\n`); }
    finished += 1;
  }
  if (TEST_FILTER && matched === 0) {
    process.stderr.write(`No settings tests matched SETTINGS_TEST_FILTER=${TEST_FILTER}\n`);
    failures += 1;
  }
}

// The section registry and the route helpers, as shipped.
function routing(storage, hash) {
  const location = { hash };
  return new Function(
    "location", "localStorage",
    `${shippedConst("SET_GROUPS")}${shippedConst("SET_TABS")}${shippedConst("DEVELOPER_MOVED")}
     ${shippedSource("isSettingsRoute")}
     ${shippedSource("settingsRouteTab")}
     ${shippedSource("settingsTab")}
     ${shippedSource("setSettingsTab")}
     return {SET_GROUPS,SET_TABS,isSettingsRoute,settingsRouteTab,settingsTab,setSettingsTab,location};`,
  )(location, storage);
}
function memoryStorage(initial) {
  const map = new Map(Object.entries(initial || {}));
  return { getItem: (k) => (map.has(k) ? map.get(k) : null), setItem: (k, v) => map.set(k, String(v)), map };
}

test("legacy subtitle setup links route to the unified Subtitles section", () => {
  for (const path of ["developer/enable-subtitle-transcription", "maintenance/enable-subtitle-transcription",
    "developer/enable-subtitle-translation", "playback/enable-subtitle-translation"]) {
    const hash = `#/settings/${path}`;
    const r = routing(memoryStorage(), hash);
    assert.equal(r.settingsRouteTab(hash), "subtitles");
    assert.equal(r.settingsTab(), "subtitles");
  }
});

test("Subtitles owns account preferences and administrator setup", () => {
  const panel = shippedSource("aiSubtitleSettingsPanel");
  assert.match(panel, /subtitle-preferred-language/);
  assert.match(panel, /subtitle-preferred-mode/);
  assert.match(panel, /if\(!ME\?\.is_admin\)return[^;]*personal;/);
  for (const control of ["download", "text", "audio", "when", "who", "readiness"])
    assert.ok(panel.includes(`ai-subtitle-${control}`));
  assert.match(panel, /saveAiSubtitleSettings/);
  for (const rendering of ["developerPanel", "maintenancePanel", "playbackPanel"])
    assert.doesNotMatch(shippedSource(rendering), /subtitle(?:Translation|Transcription)Card\(/);
});

test("old Developer anchors land on the section that now holds the card", () => {
  const expected = {
    "cinema-sharing-settings": "sharing", "jellyfin-compatibility-settings": "integrations",
    "enable-dolby-vision-processing": "playback", "enable-display-target-hdr10": "playback",
    "enable-output-preparation": "playback", "enable-vod-reorder": "playback",
    "settings-https": "system",
  };
  for (const [anchor, tab] of Object.entries(expected)) {
    const hash = `#/settings/developer/${anchor}`;
    const r = routing(memoryStorage(), hash);
    assert.equal(r.settingsRouteTab(hash), tab, `${anchor} routes to ${tab}`);
    assert.equal(r.settingsTab(), tab);
  }
  const r = routing(memoryStorage(), "#/settings/developer");
  assert.equal(r.settingsRouteTab("#/settings/developer"), "developer", "the bare Developer route is still Developer");
  assert.equal(r.settingsRouteTab("#/settings/developer/nothing-moved-here"), "developer", "an unmapped anchor stays on Developer");
  assert.equal(r.settingsRouteTab("#/settings/developer/settings-source-launch"), "developer",
    "Source launch verification left the System page (2026-12-04), so its old anchor no longer points there");
  assert.equal(r.settingsRouteTab("#/settings/remotes"), "remotes");
  assert.deepEqual(r.SET_GROUPS.find(([group]) => group === "Outside")[1].map(([id]) => id), ["integrations", "sharing", "remotes"]);
  assert.deepEqual(r.SET_GROUPS.find(([group]) => group === "Developer")[1], [["developer", "Developer"]]);
});

test("moved cards render in their new panels with the same ids and saves, and no shipped text says when a card leaves Developer", () => {
  const panels = developerPanels();
  const settings = {};
  const readiness = { items: [] };
  const playback = renderComposedPanel("playbackPanel", () => panels.playbackPanel(settings, readiness));
  for (const [id, save] of [["dv-hdr-processing", "saveDolbyVisionHdrProcessing"], ["dv-fel-reencode", "saveDolbyVisionFelReencode"],
    ["dv-display-target", "saveDisplayTargetHdr10"], ["dv-refit-web", "saveDolbyVisionRefit"], ["vod-reorder", "saveVodReorder"]]) {
    assert.match(playback, new RegExp(`TOG:${id}\\|`), `Playback owns ${id}`);
    if (save !== "saveVodReorder") assert.match(playback, new RegExp(`FOOT:${save}`));
  }
  assert.match(playback, /FOOT:saveOutputPreparation/);
  assert.match(playback, /Delete this node's spool/, "F+ curves keep the spool delete");
  const advanced = playback.slice(playback.indexOf("<summary>Advanced server delivery</summary>"));
  assert.match(advanced, /TOG:vod-reorder\|/, "reordered frames sit inside Advanced server delivery");
  assert.doesNotMatch(playback.slice(0, playback.indexOf("<summary>Advanced server delivery</summary>")), /TOG:vod-reorder\|/);
  assert.match(panels.cinemaRemoteCard({ cinema_remote_control: true }, readiness), /cinema-remote-control/);
  const remotes = panels.remotesPanel({ cinema_remote_control: true }, readiness);
  assert.match(remotes, /HEAD:Remotes & devices\|/);
  assert.ok(remotes.includes("FOOT:saveCinemaRemote") && remotes.includes("FOOT:saveCinemaRemoteInvitations") && remotes.includes("LOCALCARDS"),
    "Remotes holds the server switches then the device-local cards");
  assert.match(panels.jellyfinCompatibilityCard({ jellyfin_compatibility_enabled: true }, readiness), /CARDHEAD:Jellyfin client compatibility\|/);
  assert.match(shippedSource("integrationsPanel"), /jellyfinCompatibilityCard\(/);
  const panel = shippedSource("settingsPanel");
  // The sharing switch is the first card of Settings → Sharing itself.
  assert.match(panel, /if\(tab==="sharing"\)\s*return sharingManagementPanel\(d\);/);
  assert.match(panel, /systemPanel\(d\.sys,httpsSettingsMount\(d\.https\)\)/);
  assert.match(shippedConst("SETTINGS_MANIFEST"), /system:\{[^}]*secondary:\[[^\]]*"https"/);
  assert.doesNotMatch(shippedConst("SETTINGS_MANIFEST"), /developer:\{[^}]*https|sourceLaunch/);
  // The graduation text is gone from every shipped surface, not just Developer.
  assert.doesNotMatch(SHIPPED_UI, /Leaves Developer when|devGraduation/);
  const web = path.join(__dirname, "..", "..", "crates", "plurxd", "src", "web");
  const walk = (dir) => fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) =>
    entry.isDirectory() ? walk(path.join(dir, entry.name)) : /\.(js|html|css)$/.test(entry.name) ? [path.join(dir, entry.name)] : []);
  for (const file of walk(web))
    assert.doesNotMatch(fs.readFileSync(file, "utf8"), /Leaves Developer when|devGraduation/, `${path.relative(web, file)} has no graduation text`);
});

test("every section is a route, grouped in the rail's order", () => {
  const r = routing(memoryStorage(), "#/settings/playback");
  assert.deepEqual(r.SET_GROUPS.map(([group]) => group), ["You", "Content", "Playback", "Server", "Outside", "Developer"]);
  assert.deepEqual(r.SET_TABS.map(([id]) => id), [
    "account", "libraries", "metadata", "livetv", "playback", "subtitles", "analysis",
    "maintenance", "users", "system", "cluster", "integrations", "sharing", "remotes", "developer",
  ]);
  const dispatch = {
    account: "plexAccountPanel(d.plexAccount)",
    metadata: "metadataPanel(d.settings,d.developerReadiness)",
    playback: "playbackPanel(d.settings,d.developerReadiness)",
    subtitles: "aiSubtitleSettingsPanel(d.subtitlePreferences,d.aiSubtitles)",
    livetv: "liveTvPanel(d.settings,d.developerReadiness)",
    analysis: "analysisSettingsPanel(d.settings,d.analysis,d.developerReadiness)",
    maintenance: "maintenancePanel(d.settings,d.dvConversions,d.developerReadiness,d.maintenance)",
    users: "usersPanel(d.users,d.settings)",
    system: "systemPanel(d.sys,httpsSettingsMount(d.https))",
    cluster: "clusterPanel(d)",
    sharing: "sharingManagementPanel(d)",
    remotes: "remotesPanel(d.settings,d.developerReadiness)",
    integrations: "integrationsPanel(d.settings,d.trakt)",
    developer: "developerPanel(d.settings,d.developerReadiness)",
  };
  const panel = shippedSource("settingsPanel");
  for (const [id] of r.SET_TABS) {
    assert.equal(r.settingsRouteTab(`#/settings/${id}`), id);
    if (id === "libraries")
      assert.match(panel, /return librariesPanel\(d\.libs,d\.status,d\.settings,d\.dvConversions\)/, "libraries is the fall-through panel");
    else
      assert.ok(panel.includes(`if(tab==="${id}") `) && panel.includes(dispatch[id]),
        `${id} routes to ${dispatch[id]}`);
  }
  // Every routable section must also declare what data it needs. A section
  // that routes and dispatches but has no manifest entry renders
  // "Cannot read properties of undefined (reading 'required')" — the page is
  // reachable from the rail and broken on arrival, and every other assertion
  // in this file still passes. That shipped once.
  const manifest = shippedConst("SETTINGS_MANIFEST");
  for (const [id] of r.SET_TABS) {
    assert.match(manifest, new RegExp(`\\b${id}\\s*:\\s*\\{\\s*required:`),
      `${id} routes but declares no SETTINGS_MANIFEST entry`);
  }
  assert.equal(r.settingsRouteTab("#/settings/nothere"), null, "an unknown section is not a route");
  assert.equal(r.settingsRouteTab("#/settings/"), null);
  assert.equal(r.settingsRouteTab("#/settings/Playback"), null, "routes are lower-case");
});

test("the route names the section; storage is only the landing default", () => {
  const storage = memoryStorage({ plurx_settings_tab: "users" });
  assert.equal(routing(storage, "#/settings/playback").settingsTab(), "playback", "the route wins");
  assert.equal(routing(storage, "#/settings").settingsTab(), "users", "the bare route lands on the last section");
  assert.equal(routing(storage, "#/admin").settingsTab(), "users", "the legacy route lands there too");
  assert.equal(routing(memoryStorage({ plurx_settings_tab: "gone" }), "#/settings").settingsTab(), "libraries",
    "a stale stored section falls back to the first one");
  const throwing = { getItem: () => { throw new Error("private mode"); }, setItem: () => { throw new Error("private mode"); } };
  assert.equal(routing(throwing, "#/settings").settingsTab(), "libraries", "storage failures never break the page");
});

test("switching sections is a navigation, never a repaint around the router", () => {
  const storage = memoryStorage();
  const r = routing(storage, "#/settings/libraries");
  r.setSettingsTab("playback");
  assert.equal(r.location.hash, "#/settings/playback");
  r.setSettingsTab("playback");
  assert.equal(r.location.hash, "#/settings/playback", "the current section is a no-op");
  r.setSettingsTab("bogus");
  assert.equal(r.location.hash, "#/settings/playback", "an unknown section is refused");
  // viewSettings, not setSettingsTab, records the landing default — so that a
  // deep link someone followed also becomes where Settings opens next time.
  assert.equal(storage.map.has("plurx_settings_tab"), false);
  assert.match(shippedSource("viewSettings"), /localStorage\.setItem\("plurx_settings_tab",tab\)/);
});

test("render() keeps the cached aggregate across a section switch and rewrites bare routes", () => {
  const render = shippedSource("render");
  assert.match(render, /const stayingInSettings=isSettingsRoute\(h\)&&isSettingsRoute\(LAST_ROUTE\)/);
  assert.match(render, /LAST_ROUTE=h;/);
  assert.match(render, /viewSettings\(generation,!stayingInSettings\)/);
  assert.match(render, /if\(isSettingsRoute\(h\)&&!settingsRouteTab\(h\)&&ME\.is_admin\)\{\s*h=`#\/settings\/\$\{settingsTab\(\)\}`;\s*try\{ history\.replaceState\(null,"",h\); \}catch\(e\)\{\}/);
  assert.match(SHIPPED_UI, /\nlet LAST_ROUTE=null;\nwindow\.addEventListener\("hashchange",render\);/);
  // Every route comparison in the settings machinery goes through the helper.
  for (const fn of ["settingsCurrent", "renderSettings", "settingsTick", "pagePhaseName"]) {
    assert.match(shippedSource(fn), /isSettingsRoute\(/, `${fn} recognises section routes`);
    assert.doesNotMatch(shippedSource(fn), /"#\/settings"|"#\/admin"/, `${fn} has no literal route`);
  }
});

test("the rail marks the active section, shows counts it already has, and never fetches", () => {
  const rail = new Function(
    "SETTINGS_DATA", "esc", "PlurxClusterPanel", "SERVER", "ME",
    `${shippedConst("SET_GROUPS")}${shippedConst("SET_TABS")}
     ${shippedSource("settingsClusterEnabled")}
     ${shippedSource("settingsTabAside")}
     ${shippedSource("settingsTabsHtml")}
     return settingsTabsHtml;`,
  );
  const data = { libs: [{ kind: "movies" }, { kind: "home" }], users: [{}, {}, {}], settings: { tmdb_configured: false } };
  const html = rail(data, esc, { clusterStateView: () => ({ tone: "good" }) }, {}, { is_admin: true })("users");
  assert.equal((html.match(/class="setgroup"/g) || []).length, 6);
  assert.match(html, /class="settab active" role="link" aria-current="page" onclick="setSettingsTab\('users'\)">Users<span class="setn">3<\/span>/);
  assert.match(html, /onclick="setSettingsTab\('libraries'\)">Libraries<span class="setn">2<\/span>/);
  assert.match(html, /Metadata<span class="setdot"/, "a missing TMDB key with a provider library is flagged before the section is opened");
  assert.doesNotMatch(html, /Cluster<span/, "cluster shows nothing until its data has been read");
  const quiet = rail({ libs: [{ kind: "home" }], settings: { tmdb_configured: false } }, esc, {}, {}, { is_admin: true })("libraries");
  assert.doesNotMatch(quiet, /setdot/, "home and books libraries never want a key");
  assert.doesNotMatch(shippedSource("settingsTabAside"), /api\(/, "the rail spends no request of its own");
  const sqlite = rail({ cluster: { unavailable: true, code: "membership_unavailable" } }, esc, {}, {}, { is_admin: true })("cluster");
  assert.match(sqlite, /Cluster<span class="setn">off<\/span>/);
});

test("a card's Save wakes on a change and sleeps again once saved", () => {
  function element(tag, cls) {
    return { tag, classes: new Set(cls || []), disabled: true, textContent: "", children: [] };
  }
  const save = element("button", ["primary"]), state = element("span", ["setstate"]);
  const card = {
    dataset: {},
    classList: { add: (c) => card.classes.add(c), remove: (c) => card.classes.delete(c), contains: (c) => card.classes.has(c) },
    classes: new Set(["card", "setcard"]),
    querySelector: (sel) => (sel.includes("button") ? save : state),
  };
  card.closest = (sel) => (sel === ".setcard" ? card : null);
  const input = { closest: card.closest };
  const api = new Function(`${shippedSource("markSetCard")}\n${shippedSource("setCardSaved")}\nreturn {markSetCard,setCardSaved};`)();
  api.markSetCard(input);
  assert.equal(card.dataset.revision, "1");
  assert.equal(save.disabled, false);
  assert.equal(state.textContent, "Unsaved changes");
  assert.ok(card.classes.has("dirty"));
  api.setCardSaved(input);
  assert.equal(save.disabled, true);
  assert.equal(state.textContent, "Saved");
  assert.ok(!card.classes.has("dirty"));
  // A browser-local card saves on change; it never advertises unsaved state.
  card.classes.add("local"); save.disabled = true; state.textContent = "";
  api.markSetCard(input);
  assert.equal(save.disabled, true);
  assert.equal(state.textContent, "");
  assert.doesNotThrow(() => api.markSetCard(null));
  assert.doesNotThrow(() => api.setCardSaved(null));
});

test("Playback saves per card, and each card writes only its own fields", () => {
  const writes = {};
  const run = (fn, ids) => new Function(
    "api", "document", "cacheSettings", "toast", "setCardSaved", "SERVER", "SETTINGS", "verifiedDecodeCard", "decodeRecoveryCard", "pgsOverlayCard", "DEVELOPER_READINESS",
    // The newline matters: a shipped function may be followed by a line
    // comment, and `shippedSource` returns everything up to the next
    // declaration. Without it the injected `return` lands inside that comment
    // and the composed source silently returns nothing.
    `${shippedSource(fn)}\nreturn ${fn};`,
  )(
    async (path, opts) => { writes[fn] = { path, body: opts.body }; return {}; },
    { getElementById: (id) => { assert.ok(ids.includes(id), `${fn} reads ${id}`); return { value: "v", checked: true, textContent: "" }; } },
    (v) => v, () => {}, () => {}, {}, {}, () => "", () => "", () => "", null,
  );
  const defaults = ["pal", "perr"];
  // Protocol and quality switching have separate cards. Streaming must not
  // write either field: a card that saves a field it does not show can turn
  // something back on that an operator deliberately turned off.
  const streaming = ["prr", "phr", "phb", "pha", "pvod", "pvws", "pvmb", "pvbg", "serr"];
  const liveRecovery = ["dvlr", "dvlrerr"];
  const developer = ["pcpv1", "dverr"];
  const prepared = ["pqh", "pqherr", "pqhstate"];
  // `vdcard` is read too: this handler replaces its own card rather than
  // re-rendering the panel, because the other Playback cards (Streaming and
  // the rest of Advanced server delivery) stage unsaved edits. The handler's own catch would swallow a missing-id assertion, so
  // the id has to be listed here for the guard to mean anything.
  const verifiedDecode = ["dhqa", "dhqerr", "vdcard"];
  const automaticRecovery = ["adr", "adrerr", "drcard"];
  const pgsOverlay = ["pgsoverlay", "pgsoverlayerr", "pgsoverlaycard"];
  return Promise.all([
    run("savePlaybackDefaults", defaults)({ disabled: false }),
    run("saveStreaming", streaming)({ disabled: false }),
    run("saveLiveHlsRecovery", liveRecovery)({ disabled: false }),
    run("savePlaybackCompatibility", developer)({ disabled: false }),
    run("savePreparedQuality", prepared)({ disabled: false }),
    run("saveVerifiedDecode", verifiedDecode)({ disabled: false }),
    run("saveAutomaticDecoderRecovery", automaticRecovery)({ disabled: false }),
    run("savePgsOverlay", pgsOverlay)({ disabled: false }),
  ]).then(() => {
    assert.deepEqual(Object.keys(writes.savePlaybackDefaults.body).sort(), ["default_audio_lang"]);
    assert.deepEqual(Object.keys(writes.saveStreaming.body).sort(), [
      "hls_ahead_max_secs", "hls_burst_secs", "hls_readrate",
      "stream_readrate", "vod_block_budget_secs", "vod_blocked_get_cap",
      "vod_materialize_budget_secs", "vod_presentation",
      "vod_working_set_bytes",
    ]);
    assert.deepEqual(
      Object.keys(writes.saveLiveHlsRecovery.body),
      ["vod_live_recovery"],
    );
    assert.deepEqual(Object.keys(writes.savePlaybackCompatibility.body).sort(), ["playback_control_protocol_v1"]);
    assert.deepEqual(Object.keys(writes.savePreparedQuality.body), ["prepared_quality_handoff"]);
    // Its own card, its own field. The verified-decode request renames cached
    // transcodes on covered paths, so it must never ride along with a save an
    // operator made for something else.
    assert.deepEqual(Object.keys(writes.saveVerifiedDecode.body).sort(), ["decoder_health_qualified_artifacts"]);
    assert.equal(writes.saveVerifiedDecode.path, "/settings");
    assert.deepEqual(Object.keys(writes.saveAutomaticDecoderRecovery.body).sort(), ["automatic_decoder_recovery"]);
    assert.equal(writes.saveAutomaticDecoderRecovery.path, "/settings");
    assert.deepEqual(writes.savePgsOverlay.body, { pgs_overlay: true });
    assert.equal(writes.savePgsOverlay.path, "/settings");
    assert.equal(writes.savePlaybackDefaults.path, "/settings");
    assert.equal(writes.saveStreaming.path, "/settings");
    assert.equal(writes.savePlaybackCompatibility.path, "/settings");
  });
});

test("PGS overlay saves either choice despite unmet readiness and reports a failed save", async () => {
  const nodes = {
    pgsoverlay: { checked: false },
    pgsoverlayerr: { textContent: "" },
    pgsoverlaycard: { outerHTML: "original" },
  };
  const readiness = { items: [{ id: "pgs_overlay", requirements: [
    { id: "clients_render_overlays", status: "unmet" },
    { id: "overlay_acceptance", status: "unobservable" },
  ] }] };
  const writes = [], cached = [], notices = [];
  let reject = false;
  const save = new Function(
    "document", "api", "cacheSettings", "toast", "setCardSaved", "pgsOverlayCard", "DEVELOPER_READINESS",
    `${shippedSource("savePgsOverlay")}\nreturn savePgsOverlay;`,
  )(
    { getElementById: (id) => { assert.ok(id in nodes); return nodes[id]; } },
    async (path, request) => {
      assert.equal(path, "/settings");
      assert.equal(request.method, "PUT");
      writes.push(request.body);
      if (reject) throw new Error("Setting write refused");
      return { pgs_overlay: request.body.pgs_overlay };
    },
    (value) => { cached.push(value); return value; },
    (message) => notices.push(message),
    () => {},
    (value, evidence) => { assert.equal(evidence, readiness); return `saved:${value.pgs_overlay}`; },
    readiness,
  );
  for (const enabled of [true, false]) {
    nodes.pgsoverlay.checked = enabled;
    await save({ disabled: false });
    assert.deepEqual(writes.at(-1), { pgs_overlay: enabled });
    assert.deepEqual(cached.at(-1), { pgs_overlay: enabled });
    assert.equal(nodes.pgsoverlaycard.outerHTML, `saved:${enabled}`);
    assert.equal(nodes.pgsoverlayerr.textContent, "");
  }
  reject = true;
  nodes.pgsoverlay.checked = true;
  const button = { disabled: false };
  await save(button);
  assert.equal(nodes.pgsoverlayerr.textContent, "Setting write refused");
  assert.equal(button.disabled, false, "a failed save can be retried");
  assert.equal(nodes.pgsoverlaycard.outerHTML, "saved:false", "failure cannot repaint a saved value");
  assert.equal(cached.length, 2, "failure cannot update the settings cache");
  assert.equal(notices.length, 2, "failure cannot report success");
});

test("quality switching renders the server's saved value", async () => {
  const elements = {
    pqh: { checked: true },
    pqherr: { textContent: "" },
    pqhstate: { textContent: "Enabled" },
  };
  let body;
  const save = new Function(
    "api", "document", "cacheSettings", "toast", "setCardSaved",
    `${shippedSource("savePreparedQuality")}\nreturn savePreparedQuality;`,
  )(
    async (_, options) => { body = options.body; return { prepared_quality_handoff: false }; },
    { getElementById: (id) => elements[id] }, (value) => value, () => {}, () => {},
  );
  await save({ disabled: false });
  assert.deepEqual(body, { prepared_quality_handoff: true });
  assert.equal(elements.pqh.checked, false, "the checkbox reflects the returned setting");
  assert.equal(elements.pqhstate.textContent, "Disabled", "the badge agrees with the checkbox");
});

test("an older quality save never overwrites a newer draft", async () => {
  let finish;
  const response = new Promise((resolve) => { finish = resolve; });
  const elements = {
    pqh: { checked: true },
    pqherr: { textContent: "" },
    pqhstate: { textContent: "Unsaved changes" },
  };
  const card = { dataset: { revision: "1" }, isConnected: true };
  const button = { disabled: false, closest: () => card };
  const notices = [];
  let savedCalls = 0, cached;
  const save = new Function(
    "api", "document", "cacheSettings", "toast", "setCardSaved",
    `${shippedSource("savePreparedQuality")}\nreturn savePreparedQuality;`,
  )(
    async () => response,
    { getElementById: (id) => elements[id] },
    (value) => { cached = value; return value; },
    (message) => notices.push(message),
    () => { savedCalls += 1; },
  );

  const pending = save(button);
  elements.pqh.checked = false;
  card.dataset.revision = "2";
  button.disabled = false;
  finish({ prepared_quality_handoff: true });
  assert.equal(await pending, true);

  assert.deepEqual(cached, { prepared_quality_handoff: true }, "the returned server snapshot still refreshes the cache");
  assert.equal(elements.pqh.checked, false, "the later visible draft wins over the older response");
  assert.equal(elements.pqhstate.textContent, "Unsaved changes");
  assert.equal(button.disabled, false, "the newer draft remains saveable");
  assert.equal(savedCalls, 0, "the card is not falsely marked saved");
  assert.deepEqual(notices, ["Earlier quality change saved; newer edit remains unsaved"]);
});

// Twice already — #309, and again when `liveTvDeinterlaceCard` shipped — a new
// card reached `developerPanel` without being composed into the harness below,
// and the whole gate died on a bare `ReferenceError: <name> is not defined`
// thrown from inside an evaluated `new Function`: one opaque failure in place
// of every assertion this file makes about the Developer tab, with the name it
// wanted legible only from a stack trace through two layers of eval.
//
// The composed list stays explicit, because what the panel may compose is the
// thing being pinned. This only makes the third time say what to do about it.
// Deciding statically which of a panel's calls need composing is not reliable
// — a save handler named inside an `onclick` string is text for the DOM, not a
// call this harness makes — so the question is answered where it is exact:
// after the call actually failed.
function renderComposedPanel(panelName, render) {
  try {
    return render();
  } catch (error) {
    const missing = /^(?:\w+ )?(?:ReferenceError: )?([A-Za-z_][\w$]*) is not defined$/
      .exec(error && error.message);
    if (!missing || !shippedDeclares(missing[1])) throw error;
    throw new Error(
      `${panelName} calls ${missing[1]}, which index.html declares and this `
      + `harness does not compose; add shippedSource("${missing[1]}") to the `
      + "list beside the other cards",
      { cause: error },
    );
  }
}
function shippedDeclares(name) {
  return DECLARATIONS.some((kind) => SHIPPED_UI.includes(`${kind}${name}(`));
}

test("Durable retry preserves its UUID after a transport failure and sends an object body", async () => {
  const writes=[],ids=new Map();
  const retry=new Function("ACTIVITY_RETRY_IDS","crypto","api","activityAct",
    `${shippedSource("activityRetryId")}\n${shippedSource("activityJobRetry")}\nreturn activityJobRetry;`)(ids,{randomUUID:()=>"retry-uuid"},
    async(path,options)=>{writes.push({path,...options});if(writes.length===1)throw new Error("response lost");return {outcome:"existing"};},
    async(_id,_label,request)=>{try{return await request();}catch(error){return null;}});
  await retry("job");
  await retry("job");
  assert.deepEqual(writes.map(write=>write.body),[{request_id:"retry-uuid"},{request_id:"retry-uuid"}]);
  assert.equal(writes[0].path,"/cluster/jobs/job/retry");
  assert.equal(ids.size,0);
});

function developerPanels(){
  const composedBody = [
      shippedSource("preparedHandoffEnabled"), shippedSource("liveTvSettingsCard"),
      shippedSource("liveTvEnableCard"), shippedSource("jellyfinCompatibilityCard"),
      "const document={getElementById:()=>null};",
      shippedSource("verifiedDecodeCard"), shippedSource("decodeRecoveryCard"), shippedSource("hevcCopyCard"),
      // #309's sibling problem, twice over: a card or fragment `developerPanel`
      // calls has to be composed here or the panel throws on the name and this
      // whole gate reports one failure instead of checking anything.
      shippedSource("vodReorderCard"),
      shippedSource("dolbyVisionHdrProcessingCard"), shippedSource("dolbyVisionFelReencodeCard"),
      "const DV_REFIT_PLATFORMS=[[\"web\",\"Web\"],[\"apple\",\"Apple\"],[\"android\",\"Android\"],[\"linux\",\"Linux (plurx Player)\"]];",
      shippedSource("dolbyVisionRefitCard"),
      shippedSource("displayTargetHdr10Card"),

      // The main-merge defects build (2026-10-04): complete-output
      // preparation and rolling retention arrived with their Developer cards.
      shippedSource("outputPreparationCard"),


      shippedSource("subtitleTranscriptionCard"),
      shippedSource("subtitleTranslationCard"),
      shippedSource("pgsOverlayCard"),
      shippedSource("subtitleBackfillCard"),
      shippedSource("chapterThumbnailsCard"),
      shippedSource("scrubPreviewsCard"),
      shippedSource("liveTvGuideCard"), shippedSource("liveTvDeinterlaceCard"),
      shippedConst("DEV_READINESS_LABEL"), shippedConst("LIVE_TV_GUIDE_DRAFT"),
      shippedSource("devReadinessRow"), shippedSource("devReadinessPill"),
      shippedSource("devReadinessEvidence"), shippedSource("devReq"),
      shippedSource("devStaticReq"),
      "const PlurxClusterPanel=globalThis.PlurxClusterPanel;",
      shippedSource("clusterSettingRows"), shippedSource("clusterSettingRowsShown"), shippedSource("clusterBackupChecks"), shippedSource("clusterSettingChecks"),
      shippedSource("clusterChecksChip"), shippedSource("clusterChecksMore"), shippedSource("clusterChecksHtml"),
      "let CLUSTER_ROW_OPEN={};", shippedSource("clusterRowOpen"), shippedSource("clusterRow"), shippedSource("clusterBackupVerdict"),
      shippedSource("clusterSettingRow"),
      shippedSource("clusterPlacementEvidenceNow"), shippedSource("clusterPlacementChecks"), shippedSource("clusterFeatureClock"),
      // The fourth time (see above): `clusterBackupCard` shipped with the
      // portable backup and fenced restore and reached `developerPanel`
      // without being composed here, so this whole gate died on its name.
      shippedSource("clusterBackupCard"), shippedSource("publicUrlCard"),
      "let PUBLIC_URL_CHECK=null;", shippedSource("publicUrlState"), shippedSource("publicUrlCheckKey"), shippedSource("publicUrlCheckText"),
      shippedSource("cinemaRemoteCard"), shippedSource("cinemaRemoteInvitationsCard"), "const cinemaRemoteLocalCards=()=>'LOCALCARDS';", shippedSource("remotesPanel"), shippedSource("accessTokensCard"), shippedSource("integrationsPanel"), shippedSource("systemPanel"),

      shippedSource("preparedQualityCard"), shippedSource("dvrCard"),
      // 2026-10-10: the graduated cards are drawn by their own sections.
      shippedSource("preparedHandoffBrowserCard"), shippedSource("clusterSettingsSection"),
      shippedSource("analysisSettingsPanel"),
      // D6 (2026-10-04): the network priors switch sits beside display Auto.

      shippedSource("macosVideoProcessingCard"), shippedSource("macosHevcOutputCard"),
      shippedSource("libraryChannelsSettingsCard"),
      shippedSource("playbackProtocolCard"), shippedSource("liveHlsRecoveryCard"),
      shippedSource("rateControlCard"),
      shippedSource("playbackPanel"), shippedSource("metadataPanel"),
      shippedSource("searchSettingsCard"), shippedSource("presetOpts"),
      "const SERVER={cluster_enabled:true}, RETRY_EVERY=[], ART_EVERY=[], CLEAN_EVERY=[];",
      shippedSource("settingsClusterEnabled"),
      "const hdrDisplayPeakCard=()=>'',openInCard=()=>'',langOpts=()=>'',autoNextOn=()=>true,decodeLimitsSummary=()=>'',keyBackfillHtml=()=>'',togSelect=()=>'',analysisSummaryCard=()=>'';",
      // `directedChangeRows` reads the live player and returns ""
      // when there is none, which is exactly the state a settings page is in.
      shippedSource("directedChangeRows"),
      "const SETTINGS_DATA=null,ME={is_admin:true},PLAYER=null;",
      shippedSource("developerPanel"),
      shippedSource("liveTvPanel"),
      "return {server:SERVER,developerPanel,remotesPanel,integrationsPanel,systemPanel,jellyfinCompatibilityCard,cinemaRemoteCard,cinemaRemoteInvitationsCard,preparedQualityCard,clusterBackupCard,publicUrlCard,liveTvPanel,dvrCard,playbackPanel,metadataPanel,analysisSettingsPanel,clusterSettingsSection};",
    ].join("\n");
  const panels = new Function(
    "setHead", "setCard", "cardHead", "togRow", "setCardFoot", "esc", "window", "Hls",
    "currentCapsDocument",
    composedBody,
  )(
    (title, sub) => `HEAD:${title}|${sub}`,
    (body) => `CARD[${body}]`,
    (title, sub) => `CARDHEAD:${title}|${sub || ""}`,
    // Every argument, because the last two are the switch's state and the
    // handler that makes it do anything — a stub that drops them lets an inert
    // control pass as a working one.
    (id, label, note, checked, attrs) =>
      `TOG:${id}|${label}|${note}|checked=${!!checked}|${attrs || ""}`,
    (fn) => `FOOT:${fn}`,
    esc,
    { location:{href:"https://plurx.example/"}, Hls: { DefaultConfig: { loader: function StockLoader() {} } } },
    { DefaultConfig: { loader: function StockLoader() {} } },
    () => ({ progressive_hevc_sample_entries: ["hvc1"], transports: ["progressive", "hls"] }),
  );
  return panels;
}

test("Developer holds three cards; everything else keeps its saves in its own section", () => {
  // Joined with newlines, never bare interpolation: `shippedSource` here
  // stops at the next `\nfunction `, so a fragment can end inside a trailing
  // `//` comment and swallow whatever follows it.
  const panels = developerPanels();
  const readiness = { items: [{
    id: "prepared_quality_handoff",
    requirements: [
      { id: "server_preparation_is_real", status: "met", evidence: "This build attaches a running worker before announcing it." },
      { id: "client_two_player_handoff", status: "unobservable", evidence: "This node cannot prove a physical first-frame qualification." },
      { id: "fleet_receipt", status: "unobservable", evidence: "The fleet receipt is not visible to this daemon." },
    ],
  }] };
  const settings = {
    playback_control_protocol_v1: true,
    prepared_quality_handoff: true,
    automatic_decoder_recovery: true,
    vod_live_recovery: true,
    pgs_overlay: false,
    live_tv_guide_source: "hdhomerun",
    live_tv_guide_hours: 24,
    dvr_enabled: false,
    dvr_root: "/srv/plurx/recordings",
    dvr_free_floor_gb: 50,
    dvr_tuner_reserve: 1,
    dvr_pad_start_s: 60,
    dvr_pad_end_s: 120,
    dvr_reminder_lead_s: 300,
    dvr_webhook_url: "",
  };
  // Developer is exactly three cards, each a name, one line and a control with
  // its readiness inside a collapsed Details (2026-11-18 cleanup).
  const html = renderComposedPanel("developerPanel", () => panels.developerPanel(settings, readiness));
  assert.ok(html.startsWith("HEAD:Developer"), "the page heading comes first");
  assert.deepEqual([...html.matchAll(/CARDHEAD:([^|]*)\|/g)].map((m) => m[1]),
    ["Mac video processing", "Mac HEVC output", "Unverified HEVC copy"], "Developer renders exactly these three cards");
  assert.equal(html.split("CARD[").length - 1, 3);
  assert.deepEqual([...html.matchAll(/TOG:([\w-]+)\|/g)].map((m) => m[1]), ["pmacosvideo", "pmacoshevc", "hevc-unverified"]);
  assert.ok(html.includes("<details"), "readiness lives in a Details");
  assert.equal((html.match(/<details[^>]*>/g) || []).every((tag) => tag === '<details class="setdetails">'), true,
    "every Details in Developer is collapsed (no open attribute)");
  assert.doesNotMatch(html, /setdestinations|settings-https|settings-source-launch|Diagnostic ZIP reports|Leaves Developer when|devGraduation/);
  assert.doesNotMatch(shippedSource("developerPanel"), /https|sourceLaunch|diagnosticDeveloperCard|devGraduation|<nav/i);
  assert.equal(panels.developerPanel.length, 2, "developerPanel takes (settings, readiness) only");
  // Graduated 2026-10-10 (Paul: "clean up developer settings"). Each switch
  // left with its Save, its saved value and its advisory rows; Developer no
  // longer draws any of them, and none of the automatic no-switch cards.
  for (const id of ["lt-enable", "dev-live-tv-enable", "ltdeint", "pqh", "pdp", "pgsoverlay", "subsrc", "subcluster", "subbackfill",
    "cluster-placement-enabled", "cluster-takeover-enabled", "bounded-catalogue-reads", "cluster-clock-enforced"])
    assert.ok(!html.includes(`TOG:${id}|`), `Developer no longer owns ${id}`);
  assert.doesNotMatch(html, /Seek scratch accounting|Parallel playback subtitle ranges|Portable cluster backup|backup-destination|Live TV deinterlace cadence|CARDHEAD:Enable Live TV|Quality switching|Second player in this browser/);
  assert.doesNotMatch(shippedSource("developerPanel"),
    /liveTvEnableCard|liveTvDeinterlaceCard|clusterPlacementCard|boundedCatalogueCard|clusterClockCard|clusterBackupCard|preparedQualityCard|pgsOverlayCard|subtitle(StoredSources|ClusterSources|Backfill|PlaybackRanges)Card|seekScratchReservationsCard/,
    "no graduated card is drawn twice");
  for (const gone of ["seekScratchReservationsCard", "subtitlePlaybackRangesCard"])
    assert.equal(shippedDeclares(gone), false, `${gone} had no switch and was removed outright`);
  // The clock guard is an operator switch, off by default, whose readiness
  // rows are advisory: no hard gate in code. It lives in Cluster now, on one
  // list with the other cluster-wide switches and one Save for all of them.
  const clusterHtml = panels.clusterSettingsSection({ settings, developerReadiness: readiness });
  assert.match(clusterHtml, /<input type="checkbox" id="cluster-clock-enforced" aria-label="Enforce clock guard">/, "enforcement is off by default");
  assert.match(clusterHtml, /Requirements are advisory and never prevent saving, in either direction/);
  assert.doesNotMatch(clusterHtml, /Leaves Developer when/, "a graduated card no longer waits on anything");
  assert.match(
    panels.clusterSettingsSection({ settings: { ...settings, cluster_clock_guard_enforced: true }, developerReadiness: readiness }),
    /<input type="checkbox" id="cluster-clock-enforced" checked aria-label="Enforce clock guard">/,
  );
  for (const id of ["cluster-placement-enabled", "cluster-takeover-enabled", "bounded-catalogue-reads", "subcluster"])
    assert.match(clusterHtml, new RegExp(`<input type="checkbox" id="${id}"`), `Cluster owns ${id}`);
  assert.equal((clusterHtml.match(/FOOT:/g) || []).length, 1, "one Save for the whole list");
  assert.match(clusterHtml, /FOOT:saveClusterSettings/);
  // Readiness is advice: whatever it says, no switch and no Save is disabled.
  assert.doesNotMatch(clusterHtml, /\bdisabled\b/);
  const backup = panels.clusterBackupCard(settings, readiness);
  // The ids and states the kept-mount list carries across a repaint.
  assert.match(clusterHtml, /id="cluster-settings" data-state="ready"/);
  assert.match(backup, /id="cluster-backup" data-state="ready"/);
  assert.match(backup, /id="backup-destination"/);
  assert.match(backup, /FOOT:saveClusterBackup/);
  assert.doesNotMatch(backup, /\bdisabled\b/);
  assert.match(panels.clusterBackupCard(undefined, readiness), /id="cluster-backup" data-state="loading"/);
  assert.match(panels.clusterSettingsSection({}), /id="cluster-settings"[\s\S]*Loading cluster settings/,
    "the board never waits for /settings: the cards fill their mount when it lands");
  // Moved cards keep their ids, saves and advisory readiness in their new panel.
  const playbackHtml = panels.playbackPanel({ ...settings, vod_output_preparation: "off" }, readiness);
  const preparation = /Complete-output preparation[\s\S]*?(?=CARDHEAD:|<details class="setdetails"><summary>Advanced|$)/.exec(playbackHtml);
  assert.ok(preparation, "Playback shows the complete-output preparation card");
  assert.match(preparation[0], /<option value="off" selected>/, "preparation is off by default");
  assert.match(preparation[0], /FOOT:saveOutputPreparation/);
  assert.match(
    panels.playbackPanel({ ...settings, vod_output_preparation: "copy_and_encoded" }, readiness),
    /<option value="copy_and_encoded" selected>/,
  );
  assert.doesNotMatch(playbackHtml, /Leaves Developer when/);
  for (const gone of ["autoQualityCard", "displayAwareAutoCard", "networkPriorsCard", "rollingRetentionCard", "contentEncodingCard",
    "sdrMasterCodecsCard", "diagnosticDeveloperCard", "indexingWhileServingCard", "appliedViewCard", "createPlanCard",
    "processedDvUpgradeCard", "devGraduation", "saveAutoQuality", "saveDisplayAwareAuto", "saveNetworkPriors",
    "saveRollingRetention", "saveContentEncoding", "saveSdrMasterCodecs"])
    assert.equal(shippedDeclares(gone), false, `${gone} was removed: its feature is always on`);
  const unverified = panels.developerPanel({...settings, hevc_unverified_copy:true,
    vod_index_mins:15}, readiness);
  assert.match(unverified, /TOG:hevc-unverified\|[^|]*\|[^|]*\|checked=true\|/);
  assert.match(unverified, /FOOT:saveHevcCopy/);
  assert.doesNotMatch(unverified, /Leaves Developer when/);
  const liveTv = panels.liveTvPanel(settings, readiness);
  assert.match(liveTv, /TOG:lt-enable\|/);
  assert.match(liveTv, /FOOT:saveLiveTvEnable/);
  assert.match(liveTv, /Readiness observations never disable the control/);
  assert.match(liveTv, /TOG:lt-enable\|[\s\S]*HDHomeRun Live TV[\s\S]*id="ltdeint"[\s\S]*Programme guide/, "the switch first, then tuner, cadence and guide");
  assert.match(liveTv, /FOOT:saveLiveTvDeinterlace/);
  assert.doesNotMatch(liveTv, /Leaves Developer when|settings\/developer/);
  // Graduated 2026-09-28 at Paul's word: chapter thumbnails and both decoder
  // controls are permanent Playback settings now, each with its own Save.
  // Absent from the settings document is on: chapter thumbnails default on.
  const graduatedPlayback = panels.playbackPanel(settings, readiness);
  assert.match(graduatedPlayback, /TOG:chthumb\|[^|]*\|[^|]*\|checked=true/);
  assert.match(graduatedPlayback, /FOOT:saveChapterThumbnails/);
  assert.match(
    panels.playbackPanel({ ...settings, chapter_thumbnails: false }, readiness),
    /TOG:chthumb\|[^|]*\|[^|]*\|checked=false/,
  );
  assert.match(graduatedPlayback, /TOG:scrubprev\|[^|]*\|[^|]*\|checked=true/);
  assert.match(graduatedPlayback, /FOOT:saveScrubPreviews/);
  assert.match(
    panels.playbackPanel({ ...settings, scrub_previews: false }, readiness),
    /TOG:scrubprev\|[^|]*\|[^|]*\|checked=false/,
  );
  // The decoder controls sit inside Advanced server delivery: they change how
  // the server transcodes, not what a viewer picks.
  const advanced = graduatedPlayback.slice(graduatedPlayback.indexOf("<summary>Advanced server delivery</summary>"));
  for (const id of ["dhqa", "adr"])
    assert.match(advanced, new RegExp(`TOG:${id}\\|`), `Advanced server delivery owns ${id}`);
  assert.doesNotMatch(graduatedPlayback.slice(0, graduatedPlayback.indexOf("<summary>Advanced server delivery</summary>")), /TOG:(dhqa|adr)\|/);
  for (const id of ["chthumb", "dhqa", "adr"])
    assert.ok(!html.includes(`TOG:${id}|`), `Developer no longer owns ${id}`);
  assert.doesNotMatch(html, /Decoder experiments|Chapter thumbnails|Verified decode artifacts|Automatic decode recovery/);
  assert.match(graduatedPlayback, /TOG:pgsoverlay\|[^|]*\|[^|]*\|checked=false/);
  assert.match(graduatedPlayback, /FOOT:savePgsOverlay/);
  assert.match(panels.playbackPanel({ ...settings, pgs_overlay: true }, readiness),
    /TOG:pgsoverlay\|[^|]*\|[^|]*\|checked=true/);
  assert.match(graduatedPlayback, /TOG:pqh\|[^|]*\|[^|]*\|checked=true/);
  assert.match(graduatedPlayback, /FOOT:savePreparedQuality/);
  assert.doesNotMatch(graduatedPlayback, /AI captions|Set up speech captions/);
  assert.doesNotMatch(graduatedPlayback, /Leaves Developer when|pill warn">experimental/);
  // Neither the unseen schema report nor an unmet queue reading may remove
  // the switch or force a saved cluster/backfill choice off.
  const unmet = {items:[
    {id:"subtitle_cluster_sources",requirements:[{id:"reachable_peer",status:"unmet",evidence:"No peer answered."}]},
    {id:"subtitle_backfill",requirements:[{id:"backfill_lease",status:"unobservable",evidence:"No holder between passes."}]},
  ]};
  const optedInSettings = {...settings,subtitle_cluster_sources:true,subtitle_backfill:true};
  const optedIn = panels.clusterSettingsSection({ settings: optedInSettings, developerReadiness: unmet })
    + panels.analysisSettingsPanel(optedInSettings, null, unmet);
  assert.match(optedIn, /<input type="checkbox" id="subcluster" checked aria-label="Shared subtitle tracks">/);
  // The chip counts only what was reported, and the server's evidence is
  // shown verbatim beside the requirement it belongs to.
  assert.match(optedIn, /data-clchip="subcluster"[^>]*><span class="clchip warn">0 of 1 checks<\/span>/);
  assert.match(optedIn, /<b>A media peer is reachable<\/b> <span>— No peer answered\.<\/span>/);
  assert.match(optedIn, /TOG:subbackfill\|[^|]*\|[^|]*\|checked=true/);
  assert.match(optedIn, /FOOT:saveSubtitleBackfill/);
  assert.match(optedIn, /No peer answered\./);
  assert.match(optedIn, /No holder between passes\./);
  for (const id of ["backfill_lease","backfill_enqueued","backfill_remaining","backfill_bytes"])
    assert.match(optedIn,new RegExp(`data-devstat="subtitle_backfill:${id}"`));
  assert.doesNotMatch(html, /HDHomeRun Live TV|CARDHEAD:Programme guide/);
  // Graduated 2026-09-28: durable cluster work is deployed and its plan has no
  // fleet receipt to wait for. Its two switches were copies of the permanent
  // ones in Analysis and Maintenance, and the storage-domain editor moved to
  // Libraries beside the roots it names.
  assert.doesNotMatch(html, /Durable cluster work|Shared storage budgets|storageDomains/);
  assert.match(shippedSource("librariesPanel"), /\$\{storageDomainsCard\(\)\}/, "Libraries owns the storage-domain editor");
  assert.doesNotMatch(shippedSource("analysisSettingsPanel"), /togRow\("an-enabled"/, "Activity's pause is the only analysis control");
  assert.match(shippedSource("maintenanceBody"), /"cache_produce_mins"/, "Maintenance keeps the pre-transcoding cadence");
  for (const id of ["pcpv1", "dvlr", "dvrenabled", "lcenabled", "lcsubjectenabled", "ca-enabled", "dvwin", "durable-analysis", "durable-pretranscode"])
    assert.ok(!html.includes(`TOG:${id}|`), `Developer no longer owns ${id}`);
  assert.doesNotMatch(html, /Playback surface contract|Web HLS startup recovery|HEVC sample-entry admission|Source probe compatibility|Search and classification|id="ui-enable"/);
  const playback = panels.playbackPanel(settings, readiness);
  assert.doesNotMatch(playback, /TOG:pabr\|/, "Auto quality belongs to Developer");
  for (const id of ["pcpv1", "dvlr"])
    assert.match(playback, new RegExp(`TOG:${id}\\|[^|]*\\|[^|]*\\|checked=true`));
  assert.match(playback, /FOOT:savePlaybackCompatibility/);
  assert.match(playback, /FOOT:saveLiveHlsRecovery/);
  assert.match(playback, /Advanced server delivery/);
  assert.match(panels.metadataPanel(settings, readiness), /onclick="showSearchSettings\(\)"/);
  assert.match(playback, /This saved switch is authoritative; readiness is advisory and never overrides your choice/);
  // The switch has to be wired to something. A control that renders and does
  // nothing is worse than no control: it reports a capability to the operator
  // that the server never hears about.
  assert.match(playback, /TOG:pdp\|[^|]*\|[^|]*\|checked=true\|onchange="setPreparedHandoff\(this\.checked\)"/,
    "the prepared-handoff switch reflects the stored state and sets it");
  assert.match(playback, /Automatic decode recovery/);
  assert.match(playback, /TOG:adr\|[^|]*\|[^|]*\|checked=true/);
  assert.match(playback, /FOOT:saveAutomaticDecoderRecovery/);
  assert.match(playback, /FOOT:saveVerifiedDecode/);
  assert.match(playback, /missing measurements or retained contracts never turn it back off/);
  assert.match(playback, /reopen loop/);
  assert.match(playback, /One recovery per playback, and it is never given back/);
  assert.match(playback, /best-effort selected-stream diagnostics/);
    const quality = panels.preparedQualityCard(settings, readiness);
  assert.match(quality, /TOG:pqh\|[^|]*\|[^|]*\|checked=true/);
  assert.match(quality, /FOOT:savePreparedQuality/);
  assert.match(quality, /Throughput measurement[\s\S]*?>supported<\/span>/);
  assert.match(quality, /not proof that a particular session/);
  assert.match(quality, /Missing qualification does not disable/);
  assert.doesNotMatch(quality, /TOG:pcpv1|TOG:pdp| disabled/);
  assert.equal((quality.match(/>not observable<\/span>/g) || []).length, 2);
  const off = panels.preparedQualityCard({...settings,
    playback_control_protocol_v1: false, prepared_quality_handoff: false}, readiness);
  assert.match(off, /TOG:pqh\|[^|]*\|[^|]*\|checked=false/);
  assert.match(off, /Control protocol<\/strong>[\s\S]*?<span class="pill warn">not met<\/span>/);
  const cluster = panels.clusterSettingsSection({ settings, developerReadiness: readiness });
  const transport = cluster.slice(cluster.indexOf('data-clchip="cluster-transport-recovery"'));
  assert.match(transport, /no enable switch is required/i);
  assert.match(transport, /keep a ready voter majority/i);
  assert.match(transport, /\/cluster\/transport\/sqlite/);
  assert.match(transport, /twenty learner plus twenty voter recovery cycles/);
  assert.match(cluster, /Transport recovery<\/span>[\s\S]*?<span class="clauto">always on<\/span>/);
  assert.doesNotMatch(cluster, /<input[^>]*id="cluster-transport-recovery"/);
  // Recording: one authoritative switch, the engine's settings beside it, and
  // readiness that is advice. A red row must never reach the control.
  const dvr = panels.dvrCard(settings, readiness);
  assert.match(dvr, /TOG:dvrenabled\|[^|]*\|[^|]*\|checked=false\|/);
  assert.doesNotMatch(dvr, / disabled/, "no readiness result may disable the switch");
  assert.match(dvr, /FOOT:saveDvrSettings/);
  for (const id of ["dvrroot", "dvrfloor", "dvrreserve", "dvrpadstart", "dvrpadend", "dvrlead", "dvrwebhook"])
    assert.ok(dvr.includes(`id="${id}"`), `the recording card carries ${id}`);
  // Five rows without a webhook, six with one: the webhook row only exists
  // when there is a URL for it to have an opinion about.
  for (const id of ["dvr_root_writable", "dvr_free_space", "guide_horizon", "tuner_reserve", "every_node_mounts_root"])
    assert.ok(dvr.includes(`data-devstat="dvr:${id}"`), `the recording card reports ${id}`);
  assert.doesNotMatch(dvr, /data-devstat="dvr:webhook_url_approved"/);
  assert.match(panels.dvrCard({...settings, dvr_webhook_url: "https://example.invalid/hook"}, readiness),
    /data-devstat="dvr:webhook_url_approved"/);
  assert.match(dvr, /may turn recording on over any amount of red/);
  // The DVR tuple is its own transaction boundary. A save that carried a
  // Live TV field with it would be refused by the server with a 400.
  const save = shippedSource("saveDvrSettings");
  assert.doesNotMatch(save, /live_tv_/, "dvr_* settings are saved on their own");
  assert.match(save, /dvr_enabled:/);
  assert.match(save, /dvr_webhook_url:/);

  const live = panels.liveTvPanel(settings, readiness);
  assert.match(live, /TOG:dvrenabled\|/);
  assert.match(live, /TOG:lcenabled\|/);
  assert.match(live, /TOG:lcsubjectenabled\|/);
  assert.match(live, /FOOT:saveDvrSettings/);
  assert.match(live, /FOOT:saveLibraryChannelsSettings/);
  assert.match(live, /HDHomeRun Live TV/);
  assert.match(live, /tuner itself belongs to the cluster/);
  assert.doesNotMatch(live, /Developer → Enable Live TV/);
  assert.doesNotMatch(live, /ltowner|ltfenced|setLiveTvEnabled/);
  assert.match(live, /Programme guide/);
  assert.match(live, /Saved-configuration evidence/);
  assert.match(live, /api\.hdhomerun\.com/);
  assert.match(live, /never stores, logs or relays that credential/);
  assert.match(live, /FOOT:saveLiveTvGuide/);
});

test("unmet readiness cannot refuse the saved cluster or backfill switches", async () => {
  const writes=[];
  const ids=["cluster-placement-enabled","cluster-takeover-enabled","bounded-catalogue-reads","cluster-clock-enforced","subcluster","present-nodes"];
  const nodes=new Map([
    ...ids.map((id,index)=>[id,{checked:index%2===0}]), ["subbackfill",{checked:true}],
    ["cluster-settings-error",{textContent:""}], ["subbackfillerr",{textContent:""}],
    ["cluster-settings",{outerHTML:"",dataset:{revision:"1"}}], ["subbackfillcard",{outerHTML:""}],
  ]);
  const document={getElementById:id=>nodes.get(id)};
  const api=async (_path,request)=>{writes.push(request.body);return request.body;};
  const redrawn=[];
  const save=new Function("document","api","redrawn",
    `const SERVER={cluster_enabled:true},SETTINGS_DATA={};
     const refreshPublicUrlState=s=>redrawn.push(s.cluster_present_nodes);
     ${shippedSource("settingsClusterEnabled")}
     ${shippedSource("clusterSettingRowsShown")}
     const DEVELOPER_READINESS={items:[{id:"subtitle_cluster_sources",requirements:[{id:"reachable_peer",status:"unmet"}]},
       {id:"cluster_clock",requirements:[{id:"coverage",status:"unmet"}]}]};
     const cacheSettings=value=>value,toast=()=>{},setCardSaved=()=>{};
     const clusterSettingsSection=d=>\`cluster: \${JSON.stringify(d.settings)}\`;
     const subtitleBackfillCard=s=>\`backfill: \${s.subtitle_backfill}\`;
     ${shippedSource("clusterSettingRows")}
     ${shippedSource("saveClusterSettings")}
     ${shippedSource("saveSubtitleBackfill")}
     return {saveClusterSettings,saveSubtitleBackfill};`,
  )(document,api,redrawn);
  const button={disabled:false};
  await save.saveClusterSettings(button);
  await save.saveSubtitleBackfill(null);
  // One PUT carrying every key on the list, exactly as the switches stand —
  // an unmet requirement never changes what is sent.
  const cluster={cluster_media_pool_enabled:true,cluster_session_takeover_enabled:false,bounded_replica_reads:true,
    cluster_clock_guard_enforced:false,subtitle_cluster_sources:true,cluster_present_nodes:false};
  assert.deepEqual(writes,[cluster,{subtitle_backfill:true}]);
  assert.equal(nodes.get("cluster-settings").outerHTML,`cluster: ${JSON.stringify(cluster)}`);
  assert.deepEqual(redrawn,[false],"the Public address card hears whether nodes are shown");
  assert.equal(nodes.get("subbackfillcard").outerHTML,"backfill: true");
  assert.equal(nodes.get("cluster-settings-error").textContent,"");
  assert.equal(nodes.get("subbackfillerr").textContent,"");
  // A switch changed while the PUT is in flight was not sent, so the card is
  // not replaced by the answer and its Save stays available.
  const card=nodes.get("cluster-settings"); card.outerHTML="live";
  const saving=save.saveClusterSettings(button); card.dataset.revision="2"; await saving;
  assert.equal(card.outerHTML,"live");
  assert.equal(button.disabled,false);
});

test("server guidance sends disabled Live TV features to their current settings", () => {
  const sourceRoot = path.resolve(__dirname, "../../crates/plurxd-http/src");
  for (const file of ["http/dvr.rs", "http/library_channels.rs", "http/channel_subjects.rs"]) {
    const source = fs.readFileSync(path.join(sourceRoot, file), "utf8");
    assert.match(source, /Settings → Live TV/, `${file} names the current destination`);
    assert.doesNotMatch(source, /Settings → Developer|Developer settings|use Developer recovery|Run the Developer readiness check/,
      `${file} must not send an operator to the retired destination`);
  }
  for (const file of ["http/live_tv.rs", "../../plurxd-media-core/src/live_tv.rs"]) {
    const source = fs.readFileSync(path.join(sourceRoot, file), "utf8");
    assert.match(source, /Live TV is disabled[^"\n]*Settings → Live TV/,
      `${file} sends enablement to the Live TV section, where the switch lives`);
    assert.doesNotMatch(source, /Live TV is disabled[^"\n]*Settings → Developer/,
      `${file} must not send an operator to the retired destination`);
  }
});

test("late readiness success and failure update evidence without repainting moved settings", () => {
  const updates=[], chips=[], checks=[];
  const patch = new Function("applyDeveloperReadiness", "esc", "patchClusterReadiness", "patchMaintenanceChecks", `
    ${shippedConst("SETTINGS_MANIFEST")}
    ${shippedSource("patchSettingsSecondary")}
    ${shippedSource("patchSettingsSecondaryError")}
    return {ok:patchSettingsSecondary,fail:patchSettingsSecondaryError};
  `)(value=>updates.push(value),esc,value=>chips.push(value),value=>checks.push(value));
  // No document or renderSettings stub: touching the surrounding panel would
  // throw instead of silently losing an edit when the diagnostics arrive.
  for(const tab of ["metadata","playback","livetv","analysis","maintenance","developer","cluster"]){
    const evidence={items:[]};
    patch.ok(tab,"developerReadiness",evidence);
    assert.equal(updates.at(-1),evidence);
    patch.fail(tab,"developerReadiness",new Error("offline"));
    assert.deepEqual(updates.at(-1),{unavailable:"offline"});
  }
  assert.equal(updates.length,14);
  // Cluster's chips are redrawn in place from the same documents, and only
  // Cluster's.
  assert.deepEqual(chips,[updates[12],updates[13]]);
  // Maintenance's check tables, likewise, and only Maintenance's.
  assert.deepEqual(checks,[updates[8],updates[9]]);
});

test("Cluster's settings cards fill their own mount when /settings lands, and say so when it cannot", () => {
  const card=(state,dirty)=>({outerHTML:"",dataset:{state},classList:{contains:name=>name==="dirty"&&dirty}});
  const mounts={"cluster-settings":card("loading",false),"cluster-backup":card("loading",false),"public-url-card":card("loading",false)}, revealed=[];
  const patch=new Function("applyDeveloperReadiness","esc","document","clusterSettingsSection","clusterBackupCard","publicUrlCard","clusterSettingsUnavailable","revealSettingsAnchor","SETTINGS_DATA","DEVELOPER_READINESS",`
    const refreshPublicUrlState=()=>{};
    ${shippedConst("SETTINGS_MANIFEST")}
    ${shippedSource("patchSettingsSecondary")}
    ${shippedSource("patchSettingsSecondaryError")}
    return {ok:patchSettingsSecondary,fail:patchSettingsSecondaryError};
  `)(()=>{},esc,{getElementById:id=>mounts[id]||null},d=>`cards:${d.settings.x}`,s=>`backup:${s.x}`,s=>`address:${s.x}`,
    (message,id)=>`unavailable:${id||"cluster-settings"}:${message}`,tab=>revealed.push(tab),{settings:{x:1}},null);
  // No renderSettings: the page above is interactive while this lands, and
  // repainting it would close an open drawer or an election dialog.
  patch.ok("cluster","settings",{x:1});
  assert.equal(mounts["cluster-settings"].outerHTML,"cards:1");
  assert.equal(mounts["cluster-backup"].outerHTML,"backup:1");
  assert.equal(mounts["public-url-card"].outerHTML,"address:1");
  assert.deepEqual(revealed,["cluster"],"a link that named a card in here lands on it once it exists");
  // A same-section reload (Refresh) carries a card with an unsaved edit across
  // as the live node; the cached settings landing behind it never redraw it.
  mounts["cluster-settings"]=card("ready",true); mounts["cluster-backup"]=card("ready",false); mounts["public-url-card"]=card("ready",true);
  patch.ok("cluster","settings",{x:1});
  assert.equal(mounts["cluster-settings"].outerHTML,"", "an unsaved edit survives the settings read");
  assert.equal(mounts["cluster-backup"].outerHTML,"backup:1", "a clean card takes the fresh values");
  assert.equal(mounts["public-url-card"].outerHTML,"", "an unsaved address survives the settings read");
  mounts["cluster-settings"]=card("loading",false); mounts["cluster-backup"]=card("loading",false);
  patch.fail("cluster","settings",new Error("offline <now>"));
  assert.equal(mounts["cluster-settings"].outerHTML,"unavailable:cluster-settings:offline &lt;now&gt;");
  assert.equal(mounts["cluster-backup"].outerHTML,"unavailable:cluster-backup:offline &lt;now&gt;");
  assert.equal(mounts["public-url-card"].outerHTML,"unavailable:public-url-card:offline &lt;now&gt;");
  const unavailable=new Function(`${shippedSource("clusterSettingsUnavailable")} return clusterSettingsUnavailable;`)()("offline");
  assert.match(unavailable,/data-state="error"/);
  assert.match(unavailable,/onclick="retryClusterSettings\(this\)"/,"the section retries its own read, not the page's");
  // Another tab's settings read never reaches the cluster mount.
  mounts["cluster-settings"]=card("loading",false); mounts["cluster-settings"].outerHTML="untouched";
  patch.ok("playback","settings",{x:2});
  assert.equal(mounts["cluster-settings"].outerHTML,"untouched");
});

test("a section repaint carries kept settings cards across as live nodes", () => {
  // The cluster board repaints the whole section on status changes and
  // roster refreshes; the analysis summary does after its Save. A settings
  // card on the same page must come through with its unsaved edit, its
  // enabled Save, open disclosures and focus — so the node itself is kept.
  const make=(id,state)=>{
    const node={id,dataset:state?{state}:{},isConnected:true,contains:other=>other===node||other===node.child,replaced:null};
    node.child={isConnected:true,focused:0,focus(options){this.focused+=1;this.options=options;}};
    node.replaceWith=other=>{node.replaced=other;};
    return node;
  };
  let dom={}, active=null;
  const document={getElementById:id=>dom[id]||null,get activeElement(){return active;}};
  const keep=new Function("document",`${shippedConst("SETTINGS_KEPT_MOUNTS")}
    ${shippedSource("captureSettingsMounts")}
    ${shippedSource("restoreSettingsMounts")}
    return {capture:captureSettingsMounts,restore:restoreSettingsMounts};`)(document);
  const editing=make("cluster-settings","ready"); dom={"cluster-settings":editing}; active=editing.child;
  const captured=keep.capture("cluster");
  assert.deepEqual(captured.nodes,[editing]);
  const repainted=make("cluster-settings","ready"); dom={"cluster-settings":repainted};
  keep.restore(captured);
  assert.equal(repainted.replaced,editing,"the repaint's copy is replaced by the node being edited");
  assert.equal(editing.child.focused,1,"focus goes back where it was");
  assert.deepEqual(editing.child.options,{preventScroll:true},"and the page stays where the reader scrolled it");
  // Waiting for /settings is never kept over the cards themselves…
  dom={"cluster-settings":make("cluster-settings","loading")};
  assert.deepEqual(keep.capture("cluster").nodes,[]);
  // …and an error stays until the data arrives, then gives way to it.
  const failed=make("cluster-settings","error"); dom={"cluster-settings":failed};
  const errorKeep=keep.capture("cluster");
  const stillLoading=make("cluster-settings","loading"); dom={"cluster-settings":stillLoading};
  keep.restore(errorKeep); assert.equal(stillLoading.replaced,failed);
  const arrived=make("cluster-settings","ready"); dom={"cluster-settings":arrived};
  keep.restore(errorKeep); assert.equal(arrived.replaced,null);
  // The Backup card shares the page and its repaints, and is kept the same
  // way: an unsaved destination survives a status repaint like a switch does.
  const settingsCard=make("cluster-settings","ready"), backupCard=make("cluster-backup","ready");
  dom={"cluster-settings":settingsCard,"cluster-backup":backupCard}; active=backupCard.child;
  const both=keep.capture("cluster");
  assert.deepEqual(both.nodes,[settingsCard,backupCard]);
  const freshSettings=make("cluster-settings","ready"), freshBackup=make("cluster-backup","ready");
  dom={"cluster-settings":freshSettings,"cluster-backup":freshBackup};
  keep.restore(both);
  assert.equal(freshSettings.replaced,settingsCard);
  assert.equal(freshBackup.replaced,backupCard);
  assert.equal(backupCard.child.focused,1);
  // The log card is kept too, so a filter, a height and the full window outlast
  // a status change — and moving the node must not lose the reader's place.
  const logCard=make("cluster-log"), logBox={scrollTop:120};
  logCard.querySelectorAll=selector=>selector==="[data-keep-scroll]"?[logBox]:[];
  dom={"cluster-log":logCard}; active=null;
  const logKeep=keep.capture("cluster"), freshLog=make("cluster-log");
  freshLog.replaceWith=other=>{freshLog.replaced=other;logBox.scrollTop=0;};
  dom={"cluster-log":freshLog};
  keep.restore(logKeep);
  assert.equal(freshLog.replaced,logCard);
  assert.equal(logBox.scrollTop,120);
  // Analysis keeps the backfill card across its own panel's Save.
  const backfill=make("subbackfillcard"); dom={subbackfillcard:backfill}; active=null;
  assert.deepEqual(keep.capture("analysis").nodes,[backfill]);
  const setup=make("subtitle-preferences"); setup.savedEnabled=false; setup.unsavedLanguage="sv";
  dom={"subtitle-preferences":setup}; active=setup.child;
  const setupKeep=keep.capture("subtitles");
  const setupReplacement=make("subtitle-preferences"); dom={"subtitle-preferences":setupReplacement};
  keep.restore(setupKeep);
  assert.equal(setupReplacement.replaced,setup,"Subtitles keeps the account settings and in-progress edits");
  assert.equal(setupReplacement.replaced.savedEnabled,false);
  assert.equal(setupReplacement.replaced.unsavedLanguage,"sv");
  assert.equal(setup.child.focused,1);

  const translation=make("ai-subtitle-settings");
  translation.savedEnabled=false;translation.draft={enabled:true,profile:"saved-model-choice",language:"de"};
  dom={"ai-subtitle-settings":translation};active=translation.child;
  const translationKeep=keep.capture("subtitles");
  const translationReplacement=make("ai-subtitle-settings");dom={"ai-subtitle-settings":translationReplacement};
  keep.restore(translationKeep);
  assert.equal(translationReplacement.replaced,translation,"Subtitles keeps AI settings during a repaint");
  assert.equal(translationReplacement.replaced.savedEnabled,false);
  assert.deepEqual(translationReplacement.replaced.draft,{enabled:true,profile:"saved-model-choice",language:"de"});
  assert.equal(translation.child.focused,1,"translation focus survives the repaint");

  const tokenCard=make("cinema-api-tokens");
  dom={"cinema-api-tokens":tokenCard}; active=tokenCard.child;
  const tokenKeep=keep.capture("integrations");
  const replacement=make("cinema-api-tokens"); dom={"cinema-api-tokens":replacement};
  keep.restore(tokenKeep);
  assert.equal(replacement.replaced,tokenCard,"Integrations keeps the Access tokens card, its open panel and any one-time secret, across a repaint");
  assert.equal(tokenCard.child.focused,1);
  assert.deepEqual(keep.capture("system").nodes,[],"unowned sections redraw everything, as before");
  const render=shippedSource("renderSettings");
  assert.ok(render.indexOf("captureSettingsMounts(tab)")<render.indexOf('innerHTML=`<div class="setlayout">'),"captured before the repaint");
  assert.ok(render.indexOf("restoreSettingsMounts(keep)")>render.indexOf('innerHTML=`<div class="setlayout">'),"restored after it");
  assert.match(shippedSource("viewSettings"),/SETTINGS_PENDING_KEEP=!reset&&SETTINGS_SHOWN_TAB===tab\?captureSettingsMounts\(tab\):null/,
    "a same-section reload (Refresh nodes) carries them across the loading shell too");
});

test("the guide's readiness rows are advisory and never disable the save", () => {
  const view = new Function(
    "esc",
    `${shippedSource("liveTvGuideReadyView")} return liveTvGuideReadyView;`,
  )(esc);
  const html = view({
    source: "xmltv",
    guide_hours: 24,
    freshness: "unavailable",
    age_seconds: 0,
    matched_channels: 0,
    lineup_channels: 12,
    programmes: 0,
    refresh_interval_seconds: 1200,
    refresh_error: "the XMLTV host refused the connection",
    checks: [
      { id: "live_tv_enabled", ready: false, message: "Live TV is off." },
      { id: "outbound_host", ready: true, message: "The owner can reach the URL." },
    ],
  });
  assert.match(html, /Not met yet/);
  assert.match(html, /Met/);
  assert.match(html, /Saved configuration checked:<\/b> XMLTV · 24 hour look-ahead/);
  assert.match(html, /None of this blocks the switch/);
  assert.match(html, /matched 0 of 12 lineup channels/);
  assert.match(html, /Last refresh failed/);
  assert.doesNotMatch(html, /disabled/, "an advisory panel must not render a disabled control");
});

test("changing the guide source dirties the replacement card after its repaint", () => {
  let rendered = false;
  const save = { disabled: true };
  const state = { textContent: "Saved" };
  const classes = new Set();
  const card = {
    dataset: { revision: "0" },
    classList: {
      contains: (name) => classes.has(name),
      add: (name) => classes.add(name),
    },
    querySelector: (selector) => selector.includes("button.primary") ? save : state,
  };
  const replacement = { closest: () => card, focus: () => {} };
  const oldUrl = { value: "https://guide.example/listings.xml" };
  const oldHours = { value: "48" };
  const oldCard = { isConnected: true, set outerHTML(value) { rendered = value === "replacement"; } };
  const document = {
    getElementById(id) {
      if (id === "ltgurl") return rendered ? null : oldUrl;
      if (id === "ltghours") return rendered ? null : oldHours;
      if (id === "ltgsrc") return rendered ? replacement : null;
      if (id === "live-tv-guide-settings") return oldCard;
      return null;
    },
  };
  const guide = new Function(
    "document", "liveTvGuideCard", "SETTINGS",
    `${shippedConst("LIVE_TV_GUIDE_DRAFT")}
     ${shippedSource("markSetCard")}
     ${shippedSource("liveTvGuideFieldDraft")}
     ${shippedSource("liveTvGuideSourceDraft")}
     return {change:liveTvGuideSourceDraft,draft:LIVE_TV_GUIDE_DRAFT};`,
  )(document, () => "replacement", {});

  guide.draft.checked = 42;
  guide.change("hdhomerun");

  assert.equal(guide.draft.source, "hdhomerun");
  assert.equal(guide.draft.url, oldUrl.value);
  assert.equal(guide.draft.hours, 48);
  assert.equal(guide.draft.revision, 1);
  assert.equal(guide.draft.checked, null, "the replacement readiness panel runs a current check");
  assert.ok(classes.has("dirty"), "the repainted card carries the unsaved state");
  assert.equal(save.disabled, false, "the repainted card's Save is enabled");
  assert.equal(state.textContent, "Unsaved changes");
});

test("saving the guide rechecks the saved source and retires its draft", async () => {
  let written;
  const fields = {
    ltgsrc: { value: "hdhomerun" },
    ltgurl: null,
    ltghours: { value: "24" },
  };
  const guide = new Function(
    "document", "liveTvSettingsWrite", "SETTINGS", "replaceLiveTvCard", "liveTvGuideCard",
    `${shippedConst("LIVE_TV_GUIDE_DRAFT")}
     ${shippedSource("liveTvGuideFieldDraft")}
     ${shippedSource("saveLiveTvGuide")}
     return {save:saveLiveTvGuide,draft:LIVE_TV_GUIDE_DRAFT};`,
  )(
    { getElementById: (id) => fields[id] },
    async (body) => { written = body; return true; },
    { live_tv_config_generation: 7, live_tv_xmltv_url: "" },
    () => {}, () => "",
  );
  Object.assign(guide.draft, { source: "hdhomerun", url: "old", hours: 48, checked: 42 });

  assert.equal(await guide.save({}), true);
  assert.deepEqual(written, {
    live_tv_config_generation: 7,
    live_tv_guide_source: "hdhomerun",
    live_tv_xmltv_url: "",
    live_tv_guide_hours: 24,
  });
  assert.deepEqual(guide.draft, { source: null, url: null, hours: null, checked: null, revision: 1 });
});

test("Live TV mutations repaint only the card that owns the saved fields", () => {
  assert.doesNotMatch(shippedSource("liveTvGuideSourceDraft"), /renderSettings\(/,
    "changing guide source cannot erase a dirty tuner card");
  assert.doesNotMatch(shippedSource("liveTvSettingsWrite"), /renderSettings\(/,
    "a successful write cannot erase a sibling card's draft");
  assert.match(shippedSource("saveLiveTvGuide"),
    /replaceLiveTvCard\("live-tv-guide-settings",liveTvGuideCard\(saved\),"ltgsrc"\)/);
  assert.match(shippedSource("saveLiveTvSettings"),
    /replaceLiveTvCard\("live-tv-settings",liveTvSettingsCard\(saved\),"ltip"\)/);
  assert.doesNotMatch(shippedSource("saveLiveTvEnable"), /renderSettings\(/,
    "saving the on/off switch cannot erase a tuner or guide draft");
  assert.match(shippedSource("saveLiveTvEnable"),
    /replaceLiveTvCard\("live-tv-enable",liveTvEnableCard\(saved\),"lt-enable"\)/,
    "it repaints only its own card");
});

test("every asynchronous Live TV settings response is fenced to the Live TV route", () => {
  for (const name of ["checkLiveTvGuide", "refreshLiveTvGuide", "liveTvSettingsWrite", "checkLiveTvReadiness"]) {
    const source = shippedSource(name);
    assert.match(source, /settingsCurrent\(generation,"livetv"\)/, `${name} follows the new route`);
    assert.doesNotMatch(source, /settingsCurrent\(generation,"developer"\)/,
      `${name} cannot repaint Developer after navigation`);
  }
});

test("an off-route Live TV write refreshes the shared settings cache without repainting", async () => {
  const result = { live_tv_config_generation: 9, live_tv_guide_source: "xmltv" };
  let cached, toasted = false;
  const write = new Function(
    "ME", "PAGE_RENDER_GENERATION", "api", "settingsCurrent", "cacheSettings", "toast", "document", "AbortSignal",
    `${shippedSource("liveTvSettingsWrite")}\nreturn liveTvSettingsWrite;`,
  )(
    { is_admin: true }, 4, async () => result, () => false,
    (value) => { cached = value; return value; }, () => { toasted = true; },
    { getElementById: () => null }, AbortSignal,
  );

  assert.equal(await write({ live_tv_guide_source: "xmltv" }, null, "ltgerr"), result);
  assert.equal(cached, result, "a later Settings section must reuse the new generation, not the pre-save cache");
  assert.equal(toasted, false, "an off-route response cannot paint even a toast onto the destination section");
});

test("a rejected guide save reports into the replacement card", async () => {
  let rejectWrite;
  const response = new Promise((_, reject) => { rejectWrite = reject; });
  const oldError = { textContent: "", isConnected: true };
  const currentError = { textContent: "", isConnected: true };
  let errorNode = oldError;
  const button = { disabled: false, isConnected: false };
  const write = new Function(
    "ME", "PAGE_RENDER_GENERATION", "api", "settingsCurrent", "cacheSettings", "toast", "document", "AbortSignal",
    `${shippedSource("liveTvSettingsWrite")}\nreturn liveTvSettingsWrite;`,
  )(
    { is_admin: true }, 8, async () => response, () => true,
    (value) => value, () => {}, { getElementById: () => errorNode }, AbortSignal,
  );

  const pending = write({ live_tv_guide_source: "xmltv" }, button, "ltgerr");
  oldError.isConnected = false;
  errorNode = currentError;
  rejectWrite(new Error("saved source was refused"));
  assert.equal(await pending, false);
  assert.equal(oldError.textContent, "", "the detached source card is not the error destination");
  assert.equal(currentError.textContent, "saved source was refused");
});

test("a rejected guide refresh reports into the replacement card", async () => {
  let rejectRefresh;
  const response = new Promise((_, reject) => { rejectRefresh = reject; });
  const oldError = { textContent: "", isConnected: true };
  const currentError = { textContent: "", isConnected: true };
  let errorNode = oldError;
  const button = { disabled: false, isConnected: false };
  const refresh = new Function(
    "PAGE_RENDER_GENERATION", "api", "settingsCurrent", "checkLiveTvGuide", "document", "AbortSignal",
    `${shippedSource("refreshLiveTvGuide")}\nreturn refreshLiveTvGuide;`,
  )(
    11, async () => response, () => true, async () => {},
    { getElementById: () => errorNode }, AbortSignal,
  );

  const pending = refresh(button);
  oldError.isConnected = false;
  errorNode = currentError;
  rejectRefresh(new Error("guide host timed out"));
  await pending;
  assert.equal(oldError.textContent, "", "the detached source card is not the error destination");
  assert.equal(currentError.textContent, "guide host timed out");
});

test("Verified decode states its cost, its prerequisites, and what this node measured", () => {
  const card = new Function(
    "setCard", "cardHead", "togRow", "setCardFoot", "esc",
    `${shippedSource("verifiedDecodeCard")}\nreturn verifiedDecodeCard;`,
  )(
    (body) => `CARD[${body}]`,
    (title, sub, tools) => `CARDHEAD:${title}|${sub || ""}|${tools || ""}`,
    (id, label, note) => `TOG:${id}|${label}|${note}`,
    (fn) => `FOOT:${fn}`,
    esc,
  );

  // A node with nothing measured: every check fails, and each one says what
  // it means rather than only that it failed.
  const bare = card({ decoder_health_qualified_artifacts: false, decoder_health_qualification: {
    namespace: "decoder-plan-v1-unqualified", enforcing: false, eligible: false,
    measured_build: null, measured_decoders: [], covered_decoders: [],
    refusal: "not_requested", explanation: "Not requested on this node.",
  } });
  assert.match(bare, /TOG:dhqa\|/);
  assert.match(bare, /FOOT:saveVerifiedDecode/);
  // No covered path pays a rename yet, but the control remains enabled: the
  // prerequisites are advice, not a disabled switch.
  assert.match(bare, /No measured path can produce a verified artifact today/);
  assert.match(bare, /Readiness checks are advisory and never disable this control/);
  assert.match(bare, /drop every frame of a file and still exit successfully/);
  assert.doesNotMatch(bare, /This node can honour the request/);
  assert.match(bare, /evidence of a clean decode before reusing transcodes/);
  assert.match(bare, /<details class="setdetails"><summary>Cache impact and diagnostic evidence/);
  assert.equal((bare.match(/✗/g) || []).length, 3, "three unmet checks, each shown");
  assert.match(bare, /Not requested on this node\./);

  // Requested and enabled, with the uncovered state still shown as advice.
  const refused = card({ decoder_health_qualified_artifacts: true, decoder_health_qualification: {
    namespace: "decoder-plan-v1-unqualified", enforcing: false, policy_enabled: true, eligible: false,
    measured_build: "ffmpeg version 5.1.9", measured_decoders: ["h264/h264", "hevc/hevc"],
    covered_decoders: [], measured_paths_v2: ["h264/software/h264", "hevc/software/hevc"],
    covered_paths_v2: [], refusal: "no_contract_covers_this_build",
    explanation: "No retained diagnostic contract covers this node's FFmpeg build under the qualified log flags.",
  } });
  assert.match(refused, /Enabled · covered paths/);
  assert.match(refused, /Coverage advisory/);
  assert.match(refused, /No retained diagnostic contract covers/);
  assert.match(refused, /<code>h264\/software\/h264 · hevc\/software\/hevc<\/code>/, "what it did measure is still shown in one host-independent container");
  assert.equal((refused.match(/✓/g) || []).length, 2);
  assert.equal((refused.match(/✗/g) || []).length, 1);

  // In force.
  const on = card({ decoder_health_qualified_artifacts: true, decoder_health_qualification: {
    namespace: "decoder-plan-v1-health-qualified-r1", enforcing: true, policy_enabled: true, eligible: true,
    measured_build: "ffmpeg version 9.0.1", measured_decoders: ["h264/h264"],
    covered_decoders: ["h264/h264"], measured_paths_v2: ["h264/software/h264"],
    covered_paths_v2: ["h264/software/h264"], refusal: null, explanation: null,
  } });
  assert.match(on, /Enabled · covered paths/);
  assert.equal((on.match(/✗/g) || []).length, 0);
  assert.doesNotMatch(on, /Not in force/);
  // An eligible node is the one that actually pays, so it is the one told.
  assert.match(on, /This node has covered decode paths/);
  assert.match(on, /renames cached transcodes that use those paths/);
  assert.match(on, /paths pay the same rename a second time/);
  assert.doesNotMatch(on, /every transcode/);

  // Saved and not yet applied is a third state, and it is neither of the
  // other two: reporting the request as the state would claim a change that
  // has not happened, and reporting only the published answer would hide one
  // an operator just made.
  const pending = card({ decoder_health_qualified_artifacts: true, decoder_health_qualification: {
    namespace: "decoder-plan-v1-unqualified", enforcing: false, policy_enabled: false, eligible: true,
    measured_build: "ffmpeg version 9.0.1", measured_decoders: ["h264/h264"],
    covered_decoders: ["h264/h264"], measured_paths_v2: ["h264/software/h264"],
    covered_paths_v2: ["h264/software/h264"], refusal: "not_requested",
    explanation: "Not requested on this node.", pending_restart: true,
  } });
  assert.match(pending, /Saved · restart to apply/);
  assert.match(pending, /applies the request when it next starts/);
  assert.match(pending, /move an affected key space under work already in flight/);
  assert.doesNotMatch(pending, /every cache key/);

  // A current response prefers the backend-aware sibling, while an older
  // node with only the pair list remains readable.
  const legacy = card({ decoder_health_qualified_artifacts: false, decoder_health_qualification: {
    namespace: "decoder-plan-v1-unqualified", enforcing: false, eligible: true,
    measured_build: "ffmpeg version 8.0", measured_decoders: ["h264/h264"],
    covered_decoders: ["h264/h264"], refusal: "not_requested", explanation: null,
  } });
  assert.match(legacy, /<code>h264\/h264<\/code>/);
  assert.match(legacy, /older nodes report software-only/);

  // FFmpeg's version banner and decoder names are somebody else's strings.
  const hostile = card({ decoder_health_qualified_artifacts: false, decoder_health_qualification: {
    namespace: "decoder-plan-v1-unqualified", enforcing: false, eligible: false,
    measured_build: "<img src=x onerror=alert(1)>", measured_decoders: ["<script>/x"],
    covered_decoders: [], refusal: "not_requested", explanation: "<b>x</b>",
  } });
  assert.doesNotMatch(hostile, /<img src=x/);
  assert.doesNotMatch(hostile, /<script>/);
  assert.match(hostile, /&lt;img src=x/);

  // A node that has never answered still renders. The settings payload is the
  // only source for this card, and a page that throws on a missing field is a
  // Settings section that cannot be opened at all.
  assert.doesNotThrow(() => card({}));
});

test("Automatic recovery is directly enabled and coverage remains advisory", () => {
  const card = new Function(
    "setCard", "cardHead", "togRow", "setCardFoot", "esc",
    `${shippedSource("decodeRecoveryCard")}\nreturn decodeRecoveryCard;`,
  )(
    (body) => `CARD[${body}]`,
    (title, sub, tools) => `CARDHEAD:${title}|${sub || ""}|${tools || ""}`,
    (id, label, note, checked) => `TOG:${id}|${label}|${note}|checked=${!!checked}`,
    (fn) => `FOOT:${fn}`,
    esc,
  );

  const crossed = card({ automatic_decoder_recovery: false, decoder_health_qualification: {
    measured_build: "ffmpeg version 9.0.1",
    covered_decoders: ["h264/h264"],
    covered_paths_v2: ["h264/software/h264", "hevc/videotoolbox/hevc"],
  } });
  assert.match(crossed, /✗ The same codec has covered hardware and software paths/);
  assert.match(crossed, /TOG:adr\|[^|]*\|[^|]*\|checked=false/);
  assert.match(crossed, /disabled/);
  assert.match(crossed, /does not block the switch/);

  const paired = card({ automatic_decoder_recovery: true, decoder_health_qualification: {
    measured_build: "ffmpeg version 9.0.1",
    covered_decoders: ["h264/h264"],
    covered_paths_v2: ["h264/software/h264", "h264/videotoolbox/h264"],
  } });
  assert.match(paired, /✓ The same codec has covered hardware and software paths/);
  assert.match(paired, /h264\/videotoolbox\/h264/);
  assert.match(paired, /TOG:adr\|[^|]*\|[^|]*\|checked=true/);
  assert.match(paired, /enabled/);
  assert.match(paired, /FOOT:saveAutomaticDecoderRecovery/);

  const off = card({ automatic_decoder_recovery: false, decoder_health_qualification: {
    measured_build: "ffmpeg version 9.0.1",
    covered_paths_v2: ["h264/software/h264", "h264/videotoolbox/h264"],
  } });
  assert.match(off, /✓ The same codec has covered hardware and software paths/);
  assert.match(off, /checked=false/);

  const legacy = card({ automatic_decoder_recovery: true, decoder_health_qualification: {
    enforcing: true,
    measured_build: "ffmpeg version 8.0",
    covered_decoders: ["h264/h264"],
  } });
  assert.match(legacy, /✗ The same codec has covered hardware and software paths/);
  assert.doesNotMatch(legacy, /✓ The same codec has covered hardware and software paths/);
  assert.match(legacy, /checked=true/);
});

// Fix C PR 3: the subtitle-source store's footprint and its producer's work,
// on the card where background work says what it costs and where it stops.
test("a section route may name the element it lands on", () => {
  const r = new Function(
    "location", "history", "document",
    `${shippedConst("SET_GROUPS")}${shippedConst("SET_TABS")}
     ${shippedSource("settingsRouteTab")}
     ${shippedSource("settingsRouteAnchor")}
     ${shippedSource("revealSettingsAnchor")}
     return {settingsRouteTab,settingsRouteAnchor,revealSettingsAnchor};`,
  );
  const location = { hash: "#/settings/maintenance/subsrccard" };
  const replaced = [];
  const history = { replaceState: (_s, _t, url) => { replaced.push(url); location.hash = url; } };
  let scrolled = 0;
  const document = { getElementById: (id) => (id === "subsrccard" ? { scrollIntoView: () => { scrolled += 1; } } : null) };
  const api = r(location, history, document);
  assert.equal(api.settingsRouteTab(location.hash), "maintenance", "the section still routes");
  assert.equal(api.settingsRouteAnchor(location.hash), "subsrccard");
  assert.equal(api.settingsRouteAnchor("#/settings/maintenance"), null);
  assert.equal(api.settingsRouteTab("#/settings/nothere/subsrccard"), null);
  api.revealSettingsAnchor("maintenance");
  assert.equal(scrolled, 1, "scrolled to the named card");
  assert.deepEqual(replaced, ["#/settings/maintenance"], "the address drops the anchor");
  api.revealSettingsAnchor("maintenance");
  assert.equal(scrolled, 1, "once: a repaint does not scroll the reader back");
  assert.match(shippedSource("renderSettings"), /settingsPanel\(tab,d\)\}<\/div><\/div>`;\s*restoreSettingsMounts\(keep\);\s*revealSettingsAnchor\(tab\);/);
  assert.match(shippedSource("maintenanceBody"), /maintRow\(\{id:"subsrccard",name:"Keep PGS subtitle tracks"/, "the anchor is the switch's own row");
});

test("Libraries no longer carries the Maintenance settings", () => {
  const libraries = shippedSource("librariesPanel");
  for (const gone of ["maintenancePanel", "dvDiskPanel", "precachePanel", "telemetry"])
    assert.doesNotMatch(libraries, new RegExp(gone), `Libraries no longer carries ${gone}`);
});

test("Metadata holds the providers; Integrations holds the services", () => {
  const metadata = shippedSource("metadataPanel");
  const integrations = shippedSource("integrationsPanel");
  assert.match(metadata, /"tk"/); assert.match(metadata, /"ok"/);
  assert.doesNotMatch(metadata, /traktCardHtml|monarrCardHtml/);
  assert.match(integrations, /traktCardHtml\(trakt\)/);
  assert.match(integrations, /monarrCardHtml\(\)/);
  assert.match(SHIPPED_UI, /if\(tab==="integrations"\)\s*return integrationsPanel\(d\.settings,d\.trakt\)/);
  assert.match(SHIPPED_UI, /if\(tab==="metadata"\)\s*return metadataPanel\(d\.settings,d\.developerReadiness\)/);
  // The Trakt device-link poll follows the card to its new section.
  assert.match(shippedSource("settingsTick"), /if\(tab==="integrations"&&!TRAKT_EDIT\)/);
  assert.match(shippedSource("paintTrakt"), /traktcard/);
});

test("a library row reports; its drawer configures; only one drawer is open", () => {
  const dvModeSelect = () => "<dv/>";
  const build = (drawer) => new Function(
    "esc", "statusText", "dvModeSelect", "agoLabel", "everySelect", "SCAN_EVERY", "REFRESH_EVERY",
    `let LIB_DRAWER=${JSON.stringify(drawer)};
     ${[shippedSource("libKindSelect"), shippedSource("libScheduleFields"), shippedSource("libDrawerHtml"), shippedSource("libRow")].join("\n")}
     return libRow;`,
  )(esc, () => "idle", dvModeSelect, () => "an hour ago", (id) => `<select id="${id}"></select>`, [], []);
  const movies = { id: 1, name: "Movies", kind: "movies", paths: ["/m"] };
  const home = { id: 2, name: "Home", kind: "home", paths: ["/h"] };
  const closed = build(null)(movies, {}, {});
  assert.doesNotMatch(closed, /sched-scan-1|<dv\/>|setdrawer/, "a closed row carries no configuration controls");
  assert.match(closed, /aria-expanded="false" onclick="openLibDrawer\(1\)"/);
  assert.doesNotMatch(closed, /aria-controls/, "a closed row does not point aria-controls at a drawer that is not in the DOM");
  const open = build(1)(movies, {}, {});
  assert.match(open, /<tr id="librow-1" class="setopen">/);
  assert.match(open, /aria-expanded="true" aria-controls="libdrawer-1"/, "an open row points aria-controls at its live drawer");
  assert.match(open, /<tr class="setdrawer" id="libdrawer-1">/);
  for (const id of ["eln-1", "elk-1", "elp-1", "sched-scan-1", "sched-ref-1"]) assert.match(open, new RegExp(`id="${id}"`));
  assert.match(open, /<dv\/>/, "the Dolby Vision mode lives in the drawer");
  assert.match(open, /saveLibDrawer\(1,this\)/);
  assert.match(open, /delLib\(1\)/);
  assert.doesNotMatch(build(1)(home, {}, {}), /setdrawer/, "another row's drawer stays shut");
  // The Configure toggle opens a row, closes it on a second click, and never
  // stacks two open drawers.
  const toggle = new Function(
    "renderSettings", "document",
    `let LIB_DRAWER=null; ${shippedSource("openLibDrawer")} return {open:(id)=>openLibDrawer(id),get:()=>LIB_DRAWER};`,
  )(() => {}, { querySelector: () => null });
  toggle.open(1); assert.equal(toggle.get(), 1, "a row opens");
  toggle.open(1); assert.equal(toggle.get(), null, "the same row closes");
  toggle.open(1); toggle.open(2); assert.equal(toggle.get(), 2, "opening another switches, never stacks");
  assert.match(build(null)(home, {}, {}), /disabled title="This kind of library has no metadata provider"/);
  assert.doesNotMatch(build(null)({ id: 3, name: "Anime", kind: "shows", anime: true, paths: [] }, {}, {}), /no metadata provider/,
    "anime has a provider (AniList), so Refresh art stays live");
});

test("a library at Never says what it costs and opts in to the six-hourly reconcile in one click", async () => {
  const fields = new Function(
    "esc", "agoLabel", "everySelect", "SCAN_EVERY", "REFRESH_EVERY",
    `${shippedSource("libScheduleFields")} return libScheduleFields;`,
  )(esc, () => "an hour ago", (id) => `<select id="${id}"></select>`, [], []);
  const notice = "Never: a missed Curator notification is found only by a manual scan, or at startup if 'Scan every library at startup' is on (it is off by default).";
  const never = fields({ id: 4, scan_interval_mins: 0, refresh_interval_mins: 10080 });
  assert.ok(never.includes(esc(notice)), `the exact notice: ${never}`);
  assert.match(never, />Enable 6-hourly reconcile<\/button>/);
  assert.match(never, /onclick="enableReconcile\(4,this\)"/);
  const scheduled = fields({ id: 5, scan_interval_mins: 360, refresh_interval_mins: 0 });
  assert.ok(!scheduled.includes("Enable 6-hourly reconcile"), "a scheduled library offers nothing");
  assert.ok(!scheduled.includes("missed Curator notification"));

  const calls = [];
  const err = { textContent: "" };
  const enable = new Function(
    "api", "document", "invalidateLibs", "toast", "viewSettings",
    `${shippedSource("enableReconcile")} return enableReconcile;`,
  )(
    async (path, opts) => { calls.push([opts.method, path, opts.body]); return {}; },
    { getElementById: (id) => (id === "ele-4" ? err : id === "sched-ref-4" ? { value: "10080" } : null) },
    () => calls.push(["invalidate"]), () => {}, () => calls.push(["view"]),
  );
  const btn = { disabled: false };
  await enable(4, btn);
  assert.deepEqual(calls, [
    ["PUT", "/libraries/4/schedule", { scan_interval_mins: 360, refresh_interval_mins: 10080 }],
    ["invalidate"], ["view"],
  ], "only the schedule moves; the refresh interval is kept");
});

test("the drawer's Save writes identity then schedule, and stops on the first refusal", async () => {
  const calls = [];
  let fail = false;
  const values = { "eln-1": "Movies ", "elk-1": "anime", "elp-1": " /a, /b ,", "sched-scan-1": "60", "sched-ref-1": "10080", "dv-mode-1": "auto" };
  const err = { textContent: "" };
  const save = new Function(
    "api", "document", "invalidateLibs", "toast", "viewSettings",
    `let LIB_DRAWER=1; ${shippedSource("saveLibDrawer")} return {saveLibDrawer,drawer:()=>LIB_DRAWER};`,
  )(
    async (path, opts) => { calls.push([opts.method, path, opts.body]); if (fail && calls.length === 1) throw new Error("no such path"); return {}; },
    { getElementById: (id) => (id === "ele-1" ? err : id in values ? { value: values[id] } : null) },
    () => calls.push(["invalidate"]), () => {}, () => calls.push(["view"]),
  );
  const btn = { disabled: false };
  await save.saveLibDrawer(1, btn);
  assert.deepEqual(calls[0], ["PUT", "/libraries/1", { name: "Movies", kind: "shows", paths: ["/a", "/b"], anime: true }]);
  assert.deepEqual(calls[1], ["PUT", "/libraries/1/schedule", { scan_interval_mins: 60, refresh_interval_mins: 10080 }]);
  assert.deepEqual(calls[2], ["PUT", "/libraries/1/dv-conversion", { mode: "auto" }]);
  assert.deepEqual(calls.slice(3), [["invalidate"], ["view"]]);
  assert.equal(save.drawer(), null, "a successful save closes the drawer");
  calls.length = 0; fail = true;
  await save.saveLibDrawer(1, btn);
  assert.equal(calls.length, 1, "a refused identity write never reaches the schedule");
  assert.equal(err.textContent, "no such path");
  assert.equal(btn.disabled, false, "the button comes back for a retry");
});

test("password reset is a form with a confirm field, not two prompt() dialogs", async () => {
  assert.doesNotMatch(shippedSource("resetPw"), /prompt\(/);
  assert.doesNotMatch(shippedSource("addUser"), /prompt\(/);
  const calls = [];
  const err = { textContent: "" };
  const values = { "up-7": "hunter2hunter2", "up2-7": "hunter2hunter2" };
  const reset = new Function(
    "api", "document", "toast", "renderSettings",
    `let USER_DRAWER=7; ${shippedSource("resetPw")} return {resetPw,drawer:()=>USER_DRAWER};`,
  )(
    async (path, opts) => { calls.push([path, opts.body]); return {}; },
    { getElementById: (id) => (id === "uerr" ? err : { value: values[id] }) },
    () => {}, () => calls.push(["render"]),
  );
  values["up-7"] = "short"; values["up2-7"] = "short";
  await reset.resetPw(7, "guest", { disabled: false });
  assert.equal(calls.length, 0, "a password under 8 characters writes nothing");
  assert.match(err.textContent, /at least 8/);
  values["up-7"] = "hunter2hunter2"; values["up2-7"] = "different";
  await reset.resetPw(7, "guest", { disabled: false });
  assert.equal(calls.length, 0, "a mismatch writes nothing");
  assert.match(err.textContent, /don't match/);
  values["up2-7"] = "hunter2hunter2";
  await reset.resetPw(7, "guest", { disabled: false });
  assert.deepEqual(calls[0], ["/users/7", { password: "hunter2hunter2" }]);
  assert.equal(reset.drawer(), null);
});

test("the viewer's four appearance choices share one popover", () => {
  assert.equal((SHIPPED_UI.match(/id="lookmenu"/g) || []).length, 5, "one menu per layout chrome");
  assert.equal((SHIPPED_UI.match(/id="thememenu"|id="appmenu"|id="sizemenu"/g) || []).length, 0);
  const menu = shippedSource("lookMenuHtml");
  assert.match(menu, /themeMenuHtml\(\)/); assert.match(menu, /appMenuHtml\(\)/); assert.match(menu, /sizeMenuHtml\(\)/);
  assert.match(shippedSource("themeMenuHtml"), /layoutMenuHtml\(\)/);
  assert.match(shippedSource("closeMenus"), /\["lookmenu","profilemenu"\]/);
  for (const fn of ["setTheme", "setAppearance", "setIconSize"])
    assert.match(shippedSource(fn), /repaintLookMenu\(\)/, `${fn} repaints the shared menu`);
  assert.match(shippedSource("sizeMenuHtml"), /Poster size/, "named as the mobile apps name it");
});

test("HEVC override saves either choice without consulting advisory readiness", async () => {
  for (const enabled of [true, false]) {
    const calls=[];
    const err={textContent:""}, card={outerHTML:""};
    const save = new Function("api","document","cacheSettings","hevcCopyCard","toast",
      `${shippedSource("saveHevcCopy")}\nreturn saveHevcCopy;`)(
      async (path, opts) => {calls.push([path,opts.body]);return {hevc_unverified_copy:enabled};},
      {getElementById:(id)=>id==="hevc-copy-error"?err:id==="hevc-copy-card"?card:{checked:enabled}},
      ()=>{}, s=>`saved:${s.hevc_unverified_copy}`, ()=>{});
    await save({disabled:false});
    assert.deepEqual(calls, [["/settings",{hevc_unverified_copy:enabled}]]);
    assert.equal(card.outerHTML, `saved:${enabled}`);
    assert.equal(err.textContent, "");
  }
});

test("Individual nodes is a Cluster switch, off when unset, with no readiness to report", () => {
  const draw=settings=>developerPanels().clusterSettingsSection({settings,developerReadiness:{items:[]}});
  assert.match(draw({}), /<input type="checkbox" id="present-nodes" aria-label="Show individual nodes">/);
  assert.match(draw({cluster_present_nodes:true}), /<input type="checkbox" id="present-nodes" checked aria-label="Show individual nodes">/);
  assert.match(draw({}), /need the server chosen again after a change/);
  assert.doesNotMatch(draw({}), /data-clchip="present-nodes"/, "the row lists no requirement, so no chip says one is unreported");
});

// The shipped settings list, Public address card and their saves, over a small
// document: setting a card's outerHTML replaces the parts it draws.
function clusterIdentityPage({clustered=true,settings,api}){
  const nodes={};
  const text=html=>html.replace(/<[^>]*>/g,"");
  const mount=(id,parts)=>{ nodes[id]={dataset:{state:"loading"},classList:{contains:()=>false},
    set outerHTML(html){ this.html=html; this.dataset={state:/data-state="(\w+)"/.exec(html)[1]}; parts(html); }}; };
  mount("cluster-settings",html=>{
    nodes["cluster-settings-error"]={textContent:""};
    for(const [,id,checked] of html.matchAll(/<input type="checkbox" id="([^"]+)"( checked)?/g)) nodes[id]={checked:!!checked};
  });
  mount("public-url-card",html=>{
    nodes["public-url-error"]={textContent:""};
    nodes["public-url"]={value:/id="public-url" type="url" value="([^"]*)"/.exec(html)[1]};
    for(const id of ["public-url-state","public-url-note","public-url-check"])
      nodes[id]={textContent:text(new RegExp(`id="${id}"[^>]*>([^<]*)<`).exec(html)[1])};
  });
  const page=new Function("SERVER","SETTINGS_DATA","document","api","PlurxClusterPanel","esc",`
    let PUBLIC_URL_CHECK=null, CLUSTER_ROW_OPEN={};
    const DEVELOPER_READINESS=null, toast=()=>{}, revealSettingsAnchor=()=>{}, clusterBackupCard=()=>"";
    const cacheSettings=value=>{SETTINGS_DATA.settings=value;return value;};
    ${["settingsClusterEnabled","clusterSettingRows","clusterSettingRowsShown","clusterSettingChecks","clusterChecksChip","clusterChecksMore",
      "clusterChecksHtml","clusterRowOpen","clusterRow","clusterSettingRow","clusterPlacementEvidenceNow","clusterPlacementChecks","clusterFeatureClock",
      "devReadinessRow","devReadinessEvidence","setCardFoot","clusterSettingsSection","saveClusterSettings","publicUrlState","publicUrlCard",
      "publicUrlCheckKey","publicUrlCheckText","refreshPublicUrlState","checkPublicUrl","publicUrlAdvice","savePublicUrl","patchSettingsSecondary"].map(shippedSource).join("\n")}
    return {saveClusterSettings,savePublicUrl,redraw:()=>patchSettingsSecondary("cluster","settings",SETTINGS_DATA.settings)};`)(
    {cluster_enabled:clustered},{settings},{getElementById:id=>nodes[id]||null},api,globalThis.PlurxClusterPanel,esc);
  page.redraw();
  return {...page,nodes,settled:()=>new Promise(resolve=>setImmediate(resolve))};
}

test("Show individual nodes saves either choice, and a failed save keeps the switch and can be retried", async () => {
  for(const clustered of [true,false]) for(const enabled of [true,false]){
    const writes=[]; let offline=true;
    const page=clusterIdentityPage({clustered,settings:{cluster_present_nodes:!enabled},api:async (path,request)=>{
      if(offline) throw new Error("offline");
      writes.push([path,request.body]); return request.body;
    }});
    page.nodes["present-nodes"].checked=enabled;
    const button={disabled:false};
    await page.saveClusterSettings(button);
    assert.equal(page.nodes["cluster-settings-error"].textContent,"offline");
    assert.equal(button.disabled,false,"a failed save can be retried");
    assert.equal(page.nodes["present-nodes"].checked,enabled,"and the choice is still there");
    offline=false;
    await page.saveClusterSettings(button);
    assert.equal(writes.length,1); assert.equal(writes[0][0],"/settings");
    assert.equal(writes[0][1].cluster_present_nodes,enabled);
    // Without a cluster the one switch drawn is the one key sent.
    if(!clustered) assert.deepEqual(writes[0][1],{cluster_present_nodes:enabled});
    assert.equal(page.nodes["present-nodes"].checked,enabled);
    assert.equal(page.nodes["cluster-settings-error"].textContent,"");
  }
});

test("The Public address card says when Show individual nodes stops its redirect", async () => {
  const url="https://cinema.example";
  const page=clusterIdentityPage({clustered:false,settings:{cluster_public_url:url,cluster_present_nodes:true},
    api:async (_path,request)=>({cluster_public_url:url,...request.body})});
  const said=()=>[page.nodes["public-url-state"].textContent,page.nodes["public-url-note"].textContent];
  assert.equal(said()[0],"Not redirecting");
  assert.match(said()[1],/not redirecting to this address, because Show individual nodes is on/);
  // An address being typed is not lost to the switch's own save.
  page.nodes["public-url"].value="https://typed.example";
  page.nodes["present-nodes"].checked=false;
  await page.saveClusterSettings({disabled:false});
  assert.deepEqual(said(),["Set",""]);
  assert.equal(page.nodes["public-url"].value,"https://typed.example");
  const none=clusterIdentityPage({settings:{cluster_present_nodes:true},api:async()=>({})});
  assert.equal(none.nodes["public-url-state"].textContent,"None");
  assert.equal(none.nodes["public-url-note"].textContent,"","no address, so nothing is held back");
});

test("The address check's warning survives a redraw while it is true, and goes when it is not", async () => {
  const url="https://cinema.example"; let answer="redirect_loop", checks=0, stored={cluster_public_url:""};
  const page=clusterIdentityPage({settings:stored,api:async (path,request)=>{
    if(path==="/settings"){ stored={...stored,...request.body}; return stored; }
    checks++; return {url,answer};
  }});
  const warning=()=>page.nodes["public-url-check"].textContent;
  page.redraw(); await page.settled();
  assert.equal(checks,0,"a visit that never checked the address does not ask");
  page.nodes["public-url"].value=url;
  await page.savePublicUrl({disabled:false});
  assert.match(warning(),/redirecting to itself/);
  page.redraw();
  assert.match(warning(),/redirecting to itself/,"drawn with the card, before the new check answers");
  await page.settled();
  assert.equal(checks,2); assert.match(warning(),/redirecting to itself/);
  // The proxy is fixed: the same Refresh takes the warning away.
  answer="this_server";
  page.redraw(); await page.settled();
  assert.match(warning(),/answers as this server/);
  // With nodes shown nothing redirects, so the loop warning is not carried over.
  answer="redirect_loop"; page.redraw(); await page.settled();
  answer="this_server"; page.nodes["present-nodes"].checked=true;
  await page.saveClusterSettings({disabled:false}); await page.settled();
  assert.doesNotMatch(warning(),/redirecting to itself/);
  const asked=checks;
  page.nodes["public-url"].value=""; await page.savePublicUrl({disabled:false});
  page.redraw(); await page.settled();
  assert.equal(warning(),""); assert.equal(checks,asked,"a cleared address is not asked about");
});

test("The public address saves whatever the check says, and the check is only advice", async () => {
  assert.match(developerPanels().publicUrlCard(undefined), /id="public-url-card" data-state="loading"/);
  assert.match(developerPanels().publicUrlCard({}), /id="public-url" type="url" value=""/);
  assert.match(developerPanels().publicUrlCard({cluster_public_url:"https://cinema.example"}),
    /id="public-url" type="url" value="https:\/\/cinema\.example"/);
  const run = async (typed, api, seen=()=>{}) => {
    const err={textContent:""}, card={outerHTML:"",dataset:{revision:"1"}}, status={textContent:"old"}, btn={disabled:false}, toasts=[];
    seen(card);
    const nodes={"public-url-error":err,"public-url-card":card,"public-url-check":status,"public-url":{value:typed}};
    const save = new Function("api","document","cacheSettings","publicUrlCard","toast",
      `let PUBLIC_URL_CHECK=null; const SETTINGS_DATA={};
       ${["publicUrlCheckKey","checkPublicUrl","publicUrlAdvice","savePublicUrl"].map(shippedSource).join("\n")}\nreturn savePublicUrl;`)(api,
      {getElementById:(id)=>nodes[id]}, ()=>{}, s=>`saved:${s.cluster_public_url}`, m=>toasts.push(m));
    await save(btn);
    return {err,card,status,btn,toasts};
  };
  const url="https://cinema.example";
  for (const [answer, advice] of [["this_server", /answers as this server/], ["another_server", /^Saved, but .*not answering as this server/],
    ["redirect_loop", /^Saved, but .*redirecting to itself.*proxy is not passing the original Host header/],
    ["no_answer", /^Saved, but .*no answer/], [new Error("offline"), /^Saved, but .*could not be checked: offline/]]) {
    const calls=[];
    const {err,card,status,toasts}=await run(` ${url} `, async (path, opts) => {
      calls.push([path,opts&&opts.body]);
      if(path==="/settings") return {cluster_public_url:url};
      if(answer instanceof Error) throw answer;
      return {url,answer};
    });
    assert.deepEqual(calls, [["/settings",{cluster_public_url:url}],["/settings/public-url",undefined]]);
    assert.equal(card.outerHTML, `saved:${url}`);
    assert.equal(toasts.length, 1);
    assert.equal(err.textContent, "");
    assert.match(status.textContent, advice);
  }
  const cleared=await run("", async (path) => path==="/settings"?{cluster_public_url:""}:{url:null,answer:null});
  assert.equal(cleared.status.textContent, "");
  const refused=await run("nonsense", async (path) => {assert.equal(path,"/settings");throw new Error("not an address");});
  assert.equal(refused.err.textContent, "not an address");
  assert.equal(refused.btn.disabled, false, "a refused address can be corrected");
  // An address typed while the save is in flight was not sent: the card and
  // its Save stay, and the check still reports on the address that was saved.
  const live={};
  const edited=await run(url, async (path) => {
    if(path==="/settings"){ live.card.dataset.revision="2"; return {cluster_public_url:url}; }
    return {url,answer:"this_server"};
  }, card=>{live.card=card;});
  assert.equal(edited.card.outerHTML, "");
  assert.equal(edited.btn.disabled, false);
  assert.match(edited.status.textContent, /answers as this server/);
});

test("Jellyfin compatibility saves both explicit choices without a readiness veto", async () => {
  for(const enabled of [true,false]) {
    const calls=[],err={textContent:""},btn={disabled:false};
    const save=new Function("api","document","cacheSettings","toast","setCardSaved",
      `${shippedSource("saveJellyfinCompatibility")}\nreturn saveJellyfinCompatibility;`)(
        async(path,opts)=>{calls.push([path,opts.body]);return {jellyfin_compatibility_enabled:enabled};},
        {getElementById:id=>id==="jellyfin-compatibility-error"?err:{checked:enabled}},()=>{},()=>{},()=>{});
    await save(btn);
    assert.deepEqual(calls,[["/settings",{jellyfin_compatibility_enabled:enabled}]]);
    assert.equal(err.textContent,"");
  }
});

test("Rate control round-trips an unset request as unset and keeps explicit choices", async () => {
  const card = new Function("setCard","cardHead","setCardFoot","esc",
    `${shippedSource("rateControlCard")}\nreturn rateControlCard;`)(
    (body, opts) => `CARD#${(opts||{}).id}[${body}]`, (title) => `HEAD:${title}`, (fn) => `FOOT:${fn}`, esc);
  const request = new Function(`${shippedSource("rateControlRequest")}\nreturn rateControlRequest;`)();
  const selected = (html) => {
    const chosen = [...html.matchAll(/<option value="([^"]*)" (selected)?>/g)].filter((m) => m[2]);
    assert.equal(chosen.length, 1, html);
    return chosen[0][1];
  };
  const quality = (html) => /id="prq"[^>]*value="([^"]*)"/.exec(html)[1];
  const unset = {transcode_rate_mode:null, transcode_quality:null, transcode_rate_mode_default:"bitrate",
    transcode_rate_mode_default_encoder:"qsv", transcode_quality_default:22};
  const html = card(unset);
  assert.match(html, /Default \(per encoder\) — on this node, qsv uses bitrate/);
  assert.match(html, /id="prq"[^>]* disabled>/, "the quality value is inert outside Quality mode");
  assert.match(html, /placeholder="family default \(22\)"/);
  assert.match(html, /FOOT:saveRateControl/);
  // A Save that never touched the control sends the clear, never a bitrate pin.
  assert.deepEqual(request(selected(html), quality(html)), {transcode_rate_mode:null, transcode_quality:null});
  for (const [mode, q] of [["bitrate", null], ["quality", 21]]) {
    const explicit = card({...unset, transcode_rate_mode:mode, transcode_quality:q});
    assert.deepEqual(request(selected(explicit), quality(explicit)), {transcode_rate_mode:mode, transcode_quality:q});
  }
  assert.doesNotMatch(card({...unset, transcode_rate_mode:"quality", transcode_quality:21}), /id="prq"[^>]* disabled>/);

  const calls = [];
  const fields = {prc:{value:""}, prq:{value:""}, rcerr:{textContent:""}, rccard:{outerHTML:""}};
  const save = new Function("api","document","cacheSettings","toast","setCardSaved","rateControlCard","rateControlRequest",
    `${shippedSource("saveRateControl")}\nreturn saveRateControl;`)(
    async (path, opts) => { calls.push([path, opts.method, opts.body]); return unset; },
    {getElementById:(id) => fields[id]}, () => {}, () => {}, () => {}, (s) => `rerendered:${s.transcode_rate_mode}`, request);
  await save({disabled:false});
  assert.deepEqual(calls, [["/settings", "PUT", {transcode_rate_mode:null, transcode_quality:null}]]);
  assert.equal(fields.rccard.outerHTML, "rerendered:null");
  assert.equal(fields.rcerr.textContent, "");
});

test("Default plus a typed value sends {null, null}", async () => {
  const request = new Function(`${shippedSource("rateControlRequest")}\nreturn rateControlRequest;`)();
  // `effective_for` reads the quality only when the mode resolves to Quality,
  // so outside Quality a value changes no output — but it would move the
  // speculative key's quality component and cancel queued rows cluster-wide.
  assert.deepEqual(request("", "22"), {transcode_rate_mode:null, transcode_quality:null});
  assert.deepEqual(request("bitrate", "22"), {transcode_rate_mode:"bitrate", transcode_quality:null});
  assert.deepEqual(request("quality", "22"), {transcode_rate_mode:"quality", transcode_quality:22});

  const calls = [];
  const fields = {prc:{value:""}, prq:{value:"22", disabled:false}, rcerr:{textContent:""}, rccard:{outerHTML:""}};
  const save = new Function("api","document","cacheSettings","toast","setCardSaved","rateControlCard","rateControlRequest",
    `${shippedSource("saveRateControl")}\nreturn saveRateControl;`)(
    async (path, opts) => { calls.push(opts.body); return {}; },
    {getElementById:(id) => fields[id]}, () => {}, () => {}, () => {}, () => "", request);
  await save({disabled:false});
  assert.deepEqual(calls, [{transcode_rate_mode:null, transcode_quality:null}]);

  const changed = new Function("document", `${shippedSource("rateControlModeChanged")}\nreturn rateControlModeChanged;`)(
    {getElementById:(id) => fields[id]});
  changed({value:"bitrate"});
  assert.deepEqual([fields.prq.disabled, fields.prq.value], [true, ""]);
  changed({value:"quality"});
  assert.equal(fields.prq.disabled, false);
});

test("the version stamp dates a release by its source date, not a compile time", () => {
  // built_at is SOURCE_DATE_EPOCH, else the commit time, else the compile
  // clock (crates/plurxd-version/build_support/source_date.rs). For an exact-tag
  // release it is the tagged commit's date, so the label must not say "built".
  const make = (server) => new Function("SERVER",
    `${shippedSource("sourceDateLabel")}\n${shippedSource("buildLabel")}\nreturn buildLabel;`)(server);
  const at = "2026-10-02T14:44:46Z";
  assert.equal(make({version:"0.3.0", build:"v0.3.0", built_at:at})(), "0.3.0 · dated 02 Oct 14:44Z");
  assert.equal(make({version:"0.3.0", build:"unknown", built_at:at})(), "0.3.0 · dated 02 Oct 14:44Z");
  assert.equal(make({version:"0.3.0", build:"v0.3.0-5-gabc", built_at:at})(), "0.3.0 · v0.3.0-5-gabc");
  const tag = new Function("esc",
    `${shippedSource("sourceDateLabel")}\n${shippedSource("buildTag")}\nreturn buildTag;`)(esc);
  const unstamped = tag({version:"0.3.0", build:"unknown", built_at:at});
  assert.match(unstamped, /\(unstamped · dated 02 Oct 14:44Z\)/);
  assert.doesNotMatch(unstamped, /build time|· built/);
});

test("tone-map probe failures stay collapsed beneath the selected pipeline", () => {
  const render = new Function("esc", `${shippedSource("toneMapHtml")}\nreturn toneMapHtml;`)(esc);
  const rejected = {pipeline:"vaapi",label:"GPU tone-map (VA-API)",passed:false,rejected:"Driver refused <HDR> & output"};
  for (const selected of ["libplacebo_vaapi", "cpu"]) {
    const label = selected === "cpu" ? "CPU tone-map" : "GPU tone-map (Vulkan / VA-API)";
    const html = render({ran:true,selected,selected_label:label,verdicts:[rejected,
      {pipeline:selected,label,passed:true}]});
    const disclosure = html.match(/<details\b([^>]*)>([\s\S]*?)<\/details>/);
    assert.ok(disclosure, "rejected probes remain available for diagnosis");
    assert.doesNotMatch(disclosure[1], /\bopen(?:\s|=|$)/, "probe details start collapsed");
    assert.match(disclosure[2], /<summary[^>]*>Probe details<\/summary>/);
    assert.ok(disclosure[2].includes("Driver refused &lt;HDR&gt; &amp; output"));
    const visible = html.replace(disclosure[0], "");
    assert.ok(visible.includes(label), "the selected pipeline stays visible");
    assert.doesNotMatch(visible, /Driver refused|GPU tone-map \(VA-API\)/);
    assert.equal(visible.includes("fell back"), selected === "cpu", "CPU fallback stays explicit");
  }
  assert.doesNotMatch(render({ran:true,selected:"libplacebo_vaapi",selected_label:"GPU tone-map (Vulkan / VA-API)",verdicts:[]}), /<details/,
    "no empty disclosure when no probe was rejected");
  assert.match(render({ran:false,selected:"cpu",verdicts:[{rejected:"software encoder"}]}), /software encoder/,
    "an unprobed node keeps its short explanation");
});

test("a Mac node reports the Metal tone-map through Mac video processing and never calls a missing build feature a fallback", () => {
  const render = new Function("esc", `${shippedSource("toneMapHtml")}\nreturn toneMapHtml;`)(esc);
  const vulkan = {pipeline:"libplacebo",label:"GPU tone-map (Vulkan)",passed:false,unavailable:true,
    rejected:"not available on this platform — this FFmpeg build has no vulkan support"};
  const metal = {pipeline:"vt_tonemap_metal",label:"GPU tone-map (Metal)",passed:true,speedup:2.16};
  // A passing Metal graph ends the race with node routing on the CPU chain.
  const tm = {ran:true,selected:"cpu",selected_label:"CPU tone-map",
    verdicts:[metal,vulkan,{pipeline:"cpu",label:"CPU tone-map",passed:true,speedup:1}]};
  const visible = (html) => html.replace(/<details\b[\s\S]*?<\/details>/, "");

  const off = render(tm, {enabled:false,hdr10_metal:{availability:"available",reason:"available"}});
  assert.match(visible(off), /^CPU tone-map /);
  assert.match(visible(off), /GPU tone-map \(Metal\) matched the CPU picture at 2\.16× the CPU chain; HDR uses it once Mac video processing is on in Settings → Developer/);
  assert.doesNotMatch(off, /fell back|Cannot allocate/);
  assert.match(off, /<details[\s\S]*GPU tone-map \(Vulkan\): not available on this platform — this FFmpeg build has no vulkan support/);
  assert.match(render(tm), /HDR uses it once Mac video processing is on/, "no Mac data reads as off");

  const on = render(tm, {enabled:true,hdr10_metal:{availability:"available",reason:"available"}});
  assert.match(visible(on), /^<span style="color:var\(--good\)">GPU tone-map \(Metal\)<\/span>/);
  assert.doesNotMatch(visible(on), /matched the CPU picture|fell back/);

  const refused = render(tm, {enabled:true,hdr10_metal:{availability:"unavailable",reason:"cpu_parity_failed"}});
  assert.match(visible(refused), /Mac video processing reports it unavailable \(cpu_parity_failed\)/);
  const pending = render(tm, {enabled:true,hdr10_metal:{availability:"pending",reason:"probe_pending"}});
  assert.match(visible(pending), /Mac video processing is still checking it/);

  const cpu = render({ran:true,selected:"cpu",selected_label:"CPU tone-map",verdicts:[vulkan]}, null);
  assert.doesNotMatch(cpu, /fell back/, "a candidate the build cannot express is not a fallback");
});

test("a standalone server keeps every local switch; cluster switches live only in Cluster", () => {
  const panels=developerPanels();
  const settings=Object.freeze({cluster_media_pool_enabled:true,cluster_session_takeover_enabled:true,
    cluster_clock_guard_enforced:true,bounded_replica_reads:true,backup_destination:"/backups",
    subtitle_cluster_sources:true,subtitle_stored_sources:true,subtitle_backfill:true,sharing_enabled:true});
  panels.server.cluster_enabled=false;
  const html=panels.developerPanel(settings,{items:[]});
  assert.doesNotMatch(html,/Cluster work|Portable cluster backup|Cluster clock guard|Cluster media placement|Local catalogue reads|Share stored subtitle tracks|href="#\/settings\/cluster"/);
  assert.doesNotMatch(html,/cinema-sharing-enabled/,"the sharing switch lives on Settings → Sharing, not Developer");
  assert.match(panels.analysisSettingsPanel(settings,null,{items:[]}),/TOG:subbackfill\|[^|]*\|[^|]*\|checked=true/,"so is backfill");
  assert.match(panels.liveTvPanel(settings,{items:[]}),/TOG:lt-enable\|/,"and the Live TV switch");
  assert.doesNotMatch(panels.liveTvPanel(settings,{items:[]}),/keep a ready voter majority/);
  panels.server.cluster_enabled=true;
  panels.server.cluster_advertisement=false; // Persisted member without an explicit advertised host.
  const clustered=panels.clusterSettingsSection({settings,developerReadiness:{items:[]}});
  assert.match(clustered,/Remote media placement[\s\S]*Shared subtitle tracks/);
  assert.match(panels.clusterBackupCard(settings,{items:[]}),/id="backup-destination"/);
  assert.match(clustered,/<input type="checkbox" id="subcluster" checked aria-label="Shared subtitle tracks">/,
    "moving a control never changes its saved value");
});

test("transcription readiness never overrides enable or disables Save", async () => {
  const helpers=["subtitleLanguageName","subtitleLanguageOptions","subtitleModelSize","subtitleModelOptions","subtitleModelEvidence","subtitleReason","subtitleTranscriptionForm"].map(shippedSource).join("\n");
  const form=new Function("esc",`${helpers} return subtitleTranscriptionForm;`)(esc);
  const missing={version:1,revision:"1",mode:"managed",enabled:true,model_id:"base",advanced:{command:"whisper-cli",model_path:""},language:"en",interval_mins:0};
  const html=form(missing);
  assert.match(html,/id="st-enabled" type="checkbox" checked/);
  assert.doesNotMatch(html,/<button[^>]*disabled[^>]*>Save/);
  assert.match(html,/Readiness never changes this saved choice/);
  const nodes={"subtitle-transcription-form":{isConnected:true,innerHTML:"",_subtitleSetup:{capture:{},edit:0,catalog:{models:[],workers:[]},revision:"1"}},"st-status":{isConnected:true,textContent:""},
    "st-enabled":{checked:true},"st-mode":{value:"managed"},"st-model-id":{value:"base"},"st-command":{value:"whisper-cli"},"st-model":{value:""},"st-language":{value:"en"},"st-interval":{value:"0"}};
  let request;
  const save=new Function("document","api","subtitleTranscriptionForm","subtitleUiCurrent","subtitleSetupPanel",`${shippedSource("saveSubtitleTranscription")} return saveSubtitleTranscription;`)(
    {getElementById:id=>nodes[id]},async(path,options)=>{request={path,...options};return missing;},form,()=>true,()=>nodes["subtitle-transcription-form"]);
  await save({isConnected:true,disabled:false});
  assert.equal(request.path,"/subtitle-transcription/managed");
  assert.equal(request.body.enabled,true);
  assert.equal(request.body.interval_mins,0);
  assert.equal(request.body.expected_revision,"1");
  assert.match(nodes["st-status"].textContent,/Saved/);
});

test("transcription queue refusal is not displayed as successful work", async () => {
  const status={isConnected:true,textContent:"",innerHTML:""},button={isConnected:true,disabled:false};
  const state={capture:{},options:{file_id:"42",source_size:"100",source_mtime:"10",model_id:"base",audio_tracks:[{index:0,language:"en",normalized_language:"en"}]},models:[{id:"base",languages:["en"]}]};
  const nodes={"subtitle-generate-42":{_subtitleGeneration:state},"sg-status-42":status,"sg-a-42":{value:"0"},"sg-l-42":{value:"en"}};
  let outcome="queue_full";
  const generate=new Function("document","api","subtitleGenerationCurrent","subtitleUiCurrent","subtitleReason","subtitleJobLink","subtitleGenerationLanguage","pollSubtitleGeneration","subtitleGenerationPanel","subtitleGenerationInput",`${shippedSource("submitSubtitleGeneration")}\nreturn submitSubtitleGeneration;`)(
    {getElementById:id=>nodes[id]},async()=>({outcome,job_id:"job-a",artifact_key:"artifact",file_id:"42",source_size:"100",source_mtime:"10"}),()=>true,()=>true,String,id=>`<a href="#/activity/jobs/${id}">Activity</a>`,track=>track.normalized_language,()=>{},id=>nodes[`subtitle-generate-${id}`],id=>nodes[id]);
  await generate("42",button);
  assert.match(status.textContent,/queue is full/);
  assert.equal(status.innerHTML,"");
  assert.equal(button.disabled,false);
  outcome="existing";
  await generate("42",button);
  assert.match(status.innerHTML,/already queued or running/);
  assert.match(status.innerHTML,/#\/activity\/jobs\/job-a/);
  assert.equal(button.disabled,false);
});

test("the census row only paints the census of the node Settings loaded", () => {
  const SETTINGS_DATA={sys:{node_id:"node-a",tone_map:{census:{state:"idle",node_id:"node-a"}}}};
  const mount={innerHTML:"",querySelector:()=>null,insertAdjacentHTML(_where,html){this.innerHTML+=html;}};
  const paint=new Function("SETTINGS_DATA","document","toneMapCensusHtml",
    `${shippedSource("censusFromThisNode")}\n${shippedSource("paintToneMapCensus")}\nreturn paintToneMapCensus;`)(
    SETTINGS_DATA,{getElementById:()=>mount},c=>`STATE:${c.state}`);
  paint({state:"running",node_id:"node-b"});
  assert.equal(SETTINGS_DATA.sys.tone_map.census.state,"idle","another node's census is not stored as this one's");
  assert.match(mount.innerHTML,/Another node answered/);
  paint({state:"running",node_id:"node-a"});
  assert.equal(SETTINGS_DATA.sys.tone_map.census.state,"running");
  assert.equal(mount.innerHTML,"STATE:running");
});

test("the tone-map census row is attributable and stoppable", () => {
  const sources = ["fmtAgo", "censusMount", "toneMapCensusHtml", "toneMapCensusResultHtml", "toneMapHtml"]
    .map(shippedSource).join("\n");
  const {toneMapHtml, toneMapCensusHtml} = new Function("esc",
    `${sources}\nreturn {toneMapHtml, toneMapCensusHtml};`)(esc);
  const key = {ffmpeg_version:"ffmpeg version 8.1.3", encoder_family:"qsv", gpu_device:"/dev/dri/renderD128"};
  // Idle: a Run control and the cost stated; no Stop.
  const idle = toneMapCensusHtml({state:"idle", key, result:null});
  assert.match(idle, /startToneMapCensus\(this\)">Run census</);
  assert.doesNotMatch(idle, /stopToneMapCensus/);
  assert.match(idle, /Uses the GPU/);
  // Queued and running say what they are doing and offer Stop, not Run.
  for (const state of ["queued", "running"]) {
    const html = toneMapCensusHtml({state, step:"vpp_qsv · maxcll-4000 <b>", candidate:"vpp_qsv", key, result:null});
    assert.match(html, /stopToneMapCensus\(this\)">Stop</, state);
    assert.doesNotMatch(html, /Run census/, state);
    assert.ok(html.includes("vpp_qsv · maxcll-4000 &lt;b&gt;"), "the step is shown, escaped");
  }
  // Yielding to playback is reported as such, not as a failure.
  const yielded = toneMapCensusHtml({state:"yielded", since:Date.now(), key, result:null});
  assert.match(yielded, /Yielded to playback/);
  assert.doesNotMatch(yielded, /Failed/);
  assert.match(toneMapCensusHtml({state:"failed", reason:"no <libx265>", key, result:null}), /Failed.*no &lt;libx265&gt;/s);
  // A result lists the baseline and every candidate per signal, with stills.
  const result = {key, noise_floor_zero:true,
    baseline:[{signal:"maxcll-1000", brightest_block_luma:235, noise_floor:0, still:"cpu-maxcll-1000.png"}],
    candidates:[
      {pipeline:"vpp_qsv", label:"GPU tone-map (QSV)", selected:true, signals:[
        {signal:"maxcll-1000", started:true, distance:{max:[9.5,2,1], p95:[4,1,0.5]}, brightest_block_luma:230, still:"vpp_qsv-maxcll-1000.png"}]},
      {pipeline:"tonemap_opencl", label:"GPU tone-map (OpenCL)", selected:false, signals:[
        {signal:"maxcll-1000", started:false, reason:"no OpenCL <device>"}]}]};
  const done = toneMapCensusHtml({state:"finished", since:Date.now(), key, result});
  assert.match(done, /Finished/);
  assert.match(done, /9\.5 \/ 2\.0 \/ 1\.0/);
  assert.match(done, /GPU tone-map \(QSV\) <span class="muted">\(selected\)/);
  assert.ok(done.includes("did not start: no OpenCL &lt;device&gt;"));
  assert.ok(done.includes("showCensusStill(this,&quot;vpp_qsv-maxcll-1000.png&quot;)"));
  assert.match(done, /noise floor 0/);
  // The row carries the census beneath the probe's own line, and only when the
  // server reports one.
  const tm = {ran:true, selected:"vpp_qsv", selected_label:"GPU tone-map (QSV)", verdicts:[]};
  assert.doesNotMatch(toneMapHtml(tm), /tone-map-census/);
  assert.match(toneMapHtml({...tm, census:{state:"idle", key, result:null}}), /id="tone-map-census"[\s\S]*Run census/);
});

main().then(() => {
  if (started !== finished) failures += started - finished;
  process.stdout.write(`${started - failures}/${started} passed\n`);
  process.exit(failures ? 1 : 0);
});

test("Cinema sharing reports current activation during rolling upgrade without a restart gate", () => {
  const requirements=[];
  const card=new Function("devReq",
    `${shippedSource("sharingReadinessHTML")} return readiness=>sharingReadinessHTML({readiness});`)(
      (readiness,item,id,title,detail)=>{
        requirements.push({id,title,detail});
        return readiness.items[0].requirements.find(row=>row.id===id)?.evidence || detail;
      });
  for(const ready of [false,true]) {
    const evidence=ready?"Current layout verified.":"Source activation is pending.";
    const html=card({items:[{id:"cinema_sharing",requirements:[{id:"source_activation",status:ready?"met":"unmet",evidence}]}]});
    assert.ok(html.includes(evidence));
    assert.ok(!html.includes("coordinated drained restart"));
  }
  const activation=requirements.find(row=>row.id==="source_activation");
  assert.equal(activation.title,"Current Source activation");
  assert.match(activation.detail,/cluster compatibility and authority checks/);
  assert.match(activation.detail,/coordinated restart is not required/);
  assert.match(activation.detail,/never changes your saved choice/);
});

test("Cinema sharing lists endpoint setup and unverified host network without gating the switch", () => {
  const requirements=[];
  const card=new Function("devReq",
    `${shippedSource("sharingReadinessHTML")} return readiness=>sharingReadinessHTML({readiness});`)(
      (readiness,item,id,title,detail)=>{requirements.push({id,detail});return detail;});
  const html=card({items:[]});
  // Readiness is advice only: the switch (sharingToggle) never reads it.
  assert.doesNotMatch(shippedSource("sharingToggle"),/readiness|devReq|DEVELOPER_READINESS/);
  assert.match(requirements.find(row=>row.id==="endpoints").detail,/Settings → Sharing/);
  assert.match(html,/Saved endpoints do not prove connectivity/);
  assert.match(requirements.find(row=>row.id==="network").detail,/host component/);
  assert.match(html,/Pairing still verifies the other Cinema/);
  assert.match(html,/your choice is saved even when setup needs attention/);
});




test("DV preferences stay independent and editable with unmet or unavailable readiness", () => {
  const panels=developerPanels();
  for(const readiness of [{items:[]},{unavailable:"Reading failed"},{items:[
    {id:"dolby_vision_hdr_processing",requirements:[{id:"dv_hdr_backend_reference",status:"unmet",evidence:"No qualified backend."}]},
    {id:"dolby_vision_fel_reencode",requirements:[{id:"dv_fel_backend_reference",status:"unmet",evidence:"No qualified authoring."}]}
  ]}]) {
    for(const hdr of [false,true]) for(const fel of [false,true]) {
      const html=panels.playbackPanel({dolby_vision_convert:false,dolby_vision_hdr_processing:hdr,dolby_vision_fel_reencode:fel},readiness);
      assert.match(html,new RegExp(`TOG:dv-hdr-processing\\|[^|]*\\|[^|]*\\|checked=${hdr}`));
      assert.match(html,new RegExp(`TOG:dv-fel-reencode\\|[^|]*\\|[^|]*\\|checked=${fel}`));
      assert.match(html,/FOOT:saveDolbyVisionHdrProcessing/);
      assert.match(html,/FOOT:saveDolbyVisionFelReencode/);
      assert.match(html,/Unsupported sources or processing failures use compatible playback/);
      assert.match(html,/Unsupported sources or processing failures keep the existing permitted conversion fallback/);
      assert.doesNotMatch(html,/not implemented in production yet|when qualified/);
      assert.match(html,/This preference never enables conversion by itself/);
      assert.match(html,/Qualified backend and reference/);
      for(const card of [/CARDHEAD:Dolby Vision processing[\s\S]*?FOOT:saveDolbyVisionHdrProcessing/,/CARDHEAD:FEL preservation[\s\S]*?FOOT:saveDolbyVisionFelReencode/]){
        const text=card.exec(html)[0];
        assert.match(text,/<details class="setdetails"><summary>Details<\/summary>/);
        assert.doesNotMatch(text,/<details[^>]* open|Leaves Developer when/);
      }
    }
  }
  for(const name of ["dolbyVisionHdrProcessingCard","dolbyVisionFelReencodeCard"])
    assert.doesNotMatch(shippedSource(name),/disabled|HDR10-E/);
});

test("F+ curve switches are four independent, advisory, default-off choices", async () => {
  const panels=developerPanels();
  for(const readiness of [{items:[]},{unavailable:"Reading failed"},{items:[
    {id:"dolby_vision_refit_apple",requirements:[{id:"refit_helper",status:"unmet",evidence:"No DV processing bundle on this node."}]}
  ]}]) {
    const html=panels.playbackPanel({dolby_vision_convert:false,dolby_vision_refit_apple:true},readiness);
    for(const [key,checked] of [["web",false],["apple",true],["android",false],["linux",false]])
      assert.match(html,new RegExp(`TOG:dv-refit-${key}\\|[^|]*\\|[^|]*\\|checked=${checked}`));
    assert.match(html,/FOOT:saveDolbyVisionRefit/);
    assert.match(html,/Readiness never prevents saving/);
    assert.match(html,/Delete this node's spool/);
  }
  const nodes={"dv-refit-card":{dataset:{revision:"0"},outerHTML:""},"dv-refit-error":{textContent:""}};
  for(const key of ["web","apple","android","linux"])nodes[`dv-refit-${key}`]={checked:key==="android"};
  const writes=[];
  const save=new Function("document","api","cacheSettings","dolbyVisionRefitCard","DEVELOPER_READINESS","toast","DV_REFIT_PLATFORMS",
    `${shippedSource("saveDolbyVisionRefit")}\nreturn saveDolbyVisionRefit;`)(
    {getElementById:key=>nodes[key]},
    async(path,request)=>{writes.push([path,request.method,request.body]);return request.body;},
    value=>value,settings=>`saved:${settings.dolby_vision_refit_android}`,{},()=>{},
    [["web","Web"],["apple","Apple"],["android","Android"],["linux","Linux"]]);
  await save({disabled:false});
  assert.deepEqual(writes,[["/settings","PUT",{dolby_vision_refit_web:false,dolby_vision_refit_apple:false,dolby_vision_refit_android:true,dolby_vision_refit_linux:false}]]);
  assert.equal(nodes["dv-refit-card"].outerHTML,"saved:true");
});

test("DV preference saves roundtrip either choice and preserve advisory failures", async () => {
  for(const [name,cardName,field,id] of [
    ["saveDisplayTargetHdr10","displayTargetHdr10Card","dolby_vision_display_target","dv-display-target"],
    ["saveDolbyVisionHdrProcessing","dolbyVisionHdrProcessingCard","dolby_vision_hdr_processing","dv-hdr-processing"],
    ["saveDolbyVisionFelReencode","dolbyVisionFelReencodeCard","dolby_vision_fel_reencode","dv-fel-reencode"]
  ]) {
    for(const readiness of [{unavailable:"Reading failed"},{items:[{id:field,requirements:[{status:"unmet"}]}]}]) {
      const writes=[],nodes={[id]:{checked:false},[`${id}-error`]:{textContent:""},[`${id}-card`]:{outerHTML:""}};
      let reject=false;
      const save=new Function("document","api","cacheSettings",cardName,"DEVELOPER_READINESS","toast",
        `${shippedSource(name)}\nreturn ${name};`)(
        {getElementById:key=>{assert.ok(key in nodes);return nodes[key];}},
        async(path,request)=>{assert.equal(request.method,"PUT");writes.push([path,request.body]);if(reject)throw new Error("Write failed");return {...request.body,dolby_vision_convert:false};},
        value=>value,(settings,evidence)=>{assert.equal(evidence,readiness);return `saved:${settings[field]}`;},readiness,()=>{});
      for(const enabled of [true,false]) {
        nodes[id].checked=enabled;const button={disabled:false};await save(button);
        assert.deepEqual(writes.at(-1),["/settings",{[field]:enabled}]);
        assert.equal(nodes[`${id}-card`].outerHTML,`saved:${enabled}`);
        assert.equal(button.disabled,false);
      }
      reject=true;const button={disabled:false};await save(button);
      assert.equal(nodes[`${id}-error`].textContent,"Write failed");
      assert.equal(nodes[`${id}-card`].outerHTML,"saved:false");
      assert.equal(button.disabled,false);
    }
  }
});


test("DV preference responses preserve newer edits and replacement cards", async () => {
  for(const [name,cardName,field,id] of [
    ["saveDisplayTargetHdr10","displayTargetHdr10Card","dolby_vision_display_target","dv-display-target"],
    ["saveDolbyVisionHdrProcessing","dolbyVisionHdrProcessingCard","dolby_vision_hdr_processing","dv-hdr-processing"],
    ["saveDolbyVisionFelReencode","dolbyVisionFelReencodeCard","dolby_vision_fel_reencode","dv-fel-reencode"]
  ]) {
    for(const change of ["edit","replace","leave"]) {
      const card={dataset:{revision:"1"},outerHTML:"unsaved"};
      const replacement={dataset:{revision:"0"},outerHTML:"new page"};
      const nodes={[id]:{checked:true},[`${id}-error`]:{textContent:""},[`${id}-card`]:card};
      let resolve,requested,cached;
      const pending=new Promise(done=>{resolve=done;});
      const save=new Function("document","api","cacheSettings",cardName,"DEVELOPER_READINESS","toast",
        `${shippedSource(name)}\nreturn ${name};`)(
        {getElementById:key=>nodes[key]},
        (_path,request)=>{requested=request.body;return pending;},
        value=>{cached=value;return value;},()=>"saved:true",{},()=>{});
      const button={disabled:false};const work=save(button);
      assert.deepEqual(requested,{[field]:true});
      if(change==="edit"){nodes[id].checked=false;card.dataset.revision="2";}
      if(change==="replace")nodes[`${id}-card`]=replacement;
      if(change==="leave")nodes[`${id}-card`]=null;
      resolve({[field]:true});await work;
      assert.equal(cached[field],true,"the confirmed write refreshes shared settings");
      assert.equal(card.outerHTML,"unsaved","an earlier reply cannot erase a newer draft");
      assert.equal(replacement.outerHTML,"new page","a reply cannot repaint a replacement card");
      if(change==="edit")assert.equal(nodes[id].checked,false);
      assert.equal(button.disabled,false);
    }
  }
});

test("Mac processing exposes every independent implemented graph while preserving the enabled choice", () => {
  const requirements=[];let enabled;
  const card=new Function("setCard","cardHead","togRow","devReq","setCardFoot",
    `${shippedSource("macosVideoProcessingCard")} return macosVideoProcessingCard;`)(
      value=>value,()=>"",(id,title,detail,choice)=>{enabled=choice;return detail;},
      (readiness,item,id,title,detail)=>{requirements.push({id,title,detail});return detail;},
      ()=>"");
  const html=card({macos_video_processing_enabled:true},{items:[]});
  assert.equal(enabled,true,"missing compatibility never overrides saved enable");
  for(const id of ["effective_encoder","sdr_scale","hdr10_metal","hlg_metal","subtitle_burns","deinterlace","dolby_vision","live_upload"])
    assert.ok(requirements.some(row=>row.id===id),id);
  assert.match(html,/Live TV keeps H264 output/);
  assert.equal(requirements.find(row=>row.id==="subtitle_burns").title,"SDR, HDR10 and HLG subtitle burns");
  assert.match(requirements.find(row=>row.id==="deinterlace").detail,/HDR interlaced sources keep the existing processing path/);
  assert.doesNotMatch(html,/Dolby Vision, HLG, burns and interlaced sources retain their existing routes/);
});

test("Source launch verification is gone from the System page while its endpoint stays",()=>{
  // Owner decision 2026-12-04: removed from Settings → System, not moved to
  // Developer. The read-only endpoint and its Prometheus metric remain.
  assert.doesNotMatch(SHIPPED_UI, /Source launch verification|sourceLaunch|source-launch|reloadSourceLaunch|SETTINGS_SOURCE_LAUNCH_EPOCH/);
  const routes = fs.readFileSync(path.join(__dirname, "..", "..", "crates", "plurxd-http", "src", "http", "mod.rs"), "utf8");
  assert.match(routes, /\.route\("\/developer\/source-launch", get\(developer::source_launch\)\)/);
});

test("HTTPS card keeps exact node revision, env ownership, public facts and a token-free IPv6 link",()=>{
  const url=new Function("location",`${shippedSource("httpsConnectionUrl")}\nreturn httpsConnectionUrl;`)({href:"http://user:secret@[::1]:32400/path?token=SECRET#/settings/developer"});
  assert.equal(url({active:{enabled:true,port:32443}}),"https://[::1]:32443/");
  assert.equal(url({active:{enabled:false,port:32443}}),null);
  assert.equal(url({active:{enabled:true,port:32443}},"https://media.example:8443/settings?token=SECRET"),"https://media.example:8443/");
  assert.equal(url({active:{enabled:true,port:32443}},"https://media.example/settings"),"https://media.example/");
  const render=new Function("esc","httpsConnectionUrl",`${shippedSource("resourceRow")}\n${shippedSource("resourceKv")}\n${shippedSource("httpsSettingsCard")}\nreturn httpsSettingsCard;`)(esc,url);
  const value={node_id:'node"local',revision:"9007199254740993",saved:{enabled:false,port:32443,cert_file:"",key_file:"",sans:["localhost"]},desired:{enabled:true,port:32443,cert_file:"",key_file:"",sans:["localhost"]},active:{enabled:false,port:32443,cert_file:"",key_file:"",sans:["localhost"]},restart_required:true,overrides:["port"],durability_confirmed:false};
  const html=render(value);
  assert.match(html,/node&quot;local/);assert.match(html,/9007199254740993/);
  assert.match(html,/id="https-port"[^>]* disabled/);assert.match(html,/id="https-enabled"[^>]* checked/);
  assert.match(html,/Turns on at next restart/);
  assert.match(html,/require this node to restart/);assert.match(html,/server or inside its container/);
  assert.match(html,/Set by this node’s environment and locked here: port/);
  assert.match(html,/directory sync/);assert.doesNotMatch(html,/Leaves Developer when|physical-device qualification/);
  assert.doesNotMatch(html,/PRIVATE KEY|token=|Download the public/);
  assert.match(html,/<div class="system-runline system-https-save" hidden>/,"Save appears only once the form changes");
  value.active.enabled=true;value.certificate={mode:"generated",expires_at_seconds:1900000000,sha256:"abc",sans:["localhost"]};
  assert.match(render(value),/onclick="downloadHttpsCertificate\(this\)">Download the public certificate chain/);
  assert.match(render(value),/unverified HTTPS address/);
  assert.match(render(value),/On · restart to apply saved changes/);
  assert.match(render(value),/<div class="system-heading"><h2><label class="system-https-head" for="https-enabled">HTTPS<\/label><\/h2>/,"the switch's label is the name, not the whole header");
  assert.doesNotMatch(render(value),/<label[^>]*>\s*<h2/,"a label never wraps a heading");
});

test("HTTPS while off is the name and its switch, and still shows its environment lock and error mount",()=>{
  const render=new Function("esc","httpsConnectionUrl",`${shippedSource("resourceRow")}\n${shippedSource("resourceKv")}\n${shippedSource("httpsSettingsCard")}\nreturn httpsSettingsCard;`)(esc,()=>null);
  const config=enabled=>({enabled,port:8443,cert_file:"",key_file:"",sans:["cinema.lan"]});
  const off={node_id:"n",revision:"3",saved:config(false),desired:config(false),active:config(false),certificate:null,restart_required:false,overrides:[]};
  const html=render(off);
  assert.match(html,/class="card system-card system-https system-compact"/);
  assert.match(html,/<label class="system-flatrow system-https-head"><span>HTTPS<\/span><input id="https-enabled" type="checkbox" aria-label="Use HTTPS for connections to this node">/);
  assert.match(html,/<div class="system-https-config" hidden>/,"configuration stays hidden while off");
  assert.match(html,/<div class="err" id="https-error" role="alert"><\/div>/);
  assert.doesNotMatch(html,/>Off<|Saved and running|data-https=|Inactive/);
  const locked=render({...off,overrides:["enabled","sans"]});
  assert.match(locked,/id="https-enabled"[^>]* disabled/);
  assert.ok(locked.indexOf("locked here: enabled, sans")<locked.indexOf('class="system-https-config"'),"the lock notice is visible while off");
  const turningOff=render({...off,active:{...config(true)},saved:config(false),certificate:{mode:"generated",expires_at_seconds:1900000000,sha256:"abc",sans:["cinema.lan"]},restart_required:true});
  assert.match(turningOff,/Turns off at next restart/);
  assert.doesNotMatch(turningOff,/system-compact/);
  const own=render({...off,desired:{...config(true),cert_file:"/etc/c.pem",key_file:"/etc/k.pem"}});
  assert.match(own,/<option value="own" selected>/);
  assert.match(own,/<div class="system-preference" data-https-generated hidden>/,"only the relevant certificate fields show");
  assert.match(own,/<div data-https-own>/);
  assert.match(render(null,"offline"),/HTTPS settings are unavailable: offline[^]*onclick="reloadHttpsSettings\(this\)"/);
});

test("HTTPS shows Save only while the form differs, and a self-signed choice sends no certificate paths",()=>{
  const card={querySelector:selector=>parts[selector]};
  const parts={".system-https-config":{hidden:true},"[data-https-own]":{hidden:true},"[data-https-generated]":{hidden:false},".system-https-save":{hidden:true}};
  const nodes={"system-https":card,"https-enabled":{checked:false},"https-port":{value:"8443"},"https-cert-mode":{value:"generated"},"https-cert":{value:""},"https-key":{value:""},"https-sans":{value:"cinema.lan"}};
  const snapshot={desired:{enabled:false,port:8443,cert_file:"",key_file:"",sans:["cinema.lan"]},overrides:[]};
  const h=new Function("document","SETTINGS_DATA",`${shippedSource("httpsFormDesired")}\n${shippedSource("httpsFormChanged")}\nreturn {changed:httpsFormChanged,desired:httpsFormDesired};`)(
    {getElementById:id=>nodes[id]},{https:snapshot});
  h.changed();assert.equal(parts[".system-https-save"].hidden,true);
  nodes["https-enabled"].checked=true;h.changed();
  assert.equal(parts[".system-https-config"].hidden,false);assert.equal(parts[".system-https-save"].hidden,false);
  nodes["https-enabled"].checked=false;h.changed();
  assert.equal(parts[".system-https-save"].hidden,true,"back to the loaded values hides Save");
  const on={desired:{enabled:true,port:8443,cert_file:"/etc/c.pem",key_file:"/etc/k.pem",sans:["cinema.lan"]},overrides:[]};
  Object.assign(nodes,{"https-enabled":{checked:true},"https-cert-mode":{value:"own"},"https-cert":{value:"/etc/c.pem"},"https-key":{value:"/etc/k.pem"}});
  assert.equal(JSON.stringify(h.desired(on)),JSON.stringify(on.desired));
  nodes["https-enabled"].checked=false;
  assert.equal(h.desired(on).enabled,false,"switching HTTPS off is a saveable change");
  nodes["https-cert-mode"].value="generated";
  assert.deepEqual([h.desired(on).cert_file,h.desired(on).key_file],["",""]);
  assert.equal(h.desired({...on,overrides:["cert_file","key_file"]}).cert_file,"/etc/c.pem","environment-owned paths are sent unchanged");
});

test("HTTPS reads cannot overwrite a newer successful PUT or paint errors after a newer PUT",async()=>{
  for(const failure of [false,true]){
  let resolveRead,rejectRead,request;
  const before={node_id:"node-one",revision:"9007199254740993",desired:{enabled:false,port:32443,cert_file:"",key_file:"",sans:["localhost"]},overrides:["port"]};
  const saved={...before,revision:"9007199254740994"};
  const mount={innerHTML:"old"};const error={textContent:""};
  const nodes={"settings-https":mount,"https-error":error,"https-enabled":{checked:true},"https-port":{value:"1"},"https-cert":{value:""},"https-key":{value:""},"https-sans":{value:"localhost"}};
  const harness=new Function("document","api","settingsCurrent","applyHttpsSettings","toast",`
    let SETTINGS_HTTPS_EPOCH=0;const PAGE_RENDER_GENERATION=1;
    const SETTINGS_DATA={https:arguments[5]},SETTINGS_LOADED=new Set(),SETTINGS_LOADS=new Map();
    const SETTINGS_ENDPOINTS={https:()=>arguments[6]()};
    ${shippedSource("loadSettingsKey")}
    ${shippedSource("httpsFormDesired")}
    ${shippedSource("saveHttpsSettings")}
    return {read:()=>loadSettingsKey("https",1),save:saveHttpsSettings,data:SETTINGS_DATA};
  `)({getElementById:id=>nodes[id]},async(path,options)=>{assert.equal(path,"/system/https");request=options.body;return saved;},()=>true,value=>{mount.innerHTML=value.revision;},()=>{},before,()=>new Promise((done,reject)=>{resolveRead=done;rejectRead=reject;}));
  const oldRead=harness.read().catch(error=>error);
  await harness.save({disabled:false});
  assert.equal(request.revision,"9007199254740993");assert.equal(request.node_id,"node-one");
  assert.equal(request.desired.port,32443,"env-owned input must be sent unchanged");
  assert.equal(request.desired.enabled,true);
  if(failure)rejectRead(Error("obsolete GET failed"));else resolveRead(before);
  const stale=await oldRead;
  assert.equal(stale.staleHttps,true);assert.equal(harness.data.https,saved);assert.equal(mount.innerHTML,saved.revision);
  }
});

test("HTTPS obsolete PUT completions cannot replace a newer reload or save",async()=>{
  for(const saveAgain of [false,true])for(const failure of [false,true]){
    const before={node_id:"node-one",revision:"9007199254740993",desired:{enabled:false,port:32443,cert_file:"",key_file:"",sans:["localhost"]},overrides:[]};
    const committed={...before,revision:"9007199254740994",desired:{...before.desired,enabled:true}};
    const reloaded=saveAgain?committed:{...before,node_id:"node-two",revision:"0",desired:{...before.desired,port:34443}};
    const saved={...committed,revision:"9007199254740995",desired:{...committed.desired,enabled:false,port:32444}};
    const effects=[],mount={innerHTML:"initial"},error={textContent:""};
    const nodes={"settings-https":mount,"https-error":error,"https-enabled":{checked:true},"https-port":{value:"32443"},"https-cert":{value:""},"https-key":{value:""},"https-sans":{value:"localhost"}};
    const button=name=>{let disabled=false;return Object.defineProperty({},"disabled",{get:()=>disabled,set:value=>{disabled=value;effects.push(["button",name,value]);}});};
    let resolveOld,rejectOld,calls=0;
    const harness=new Function("document","api","settingsCurrent","applyHttpsSettings","toast",`
      let SETTINGS_HTTPS_EPOCH=0;const PAGE_RENDER_GENERATION=1;
      const SETTINGS_DATA={https:arguments[5]},SETTINGS_LOADED=new Set(["https"]),SETTINGS_LOADS=new Map();
      const SETTINGS_ENDPOINTS={https:async()=>arguments[6]};
      ${shippedSource("loadSettingsKey")}
      ${shippedSource("loadHttpsCard")}
      ${shippedSource("reloadHttpsSettings")}
      ${shippedSource("httpsFormDesired")}
    ${shippedSource("saveHttpsSettings")}
      return {save:saveHttpsSettings,reload:reloadHttpsSettings,data:SETTINGS_DATA,epoch:()=>SETTINGS_HTTPS_EPOCH};
    `)({getElementById:id=>nodes[id]},(path,options)=>{
      assert.equal(path,"/system/https");assert.equal(options.method,"PUT");
      if(++calls===1)return new Promise((resolve,reject)=>{resolveOld=resolve;rejectOld=reject;});
      assert.equal(options.body.node_id,"node-one");assert.equal(options.body.revision,committed.revision);
      assert.equal(options.body.desired.port,32444);return Promise.resolve(saved);
    },()=>true,value=>{
      effects.push(["paint",value.node_id,value.revision]);
      mount.innerHTML=value.node_id+":"+value.revision+":"+value.desired.port;
      nodes["https-enabled"].checked=value.desired.enabled;nodes["https-port"].value=String(value.desired.port);
      error.textContent="";
    },message=>effects.push(["toast",message]),before,reloaded);
    const oldButton=button("old"),oldSave=harness.save(oldButton);
    await harness.reload(button("reload"));
    let latest=reloaded;
    if(saveAgain){
      nodes["https-enabled"].checked=false;nodes["https-port"].value="32444";
      await harness.save(button("new"));latest=saved;
    }
    assert.equal(harness.data.https,latest);
    const markup=mount.innerHTML,epoch=harness.epoch(),priorEffects=effects.slice();
    error.textContent="newer operation status";
    if(failure)rejectOld(Object.assign(Error("obsolete PUT failed"),{status:409}));else resolveOld(committed);
    await oldSave;
    assert.equal(harness.data.https,latest,"obsolete PUT must not replace the newer node/revision/settings");
    assert.equal(mount.innerHTML,markup,"obsolete PUT must not repaint the current card");
    assert.equal(harness.epoch(),epoch,"obsolete PUT must not supersede newer operations");
    assert.deepEqual(effects,priorEffects,"obsolete PUT must not paint, toast or modify buttons");
    assert.equal(error.textContent,"newer operation status","obsolete rejection must not replace newer feedback");
    assert.equal(calls,saveAgain?2:1);
  }
});

test("HTTPS isolated loader ignores late navigation and reports its own failure",async()=>{
  let resolve,generation=1,paints=[];
  const load=new Function("loadSettingsKey","settingsCurrent","applyHttpsSettings",`${shippedSource("loadHttpsCard")} return loadHttpsCard;`)(
    ()=>new Promise(done=>{resolve=done;}),expected=>expected===generation,(...args)=>paints.push(args));
  const pending=load(1);generation=2;resolve({node_id:"old"});await pending;assert.equal(paints.length,0);
  const fail=new Function("loadSettingsKey","settingsCurrent","applyHttpsSettings",`${shippedSource("loadHttpsCard")} return loadHttpsCard;`)(
    async()=>{throw Error("local read failed");},()=>true,(...args)=>paints.push(args));
  await fail(2);assert.deepEqual(paints,[[null,"local read failed"]]);
});

test("System keeps its read error and Retry while loading only its independent HTTPS card",async()=>{
  const body={innerHTML:""};let localLoads=0,current=true,painted=0;
  const load=new Function("location","settingsManifest","loadSettingsKey","settingsCurrent","document","esc","httpsSettingsMount","loadHttpsCard","setPageFailure","setPagePhase","SETTINGS_DATA",`${shippedSource("loadSettingsTab")} return loadSettingsTab;`)(
    {hash:"#/settings/system"},()=>({required:["sys"],secondary:["https"]}),async()=>{throw Error("replicated settings unavailable");},()=>current,
    {getElementById:()=>body},esc,()=>'<div id="settings-https">local card</div>',async()=>{localLoads++;painted++;},()=>{},()=>{},{});
  assert.equal(await load(1,"system"),false);assert.equal(localLoads,1);assert.equal(painted,1);
  assert.match(body.innerHTML,/replicated settings unavailable/);assert.match(body.innerHTML,/retrySettingsTab/);assert.match(body.innerHTML,/settings-https/);
  current=false;await load(1,"system");assert.equal(localLoads,1,"stale required failure must never mount local controls");
});

test("HTTPS save conflicts require explicit reload and certificate download stays authenticated on this origin",async()=>{
  const nodes={"settings-https":{},"https-error":{textContent:""},"https-enabled":{checked:false},"https-port":{value:"32443"},"https-cert":{value:""},"https-key":{value:""},"https-sans":{value:"localhost"}};
  let calls=0;
  const save=new Function("document","api","settingsCurrent",`
    let SETTINGS_HTTPS_EPOCH=0;const PAGE_RENDER_GENERATION=1;
    const SETTINGS_DATA={https:{node_id:"addressed-node",revision:"1",desired:{port:32443},overrides:[]}};
    ${shippedSource("httpsFormDesired")}
    ${shippedSource("saveHttpsSettings")} return saveHttpsSettings;`)(
      {getElementById:id=>nodes[id]},async()=>{calls++;throw Object.assign(Error("changed elsewhere"),{status:409});},()=>true);
  const button={disabled:false};await save(button);
  assert.equal(calls,1);assert.equal(button.disabled,false);assert.match(nodes["https-error"].textContent,/Reload this node/);
  let clicked=0,revoked,route,options;
  const link={click(){clicked++;}};
  const download=new Function("api","settingsCurrent","document","URL","PAGE_RENDER_GENERATION",`${shippedSource("downloadHttpsCertificate")}
return downloadHttpsCertificate;`)(
    async(path,request)=>{route=path;options=request;return {blob:async()=>"PUBLIC CERTIFICATE"};},()=>true,
    {createElement:()=>link,getElementById:id=>nodes[id]},
    {createObjectURL:blob=>{assert.equal(blob,"PUBLIC CERTIFICATE");return "blob:local-certificate";},revokeObjectURL:url=>{revoked=url;}},1);
  await download({disabled:false,isConnected:true});
  assert.equal(route,"/system/https/certificate");assert.deepEqual(options,{raw:true});
  assert.equal(clicked,1);assert.equal(link.href,"blob:local-certificate");assert.equal(revoked,link.href);
  assert.equal(link.download,"plurx-https-certificate.pem");
});

test("HTTPS unavailable card retries independently of replicated settings",async()=>{
  let calls=0;const paints=[];const value={node_id:"local-node",revision:"5"};
  const retry=new Function("applyHttpsSettings",`
    let SETTINGS_HTTPS_EPOCH=0;const PAGE_RENDER_GENERATION=1;
    const SETTINGS_DATA={},SETTINGS_LOADED=new Set(),SETTINGS_LOADS=new Map();
    const SETTINGS_ENDPOINTS={https:async()=>{if(++arguments[1].calls===1)throw Error("local unavailable");return arguments[2];}};
    const settingsCurrent=()=>true;
    ${shippedSource("loadSettingsKey")}
    ${shippedSource("loadHttpsCard")}
    ${shippedSource("reloadHttpsSettings")}
    return {first:()=>loadHttpsCard(1),retry:reloadHttpsSettings,data:SETTINGS_DATA};
  `)((...args)=>paints.push(args),{calls},value);
  await retry.first();assert.deepEqual(paints,[[null,"local unavailable"]]);
  await retry.retry({disabled:false});assert.deepEqual(paints,[[null,"local unavailable"],[value]]);
  assert.equal(retry.data.https,value);
});

test("storage domains save reports in effect",async()=>{
  const status={textContent:"",innerHTML:""},error={textContent:""};
  const roots={dataset:{loaded:"true",edited:"true"},querySelectorAll:()=>[
    {dataset:{library:"2",root:"/movies"},value:"nas-a"},
  ]};
  const elements={"storage-domain-roots":roots,"storage-domain-error":error,"storage-domain-status":status};
  const messages=[];
  const save=new Function("api","document","toast","esc",`${shippedSource("storageDomainsStatus")}\n${shippedSource("saveStorageDomains")}\nreturn saveStorageDomains;`)(
    async()=>({saved:true,revision:7,applied:true}),{getElementById:id=>elements[id]},message=>messages.push(message),esc,
  );
  await save({disabled:false});
  assert.equal(status.textContent,"Saved and in effect (revision 7).");
  assert.deepEqual(messages,["Storage domains saved and in effect"]);
  assert.equal(roots.dataset.edited,"false");
});

test("storage domains save reports pending readers and library jobs",async()=>{
  const status={textContent:"",innerHTML:""},error={textContent:""};
  const roots={dataset:{loaded:"true",edited:"true",libraries:JSON.stringify([{id:2,name:"Movies"}])},querySelectorAll:()=>[]};
  const elements={"storage-domain-roots":roots,"storage-domain-error":error,"storage-domain-status":status};
  const messages=[];
  const save=new Function("api","document","toast","esc",`${shippedSource("storageDomainsStatus")}\n${shippedSource("saveStorageDomains")}\nreturn saveStorageDomains;`)(
    async()=>({saved:true,revision:8,applied:false,pending:{revision:8,state:"pending"},waiting_on:[
      {holder_kind:"foreground",work_id:"reader-123456",node_id:"media1",resource_key:"source_io:nas-a",reason:"old_domain_reader"},
      {holder_kind:"foreground",work_id:"reader-2",node_id:"media2",resource_key:"source_io:nas-a",reason:"old_domain_reader",stuck:true},
      {holder_kind:"job",work_id:"job-123456",node_id:"lab3",library_id:2,reason:"library_job"},
    ],waiting_total:3}),
    {getElementById:id=>elements[id]},message=>messages.push(message),esc,
  );
  await save({disabled:false});
  assert.match(status.innerHTML,/Waiting on 2 readers on nas-a to finish before it takes effect\./);
  assert.match(status.innerHTML,/Waiting on 1 library job in Movies to finish before it takes effect\./);
  assert.match(status.innerHTML,/1 of the readers belongs to a process that is no longer running/);
  assert.match(status.innerHTML,/Playback and jobs keep their current budgets until then\./);
  assert.match(status.innerHTML,/Playback reader-/);
  assert.equal(error.textContent,"");
  assert.deepEqual(messages,["Storage domains saved — takes effect when current work finishes"]);
});

test("storage domains load marks pending roots",async()=>{
  const roots={dataset:{},innerHTML:""},status={textContent:"",innerHTML:""},error={textContent:""};
  const elements={"storage-domain-roots":roots,"storage-domain-error":error,"storage-domain-status":status};
  const load=new Function("api","document","esc",`${shippedSource("storageDomainsStatus")}\n${shippedSource("loadStorageDomains")}\nreturn loadStorageDomains;`)(
    async()=>({libraries:[{id:2,name:"Movies",paths:["/movies"]}],mappings:[],pending:{revision:9,state:"pending",mappings:[{library_id:2,root_path:"/movies",domain_id:"nas-b"}]},waiting_on:[],waiting_total:0}),
    {getElementById:id=>elements[id]},esc,
  );
  await load({disabled:false});
  assert.match(roots.innerHTML,/value="nas-b"/);
  assert.match(roots.innerHTML,/<span class="pill">pending · now Shared default<\/span>/);
  assert.match(status.innerHTML,/Saved \(revision 9\)\./);
  assert.match(roots.innerHTML,/oninput=/);
});

test("storage domains duplicate paused holder rows count once",async()=>{
  const status={textContent:"",innerHTML:""},error={textContent:""};
  const roots={dataset:{loaded:"true",edited:"true"},querySelectorAll:()=>[]};
  const elements={"storage-domain-roots":roots,"storage-domain-error":error,"storage-domain-status":status};
  const save=new Function("api","document","toast","esc",`${shippedSource("storageDomainsStatus")}\n${shippedSource("saveStorageDomains")}\nreturn saveStorageDomains;`)(
    async()=>({saved:true,revision:13,applied:false,pending:{revision:13,state:"pending"},waiting_on:[
      {holder_kind:"pause",work_id:"job-paused-123",fence:4,node_id:"lab2",resource_key:"source_io:nas-a",reason:"old_domain_reader"},
      {holder_kind:"pause",work_id:"job-paused-123",fence:4,node_id:"lab2",resource_key:"source_io:nas-a",reason:"old_domain_reader"},
    ],waiting_total:1}),
    {getElementById:id=>elements[id]},()=>{},esc,
  );
  await save({disabled:false});
  assert.match(status.innerHTML,/Waiting on 1 reader on nas-a to finish/);
  assert.equal((status.innerHTML.match(/Paused job/g)||[]).length,1,"duplicate diagnostics render one holder row");
  assert.doesNotMatch(status.innerHTML,/Waiting on 2 readers|Waiting on 2 holders/);
});

test("storage domains initial load has no synthetic saved revision",async()=>{
  const roots={dataset:{},innerHTML:""},status={textContent:"",innerHTML:""},error={textContent:""};
  const elements={"storage-domain-roots":roots,"storage-domain-error":error,"storage-domain-status":status};
  const load=new Function("api","document","esc",`${shippedSource("storageDomainsStatus")}\n${shippedSource("loadStorageDomains")}\nreturn loadStorageDomains;`)(
    async()=>({libraries:[],mappings:[],pending:null,waiting_on:[],waiting_total:0}),
    {getElementById:id=>elements[id]},esc,
  );
  await load({disabled:false});
  assert.equal(status.textContent,"Current storage domains are in effect.");
  assert.doesNotMatch(status.textContent,/revision 0/);
});

test("storage domains superseded asks to save again",async()=>{
  const roots={dataset:{},innerHTML:""},status={textContent:"",innerHTML:""},error={textContent:""};
  const elements={"storage-domain-roots":roots,"storage-domain-error":error,"storage-domain-status":status};
  let calls=0;
  const load=new Function("api","document","esc",`${shippedSource("storageDomainsStatus")}\n${shippedSource("loadStorageDomains")}\nreturn loadStorageDomains;`)(
    async()=>{calls++;return {libraries:[{id:2,name:"Movies",paths:["/movies"]}],mappings:[{library_id:2,root_path:"/movies",domain_id:"nas-a"}],pending:{revision:10,state:"superseded",mappings:[{library_id:2,root_path:"/movies",domain_id:"nas-b"}]},waiting_on:[],waiting_total:0};},
    {getElementById:id=>elements[id]},esc,
  );
  await load({disabled:false});
  assert.match(status.textContent,/Revision 10 was not applied: storage domains were changed from a node running an older version/);
  assert.match(status.textContent,/Check the roots below and save again\./);
  assert.match(roots.innerHTML,/value="nas-a"/,"superseded desired values are not staged as if they were saved");
  roots.dataset.edited="true";
  await load({disabled:false});
  assert.equal(calls,1,"reload does not overwrite unsaved root edits");
  assert.match(error.textContent,/unsaved edits/);
});

test("storage domains concurrent save reports the newer revision",async()=>{
  const status={textContent:"",innerHTML:""},error={textContent:""},roots={dataset:{loaded:"true",edited:"true"},querySelectorAll:()=>[]};
  const elements={"storage-domain-roots":roots,"storage-domain-error":error,"storage-domain-status":status},messages=[];
  const save=new Function("api","document","toast","esc",`${shippedSource("storageDomainsStatus")}\n${shippedSource("saveStorageDomains")}\nreturn saveStorageDomains;`)(
    async()=>({saved:true,revision:11,applied:false,pending:{revision:12,state:"pending"},waiting_on:[],waiting_total:0}),
    {getElementById:id=>elements[id]},message=>messages.push(message),esc,
  );
  await save({disabled:false});
  assert.match(status.textContent,/Your save \(revision 11\) was superseded by a newer save \(revision 12\)/);
  assert.doesNotMatch(status.textContent,/changed from a node running an older version/);
  assert.deepEqual(messages,[]);
});

test("storage domains stale root rejection allows explicit reload",async()=>{
  const status={textContent:"",innerHTML:""},error={textContent:""};
  const roots={dataset:{loaded:"true",edited:"true",libraries:JSON.stringify([{id:2,name:"Movies"}])},innerHTML:"",querySelectorAll:()=>[
    {dataset:{library:"2",root:"/removed"},value:"nas-a"},
  ]};
  const elements={"storage-domain-roots":roots,"storage-domain-error":error,"storage-domain-status":status};let gets=0;
  const api=async(path,opts)=>{if(opts&&opts.method==="PUT")throw Object.assign(new Error("Library root is stale"),{status:400});gets++;return {libraries:[{id:2,name:"Movies",paths:["/current"]}],mappings:[],pending:null};};
  const fns=new Function("api","document","toast","esc","confirm",`${shippedSource("storageDomainsStatus")}\n${shippedSource("saveStorageDomains")}\n${shippedSource("loadStorageDomains")}\nreturn {saveStorageDomains,loadStorageDomains};`)(api,{getElementById:id=>elements[id]},()=>{},esc,()=>true);
  await fns.saveStorageDomains({disabled:false});
  assert.equal(roots.dataset.reloadRequired,"true");
  assert.match(error.textContent,/Library root is stale/);
  await fns.loadStorageDomains({disabled:false});
  assert.equal(gets,1);
  assert.match(roots.innerHTML,/data-root="\/current"/);
  assert.equal(roots.dataset.edited,"false");
});

test("storage domains load discards a response after newer edits",async()=>{
  let resolveFetch,calls=0;
  const response=new Promise(resolve=>{resolveFetch=resolve;});
  const roots={dataset:{loaded:"true",edited:"false",editGeneration:"4"},innerHTML:"<input value=\"kept\">"};
  const status={textContent:"",innerHTML:""},error={textContent:""},elements={"storage-domain-roots":roots,"storage-domain-error":error,"storage-domain-status":status};
  const load=new Function("api","document","esc",`${shippedSource("storageDomainsStatus")}\n${shippedSource("loadStorageDomains")}\nreturn loadStorageDomains;`)(
    ()=>{calls++;return response;},{getElementById:id=>elements[id]},esc,
  );
  const button={disabled:false},request=load(button);
  roots.dataset.editGeneration="5";roots.dataset.edited="true";roots.innerHTML="<input value=\"newer edit\">";
  resolveFetch({libraries:[{id:2,name:"Movies",paths:["/movies"]}],mappings:[],pending:null});
  await request;
  assert.equal(roots.innerHTML,"<input value=\"newer edit\">","a late GET must not replace the user's current editor");
  assert.equal(roots.dataset.edited,"true");
  assert.equal(button.disabled,false);
  assert.match(status.textContent,/Roots changed while this response was pending/);
  await load(button);
  assert.equal(calls,1,"a later reload is blocked while the newer edits remain unsaved");
  assert.equal(roots.innerHTML,"<input value=\"newer edit\">");
});

test("storage domains save keeps edits made while the submitted snapshot is pending",async()=>{
  let resolveSave,gets=0;
  const response=new Promise(resolve=>{resolveSave=resolve;});
  const input={dataset:{library:"2",root:"/movies"},value:"nas-a"};
  const roots={dataset:{loaded:"true",edited:"true",editGeneration:"8",libraries:JSON.stringify([{id:2,name:"Movies"}])},innerHTML:"<input value=\"nas-a\">",querySelectorAll:()=>[input]};
  const status={textContent:"",innerHTML:""},error={textContent:""},elements={"storage-domain-roots":roots,"storage-domain-error":error,"storage-domain-status":status};
  const api=(path,options)=>{if(options&&options.method==="PUT")return response;gets++;return Promise.resolve({libraries:[],mappings:[],pending:null});};
  const fns=new Function("api","document","toast","esc",`${shippedSource("storageDomainsStatus")}\n${shippedSource("saveStorageDomains")}\n${shippedSource("loadStorageDomains")}\nreturn {saveStorageDomains,loadStorageDomains};`)(api,{getElementById:id=>elements[id]},()=>{},esc);
  const button={disabled:false},request=fns.saveStorageDomains(button);
  input.value="nas-b";roots.dataset.editGeneration="9";roots.dataset.edited="true";roots.innerHTML="<input value=\"nas-b\">";
  resolveSave({saved:true,revision:14,applied:true});
  await request;
  assert.equal(roots.dataset.edited,"true","the submitted response must not clear newer edits");
  assert.match(status.innerHTML,/response is for the submitted values\. Newer edits remain unsaved/);
  await fns.loadStorageDomains({disabled:false});
  assert.equal(gets,0,"a later load cannot erase the edits made during save");
  assert.equal(roots.innerHTML,"<input value=\"nas-b\">");
});

test("display targeting remains editable with unavailable or unmet advice",()=>{
  const panels=developerPanels();
  for(const readiness of [{unavailable:"offline"},{items:[{id:"dolby_vision_display_target",requirements:[{id:"dv_target_helper",status:"unmet",evidence:"helper absent"}]}]}]){
    for(const enabled of [false,true]){
      const html=panels.playbackPanel({dolby_vision_display_target:enabled},readiness);
      assert.match(html,new RegExp(`TOG:dv-display-target\\|[^|]*\\|[^|]*\\|checked=${enabled}`));
      assert.match(html,/FOOT:saveDisplayTargetHdr10/);
      assert.match(html,/<details class="setdetails"><summary>Details<\/summary>/);
      assert.doesNotMatch(html,/Leaves Developer when/);
      assert.match(html,/Pre-encodes and retained VOD stay master-only/);
    }
  }
  assert.doesNotMatch(shippedSource("displayTargetHdr10Card"),/disabled/);
});

test("Libraries exposes per-root caps and keeps node counts informational", async () => {
  assert.match(shippedSource("librariesPanel"), /\$\{sourceReadersCard\(settings\)\}\$\{storageDomainsCard\(\)\}/, "a normal setting beside storage budgets, not the Developer tab");
  const esc = value => String(value ?? "").replace(/[&<>"]/g, c => ({"&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;"})[c]);
  const effect = new Function(`${shippedSource("sourceReadersEffect")}\nreturn sourceReadersEffect;`)();
  assert.equal(effect({roots:[],nodes:[{node_id:"node-a",maintenance:4,live:0}],domains:[]}), "Saved — in effect.");
  assert.equal(effect({roots:[{root_id:"1/2F6D6E742F6D6F76696573",library_name:"Movies",root_path:"/mnt/movies",maintenance:3,readers:1,waiting_to_apply:true}],domains:[{domain_id:"nas",maintenance:2,readers:1,waiting_to_apply:true}]}),
    "Saved — Movies /mnt/movies is running 3 of 1; domain nas is running 2 of 1; applies as readers finish.");
  const rows = new Function("esc", `${shippedSource("sourceReadersRows")}\nreturn sourceReadersRows;`)(esc);
  const rootId = "1/2F6D6E742F6D6F76696573",legacyId="2/2F6D6E742F6C6567616379";
  const html = rows({source_readers_root_overrides:{[rootId]:4,[legacyId]:3},storage_domain_source_readers:{}},
    {roots:[{root_id:rootId,library_id:1,library_name:"Movies",root_path:"/mnt/movies",maintenance:1,live:0,readers:2}],nodes:[{node_id:"node-a",maintenance:1,live:0}],domains:[]},["nas"]);
  assert.match(html, /data-source-reader-root="1\/2F6D6E742F6D6F76696573"[\s\S]*Movies · \/mnt\/movies/);
  assert.match(html, /data-source-reader-root="2\/2F6D6E742F6C6567616379" data-source-reader-removed="true"><td>Removed library root · Source root<\/td>[\s\S]*placeholder="Clears on save"[^>]*disabled/, "stale overrides are non-editable and clear on save");
  assert.match(html, /Node \(informational\)[\s\S]*node-a[\s\S]*1 maintenance/);
  assert.match(html, /data-source-reader-domain="nas"[\s\S]*placeholder="Unlimited"/);
  const body = {};
  const elements = {"source-readers-per-root":{value:"1"},"source-readers-error":{textContent:""},"source-readers-status":{textContent:""}};
  const rootsIn = [{dataset:{sourceReaderRoot:rootId},querySelector:()=>({value:""})},{dataset:{sourceReaderRoot:legacyId,sourceReaderRemoved:"true"},querySelector:()=>({value:"3"})}];
  const domainsIn = [{dataset:{sourceReaderDomain:"nas"},querySelector:()=>({value:"2"})}];
  const toasts = [];
  const save = new Function("api","document","toast","cacheSettings","setCardSaved",`${shippedSource("sourceReadersEffect")}\n${shippedSource("saveSourceReaders")}\nreturn saveSourceReaders;`)(
    async (path, options) => { if (path === "/settings") { Object.assign(body, options.body); return {}; } return {source_capacity:{roots:[{root_id:rootId,library_name:"Movies",root_path:"/mnt/movies",maintenance:3,readers:1,waiting_to_apply:true}],domains:[]}}; },
    {getElementById:id=>elements[id],querySelectorAll:selector=>selector.includes("root")?rootsIn:domainsIn},
    text=>toasts.push(text), ()=>{}, ()=>{});
  await save(null);
  assert.deepEqual(body, {source_readers_per_root:1,source_readers_root_overrides:{[rootId]:null,[legacyId]:null},storage_domain_source_readers:{nas:2}});
  assert.match(elements["source-readers-status"].textContent, /Movies \/mnt\/movies is running 3 of 1; applies as readers finish/);
});
