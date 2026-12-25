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
  const t = { calls: [], timers: [], stored, answer: null, hidden: false, panel: false };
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
    `let AUTH_GENERATION=0, TOKEN=null;\n${file("pages/device-sign-in.js")}
     return {deviceSignInShow, deviceSignInStart, deviceSignInStop};`,
  );
  Object.assign(t, run(
    document, { addEventListener() {} }, sessionStorage,
    async (path) => { t.calls.push(path); return t.answer(path); },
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
