"use strict";
// Atmos and DTS:X marks come from the server's probe fact, never from a
// track's title, which is whatever the file's author typed.
const assert=require("node:assert/strict");
const fs=require("node:fs");
const vm=require("node:vm");
const test=require("node:test");
const web="crates/plurxd/src/web/";
const c=vm.createContext({console,fmtChannels:n=>n===8?"7.1":n===6?"5.1":String(n)});
vm.runInContext(fs.readFileSync(web+"detail/dynamic-range.js","utf8"),c);
const chip=(track)=>c.playbackAudioChip({channels:8,...track})?.text;

test("the player's audio chip reads the object-audio fact and not the title",()=>{
  assert.equal(chip({codec:"truehd",title:null,object_audio:"truehd_atmos"}),"ATMOS 7.1");
  assert.equal(chip({codec:"eac3",object_audio:"eac3_joc"}),"ATMOS 7.1");
  assert.equal(chip({codec:"dts",object_audio:"dts_x"}),"DTS:X 7.1");
  assert.equal(chip({codec:"dts",title:"Dolby Atmos",object_audio:"none"}),"DTS 7.1");
  assert.equal(chip({codec:"truehd",title:"Atmos"}),"TRUEHD 7.1","an unknown fact is no claim");
});

test("a title page names the object audio its file carries",()=>{
  const premium=(...audio_streams)=>c.premiumAudio({audio_streams});
  assert.equal(premium({codec:"ac3"},{codec:"truehd",object_audio:"truehd_atmos"}),"Atmos");
  assert.equal(premium({codec:"dts",object_audio:"dts_x"}),"DTS:X");
  assert.equal(premium({codec:"truehd",title:"Atmos",object_audio:"none"}),"TrueHD");
  assert.equal(premium({codec:"aac"}),null);
});
