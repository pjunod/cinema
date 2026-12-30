"use strict";

// The pure half of signing a device in from another one
// (docs/features/DEVICE-SIGN-IN.md): what a typed or scanned code means, where
// a sign-in lands, and what each poll answer does next.

const assert = require("node:assert/strict");
const fs = require("node:fs");

const file = (path) => fs.readFileSync(`crates/plurxd/src/web/${path}`, "utf8");
const auth = file("core/auth.js");
const postLogin = auth.slice(auth.indexOf("function postLoginHash("), auth.indexOf("// Every way in"));
const ui = new Function(
  "document",
  "window",
  `${file("pages/device-sign-in.js")}\n${postLogin}
   return {linkDeviceCode, linkDeviceCodeValid, linkDeviceCodeText, linkDeviceUrl,
     linkDeviceRoute, linkDeviceParse, deviceSignInNext, deviceSignInRetryDelay, postLoginHash};`,
)({ addEventListener() {} }, { addEventListener() {} });

// Codes: case, dashes and spaces are ignored; the alphabet has no 0, 1, I or O.
assert.equal(ui.linkDeviceCode(" k7qm-2x rd "), "K7QM2XRD");
assert.equal(ui.linkDeviceCode(null), "");
assert.equal(ui.linkDeviceCodeValid("K7QM2XRD"), true);
for (const bad of ["", "K7QM2XR", "K7QM2XRDD", "K7QM2XR0", "K7QM2XRO", "K7QM2XR!"]) {
  assert.equal(ui.linkDeviceCodeValid(bad), false, bad);
}
assert.equal(ui.linkDeviceCodeText("K7QM2XRD"), "K7QM-2XRD");

// The QR payload, and reading it back.
const url = ui.linkDeviceUrl("http://media1:8080", "K7QM-2XRD", "abc-123");
assert.equal(url, "http://media1:8080/#/link-device?code=K7QM2XRD&server=abc-123");
assert.deepEqual(ui.linkDeviceParse(url.slice(url.indexOf("#"))), { code: "K7QM2XRD", server: "abc-123" });
assert.deepEqual(ui.linkDeviceParse("#/link-device"), { code: "", server: "" });
assert.equal(ui.linkDeviceRoute("#/link-devices"), false);

// A sign-in keeps the link it was needed for, and nothing else.
for (const kept of ["#/link-device", "#/link-device?code=K7QM2XRD&server=a", "#/curator-consent?state=1"]) {
  assert.equal(ui.postLoginHash(kept), kept);
}
for (const dropped of ["", "#/settings", "#/link-devices"]) assert.equal(ui.postLoginHash(dropped), "#/");

// Poll answers.
const next = (reply, error = null, outlived = false) => ui.deviceSignInNext(reply, error, outlived);
assert.equal(next({ status: "pending" }), "pending");
assert.equal(next({ status: "scanned" }), "scanned");
assert.equal(next({ status: "denied" }), "denied");
assert.equal(next({ status: "expired" }), "restart");
assert.equal(next({ status: "approved", token: "t", user: {} }), "approved");
assert.equal(next({ status: "approved", token: "t", user: {} }, null, true), "approved");
assert.equal(next({ status: "approved" }), "restart");
assert.equal(next(null, { status: 404 }), "restart");
assert.equal(next(null, { status: 503 }), "wait");
assert.equal(next(null, new Error("offline")), "wait");
assert.equal(next(null, new Error("offline"), true), "restart");

assert.deepEqual([0, 30000, 60000].map(ui.deviceSignInRetryDelay), [30000, 60000, 60000]);

