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
  `${file("pages/device-sign-in.js")}\n${postLogin}
   return {linkDeviceCode, linkDeviceCodeValid, linkDeviceCodeText, linkDeviceUrl,
     linkDeviceRoute, linkDeviceParse, deviceSignInNext, postLoginHash};`,
)({ addEventListener() {} });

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

console.log("device-sign-in: ok");
