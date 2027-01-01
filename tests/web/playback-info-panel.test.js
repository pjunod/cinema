"use strict";
// The web's Playback info page model (docs/clients/PLAYBACK-INFO-DESIGN.md
// §1, §2, §3 "Stored setting"), executed from the shipped player script:
// rows only for the session kinds a field applies to, no row without a value,
// folds drawn once, Data availability, the stored-mode mapping, and the
// server's sent_stream bound to its session and never replaced by a player
// value. The Live TV readings are executed from the shipped Live TV page.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const web = path.resolve(__dirname, "../../crates/plurxd/src/web");
const contract = require("../playback/playback-info-fields.json");
const stats = fs.readFileSync(path.join(web, "player/stats.js"), "utf8");
// The object-audio classification the player pages share.
const dynamicRange = fs.readFileSync(path.join(web, "detail/dynamic-range.js"), "utf8");
const objectAudio = dynamicRange.slice(dynamicRange.indexOf("function objectAudioName("), dynamicRange.indexOf("function premiumAudio("));
// The one resolution label, shared with the cards and the title page.
const helpers = fs.readFileSync(path.join(web, "detail/helpers.js"), "utf8");
const resLabel = helpers.slice(helpers.indexOf("function resLabel("), helpers.indexOf("function codecLabel("));
const liveTvPage = fs.readFileSync(path.join(web, "pages/live-tv.js"), "utf8");
const PlurxLiveTv = require(path.join(web, "live-tv.js"));

// The model, view and controller run from the top of stats.js to the end of
// playbackInfoWire; nothing in that range runs at load except the tables.
function playbackInfo(extra = {}) {
  const end = stats.indexOf("\n}\n", stats.indexOf("\nfunction playbackInfoWire(")) + 3;
  assert.ok(end > 3, "playbackInfoWire is shipped");
  const store = new Map();
  const context = vm.createContext({
    esc: (value) => String(value ?? "").replaceAll("&", "&amp;").replaceAll("<", "&lt;")
      .replaceAll(">", "&gt;").replaceAll('"', "&quot;"),
    localStorage: { getItem: (k) => (store.has(k) ? store.get(k) : null), setItem: (k, v) => store.set(k, String(v)) },
    console, ...extra,
  });
  vm.runInContext(`${objectAudio}${resLabel}${stats.slice(0, end)}
    this.api={STATS_ROWS,PLAYBACK_INFO_PAGES,playbackInfoModel,playbackInfoSentStream,playbackInfoComparison,
      playbackInfoPanelHtml,playbackInfoStripHtml,playbackInfoReport,playbackInfoStoredMode,playbackInfoOpeningPage,
      playbackInfoModeFor,playbackInfoRemember,playbackInfoForm,playbackInfoMethod,playbackInfoState,playbackInfoJob,
      createPlaybackInfoView,playbackInfoRefresh,playbackInfoReposition,playbackInfoGo};`, context);
  return { ...context.api, store, context };
}

const pi = playbackInfo();

test("a copied sibling is what is sent, with its object audio, and an encode carries none", () => {
  const key = { kind: "hls", id: "s-1", audioIndex: 0 };
  const read = (audio) => pi.playbackInfoComparison("R",
    { audio: { codec: "TrueHD", channels: "7.1", objects: "Dolby Atmos" } },
    pi.playbackInfoSentStream({ session: { kind: "hls", id: "s-1" }, packaging: { value: "hls", basis: "planned" },
      audio: Object.fromEntries(Object.entries(audio).map(([k, value]) => [k, { value, basis: "planned" }])) }, key));
  const row = (table, id) => table.audio.rows.find((r) => r.id === id);
  // The film's own Atmos E-AC-3 in place of the selected TrueHD.
  const sibling = read({ action: "copy", source_index: 0, codec: "eac3", channels: 6, object_audio: "eac3_joc" });
  assert.equal(row(sibling, "codec").sent, "E-AC-3");
  assert.equal(row(sibling, "objects").sent, "Dolby Atmos");
  assert.equal(row(sibling, "objects").changed, false);
  const encode = read({ action: "encode", source_index: 0, codec: "eac3", channels: 6 });
  assert.equal(row(encode, "objects").sent, "Not carried");
  // The selected track itself: one column, nothing claimed twice.
  deepEqual(read({ action: "copy", source_index: 0, object_audio: "truehd_atmos" }).audio.columns, ["Track, sent unchanged"]);
});

test("rolling and VOD jobs use the producer state even while the viewer is playing", () => {
  const ctx = vm.createContext({ playbackInfoJob: pi.playbackInfoJob });
  vm.runInContext(stats.slice(stats.indexOf("function playbackInfoServerJob("),
    stats.indexOf("function playbackInfoPlayerReason(")), ctx);
  for (const vod of [false, true]) {
    const job = (producer_state, extra = {}) => ctx.playbackInfoServerJob({ vod }, { producer_state, ...extra });
    assert.equal(job("failed", { suspended: true }).text, "Failed");
    assert.equal(job("complete", { delivered_idle_ms: 21000 }).text, "Completed");
    assert.equal(job("vod").text, "Completed");
    assert.equal(job("held", { producer_hold: "ahead" }).text, "Paused · holding ahead of playback");
    assert.equal(job("waiting").text, "Queued");
    assert.equal(job("running").text, "Running");
    assert.equal(job(undefined), null);
    assert.equal(job(undefined, { delivered_idle_ms: 21000 }), null);
    assert.equal(job(undefined, { suspended: true }).text, "Paused");
    assert.equal(job("running", { delivered_idle_ms: 21000 }).text, vod ? "Running" : "Stalled");
    assert.equal(job("unknown"), null);
    assert.equal(job("exited"), null);
  }
});
// Values made in the script's realm, compared as plain data.
const plain = (value) => (value === undefined ? value : JSON.parse(JSON.stringify(value)));
const deepEqual = (actual, expected, ...message) => assert.deepEqual(plain(actual), plain(expected), ...message);
const KINDS = ["D", "R", "T", "C", "L"];
const webFields = contract.fields.filter((f) => !f.available_on || f.available_on.includes("web"));
const allFields = webFields.concat(contract.planned_fields);
const rowIds = (model) => model.pages.flatMap((page) => page.groups.flatMap((group) =>
  group.rows.map((row) => row.id.replace(/\.\d+$/, ""))));

// Every field carries a value, so only applies_to and folds can keep it off.
function everything(kind) {
  const values = {};
  for (const field of allFields) values[field.id] = `v:${field.id}`;
  return { kind, methodKind: kind === "L" ? "T" : kind, title: "Fixture", state: "playing", values,
    source: { resolution: "3840×2160", codec: "HEVC Main 10", range: "HDR10", audio: { codec: "E-AC-3", channels: "5.1" } },
    sent: null };
}

test("a row is offered only for the kinds its field applies to", () => {
  for (const kind of KINDS) {
    const ids = rowIds(pi.playbackInfoModel(everything(kind)));
    for (const id of ids) {
      if (id.startsWith("availability")) continue;
      const field = allFields.find((f) => f.id === id);
      assert.ok(field, `${id} is a contract field`);
      assert.ok(field.applies_to.includes(kind), `${id} is drawn for ${kind} but applies to ${field.applies_to}`);
    }
    for (const field of allFields) {
      if (!field.applies_to.includes(kind) || field.folds_into || field.home === "overview") continue;
      if (["source_video", "source_resolution", "source_bitrate", "container", "stream_frame", "stream_format",
        "frame_comparison", "source_audio", "delivered_audio"].includes(field.id)) continue; // drawn by the comparison
      assert.ok(ids.includes(field.id), `${field.id} applies to ${kind} and has a value, so it is drawn`);
    }
  }
});

