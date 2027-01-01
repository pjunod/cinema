"use strict";
const test = require("node:test");

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const {shellSource} = require("./shell-source.js");
// The markup, for the player's own DOM, and the body rows, for the code
// that paints into it — the two halves index.html used to hold together.
const {html, bodyScript} = shellSource();
const source = `${html}\n${bodyScript}`;
const playerLine = source.split("\n").find((line) => line.includes('id="player"'));
assert.ok(playerLine, "the shipped player markup must remain on a discoverable line");

const timelineAt = playerLine.indexOf('id="ptimeline"');
const transportAt = playerLine.indexOf('id="ptransport"');
assert.ok(timelineAt >= 0, "the player has no timeline row");
assert.ok(transportAt > timelineAt, "the timeline row must precede the transport row");

const timeline = playerLine.slice(timelineAt, transportAt);
assert.equal((timeline.match(/tabindex=/g) || []).length, 1, "the timeline row has more than one tab stop");
assert.match(timeline, /id="pseek"[^>]*tabindex="0"/, "the timeline itself must be its only tab stop");

const modalTag = playerLine.match(/^<div class="modal"[^>]*>/)?.[0] || "";
assert.match(modalTag, /role="dialog"/);
assert.match(modalTag, /aria-modal="true"/);
assert.match(modalTag, /aria-label="Player"/);

const menuButtons = [...playerLine.matchAll(/<button class="[^"]+"[^>]*onclick="toggleMenu\([^>]+>/g)]
  .map((match) => match[0]);
assert.ok(menuButtons.length >= 4, "the transport row lost an option menu");
for (const button of menuButtons) {
  assert.match(button, /aria-haspopup="menu"/, `menu opener lacks aria-haspopup: ${button}`);
  assert.match(button, /aria-expanded="false"/, `menu opener lacks aria-expanded: ${button}`);
}

// Derived from the fixture, not from the DOM it is checking: a reorder there
// fails here. The web is the surface with the most controls the row grammar
// has to name — `title_info` and `fullscreen` exist nowhere else — and the one
// that renders `info` in the bar rather than the transport row, which the
// fixture says in `surface_placement` rather than leaving to a comment.
const contract = require("../playback/player-input-contract.json");
const rowFor = (id) => {
  const row = contract.controls.rows.find((entry) => entry.id === id);
  assert.ok(row, `the contract has no ${id} row`);
  return row;
};
const WEB_ELEMENT_FOR_ITEM = {
  replay: null, // ten-foot only; the web draws no replay button
  skip_back_30: "pbback30",
  skip_back: "pbback",
  play_pause: "pbplay",
  skip_forward: "pbforward",
  skip_forward_30: "pbforward30",
  audio: "pbaudio",
  subtitles: "pbsubs",
  quality: "pbquality",
  settings: "pbsettings",
  info: "statsbtn",
  pip: "pbpip",
  title_info: "pbinfo",
  fullscreen: "pbfs",
  larger: "pblarger",
  close: "pbclose",
  airplay: "apbtn",
  spacer: null,
};

const barAt = playerLine.indexOf('id="pbar"');
assert.ok(barAt >= 0 && barAt < timelineAt, "the player lost its top bar");
const bar = playerLine.slice(barAt, timelineAt);
const transport = playerLine.slice(transportAt, playerLine.indexOf('id="pinfo"'));
const placement = rowFor("transport").surface_placement || {};
const movedOnDesktop = Object.entries(placement)
  .filter(([, where]) => where.desktop)
  .map(([item, where]) => ({ item, ...where.desktop }));

const rowItems = (rowId) => {
  const items = rowFor(rowId).items.filter(
    (item) => !movedOnDesktop.some((move) => move.item === item),
  );
  for (const move of movedOnDesktop) {
    if (move.row === rowId) items.splice(move.position, 0, move.item);
  }
  return items;
};

for (const [rowId, markup] of [["transport", transport], ["bar", bar]]) {
  const items = rowItems(rowId);
  let previous = -1;
  for (const item of items) {
    assert.ok(item in WEB_ELEMENT_FOR_ITEM, `the fixture's ${rowId} row gained ${item}`);
    const id = WEB_ELEMENT_FOR_ITEM[item];
    if (!id) continue;
    const current = markup.indexOf(`id="${id}"`);
    assert.ok(current >= 0, `${id} is missing from the ${rowId} row`);
    assert.ok(current > previous, `${id} is outside the shared ${rowId} row order`);
    previous = current;
  }
}

assert.match(source, /function settingsMenuHtml\(\)/);
assert.match(source, /Auto-skip intro and credits/);
assert.match(source, /Autoplay next episode/);
assert.match(source, /<div class="amsec">Audio sync<\/div>/);

