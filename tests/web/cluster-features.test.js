"use strict";

// The Cluster page's feature report (docs/cluster/CLUSTER-FEATURE-VISIBILITY.md).
//
// What this protects is the failure #2186 hid: two of three nodes refused
// every remote placement and every shared-source start because their memory
// capacity was unknown, and every check on the page read healthy. So the
// assertions read what an operator reads — the banner, the cell words, the
// placement row's evidence, the node's own admission — against a fixture of
// that exact moment, shaped like the contract's JSON.

const test = require("node:test");
const assert = require("node:assert/strict");

const { shellSource } = require("./shell-source.js");
const PANEL = require("../../crates/plurxd/src/web/cluster-panel.js");

const SHIPPED_UI = shellSource().bodyScript;
const DECLARATIONS = ["\nfunction ", "\nasync function "];
const TERMINATORS = DECLARATIONS.concat(["\nconst ", "\nlet ", "\nvar ", "\n// "]);
function shippedSource(name) {
  const start = DECLARATIONS.map((kind) => SHIPPED_UI.indexOf(`${kind}${name}(`)).find((at) => at !== -1);
  assert.notEqual(start, undefined, `the shell no longer declares ${name}`);
  const rest = SHIPPED_UI.slice(start + 1);
  const ends = TERMINATORS.map((kind) => rest.indexOf(kind, 1)).filter((at) => at !== -1);
  return (ends.length ? rest.slice(0, Math.min(...ends)) : rest).trimEnd();
}

const NOW = 1_764_790_000;

// One cell. Counters since start; the window is the last hour.
function cell(nodeId, state, outcomes, extra = {}) {
  return { node_id: nodeId, state, ready: state !== "cannot_admit", outcomes, outcomes_window: outcomes,
    last_success_unix: null, last_refusal_unix: null, recent_refusals: [], ...extra };
}

// The #2186 moment: node-a and node-b cannot admit (memory unknown), node-c
// works. A fourth node did not answer at all.
function report() {
  const memory = (unix, peer) => ({ unix, reason: "admission_refused", detail: "memory capacity unknown", peer_node_id: peer });
  return {
    generated_unix: NOW,
    window_seconds: 3600,
    nodes: [
      { node_id: "node-a", name: "node-a", reachable: true, admission: { can_admit: false, unknown_dimensions: ["memory"] } },
      { node_id: "node-b", name: "node-b", reachable: true, admission: { can_admit: false, unknown_dimensions: ["memory"] } },
      { node_id: "node-c", name: "node-c", reachable: true, admission: { can_admit: true, unknown_dimensions: [] } },
      { node_id: "node-d", name: "node-d", reachable: false },
    ],
    features: [
      { id: "remote_placement", setting: { kind: "toggle", enabled: true }, nodes: [
        cell("node-a", "cannot_admit", { placed: 0, admission_refused: 17 },
          { last_refusal_unix: NOW - 180, recent_refusals: [memory(NOW - 1260, "node-b"), memory(NOW - 180, "node-c")] }),
        cell("node-b", "cannot_admit", { placed: 0, admission_refused: 9 },
          { last_refusal_unix: NOW - 60, recent_refusals: [memory(NOW - 60, "node-a")] }),
        cell("node-c", "working", { placed: 12, worker_failed: 2 }, { last_success_unix: NOW - 13_000 }),
      ] },
      { id: "session_takeover", setting: { kind: "policy", enabled: true }, nodes: [
        cell("node-a", "idle", {}), cell("node-b", "idle", {}), cell("node-c", "working", { taken_over: 2 }),
      ] },
      { id: "source_forward", setting: { kind: "always" }, nodes: [
        cell("node-a", "cannot_admit", { started: 0, admission_refused: 11 }),
        cell("node-b", "refusing_some", { started: 3, admission_refused: 4 }),
        cell("node-c", "working", { started: 7 }),
      ] },
      { id: "replica_reads", setting: { kind: "setting", enabled: true }, nodes: [
        cell("node-a", "working", { local: 9812 }), cell("node-b", "working", { local: 2140 }),
        cell("node-c", "falling_back", { local: 39, leader_fallback: 61 }),
      ] },
      { id: "clock_guard", setting: { kind: "enforced", enabled: true }, nodes: [
        cell("node-a", "idle", { refused: 0 }), cell("node-b", "idle", {}), cell("node-c", "idle", {}),
      ] },
      { id: "livetv_workers", setting: { kind: "toggle", enabled: true }, nodes: [
        cell("node-a", "working", { started: 5 }, { active: 2 }), cell("node-b", "idle", {}, { active: 0 }),
        cell("node-c", "refusing_some", { started: 1, failed: 1 }, { active: 1 }),
      ] },
      { id: "a_future_feature", setting: { kind: "always" }, nodes: [cell("node-a", "a_future_state", {})] },
    ],
  };
}

