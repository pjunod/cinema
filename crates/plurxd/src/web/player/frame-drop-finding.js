"use strict";

// Decides when Playback info says that frames keep dropping
// (docs/clients/PLAYBACK-INFO-FINDING-AMENDMENT.md §2). Observes only: it never
// changes quality, and it is separate from the frame-drop recorder, which the
// viewer can turn off.
//
// The rule is the native players' AutoDecodePressureWindow: two progressing,
// well-supplied intervals in a row that each lost at least three frames. Samples
// are kept at least `sampleMs` apart, which covers its one-second minimum.
const FRAME_DROP_FINDING_RULE=Object.freeze({sampleMs:2000,maxIntervalMs:5000,
  minDrops:3,minSpanMs:4000,minRunwaySeconds:10,clearMs:30000,seekSlackMs:1000});
/**
 * One observation of the attached stream.
 * @typedef {Object} FrameDropObservation
 * @property {any[]} stream     what identifies the attached stream; any change starts over
 * @property {number} now       milliseconds on a monotonic clock
 * @property {number} position  media position in milliseconds
 * @property {number} rate      playback rate
 * @property {number|null} dropped cumulative dropped frames, null when not reported
 * @property {boolean} playing  the picture is moving in a visible page
 * @property {boolean} eligible playing, well supplied, and no seek or change in progress
 */
function createFrameDropFinding(rule=FRAME_DROP_FINDING_RULE){
  let stream=[],previous=null,first=null,intervals=0,shown=false,calmMs=0,playedAt=null;
  const restart=()=>{first=null;intervals=0;};
  const sameStream=next=>next.length===stream.length&&next.every((part,index)=>part===stream[index]);
  /** @param {FrameDropObservation} o */
  function observe(o){
    if(!sameStream(o.stream)){ stream=o.stream.slice();previous=null;restart();shown=false;calmMs=0;playedAt=null; }
    // Only playback counts towards the time without drops, so a pause or a
    // buffering wait cannot retire the sentence.
    if(o.playing&&playedAt!=null) calmMs+=Math.max(0,Math.min(o.now-playedAt,rule.maxIntervalMs));
    playedAt=o.playing?o.now:null;
    if(shown&&calmMs>=rule.clearMs) shown=false;
    if(!o.eligible||!Number.isFinite(o.dropped)||!Number.isFinite(o.position)){ previous=null;restart();return shown; }
    const sample={at:o.now,position:o.position,dropped:o.dropped};
    if(!previous){ previous=sample;return shown; }
    const old=previous,elapsed=sample.at-old.at,progress=sample.position-old.position,drops=sample.dropped-old.dropped;
    // A counter or a position that went back belongs to another run, and a
    // position that jumped ahead is a seek that began and ended between ticks.
    if(elapsed<0||progress<0||drops<0||progress>elapsed*Math.max(1,o.rate||1)+rule.seekSlackMs){ previous=sample;restart();return shown; }
    if(elapsed<rule.sampleMs) return shown;
    previous=sample;
    if(elapsed>rule.maxIntervalMs||progress<elapsed/2||drops<rule.minDrops){ restart();return shown; }
    if(!first) first=old;
    intervals++;
    if(intervals>=2&&sample.at-first.at>=rule.minSpanMs){ shown=true;calmMs=0; }
    return shown;
  }
  return {observe,shownFor:next=>shown&&sameStream(next)};
}
const FRAME_DROP_FINDING=createFrameDropFinding();
// A new session, element or raster is a new stream to the viewer, even where
// the attachment token survives a prepared or continuous quality change.
function frameDropFindingStream(v,p){
  return [p,v,p.mediaAttachment,p.sessionId||null,p.streamId||null,v.videoWidth||0,v.videoHeight||0];
}
function sampleFrameDropFinding(v,p){
  try{
    if(!v||!p||PLAYER!==p) return;
    // While another open or change is pending, this picture is not evidence;
    // the pair is broken so that samples never join across the gap.
    const owned=!!p.mediaAttachment&&playbackOwnsAttachedMedia(p);
    const quality=v.getVideoPlaybackQuality?.();
    const playing=owned&&!v.paused&&!v.seeking&&!v.ended&&v.readyState>=3&&!document.hidden&&!p.waitAt;
    const changing=!!p.controlSeek||!!p.preparedCommitting||!!(p.directedChange&&!p.directedChange.settled);
    FRAME_DROP_FINDING.observe({stream:frameDropFindingStream(v,p),now:performance.now(),
      position:v.currentTime*1000,rate:v.playbackRate,
      dropped:Number.isFinite(quality?.droppedVideoFrames)?quality.droppedVideoFrames:null,playing,
      eligible:playing&&!changing&&bufferRunway(v)>=FRAME_DROP_FINDING_RULE.minRunwaySeconds});
  }catch(_){} // A diagnosis must never stop the sampling tick that calls it.
}
// The quality menu's own choices, so the suggestion never names one it lacks.
function frameDropLowerQualityOffered(v){
  const height=Number(v&&v.videoHeight)||0;
  return height>0&&qualityOptions().some(([id])=>/^\d+$/.test(id)&&Number(id)<height);
}
// The reading Playback info draws, or null when nothing was found.
function frameDropFindingReading(v,p){
  if(!v||!p||!FRAME_DROP_FINDING.shownFor(frameDropFindingStream(v,p))) return null;
  return {value:{text:"Frames keep dropping during playback.",glyph:"warn",role:"warn"},
    note:frameDropLowerQualityOffered(v)?"Try a lower quality.":null};
}