process.stdout.write("PASS player DOM follows the shared row and dialog contract\n");

test("embedded watch controls preserve the native video backing", () => {
  const css = fs.readFileSync(path.join(__dirname, "../../crates/plurxd/src/web/app.css"), "utf8");
  const host = css.match(/\.modal\.watch-host\s*\{([^}]+)\}/)?.[1] || "";
  assert.match(host, /(?:^|;)\s*background:\s*#[\da-f]{6}\s*(?:;|$)/i);
  assert.match(host, /(?:^|;)\s*border-radius:\s*0\s*(?:;|$)/);
  assert.match(css, /\.modal\.watch-host:not\(\.watch-full\)\s+:is\(\.pbtn,\s*\.pskip button\)\s*\{\s*backdrop-filter:\s*none\s*;?\s*\}/);
});

// Playback info is a non-modal dialog inside the player, with its stats
// strip beside it; the page model behind both is exercised in
// tests/web/playback-info-panel.test.js.
const infoPanel = playerLine.match(/<div class="pi-panel" id="statsov"[^>]*>/)?.[0] || "";
assert.match(infoPanel, /role="dialog"/);
assert.match(infoPanel, /aria-modal="false"/);
assert.match(infoPanel, /aria-label="Playback info"/);
assert.match(playerLine, /<div class="pi-strip" id="pistrip" role="group" aria-label="Playback stats" hidden><\/div>/);
assert.doesNotMatch(playerLine, /data-stats-mode|statshd|statsbody/);
assert.match(playerLine, /id="statsbtn"[^>]*aria-haspopup="dialog"[^>]*aria-expanded="false"/);
process.stdout.write("PASS playback information is a labelled non-modal dialog with its strip\n");

// ---------------------------------------------------------------------------
// F-web-13: the two transports that are not a keyboard.
//
// Both live inside the `player-input-adapter` fence region in player/stats.js,
// which `scripts/player-input-fence` keeps as the player's ONE key adapter.
// These execute the shipped functions rather than matching their text.

function shipped(name) {
  let at = bodyScript.indexOf(`\nfunction ${name}(`);
  if (at < 0) at = bodyScript.indexOf(`\nasync function ${name}(`);
  assert.ok(at >= 0, `the shell no longer declares ${name}`);
  const rest = bodyScript.slice(at + 1);
  const ends = ["\nfunction ", "\nasync function ", "\nconst ", "\nlet ", "\nwindow.", "\ndocument."]
    .map((kind) => rest.indexOf(kind, 1)).filter((where) => where !== -1);
  return ends.length ? rest.slice(0, Math.min(...ends)) : rest;
}