// The page's own templates, composed the way the browser composes them: the
// shipped esc/fmtAgo, the model above, and SETTINGS_DATA as the page holds it.
function page(data = {}, open = []) {
  const names = [
    "esc", "fmtAgo", "fmtBytes", "clenv", "clusterFeatureClock", "clusterFeatureNodeLabel",
    "clusterFeatureDetailHtml", "clusterFeaturesAlert", "clusterFeaturesSection",
    "clusterPlacementEvidenceNow", "clusterPlacementChecks", "clusterNodePlacementFact",
    "clusterSettingRows", "clusterSettingChecks", "clusterChecksChip", "clusterChecksMore",
    "devReadinessRow", "devReadinessEvidence",
  ];
  return new Function("PlurxClusterPanel", "SETTINGS_DATA", `
    let CLUSTER_OPEN_FEATURES=${JSON.stringify(open)};
    ${names.map(shippedSource).join("\n")}
    return {${names.join(",")}};
  `)(PANEL, data);
}

test("a cell words the server's state and counts, and a node that did not answer says so", () => {
  const rows = PANEL.clusterFeatureRows(report());
  const row = (id) => rows.find((r) => r.id === id);
  const placement = row("remote_placement");
  assert.equal(placement.name, "Remote adaptive placement");
  assert.equal(placement.setting, "On");
  assert.deepEqual(placement.cells.map((c) => [c.label, c.tone, c.counts]), [
    ["Cannot admit", "bad", "0 placed · 17 refused"],
    ["Cannot admit", "bad", "0 placed · 9 refused"],
    ["Working", "good", "12 placed · 2 failed"],
    ["Not reporting", "off", "—"],
  ]);
  assert.ok(placement.bad);
  assert.deepEqual(row("session_takeover").cells.slice(0, 3).map((c) => [c.label, c.counts]),
    [["Idle", "0 since start"], ["Idle", "0 since start"], ["Working", "2 taken over"]]);
  assert.equal(row("source_forward").setting, "Always");
  assert.equal(row("source_forward").cells[1].label, "Refusing some");
  assert.deepEqual(row("replica_reads").cells[2], Object.assign({}, row("replica_reads").cells[2],
    { label: "Falling back", tone: "warn", counts: "61% to leader" }));
  assert.equal(row("replica_reads").cells[0].counts, "9,812 reads");
  // Not every other outcome is a refusal: each reads as what it is.
  assert.equal(PANEL.clusterFeatureCounts("replica_reads", cell("x", "working", { local: 9812, leader_fallback: 12 })),
    "9,812 reads · 12 to leader");
  assert.equal(PANEL.clusterFeatureCounts("activity_aggregation", cell("x", "working", { reported: 5, unreachable: 2 })),
    "5 reported · 2 unreachable");
  assert.equal(PANEL.clusterFeatureCounts("activity_aggregation", cell("x", "working", { reported: 5 }, { last_success_unix: NOW - 12 }), NOW),
    "12s ago", "aggregation reads as the age of its last report");
  assert.equal(PANEL.clusterFeatureCounts("remote_placement", cell("x", "refusing_some", { placed: 3, admission_refused: 1, grant_refused: 1, worker_failed: 2, clock_skipped: 1 })),
    "3 placed · 2 refused · 2 failed · 1 clock skipped");
  assert.equal(row("clock_guard").setting, "Enforced");
  assert.deepEqual(row("clock_guard").cells.slice(0, 3).map((c) => c.label), ["Healthy", "Healthy", "Healthy"]);
  assert.equal(row("clock_guard").cells[0].counts, "0 refused");
  // Any node may be a channel worker: one streaming, one idle (never "Cannot
  // admit" for want of a recent tuner probe), one with a failed start.
  assert.deepEqual(row("livetv_workers").cells.slice(0, 3).map((c) => [c.label, c.counts]),
    [["Streaming 2", "5 started"], ["Idle", "0 since start"], ["Refusing some", "1 started · 1 failed"]]);
  // A feature that does not apply on a node (SQLite has no replica to read)
  // is the dashed off pill with nothing to count, and never reaches the banner.
  const sqlite = report();
  sqlite.features = [{ id: "replica_reads", setting: { kind: "setting", enabled: true },
    nodes: ["node-a", "node-b", "node-c"].map((id) => cell(id, "not_applicable", { local: 0 })) }];
  const sqliteRow = PANEL.clusterFeatureRows(sqlite)[0];
  assert.deepEqual(sqliteRow.cells.slice(0, 3).map((c) => [c.label, c.tone, c.counts]),
    [["Not used", "off", "—"], ["Not used", "off", "—"], ["Not used", "off", "—"]]);
  assert.ok(!sqliteRow.bad);
  assert.equal(PANEL.clusterFeatureBanner(sqlite), null);
  // A feature this build does not know is drawn under its id, not dropped,
  // and an unknown state is its own words, uncoloured.
  const future = row("a_future_feature");
  assert.equal(future.name, "a future feature");
  assert.deepEqual([future.cells[0].label, future.cells[0].tone], ["a future state", "off"]);
  assert.equal(future.cells[1].label, "Not reporting", "no cell for a reachable node is still not a guess");
});