test("a row with no value is not drawn, and no placeholder stands in for one", () => {
  for (const kind of KINDS) {
    const model = pi.playbackInfoModel({ kind, methodKind: kind === "L" ? "R" : kind, title: "Bare", state: "playing",
      values: { client_loaded: "4.0 s", stalls: "0" }, source: {}, sent: null });
    const ids = rowIds(model).filter((id) => !id.startsWith("availability"));
    deepEqual(ids.sort(), ["client_loaded", "stalls"].filter((id) =>
      allFields.find((f) => f.id === id).applies_to.includes(kind)).sort());
    for (const page of ["picture", "audio", "live"]) assert.ok(!model.tabs.includes(page), `${kind}: no empty ${page} page`);
    const html = model.tabs.map((page) => pi.playbackInfoPanelHtml(model, page, "dock")).join("");
    assert.doesNotMatch(html, />(Not reported|Unavailable|Not measured|—)</);
  }
});

test("Player picture reads Not reported only while starting", () => {
  const starting = pi.playbackInfoModel({ kind: "T", methodKind: "T", state: "starting", startingSeconds: 3,
    values: {}, source: {}, sent: null });
  const picture = starting.topics.find((t) => t.id === "picture");
  assert.equal(picture.line, "Not reported");
  assert.equal(starting.state.word, "Starting · 3 s");
  const playing = pi.playbackInfoModel({ kind: "T", methodKind: "T", state: "playing", values: {}, source: {}, sent: null });
  assert.equal(playing.topics.find((t) => t.id === "picture"), undefined);
});

test("a folded field is drawn once, in the field it folds into", () => {
  const folded = allFields.filter((f) => f.folds_into);
  deepEqual(folded.map((f) => [f.id, f.folds_into]).sort(),
    [["held", "status"], ["hold_reason", "status"], ["presentation", "player_state"], ["ready_state", "server_ready"]]);
  for (const kind of ["T", "L"]) {
    const ids = rowIds(pi.playbackInfoModel(everything(kind)));
    for (const field of folded) assert.ok(!ids.includes(field.id), `${field.id} is folded into ${field.folds_into}`);
    assert.equal(ids.filter((id) => id === "status").length, 1);
    assert.equal(ids.filter((id) => id === "server_ready").length, 1);
  }
  // A held VOD producer says so in the State row itself.
  const job = pi.playbackInfoJob("paused", "holding ahead of playback");
  const model = pi.playbackInfoModel({ kind: "T", methodKind: "T", state: "playing", values: { status: job }, source: {}, sent: null });
  const row = model.pages.find((p) => p.id === "health").groups.find((g) => g.title === "Server").rows[0];
  assert.equal(row.value, "Paused · holding ahead of playback");
  assert.equal(row.glyph, "pause");
});

test("every field a kind offers is reachable on exactly one page", () => {
  for (const kind of KINDS) {
    const ids = rowIds(pi.playbackInfoModel(everything(kind)));
    const counts = ids.reduce((m, id) => m.set(id, (m.get(id) || 0) + 1), new Map());
    for (const [id, count] of counts) if (!id.startsWith("availability")) assert.equal(count, 1, `${kind}: ${id} once`);
  }
});

test("Data availability lists what this session should have and does not, a whole group as one line", () => {
  const model = pi.playbackInfoModel({ kind: "L", methodKind: "T", state: "playing", values: { live_edge: "3.0 s" },
    unsupported: { reception_strength: "This tuner reports no signal data",
      reception_quality: "This tuner reports no signal data", reception_symbol_quality: "This tuner reports no signal data",
      device_audio: "Not reported by this browser" },
    failed: {}, notices: [{ label: "Audio route", reason: "Not reported by the browser" }], source: {}, sent: null });
  const group = model.pages.find((p) => p.id === "diagnostics").groups.find((g) => g.title === "Data availability");
  deepEqual(group.rows.map((r) => [r.label, r.value]), [
    ["Reception", "This tuner reports no signal data"],
    ["Device audio output", "Not reported by this browser"],
    ["Audio route", "Not reported by the browser"],
  ].sort((a, b) => (a[0] === "Reception" ? -1 : b[0] === "Reception" ? 1 : 0)));
  // A reading that is present is never also listed as missing.
  const present = pi.playbackInfoModel({ kind: "L", methodKind: "T", state: "playing",
    values: { reception_quality: "88%" }, unsupported: { reception_strength: "Not reported by this tuner",
      reception_symbol_quality: "Not reported by this tuner", reception_quality: "should not show" }, source: {}, sent: null });
  const rows = present.pages.find((p) => p.id === "diagnostics").groups.find((g) => g.title === "Data availability").rows;
  deepEqual(rows.map((r) => r.label), ["Signal strength", "Symbol quality"]);
});

test("no field, player or Live TV page lists a reading nothing can measure", () => {
  const read = (file) => require("node:fs").readFileSync(require("node:path").join(__dirname, "../..", file), "utf8");
  for (const file of ["tests/playback/playback-info-fields.json", "crates/plurxd/src/web/player/stats.js", "crates/plurxd/src/web/pages/live-tv.js"])
    assert.doesNotMatch(read(file), /source_read|No measurement exists/, file);
});

test("the four stored values keep working, mapped as the design says", () => {
  const tabs = ["overview", "picture", "audio", "health", "diagnostics"];
  assert.equal(pi.playbackInfoOpeningPage("mini", null, tabs), "overview");
  assert.equal(pi.playbackInfoOpeningPage("standard", "audio", tabs), "overview");
  assert.equal(pi.playbackInfoOpeningPage("details", "audio", tabs), "audio");
  assert.equal(pi.playbackInfoOpeningPage("details", "live", tabs), "overview", "a topic this session lacks opens Overview");
  assert.equal(pi.playbackInfoOpeningPage("details", null, tabs), "overview");
  assert.equal(pi.playbackInfoOpeningPage("debug", null, tabs), "diagnostics");
  assert.equal(pi.playbackInfoModeFor("overview"), "standard");
  assert.equal(pi.playbackInfoModeFor("picture"), "details");
  assert.equal(pi.playbackInfoModeFor("diagnostics"), "debug");
  const fresh = playbackInfo();
  assert.equal(fresh.playbackInfoStoredMode(), "standard");
  fresh.store.set("plurx_stats_mode", "bogus");
  assert.equal(fresh.playbackInfoStoredMode(), "standard");
  for (const mode of ["mini", "standard", "details", "debug"]) {
    fresh.playbackInfoRemember(mode, null);
    assert.equal(fresh.playbackInfoStoredMode(), mode);
  }
});

test("the panel docks only with 900 px of player left beside it", () => {
  assert.equal(pi.playbackInfoForm(1440, 1440, 810), "dock");
  assert.equal(pi.playbackInfoForm(1356, 1356, 800), "dock");
  assert.equal(pi.playbackInfoForm(1355, 1355, 800), "side");
  assert.equal(pi.playbackInfoForm(390, 390, 844), "bottom");
});

const hlsSent = (over = {}) => ({
  session: { kind: "hls", id: "s-1" }, rendition: "v1080",
  packaging: { value: "hls", basis: "sampled" }, container: { value: "fmp4", basis: "planned" },
  video: { action: { value: "encode", basis: "planned" }, codec: { value: "h264", basis: "planned" },
    profile: { value: "high", basis: "planned" }, width: { value: 1920, basis: "sampled" }, height: { value: 1080, basis: "sampled" },
    dynamic_range: { value: "sdr", basis: "planned" }, bitrate_bps: { value: 8000000, basis: "sampled" } },
  audio: { action: { value: "encode", basis: "planned" }, source_index: { value: 1, basis: "planned" },
    codec: { value: "aac", basis: "planned" }, channels: { value: 2, basis: "planned" }, language: { value: "eng", basis: "planned" } },
  ...over,
});

