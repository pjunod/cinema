"use strict";
// ---- Activity: view state and in-place painting ---------------------------
// The Activity page used to be rebuilt with `innerHTML` on every poll, and each
// control that should have survived the rebuild (an open disclosure, a focused
// button, a selected job) carried its own restore code. Anything without that
// code closed again every three seconds. Two things replace all of it:
//
// 1. ACTIVITY_UI is the page's view state, created once per page load. What is
//    open, selected, filtered and which tab is showing lives here and nowhere
//    else; the markup is a pure function of (data, ACTIVITY_UI). It is never
//    reset by a refresh, a tab switch or leaving and returning to #/activity.
// 2. activityMorph() patches the live DOM to match freshly rendered markup
//    instead of replacing it. Elements keep their identity, so focus, scroll
//    position, text selection and a half-typed search survive every refresh
//    without any per-control restoration.
const ACTIVITY_UI={
  tab:"now",
  open:new Set(),          // keys of rows whose detail is open, on every tab
  selected:new Set(),      // Work rows ticked for a bulk action
  // `cause` narrows the failed list to one failure cause ({group, code}); it is
  // a filter like the others, kept until it is removed or another group or
  // state is picked.
  work:{group:"all",state:"active",node:"",by:"",q:"",cause:null,limit:50},
  starts:{outcome:"all",slow:false,q:"",route:"",node:""},
  scope:"",                // "Show" select in the header: "" is all nodes
  paused:false,            // "Pause updates": the page stops polling
  frozen:new Map(),        // list key -> row order held while the pointer is in it
  more:new Map(),          // opened recording key -> pages of its timeline asked for
  reassign:false,          // Repairs: also move requests whose node is offline
};

// Every row that can open has a key; the key is the store's entry. A row that
// disappears keeps its key in the set, so if it comes back it is still open.
function activityIsOpen(key){return ACTIVITY_UI.open.has(key);}
function activityToggle(key,force){
  const open=force===undefined?!ACTIVITY_UI.open.has(key):!!force;
  if(open)ACTIVITY_UI.open.add(key);else ACTIVITY_UI.open.delete(key);
  activityRepaint();
  if(open&&typeof activityOnOpen==="function")activityOnOpen(key);
}
// Expand all / Collapse all act on the rows the current tab shows.
function activityToggleAll(open){
  const root=document.getElementById("activity-root");if(!root)return;
  for(const el of root.querySelectorAll("[data-open-key]")){
    const key=el.getAttribute("data-open-key");if(open)ACTIVITY_UI.open.add(key);else ACTIVITY_UI.open.delete(key);
    if(open&&typeof activityOnOpen==="function")activityOnOpen(key);
  }
  activityRepaint();
}
// A click on a row toggles it, unless it landed on something interactive in it.
function activityRowClick(event,key){
  const t=/** @type {HTMLElement} */ (event.target);
  if(t&&t.closest&&t.closest("button,a,input,select,label,textarea,summary"))return;
  activityToggle(key);
}
function activityChevron(key,label="Show details"){
  const open=activityIsOpen(key);
  return `<button class="chev quiet" aria-expanded="${open}" aria-label="${esc(label)}" onclick="activityToggle(${esc(JSON.stringify(key))})">${open?"▾":"▸"}</button>`;
}