test("quality menu uses standard tiers and discloses SDR without changing selection IDs",()=>{
  const modes=bodyScript.match(/const QUALITY_MODES=\[.*?\];/s)[0];
  const heights=bodyScript.match(/const STANDARD_QUALITY_FRAMES=\[.*?\];/s)[0]+bodyScript.match(/const QUALITY_CROP_TOLERANCE=.*?;/)[0];
  const player={source:{hdr:"dolby_vision"},deliveredRange:"hdr10"};
  let saved="1608";
  const policy={
    normalizedLadder:ladder=>ladder||[],
    transcodeHeight:value=>Number(value)||0
  };
  const {options,label}=new Function("PLAYER","localStorage","PlaybackPolicy",
    [modes,heights,...[
      "sourceDynamicRange","playQuality","playbackQualityResolution",
      "qualityCapLabel","qualitySourceIsHdr","qualityOptions","qualityLabel"
    ].map(shipped),"return {options:qualityOptions,label:qualityLabel};"].join("\n"))(
      player,{getItem:key=>key==="plurx_quality"?saved:null},policy);
  const encode=(target_height,width,height,grade)=>({
    target_height,width,height,grade,route:"encode",decoder_compatible:true
  });
  player.qualityCandidates=[
    encode(1608,3840,1608,"sdr"),
    {...encode(1608,3840,1608,"hdr10"),decoder_compatible:false},
    {...encode(1608,3840,1608,"hdr10"),route:"remux"},
    encode(1080,1920,800,"hdr10"),
    encode(720,1728,720,"sdr"),
    encode(720,1728,720,"hdr10"),
    encode(480,1152,480,undefined),
  ];
  assert.deepEqual(options(),[
    ["auto","Auto"],["original","Original"],["nomse","Original · one stream"],
    ["1608","4K · SDR transcode"],["1080","1080p"],
    ["720","720p · may convert to SDR"],["480","480p · may convert to SDR"],
  ]);
  assert.equal(label(),"4K · SDR transcode");
  player.qualityCandidates.push(encode(2160,3840,2160,"sdr"));
  assert.deepEqual(options().slice(3,5),[
    ["2160","4K · SDR transcode · 2160p cap"],["1608","4K · SDR transcode · 1608p cap"]
  ]);
  player.qualityCandidates.push(encode(800,800,1920,"hdr10"));
  assert.deepEqual(options().find(([id])=>id==="800"),["800","1080p · 800p cap"],
    "rotated 1920×800 keeps its tier without colliding with the 1080 cap");
  player.qualityCandidates.pop();
  player.qualityCandidates.push(encode(1608,2560,1440,"sdr"));
  assert.deepEqual(options()[4],["1608","Up to 1608p · SDR transcode"]);
  const mixedCatalog=player.qualityCandidates;
  // The server's catalog for a 3840×1608 source: the source-height rung keeps
  // the raster, lower rungs scale the height and keep the scope width ratio.
  player.qualityCandidates=[
    encode(1608,3840,1608,"hdr10"),encode(1440,3438,1440,"sdr"),
    encode(1080,2580,1080,"sdr"),encode(720,1720,720,"sdr"),
  ];
  assert.deepEqual(options().slice(3),[
    ["1608","4K"],["1440","1440p · SDR transcode"],
    ["1080","1080p · SDR transcode"],["720","720p · SDR transcode"],
  ],"a scope title's rungs keep distinct tiers instead of two 4K entries");
  assert.equal(options()[0][1],"Auto","Auto can still reach the HDR10 rung");
  player.qualityCandidates=[encode(1620,3840,1620,"hdr10"),encode(1440,3414,1440,"hdr10"),
    encode(1080,2560,1080,"hdr10"),encode(480,1138,480,"hdr10")];
  assert.deepEqual(options().slice(3).map(([,label])=>label),["4K","1440p","1080p","480p"],
    "a rung whose width lands on a standard long edge keeps its own height's tier");
  player.qualityCandidates=[
    encode(1440,3438,1440,"sdr"),{...encode(1608,3840,1608,"hdr10"),decoder_compatible:false},
    {...encode(1608,3840,1608,"hdr10"),route:"original",decoder_compatible:false},
  ];
  assert.deepEqual(options()[0],["auto","Auto · SDR transcode"],
    "Auto discloses SDR when every route this decoder can play is SDR");
  assert.deepEqual(options().slice(1,3),[["original","Original"],["nomse","Original · one stream"]]);
  player.qualityCandidates=mixedCatalog;
  player.source={hdr:""};
  player.deliveredRange="sdr";
  assert.deepEqual(options().slice(5,7),[["1080","1080p"],["720","720p"]]);
  player.source={hdr_format:"Dolby Vision"};
  player.qualityCandidates=[];
  assert.equal(options().length,3,"an empty catalog never falls back to an encode ladder");
  assert.equal(label(),"Saved 1608p cap · may convert to SDR");
  player.qualityCandidates=null;
  player.ladder=[{height:1080},{height:2160}];
  assert.deepEqual(options().slice(3),[["2160","4K · may convert to SDR"],["1080","1080p · may convert to SDR"]]);
  saved="original";
  assert.equal(label(),"Original");
});