// Every leaf of the video section sampled, as a producer that measures them.
const sampledVideo = (raw) => ({ ...raw, video: Object.fromEntries(Object.entries(raw.video)
  .map(([key, leaf]) => [key, { ...leaf, basis: "sampled" }])) });

test("sent_stream is bound to its session and discarded whole on any mismatch", () => {
  const bound = pi.playbackInfoSentStream(sampledVideo(hlsSent()), { kind: "hls", id: "s-1", audioIndex: 1 });
  assert.equal(bound.video.width, 1920);
  assert.equal(bound.basis, "sampled");
  for (const [why, raw, binding] of [
    ["another session", hlsSent(), { kind: "hls", id: "s-2" }],
    ["another kind", hlsSent(), { kind: "progressive", id: "s-1" }],
    ["another rendition", hlsSent(), { kind: "hls", id: "s-1", rendition: "v720" }],
    ["no session", { ...hlsSent(), session: null }, { kind: "hls", id: "s-1" }],
    ["no packaging", { ...hlsSent(), packaging: null }, { kind: "hls", id: "s-1" }],
    ["no binding", hlsSent(), null],
  ]) assert.equal(pi.playbackInfoSentStream(raw, binding), null, why);
});

test("a column says Sent only when every one of its readings was sampled", () => {
  // The fixture samples only the video bitrate: one leaf does not make the
  // whole column a measurement (design §1 rule 3).
  const mixed = pi.playbackInfoSentStream(hlsSent(), { kind: "hls", id: "s-1", audioIndex: 1 });
  assert.equal(mixed.basis, "planned");
  assert.equal(mixed.audioBasis, "planned");
  const table = pi.playbackInfoComparison("T", { resolution: "3840×2160" }, mixed).picture;
  deepEqual(table.columns, ["Source", "Planned"]);
  assert.equal(pi.playbackInfoSentStream(sampledVideo(hlsSent()), { kind: "hls", id: "s-1", audioIndex: 1 }).basis, "sampled");
});

test("a description of another soundtrack drops only its audio", () => {
  const other = pi.playbackInfoSentStream(hlsSent(), { kind: "hls", id: "s-1", audioIndex: 0 });
  assert.equal(other.audio, null, "the player switched away from the default soundtrack");
  assert.equal(other.video.width, 1920, "the picture is still this session's");
  const table = pi.playbackInfoComparison("T", { audio: { codec: "TrueHD", channels: "7.1" } }, other).audio;
  deepEqual(table.columns, ["Source"]);
  assert.ok(table.rows.every((row) => row.sent == null));
});

test("a copy's planned signalling is drawn instead of the source's", () => {
  const raw = { session: { kind: "progressive", id: "pb-1" }, packaging: { value: "progressive", basis: "planned" },
    video: { action: { value: "copy", basis: "planned" }, dynamic_range: { value: "dolby_vision", basis: "planned" },
      dolby_vision_profile: { value: 8, basis: "planned" } } };
  const source = { resolution: "3840×2160", range: "Dolby Vision 7", codec: "HEVC Main 10" };
  const picture = pi.playbackInfoComparison("R", source, pi.playbackInfoSentStream(raw, { kind: "progressive", id: "pb-1" })).picture;
  deepEqual(picture.columns, ["Source", "Planned"]);
  deepEqual(picture.rows.find((r) => r.id === "range"), { id: "range", label: "Range", source: "Dolby Vision 7", sent: "Dolby Vision 8", changed: true });
  deepEqual(picture.rows.find((r) => r.id === "resolution"), { id: "resolution", label: "Resolution", source: "3840×2160", sent: "3840×2160", changed: false });
  const base = { ...raw, video: { action: { value: "copy", basis: "planned" }, dynamic_range: { value: "hdr10", basis: "planned" } } };
  const stripped = pi.playbackInfoComparison("R", source, pi.playbackInfoSentStream(base, { kind: "progressive", id: "pb-1" })).picture;
  assert.equal(stripped.rows.find((r) => r.id === "range").sent, "HDR10", "Dolby Vision stripped to its HDR10 base");
});

test("without a description the Sent column is absent: a player value never stands in for it", () => {
  const source = { resolution: "3840×2160", range: "HDR10", codec: "HEVC Main 10" };
  const values = { decode_resolution: "1920×1080", dynamic_range: "SDR" };
  const mismatched = pi.playbackInfoSentStream(hlsSent(), { kind: "hls", id: "other" });
  const model = pi.playbackInfoModel({ kind: "T", methodKind: "T", state: "playing", values, source, sent: mismatched });
  const table = model.pages.find((p) => p.id === "picture").groups[0].comparison;
  deepEqual(table.columns, ["Source"]);
  assert.ok(table.rows.every((row) => row.sent == null));
  assert.equal(model.topics.find((t) => t.id === "picture").change, null);
  // With the description: Source beside Sent, the change marked by an arrow
  // and the changed colour, and a provenance line saying which column it is.
  const sent = pi.playbackInfoSentStream(sampledVideo(hlsSent()), { kind: "hls", id: "s-1", audioIndex: 1 });
  const withSent = pi.playbackInfoModel({ kind: "T", methodKind: "T", state: "playing", values, source, sent });
  const pair = withSent.pages.find((p) => p.id === "picture").groups[0].comparison;
  deepEqual(pair.columns, ["Source", "Sent"]);
  assert.equal(pair.provenance, "Sent: reported by the server for this session");
  deepEqual(pair.rows.find((r) => r.id === "resolution"), { id: "resolution", label: "Resolution",
    source: "3840×2160", sent: "1920×1080", changed: true });
  deepEqual({ ...withSent.topics.find((t) => t.id === "picture").change }, { from: "4K HDR10", to: "1080p SDR" });
  const html = pi.playbackInfoPanelHtml(withSent, "picture", "dock");
  assert.match(html, /class="pi-chg"><span aria-hidden="true">→ <\/span>1920×1080<span class="pi-sr">, changed<\/span>/);
  // A plan not yet sampled is labelled Planned, never Sent.
  const planned = pi.playbackInfoSentStream({ ...hlsSent(), packaging: { value: "hls", basis: "planned" },
    video: { action: { value: "encode", basis: "planned" }, width: { value: 1920, basis: "planned" }, height: { value: 1080, basis: "planned" } } },
    { kind: "hls", id: "s-1" });
  const plannedTable = pi.playbackInfoComparison("T", source, planned).picture;
  deepEqual(plannedTable.columns, ["Source", "Planned"]);
});

test("the change line names a cropped picture by both edges, as its card does", () => {
  const change = (resolution, width, height) => {
    const leaf = (value) => ({ value, basis: "planned" });
    const sent = pi.playbackInfoSentStream({ session: { kind: "hls", id: "s-1" }, packaging: leaf("hls"),
      video: { action: leaf("encode"), width: leaf(width), height: leaf(height) } }, { kind: "hls", id: "s-1" });
    const out = pi.playbackInfoComparison("T", { resolution }, sent).pictureChange;
    return out && `${out.from} → ${out.to}`;
  };
  assert.equal(change("3840×1600", 1920, 800), "4K → 1080p");
  assert.equal(change("1920×800", 1280, 534), "1080p → 720p");
  assert.equal(change("2560×1072", 854, 356), "1440p → 480p");
  assert.equal(change("7680×3200", 3840, 1600), "8K → 4K");
  // The size rows still differ, but both sides have one name.
  assert.equal(change("1920×1080", 1920, 800), null);
});

