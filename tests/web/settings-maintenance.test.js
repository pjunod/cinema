"use strict";

// Settings › Maintenance as the approved rendering draws it
// (docs/mockups/maintenance-redesign.html): one row per setting, saves on
// change, and only the two check tables open. These drive the shipped
// functions with a stub document and API.

const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const PANELS = fs.readFileSync(
  path.join(__dirname, "../../crates/plurxd/src/web/pages/settings-panels.js"), "utf8");
const DEVELOPER = fs.readFileSync(
  path.join(__dirname, "../../crates/plurxd/src/web/pages/settings-developer.js"), "utf8");

function slice(source, from, to) {
  const start = source.indexOf(from);
  const end = source.indexOf(to, start);
  assert.ok(start >= 0 && end > start, `missing ${from}`);
  return source.slice(start, end);
}

const esc = (value) => String(value)
  .replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;")
  .replaceAll('"', "&quot;").replaceAll("'", "&#39;");

// A fresh copy of the panel per test, so MAINT_UI starts empty.
function load({ api = async () => ({}), settings = SETTINGS, dv = DV, info = INFO, readiness = READINESS } = {}) {
  const mount = { innerHTML: "", contains: () => false };
  const cells = [];
  const document = {
    activeElement: null,
    getElementById: (id) => (id === "maintenance-list" ? mount : null),
    querySelector: () => null,
    querySelectorAll: () => cells,
  };
  const calls = [];
  const cached = [];
  const SETTINGS_DATA = { settings, dvConversions: dv, maintenance: info, developerReadiness: readiness };
  const factory = new Function(
    "esc", "api", "document", "SETTINGS_DATA", "cacheSettings", "setHead", "fmtBytes", "ME", "SETTINGS_LOADED",
    `${slice(DEVELOPER, "const DEV_READINESS_LABEL=", "function devReadinessPill(")}
     let DEVELOPER_READINESS=null;
     ${slice(PANELS, "const RETRY_EVERY=", "function dvProgressText(")}
     return {maintenancePanel,maintenanceBody,saveMaintenanceSetting,runMaintenanceJob,refreshMaintenanceRuns,
       maintRunStatus,dvOrphanRowsHtml,MAINT_UI,MAINT_FIELDS,repaintMaintenance};`,
  );
  const panel = factory(
    esc,
    async (url, opts) => { calls.push([url, opts]); return api(url, opts); },
    document,
    SETTINGS_DATA,
    (value) => { cached.push(value); SETTINGS_DATA.settings = value; },
    (title, summary, tools) => `<h1>${title}</h1><p>${summary}</p>${tools}`,
    (n) => (n ? `${(n / 1024 ** 3).toFixed(1)} GB` : ""),
    { is_admin: true },
    new Set(),
  );
  return { panel, mount, calls, cached, data: SETTINGS_DATA, cells };
}

const SETTINGS = Object.freeze({
  probe_retry_mins: 0, artwork_retry_mins: 30, transcode_cleanup_mins: 1440, scan_on_startup: true,
  cache_max_gb: 100, cache_used_bytes: 38.2 * 1024 ** 3, cache_produce_mins: 360,
  subtitle_stored_sources: true, subtitle_store: { footprint: { bytes: 412e6, directories: 318 } },
  telemetry_retain_days: 30, dv_disk_keep_original: true, dv_disk_convert_parallel: 2, dolby_vision_convert: false,
});
const NOW = Math.floor(Date.now() / 1000);
const finished = (ago, result) => ({ started_at: NOW - ago - 5, finished_at: NOW - ago, trigger: "scheduled", node_id: "n1", result });
const INFO = Object.freeze({
  node_id: "n1", hostname: "atlas", platform: "linux",
  runs: {
    artwork_retry: finished(12 * 60, { kind: "artwork_retry", repaired: 3 }),
    transcode_cleanup: finished(9 * 3600, { kind: "transcode_cleanup", removed: 4, bytes_freed: 1.4 * 1024 ** 3, coalesced: false }),
    scan_on_startup: finished(2 * 86400, { kind: "scan_on_startup", libraries: 4 }),
    cache_produce: finished(2 * 3600, { kind: "cache_produce", enqueued: 8, skipped: 0 }),
  },
});
const DV = Object.freeze({
  capabilities: { available: true },
  recovery_guards: { summary: { active: 3, orphaned: 0 }, orphans: [] },
});
const READINESS = Object.freeze({ items: [
  { id: "subtitle_stored_sources", requirements: [
    { id: "stored_source_producer", status: "met", evidence: "41 tracks attempted since the server started" },
    { id: "stored_source_self_test", status: "met", evidence: "Passed at startup" },
    { id: "stored_source_local_cache", status: "met", evidence: "APFS on /var/cinema/cache" },
    { id: "stored_source_free_space", status: "unmet", evidence: "1.6 GB free. Wants <4.8 GB>" },
    { id: "stored_source_lookups", status: "met", evidence: "212 served from stored tracks" },
  ] },
  { id: "windows_server", requirements: [
    { id: "native_runtime", status: "met", evidence: "Windows Server 2022" },
    { id: "ffmpeg_runtime", status: "met", evidence: "jellyfin-ffmpeg 7.1" },
    { id: "nvenc", status: "met", evidence: "Driver 566.14" },
    { id: "qsv", status: "met", evidence: "D3D11 init passed" },
  ] },
] });

