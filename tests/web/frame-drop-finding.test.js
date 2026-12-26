"use strict";
// When Playback info says that frames keep dropping
// (docs/clients/PLAYBACK-INFO-FINDING-AMENDMENT.md): the shipped rule over
// scripted samples, the sampler against a stubbed player, and the drawing.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const web = path.resolve(__dirname, "../../crates/plurxd/src/web");
const read = (name) => fs.readFileSync(path.join(web, name), "utf8");
const source = read("player/frame-drop-finding.js"), stats = read("player/stats.js");
const contract = require("../playback/playback-info-fields.json");

// The sampler as served, driven at the player's half-second tick.
function player({ options = [["auto", "Auto"], ["original", "Original"], ["720", "720p"]] } = {}) {
  let now = 0, dropped = 0;
  const video = { paused: false, seeking: false, ended: false, readyState: 4, currentTime: 100, playbackRate: 1,
    videoWidth: 1920, videoHeight: 1080, getVideoPlaybackQuality: () => ({ droppedVideoFrames: dropped, totalVideoFrames: 9000 }) };
  const p = { mediaAttachment: { id: 1 }, controlSeek: null, waitAt: 0 };
  const ctx = vm.createContext({ document: { hidden: false }, performance: { now: () => now }, runway: 30,
    playbackOwnsAttachedMedia: (x) => x === ctx.PLAYER && !x.pendingMediaChange, qualityOptions: () => options, PLAYER: p });
  vm.runInContext(`${source}\nfunction bufferRunway(){return runway;}
    this.sample=sampleFrameDropFinding;this.reading=frameDropFindingReading;`, ctx);
  const h = { video, p, ctx, drop: (n) => { dropped = n; }, dropped: () => dropped,
    // Runs `seconds` of ticks, losing `perSecond` frames a second.
    run(seconds, perSecond = 0, { moving = true } = {}) {
      for (let tick = 0; tick < seconds * 2; tick++) {
        now += 500; dropped += perSecond / 2;
        if (moving && !video.paused) video.currentTime += 0.5 * video.playbackRate;
        ctx.sample(video, p);
      }
      return h.shown();
    },
    shown: () => ctx.reading(video, p) !== null, reading: () => ctx.reading(video, p) };
  h.run(0.5);
  return h;
}

test("two qualifying intervals show the sentence; one burst does not", () => {
  const burst = player();
  assert.equal(burst.run(2, 20), false, "one interval");
  assert.equal(burst.run(20, 0), false, "a single burst never shows it");
  const steady = player();
  assert.equal(steady.run(3.5, 2), false);
  assert.equal(steady.run(0.5, 2), true, "the second interval completes the pair");
  assert.equal(player().run(60, 1), false, "two frames in an interval are too few");
  assert.equal(player().run(60, 0), false);
});

test("a seek, pause, wait, hidden page, low buffer or change in progress breaks the pair", () => {
  const cases = {
    "a pause": [(h) => { h.video.paused = true; }, (h) => { h.video.paused = false; }],
    "a seek on the element": [(h) => { h.video.seeking = true; }, (h) => { h.video.seeking = false; }],
    "a seek not yet landed": [(h) => { h.p.controlSeek = {}; }, (h) => { h.p.controlSeek = null; }],
    "a buffering wait": [(h) => { h.p.waitAt = 1; }, (h) => { h.p.waitAt = 0; }],
    "a hidden page": [(h) => { h.ctx.document.hidden = true; }, (h) => { h.ctx.document.hidden = false; }],
    "a low buffer": [(h) => { h.ctx.runway = 9.9; }, (h) => { h.ctx.runway = 30; }],
    "a quality change": [(h) => { h.p.directedChange = { settled: false }; }, (h) => { h.p.directedChange.settled = true; }],
    "a prepared switch": [(h) => { h.p.preparedCommitting = true; }, (h) => { h.p.preparedCommitting = false; }],
  };
  for (const [name, [begin, end]] of Object.entries(cases)) {
    const h = player();
    h.run(2, 10); begin(h); assert.equal(h.run(6, 10), false, `${name}: nothing while it lasts`);
    end(h); assert.equal(h.run(2.5, 10), false, `${name}: one interval afterwards is not enough`);
    assert.equal(h.run(2, 10), true, `${name}: a new pair is`);
  }
});

test("a seek between two ticks, either way, breaks the pair", () => {
  for (const jump of [600, -60]) {
    const h = player();
    h.run(2, 10); h.video.currentTime += jump;
    assert.equal(h.run(2, 10), false, `${jump} s`);
    assert.equal(h.run(3, 10), true);
  }
});

test("drops while another open is pending never join a pair", () => {
  const h = player();
  for (let i = 0; i < 4; i++) {
    h.p.pendingMediaChange = {}; assert.equal(h.run(2, 20), false);
    h.p.pendingMediaChange = null; assert.equal(h.run(1, 0), false, "every drop fell in the gap");
  }
  assert.equal(h.run(4.5, 10), true);
});

test("a stalled picture and a counter that resets are not evidence", () => {
  assert.equal(player().run(10, 10, { moving: false }), false, "the position has to move");
  const h = player();
  h.run(2, 10); h.drop(0);
  assert.equal(h.run(2, 10), false);
  const missing = player(); missing.video.getVideoPlaybackQuality = undefined;
  assert.equal(missing.run(10, 10), false, "a browser that cannot count finds nothing");
});

test("double speed is playback, not a seek", () => {
  const h = player(); h.video.playbackRate = 2;
  assert.equal(h.run(4.5, 5), true);
});