test("direct play and copies draw one column; the badge's words name the method", () => {
  const source = { resolution: "1920×1080", codec: "H.264 High", audio: { codec: "AAC", channels: "2.0" } };
  const direct = pi.playbackInfoComparison("D", source, null);
  deepEqual(direct.picture.columns, ["File, sent unchanged"]);
  deepEqual(direct.audio.columns, ["Track, sent unchanged"]);
  deepEqual({ ...direct.pictureChange }, { unchanged: true });
  deepEqual([pi.playbackInfoMethod("D").word, pi.playbackInfoMethod("R").word, pi.playbackInfoMethod("T").word,
    pi.playbackInfoMethod("C").word], ["Direct Play", "Direct Stream", "Transcode", "Transcode"]);
  deepEqual([pi.playbackInfoMethod("D").glyph, pi.playbackInfoMethod("R").glyph, pi.playbackInfoMethod("T").glyph],
    ["check", "swap", "info"]);
  deepEqual([pi.playbackInfoMethod("T").role, pi.playbackInfoMethod("C").role], ["info", "info"]);
});

test("the strip draws only the fields whose summary includes it", () => {
  const strip = new Set(webFields.filter((f) => (f.summary || []).includes("strip")).map((f) => f.id));
  const model = pi.playbackInfoModel(everything("D"));
  const ids = model.strip.map((item) => item.id);
  assert.equal(ids[0], "method");
  const byField = { picture: "decode_resolution", buffer: "client_loaded", audio: "delivered_audio", rate: "observed_rate" };
  for (const id of ids.slice(1)) assert.ok(strip.has(byField[id]), `${id} comes from a strip field`);
  const html = pi.playbackInfoStripHtml(model);
  assert.match(html, /aria-label="Open playback info"/);
  assert.match(html, /aria-label="Hide stats strip"/);
  assert.doesNotMatch(html, /Not reported/);
});

test("status is a glyph and a word, and every glyph is hidden from screen readers", () => {
  for (const state of ["starting", "buffering", "failed", "paused", "playing", "ended"]) {
    const word = pi.playbackInfoState(state, 0);
    assert.ok(word.word && word.glyph, state);
  }
  const model = pi.playbackInfoModel(everything("T"));
  const html = model.tabs.map((page) => pi.playbackInfoPanelHtml(model, page, "dock")).join("")
    + pi.playbackInfoPanelHtml(model, "overview", "side");
  for (const svg of html.match(/<svg[^>]*>/g)) assert.match(svg, /aria-hidden="true"/);
  for (const button of html.match(/<button[^>]*class="pi-ibtn"[^>]*>/g)) assert.match(button, /aria-label="[^"]+"/);
  assert.match(html, /role="tablist"/);
  assert.match(html, /role="tab"[^>]*aria-selected="true"/);
});