// A <details> inside a row's detail remembers itself the same way rows do.
function activityDetailToggle(el){
  const key=el.getAttribute("data-detail-key");if(!key)return;
  if(el.open)ACTIVITY_UI.open.add(key);else ACTIVITY_UI.open.delete(key);
}
// ---- morph -----------------------------------------------------------------
// Make `from` look like `to` while keeping every node that can be kept. Children
// are matched by `data-key` when they carry one and by position otherwise, which
// is all a page of keyed rows needs. Form controls keep what the user is doing:
// a focused field keeps its value, and checkbox state follows the markup (the
// markup follows ACTIVITY_UI, so a tick the user made is already in it).
function activityMorph(from,to){
  if(from.nodeType!==to.nodeType||from.nodeName!==to.nodeName){from.replaceWith(to);return;}
  if(from.nodeType===3||from.nodeType===8){if(from.nodeValue!==to.nodeValue)from.nodeValue=to.nodeValue;return;}
  if(from.nodeType!==1)return;
  const a=/** @type {HTMLElement} */ (from),b=/** @type {HTMLElement} */ (to);
  for(const attr of [...a.attributes])if(!b.hasAttribute(attr.name))a.removeAttribute(attr.name);
  for(const attr of [...b.attributes])if(a.getAttribute(attr.name)!==attr.value)a.setAttribute(attr.name,attr.value);
  if(a instanceof HTMLInputElement){
    if(a.type==="checkbox"||a.type==="radio")a.checked=b.hasAttribute("checked");
    else if(document.activeElement!==a&&a.value!==(b.getAttribute("value")??""))a.value=b.getAttribute("value")??"";
    return;
  }
  if(a instanceof HTMLSelectElement){
    activityMorphChildren(a,b);
    const want=[...b.querySelectorAll("option")].findIndex(o=>o.hasAttribute("selected"));
    if(document.activeElement!==a&&want>=0&&a.selectedIndex!==want)a.selectedIndex=want;
    return;
  }
  if(a instanceof HTMLTextAreaElement)return;
  activityMorphChildren(a,b);
}
// Position matching never pairs nodes of different kinds: an optional keyed
// sibling (the "N new" marker, the bulk bar) and the whitespace around it can
// come or go, and pairing what follows by bare position would replace the
// table after it, under the operator's pointer and focus.
function activityMorphKeyed(n){return n.nodeType===1&&!!n.dataset.key;}
function activityMorphChildren(a,b){
  const keyed=new Map();
  for(const child of a.childNodes)if(activityMorphKeyed(child))keyed.set(child.dataset.key,child);
  let cursor=a.firstChild;
  for(const next of [...b.childNodes]){
    const key=next.nodeType===1?next.dataset.key:null;
    let match=null;
    if(key){match=keyed.get(key)||null;if(match)keyed.delete(key);}
    else{
      // Old keyed nodes are matched by key or dropped at the end, never by position.
      while(cursor&&activityMorphKeyed(cursor))cursor=cursor.nextSibling;
      if(next.nodeType===1){
        // An element passes stray old text to reach the next unkeyed element.
        let probe=cursor;
        while(probe&&(probe.nodeType!==1||activityMorphKeyed(probe)))probe=probe.nextSibling;
        if(probe&&probe.nodeName===next.nodeName){
          while(cursor!==probe){const skipped=cursor;cursor=cursor.nextSibling;if(!activityMorphKeyed(skipped))skipped.remove();}
          match=cursor;
        }
      }else if(cursor&&cursor.nodeType===next.nodeType)match=cursor;
    }
    if(match){
      if(match!==cursor)a.insertBefore(match,cursor);
      else cursor=cursor.nextSibling;
      activityMorph(match,next);
    }else a.insertBefore(next,cursor);
  }
  while(cursor){const gone=cursor;cursor=cursor.nextSibling;gone.remove();}
  for(const stale of keyed.values())if(stale.parentNode===a)stale.remove();
}
function activityPatch(host,html){
  const t=document.createElement(host.tagName);
  t.innerHTML=html;
  activityMorphChildren(host,t);
}

// ---- lists that hold still --------------------------------------------------
// While the pointer or focus is inside a list, its rows keep their order and new
// rows wait behind a "N new" marker, so a refresh never moves the row under the
// pointer. The held order is released when the pointer and focus leave.
function activityHeld(list,rows,keyOf){
  const held=ACTIVITY_UI.frozen.get(list);
  if(!held)return {rows,fresh:0};
  const byKey=new Map(rows.map(r=>[keyOf(r),r]));
  const kept=held.filter(k=>byKey.has(k)).map(k=>byKey.get(k));
  return {rows:kept,fresh:rows.filter(r=>!held.includes(keyOf(r))).length};
}
function activityHold(list,keys){if(!ACTIVITY_UI.frozen.has(list))ACTIVITY_UI.frozen.set(list,keys);}
function activityRelease(list){if(ACTIVITY_UI.frozen.delete(list))activityRepaint();}
function activityListEnter(el){
  const list=el.dataset.hold;if(!list||ACTIVITY_UI.frozen.has(list))return;
  const order=[...el.querySelectorAll("[data-row-key]")].map(r=>r.getAttribute("data-row-key"));
  // A list with no keyed rows has no order to hold; holding it would hide every row.
  if(order.length)ACTIVITY_UI.frozen.set(list,order);
}
function activityListLeave(el){
  if(el.matches(":hover")||el.contains(document.activeElement))return;
  activityRelease(el.dataset.hold);
}
function activityHoldAttrs(list){
  return `data-hold="${esc(list)}" onpointerenter="activityListEnter(this)" onpointerleave="activityListLeave(this)" onfocusin="activityListEnter(this)" onfocusout="setTimeout(()=>activityListLeave(this))"`;
}
// The marker carries a key: activityMorph matches unkeyed children by position,
// so an unkeyed marker appearing above a held table would be matched against
// the table and replace it, pulling the rows out from under the pointer.
function activityNewMarker(list,fresh){
  return fresh?`<button class="activity-new" data-key="${esc("new:"+list)}" onclick="activityRelease(${esc(JSON.stringify(list))})">${fresh} new</button>`:"";
}