const rows = (html) => [...html.matchAll(/<tr class="mt-row"[^>]*><td><div class="mt-t">([^<]+)<\/div>/g)].map((m) => m[1]);
const row = (html, name) => {
  const start = html.indexOf(`<div class="mt-t">${name}</div>`);
  assert.ok(start >= 0, `no row ${name}`);
  return html.slice(start, html.indexOf("</tr>", start));
};

test("one row per setting, in the rendering's groups and order, with no cards or Save buttons", () => {
  const { panel } = load();
  const html = panel.maintenancePanel(SETTINGS, DV, READINESS, INFO);
  assert.deepEqual(rows(html), [
    "Retry unreadable files", "Retry missing artwork", "Clean transcode cache", "Scan libraries at startup",
    "Disk budget", "Prepare titles ahead of time", "Keep PGS subtitle tracks", "Keep playback measurements",
    "Keep the Profile 7 original", "Files converted at once",
  ]);
  assert.deepEqual([...html.matchAll(/<tr class="mt-grp"><td colspan="4"><b>([^<]+)<\/b>/g)].map((m) => m[1]),
    ["Scheduled jobs", "Playback cache", "Dolby Vision conversion"]);
  assert.match(html, /<th>Setting<\/th><th>Set to<\/th><th>Status<\/th><th class="mt-act">Run now<\/th>/);
  assert.match(html, /Background work this server does on its own\. Changes save as you make them\./);
  assert.match(html, /Settings for <b>atlas<\/b> \(this node\)/);
  assert.doesNotMatch(html, />Save</, "no Save button");
  assert.doesNotMatch(html, /setcard|class="card|<details/, "no cards, and nothing else expands");
  assert.equal((html.match(/>Run now</g) || []).length, 4, "the header and the three timed jobs");
});

test("every old setting is a control that saves on change", () => {
  const { panel } = load();
  const html = panel.maintenanceBody(SETTINGS, DV, READINESS, { ...INFO, platform: "windows" });
  const fields = Object.keys(panel.MAINT_FIELDS);
  assert.deepEqual(fields.sort(), [
    "artwork_retry_mins", "cache_max_gb", "cache_produce_mins", "dolby_vision_convert", "dv_disk_convert_parallel",
    "dv_disk_keep_original", "probe_retry_mins", "scan_on_startup", "subtitle_stored_sources",
    "telemetry_retain_days", "transcode_cleanup_mins",
  ]);
  for (const field of fields) {
    const id = panel.MAINT_FIELDS[field].id;
    assert.match(html, new RegExp(`id="${id}"[^>]*data-field="${field}" onchange="saveMaintenanceSetting\\(this\\)"`), field);
  }
  // The control ids the old cards used survive, so nothing that names them breaks.
  for (const id of ["job-probe", "job-art", "job-clean", "job-boot", "cache-gb", "cache-produce", "subsrc",
    "telemetry-retain", "dv-keep-original", "dv-parallel", "dvwin"])
    assert.match(html, new RegExp(`id="${id}"`));
  assert.match(row(html, "Disk budget"), /<option value="100" selected>100 GB<\/option>/);
  assert.match(row(html, "Keep playback measurements"), /<option value="30" selected>30 days<\/option>/);
  assert.match(row(html, "Files converted at once"), /<option value="2" selected>2<\/option>/);
  assert.match(row(html, "Scan libraries at startup"), /type="checkbox" id="job-boot"[^>]*checked><i><\/i><span>On<\/span>/);
});

test("a change saves at once; a refusal says so on the row and the control returns to the saved value", async () => {
  let refuse = false;
  const { panel, calls, cached, mount, data } = load({
    api: async (url, opts) => {
      if (refuse) throw new Error("budget must be one of the offered sizes");
      return { ...SETTINGS, ...opts.body };
    },
  });
  await panel.saveMaintenanceSetting({ dataset: { field: "cache_max_gb" }, type: "select-one", value: "250" });
  assert.deepEqual(calls[0], ["/settings", { method: "PUT", body: { cache_max_gb: 250 } }]);
  assert.equal(cached.length, 1);
  assert.equal(data.settings.cache_max_gb, 250);
  assert.match(mount.innerHTML, /<option value="250" selected>250 GB<\/option>/);
  assert.match(mount.innerHTML, /class="mt-save ok" data-mfeedback="cache_max_gb" role="status">Saved</);
  assert.match(mount.innerHTML, /38\.2 GB of 250 GB used/, "the group line follows the saved budget");

  refuse = true;
  await panel.saveMaintenanceSetting({ dataset: { field: "scan_on_startup" }, type: "checkbox", checked: false });
  assert.deepEqual(calls[1][1].body, { scan_on_startup: false });
  assert.match(mount.innerHTML, /role="alert">Not saved: budget must be one of the offered sizes</);
  assert.match(mount.innerHTML, /id="job-boot"[^>]*checked>/, "drawn from the saved value, so the switch is back on");
  clearTimeout(panel.MAINT_UI.feedback.cache_max_gb.timer);
});

test("a save still in flight keeps its value and stays disabled when another row's save repaints", async () => {
  let release;
  const slow = new Promise((resolve) => { release = resolve; });
  const { panel, mount, data } = load({
    api: async (url, opts) => {
      if ("cache_max_gb" in opts.body) await slow;
      // Each answer is the whole settings row as the server saw it then.
      return { ...SETTINGS, ...opts.body };
    },
  });
  const budget = panel.saveMaintenanceSetting({ dataset: { field: "cache_max_gb" }, type: "select-one", value: "250" });
  await panel.saveMaintenanceSetting({ dataset: { field: "telemetry_retain_days" }, type: "select-one", value: "90" });
  assert.match(row(mount.innerHTML, "Disk budget"), /id="cache-gb"[^>]*disabled>/);
  assert.match(row(mount.innerHTML, "Disk budget"), /<option value="250" selected>/, "the change in flight is still shown");
  release();
  await budget;
  assert.equal(data.settings.cache_max_gb, 250);
  assert.equal(data.settings.telemetry_retain_days, 90, "the later answer did not put the older value back");
  assert.doesNotMatch(row(mount.innerHTML, "Disk budget"), /disabled>/);
  for (const field of ["cache_max_gb", "telemetry_retain_days"]) clearTimeout(panel.MAINT_UI.feedback[field].timer);
});

test("a run another node made says so, and a refused Run now stays on its row", async () => {
  const { panel, mount } = load({
    api: async () => { throw new Error("Already running on n2"); },
  });
  const theirs = { ...finished(60, { kind: "artwork_retry", repaired: 1 }), node_id: "n2" };
  assert.match(panel.maintRunStatus(theirs, true, "n1"), /1 poster fetched · on another node/);
  assert.doesNotMatch(panel.maintRunStatus(theirs, true, "n2"), /another node/);
  await panel.runMaintenanceJob("artwork_retry", { disabled: false });
  assert.match(row(mount.innerHTML, "Retry missing artwork"), /<span class="bad">Already running on n2<\/span> · 12 min ago/);
  panel.repaintMaintenance();
  assert.match(row(mount.innerHTML, "Retry missing artwork"), /Already running on n2/, "a repaint keeps it");
});

test("Status says what each job last did, that it is running, or that it failed", () => {
  const { panel } = load();
  const html = panel.maintenanceBody(SETTINGS, DV, READINESS, INFO);
  assert.match(row(html, "Retry unreadable files"), /<span class="muted">Off<\/span>/);
  assert.match(row(html, "Retry missing artwork"), /12 min ago · 3 posters fetched/);
  assert.match(row(html, "Clean transcode cache"), /9 h ago · 1\.4 GB freed/);
  assert.match(row(html, "Scan libraries at startup"), /2 d ago · 4 libraries scanned/);
  assert.match(row(html, "Prepare titles ahead of time"), /2 h ago · 8 titles queued/);
  assert.match(row(html, "Prepare titles ahead of time"), /Activity →/);
  assert.match(row(html, "Disk budget"), /Oldest unused files are removed first/);
  const status = panel.maintRunStatus;
  assert.match(status({ started_at: NOW - 30, finished_at: null }, true), /Running · started just now/);
  assert.match(status({ ...finished(60, null), error: "cluster artwork lease was lost" }, true),
    /<span class="bad">failed: cluster artwork lease was lost<\/span>/);
  assert.match(status(null, true), /Not run yet/);
  assert.match(status(finished(3 * 86400, { kind: "probe_retry", attempted: 5, repaired: 3 }), false),
    /Off<\/span> · last ran 3 d ago · 3 of 5 files fixed/);
});

test("Run now starts the job, shows it running, and the next read shows what it found", async () => {
  const started = { started_at: NOW, finished_at: null, trigger: "manual", node_id: "n1" };
  const done = { ...started, finished_at: NOW, result: { kind: "probe_retry", attempted: 2, repaired: 2, still_failing: 0 } };
  const { panel, calls, mount, data, cells } = load({
    api: async (url) => (url === "/maintenance" ? { ...INFO, runs: { ...INFO.runs, probe_retry: done } } : started),
  });
  await panel.runMaintenanceJob("probe_retry", { disabled: false });
  assert.deepEqual(calls[0], ["/maintenance/jobs/probe_retry/run", { method: "POST" }]);
  assert.equal(data.maintenance.runs.probe_retry, started);
  assert.match(row(mount.innerHTML, "Retry unreadable files"), /Running · started just now/);
  assert.match(row(mount.innerHTML, "Retry unreadable files"), /data-mrun-button="probe_retry"[^>]*disabled>Running…/);
  const cell = { dataset: { mrun: "probe_retry" }, innerHTML: "" };
  cells.push(cell);
  await panel.refreshMaintenanceRuns();
  assert.equal(calls[1][0], "/maintenance");
  assert.match(cell.innerHTML, /just now · 2 of 2 files fixed/);
});

test("the stored-track row shows its footprint and opens in place to its checks only", () => {
  const { panel } = load();
  const html = panel.maintenanceBody(SETTINGS, DV, READINESS, INFO);
  const subsrc = row(html, "Keep PGS subtitle tracks");
  assert.match(subsrc, /id="subsrcstore"[^>]*>0\.4 GB · 318 files · <button class="mt-lnk"[^>]*aria-expanded="false"[^>]*><span class="warn">4 of 5 checks met<\/span>/);
  assert.match(html, /<tr class="mt-drawer" id="mt-checks-subsrc" hidden>/);
  const table = html.slice(html.indexOf('id="mt-checks-subsrc"'), html.indexOf("</table>", html.indexOf('id="mt-checks-subsrc"')));
  assert.match(table, /<th>Check<\/th><th>Result<\/th><th>What was measured<\/th>/);
  assert.match(table, /<td>Cache has room<\/td><td><span class="mt-st warn"><span class="dot warn"><\/span>Review<\/span><\/td><td>1\.6 GB free\. Wants &lt;4\.8 GB&gt;<\/td>/);
  assert.match(table, /<td>Startup self-test<\/td><td><span class="mt-st"><span class="dot good"><\/span>Met<\/span>/);
  assert.match(table, /Advisory\. No result changes the switch\./);
  assert.doesNotMatch(html, /id="dvwin"|mt-checks-win/, "no Windows row on a Linux server");

  panel.MAINT_UI.open.add("subsrc");
  assert.match(panel.maintenanceBody(SETTINGS, DV, READINESS, INFO), /<tr class="mt-drawer" id="mt-checks-subsrc">/,
    "an open table stays open across a repaint");
  // Readiness is advice: an unavailable or absent reading changes nothing but the words.
  assert.match(panel.maintenanceBody(SETTINGS, DV, { unavailable: "timeout" }, INFO), /Checks unavailable/);
  assert.match(panel.maintenanceBody(SETTINGS, DV, null, INFO), /Checks…/);
  assert.match(panel.maintenanceBody({ ...SETTINGS, subtitle_stored_sources: false }, DV, READINESS, INFO),
    /id="subsrc"[^>]*onchange="saveMaintenanceSetting\(this\)"><i><\/i><span>Off<\/span>/);
});

test("the Windows row and its checks appear only on a Windows server", () => {
  const { panel } = load();
  const html = panel.maintenanceBody(SETTINGS, DV, READINESS, { ...INFO, platform: "windows" });
  assert.match(row(html, "Allow permanent conversion on Windows"), /4 of 4 checks met/);
  const table = html.slice(html.indexOf('id="mt-checks-win"'));
  for (const check of ["Windows runtime", "FFmpeg", "NVIDIA NVENC", "Intel Quick Sync"])
    assert.match(table, new RegExp(`<td>${check}</td>`));
  assert.match(table, /a failed hardware check means the software encoder is used/);
});

test("group lines carry cache usage and conversion-tool availability", () => {
  const { panel } = load();
  const html = panel.maintenanceBody(SETTINGS, DV, READINESS, INFO);
  assert.match(html, /<b>Playback cache<\/b><span class="mt-grpright"><span class="mt-cache"><span class="mt-bar"[^>]*><i style="width:38\.2%"><\/i><\/span>/);
  assert.match(html, /<span class="good">Conversion tools available<\/span>/);
  const off = panel.maintenanceBody({ ...SETTINGS, cache_max_gb: 0 }, { capabilities: { available: false, reason: "dovi_tool <missing>" } }, READINESS, INFO);
  assert.match(off, /<span class="mt-cache">Off · 38\.2 GB still stored, cleared on the next sweep<\/span>/);
  assert.match(off, /Conversion tools unavailable: dovi_tool &lt;missing&gt;/);
  assert.match(row(off, "Disk budget"), /Nothing new is cached/);
});

test("recovery guards are one line, and orphaned records list under the row only when there are any", () => {
  const { panel } = load();
  const clean = panel.maintenanceBody(SETTINGS, DV, READINESS, INFO);
  assert.match(row(clean, "Files converted at once"), /id="dv-recovery-guards"[^>]*><span title="[^"]*">3 recovery guards active · none orphaned/);
  assert.doesNotMatch(clean, /id="dv-orphans"/);
  const dv = { capabilities: { available: true }, recovery_guards: { summary: { active: 1, orphaned: 0 },
    orphans: [{ guard_id: "g1", state: "active", source_path: "/media/a.mkv", recovery_path: "/media/.a.p7" }] } };
  const html = panel.maintenanceBody(SETTINGS, dv, READINESS, INFO);
  assert.match(html, /<span class="warn">1 orphaned<\/span>/, "the list wins when the count disagrees");
  const orphans = html.indexOf('id="dv-orphans"');
  assert.ok(orphans > html.indexOf('id="dv-parallel-row"'), "listed under the conversion row");
  assert.match(html.slice(orphans), /<code>\/media\/a\.mkv<\/code><\/td><td><code>\/media\/\.a\.p7<\/code><\/td><td><code>g1<\/code>/);
});

test("a removed film's conversion that cannot be settled is listed with its reason", () => {
  const { panel } = load();
  const dv = { capabilities: { available: true }, recovery_guards: { summary: { active: 0, orphaned: 0 }, orphans: [] },
    lost_conversions: [{ path: "/media/<a>.mkv", reason: "/media is empty" }] };
  const html = panel.maintenanceBody(SETTINGS, dv, READINESS, INFO);
  const lost = html.slice(html.indexOf('id="dv-orphans"'));
  assert.match(lost, /<b>Conversions of removed films<\/b>/);
  assert.match(lost, /<code>\/media\/&lt;a&gt;\.mkv<\/code><\/td><td>\/media is empty<\/td>/);
  assert.doesNotMatch(lost, /Orphaned recovery records/);
  assert.doesNotMatch(lost, /0 orphaned, but/);
  assert.doesNotMatch(lost, /There are more/);
  dv.lost_conversions_truncated = true;
  assert.match(panel.maintenanceBody(SETTINGS, dv, READINESS, INFO), /Showing the first 1\. There are more\./);
});

test("links that land on Maintenance still find their row", () => {
  const { panel } = load();
  const html = panel.maintenanceBody(SETTINGS, DV, READINESS, INFO);
  // #/settings/maintenance/subsrccard (from Analysis) and the old store card's id.
  assert.match(html, /<tr class="mt-row" id="subsrccard">/);
  assert.match(html, /id="subsrcstore"/);
});

// The Plex account card of the same Settings page. Loading it here runs it
// under web-unit-check without another line in the Makefile, whose digest the
// receipt inventories pin.
require("./plex-settings.test.js");