test("quality controls describe presented frames and announce only completed quality changes",()=>{
  const nodes=Object.fromEntries(["pbqualitymode","pbqualitycurrent","pqualitynotice","pbquality"]
    .map(id=>[id,{textContent:"",hidden:true,setAttribute(name,value){this[name]=value;}}]));
  const v={videoWidth:1920,videoHeight:800,seeking:false};
  let now=0,mode="auto",video=v,owns=true;
  const p={mediaAttachment:{id:1,qualityRange:"sdr"},deliveredRange:"sdr",qualityCandidateId:"original"};
  const surface={surface:{kind:"none"}};
  const update=new Function("PLAYER","document","performance","playQuality","playbackOwnsAttachedMedia","PLAYBACK_SURFACE",
    [bodyScript.match(/const STANDARD_QUALITY_FRAMES=\[.*?\];/s)[0],bodyScript.match(/const QUALITY_CROP_TOLERANCE=.*?;/)[0],
      shipped("qualityCapLabel"),shipped("statsStreamFormat"),shipped("playbackQualityResolution"),shipped("playbackQualitySentHdr10Plus"),
      shipped("updatePlaybackQualityChrome"),
      "return updatePlaybackQualityChrome;"].join("\n"))(
      p,{getElementById:id=>id==="video"?video:nodes[id]}, {now:()=>now},()=>mode,()=>owns,surface);
  const present=()=>{p.presentationAdvancedAt=(p.presentationAdvancedAt||0)+1;
    p.transportPresentation={attachment:p.mediaAttachment,element:video};update(video,p);};
  update(null,p);
  update(v,p);
  assert.equal(nodes.pbqualitycurrent.textContent,"—","metadata alone cannot claim a picture");
  present();
  assert.equal(nodes.pbqualitymode.textContent,"Auto");
  assert.equal(nodes.pbqualitycurrent.textContent,"1080p","a cropped original is never labelled 800p");
  assert.equal(nodes.pqualitynotice.hidden,true,"initial playback has no quality-change popup");
  v.videoWidth=1728;v.videoHeight=720;
  update(v,p);
  assert.equal(nodes.pbqualitycurrent.textContent,"1080p","a changed intrinsic size needs fresh presentation proof");
  p.preparedCommitting={};present();
  assert.equal(nodes.pbqualitycurrent.textContent,"1080p","an unproven exposed successor remains under rollback");
  delete p.preparedCommitting;
  v.videoWidth=1920;v.videoHeight=800;present();
  assert.equal(nodes.pqualitynotice.hidden,true,"a failed staging and rollback announce nothing");
  v.videoWidth=1728;v.videoHeight=720;p.qualityCandidateId="encode-720";present();
  assert.equal(nodes.pbqualitycurrent.textContent,"720p");
  assert.equal(nodes.pqualitynotice.textContent,"Quality changed: 1080p → 720p");
  assert.equal(nodes.pqualitynotice.hidden,false);
  assert.match(nodes.pbquality.title,/1728×720/);
  now=4000;present();
  assert.equal(nodes.pqualitynotice.hidden,true,"the notice expires on the existing sampling tick");
  p.mediaAttachment={id:2,qualityRange:"sdr"};present();
  assert.equal(nodes.pqualitynotice.hidden,true,"a same-quality seek or reopen is quiet");
  mode="1080";present();
  assert.equal(nodes.pbqualitymode.textContent,"Manual");
  assert.equal(nodes.pbqualitycurrent.textContent,"720p","the requested rung never replaces observed dimensions");
  assert.equal(nodes.pqualitynotice.hidden,true,"a menu choice alone cannot announce a quality change");
  p.qualityCandidateId="encode-720-new-audio";present();
  assert.equal(nodes.pqualitynotice.hidden,true,"an audio-only candidate change is not a video-quality change");
  p.mediaAttachment.qualityRange="hdr10";p.deliveredRange="hdr10";p.qualityCandidateId="encode-720-hdr";present();
  assert.equal(nodes.pqualitynotice.textContent,"Quality changed: 720p · HDR10");
  surface.surface={kind:"blocking"};update(v,p);
  assert.equal(nodes.pqualitynotice.hidden,true,"a quality notice cannot compete with the playback failure surface");
  surface.surface={kind:"none"};present();
  assert.equal(nodes.pqualitynotice.hidden,true,"dismissed notices do not reappear after recovery");
  p.qualityCandidates=[{id:"codec-before",planned_codec:"h264"},{id:"codec-after",planned_codec:"hevc"}];
  p.qualityCandidateId="codec-before";present();
  p.qualityCandidateId="codec-after";present();
  assert.equal(nodes.pqualitynotice.textContent,"Quality changed: 720p · HDR10 · HEVC",
    "a confirmed codec change is visible even when dimensions stay the same");
  v.videoWidth=3840;v.videoHeight=1608;present();
  assert.equal(nodes.pbqualitycurrent.textContent,"4K");
  assert.equal(nodes.pbquality["aria-label"],"Playback quality: Manual · 4K (3840×1608) · HDR10");
  p.mediaAttachment={id:3,qualityRange:"sdr"};update(v,p);
  assert.match(nodes.pbquality.title,/HDR10$/,"range changes need attached presentation proof");
  present();
  assert.equal(nodes.pqualitynotice.textContent,"Quality changed: 4K · SDR · HEVC");
  assert.match(nodes.pbquality.title,/SDR$/);
  p.mediaAttachment={id:4};p.deliveredRange="hdr10";present();
  assert.equal(nodes.pbquality["aria-label"],"Playback quality: Manual · 4K (3840×1608)",
    "a new ungraded attachment cannot promote the legacy decision hint");
  assert.equal(nodes.pqualitynotice.hidden,true,"an ungraded attachment clears the previous range notice");
  p.sessionId="current";p.health={id:"retired",stream_format:{dynamic_range:"hdr10"}};
  present();
  assert.doesNotMatch(nodes.pbquality.title,/HDR10/);
  p.health={id:"current",stream_format:{dynamic_range:"sdr"}};
  present();
  assert.match(nodes.pbquality.title,/SDR$/,"the exact session's stream report can supply missing range");
  v.videoWidth=1728;v.videoHeight=720;present();
  owns=false;v.videoWidth=1152;v.videoHeight=480;present();
  assert.equal(nodes.pbqualitycurrent.textContent,"720p","a requested destination cannot report predecessor dimensions");
  owns=true;video={videoWidth:1152,videoHeight:480,seeking:false};
  update(video,p);
  assert.equal(nodes.pbqualitycurrent.textContent,"720p","an element swap needs its own presentation proof");
  p.mediaAttachment={id:3};p.qualityCandidateId="encode-480";present();
  assert.equal(nodes.pbqualitycurrent.textContent,"480p");
  assert.equal(nodes.pqualitynotice.textContent,"Quality changed: 720p → 480p");
  v.videoWidth=3840;v.videoHeight=1608;video=v;present();
  v.videoWidth=3438;v.videoHeight=1440;present();
  assert.equal(nodes.pbqualitycurrent.textContent,"1440p","a scope 1440 rung is not another 4K");
  assert.equal(nodes.pqualitynotice.textContent,"Quality changed: 4K → 1440p");
  now=9000;present();
  v.videoWidth=3840;v.videoHeight=2160;present();
  v.videoWidth=3840;v.videoHeight=1608;present();
  assert.equal(nodes.pqualitynotice.textContent,"Quality changed: 3840×2160 → 3840×1608",
    "a raster change inside one tier is still announced");
});

