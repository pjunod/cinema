"use strict";

const assert = require("node:assert/strict");
const test = require("node:test");
const policy = require("../../crates/plurxd/src/web/playback-policy.js");
const {shellSource} = require("../web/shell-source.js");

function declaration(name) {
  const source = shellSource().bodyScript;
  const plain = source.indexOf(`\nfunction ${name}(`);
  const start = plain >= 0 ? plain : source.indexOf(`\nasync function ${name}(`);
  assert.ok(start >= 0, `${name} must remain in the served shell`);
  const rest = source.slice(start + 1);
  const next = rest.search(/\n(?:async )?function /);
  return next < 0 ? rest : rest.slice(0, next);
}

test("media recovery shares the attach budget and never loops across reopens", () => {
  const decide = (overrides = {}) => policy.hlsMediaFatalAction({
    type: "mediaError",
    details: "fragParsingError",
    retryUsed: 0,
    itemRecoveries: 0,
    recoveredAtMs: null,
    nowMs: 10_000,
    ...overrides,
  });
  assert.equal(decide(), "recover");
  assert.equal(decide({ retryUsed: 1 }), "fallback");
  assert.equal(decide({ itemRecoveries: 1, recoveredAtMs: 9_000 }), "fallback");
  assert.equal(decide({ itemRecoveries: 2 }), "fallback");
  assert.equal(decide({ details: "bufferIncompatibleCodecsError" }), "fallback");
  assert.equal(decide({ details: "bufferAddCodecError" }), "fallback");
  assert.equal(decide({
    details: "bufferAppendError",
    sourceBufferName: "audio",
    itemRecoveries: 1,
    recoveredAtMs: 5_000,
  }), "swap_audio");
  assert.equal(decide({
    details: "bufferAppendError",
    sourceBufferName: "video",
    itemRecoveries: 1,
    recoveredAtMs: 5_000,
  }), "fallback");
  assert.equal(decide({ type: "networkError" }), "none");
});

test("the current fatal handler rescues before reporting terminal failure", () => {
  const handler = declaration("onHlsError");
  const recovery = handler.indexOf("PlaybackPolicy.hlsMediaFatalAction");
  const terminal = handler.indexOf('notifyPlaybackControl("failed"', recovery);
  assert.ok(recovery >= 0);
  assert.ok(terminal > recovery);
  assert.match(handler, /sourceBufferName:d\.sourceBufferName\|\|null/);
  assert.match(handler, /attachedPlayer\.hlsRetryUsed=.*\+1/);
});

// The server retires a paused rolling session after 180 s (ROLLING_PAUSE_GRACE)
// and answers 410 pause_grace_expired. The contract (§9.5): stay paused, and on
// Play open one replacement at the saved position rather than resume a loader
// into a playlist that now answers 404/410.
test("a paused rolling session's failure parks and Play reopens it", () => {
  const parks = (o) => policy.parksPausedPlaybackError(Object.assign(
    {wantsPlayback: false, sessionId: "s1", vod: false, networkFailure: true}, o));
  assert.equal(parks({}), true);
  assert.equal(parks({wantsPlayback: true}), false, "a viewer who is watching keeps recovery");
  assert.equal(parks({wantsPlayback: undefined}), false, "unknown intent is not a pause");
  assert.equal(parks({vod: true}), false, "VOD stays alive while paused");
  assert.equal(parks({sessionId: null}), false, "direct play has no session to retire");
  assert.equal(parks({networkFailure: false}), false, "a media fatal is not a retirement");

  assert.equal(policy.isPauseGraceExpiry({status: 410, code: "pause_grace_expired"}), true);
  assert.equal(policy.isPauseGraceExpiry({status: 410, code: "media_session_ended"}), false);
  assert.equal(policy.isPauseGraceExpiry(null), false);

  assert.equal(policy.pausedRetirementCurrent({sessionId: "s1"}, "s1"), true);
  assert.equal(policy.pausedRetirementCurrent({sessionId: "s1"}, "s2"), false,
    "a successor retires the latch by identity");
  assert.equal(policy.pausedRetirementCurrent(null, "s1"), false);

  const toggle = declaration("togglePlay");
  const latch = toggle.indexOf("PlaybackPolicy.pausedRetirementCurrent(");
  assert.ok(latch >= 0 && latch < toggle.indexOf("resumeHlsStartup(v,PLAYER)"),
    "Play checks the latch before resuming the loader in place");
  assert.match(toggle, /seekTo\(at,true,null,false(?:,|\))/, "the replacement is a forced reopen");

  const shell = shellSource().bodyScript;
  const errorListener = shell.slice(shell.indexOf('v.addEventListener("error",async()=>{'));
  const nativePark = errorListener.indexOf("PlaybackPolicy.parksPausedPlaybackError(");
  assert.ok(nativePark >= 0 && nativePark < errorListener.indexOf("PlaybackPolicy.fallbackAction("),
    "Safari's native network error parks before the rescue ladder");

  const fatal = declaration("onHlsError");
  const park = fatal.indexOf("PlaybackPolicy.parksPausedPlaybackError(");
  assert.ok(park >= 0 && park < fatal.indexOf("playbackControlHlsFatal("),
    "a paused rolling fatal parks before any recovery or surface");
});