test("it goes after 30 seconds of playback, and pauses do not count", () => {
  const h = player();
  assert.equal(h.run(4, 5), true);
  assert.equal(h.run(20), true);
  h.video.paused = true; assert.equal(h.run(60), true, "still there after a long pause");
  h.video.paused = false; assert.equal(h.run(9), true);
  assert.equal(h.run(2), false, "30 seconds of playback");
  const again = player();
  again.run(4, 5); again.run(20); again.run(4, 5);
  assert.equal(again.run(29), true, "a new pair starts the 30 seconds again");
  assert.equal(again.run(2), false);
});

test("a new stream clears it at once", () => {
  const changes = {
    attachment: (h) => { h.p.mediaAttachment = { id: 2 }; },
    session: (h) => { h.p.sessionId = "next"; },
    "picture size": (h) => { h.video.videoWidth = 1280; h.video.videoHeight = 720; },
  };
  for (const [name, change] of Object.entries(changes)) {
    const h = player();
    assert.equal(h.run(4, 5), true);
    change(h);
    assert.equal(h.shown(), false, `${name}: gone before the next sample`);
    assert.equal(h.run(2), false);
  }
});

test("the suggestion needs a lower quality in the menu", () => {
  const read = (options) => { const h = player({ options }); h.run(4, 5); return h.reading(); };
  assert.equal(read([["auto", "Auto"], ["1080", "1080p"], ["720", "720p"]]).note, "Try a lower quality.");
  assert.equal(read([["auto", "Auto"], ["original", "Original"]]).note, null);
  assert.equal(read([["auto", "Auto"], ["1080", "1080p"], ["2160", "4K"]]).note, null, "none is lower than what plays");
  assert.equal(read([["auto", "Auto"]]).value.text, "Frames keep dropping during playback.");
});

// ---- the drawing ----
const end = stats.indexOf("\n}\n", stats.indexOf("\nfunction playbackInfoWire(")) + 3;
const draw = vm.createContext({ esc: (v) => String(v ?? "").replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll('"', "&quot;"),
  localStorage: { getItem: () => null, setItem() {} } });
vm.runInContext(`${stats.slice(0, end)}\nthis.pi={playbackInfoModel,playbackInfoPanelHtml,playbackInfoStripHtml,playbackInfoReport};`, draw);
const model = (kind, { finding = true, note = "Try a lower quality.", state = "playing" } = {}) => draw.pi.playbackInfoModel({
  kind, methodKind: kind === "L" ? "T" : kind, title: "Fixture", state, source: {}, sent: null,
  values: { client_loaded: "28.4 s", stalls: "0", ...(finding ? { finding: { text: "Frames keep dropping during playback.", glyph: "warn", role: "warn" } } : {}) },
  notes: finding && note ? { finding: note } : {} });
const page = (m, id) => draw.pi.playbackInfoPanelHtml(m, id, "dock");

test("the contract field is a home on Playback health with a place on Overview", () => {
  const field = contract.fields.find((f) => f.id === "finding");
  assert.deepEqual([field.home, field.summary, field.applies_to], ["health", ["overview"], ["D", "R", "T", "C"]]);
  assert.ok(field.available_on.includes("web"));
});

test("Overview draws a second line on Playback health with its own glyph, and speaks it", () => {
  for (const kind of ["D", "R", "T", "C"]) {
    const html = page(model(kind), "overview"), row = html.slice(html.indexOf('data-pi-key="topic:health"'));
    const button = row.slice(0, row.indexOf("</button>"));
    assert.match(button, /28\.4 s buffered · 0 interruptions/);
    assert.match(button, /pi-line pi-warn"><svg[^>]*>.*<\/svg>Frames keep dropping during playback</);
    assert.match(button, /aria-label="Playback health, 28\.4 seconds buffered, 0 interruptions, warning, frames keep dropping during playback"/);
    assert.doesNotMatch(html, /Try a lower quality/, "the suggestion belongs to the page");
  }
  const buffering = page(model("T", { state: "buffering" }), "overview");
  assert.match(buffering, /aria-label="Playback health, warning, buffering, 28\.4 seconds buffered, 0 interruptions, warning, frames keep/);
});

test("Playback health opens with the sentence, then the suggestion when there is one", () => {
  const m = model("T"), html = page(m, "health");
  assert.equal(m.pages.find((p) => p.id === "health").groups[0].key, "finding");
  assert.ok(html.indexOf("Frames keep dropping during playback.") < html.indexOf("Device buffer"));
  assert.match(html, /Try a lower quality\./);
  assert.doesNotMatch(html, /Playback finding/, "a sentence, not a label and a value");
  assert.doesNotMatch(page(model("T", { note: null }), "health"), /Try a lower quality/);
});

test("nothing is drawn without a finding, on Live TV, or in the strip", () => {
  const drawn = (m) => m.tabs.map((id) => page(m, id)).join("");
  assert.doesNotMatch(drawn(model("T", { finding: false })), /Frames keep|pi-finding|Playback finding/);
  assert.doesNotMatch(drawn(model("L")), /Frames keep|pi-finding/);
  assert.doesNotMatch(draw.pi.playbackInfoStripHtml(model("T")), /Frames keep/);
});

test("the report includes the sentence and the suggestion", () => {
  assert.match(draw.pi.playbackInfoReport(model("T")), /Playback finding: Frames keep dropping during playback\. \(Try a lower quality\.\)/);
});