test("the quality control names HDR10+ from the grade and the attribute bound to its own evidence",()=>{
  const nodes=Object.fromEntries(["pbqualitymode","pbqualitycurrent","pqualitynotice","pbquality"]
    .map(id=>[id,{textContent:"",hidden:true,setAttribute(name,value){this[name]=value;}}]));
  const v={videoWidth:3840,videoHeight:2160,seeking:false};
  let now=0;
  const p={mediaAttachment:{id:1,qualityRange:"hdr10",qualityHdr10Plus:"copied"},deliveredRange:"hdr10",
    deliveredHdr10Plus:"copied",qualityCandidateId:"original"};
  const update=new Function("PLAYER","document","performance","playQuality","playbackOwnsAttachedMedia","PLAYBACK_SURFACE",
    [bodyScript.match(/const STANDARD_QUALITY_FRAMES=\[.*?\];/s)[0],bodyScript.match(/const QUALITY_CROP_TOLERANCE=.*?;/)[0],
      shipped("qualityCapLabel"),shipped("statsStreamFormat"),shipped("playbackQualityResolution"),
      shipped("hdr10PlusAttribute"),shipped("hdr10PlusLabelRange"),shipped("playbackInfoPlayingRendition"),shipped("playbackQualitySentHdr10Plus"),
      shipped("updatePlaybackQualityChrome"),"return updatePlaybackQualityChrome;"].join("\n"))(
      p,{getElementById:id=>id==="video"?v:nodes[id]},{now:()=>now},()=>"auto",()=>true,{surface:{kind:"none"}});
  const present=()=>{p.presentationAdvancedAt=(p.presentationAdvancedAt||0)+1;
    p.transportPresentation={attachment:p.mediaAttachment,element:v};update(v,p);};
  present();
  assert.equal(nodes.pbquality["aria-label"],"Playback quality: Auto · 4K (3840×2160) · HDR10+",
    "a copied HDR10+ stream is not called HDR10");
  p.mediaAttachment={id:2,qualityRange:"hdr10",qualityHdr10Plus:"not_carried"};present();
  assert.match(nodes.pbquality.title,/· HDR10$/,"a re-encode that dropped the metadata is HDR10");
  assert.equal(nodes.pqualitynotice.hidden,true,"the attribute alone is not a quality change");
  p.mediaAttachment={id:3,qualityRange:"hdr10"};present();
  assert.match(nodes.pbquality.title,/· HDR10$/,"no answer is never promoted from the decision's hint");
  p.sessionId="s1";
  p.health={id:"s1",stream_format:{dynamic_range:"hdr10"},
    sent_stream:{session:{kind:"hls",id:"s1"},video:{hdr10plus:{value:"carried",basis:"planned"}}}};
  present();
  assert.match(nodes.pbquality.title,/· HDR10\+$/,"the session's own sent stream answers beside its stream report");
  p.health.sent_stream.video.hdr10plus.basis="unknown";present();
  assert.match(nodes.pbquality.title,/· HDR10$/,"an unsampled, unplanned reading is no answer");
  p.health.sent_stream.video.hdr10plus.basis="sampled";p.health.sent_stream.rendition="b".repeat(64);
  p.hls={currentLevel:0,levels:[{url:`/api/v1/hls/s1/video/${"a".repeat(64)}/index.m3u8`}]};present();
  assert.match(nodes.pbquality.title,/· HDR10$/,"another rendition's description cannot name the playing one");
  p.health.sent_stream.rendition="a".repeat(64);present();
  assert.match(nodes.pbquality.title,/· HDR10\+$/,"the playing rendition's own description answers");
  delete p.hls;delete p.health.sent_stream.rendition;
  p.health.sent_stream.session.id="retired";present();
  assert.match(nodes.pbquality.title,/· HDR10$/,"another session's description cannot supply the attribute");
  p.mediaAttachment.qualityHdr10Plus="copied";present();
  assert.match(nodes.pbquality.title,/· HDR10$/,
    "a stream report's grade takes its attribute from the same report, never the attachment");
  p.health={id:"s1",stream_format:{dynamic_range:"sdr"},
    sent_stream:{session:{kind:"hls",id:"s1"},video:{hdr10plus:{value:"copied",basis:"planned"}}}};
  present();
  assert.match(nodes.pbquality.title,/· SDR$/,"HDR10+ is only ever an attribute of an HDR10 picture");
});