// The panel's request, run with a fake tab: kept for a reload, retried after a
// passing failure, and given up on only for a server without the route.
function tab(stored = new Map()) {
  const t = { calls: [], sent: [], timers: [], stored, answer: null, hidden: false, panel: false };
  const body = { innerHTML: "" };
  const element = () => ({ innerHTML: "", classList: { add() {}, remove() {} }, remove() { t.panel = false; }, appendChild() { t.panel = true; } });
  const center = element();
  const document = {
    get hidden() { return t.hidden; },
    addEventListener() {},
    createElement: element,
    querySelector: () => center,
    getElementById: (id) => id === "device-signin" ? (t.panel ? element() : null)
      : id === "device-signin-body" ? body : { getContext: () => null },
  };
  const sessionStorage = {
    getItem: (k) => stored.get(k) ?? null,
    setItem: (k, v) => stored.set(k, v),
    removeItem: (k) => stored.delete(k),
  };
  const run = new Function(
    "document", "window", "sessionStorage", "api", "setTimeout", "clearTimeout", "qrcodegen", "location", "SERVER", "APP_NAME", "esc",
    `let AUTH_GENERATION=0, TOKEN=null;\n${file("pages/qr-code.js")}\n${file("pages/device-sign-in.js")}
     return {deviceSignInShow, deviceSignInStart, deviceSignInStop};`,
  );
  Object.assign(t, run(
    document, { addEventListener() {} }, sessionStorage,
    async (path, options) => { t.calls.push(path); t.sent.push(options); return t.answer(path); },
    (fn, ms) => { t.timers.push({ fn, ms }); return t.timers.length; }, () => {},
    { QrCode: { Ecc: {}, encodeBinary: () => ({ size: 21, getModule: () => false }) } },
    { origin: "http://x", hash: "" }, { instance_id: "i" }, "Cinema", (s) => String(s),
  ));
  t.body = body;
  return t;
}
const settle = () => new Promise((resolve) => setImmediate(resolve));
const refused = (status) => () => { throw Object.assign(new Error("no"), { status }); };
const started = () => ({ id: "r1", secret: "s", code: "K7QM-2XRD", expires_in: 300, interval: 2 });

// The signed-in browser: its storage, visibility, card and timers.
function approver({ surface = "desktop" } = {}) {
  const t = { calls: [], timers: [], stored: new Map(), answer: null, hidden: false, card: null, renders: 0, listeners: [] };
  const location = { hash: "#/", origin: "http://x" };
  const confirm = { innerHTML: "", querySelectorAll: () => [] };
  const document = {
    get hidden() { return t.hidden; },
    addEventListener: (name, fn) => t.listeners.push(fn),
    createElement: () => ({ innerHTML: "", setAttribute() {}, remove() { t.card = null; } }),
    body: { appendChild: (node) => { t.card = node; } },
    getElementById: (id) => id === "nearby-signin" ? t.card
      : id === "device-signin-nearby" ? { checked: t.checked }
      : id === "link-device" ? confirm : null,
  };
  const localStorage = { getItem: (k) => t.stored.get(k) ?? null, setItem: (k, v) => t.stored.set(k, v) };
  const run = new Function(
    "document", "window", "location", "localStorage", "api", "setTimeout", "clearTimeout", "esc", "surfaceClass",
    "setCard", "cardHead", "togRow", "setCardFoot", "setCardSaved", "toast", "render", "layoutChrome",
    `let AUTH_GENERATION=1, TOKEN="t", ME={username:"paul"}, SERVER={instance_id:"i"}, PAGE_RENDER_GENERATION=1;\n${file("pages/device-sign-in.js")}
     return {deviceSignInNearbyStart, deviceSignInNearbyStop, deviceSignInNearbyPick, deviceSignInNearbyNotMe,
       deviceSignInNearbyCard, saveDeviceSignInNearby, viewLinkDevice};`,
  );
  Object.assign(t, run(
    document, { addEventListener() {} }, location, localStorage,
    async (path, options) => { t.calls.push({ path, options }); return t.answer(path, options); },
    (fn, ms) => { t.timers.push({ fn, ms }); return t.timers.length; }, () => {},
    (s) => String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;"), () => surface,
    (s) => s, (title) => title, (id, label, note, on) => `${id} ${label} ${on}`, () => "", () => {}, () => {},
    () => { t.renders++; }, () => {},
  ));
  t.location = location;
  t.confirm = confirm;
  t.visibility = (hidden) => { t.hidden = hidden; t.listeners.forEach((fn) => fn()); };
  t.tick = async () => { t.timers.at(-1).fn(); await settle(); };
  return t;
}
const waiting = (over = {}) => ({ id: "n1", device: "Den <TV>", expires_in: 200, choices: [12, 47, 83], ...over });
const listing = (...requests) => ({ requests, poll_after: 10 });