// ---- Live TV: the shipped readings producer against a stubbed page ----
function liveReadings({ signal, state = "active", sent = true, seekable = true, edit = () => {} }) {
  const start = liveTvPage.indexOf("function liveTvPercent(");
  const end = liveTvPage.indexOf("// Full presentation docks the panel");
  const video = { videoWidth: 1920, videoHeight: 1080, readyState: 4, currentTime: 100, paused: false, ended: false,
    error: null, currentSrc: "blob:live", seekable: seekable ? { length: 1, end: () => 104.25 } : { length: 0 },
    getVideoPlaybackQuality: () => ({ droppedVideoFrames: 2, totalVideoFrames: 900 }) };
  const current = { session_id: "live-9", channel: { id: "c1" } };
  const status = { state, encoder: "libx264", signal,
    delivery: { video_action: "encode", audio_action: "encode", reasons: [{ code: "interlaced", explanation: "The broadcast is interlaced" }],
      source: { video_codec: "mpeg2video", width: 1920, height: 1080, field_order: "tt", audio_codec: "ac3", audio_channels: 6, sample_aspect_ratio: "1:1" },
      output: { video_codec: "h264", width: 1920, height: 1080, audio_codec: "aac", audio_channels: 2 } },
    sent_stream: sent ? { session: { kind: "live_tv", id: "live-9" }, packaging: { value: "hls", basis: "sampled" },
      video: { action: { value: "encode", basis: "planned" }, codec: { value: "h264", basis: "planned" },
        width: { value: 1920, basis: "planned" }, height: { value: 1080, basis: "planned" } },
      audio: { action: { value: "encode", basis: "planned" }, codec: { value: "aac", basis: "planned" }, channels: { value: 2, basis: "planned" } } } : undefined };
  edit(status);
  const context = vm.createContext({ ...vm.runInContext("this", vm.createContext({})), console });
  const host = playbackInfo();
  Object.assign(context, {
    playbackInfoSentStream: host.playbackInfoSentStream, playbackInfoMethod: host.playbackInfoMethod,
    playbackInfoJob: host.playbackInfoJob, PlurxLiveTv,
    document: { getElementById: (id) => (id === "live-tv-video" ? video : null) },
    LIVE_TV_LEASE: { current }, LIVE_TV: { status, selected: "c1", hls: { bandwidthEstimate: 9e6, currentLevel: 0, levels: [{ bitrate: 6e6 }] } },
    liveTvChannelById: () => ({ id: "c1", guide_number: "7.1", guide_name: "KQED" }),
    liveTvNowSeconds: () => 1000, liveTvSourceProgrammeEnd: () => null, bufferRunway: () => 4.25,
    liveTvCaptionTracks: () => [], liveTvCaptionTrackLabel: () => "", fmtMbps: (bps) => `${(bps / 1e6).toFixed(1)} Mb/s`,
    liveTvProgramme: () => ({ now: { title: "Evening news" } }), langName: (code) => code, performance: { now: () => 5000 },
  });
  // The producer reads the shared helpers it is served beside.
  const helpers = ["piName", "piChannels"].map((name) => {
    const at = stats.indexOf(`\nfunction ${name}(`); return stats.slice(at, stats.indexOf("\n}\n", at) + 3);
  }).join("\n");
  const tables = ["PI_VIDEO_CODEC", "PI_AUDIO_CODEC"].map((name) => /`/.test(name) ? "" :
    stats.slice(stats.indexOf(`\nconst ${name}=`), stats.indexOf(";\n", stats.indexOf(`\nconst ${name}=`)) + 2)).join("\n");
  vm.runInContext(`${tables}\n${helpers}\nfunction liveTvHasAttachedMedia(){return true;}\n${liveTvPage.slice(start, end)}\nthis.read=liveTvPlaybackInfoReadings;`, context);
  const readings = context.read();
  return { readings, model: host.playbackInfoModel(readings) };
}

test("Live TV with full reception data draws the Live topic from the planned fields", () => {
  const { readings, model } = liveReadings({ signal: { strength_percent: 92, quality_percent: 88, symbol_quality_percent: 100 } });
  assert.equal(readings.kind, "L");
  assert.equal(model.method.word, "Transcode");
  assert.equal(model.title, "7.1 KQED · Evening news");
  assert.equal(model.reason, "The broadcast is interlaced.");
  const live = model.pages.find((p) => p.id === "live");
  deepEqual(live.groups.map((g) => [g.title, g.rows.map((r) => [r.label, r.value])]), [
    ["Live edge", [["Behind the live edge", "4.3 s"]]],
    ["Reception", [["Strength", "92%"], ["Quality", "88%"], ["Symbol quality", "100%"]]],
  ]);
  assert.equal(model.topics.find((t) => t.id === "live").line, "4.3 s behind live edge · 88% quality");
  const availability = model.pages.find((p) => p.id === "diagnostics").groups.find((g) => g.title === "Data availability");
  assert.ok(!availability.rows.some((r) => /Reception|Signal|Symbol/.test(r.label)));
  const picture = model.pages.find((p) => p.id === "picture").groups[0].comparison;
  deepEqual(picture.columns, ["Source", "Planned"]);
  assert.equal(picture.rows.find((r) => r.id === "codec").sent, "H.264");
});

test("Live TV with partial reception lists only the missing readings", () => {
  const { model } = liveReadings({ signal: { quality_percent: 70 } });
  deepEqual(model.pages.find((p) => p.id === "live").groups.find((g) => g.title === "Reception").rows.map((r) => r.label),
    ["Quality"]);
  const rows = model.pages.find((p) => p.id === "diagnostics").groups.find((g) => g.title === "Data availability").rows;
  deepEqual(rows.filter((r) => /Signal|Symbol/.test(r.label)).map((r) => [r.label, r.value]),
    [["Signal strength", "Not reported by this tuner"], ["Symbol quality", "Not reported by this tuner"]]);
});

test("Live TV with no reception data has no Reception group and one availability line", () => {
  const { model } = liveReadings({ signal: null, sent: false, seekable: false });
  assert.ok(!model.tabs.includes("live"), "neither the live edge nor reception is reported");
  const rows = model.pages.find((p) => p.id === "diagnostics").groups.find((g) => g.title === "Data availability").rows;
  assert.ok(rows.some((r) => r.label === "Reception" && r.value === "This tuner reports no signal data"));
  assert.ok(rows.some((r) => r.label === "Live edge" && r.value === "Not reported by this player"));
  assert.ok(rows.some((r) => r.label === "Sent" && r.value === "The server has not described this session"));
  const html = model.tabs.map((page) => playbackInfo().playbackInfoPanelHtml(model, page, "dock")).join("");
  assert.doesNotMatch(html, />(Not reported|Unavailable|Not measured)</);
});

test("Live TV draws the Encoder only while the stream is encoded and the encoder is known", () => {
  const read = (edit, sent = true) => liveReadings({ signal: null, sent, edit }).readings;
  const encoderRow = (readings) => playbackInfo().playbackInfoModel(readings).pages
    .flatMap((p) => p.groups).flatMap((g) => g.rows || []).find((r) => r.label === "Encoder");
  const encoded = read(() => {});
  assert.equal(encoded.values.encoder, "libx264");
  assert.equal(encoderRow(encoded)?.value, "libx264");
  const cases = {
    "a copied channel": [(s) => { s.delivery.video_action = "copy"; }, false],
    "the sent stream says copy over an encode plan": [(s) => { s.sent_stream.video.action.value = "copy"; }],
    "the encoder is still pending": [(s) => { s.encoder = "pending"; }],
    "the encoder is empty": [(s) => { s.encoder = ""; }],
    "neither a plan nor a sent stream": [(s) => { delete s.delivery; }, false],
  };
  for (const [name, [edit, sent]] of Object.entries(cases)) {
    const readings = read(edit, sent);
    assert.equal(readings.values.encoder ?? null, null, name);
    assert.equal(encoderRow(readings), undefined, name);
  }
  assert.equal(read((s) => { s.delivery.video_action = "copy"; }).values.encoder, "libx264",
    "the sent stream's encode wins over a copy plan");
  // Live TV has no encode-speed reading at all, so it cannot appear for a copy either.
  for (const readings of [encoded, read(cases["a copied channel"][0], false)]) assert.equal(readings.values.encode_speed ?? null, null);
});

test("the Live TV page has no placeholder readings left", () => {
  assert.doesNotMatch(liveTvPage, /:"Not reported"|\?"Not reported"|\|\|"Not reported"/);
  assert.doesNotMatch(liveTvPage, /function liveTvStatsTelemetry\(/);
  assert.doesNotMatch(PlurxLiveTv.liveTvPictureFieldValues.toString(), /Unavailable"\s*[,}]|"Not measured"/);
  const values = PlurxLiveTv.liveTvPictureFieldValues(PlurxLiveTv.normalizeLiveTvPictureFacts({
    delivery: null, presentation: null, channelObservation: null, attachmentCurrent: true, nowSeconds: 0 })).values;
  assert.ok(Object.values(values).every((value) => value == null));
});

test("failed health polls age the last sample without claiming completion and clear on recovery", async () => {
  const p = { sessionId: "active", mediaAttachment: {} };
  let now = 0, logs = 0, updates = 0;
  const fail = async () => { throw Error("network"); };
  const ctx = vm.createContext({
    PLAYER: p, api: fail, performance: { now: () => now },
    playbackOwnsAttachedMedia: () => true, observeDiagnosticPlayback() {},
    playbackFileContextForPlayer: () => ({ source_ref: { kind: "local" } }),
    statsStreamFormat: () => null, playerToneMapping: () => false,
    playbackSurfaceGeneration: () => 1, updateStats() { updates++; },
    raisePlaybackSurface(kind) { assert.equal(kind, "log_only"); logs++; },
  });
  for (const [start, end] of [
    ["const PI_STALE_MS=", "function playbackInfoPlayerKind("],
    ["function playbackInfoHealthAges(", "function playbackInfoPlayerReadings("],
    ["async function pollSessionHealth(", "setInterval(()=>{ pollSessionHealth()"],
  ]) {
    assert.ok(stats.indexOf(start) >= 0 && stats.indexOf(end) > stats.indexOf(start));
    vm.runInContext(stats.slice(stats.indexOf(start), stats.indexOf(end)), ctx);
  }
  function check(failed, age) {
    const notices = [];
    const ages = ctx.playbackInfoHealthAges(p, { delivered: 0, frames: 1 }, notices);
    deepEqual(notices, failed ? [{ label: "Server status", reason: "The last request failed" }] : []);
    deepEqual(ages, age ? { delivered: age } : {});
  }
  await ctx.pollSessionHealth(true);
  check(true);
  assert.equal(updates, 1);
  const sample = Object.freeze({ id: "active", producer_state: "running" });
  ctx.api = async () => sample;
  await ctx.pollSessionHealth(true);
  check(false);
  now = 2000;
  ctx.api = fail;
  await ctx.pollSessionHealth(true);
  await ctx.pollSessionHealth(true);
  assert.equal(p.health, sample);
  assert.equal(logs, 2);
  check(true, "2 s ago");
  ctx.api = async () => sample;
  await ctx.pollSessionHealth(true);
  check(false);
  now += 7000;
  check(false, "7 s ago");
  ctx.api = async () => ({ id: "active", producer_state: "complete" });
  await ctx.pollSessionHealth(true);
  ctx.api = fail;
  await ctx.pollSessionHealth(true);
  check(true);
  p.mediaAttachment = {};
  check(false);
  ctx.api = async () => { p.mediaAttachment = {}; throw Error("retired"); };
  await ctx.pollSessionHealth(true);
  check(false);
});

// ---- the player's readings, executed against a stubbed attachment ----
function playerReadings(p, video, { telemetry = {}, now = 10000 } = {}) {
  const top = stats.indexOf("\n}\n", stats.indexOf("\nfunction playbackInfoWire(")) + 3;
  const from = stats.indexOf("const PI_STALE_MS="), to = stats.indexOf("// ---- the player's panel and strip ----");
  assert.ok(from > top && to > from);
  const ctx = vm.createContext({
    esc: (value) => String(value ?? ""), localStorage: { getItem: () => null, setItem() {} }, console,
    PLAYER: p, document: { getElementById: (id) => (id === "video" ? video : null) },
    playbackOwnsAttachedMedia: () => !!video, statsStreamFormat: () => null,
    playbackStatsTelemetry: () => ({ ...telemetry }), PLAYBACK_SURFACE: { surface: null },
    PlaybackPolicy: { surfaceEntersFailedRouting: () => false }, performance: { now: () => now },
    hdrLabel: (h) => h, langName: (code) => code,
  });
  vm.runInContext(`${objectAudio}${resLabel}${stats.slice(0, top)}\n${stats.slice(from, to)}\nthis.read=playbackInfoPlayerReadings;`, ctx);
  return ctx.read();
}
const availability = (readings) => pi.playbackInfoModel(readings).pages.find((page) => page.id === "diagnostics")
  .groups.find((group) => group.title === "Data availability").rows.map((row) => [row.label, row.value]);

test("a seek before the first frame does not leave the header at Starting", () => {
  // reportTtff skips a seek attempt, so ttffMs stays unset for the session;
  // the picture moving is what says playback started.
  const p = { method: "transcode", sessionId: "s-1", ttffMs: null, playStartedAt: null, presentationAdvancedAt: 9000,
    source: {}, reasons: [] };
  const video = { readyState: 4, currentTime: 312, paused: false, ended: false };
  const readings = playerReadings(p, video);
  assert.equal(readings.state, "playing");
  assert.notEqual(readings.reason, "Waiting for the first video frame.");
  assert.equal(pi.playbackInfoModel(readings).state.word, "Playing");
  assert.ok(availability(readings).some(([label, value]) => label === "Started in" && /seek came before the first frame/.test(value)));
  // Before any picture it is still starting, and nothing claims a start time.
  const cold = playerReadings({ ...p, presentationAdvancedAt: null }, { readyState: 1, currentTime: 0, paused: false, ended: false });
  assert.equal(cold.state, "starting");
  assert.ok(!availability(cold).some(([label]) => label === "Started in"));
});

test("a decoded first frame ends Starting even when the picture is paused at zero", () => {
  // An autoplay refusal: the first frame is decoded and on screen, the clock
  // has not moved, nothing has played, and no first-frame time was taken.
  const p = { method: "transcode", sessionId: "s-1", ttffMs: null, playStartedAt: 4000, presentationAdvancedAt: null,
    source: {}, reasons: [] };
  const refused = playerReadings(p, { readyState: 2, currentTime: 0, paused: true, ended: false });
  assert.equal(refused.state, "paused");
  assert.notEqual(refused.reason, "Waiting for the first video frame.");
  assert.equal(pi.playbackInfoModel(refused).state.word, "Paused");
  // The start time is still owed, not lost to a seek: no row, and no
  // Data availability line blaming one.
  assert.ok(!availability(refused).some(([label]) => label === "Started in"));
  // Without a decoded frame it is still starting.
  const cold = playerReadings(p, { readyState: 1, currentTime: 0, paused: true, ended: false });
  assert.equal(cold.state, "starting");
});

test("a remux draws no encoder or encode speed, even when its status carries a speed", () => {
  // A copy's producer may report ffmpeg's speed; nothing is encoded, so the
  // contract offers neither row for kind R (applies_to T C L).
  for (const field of ["encoder", "encode_speed"]) {
    assert.ok(!contract.fields.find((f) => f.id === field).applies_to.includes("R"), field);
  }
  const telemetry = { encode_speed: "31.20×", encoder: "copy" };
  const sentCopy = { session: { kind: "hls", id: "s-1" }, video: { action: { value: "copy", basis: "planned" } } };
  for (const p of [
    { method: "remux", copyHls: true, sessionId: "s-1", health: { id: "s-1", recent_speed: 31.2, sent_stream: sentCopy } },
    { method: "remux", copyHls: true, sessionId: "s-1", health: { id: "s-1", recent_speed: 31.2 } },
    { method: "remux", streamId: "x-1", health: { recent_speed: 31.2 } },
  ]) {
    const readings = playerReadings({ ttffMs: 500, source: {}, reasons: [], ...p },
      { readyState: 4, currentTime: 30, paused: false, ended: false }, { telemetry });
    assert.equal(readings.kind, "R");
    const rows = pi.playbackInfoModel(readings).pages.flatMap((page) => page.groups.flatMap((group) => group.rows));
    assert.ok(!rows.some((row) => row.id === "encode_speed" || row.id === "encoder"), JSON.stringify(p));
  }
});

test("the Overview audio line and the strip never present the source track as what is sent", () => {
  // A TrueHD 7.1 file transcoded to AAC stereo. Without sent audio in the
  // description, the start response's delivery for the playing track comes
  // next, then the rendition the player loaded; otherwise there is no reading.
  const play = (extra) => {
    const p = { method: "transcode", sessionId: "s-1", ttffMs: 700, presentationAdvancedAt: 9000, source: {}, reasons: [],
      audio: [{ index: 1, codec: "truehd", channels: 8, language: "eng" }, { index: 2, codec: "ac3", channels: 6, language: "fra" }],
      curAudio: 0, ...extra };
    const readings = playerReadings(p, { readyState: 4, currentTime: 60, paused: false, ended: false });
    const model = pi.playbackInfoModel(readings);
    return { line: model.topics.find((topic) => topic.id === "audio").line,
      strip: (model.strip.find((item) => item.id === "audio") || {}).text ?? null };
  };
  const encode = { action: { kind: "encode", codec: "aac", channels: 2, bitrate_kbps: 160, sample_rate: 48000 }, reason: "client cannot decode TrueHD" };
  const tracks = [{ attrs: { "STABLE-RENDITION-ID": "r-eng", CHANNELS: "2" }, audioCodec: "mp4a.40.2" },
    { attrs: { "STABLE-RENDITION-ID": "r-fra", CHANNELS: "6" }, audioCodec: "ac-3" }];
  const never = (got, label) => {
    assert.doesNotMatch(String(got.line), /TrueHD|7\.1/, `${label}: Overview`);
    assert.doesNotMatch(String(got.strip), /TrueHD|7\.1/, `${label}: strip`);
  };

  // Older server or before the first status: no description, no start delivery.
  const bare = play({});
  never(bare, "no description");
  assert.equal(bare.strip, null, "no reading, so no strip item");
  assert.equal(bare.line, "eng");

  // The start response's delivery, for the track it was started for.
  const started = play({ deliveredAudio: encode, deliveredAudioFor: { session: "s-1", track: 1 } });
  assert.equal(started.line, "eng · AAC 2.0");
  assert.equal(started.strip, "AAC 2.0");
  // ...and not for another session's start.
  never(play({ deliveredAudio: encode, deliveredAudioFor: { session: "s-0", track: 1 } }), "another session");

  // The rolling arm with no sent_stream: the rendition the player loaded.
  const rolling = play({ hls: { audioTracks: tracks, audioTrack: 0, levels: [] }, selectedAudioRendition: "r-eng" });
  assert.equal(rolling.strip, "AAC 2.0");
  // A muxed level declares the codec only.
  assert.equal(play({ hls: { audioTracks: [], levels: [{ audioCodec: "mp4a.40.2" }], currentLevel: 0 } }).strip, "AAC");

  // A split session after a soundtrack switch: the start delivery describes
  // the first track and the description drops audio for another index, so
  // the loaded rendition of the new track is what is drawn.
  const switched = play({ curAudio: 1, deliveredAudio: encode, deliveredAudioFor: { session: "s-1", track: 1 },
    hls: { audioTracks: tracks, audioTrack: 1, levels: [] }, selectedAudioRendition: "r-fra",
    health: { sent_stream: { session_id: "s-1", packaging: { value: "hls", basis: "sampled" },
      audio: { index: { value: 1, basis: "sampled" }, action: { value: "encode", basis: "sampled" },
        codec: { value: "aac", basis: "sampled" }, channels: { value: 2, basis: "sampled" } } } } });
  assert.equal(switched.strip, "AC-3 5.1");
  assert.doesNotMatch(String(switched.line), /AAC/, "the first track's delivery is not the new track's");

  // A copy of a companion stream draws the companion, not the source codec.
  const companion = pi.playbackInfoComparison("R", { audio: { codec: "TrueHD", channels: "7.1" } },
    { packaging: "hls", video: null, audio: { action: "copy", codec: "ac3", channels: 6 }, basis: "sampled", audioBasis: "sampled" });
  assert.equal(companion.sentAudio, "AC-3 5.1");
});

test("direct play lists the network readings it cannot measure", () => {
  const readings = playerReadings({ method: "direct_play", fileId: 7, ttffMs: 800, source: {} },
    { readyState: 4, currentTime: 5, paused: false, ended: false }, { telemetry: { started_in: "0.8 s" } });
  const rows = availability(readings);
  assert.ok(rows.some(([label, value]) => label === "Observed download rate" && /single-file stream/.test(value)), JSON.stringify(rows));
  assert.ok(rows.some(([label, value]) => label === "Stream rate" && /single-file stream/.test(value)));
  assert.ok(!rows.some(([label]) => label === "Started in"), "measured, so drawn rather than listed");
});

test("an HLS description is bound to the family rendition the player is on", () => {
  const key = "a".repeat(64), other = "b".repeat(64);
  const hls = (rendition) => ({ currentLevel: 0, levels: [{ uri: `/api/v1/hls/s-1/video/${rendition}/index.m3u8?t=x` }] });
  const p = { method: "transcode", sessionId: "s-1", ttffMs: 500, source: { width: 3840, height: 2160 }, reasons: [],
    health: { id: "s-1", sent_stream: { ...hlsSent(), rendition: key } }, hls: hls(key) };
  const video = { readyState: 4, currentTime: 5, paused: false, ended: false };
  assert.equal(playerReadings(p, video).sent.video.width, 1920);
  assert.equal(playerReadings({ ...p, hls: hls(other) }, video).sent, null, "another rung's description is not drawn");
  assert.equal(playerReadings({ ...p, hls: { currentLevel: 0, levels: [{ uri: "/api/v1/hls/s-1/video.m3u8" }] } }, video).sent.video.width,
    1920, "a single-rendition playlist names no rendition, so the session binds it");
});

// pollSessionHealth and the kind, executed together over a scripted server.
function healthHarness(p) {
  const ctx = vm.createContext({
    PLAYER: p, api: async () => { throw Error("unset"); }, performance: { now: () => 0 },
    playbackOwnsAttachedMedia: () => true, observeDiagnosticPlayback() {},
    playbackFileContextForPlayer: () => ({ source_ref: { kind: "local" } }),
    statsStreamFormat: () => null, playerToneMapping: () => false,
    playbackSurfaceGeneration: () => 1, updateStats() {}, raisePlaybackSurface() {},
    PI_PLAYER: { open: true }, playbackInfoStripOn: () => false, playbackWaitSurfaceLive: () => false,
  });
  for (const [start, end] of [
    ["const PI_STALE_MS=", "function playbackInfoServerJob("],
    ["async function pollSessionHealth(", "setInterval(()=>{ pollSessionHealth()"],
  ]) vm.runInContext(stats.slice(stats.indexOf(start), stats.indexOf(end)), ctx);
  return ctx;
}

test("a transcode that finishes while it plays is not re-labelled as a cached one", async () => {
  const p = { sessionId: "s-1", vod: true, method: "transcode", mediaAttachment: {} };
  const ctx = healthHarness(p);
  ctx.api = async () => ({ id: "s-1", producer_state: "running", admitted: true });
  await ctx.pollSessionHealth(true);
  assert.equal(ctx.playbackInfoPlayerKind(p, null, null), "T");
  ctx.api = async () => ({ id: "s-1", producer_state: "complete", admitted: true });
  await ctx.pollSessionHealth(true);
  assert.equal(ctx.playbackInfoPlayerKind(p, null, null), "T", "finished mid-film: still this transcode (design §2.7)");
  // A session whose first answer is already complete plays a finished conversion.
  p.sessionId = "s-2";
  await ctx.pollSessionHealth(true);
  assert.equal(ctx.playbackInfoPlayerKind(p, null, null), "C");
  ctx.api = async () => ({ id: "s-2", producer_state: "running", admitted: true });
  await ctx.pollSessionHealth(true);
  assert.equal(ctx.playbackInfoPlayerKind(p, null, null), "C", "decided once for the session");
});

test("a re-opened session or remux never draws the previous producer's sample", () => {
  const web = path.resolve(__dirname, "../../crates/plurxd/src/web");
  const shippedFn = (file, name) => {
    const text = fs.readFileSync(path.join(web, file), "utf8");
    const at = text.indexOf(`function ${name}(`);
    assert.ok(at >= 0, `${file}::${name}`);
    return text.slice(at, text.indexOf("\n}\n", at) + 3);
  };
  const old = Object.freeze({ id: "s-1", producer_state: "running", recent_speed: 3.2, server_ready_seconds: 40 });
  const p = { sessionId: "s-1", streamId: null, vod: true, health: old, healthObservedAt: 5, healthPollFailed: () => true };
  const noop = () => {};
  const ctx = vm.createContext({
    PLAYER: p, clearEffectiveProcessing: noop, stopPlaybackControl: noop, playbackEnhancementFromWire: () => null,
    attachHls: noop, startPlaybackControl: noop, effectiveHdrProcessing: () => null, renderPlayerInfo: noop,
    markPlaybackControlSeekExecuted: noop, qualityCatalogSelectionKey: () => null,
    newStreamId: () => "pb-2", playbackFileQueryFromLegacy: () => ({}), CAPS_Q: "",
    playbackFileUrl: (_c, name, q) => `${name}?${new URLSearchParams(q)}`, tok: (url) => url,
  });
  vm.runInContext(`${shippedFn("player/directed-change.js", "attachSession")}\n${shippedFn("player/session.js", "remuxUrl")}
    this.attach=attachSession;this.remux=remuxUrl;`, ctx);
  // The live-recovery arm and every HLS reopen pass through attachSession.
  ctx.attach({}, p, { session_id: "s-2", playlist_url: "/hls/s-2/master.m3u8", vod: true }, 0);
  assert.equal(p.sessionId, "s-2");
  assert.equal(p.health, null);
  assert.equal(p.healthObservedAt, null);
  assert.equal(p.healthPollFailed, undefined);
  assert.equal(p.deliveredAudioFor, null, "no delivery reported, nothing bound");
  // A start delivery is bound to the session and the track it was started for.
  Object.assign(p, { audio: [{ index: 1 }, { index: 2 }], curAudio: 1 });
  ctx.attach({}, p, { session_id: "s-3", playlist_url: "/hls/s-3/master.m3u8", vod: true,
    delivered_audio: { action: { kind: "encode", codec: "aac", channels: 2 }, reason: "" } }, 0);
  assert.deepEqual({ ...p.deliveredAudioFor }, { session: "s-3", track: 2 });
  // A progressive seek or audio switch mints a new remux.
  Object.assign(p, { health: old, healthObservedAt: 5 });
  ctx.remux({}, 1, 30);
  assert.equal(p.streamId, "pb-2");
  assert.equal(p.health, null);
  assert.equal(p.healthObservedAt, null);
});

// ---- the view controller over stand-in elements ----
function element() {
  const classes = new Set(), attributes = new Map();
  return { hidden: false, tagName: "DIV", children: [], innerHTML: "", morphs: 0,
    classList: { add: (...c) => c.forEach((x) => classes.add(x)), remove: (...c) => c.forEach((x) => classes.delete(x)),
      contains: (c) => classes.has(c), toggle: (c, on) => (on ? classes.add(c) : classes.delete(c)) },
    setAttribute: (k, v) => attributes.set(k, String(v)), getAttribute: (k) => attributes.get(k) ?? null,
    getBoundingClientRect: () => ({ width: 1440, height: 810 }), contains: () => false, querySelector: () => null };
}
function controller(extra = {}) {
  return playbackInfo({ setInterval: () => 1, clearInterval() {}, window: { innerWidth: 1440, innerHeight: 810 },
    document: { activeElement: null, createElement: () => element() }, ...extra });
}

test("the strip never keeps old content when the readings go away", () => {
  const view = controller();
  const strip = element(), live = { readings: { kind: "D", methodKind: "D", state: "playing", values: { method: "Direct Play" } } };
  const v = view.createPlaybackInfoView({ persist: false, panel: () => null, strip: () => strip, container: () => null,
    opener: () => null, readings: () => live.readings });
  // Pinned and drawn; then the session ends and there is nothing to read.
  v.pinned = true;
  live.readings = null;
  view.playbackInfoRefresh(v);
  assert.equal(strip.hidden, true, "the pinned strip is hidden, not left drawn");
  assert.equal(v.pinned, false);
});

test("geometry moving refits the panel and rebuilds it only when the form changes", () => {
  const box = { width: 1440, height: 810 };
  const view = controller();
  const panel = element(), container = element();
  container.getBoundingClientRect = () => box;
  let reads = 0, morphs = 0;
  view.context.playbackInfoMorph = () => { morphs++; };
  const v = view.createPlaybackInfoView({ persist: false, panel: () => panel, strip: null, container: () => container,
    opener: () => null, readings: () => { reads++; return { kind: "D", methodKind: "D", state: "playing", values: {} }; } });
  v.open = true; v.form = "dock"; panel.classList.add("pi-dock");
  for (let i = 0; i < 20; i++) view.playbackInfoReposition(v);
  assert.equal(reads, 0, "a scroll does not rebuild the model");
  assert.equal(panel.getAttribute("aria-modal"), "false");
  box.width = 1200;
  view.playbackInfoReposition(v);
  assert.equal(v.form, "side");
  assert.equal(reads, 1, "a new form is drawn once");
  assert.equal(morphs, 1);
  assert.equal(panel.getAttribute("aria-modal"), "true", "the sheet covers the controls and is modal");
});

test("browsing the panel over a pinned strip keeps the stored mode Compact", () => {
  const view = controller();
  view.store.set("plurx_stats_mode", "mini");
  const v = view.createPlaybackInfoView({ persist: true, panel: () => null, strip: null, container: () => null, opener: () => null,
    readings: () => null });
  v.model = { tabs: ["overview", "picture", "diagnostics"] };
  v.readings = () => ({ kind: "D", methodKind: "D", state: "playing", values: { decode_resolution: "1280×720" } });
  v.pinned = true;
  view.playbackInfoGo(v, "picture");
  assert.equal(view.store.get("plurx_stats_mode"), "mini");
  assert.equal(view.store.get("plurx_stats_topic"), "picture");
  v.pinned = false;
  view.playbackInfoGo(v, "diagnostics");
  assert.equal(view.store.get("plurx_stats_mode"), "debug");
});

test("Live TV counts Starting from the tune press and lists what it does not measure", () => {
  const start = liveTvPage.indexOf("function liveTvPercent(");
  const end = liveTvPage.indexOf("// Full presentation docks the panel");
  const read = (tune, video, serial = 4) => {
    const host = playbackInfo();
    const context = vm.createContext({ console, playbackInfoSentStream: host.playbackInfoSentStream, playbackInfoMethod: host.playbackInfoMethod,
      playbackInfoJob: host.playbackInfoJob, PlurxLiveTv, document: { getElementById: () => video },
      LIVE_TV_LEASE: { current: { session_id: "live-9" } }, LIVE_TV: { status: { state: "active" }, selected: "c1", serial, tune, hls: null },
      liveTvChannelById: () => null, liveTvNowSeconds: () => 0, liveTvSourceProgrammeEnd: () => null, bufferRunway: () => 0,
      liveTvCaptionTracks: () => [], liveTvCaptionTrackLabel: () => "", fmtMbps: String, liveTvProgramme: () => ({ now: null }),
      langName: String, performance: { now: () => 7600 } });
    const helpers = ["piName", "piChannels"].map((name) => {
      const at = stats.indexOf(`\nfunction ${name}(`); return stats.slice(at, stats.indexOf("\n}\n", at) + 3); }).join("\n");
    const tables = ["PI_VIDEO_CODEC", "PI_AUDIO_CODEC"].map((name) =>
      stats.slice(stats.indexOf(`\nconst ${name}=`), stats.indexOf(";\n", stats.indexOf(`\nconst ${name}=`)) + 2)).join("\n");
    vm.runInContext(`${tables}\n${helpers}\nfunction liveTvHasAttachedMedia(){return true;}\n${liveTvPage.slice(start, end)}\nthis.read=liveTvPlaybackInfoReadings;`, context);
    return context.read();
  };
  const tuning = { readyState: 0, currentTime: 0, paused: false, ended: false, error: null, seekable: { length: 0 } };
  const starting = read({ serial: 4, at: 1000, startedIn: null }, tuning);
  assert.equal(starting.state, "starting");
  assert.equal(pi.playbackInfoModel(starting).state.word, "Starting · 6 s", "six seconds since the press, not since the panel opened");
  assert.equal(pi.playbackInfoModel(read(null, tuning)).state.word, "Starting", "a resumed session has no press to count from");
  const playing = { ...tuning, readyState: 4, currentTime: 30 };
  const timed = read({ serial: 4, at: 1000, startedIn: 2400 }, playing);
  assert.equal(timed.values.started_in, "2.4 s");
  const rows = availability(timed);
  assert.ok(rows.some(([label, value]) => label === "Buffering interruptions" && /does not count/.test(value)), JSON.stringify(rows));
  assert.ok(!rows.some(([label]) => label === "Started in"));
  assert.ok(availability(read(null, playing)).some(([label, value]) => label === "Started in" && /resumed/.test(value)));
});

test("a copied report never names what is playing; the panel still does", () => {
  const title = "Sentinel Programme 7Q\nSentinel Episode 8R";
  for (const kind of KINDS) {
    const model = pi.playbackInfoModel({ ...everything(kind), title });
    const report = pi.playbackInfoReport(model);
    assert.doesNotMatch(report, /Sentinel|7Q|8R/, `${kind}: no title in the report`);
    const lines = report.split("\n");
    assert.equal(lines[0], "Playback info");
    assert.equal(lines[1], `State: ${model.state.word}`);
    assert.ok(report.includes("v:build"), `${kind}: the diagnostics survive`);
    assert.match(pi.playbackInfoPanelHtml(model, "overview", "sheet") + pi.playbackInfoPanelHtml(model, "overview", "dock"),
      /Sentinel Programme 7Q/, `${kind}: the panel keeps its title`);
  }
});

test("a copied report leaves out a downloaded subtitle's release name; the panel keeps it", () => {
  for (const kind of KINDS) {
    const reading = everything(kind);
    reading.values.subtitles = "English · OpenSubtitles · Sentinel.2019 · 7Q\nGRP · burned in";
    const model = pi.playbackInfoModel(reading);
    const report = pi.playbackInfoReport(model);
    assert.doesNotMatch(report, /Sentinel|7Q|GRP/, `${kind}: no release name in the report`);
    assert.match(report, /^  Track: English · OpenSubtitles( \(|$)/m, `${kind}: the track is still described`);
    assert.match(pi.playbackInfoPanelHtml(model, "audio", "sheet"), /Sentinel\.2019/, `${kind}: the panel keeps it`);
  }
});
