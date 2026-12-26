"use strict";
// ---- scrub previews --------------------------------------------------------
// The picture above the seek bar while a viewer hovers, drags or steps along
// it (docs/server/SCRUB-PREVIEWS.md). The server says which tile belongs to a
// position; this file loads that tile's sheet and draws it.
//
// The time is always shown at once and a picture joins it when there is one.
// Nothing here is awaited by a seek, and one sheet is loaded at a time: while
// a pointer sweeps the bar only the place it is now matters.
const SCRUB_SHEETS_KEPT=8;
const SCRUB_RETRY_MS=10000;
// An unfinished set grows while the server works on it.
const SCRUB_REFRESH_MS=15000;
const SCRUB_SHEET_LIMIT=4*1024*1024;
let SCRUB=null;

/** The sheet and cell of a position, or null when no tile covers it. */
function scrubTile(manifest,ms){
  if(!manifest||!(ms>=0)) return null;
  const perSheet=manifest.columns*manifest.rows;
  const tile=Math.min(Math.floor(ms/manifest.interval_ms),manifest.tile_count-1);
  if(tile>=manifest.ready_tiles) return null;
  const cell=tile%perSheet;
  return {sheet:Math.floor(tile/perSheet),column:cell%manifest.columns,row:Math.floor(cell/manifest.columns)};
}
/** A manifest worth drawing from, or null. */
function scrubManifest(value){
  const whole=(n,low,high)=>Number.isSafeInteger(n)&&n>=low&&n<=high;
  return value&&/^[0-9a-f]{16}$/.test(value.generation)
    &&whole(value.interval_ms,1,86400000)&&whole(value.tile_width,1,4096)&&whole(value.tile_height,1,4096)
    &&whole(value.columns,1,16)&&whole(value.rows,1,16)&&whole(value.tile_count,1,100000)
    &&whole(value.ready_tiles,1,value.tile_count)?value:null;
}
function scrubStateFor(p){
  if(!p||p.fileId==null||p.bookDuration||p.libraryChannel){ scrubRelease(); return null; }
  let key;
  try{ key=playbackFileKey(playbackFileContextForPlayer(p)); }catch{ scrubRelease(); return null; }
  if(SCRUB&&SCRUB.key===key) return SCRUB;
  scrubRelease();
  return SCRUB={key,player:p,manifest:null,askedAt:-Infinity,asking:false,hover:null,
    sheets:new Map(),failed:new Map(),loading:null,wanted:null,abort:new AbortController()};
}
function scrubRelease(){
  if(!SCRUB) return;
  SCRUB.abort.abort();
  for(const sheet of SCRUB.sheets.values()) URL.revokeObjectURL(sheet);
  SCRUB=null;
}
function scrubFetch(state,suffix){
  const url=playbackFileUrl(playbackFileContextForPlayer(state.player),suffix);
  return fetch(url,{headers:TOKEN?{authorization:"Bearer "+TOKEN}:{},credentials:"omit",
    redirect:"error",signal:state.abort.signal});
}
/** Ask what the server has for the file now playing. Asking also tells the
    server that somebody is watching it. */
async function scrubPreviewOpen(p){
  const state=scrubStateFor(p);
  // Not before the first picture: asking never competes with the start.
  if(!state||state.asking||!p.started) return;
  state.player=p;
  const have=state.manifest;
  if(have&&have.ready_tiles>=have.tile_count) return;
  if(performance.now()-state.askedAt<SCRUB_REFRESH_MS) return;
  state.asking=true; state.askedAt=performance.now();
  try{
    const response=await scrubFetch(state,"scrub-previews");
    const body=response.status===200?scrubManifest(await response.json()):null;
    if(SCRUB!==state||!body) return;
    // Another revision or recipe: the sheets held belong to the old one.
    if(have&&have.generation!==body.generation){
      for(const sheet of state.sheets.values()) URL.revokeObjectURL(sheet);
      state.sheets.clear(); state.failed.clear();
    }
    state.manifest=body;
    pbTick();
  }catch{ /* no answer: the seek bar keeps showing the time */ }
  finally{ state.asking=false; }
}
async function scrubLoad(state,index){
  state.loading=index;
  const generation=state.manifest.generation;
  try{
    const response=await scrubFetch(state,`scrub-previews/${generation}/${index}`);
    const kind=response.headers.get("content-type");
    if(response.status!==200||kind!=="image/jpeg") throw new Error("no sheet");
    const blob=await response.blob();
    if(blob.size>SCRUB_SHEET_LIMIT) throw new Error("not a sheet");
    const url=URL.createObjectURL(blob);
    // Decoded before it is shown, so changing sheets does not flash.
    const image=new Image(); image.src=url;
    try{ await image.decode(); }catch(error){ URL.revokeObjectURL(url); throw error; }
    // The film closed, or the file was replaced, while this was on its way.
    if(SCRUB!==state||state.manifest.generation!==generation) URL.revokeObjectURL(url);
    else state.sheets.set(index,url);
    while(state.sheets.size>SCRUB_SHEETS_KEPT){
      const [oldest,stale]=state.sheets.entries().next().value;
      state.sheets.delete(oldest); URL.revokeObjectURL(stale);
    }
  }catch{ if(state.manifest.generation===generation) state.failed.set(index,performance.now()); }
  finally{ state.loading=null; }
  if(SCRUB!==state) return;
  scrubPump(state);
  pbTick();
}
function scrubPump(state){
  const index=state.wanted;
  if(index==null||state.loading!=null||state.sheets.has(index)) return;
  if(performance.now()-(state.failed.get(index)??-Infinity)<SCRUB_RETRY_MS) return;
  void scrubLoad(state,index);
}
/** Draw the tip for the place a viewer is considering, or hide it. */
function scrubPreviewRender(p,seconds,total){
  const tip=document.getElementById("pseektip"); if(!tip) return;
  const at=seconds??(SCRUB?.player===p?SCRUB.hover:null);
  const state=at!=null&&total>0?scrubStateFor(p):null;
  if(!state){ tip.hidden=true; if(SCRUB) SCRUB.wanted=null; return; }
  void scrubPreviewOpen(p);
  const art=document.getElementById("pseektipart");
  const cell=scrubTile(state.manifest,at*1000);
  state.wanted=cell?cell.sheet:null;
  scrubPump(state);
  const url=cell&&state.sheets.get(cell.sheet);
  document.getElementById("pseektiptime").textContent=clockFromSec(at);
  tip.hidden=false;
  art.hidden=!url;
  if(url){
    // Most recently shown is evicted last.
    state.sheets.delete(cell.sheet); state.sheets.set(cell.sheet,url);
    const m=state.manifest, room=document.getElementById("player").clientWidth;
    const scale=Math.min((room<700?160:240)/m.tile_width,(room<700?100:150)/m.tile_height);
    const width=Math.round(m.tile_width*scale), height=Math.round(m.tile_height*scale);
    Object.assign(art.style,{width:width+"px",height:height+"px",backgroundImage:`url("${url}")`,
      backgroundSize:`${m.columns*width}px ${m.rows*height}px`,
      backgroundPosition:`-${cell.column*width}px -${cell.row*height}px`});
  }
  // Centred on the place, and kept over the bar at both ends.
  const bar=document.getElementById("pseek").clientWidth, half=tip.offsetWidth/2;
  const centre=Math.min(1,Math.max(0,at/total))*bar;
  tip.style.left=Math.max(half,Math.min(Math.max(half,bar-half),centre))+"px";
}
function scrubPreviewHover(p,seconds){
  const state=scrubStateFor(p); if(!state) return;
  state.player=p; state.hover=seconds; pbTick();
}