async function nearby() {
  // The new device shows the number only when the server sends one.
  for (const [match, shown] of [[47, true], [undefined, false]]) {
    const device = tab();
    device.answer = () => ({ ...started(), match });
    device.deviceSignInShow();
    await settle();
    assert.equal(/If another device asks, choose <b>47<\/b>/.test(device.body.innerHTML), shown);
    assert.equal(device.body.innerHTML.includes("devicematch"), shown);
    assert.equal(device.sent.at(-1).body.nearby, true);
  }

  // A listing puts up one card for the oldest request; picking right opens
  // the approval step.
  const right = approver();
  right.answer = () => listing(waiting(), waiting({ id: "n2", device: "Other" }));
  right.deviceSignInNearbyStart();
  right.deviceSignInNearbyStart();
  await settle();
  assert.equal(right.calls.length, 1, "a route paint does not poll again");
  assert.equal(right.calls[0].path, "/auth/device-sign-ins/nearby");
  assert.equal(right.timers.at(-1).ms, 10000);
  assert.match(right.card.innerHTML, /Signing in on Den &lt;TV>\?[\s\S]*Pick the number shown on that device\.[\s\S]*>12<[\s\S]*>47<[\s\S]*>83<[\s\S]*Not me/);
  assert.doesNotMatch(right.card.innerHTML, /Other/);
  right.answer = () => ({ id: "n1", device: "Den TV", address: "192.168.1.9", same_network: true, expires_in: 190 });
  await right.deviceSignInNearbyPick(47);
  assert.equal(right.calls.at(-1).path, "/auth/device-sign-ins/n1/claim");
  assert.deepEqual(right.calls.at(-1).options, { method: "POST", body: { number: 47 } });
  assert.equal(right.card, null);
  assert.equal(right.location.hash, "#/link-device");
  await right.viewLinkDevice(1);
  assert.match(right.confirm.innerHTML, /Sign in Den TV\?[\s\S]*paul[\s\S]*Approve/);

  // A wrong number says so, goes away, and that request is not offered again.
  const wrong = approver();
  wrong.answer = () => listing(waiting());
  wrong.deviceSignInNearbyStart();
  await settle();
  wrong.answer = () => { throw Object.assign(new Error("no"), { status: 409, code: "sign_in_match_wrong" }); };
  await wrong.deviceSignInNearbyPick(12);
  assert.equal(wrong.card.innerHTML, "<b>That number didn't match. Scan the code on that device instead.</b>");
  wrong.timers.at(-1).fn();
  assert.equal(wrong.card, null);
  wrong.answer = () => listing(waiting());
  wrong.visibility(false);
  await settle();
  assert.equal(wrong.card, null);

  // A wrong number moves on to the next one listed.
  const moving = approver();
  moving.answer = () => listing(waiting({ id: "w1" }), waiting({ id: "w2", device: "Second" }));
  moving.deviceSignInNearbyStart();
  await settle();
  moving.answer = () => { throw Object.assign(new Error("no"), { status: 409, code: "sign_in_match_wrong" }); };
  await moving.deviceSignInNearbyPick(12);
  moving.timers.at(-1).fn();
  assert.match(moving.card.innerHTML, /Signing in on Second\?/);
  assert.equal(moving.stored.has("plurx_nearby_muted_until"), false);

  // "Not me" retires that request only; with none left it mutes for ten
  // minutes. The server is told nothing.
  const muted = approver();
  muted.answer = () => listing(waiting({ id: "m1" }), waiting({ id: "m2", device: "Second" }));
  muted.deviceSignInNearbyStart();
  await settle();
  muted.deviceSignInNearbyNotMe();
  assert.match(muted.card.innerHTML, /Signing in on Second\?/);
  assert.equal(muted.stored.has("plurx_nearby_muted_until"), false);
  muted.deviceSignInNearbyNotMe();
  assert.equal(muted.card, null);
  assert.equal(muted.calls.length, 1);
  const until = Number(muted.stored.get("plurx_nearby_muted_until"));
  assert.ok(until - Date.now() > 590000 && until - Date.now() <= 600000);
  muted.answer = () => listing(waiting({ id: "m1" }), waiting({ id: "m3", device: "Third" }));
  await muted.tick();
  assert.equal(muted.card, null);
  muted.stored.set("plurx_nearby_muted_until", String(Date.now() - 1));
  await muted.tick();
  assert.match(muted.card.innerHTML, /Signing in on Third\?/);
  // A clock set back leaves a time too far ahead to be a mute.
  muted.stored.set("plurx_nearby_muted_until", String(Date.now() + 3600000));
  await muted.tick();
  assert.match(muted.card.innerHTML, /Third/);
  muted.stored.set("plurx_nearby_muted_until", String(Date.now() + 500000));
  await muted.tick();
  assert.equal(muted.card, null);
  muted.stored.delete("plurx_nearby_muted_until");

  // The card leaves with its request.
  await muted.tick();
  assert.notEqual(muted.card, null);
  muted.answer = () => listing();
  await muted.tick();
  assert.equal(muted.card, null);

  // A claim that lands after the prompt was turned off is declined.
  const gone = approver();
  gone.answer = () => listing(waiting({ id: "g1" }));
  gone.deviceSignInNearbyStart();
  await settle();
  let claimed;
  gone.answer = (path) => path.endsWith("/claim") ? new Promise((resolve) => { claimed = resolve; }) : null;
  const picking = gone.deviceSignInNearbyPick(47);
  gone.checked = false;
  gone.saveDeviceSignInNearby();
  claimed({ id: "g1" });
  await picking;
  assert.equal(gone.calls.at(-1).path, "/auth/device-sign-ins/g1/deny");
  assert.equal(gone.location.hash, "#/");

  // Off: no polling. Turning it on starts, turning it off stops.
  const off = approver();
  off.stored.set("plurx_nearby_offer", "off");
  off.answer = () => listing(waiting());
  off.deviceSignInNearbyStart();
  off.visibility(false);
  await settle();
  assert.equal(off.calls.length, 0);
  assert.match(off.deviceSignInNearbyCard(), /Offer to sign in nearby devices false/);
  off.checked = true;
  off.saveDeviceSignInNearby();
  await settle();
  assert.equal(off.calls.length, 1);
  assert.notEqual(off.card, null);
  off.checked = false;
  off.saveDeviceSignInNearby();
  assert.equal(off.card, null);
  off.timers.at(-1).fn();
  await settle();
  assert.equal(off.calls.length, 1);

  // A television never asks; a hidden tab waits.
  const tv = approver({ surface: "tv" });
  tv.deviceSignInNearbyStart();
  assert.equal(tv.calls.length, 0);
  const hidden = approver();
  hidden.answer = () => listing();
  hidden.hidden = true;
  hidden.deviceSignInNearbyStart();
  assert.equal(hidden.calls.length, 0);
  hidden.visibility(false);
  await settle();
  assert.equal(hidden.calls.length, 1);

  // `poll_after: null`, 401 and 404 stop until the tab comes back.
  for (const answer of [() => ({ requests: [], poll_after: null }), refused(401), refused(404)]) {
    const quiet = approver();
    quiet.answer = answer;
    quiet.deviceSignInNearbyStart();
    await settle();
    quiet.deviceSignInNearbyStart();
    assert.equal(quiet.calls.length, 1);
    assert.equal(quiet.timers.length, 0);
    quiet.visibility(true);
    quiet.visibility(false);
    await settle();
    assert.equal(quiet.calls.length, 2);
  }
  const busy = approver();
  busy.answer = refused(503);
  busy.deviceSignInNearbyStart();
  await settle();
  assert.equal(busy.timers.at(-1).ms, 30000);
}

