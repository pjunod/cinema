"use strict";
// ---- detail helpers -------------------------------------------------------
function itemKindLabel(it){
  return it.kind==='episode'&&it.episode_number!=null?`episode ${it.episode_number}`:it.kind||'';
}
// ---- title logo: a movie or show's own artwork in place of its name ---------
// The name decides the layout and stays in the page for a screen reader; only
// what is painted changes, and only once the logo has loaded and can be read
// here. With no logo this is the plain title.
function itemTitleHtml(it){
  if(!it.logo) return esc(it.title);
  return `<span class="titlelogo"><span class="titlelogo-text">${esc(it.title)}</span><img class="titlelogo-img" src="${esc(tok(it.logo))}" alt="" decoding="async" onload="titleLogoLoaded(this)" onerror="this.remove()"></span>`;
}
// TMDB publishes logos for light and dark pages alike, so a wordmark may be
// black on a dark theme or white on a light one. The rule is the Apple apps'
// (TitleLogo.swift): at least half of the ink must stand out from the page
// behind it at 2:1.
const TITLE_LOGO_CONTRAST=2, TITLE_LOGO_SHARE=.5, TITLE_LOGO_ALPHA=64, TITLE_LOGO_SAMPLE=96;
// WCAG relative luminance of an sRGB colour, 0–255 a channel.
function titleLogoLuminance(r,g,b){
  const linear=v=>{ v/=255; return v<=.04045?v/12.92:Math.pow((v+.055)/1.055,2.4); };
  return .2126*linear(r)+.7152*linear(g)+.0722*linear(b);
}
// The visible pixels as [luminance, weight] pairs; empty when nothing shows.
function titleLogoInk(data){
  const ink=[];
  for(let i=0;i<data.length;i+=4)
    if(data[i+3]>=TITLE_LOGO_ALPHA) ink.push([titleLogoLuminance(data[i],data[i+1],data[i+2]),data[i+3]]);
  return ink;
}
function titleLogoLegible(ink,ground){
  let total=0,readable=0;
  for(const [luminance,weight] of ink){
    total+=weight;
    if((Math.max(luminance,ground)+.05)/(Math.min(luminance,ground)+.05)>=TITLE_LOGO_CONTRAST) readable+=weight;
  }
  return total>0&&readable/total>=TITLE_LOGO_SHARE;
}
function titleLogoPixels(width,height,paint){
  const canvas=document.createElement("canvas");
  canvas.width=width; canvas.height=height;
  const context=canvas.getContext("2d",{willReadFrequently:true});
  paint(context);
  return context.getImageData(0,0,width,height).data;
}
const TITLE_LOGO_INKS=new WeakMap();
let TITLE_LOGO_THEME=null;
function titleLogoLoaded(img){
  try{
    const scale=Math.min(1,TITLE_LOGO_SAMPLE/Math.max(img.naturalWidth,img.naturalHeight,1));
    const width=Math.max(1,Math.round(img.naturalWidth*scale)), height=Math.max(1,Math.round(img.naturalHeight*scale));
    TITLE_LOGO_INKS.set(img,titleLogoInk(titleLogoPixels(width,height,context=>context.drawImage(img,0,0,width,height))));
    titleLogoPaint(img);
  }catch(e){ img.remove(); return; }
  // The theme can change with the page open, and with it the answer.
  if(!TITLE_LOGO_THEME){
    TITLE_LOGO_THEME=new MutationObserver(()=>document.querySelectorAll(".titlelogo-img").forEach(titleLogoPaint));
    TITLE_LOGO_THEME.observe(document.documentElement,{attributes:true,attributeFilter:["style","data-theme","data-mode"]});
  }
}
// Markup drawn again for the same title keeps the logo already on screen: a
// new image starts hidden until its own load, which shows as a blink.
function titleLogoKeep(from,to){
  for(const next of to.querySelectorAll(".titlelogo-img")){
    const old=[...from.querySelectorAll(".titlelogo-img")].find(img=>TITLE_LOGO_INKS.has(img)&&img.getAttribute("src")===next.getAttribute("src"));
    if(old) next.closest(".titlelogo").replaceWith(old.closest(".titlelogo"));
  }
}
function titleLogoPaint(img){
  const ink=TITLE_LOGO_INKS.get(img);
  if(!ink) return;
  // The stylesheet gives the image the page colour as its caret-color, which
  // resolves to one colour and paints nothing.
  const ground=titleLogoPixels(1,1,context=>{ context.fillStyle=getComputedStyle(img).caretColor; context.fillRect(0,0,1,1); });
  img.parentElement.classList.toggle("has-logo",titleLogoLegible(ink,titleLogoLuminance(ground[0],ground[1],ground[2])));
}
function fmtChannels(n){ return n===8?"7.1":n===7?"6.1":n===6?"5.1":n===2?"2.0":n===1?"Mono":(n?n+"ch":""); }
function fmtMbps(bps){ return bps? (bps>=1000000? (bps/1000000).toFixed(bps>=10000000?0:1)+" Mb/s" : Math.round(bps/1000)+" kb/s") : ""; }
function fmtBytes(n){ if(n==null||!Number.isFinite(n)||n<0) return ""; const u=["B","KB","MB","GB","TB"]; let i=0; while(n>=1000&&i<u.length-1){ n/=1000; i++; } return (i?n.toFixed(n>=10?0:1):Math.round(n))+" "+u[i]; }
function audioLabel(a){ return [a.codec&&a.codec.toUpperCase(), fmtChannels(a.channels), a.language].filter(Boolean).join(" · "); }
// Apache-2.0 Google Material icon paths. Inline SVG keeps the self-hosted web
// client usable without a font or CDN connection.
function mediaIcon(kind){
  const paths={
    resolution:'M21 3H3c-1.1 0-2 .9-2 2v12c0 1.1.9 2 2 2h5v2h8v-2h5c1.1 0 2-.9 2-2V5c0-1.1-.9-2-2-2zm0 14H3V5h18v12z',
    video:'M18 4l2 4h-3l-2-4h-2l2 4h-3l-2-4H8l2 4H7L5 4H4c-1.1 0-1.99.9-1.99 2L2 18c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V4h-4z',
    dynamic:'m19 9 1.25-2.75L23 5l-2.75-1.25L19 1l-1.25 2.75L15 5l2.75 1.25L19 9zm-7.5.5L9 4 6.5 9.5 1 12l5.5 2.5L9 20l2.5-5.5L17 12l-5.5-2.5zM19 15l-1.25 2.75L15 19l2.75 1.25L19 23l1.25-2.75L23 19l-2.75-1.25L19 15z',
    audio:'M7 18h2V6H7v12zm-4-4h2v-4H3v4zm8 8h2V2h-2v20zm4-4h2V6h-2v12zm4-8v4h2v-4h-2z'
  };
  return `<svg class="material-icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false"><path d="${paths[kind]||paths.video}"></path></svg>`;
}
// Video-type badges from a file's probed specs. hdr_format carries the rich
// label (Dolby Vision profile etc.); DV gets its own gold badge.
// Use both edges so portrait metadata such as 1080×1920 stays 1080p,
// while a cropped 3840×1608 scope encode still identifies as 2160p.
function resLabel(w,h){ w=w||0; h=h||0;
  const short=w&&h?Math.min(w,h):(h||w), long=w&&h?Math.max(w,h):short;
  if(long>=3200||short>=1700) return '2160p';
  if(long>=2300||short>=1300) return '1440p';
  if(long>=1600||short>=900) return '1080p';
  if(long>=1100||short>=650) return '720p';
  if(long>=700||short>=400) return '480p';
  return short?short+'p':null; }
