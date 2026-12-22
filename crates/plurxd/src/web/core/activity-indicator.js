"use strict";
// ---- global activity indicator --------------------------------------------
// Always-visible pill: what the server is doing right now, as counts ("4
// watching · 5 jobs running"), or "Idle". Each row's own line is the tooltip.
let ACT_TIMER=null, ACT_POLLING=false, ACT_SHOWN=null;
// The recording chip beside the pill counts captures and says more about them,
// so the pill counts them only where that chip is dark. Scans, metadata passes
// and pre-transcodes are jobs already counted; alone they lend their label.
// `more` is what a crowded bar may leave to the tooltip (.activitymore).
function activityPillText(acts,recordingsShown){
  const total=(...kinds)=>acts.filter(a=>kinds.includes(a.kind)).reduce((n,a)=>n+(a.count==null?1:Number(a.count)||0),0);
  const main=[],rest=[];
  if(total("cluster_degraded"))main.push("Activity incomplete");
  const watching=total("stream","live_tv"),recording=recordingsShown?0:total("record");
  const jobs=total("background_jobs"),downloads=total("offline_send","offline_prepare");
  if(watching)main.push(`${watching} watching`);
  if(recording)main.push(`${recording} recording`);
  if(jobs)main.push(`${jobs} ${jobs===1?"job":"jobs"}`);
  if(downloads)rest.push(`${downloads} ${downloads===1?"download":"downloads"}`);
  if(total("trakt"))rest.push("syncing Trakt");
  if(!main.length)return {text:rest.join(" · ")||acts.find(a=>a.kind!=="record")?.label||"",more:""};
  return {text:main.join(" · "),more:(jobs?" running":"")+rest.map(part=>` · ${part}`).join("")};
}
// `unknown`: part of the picture could not be read, so an empty list is not
// "Idle" and the pill says nothing.
function paintActivity(acts,unknown=false){
  const el=document.getElementById("activity");
  if(!el) return;
  // the cursor is the status light: blinking = working, solid = idle (noirr)
  document.documentElement.classList.toggle("working", acts.length>0);
  const chip=(document.getElementById("dvr-global")?.className||"").split(" "),recordingsShown=chip.includes("on");
  unknown=unknown||chip.includes("unavailable");
  const {text,more}=activityPillText(acts,recordingsShown),idle=!text&&!acts.length&&!recordingsShown&&!unknown;
  ACT_SHOWN=acts; // rows that could be painted
  if(!text&&!idle){ el.className="activity"; el.innerHTML=""; el.title=""; return; }
  el.innerHTML=`<span class="${idle?"idledot":"spin"}"></span><span class="activitytext">${idle?"Idle":esc(text)}${more?`<span class="activitymore">${esc(more)}</span>`:""}</span>`;
  el.title=acts.map(a=>[a.label,a.detail,a.percent!=null?`${a.percent}%`:""].filter(Boolean).join(" · ")).join("\n");
  // A class, not an inline style: the phone and television bars hide the pill.
  el.className="activity on";
}
// After a read that did not answer the last counts stand, but "Idle" does not.
function activityUnread(){ if(ACT_SHOWN)paintActivity(ACT_SHOWN,true); }
async function pollActivity(){
  // The Activity page has a richer poll of its own. Do not make both pollers
  // pay separate auth and leader-read costs for the same screen, and never
  // stack requests when a slow cluster round outlives the timer interval.
  if(!TOKEN||!ME||location.hash==="#/activity"||document.visibilityState==="hidden"||ACT_POLLING) return;
  const el=document.getElementById("activity");
  if(!el) return;
  const generation=PAGE_RENDER_GENERATION;
  const route=location.hash;
  ACT_POLLING=true;
  try{
    const acts=await api("/activity");
    if(generation!==PAGE_RENDER_GENERATION||route!==location.hash||location.hash==="#/activity") return;
    paintActivity(acts);
  }catch(e){ if(generation===PAGE_RENDER_GENERATION&&location.hash!=="#/activity")activityUnread(); }
  finally{ ACT_POLLING=false; }
}