// Play after a pause of a minute or more is a natural quality boundary. An
// optional Auto upgrade delegates to the retained-incumbent owner; it must
// leave attached playback alone and stand down when a newer intent wins.
// client-fix: web.play-after-a-long-pause-never-seeks-on-a-retained-route source=crates/plurxd/src/web/player/transport.js anchor="async function resumeQualityBoundary(p){"
test("Play after a long pause never seeks when Auto keeps the route", async () => {
  const toggle = declaration("togglePlay");
  assert.doesNotMatch(toggle, /if\(qualityBoundary\) seekTo\(/,
    "the resume boundary does not seek before it knows the route changes");
  assert.match(toggle, /if\(qualityBoundary\) resumeQualityBoundary\(PLAYER\)/);

  const run = async ({picked, during = () => {}, force = "auto", pendingOpen = false,
    switchResult = true}) => {
    const video = {};
    const incumbent = {id: "1", route: "encode", target_height: 1080};
    const switches = [], seeks = [];
    const player = {controlSeek: undefined, mediaAttachment: 7, wantsPlayback: true,
      qualityCandidateId: incumbent.id, qualityCandidates: [incumbent], abr: {switching: false}};
    const scope = {
      PLAYER: player, position: 100,
      document: {getElementById: id => id === "video" ? video : null},
      qualityForce: () => force,
      hasPendingPlaybackOpen: () => pendingOpen,
      pbPosSec: () => scope.position,
      naturalBoundaryQualityCandidate: async () => {
        scope.position = 101.2;   // playback ran on while the ask was out
        during(scope, player);
        return picked;
      },
      switchAutoCandidate: (...args) => { switches.push(args); return Promise.resolve(switchResult); },
      seekTo: async (...args) => { seeks.push(args); },
    };
    const body = `${declaration("resumeQualityBoundary")}
      return (p) => resumeQualityBoundary(p);`;
    const moved = await new Function("scope", `with(scope){${body}}`)(scope)(player);
    return {moved, seeks, switches, player, video, incumbent};
  };

  const kept = await run({picked: null});
  assert.equal(kept.moved, false);
  assert.deepEqual(kept.switches, [], "no optional change leaves the incumbent attached");
  assert.deepEqual(kept.seeks, [], "a retained route leaves the playing media alone");

  const candidate = {id: "2", route: "encode", target_height: 720};
  const changed = await run({picked: candidate});
  assert.equal(changed.moved, true);
  assert.deepEqual(changed.switches, [[changed.player, changed.video, changed.incumbent,
    {candidate, reason: "resume_quality_boundary", transition: "upgrade"}]],
    "the optional candidate is delegated to the retained-incumbent owner");
  assert.deepEqual(changed.seeks, [], "an Auto boundary does not synthesize a viewer seek");
  const refused = await run({picked: candidate, switchResult: false});
  assert.equal(refused.moved, false, "a refused optional change retains the incumbent");
  assert.equal(refused.switches.length, 1, "the incumbent owner makes the refusal");
  assert.deepEqual(refused.seeks, []);

  for (const during of [
    (scope, player) => { player.wantsPlayback = false; },
    (scope, player) => { player.controlSeek = {sequence: 1}; },
    (scope, player) => { player.mediaAttachment = 8; },
    (scope) => { scope.PLAYER = {}; },
    (scope, player) => { player.abr.switching = true; },
    (scope, player) => { player.pendingMediaChange = {reason: "auto"}; },
    (scope, player) => { player.autoFallbackInFlight = true; },
    (scope, player) => { player.directedChange = {settled: false}; },
  ]) {
    const superseded = await run({picked: candidate, during});
    assert.equal(superseded.moved, false);
    assert.deepEqual(superseded.switches, [],
      "a pause, seek, reattach, new player or an Auto change in flight supersedes it");
    assert.deepEqual(superseded.seeks, []);
  }
  const settled = await run({picked: candidate,
    during: (scope, player) => { player.directedChange = {settled: true}; }});
  assert.equal(settled.switches.length, 1, "a settled directed change does not hold the boundary");
  assert.deepEqual(settled.seeks, []);
  const pending = await run({picked: candidate, pendingOpen: true});
  assert.deepEqual(pending.switches, []);
  assert.deepEqual(pending.seeks, []);
  const pinned = await run({picked: candidate, force: "1080"});
  assert.deepEqual(pinned.switches, [], "a pinned quality has no Auto boundary");
  assert.deepEqual(pinned.seeks, []);

  // seekTo with a handed-in candidate: no second ask, and a change that fails
  // before attachment retires the intent without seeking the retained media.
  const seekRun = async ({changed}) => {
    const video = {currentTime: 101.2};
    const player = {abr: {}, method: "transcode", vod: true, sessionId: "s1", offset: 0};
    const calls = {asks: 0, changes: [], notified: 0, routed: 0};
    const scope = {
      PLAYER: player, document: {getElementById: () => video},
      pbTotalSec: () => 0, markerNowMs: () => 0, clientLog: () => {},
      playbackChangeAlreadyInFlight: () => false, playerActivity: () => {},
      beginPlaybackControlSeek: (p, sec) => (p.controlSeek = {targetMs: Math.round(sec * 1000)}),
      endWait: () => {}, restartPendingPlaybackOpen: () => false,
      hasPendingPlaybackOpen: () => false, qualityForce: () => "auto",
      naturalBoundaryQualityCandidate: async () => { calls.asks += 1; return null; },
      requestPlaybackMediaChange: async (p, change) => { calls.changes.push(change); return changed; },
      notifyPlaybackControl: () => { calls.notified += 1; },
      playbackSeekBufferedRangesMs: () => { calls.routed += 1; return []; },
      setTimeout: (done) => { done(); return 0; },
    };
    const body = `${declaration("seekTo")}
      return (...args) => seekTo(...args);`;
    await new Function("scope", `with(scope){${body}}`)(scope)(
      101.2, false, null, false, null, {qualityBoundary: true, boundaryCandidate: candidate});
    return {video, player, calls};
  };
  const failed = await seekRun({changed: false});
  assert.equal(failed.calls.asks, 0, "the handed-in route is not asked for again");
  assert.equal(failed.calls.changes.length, 1);
  assert.equal(failed.calls.changes[0].candidateId, "2");
  assert.equal(failed.calls.routed, 0, "a failed boundary change does not fall through to a seek");
  assert.equal(failed.video.currentTime, 101.2);
  assert.equal(failed.player.controlSeek, null, "the intent is retired, not left pending");
  assert.equal(failed.calls.notified, 1);
  assert.equal(failed.player.abr.requestedCandidateId, null);
  const landed = await seekRun({changed: true});
  assert.equal(landed.calls.routed, 0);
  assert.notEqual(landed.player.controlSeek, null, "a successful change keeps its own intent");

  const seek = declaration("seekTo");
  assert.match(seek, /const candidate=boundaryCandidate\|\|await naturalBoundaryQualityCandidate\(me,seekIntent\);/);
});
