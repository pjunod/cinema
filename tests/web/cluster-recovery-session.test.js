"use strict";

// A cluster fault must not end an operator's session.
//
// `/cluster/status` and `/cluster/support-bundle` are guarded on the server by
// a process-local proof cache. When the cluster has not finished activating
// its credential-revocation protocol that cache is fenced closed on every
// node, and the guard used to answer 401 — which this client answered by
// calling `logout()`. Settings remembers its last section, so an operator
// whose last section was Cluster was thrown at the login page on every visit,
// holding a valid credential, over the very fault they were opening the page
// to read. The server fix makes the answer honest; this one makes the client
// stop treating a recovery-read refusal as a verdict on the session, because
// the two failures cost very differently: a refusal painted in the panel is
// recoverable and a destroyed session is not.

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const {shellSource} = require("./shell-source.js");
// The app's body rows, joined in served order.
const SHIPPED_UI = shellSource().bodyScript;

const DECLARATIONS = ["\nfunction ", "\nasync function "];
const TERMINATORS = DECLARATIONS.concat([
  "\nconst ", "\nlet ", "\nwindow.", "\ndocument.", "\nsetInterval(",
]);
function shippedSource(name) {
  const start = DECLARATIONS.map((kind) => SHIPPED_UI.indexOf(`${kind}${name}(`))
    .find((at) => at !== -1);
  assert.notEqual(start, undefined, `index.html no longer declares ${name}`);
  const rest = SHIPPED_UI.slice(start + 1);
  const ends = TERMINATORS.map((kind) => rest.indexOf(kind, 1)).filter((at) => at !== -1);
  return (ends.length ? rest.slice(0, Math.min(...ends)) : rest).trimEnd();
}

// The real shipped `api`, executed — not read. A harness that only matched the
// source text would pass against a function whose branch had been rewired.
// `responses` maps a path to its answer, because the recovery branch makes a
// second request of its own and the two answers are the whole point.
function apiHarness(responses) {
  const calls = { logout: 0, fetched: [] };
  const run = new Function(
    "PlaybackPolicy", "responses", "calls",
    [
      "const API='/api/v1';let TOKEN='t';let AUTH_GENERATION=0;",
      "function logout(){calls.logout++;}",
      "function fetch(url,init){calls.fetched.push(url);",
      "  const path=url.slice(API.length);",
      "  const answer=responses[path];",
      "  if(!answer) throw new Error('no fixture for '+path);",
      "  return Promise.resolve(answer);}",
      (require("./shell-source.js").apiPrelude()+shippedSource("api")),
      "return api;",
    ].join("\n"),
  );
  const api = run({ parseStreamFailure: () => null }, responses, calls);
  return { api, calls };
}

function reply(status, body) {
  const text = JSON.stringify(body);
  return {
    status,
    ok: status >= 200 && status < 300,
    text: () => Promise.resolve(text),
    json: () => Promise.resolve(body),
  };
}

const OK_ME = reply(200, { id: 1, username: "paul", is_admin: true });
const DEAD_CREDENTIAL = reply(401, { error: "authentication required" });
const NODE_CANNOT_VOUCH = reply(401, {
  code: "cluster_recovery_authorization_unavailable",
  message: "this node could not authorize a cluster recovery read",
});

async function refusalFrom(api, path, options) {
  try {
    await api(path, options);
  } catch (error) {
    return error;
  }
  throw new Error(`${path} resolved where it had to refuse`);
}

async function main() {
// 1. An ordinary route's 401 still ends the session. That is the credential
//    contract and this change must not weaken it.
{
  const { api, calls } = apiHarness({ "/libraries": DEAD_CREDENTIAL });
  const error = await refusalFrom(api, "/libraries");
  assert.equal(error.status, 401);
  assert.equal(calls.logout, 1, "an ordinary 401 must still end the session");
}

// 2. A recovery read refused by a node whose credential route still answers:
//    the session is alive, so it survives, and the caller learns the status
//    and the server's stable code so the panel can say why.
{
  const { api, calls } = apiHarness({
    "/cluster/status": NODE_CANNOT_VOUCH,
    "/me": OK_ME,
  });
  const error = await refusalFrom(api, "/cluster/status", { keepSessionOn401: true });
  assert.equal(calls.logout, 0, "a cluster-recovery refusal must not end the session");
  assert.deepEqual(
    calls.fetched.map((url) => url.replace("/api/v1", "")),
    ["/cluster/status", "/me"],
    "the session is confirmed against the credential's own route, not guessed",
  );
  assert.equal(error.status, 401);
  assert.equal(error.code, "cluster_recovery_authorization_unavailable");
}

// 3. The other half, and the reason this is a probe rather than a blanket
//    exemption: a token that really died mid-tick must still end the session,
//    or the Cluster tab paints forever against a credential that is gone.
{
  const { api, calls } = apiHarness({
    "/cluster/status": DEAD_CREDENTIAL,
    "/me": DEAD_CREDENTIAL,
  });
  const error = await refusalFrom(api, "/cluster/status", { keepSessionOn401: true });
  assert.equal(calls.logout, 1, "a dead credential still ends the session here");
  assert.equal(error.status, 401);
}

// 4. A 403 there is a verdict on the user and never ended the session anyway;
//    pin it so the new branch cannot swallow it, and so it costs no probe.
{
  const { api, calls } = apiHarness({
    "/cluster/status": reply(403, { error: "admin privileges required" }),
  });
  const error = await refusalFrom(api, "/cluster/status", { keepSessionOn401: true });
  assert.equal(calls.logout, 0);
  assert.equal(error.status, 403);
  assert.equal(calls.fetched.length, 1, "a 403 needs no credential probe");
}

}

// 5. The option reaches the call sites that read cluster status (Settings and
//    Activity › Nodes), and only those. A
//    working `api` with the flag never passed is the same bug again.
assert.equal(
  (SHIPPED_UI.match(/api\("\/cluster\/status",\{keepSessionOn401:true\}\)/g) || []).length,
  4,
  "every /cluster/status read — first load, tick, restart poll and Activity › Nodes — carries the option",
);
assert.ok(
  !/api\("\/cluster\/status"\)/.test(SHIPPED_UI),
  "a bare /cluster/status read would end the session on a cluster fault",
);
assert.ok(
  SHIPPED_UI.includes('api("/cluster/support-bundle",{raw:true,keepSessionOn401:true})'),
  "the support bundle carries the same server guard and needs the same option",
);
// The async cases are awaited before anything reports success: a runner that
// prints "ok" while its promises are still pending has proved nothing.
main().then(() => console.log("cluster-recovery-session: ok"));