test("quality tiers name crops and height-scaled wide encodes, and nothing else",()=>{
  const resolution=new Function([bodyScript.match(/const STANDARD_QUALITY_FRAMES=\[.*?\];/s)[0],
    bodyScript.match(/const QUALITY_CROP_TOLERANCE=.*?;/)[0],shipped("qualityCapLabel"),shipped("playbackQualityResolution"),"return playbackQualityResolution;"].join("\n"))();
  for(const [w,h,want] of [[3840,1608,"4K"],[3438,1440,"1440p"],[2580,1080,"1080p"],[1720,720,"720p"],
    [1920,800,"1080p"],[2560,1072,"1440p"],[7680,3200,"8K"],[4096,2160,"4K"],[2160,3840,"4K"],
    [800,1920,"1080p"],[1280,540,"540p"],[1280,536,"720p"],[960,540,"540p"],[720,576,"576p"],
    [720,480,"480p"],[1440,1080,"1080p"],[0,1080,null],[1000,1000,null],
    [3832,1596,"4K"],[1916,796,"1080p"],[4096,1716,"4K"],[3440,1440,"1440p"]])
    assert.equal(resolution(w,h),want,`${w}×${h}`);
  // A rung the server scaled to a standard height is that height, even when
  // its width is a standard frame's long edge.
  for(const [w,h,want] of [[2560,1080,"1080p"],[960,480,"480p"]])
    assert.equal(resolution(w,h),want,`${w}×${h}`);
});

test("quality notice stays inside the fullscreen player without adding a transport stop",()=>{
  assert.match(playerLine,/<button class="picon" id="pbquality"[^>]*>[^]*?id="pbqualitymode"[^]*?id="pbqualitycurrent"/);
  assert.match(playerLine,/<div class="pquality-notice" id="pqualitynotice" role="status" aria-live="polite" aria-atomic="true" hidden>/);
  assert.ok(playerLine.indexOf('id="pqualitynotice"')>playerLine.indexOf('id="player"'));
});

// A television's Back button. Escape is a keyboard's answer and no remote
// sends it; each TV platform has its own, and until these landed the page
// navigated away from the player — on a TV, out of the app.
{
  const contractInput = new Function(`${shipped("playerContractInput")}\nreturn playerContractInput;`)();
  for (const [event, why] of [
    [{ key: "Escape" }, "a desktop keyboard"],
    [{ key: "GoBack" }, "Fire TV Silk and Android TV name the key"],
    [{ key: "BrowserBack" }, "desktop Chromium's own back key"],
    [{ key: "Unidentified", keyCode: 10009 }, "Tizen"],
    [{ key: "Unidentified", keyCode: 461 }, "webOS"],
  ]) {
    assert.equal(contractInput(event, "hidden"), "back", `${why} must reach the contract as back`);
  }
  // Nothing else became Back on the way.
  assert.equal(contractInput({ key: "Unidentified", keyCode: 462 }, "hidden"), null);
  assert.equal(contractInput({ key: "Backspace" }, "hidden"), null);
  process.stdout.write("PASS every television's Back key reaches the contract as back\n");
}