test("the banner names every refusing feature and the cause the workers reported", () => {
  const banner = PANEL.clusterFeatureBanner(report());
  assert.equal(banner.title, "2 cluster features are refusing every request");
  assert.equal(banner.body,
    "Remote adaptive placement and Sharing source forwarding have refusals and no successes in the last hour.");
  assert.equal(banner.cause, "Cause reported by the workers: admission memory capacity is unknown on node-a and node-b.");
  assert.deepEqual(banner.features, ["remote_placement", "source_forward"]);
  // The contract's own one-feature example.
  const one = report();
  one.features = one.features.slice(0, 1);
  assert.equal(PANEL.clusterFeatureBanner(one).title, "1 cluster feature is refusing every request");
  // Nothing refusing, an older server, or a failed read: no banner.
  const calm = report();
  calm.features = calm.features.filter((f) => !f.nodes.some((c) => c.state === "cannot_admit"));
  assert.equal(PANEL.clusterFeatureBanner(calm), null);
  assert.equal(PANEL.clusterFeatureBanner({ unsupported: true }), null);
  assert.equal(PANEL.clusterFeatureBanner({ unavailable: true, message: "x" }), null);
});

test("the section is a real table with row buttons, a status banner and a legend", () => {
  const ui = page({ clusterFeatures: report() });
  const alert = ui.clusterFeaturesAlert(report());
  assert.match(alert, /^<div id="cluster-features-alert"><div class="clalert bad clfeatbanner" role="status">/);
  assert.match(alert, /<b>2 cluster features are refusing every request<\/b>/);
  assert.match(alert, /onclick='revealClusterFeature\(&quot;remote_placement&quot;\)'>Show remote adaptive placement<\/button>/);
  assert.match(alert, /Check <a href="#\/settings\/system">Settings › System<\/a> on each of node-a, node-b/);
  assert.equal(ui.clusterFeaturesAlert(null), `<div id="cluster-features-alert"></div>`, "the mount exists without a banner");

  const html = ui.clusterFeaturesSection(report());
  assert.match(html, /<section class="clcard" id="cluster-features" aria-labelledby="cluster-features-title">/);
  assert.match(html, /3 of 4 nodes reporting/);
  assert.match(html, /<thead><tr><th scope="col">Feature<\/th><th scope="col">Setting<\/th><th scope="col">node-a<\/th><th scope="col">node-b<\/th><th scope="col">node-c<\/th><th scope="col">node-d<\/th><\/tr><\/thead>/);
  assert.match(html, /<tr class="clfeatrow bad" id="clfeat-remote_placement">\s*<th scope="row"><button type="button" class="clfeatbtn" id="clfeatbtn-remote_placement" data-feature="remote_placement" aria-expanded="false" aria-controls="clfeatdetail-remote_placement"/);
  assert.match(html, /<td data-label="node-a"><span class="clfpill bad">Cannot admit<\/span><span class="clfcount">0 placed · 17 refused<\/span><\/td>/);
  assert.match(html, /<td data-label="node-d"><span class="clfpill off">Not reporting<\/span>/);
  assert.match(html, /<tr class="clfeatdetail" id="clfeatdetail-remote_placement" hidden><td colspan="6"><\/td><\/tr>/,
    "a closed row draws no detail");
  assert.match(html, /class="clfeatlegend"/);
  assert.equal((html.match(/<tr class="clfeatrow/g) || []).length, report().features.length);
});

test("the feature report names each node by its membership hostname, not its node id", () => {
  // The server names a node by its id; the membership report has the host.
  const cluster = { nodes: [
    { node_id: "node-a", hostname: "alpha" }, { node_id: "node-b", hostname: "beta" },
    { node_id: "node-c", hostname: "gamma" }] };
  const stored = report();
  const data = { clusterFeatures: stored, cluster };
  const ui = page(data, ["remote_placement"]);
  const named = PANEL.clusterFeaturesNamed(stored, cluster);
  assert.deepEqual(stored, report(), "the stored report stays what the server sent");

  const html = ui.clusterFeaturesSection(named);
  assert.match(html, /<th scope="col">alpha<\/th><th scope="col">beta<\/th><th scope="col">gamma<\/th><th scope="col">node-d<\/th>/,
    "a node the membership report does not know keeps its id");
  assert.match(html, /<td data-label="alpha"><span class="clfpill bad">Cannot admit<\/span>/);
  assert.doesNotMatch(html, /<th scope="col">node-a<\/th>/);
  assert.match(ui.clusterFeaturesAlert(named), /on each of alpha, beta/);
  assert.match(html, /Last success: <b>[^<]+<\/b> on gamma\./, "an open row's detail names the host too");
  assert.match(ui.clusterPlacementEvidenceNow().worker.evidence, /^alpha and beta cannot admit work/);

  // Nothing to name: an older server, a failed read, no membership.
  for (const doc of [{ unsupported: true }, { unavailable: true, message: "x" }, null]) {
    assert.equal(PANEL.clusterFeaturesNamed(doc, cluster), doc);
  }
  assert.deepEqual(PANEL.clusterFeaturesNamed(stored, { unavailable: true }), stored);
});

test("an open row shows outcomes by reason, recent refusals newest first, and the last success", () => {
  const ui = page({ clusterFeatures: report() }, ["remote_placement"]);
  const html = ui.clusterFeaturesSection(report());
  assert.match(html, /aria-expanded="true" aria-controls="clfeatdetail-remote_placement"/);
  const detail = PANEL.clusterFeatureDetail(report(), "remote_placement");
  assert.deepEqual(detail.reasons.map((r) => [r.label, r.n, r.tone]), [
    ["Placed", 12, "good"], ["Admission: memory unknown", 26, "bad"], ["Worker failed", 2, "warn"],
  ]);
  assert.equal(detail.reasons[1].share, 100);
  assert.deepEqual(detail.recent.map((r) => r.text), [
    "node-b: admission refused for node-a — memory capacity unknown",
    "node-a: admission refused for node-c — memory capacity unknown",
    "node-a: admission refused for node-b — memory capacity unknown",
  ]);
  assert.deepEqual(detail.lastSuccess, { unix: NOW - 13_000, node: "node-c" });
  assert.match(html, /<h3>Outcomes since start, by reason<\/h3>/);
  assert.match(html, /<ol class="clfrecent"><li><time datetime="[^"]+">[^<]+<\/time><span>node-b: admission refused for node-a — memory capacity unknown<\/span><\/li>/);
  assert.match(html, /Last success: <b>[^<]+<\/b> on node-c\./);
});

test("an older server hides the section behind one line; a failed read says why", () => {
  const ui = page();
  const older = ui.clusterFeaturesSection({ unsupported: true });
  assert.match(older, /^<div class="clnote" id="cluster-features">Cluster features are not shown: this server does not report them yet\./);
  assert.doesNotMatch(older, /<table/);
  assert.match(ui.clusterFeaturesSection({ unavailable: true, message: "peer <timeout>" }),
    /Cluster features are unavailable: peer &lt;timeout&gt;/);
  assert.match(ui.clusterFeaturesSection(undefined), /Loading cluster features…/);
});

test("the settings endpoint maps a 404 to an older server and keeps a 401 a 401", async () => {
  const declaration = SHIPPED_UI.match(/const SETTINGS_ENDPOINTS=({[\s\S]*?\n};)/);
  assert.ok(declaration);
  const endpoints = (api) => new Function("api", "clusterOpsStamp", "clusterOpsReceived", "sharingManagementRead",
    `${declaration[0]};return SETTINGS_ENDPOINTS;`)(api, () => {}, (v) => v, () => null);
  const refusing = (status) => endpoints(async (url) => {
    assert.equal(url, "/cluster/features");
    throw Object.assign(new Error(status === 404 ? "not found" : "boom"), { status, code: status === 500 ? "fanout" : null });
  });
  assert.deepEqual(await refusing(404).clusterFeatures(), { unsupported: true });
  assert.deepEqual(await refusing(500).clusterFeatures(), { unavailable: true, code: "fanout", message: "boom" });
  await assert.rejects(refusing(401).clusterFeatures(), (error) => error.status === 401);
  const doc = report();
  assert.equal(await endpoints(async () => doc).clusterFeatures(), doc);
});

test("Remote media placement reads 'Not working on N of M nodes' with each node's evidence", () => {
  const settings = { cluster_media_pool_enabled: true, cluster_media_pool_ready: true };
  const cluster = { nodes: ["node-a", "node-b", "node-c"].map((id) => ({ node_id: id, hostname: id })) };
  const data = { settings, cluster, clusterFeatures: report() };
  data.clusterFeatures.nodes = data.clusterFeatures.nodes.slice(0, 3);
  const ui = page(data);
  const row = ui.clusterSettingRows().find((r) => r.id === "cluster-placement-enabled");
  const checks = ui.clusterSettingChecks(row, settings, { items: [] });
  const worker = checks.find((c) => c.title === "Worker resources");
  assert.equal(worker.status, "unmet");
  assert.equal(worker.evidence, "node-a and node-b cannot admit work: memory capacity unknown. node-c can.");
  const activity = checks.find((c) => c.title === "Peer placement activity");
  assert.equal(activity.status, "unmet");
  assert.match(activity.evidence,
    /^12 placed \(all by node-c\) · 26 admission refusals · 2 worker failures · 0 clock skips · 0 grants refused\. Last refusal [^,]+, last success .+\.$/);
  assert.match(ui.clusterChecksChip(row, checks, { items: [] }), /<span class="clchip bad">Not working on 2 of 3 nodes<\/span>/);
  const more = ui.clusterChecksMore(row, checks);
  assert.match(more, /<b>Worker resources<\/b> <span>— node-a and node-b cannot admit work: memory capacity unknown\. node-c can\.<\/span> <a href="#\/settings\/system">Settings › System<\/a>/);
});

test("without a feature report the placement row keeps what an older server says", () => {
  const settings = { cluster_media_pool_enabled: true, cluster_media_pool_ready: true };
  const readiness = { items: [{ id: "adaptive_remote_placement", requirements: [
    { id: "remote_grant_policy", status: "met", evidence: "clock ok" },
    { id: "remote_placements", status: "met", evidence: "12 placed" }] }] };
  const ui = page({ settings, clusterFeatures: { unsupported: true } });
  const row = ui.clusterSettingRows().find((r) => r.id === "cluster-placement-enabled");
  const checks = ui.clusterSettingChecks(row, settings, readiness);
  assert.deepEqual(checks.map((c) => [c.title, c.status]), [
    ["Peer protocol observations", "met"], ["Worker resources", null], ["Peer placement activity", "met"],
    ["Cluster clock admits a cross-node grant", "met"],
  ]);
  assert.equal(checks[1].evidence, "checked for each start");
  assert.doesNotMatch(ui.clusterChecksChip(row, checks, readiness), /Not working/);
});

test("the operations snapshot's admission feeds Worker resources when the report has none", () => {
  const settings = { cluster_media_pool_enabled: true };
  const ops = { nodes: [
    { membership: { node_id: "node-a" }, observation: "answered", status: { admission: { can_admit: false, unknown_dimensions: ["memory", "scratch"] } } },
    { membership: { node_id: "node-b" }, observation: "answered", status: { admission: { can_admit: true, unknown_dimensions: [] } } },
  ] };
  const ui = page({ settings, clusterOps: ops, cluster: { nodes: [{ node_id: "node-a", hostname: "node-a" }, { node_id: "node-b", hostname: "node-b" }] } });
  const worker = ui.clusterPlacementChecks(settings, null).find((c) => c.title === "Worker resources");
  assert.equal(worker.status, "unmet");
  assert.equal(worker.evidence, "node-a cannot admit work: memory and scratch capacity unknown. node-b can.");
});

test("only an explicit can_admit true admits", () => {
  assert.equal(PANEL.clusterAdmissionText({ can_admit: true, unknown_dimensions: [] }), null);
  assert.equal(PANEL.clusterAdmissionText({ unknown_dimensions: ["memory"] }), "cannot admit: memory capacity unknown");
  assert.equal(PANEL.clusterAdmissionText({}), "cannot admit");
  const evidence = PANEL.clusterPlacementEvidence(
    { nodes: [{ node_id: "node-a", name: "node-a", admission: { unknown_dimensions: [] } },
      { node_id: "node-b", name: "node-b", admission: { can_admit: true } }], features: [] }, null, [], () => "");
  assert.equal(evidence.worker.status, "unmet");
  assert.equal(evidence.worker.evidence, "node-a cannot admit work. node-b can.");
});

test("a node that cannot admit says so in its facts, before any eligibility", () => {
  const ui = page();
  const unknown = `<span class="muted">unknown</span>`;
  const n = { node_id: "node-a" };
  assert.equal(ui.clusterNodePlacementFact(n, null, { eligible: true, admission: { can_admit: false, unknown_dimensions: ["memory"] } }, unknown),
    `<span class="clbad">Not an eligible worker: cannot admit: memory capacity unknown</span>`);
  assert.equal(ui.clusterNodePlacementFact(n, null, { eligible: true, admission: { can_admit: true, unknown_dimensions: [] } }, unknown),
    `<span class="clgood">eligible owner</span>`);
  assert.equal(ui.clusterNodePlacementFact(n, null, { eligible: null, admission: null }, unknown), unknown);
  const ops = { nodes: [{ membership: { node_id: "node-a" }, observation: "answered",
    status: { admission: { can_admit: false, unknown_dimensions: ["memory"] } }, placement: { eligible_owner: true } }] };
  const wire = PANEL.clusterWireFacts(ops, "node-a");
  assert.deepEqual(wire.admission, { can_admit: false, unknown_dimensions: ["memory"] });
  assert.match(ui.clusterNodePlacementFact(n, ops, wire, unknown), /Not an eligible worker: cannot admit: memory capacity unknown/);
});

test("the health tile and the rollout findings surface cluster_feature_refusing without blocking", () => {
  const env = { esc: (s) => String(s), fmtAgo: () => "now", fmtBytes: () => "0 B" };
  const cluster = { local_node_id: "node-a", availability: "single_voter", nodes: [
    { node_id: "node-a", hostname: "node-a", is_voter: true, is_leader: true, reachable: true, apply_lag_entries: 0 }] };
  // The server's RolloutFinding names the feature in `feature`. A node from
  // before that field sends only {code, node_id, message}, one warning per
  // entry of its status.refusing_features, in that order.
  const warning = (feature) => ({ code: "cluster_feature_refusing", node_id: "node-a",
    message: `${feature} refused every attempt in the last hour on this node; capacity unknown: memory` });
  const typed = (feature) => ({ ...warning(feature), feature });
  const row = (ids) => ({ membership: { node_id: "node-a" }, observation: "answered",
    status: { node_id: "node-a", ...(ids ? { refusing_features: ids } : {}) } });
  const verdict = (warnings) => ({ safe_to_restart_one: true, candidate_node_id: "node-a", blockers: [], warnings });

  const ops = { nodes: [row(["remote_placement", "source_forwarding"])],
    verdict: verdict([warning("remote_placement"), warning("source_forwarding")]) };
  const health = PANEL.clusterStripCells(env, cluster, ops)[0];
  assert.deepEqual([health.value, health.tone], ["Features refusing", "warn"]);
  assert.equal(health.sub, "2 cluster features refuse every request on node-a");
  const one = { nodes: [row(["remote_placement"])], verdict: verdict([warning("remote_placement")]) };
  assert.equal(PANEL.clusterStripCells(env, cluster, one)[0].sub, "1 cluster feature refuses every request on node-a");

  // An older peer sends no refusing_features: the tile names the node and
  // counts nothing it was not told.
  const older = { nodes: [row(null)], verdict: verdict([warning("remote_placement"), warning("source_forwarding")]) };
  assert.equal(PANEL.clusterStripCells(env, cluster, older)[0].sub, "a cluster feature refuses every request on node-a");
  // The finding's own feature counts on its own: a node that did not
  // answer, or answered without the list, takes nothing from the count, and
  // a typed id wins over the order of the node's list.
  const named = { nodes: [], verdict: verdict([typed("remote_placement"), typed("source_forwarding")]) };
  assert.equal(PANEL.clusterStripCells(env, cluster, named)[0].sub, "2 cluster features refuse every request on node-a");
  const same = { nodes: [row(null)], verdict: verdict([typed("remote_placement"), typed("remote_placement")]) };
  assert.equal(PANEL.clusterStripCells(env, cluster, same)[0].sub, "1 cluster feature refuses every request on node-a");
  const reordered = { nodes: [row(["source_forwarding", "remote_placement"])],
    verdict: verdict([typed("remote_placement"), typed("source_forwarding")]) };
  const typedRestart = PANEL.clusterMaintenanceRows(env, cluster, reordered).find((r) => r.id === "restart").text;
  const first = typedRestart.indexOf(`revealClusterFeature("remote_placement")`);
  assert.ok(first >= 0 && first < typedRestart.indexOf(`revealClusterFeature("source_forwarding")`),
    "each warning reveals the feature it names");
  // A malformed feature is no id: the node's list still pairs it.
  const odd = { nodes: [row(["remote_placement"])], verdict: verdict([{ ...warning("remote_placement"), feature: 7 }]) };
  assert.equal(PANEL.clusterStripCells(env, cluster, odd)[0].sub, "1 cluster feature refuses every request on node-a");
  assert.match(PANEL.clusterMaintenanceRows(env, cluster, odd).find((r) => r.id === "restart").text,
    /revealClusterFeature\("remote_placement"\)/);
  const quiet = PANEL.clusterStripCells(env, cluster, { nodes: [], verdict: verdict([]) })[0];
  assert.equal(quiet.value, "One node");

  const restart = PANEL.clusterMaintenanceRows(env, cluster, ops).find((r) => r.id === "restart");
  assert.match(restart.text, /The observed voters preserve majority after one restart\./, "a warning never blocks a restart");
  assert.match(restart.text, /<li><b>cluster feature refusing<\/b> on node-a: remote_placement refused every attempt in the last hour on this node; capacity unknown: memory <button type="button" class="cllink" onclick='revealClusterFeature\("remote_placement"\)'>Show in Cluster features<\/button><\/li>/);
  assert.match(restart.text, /onclick='revealClusterFeature\("source_forwarding"\)'/, "the second warning on a node is its second feature");
  const olderRestart = PANEL.clusterMaintenanceRows(env, cluster, older).find((r) => r.id === "restart");
  assert.match(olderRestart.text, /onclick='revealClusterFeature\(""\)'>Show in Cluster features/, "no id opens the first refusing row");

  // With the shell's own esc, a feature id cannot leave the attribute.
  const esc = new Function(`${shippedSource("esc")};return esc;`)();
  const hostile = { nodes: [row(["x');alert(1);('"])], verdict: verdict([warning("x")]) };
  const text = PANEL.clusterMaintenanceRows({ ...env, esc }, cluster, hostile).find((r) => r.id === "restart").text;
  assert.match(text, /onclick='revealClusterFeature\(&quot;x&#39;\);alert\(1\);\(&#39;&quot;\)'>/);
});

test("a new report that says the same thing does not repaint", () => {
  const a = report(), b = report();
  b.generated_unix += 15;
  assert.equal(PANEL.clusterFeaturesProjection(a), PANEL.clusterFeaturesProjection(b));
  b.features[0].nodes[0].outcomes.admission_refused += 1;
  assert.notEqual(PANEL.clusterFeaturesProjection(a), PANEL.clusterFeaturesProjection(b));
});

test("a refresh never trades a usable report for a failure, and an older server is not asked again", () => {
  const good = report();
  const failed = { unavailable: true, message: "peer timeout" };
  assert.deepEqual(PANEL.clusterFeaturesUpdate(good, failed), { store: false, changed: false },
    "one failed fan-out keeps the banner and the table");
  assert.deepEqual(PANEL.clusterFeaturesUpdate(undefined, failed), { store: true, changed: true },
    "with nothing to keep, the failure is what there is to say");
  assert.deepEqual(PANEL.clusterFeaturesUpdate(good, null), { store: false, changed: false });
  const later = report();
  later.generated_unix += 15;
  assert.deepEqual(PANEL.clusterFeaturesUpdate(good, later), { store: true, changed: false },
    "a same-content read is stored for its age but does not redraw");
  later.features[0].nodes[0].outcomes.admission_refused += 1;
  assert.deepEqual(PANEL.clusterFeaturesUpdate(good, later), { store: true, changed: true });
  assert.equal(PANEL.clusterFeaturesPollable({ unsupported: true }), false);
  assert.equal(PANEL.clusterFeaturesPollable(good), true);
  assert.equal(PANEL.clusterFeaturesPollable(undefined), true);
});

test("a refusal with no time still draws, and the legend names the report's window", () => {
  const doc = report();
  doc.window_seconds = 1800;
  doc.features[0].nodes[0].recent_refusals.push({ reason: "admission_refused", detail: "memory capacity unknown" });
  const html = page({ clusterFeatures: doc }, ["remote_placement"]).clusterFeaturesSection(doc);
  assert.match(html, /<li><span class="muted">—<\/span><span>node-a: admission refused — memory capacity unknown<\/span><\/li>/);
  assert.match(html, /refusals and no successes in the last 30 minutes\./);
  assert.match(html, /<span id="clfeat-observed">Observed [^<]+<\/span>/);
  assert.match(html, /id="clfeatbtn-remote_placement"/, "every row button has an id so a redraw can keep focus");
});