function codecLabel(c){ if(!c) return null; return ({hevc:'HEVC',h265:'HEVC',h264:'H.264',avc1:'H.264',av1:'AV1',vp9:'VP9',vc1:'VC-1',mpeg2video:'MPEG-2'})[c.toLowerCase()]||c.toUpperCase(); }
// Badges stay terse: "Dolby Vision · Profile 7 (HDR10-compatible)" → "DV P7"
// (the spelled-out string lives in the Video detail row and the hover title).
function hdrChip(f){
  const s=f.hdr_format||"", cls=(f.hdr==='dolby_vision'?'dv':'hdr');
  if(f.hdr==='dolby_vision'||/dolby/i.test(s)){
    const p=sourceDolbyVisionProfile(f);
    return {cls:'dv', text:p?('DV P'+p):'DV', full:s||'Dolby Vision'};
  }
  if(s) return {cls, text:s, full:s};                    // HDR10+ / HDR10 / HLG are already short
  if(f.hdr) return {cls, text:hdrLabel(f.hdr), full:hdrLabel(f.hdr)};
  return null; }

// ---- Offload: Curator deleted the files to free disk; the title stays ----
// Badge for a card or a page. A container is "offloaded" only when every leaf
// is; a partly offloaded one carries a count instead (`rollup.offloaded`).
function offloadedBadge(it){
  if(!it) return "";
  if(it.offloaded) return `<span class="offbadge" title="Curator removed the files to free disk space">Offloaded</span>`;
  const n=it.rollup&&it.rollup.offloaded;
  return n>0?`<span class="offbadge" title="Curator removed the files of ${n} of these to free disk space">${n} offloaded</span>`:"";
}
// What replaces Play on an offloaded title. Only admins can ask Curator for it
// back, so everyone else just sees where it stands. The answer and its state
// are shown inline, in the same block as the button.
// ---- synopsis: clamped by some layouts, opened by a click -------------------
// A layout may clamp the synopsis to a few lines (theater, marquee). The text
// that was cut has to be reachable, so a clamped synopsis opens in place: a
// click on the text for a pointer, and a More / Less button after it for the
// keyboard, a remote and a screen reader. Whether it is clamped is measured,
// not assumed, so a layout that shows the whole text, or a synopsis short
// enough to fit, gets no control at all. Two siblings and no wrapper, because
// layouts place and style the paragraph itself.
function itemOverviewHtml(it){
  return `<p class="overview" id="item-overview" onclick="toggleOverview(event)">${esc(it.overview)}</p><button type="button" class="overview-more" id="item-overview-more" aria-controls="item-overview" aria-expanded="false" onclick="toggleOverview(event)" hidden>More</button>`;
}
function toggleOverview(event){
  const from=/** @type {HTMLElement} */(event.currentTarget), text=document.getElementById("item-overview");
  if(!text||!text.hasAttribute("data-clamped")) return;
  // Dragging across the text to copy it is not a request to open or close it.
  if(from===text&&String(window.getSelection()||"")) return;
  const open=text.toggleAttribute("data-open"), more=text.nextElementSibling;
  if(more&&more.matches(".overview-more")){ more.setAttribute("aria-expanded",String(open)); more.textContent=open?"Less":"More"; }
}
// Called each time an item page is put in the document: the first render and
// a layout switch, which rebuilds it. Re-measures when the text's box changes
// (a resized window), except while it is open: open text has no clamp to
// measure, and closing it is itself such a change.
function watchOverviewClamp(root){
  const text=/** @type {HTMLElement|null} */(root.querySelector("p.overview")), more=text&&text.nextElementSibling;
  if(!text||!(more instanceof HTMLElement)||!more.matches(".overview-more")) return;
  const measure=()=>{
    if(text.hasAttribute("data-open")) return;
    const clamped=text.scrollHeight>text.clientHeight+1;
    text.toggleAttribute("data-clamped",clamped); more.hidden=!clamped;
  };
  measure();
  if(typeof ResizeObserver!=="undefined") new ResizeObserver(measure).observe(text);
}
function offloadActions(it,tail=()=>""){
  const id=exactWireId(it);
  const ask=ME&&ME.is_admin
    ? `<button class="btnplay" id="offask" onclick="getItBack('${id}')">Get it back</button>` : "";
  return `<div class="actions offactions">${ask}${tail()}</div>
    <div class="offstatus" id="offstatus" role="status" aria-live="polite">Offloaded · the files were removed to free disk space</div>`;
}
// A partly offloaded show or season: the same button, for the leaves that are.
function offloadContainerActions(it){
  const n=it&&it.rollup&&it.rollup.offloaded;
  if(!(n>0)||!(ME&&ME.is_admin)) return "";
  const id=exactWireId(it);
  return `<div class="actions offactions"><button class="ghost" id="offask" onclick="getItBack('${id}')">Get ${n} back</button></div>
    <div class="offstatus" id="offstatus" role="status" aria-live="polite"></div>`;
}
function offloadLine(a){
  if(!a) return "";
  return a.message||a.state||"";
}
async function getItBack(id){
  const btn=/** @type {HTMLButtonElement|null} */(document.getElementById("offask")), line=document.getElementById("offstatus");
  if(btn) btn.disabled=true;
  if(line) line.textContent="Asking Curator…";
  try{
    const a=await api(`/items/${id}/get-it-back`,{method:"POST",body:{}});
    if(line) line.textContent="Get it back: "+offloadLine(a);
    watchOffload(id);
  }catch(e){
    if(line) line.textContent=(e&&e.message)||"Curator could not be asked.";
  }
  if(btn) btn.disabled=false;
}
// While an offloaded title's page is open, read Curator's state for it. The
// read is a pass-through: nothing is stored, and the loop ends with the page.
// The page body is inserted after the renderer that calls this returns, so the
// first read is deferred a tick and a missing status line is tolerated a few
// times before the loop gives up. It polls every 15 s while the page is
// visible, and a title that is no longer offloaded (409 not_offloaded, or
// Curator says on_disk) re-renders the page.
let OFFWATCH=null;
const OFFWATCH_MS=15000;
function stopOffloadWatch(){
  if(!OFFWATCH) return;
  clearInterval(OFFWATCH.timer);
  document.removeEventListener("visibilitychange",OFFWATCH.onVisible);
  OFFWATCH=null;
}
function watchOffload(id){
  if(OFFWATCH&&OFFWATCH.id===id) return;
  stopOffloadWatch();
  const watch={id,misses:0,busy:false};
  const tick=async()=>{
    if(OFFWATCH!==watch||document.hidden||watch.busy) return;
    const line=document.getElementById("offstatus");
    if(!line||!location.hash.endsWith("/item/"+id)){
      if(++watch.misses>=3) stopOffloadWatch();
      return;
    }
    watch.misses=0; watch.busy=true;
    try{
      const a=await api(`/items/${id}/offload-status`);
      if(OFFWATCH!==watch) return;
      if(a.state==="on_disk"){
        // Curator has it back, but the page re-renders only once cinema's own
        // item stops reporting it offloaded; until then keep the slow poll
        // rather than restarting the watch from a render.
        let d=null;
        try{ d=await api(`/items/${id}`); }catch(e){ d=null; }
        if(OFFWATCH!==watch) return;
        if(d&&d.item&&!d.item.offloaded){ stopOffloadWatch(); render(); return; }
        line.textContent="Back on disk, waiting for the library to pick it up";
        return;
      }
      line.textContent="Offloaded · "+offloadLine(a);
    }catch(e){
      if(OFFWATCH!==watch) return;
      if(e&&e.code==="not_offloaded"){ stopOffloadWatch(); render(); return; }
      line.textContent="Offloaded · curator unreachable";
    }finally{ watch.busy=false; }
  };
  watch.onVisible=()=>{ if(!document.hidden) tick(); };
  watch.tick=tick;
  watch.timer=setInterval(tick,OFFWATCH_MS);
  document.addEventListener("visibilitychange",watch.onVisible);
  OFFWATCH=watch;
  setTimeout(tick,0);
}