async function main() {
  const first = tab();
  first.answer = started;
  first.deviceSignInShow();
  await settle();
  assert.equal(first.stored.size, 1);

  // A reload of the same tab reuses the request instead of starting another.
  const again = tab(first.stored);
  again.answer = () => ({ status: "scanned" });
  again.deviceSignInShow();
  assert.deepEqual(again.calls, []);
  assert.match(again.body.innerHTML, /K7QM-2XRD/);
  again.timers.at(-1).fn();
  await settle();
  assert.match(again.body.innerHTML, /Confirm on your other device[\s\S]*New code/);
  again.answer = () => ({ status: "denied" });
  again.timers.at(-1).fn();
  await settle();
  assert.equal(again.stored.size, 0, "a declined request is not kept");

  for (const status of [429, 503, undefined]) {
    const busy = tab();
    busy.answer = refused(status);
    busy.deviceSignInShow();
    await settle();
    assert.equal(busy.panel, true, `the panel survives ${status}`);
    assert.match(busy.body.innerHTML, /Getting a code/);
    assert.ok(busy.timers.at(-1).ms > 29000);
    busy.timers.at(-1).fn();
    await settle();
    assert.ok(busy.timers.at(-1).ms > 59000);
    busy.answer = started;
    busy.timers.at(-1).fn();
    await settle();
    assert.match(busy.body.innerHTML, /K7QM-2XRD/);
  }

  const old = tab();
  old.answer = refused(404);
  old.deviceSignInShow();
  await settle();
  assert.equal(old.panel, false);
  old.deviceSignInShow();
  assert.equal(old.calls.length, 1, "an older server is not asked twice");

  await nearby();

  // A sign-in that lands after another finished neither replaces the session
  // nor reports its failure; a plain wrong password still does.
  const source = auth.slice(auth.indexOf("// `generation` is the one"), auth.indexOf("// The first account"));
  const session = new Function(
    `let AUTH_GENERATION=0, TOKEN=null, AUTH_NOTICE="", ME=null; const location={hash:""};
     const localStorage={setItem(){}}; const deviceSignInStop=()=>{}, deviceSignInForget=()=>{}, render=()=>{};
     const refreshClientErrorReporterAuth=()=>{}, loadFeatures=async()=>{}, loadServerNode=async()=>{}, postLoginHash=()=>"#/";
     ${source}
     return {signInWith, completeSignIn, token:()=>TOKEN, bump:()=>{AUTH_GENERATION++;}};`,
  )();
  await assert.rejects(session.signInWith(async () => { session.bump(); throw new Error("wrong password"); }), /wrong password/);
  let late;
  const slow = session.signInWith(() => new Promise((resolve, reject) => { late = { resolve, reject }; }));
  assert.equal(await session.completeSignIn({ token: "device", user: {} }, 1), true);
  late.resolve({ token: "password", user: {} });
  await slow;
  assert.equal(session.token(), "device");
  const failing = session.signInWith(async () => { session.bump(); throw new Error("stale"); });
  await failing;

  // Leaving the question unanswered declines it.
  const approver = file("pages/device-sign-in.js");
  assert.match(approver, /addEventListener\("pagehide",linkDeviceRelease\)/);
  assert.match(file("router.js"), /linkDeviceRelease\(\)/);
  console.log("device-sign-in: ok");
}
main().catch((error) => { console.error(error); process.exit(1); });