// MediaSession: the OS media keys, a headset button, the lock screen.
//
// The handlers are composed with the shipped routing (`watchRouteInput` over
// the real contract table) and the shipped intent reader. `togglePlay` is a
// seam here that flips `PLAYER.wantsPlayback`, which is what the real one does
// on an attached player; `web-control.test.js` drives the real `togglePlay`
// through the reattach window, where the element and the intent disagree.
const PlaybackPolicy = require("../../crates/plurxd/src/web/playback-policy.js");
function mediaSessionHarness(navigatorStub, { state = "transport", autoNext = true, meta = null, wantsPlayback = false } = {}) {
  const log = [];
  const world = { state, autoNext };
  const video = { paused: true, ended: false, playbackRate: 1 };
  const PLAYER = { wantsPlayback, meta };
  const run = new Function(
    "navigator", "document", "PlaybackPolicy", "PLAYER", "world", "log",
    [
      "const WATCH=null, play={}, PLAY_OPEN_GATE={current:()=>false};",
      "function playerInputState(){return world.state;}",
      "function togglePlay(){PLAYER.wantsPlayback=!PLAYER.wantsPlayback;log.push(PLAYER.wantsPlayback?'toggle:play':'toggle:pause');}",
      "function commitPendingSeek(){log.push('commit');}",
      "function nudge(d){log.push(d);}",
      "function autoNextOn(){return world.autoNext;}",
      "function playNextEpisode(){log.push('next');}",
      shipped("playerInputSurface"), shipped("playerPanelOutcome"), shipped("watchRouteInput"), shipped("playerWantsPlayback"),
      shipped("setPlayerMediaAction"), shipped("playerMediaPlayPause"), shipped("playerMediaSkip"),
      shipped("playerNextTrackOffered"), shipped("syncPlayerNextTrack"),
      shipped("installPlayerMediaSession"), shipped("clearPlayerMediaSession"),
      "return {installPlayerMediaSession, clearPlayerMediaSession, syncPlayerNextTrack};",
    ].join("\n"),
  )(navigatorStub, { getElementById: (id) => (id === "statsov" ? null : video) }, PlaybackPolicy, PLAYER, world, log);
  return { run, log, world, video, PLAYER };
}
function recordingNavigator({ refuse = [] } = {}) {
  const handlers = {};
  return {
    handlers,
    mediaSession: {
      playbackState: "none",
      setActionHandler(action, handler) {
        // A browser throws NotSupportedError for an action it does not know.
        if (refuse.includes(action)) throw new Error("NotSupportedError");
        handlers[action] = handler;
      },
      setPositionState() {},
    },
  };
}

{
  // A browser without the API is asked for nothing at all.
  const { run } = mediaSessionHarness({});
  assert.equal(run.installPlayerMediaSession(), false, "a browser with no mediaSession was still asked for handlers");
}

{
  const nav = recordingNavigator({ refuse: ["nexttrack"] });
  const { run, log, world, PLAYER, video } = mediaSessionHarness(nav);
  const { handlers } = nav;
  assert.equal(run.installPlayerMediaSession(), true);
  // The unknown action did not take the ones after it down with it.
  assert.deepEqual(Object.keys(handlers).sort(), ["pause", "play", "seekbackward", "seekforward"]);

  // play and pause are separate and each is idempotent ON THE VIEWER'S
  // INTENT. The element here stays paused throughout — the reattach window —
  // and that must not decide anything.
  handlers.play();
  assert.deepEqual(log, ["toggle:play"], "play did not start a film the viewer had paused");
  handlers.play();
  assert.deepEqual(log, ["toggle:play"], "play on a film the viewer wants playing toggled it off (the element was merely paused)");
  handlers.pause();
  assert.deepEqual(log, ["toggle:play", "toggle:pause"]);
  handlers.pause();
  assert.deepEqual(log, ["toggle:play", "toggle:pause"], "pause on a paused film toggled it back on");
  // An ended element reads as not playing: `play` is the replay, `pause` nothing.
  PLAYER.wantsPlayback = true; video.ended = true; log.length = 0;
  handlers.pause();
  assert.deepEqual(log, [], "pause on an ended film asked togglePlay, which replays it");
  handlers.play();
  assert.deepEqual(log, ["toggle:pause"], "play on an ended film did not reach togglePlay's replay");
  video.ended = false; PLAYER.wantsPlayback = true; log.length = 0;

  // Seek uses the browser's own offset when it sends one, and the player's
  // ten seconds when it does not — and never in the wrong direction.
  handlers.seekbackward({});
  handlers.seekforward({});
  handlers.seekbackward({ seekOffset: 30 });
  handlers.seekforward({ seekOffset: -30 });
  assert.deepEqual(log, [-10, 10, -30, 30]);

  // The contract table decides, as it does for the keys (§5).
  // failed × play_pause = ignore: a headset press on a blocking prompt.
  world.state = "failed"; log.length = 0; PLAYER.wantsPlayback = false;
  handlers.play(); handlers.seekforward({});
  assert.deepEqual(log, [], "a blocking prompt did not ignore the OS transport");
  assert.equal(PLAYER.wantsPlayback, false);
  // scrub × play_pause = commit_then_toggle_play; scrub × skip = ignore.
  world.state = "scrub"; PLAYER.wantsPlayback = true;
  handlers.play();
  assert.deepEqual(log, ["commit"], "play during a pending seek must commit it and keep playing");
  handlers.pause();
  assert.deepEqual(log, ["commit", "commit", "toggle:pause"], "pause during a pending seek must commit it, then pause");
  handlers.seekbackward({}); handlers.seekforward({ seekOffset: 5 });
  assert.equal(log.length, 3, "a skip during a pending seek replaced its target");
  // menu and info × skip = ignore; play_pause still toggles.
  for (const state of ["menu", "info"]) {
    world.state = state; log.length = 0; PLAYER.wantsPlayback = true;
    handlers.seekforward({}); handlers.seekbackward({});
    handlers.pause();
    assert.deepEqual(log, ["toggle:pause"], `${state}: skips must be ignored and pause must still pause`);
  }
  // hidden and timeline skip, as the keys do.
  for (const state of ["hidden", "timeline"]) {
    world.state = state; log.length = 0;
    handlers.seekforward({ seekOffset: 15 });
    assert.deepEqual(log, [15], `${state}: the OS skip must reach nudge`);
  }

  run.clearPlayerMediaSession();
  assert.deepEqual(Object.values(handlers).filter(Boolean), [], "closing left a handler installed");
  assert.equal(nav.mediaSession.playbackState, "none");
  process.stdout.write("PASS the OS transport installs feature-detected, routes through the contract table, keeps play and pause apart on intent, and is handed back on close\n");
}