// ---- the shared row vocabulary ---------------------------------------------
// One status pill, one meter strip, one progress line, one lane, one detail
// block (facts, stacked table sections, footer bar) — every tab uses these.
const ACTIVITY_ICONS={
  play:'<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4 2.5v11l9-5.5z" fill="currentColor"/></svg>',
  tv:'<svg viewBox="0 0 16 16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.5"><rect x="1.5" y="3" width="13" height="8.5" rx="1.5"/><path d="M5.5 14h5"/></svg>',
  rec:'<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="5" fill="var(--bad)"/></svg>',
  work:'<svg viewBox="0 0 16 16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.5"><path d="M2 4h12M2 8h12M2 12h8"/></svg>',
  dl:'<svg viewBox="0 0 16 16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.5"><path d="M8 2v8m0 0-3-3m3 3 3-3M2.5 13.5h11"/></svg>',
  done:'<svg viewBox="0 0 16 16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.5"><path d="m3 8.5 3.2 3L13 4.5"/></svg>',
};
function actState(tone,label){return `<span class="act-st ${tone==="bad"||tone==="warn"?tone:""}"><span class="act-dot ${tone||""}"></span>${esc(label)}</span>`;}
// A row's node cell. A standalone server is the only place anything runs,
// so there the cell names no node and keeps only its note, if any.
function actNode(name,note){
  if(!activityClustered())return note?`<div class="act-node"><small>${esc(note)}</small></div>`:"";
  return name?`<div class="act-node">${esc(name)}${note?`<small>${esc(note)}</small>`:""}</div>`:"";
}
function actMeters(list){return `<div class="act-meters">${list.map(([k,v,t])=>`<div><span class="mk">${esc(k)}</span><span class="mv ${t||""}">${esc(v)}</span></div>`).join("")}</div>`;}
function actProgress(pct,text,cls=""){
  const p=Number.isFinite(pct)?Math.max(0,Math.min(100,pct)):null;
  return `<div class="d">${esc(text)}</div>${p==null?"":`<div class="act-bar ${cls}"><i style="width:${p}%"></i></div>`}`;
}
function actPbar(pct,text){
  const p=Number.isFinite(pct)?Math.max(0,Math.min(100,pct)):0;
  return `<div class="act-pbar"><div class="act-bar"><i style="width:${p}%"></i></div><span>${esc(text)}</span></div>`;
}
function actLane(key,title,small,body,extra="",cls=""){
  return `<section class="act-lane ${cls}" data-key="${esc(key)}"><div class="act-lanehead"><h2>${esc(title)}</h2><small>${esc(small||"")}</small><span class="sp"></span>${extra}</div>${body}</section>`;
}
// The one row shape: lead (chevron + icon), what and for whom, progress, where,
// state and controls. `det` is the detail block opened in place under it.
function actRow(o){
  const key=o.key,open=key&&activityIsOpen(key);
  const row=`<div class="act-it${key?" click":""}" data-key="row:${esc(key||o.fixedKey||o.t)}" data-row-key="${esc(key||o.fixedKey||o.t)}"${key?` data-open-key="${esc(key)}" onclick='activityRowClick(event,${esc(JSON.stringify(key))})'`:""}>
    <div class="lead">${key?activityChevron(key):'<span class="chevsp"></span>'}${ACTIVITY_ICONS[o.icon]||""}</div>
    <div class="what"><div class="t">${esc(o.t)}</div><div class="d">${o.dHtml??esc(o.d||"")}</div></div>
    <div class="mid">${o.mid||""}</div><div class="where">${o.where||""}</div>
    <div class="acts">${o.state||""}${o.acts||""}</div></div>`;
  return key?row+`<div class="act-itd" data-key="det:${esc(key)}"${open?"":" hidden"}>${open?o.det():""}</div>`:row;
}
function actFacts(list){
  return `<div class="act-dfacts" style="grid-template-columns:repeat(${list.length},minmax(0,1fr))">${list.map(([k,v])=>`<div><span>${esc(k)}</span>${v}</div>`).join("")}</div>`;
}
// A stacked table section: header bar, then a fixed-layout table sharing the
// detail block's column grid. head = [[label,width,cls?]...]; rows are cell HTML.
// A detail table without column `i`, the rest widened to fill its share:
// a standalone server has no Node column to show.
function actOmitColumn(head,rows,i){
  const gone=parseFloat(head[i][1])||0,rest=100-gone||100,kept=head.filter((_,k)=>k!==i);
  // Whole percents that still sum to 100: the last column takes the remainder.
  const widths=kept.map(h=>Math.floor((parseFloat(h[1])||0)*100/rest));
  if(widths.length)widths[widths.length-1]+=100-widths.reduce((a,b)=>a+b,0);
  return [kept.map((h,k)=>[h[0],`${widths[k]}%`,...h.slice(2)]),rows.map(r=>r.filter((_,k)=>k!==i))];
}
function actSection(label,count,head,rows,empty){
  return `<div class="act-dsec"><div class="act-dhead"><b>${esc(label)}</b><span>${esc(String(count??""))}</span></div>${rows.length?`<table class="act-dtab"><colgroup>${head.map(h=>`<col style="width:${h[1]}">`).join("")}</colgroup><thead><tr>${head.map(h=>`<th${h[2]?` class="${h[2]}"`:""}>${esc(h[0])}</th>`).join("")}</tr></thead><tbody>${rows.map(r=>`<tr>${r.map((c,i)=>`<td${head[i]&&head[i][2]?` class="${head[i][2]}"`:""}>${c}</td>`).join("")}</tr>`).join("")}</tbody></table>`:`<div class="act-dempty">${esc(empty||"")}</div>`}</div>`;
}
function actFoot(note,acts){return `<div class="act-dfoot"><span class="muted">${note?esc(note):""}</span><span style="flex:1"></span>${acts||""}<button class="ghost sm" onclick="activityCopyDetails(this)">Copy details</button></div>`;}
// The opened row as plain text, for pasting into a report. Plain HTTP has no
// clipboard API, so there the text is selected for the user to copy instead.
async function activityCopyDetails(btn){
  const box=btn.closest(".act-dbox");if(!box)return;
  const clone=/** @type {HTMLElement} */(box.cloneNode(true));clone.querySelectorAll(".act-dfoot button,.act-dfoot a").forEach(n=>n.remove());
  const row=box.closest("tr.drawer")?.previousElementSibling||box.closest(".act-it");
  const head=row?String(/** @type {HTMLElement} */(row).innerText||"").replace(/\s+/g," ").trim():"";
  const text=[head,String(clone.innerText||clone.textContent||"").replace(/\n{3,}/g,"\n\n").trim()].filter(Boolean).join("\n\n");
  try{await navigator.clipboard.writeText(text);toast("Details copied");}
  catch{const sel=window.getSelection(),range=document.createRange();range.selectNodeContents(box);sel?.removeAllRanges();sel?.addRange(range);toast("Selected — press Ctrl+C or ⌘C to copy");}
}
function actBox(inner){return `<div class="act-dbox">${inner}</div>`;}
function actXall(){return '<button class="ghost sm" onclick="activityToggleAll(true)">Expand all</button><button class="ghost sm" onclick="activityToggleAll(false)">Collapse all</button>';}

// ---- small formatting -------------------------------------------------------
function actAgo(ms){
  if(!Number.isFinite(ms))return "—";
  const s=Math.max(0,Math.round((Date.now()-ms)/1000));
  if(s<60)return `${s} s ago`;
  const m=Math.round(s/60);if(m<60)return `${m} min ago`;
  const h=Math.floor(m/60);return h<48?`${h} h ago`:`${Math.floor(h/24)} d ago`;
}
function actSpan(ms){
  if(!Number.isFinite(ms))return "—";
  const s=Math.max(0,Math.round(ms/1000));
  if(s<60)return `${s} s`;
  const m=Math.floor(s/60);if(m<60)return `${m} min${s%60&&m<10?` ${s%60} s`:""}`;
  const h=Math.floor(m/60);return `${h} h ${m%60} min`;
}
function actClock(ms){return Number.isFinite(ms)?new Date(ms).toLocaleTimeString([], {hour:"numeric",minute:"2-digit",second:"2-digit"}):"—";}
function actNum(n){return Number(n||0).toLocaleString();}
function actPlural(n,word,many){return `${actNum(n)} ${n===1?word:(many||word+"s")}`;}