// Next exists only while autoplay-next is on, and only for what can be an
// episode: a browser draws a Next button for any action with a handler.
{
  const nav = recordingNavigator();
  const { run, log, world, PLAYER } = mediaSessionHarness(nav, { autoNext: false });
  run.installPlayerMediaSession();
  assert.equal(nav.handlers.nexttrack ?? null, null, "Next was registered with autoplay-next off");
  world.autoNext = true; run.syncPlayerNextTrack();
  assert.equal(typeof nav.handlers.nexttrack, "function", "turning autoplay-next on did not offer Next");
  nav.handlers.nexttrack();
  assert.deepEqual(log, ["next"]);
  world.autoNext = false; run.syncPlayerNextTrack();
  assert.equal(nav.handlers.nexttrack, null, "turning autoplay-next off left Next on the lock screen");
  world.autoNext = true; PLAYER.meta = { kind: "movie" }; run.syncPlayerNextTrack();
  assert.equal(nav.handlers.nexttrack, null, "a movie was offered a next episode");
  PLAYER.meta = { kind: "episode" }; run.syncPlayerNextTrack();
  assert.equal(typeof nav.handlers.nexttrack, "function");
  run.clearPlayerMediaSession();
  assert.equal(nav.handlers.nexttrack, null);
  run.syncPlayerNextTrack();
  assert.equal(nav.handlers.nexttrack, null, "a settings change after close re-installed Next for a player that is gone");
  // `setAutoNext` is where the setting changes; it has to re-sync.
  assert.match(shipped("setAutoNext"), /syncPlayerNextTrack\(\)/, "setAutoNext no longer re-syncs the OS transport's Next");
  process.stdout.write("PASS the OS transport offers Next only while autoplay-next is on, and follows the setting\n");
}

// The position goes out on the tick the player already runs, not on a new one.
{
  const states = [];
  const PLAYER = { wantsPlayback: true };
  const update = new Function(
    "navigator", "pbTotalSec", "pbShownSec", "PLAYER",
    `const play={}, PLAY_OPEN_GATE={current:()=>false};
     ${shipped("playerWantsPlayback")}
     ${shipped("updatePlayerMediaSession")}\nreturn updatePlayerMediaSession;`,
  );
  const session = { playbackState: "none", setPositionState: (state) => states.push(state) };
  const run = update({ mediaSession: session }, () => 7200, () => 900, PLAYER);
  run({ paused: false, playbackRate: 1 }, PLAYER);
  assert.equal(session.playbackState, "playing");
  assert.deepEqual(states, [{ duration: 7200, position: 900, playbackRate: 1 }]);
  // The reattach window: the element is paused, the viewer is not. The OS
  // must keep showing Pause, or the next press arrives as `play`.
  run({ paused: true, playbackRate: 1 }, PLAYER);
  assert.equal(session.playbackState, "playing", "a reattach's paused element told the OS the viewer had paused");
  PLAYER.wantsPlayback = false;
  run({ paused: true, playbackRate: 1 }, PLAYER);
  assert.equal(session.playbackState, "paused");
  assert.equal(states.length, 3, "a paused player still publishes where it is");

  // A stream whose duration is still growing reports a position past the
  // duration routinely, and setPositionState throws on it. Say nothing rather
  // than throw out of the half-second tick.
  const growing = update({ mediaSession: session }, () => 0, () => 900, PLAYER);
  growing({ paused: false, playbackRate: 1 }, PLAYER);
  assert.equal(states.length, 3, "an unknown duration was published as a position state");
  process.stdout.write("PASS the OS transport takes its position from the sampling tick and its play state from the viewer's intent\n");
}
