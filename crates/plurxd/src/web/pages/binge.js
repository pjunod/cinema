"use strict";
// ---- binge plans: reads, writes, the show strip, badges, dialogs, Home rail ----
// docs/features/PIPELINE-CONTRACT-BINGE.md, "Screens". Every decision lives in
// pages/binge-model.js; this file fetches, draws and wires. Rules it keeps:
//
// - Plan events are asynchronous. A write answers at once and its result shows
//   through the next read, so each write is followed by a re-read, and the
//   `local` overlay draws the pending state ("Asked", "Leaving").
// - Reads poll every 30 s only while the show page or Home is on screen and the
//   tab is visible. A failed poll keeps the last answer; a poll repaints in
//   place and never moves scroll or focus.
// - `supported: false`, a 404 or a 409 `no_external_ids` draws no binge UI at
//   all, and nothing here ever holds up a page or playback.

const BINGE={owner:null,shows:new Map(),seq:new Map(),overviewSeq:0,overview:null,people:null,peopleAt:0,seasons:new Map(),items:new Map(),poll:null,current:null,stripError:"",busy:new Set()};
const BINGE_POLL_MS=30000;
const BINGE_FRESH_MS=30000;
const BINGE_PEOPLE_MS=300000;

// ---- whose answers these are -------------------------------------------------
/**
 * Forget everything binge has read or drawn: on sign-out, on an account
 * switch, and before the first read of a different person. Plans, invitations
 * and names belong to the person signed in.
 */
function bingeRetire(){
  bingeStopPoll();
  BINGE.shows.clear(); BINGE.seq.clear(); BINGE.seasons.clear(); BINGE.items.clear(); BINGE.busy.clear();
  BINGE.overviewSeq++;
  Object.assign(BINGE,{owner:null,overview:null,people:null,peopleAt:0,current:null,stripError:""});
  BINGE_HOME=null;
  if(typeof closeUpNext==="function")closeUpNext(false);
}
/** Caches are one person's: a different `ME` starts them empty. */
function bingeScope(){
  const who=typeof ME!=="undefined"&&ME&&ME.id!=null?ME.id:null;
  if(BINGE.owner!==who){ bingeRetire(); BINGE.owner=who; }
}

// ---- reads ------------------------------------------------------------------
/** A read that means "no binge UI here", not a failure. @param {any} error */
function bingeQuietRefusal(error){
  return !!error&&(error.status===404||(error.status===409&&error.code==="no_external_ids"));
}
/** The last answer for a show, or null. @param {any} showId */
function bingeCached(showId){
  bingeScope();
  const hit=BINGE.shows.get(String(showId));
  return hit?hit.status:null;
}
/**
 * The show's plan, with the caller's own local state. A failed read keeps the
 * last answer (null when there is none), so a caller never waits on Curator.
 * Reads of one show are sequenced: an answer that lands after a newer read
 * of the same show began (a slow poll overtaken by a write's re-read) is
 * stale. It is neither cached nor returned; the caller gets null, which every
 * caller treats as "keep what is on screen".
 * @param {any} showId @param {{force?:boolean}} [options]
 */
async function bingeShow(showId,{force=false}={}){
  bingeScope();
  const key=String(showId), hit=BINGE.shows.get(key);
  if(!force&&hit&&Date.now()-hit.at<BINGE_FRESH_MS)return hit.status;
  const seq=(BINGE.seq.get(key)||0)+1, owner=BINGE.owner;
  BINGE.seq.set(key,seq);
  const fresh=()=>BINGE.owner===owner&&BINGE.seq.get(key)===seq;
  try{
    const status=await api(`/binge/shows/${encodeURIComponent(key)}`);
    if(!fresh())return null;
    BINGE.shows.set(key,{status,at:Date.now()});
    return status;
  }catch(error){
    if(error&&error.status===401)throw error;
    if(!fresh())return null;
    if(bingeQuietRefusal(error)){
      const status={supported:false,reason:"no_show"};
      BINGE.shows.set(key,{status,at:Date.now()});
      return status;
    }
    return hit?hit.status:null;
  }
}
/** An overview answer overtaken by a newer read: draw nothing from it. */
const BINGE_STALE=Object.freeze({stale:true});
/** `GET /binge`: the caller's plans for Home, or the last answer; `BINGE_STALE` when overtaken. */
async function bingeOverview(){
  bingeScope();
  const seq=++BINGE.overviewSeq;
  try{
    const answer=await api("/binge");
    if(seq!==BINGE.overviewSeq)return BINGE_STALE;
    BINGE.overview=answer;
  }catch(error){
    if(error&&error.status===401)throw error;
    if(seq!==BINGE.overviewSeq)return BINGE_STALE;
  }
  return BINGE.overview;
}
/** Who the caller may invite (and whose names invitations carry). @returns {Promise<Array<{id:number, username:string}>>} */
async function bingePeople(){
  bingeScope();
  const owner=BINGE.owner;
  if(BINGE.people&&Date.now()-BINGE.peopleAt<BINGE_PEOPLE_MS)return BINGE.people;
  try{
    const answer=await api("/binge/people");
    if(BINGE.owner!==owner)return [];
    BINGE.people=answer&&Array.isArray(answer.people)?answer.people:[];
    BINGE.peopleAt=Date.now();
  }catch(error){ if(error&&error.status===401)throw error; }
  return BINGE.people||[];
}
/** A person's name from the invitable list. @param {any} id */
function bingePersonName(id){
  const person=(BINGE.people||[]).find(p=>p&&p.id===id);
  return person?String(person.username):"Someone";
}
/** Whether drawing this read needs names only the people list has. @param {any} status */
function bingeNeedsPeople(status){
  const local=bingeLocal(status);
  return local.invitations.length>0||local.invited.length>0;
}

// ---- writes -----------------------------------------------------------------
/** @param {string} path @param {any} [body] @param {string} [method] */
function bingeWrite(path,body=null,method="POST"){
  return api(path,{method,body:body||(method==="POST"?{}:null)});
}

// ---- where the page is ------------------------------------------------------
/**
 * The binge context of an item page: its show, and the season/episode it is.
 * Movies, specials and anything outside a show have none.
 * @param {any} page the item page model
 */
function bingePageContext(page){
  const it=page&&page.item;
  if(!it||!["show","season","episode"].includes(it.kind))return null;
  const show=it.kind==="show"?it:(page.ancestors||[]).find(a=>a&&a.kind==="show");
  if(!show)return null;
  const season=it.kind==="show"?null:Number(it.season_number);
  if(it.kind!=="show"&&!(season>0))return null;
  return {showId:exactWireId(show),showTitle:String(show.title||""),kind:it.kind,itemId:exactWireId(it),
    pageId:String(page.id),season,episode:it.kind==="episode"?Number(it.episode_number):null};
}
/** The strip's slot on a show or season page (not specials, folders or films). @param {any} it */
function bingeStripSlot(it){
  if(!it||!(it.kind==="show"||(it.kind==="season"&&Number(it.season_number)>0)))return "";
  return `<section id="binge-strip" class="binge-strip" aria-label="Binge" data-binge-slot></section>`;
}
/** The episode page's Skip slot, beside the watched controls. @param {any} it */
function bingeSkipSlot(it){
  if(!it||it.kind!=="episode"||!(Number(it.season_number)>0))return "";
  return `<span class="binge-skip" data-binge-skip="${esc(exactWireId(it))}"></span>`;
}
/** An episode row's badge slot, matched to the read by number. @param {any} ep */
function bingeBadgeSlot(ep){
  if(!ep||!(Number(ep.season_number)>0)||ep.episode_number==null)return "";
  return `<span class="binge-badge" data-binge-ep="${Number(ep.season_number)}:${Number(ep.episode_number)}" data-binge-item="${esc(exactWireId(ep))}"></span>`;
}

// ---- drawing ----------------------------------------------------------------
/** @param {string} action @param {string} label @param {string} [cls] @param {string} [extra] */
function bingeButton(action,label,cls="ghost sm",extra=""){
  // A write in flight keeps its button disabled through every repaint, so a
  // poll that lands meanwhile cannot re-enable it for a second submit.
  const invite=/data-binge-invite="([^"]*)"/.exec(extra);
  const busy=BINGE.busy.has(bingeBusyKey(action,invite?invite[1]:""))?" disabled":"";
  return `<button type="button" class="${cls}" data-binge-action="${esc(action)}" onclick="bingeAct(this,'${esc(action)}')"${extra}${busy}>${esc(label)}</button>`;
}
/** The in-flight key of a strip write. @param {string} action @param {string} [invite] */
function bingeBusyKey(action,invite=""){ return invite?`${action}:${invite}`:action; }
/**
 * The strip above the season or episode list, by role (PHASE3-PLAN §2.1).
 * @param {any} status @param {{me?:any, people?:any[], now?:number, error?:string, showTitle?:string}} [options]
 */
function bingeStripHtml(status,{me=null,people=[],now=Math.floor(Date.now()/1000),error="",showTitle=""}={}){
  const role=bingeRole(status,me);
  if(role==="off")return "";
  const line=bingeStatusLine(status,people);
  const local=bingeLocal(status);
  const lines=[], actions=[];
  let extra="";
  const pending=text=>`<p class="binge-line binge-pending"><span class="binge-dot" aria-hidden="true">◌</span>${esc(text)}</p>`;
  const planLines=()=>{
    if(line.state)lines.push(`<p class="binge-line binge-state">${esc(line.state)}</p>`);
    if(line.waiting)lines.push(`<p class="binge-line binge-waiting">${esc(line.waiting)}</p>`);
  };
  const chips=()=>{
    const members=Array.isArray(status.members)?status.members:[];
    if(!members.length)return "";
    const own=bingeMe(status,me);
    return `<ul class="binge-chips" aria-label="${esc(bingeText("act.members"))}">${members.map(member=>
      `<li class="binge-chip${member.state==="paused"?" is-paused":""}">${member.state==="paused"?`<span aria-hidden="true">⏸</span>`:""}${esc(bingeMemberChip(member,own))}</li>`).join("")}</ul>`;
  };
  switch(role){
    case "no_plan":
      if(status.state==="ended"||status.state==="declined")planLines();
      if(status.state!=="declined")actions.push(bingeButton("start",bingeText("act.start"),"binge-primary"));
      break;
    case "starting":{
      const start=local.starting.find(s=>s&&!s.leaving)||{};
      lines.push(pending(bingeText("local.starting")));
      if(start.from)lines.push(`<p class="binge-line">${esc(bingeText("local.from",{s:start.from.season,e:start.from.episode}))}</p>`);
      actions.push(bingeButton("withdraw",bingeText("act.withdraw")));
      break;
    }
    case "invited":{
      const invitation=local.invitations[0];
      lines.push(`<p class="binge-line">${esc(bingeText("invite.received",{name:bingeNameFor(invitation.inviter,people),show:showTitle||"this show"}))}</p>`);
      planLines();
      actions.push(bingeButton("accept",bingeText("act.accept"),"binge-primary",` aria-haspopup="dialog" data-binge-invite="${esc(invitation.id)}"`));
      actions.push(bingeButton("decline",bingeText("act.decline"),"ghost sm",` data-binge-invite="${esc(invitation.id)}"`));
      break;
    }
    case "asked":
      // A join on a plan the owner opened is taken at once; the row reads as
      // joining until the poller sees Curator show the person active.
      lines.push(pending(bingeText(bingeOpenToJoin(status)?"local.joining":"local.asked")));
      planLines();
      actions.push(bingeButton("withdraw",bingeText("act.withdraw")));
      break;
    case "member":{
      planLines();
      const pause=bingePauseNotice(status,me,now);
      if(pause)lines.push(`<p class="binge-line binge-warn" role="note"><span aria-hidden="true">⚠</span>${esc(pause.text)}</p>`);
      extra+=chips();
      if(local.invited.length){
        extra+=`<ul class="binge-sent">${local.invited.map(sent=>`<li data-binge-key="sent-${esc(sent.id)}"><span>${esc(bingeText("invite.sent",{name:bingeNameFor(sent.invitee,people)}))}</span>${bingeButton("take_back",bingeText("act.take_back"),"ghost sm",` data-binge-invite="${esc(sent.id)}" aria-label="${esc(bingeText("act.take_back"))}: ${esc(bingeNameFor(sent.invitee,people))}"`)}</li>`).join("")}</ul>`;
      }
      if(pause&&pause.kind==="paused")actions.push(bingeButton("pick_up",bingeText("act.pick_up",{s:pause.from.season,e:pause.from.episode}),"binge-primary"));
      actions.push(bingeButton("leave",bingeText("act.leave"),"ghost sm",` aria-haspopup="dialog"`));
      if(bingeCanEnd(status,me))actions.push(bingeButton("end",bingeText("act.end"),"ghost sm",` aria-haspopup="dialog"`));
      break;
    }
    case "leaving":
      lines.push(pending(bingeText("local.leaving")));
      break;
    case "outsider":
      planLines();
      extra+=chips();
      if(bingeJoinKind(status)==="join")actions.push(bingeButton("join",bingeText("act.join"),"binge-primary",` aria-haspopup="dialog"`));
      else actions.push(bingeButton("ask",bingeText("act.ask_join"),"binge-primary",` aria-haspopup="dialog"`));
      if(bingeCanEnd(status,me))actions.push(bingeButton("end",bingeText("act.end"),"ghost sm",` aria-haspopup="dialog"`));
      break;
  }
  return `<div class="binge-lines" aria-live="polite">${lines.join("")}</div>${extra}`
    +(actions.length?`<div class="binge-actions">${actions.join("")}</div>`:"")
    +`<p class="binge-error" role="alert">${esc(error)}</p>`;
}
/** @param {any} id @param {any[]} people */
function bingeNameFor(id,people){
  const person=(people||[]).find(p=>p&&p.id===id);
  return person?String(person.username):"Someone";
}
/** One episode row's badge. @param {any} status @param {string} key "S:E" @param {any} itemId @param {any[]} [people] */
function bingeBadgeHtml(status,key,itemId,people=[]){
  const [season,episode]=String(key).split(":").map(Number);
  const badge=bingeBadge(status,season,episode,itemId,people);
  if(!badge)return "";
  return `<span class="binge-badge-icon" aria-hidden="true">${esc(badge.icon)}</span>${esc(badge.text)}`;
}
/** The episode page's Skip / Undo skip. @param {any} status @param {any} itemId @param {any} [me] */
function bingeSkipHtml(status,itemId,me){
  if(!status||status.supported===false)return "";
  if(bingeSkipped(status,itemId))
    return `<span class="binge-skipped"><span aria-hidden="true">↷</span>${esc(bingeText("ep.skipped"))}</span>${bingeButton("unskip",bingeText("act.undo_skip"))}`;
  return bingeCanSkip(status,me)?bingeButton("skip",bingeText("act.skip")):"";
}

/**
 * Replace `target`'s children with `html`, keeping every node whose tag and
 * key still match. A poll that changes one line therefore leaves the focused
 * button the same element, and nothing scrolls.
 * @param {Element} target @param {string} html
 */
function bingeMorph(target,html){
  const template=document.createElement("template");
  template.innerHTML=html;
  bingeMorphChildren(target,template.content);
}
/** @param {Node} into @param {Node} from */
function bingeMorphChildren(into,from){
  const olds=Array.from(into.childNodes), news=Array.from(from.childNodes);
  news.forEach((next,i)=>{
    const old=olds[i];
    if(old&&bingeSameNode(old,next)){
      if(old.nodeType===Node.ELEMENT_NODE){
        bingeSyncAttributes(/** @type {Element} */(old),/** @type {Element} */(next));
        bingeMorphChildren(old,next);
      }else if(old.nodeValue!==next.nodeValue)old.nodeValue=next.nodeValue;
    }else if(old)into.replaceChild(next,old);
    else into.appendChild(next);
  });
  for(let i=news.length;i<olds.length;i++)olds[i].remove();
}
/** @param {Node} a @param {Node} b */
function bingeSameNode(a,b){
  if(a.nodeType!==b.nodeType)return false;
  if(a.nodeType!==Node.ELEMENT_NODE)return true;
  const x=/** @type {Element} */(a), y=/** @type {Element} */(b);
  return x.tagName===y.tagName&&x.getAttribute("data-binge-action")===y.getAttribute("data-binge-action")
    &&x.getAttribute("data-binge-key")===y.getAttribute("data-binge-key");
}
/** @param {Element} old @param {Element} next */
function bingeSyncAttributes(old,next){
  for(const attr of Array.from(old.attributes))if(!next.hasAttribute(attr.name))old.removeAttribute(attr.name);
  for(const attr of Array.from(next.attributes))if(old.getAttribute(attr.name)!==attr.value)old.setAttribute(attr.name,attr.value);
}

/**
 * Paint the strip, the badges and the Skip slot from one read. Scroll and
 * focus stay where the person left them: a strip above the viewport that
 * changes height is compensated, and focus leaves the strip only if the
 * focused control is gone, to the strip's first action.
 * @param {any} ctx @param {any} status
 */
function bingePaint(ctx,status){
  BINGE.current={ctx,status};
  const people=BINGE.people||[];
  const strip=document.getElementById("binge-strip");
  if(strip){
    const html=bingeStripHtml(status,{me:ME,people,error:BINGE.stripError||"",showTitle:ctx.showTitle});
    // Measure what follows the strip, not the strip: a hidden or empty strip
    // has no box, so its own rect cannot say whether it is above the view.
    // Compensate only when that content already started above the viewport
    // (the strip is wholly out of sight above it), by however far it moved.
    const anchor=bingeScrollAnchor(strip);
    const before=anchor?anchor.getBoundingClientRect().top:null;
    const hadFocus=strip.contains(document.activeElement);
    bingeMorph(strip,html);
    strip.hidden=!html;
    if(anchor&&before!==null&&before<0){
      const moved=anchor.getBoundingClientRect().top-before;
      if(moved)window.scrollBy(0,moved);
    }
    if(hadFocus&&!strip.contains(document.activeElement))bingeFocusFallback();
  }
  for(const slot of Array.from(document.querySelectorAll("[data-binge-ep]"))){
    const el=/** @type {HTMLElement} */(slot);
    const html=bingeBadgeHtml(status,el.dataset.bingeEp||"",el.dataset.bingeItem,people);
    if(el.innerHTML!==html)el.innerHTML=html;
  }
  for(const slot of Array.from(document.querySelectorAll("[data-binge-skip]"))){
    const el=/** @type {HTMLElement} */(slot);
    const hadFocus=el.contains(document.activeElement);
    bingeMorph(el,bingeSkipHtml(status,el.dataset.bingeSkip,ME));
    if(hadFocus&&!el.contains(document.activeElement)){
      const first=/** @type {HTMLElement|null} */(el.querySelector("button"));
      if(first)first.focus({preventScroll:true});
    }
  }
}
/** The first laid-out element after the strip, in document order. @param {Element} strip */
function bingeScrollAnchor(strip){
  for(let node=/** @type {Element|null} */(strip);node&&node.id!=="main";node=node.parentElement){
    for(let next=node.nextElementSibling;next;next=next.nextElementSibling){
      if(next.getClientRects().length)return next;
    }
  }
  return null;
}
/** Focus's next home when the control it was on is gone. */
function bingeFocusFallback(){
  const target=/** @type {HTMLElement|null} */(document.querySelector("#binge-strip button")||document.querySelector("#main .btnplay")||document.querySelector("#main h1"));
  if(!target)return;
  if(target.tagName==="H1"&&!target.hasAttribute("tabindex"))target.setAttribute("tabindex","-1");
  target.focus({preventScroll:true});
}

/**
 * Fill the binge slots of the item page `id`, then keep them current while
 * the page is on screen. Called by `viewItem` after paint, like the tags and
 * annotations: the page never waits for it.
 * @param {any} id @param {number} [generation]
 */
async function paintBingeStrip(id,generation=PAGE_RENDER_GENERATION){
  const page=WATCH_ITEM_PAGE;
  if(!page||String(page.id)!==String(id))return;
  const ctx=bingePageContext(page);
  if(!ctx){ bingeStopPoll(); return; }
  const route=location.hash;
  const here=()=>generation===PAGE_RENDER_GENERATION&&location.hash===route&&WATCH_ITEM_PAGE===page;
  BINGE.stripError="";
  const cached=bingeCached(ctx.showId);
  if(cached)bingePaint(ctx,cached);
  const refresh=async force=>{
    const status=await bingeShow(ctx.showId,{force});
    if(!here()||!status)return;
    if(bingeNeedsPeople(status))await bingePeople();
    if(!here())return;
    bingePaint(ctx,status);
  };
  try{ await refresh(false); }catch(error){ return; }
  if(!here())return;
  bingeStartPoll(`show:${ctx.pageId}:${generation}`,here,()=>refresh(true));
}
/** After a layout change re-drew the page: fill the new slots from the cache. @param {any} page */
function bingeRepaint(page){
  const ctx=bingePageContext(page);
  const status=ctx?bingeCached(ctx.showId):null;
  if(ctx&&status)bingePaint(ctx,status);
}

// ---- polling ----------------------------------------------------------------
function bingeStopPoll(){
  const poll=BINGE.poll;
  if(!poll)return;
  clearInterval(poll.timer);
  document.removeEventListener("visibilitychange",poll.onVisible);
  BINGE.poll=null;
}
/**
 * One poll at a time, for the screen on view: every 30 s while `alive()`
 * and the tab is visible, and once more when the tab comes back.
 * @param {string} key @param {() => boolean} alive @param {() => Promise<void>} tick
 */
function bingeStartPoll(key,alive,tick){
  // Reuse a poll only while it still serves a page on screen: a re-render of
  // the same item (player close, edit save, A → B → A) has a new liveness.
  if(BINGE.poll&&BINGE.poll.key===key&&BINGE.poll.alive())return;
  bingeStopPoll();
  const poll={key,alive,busy:false,timer:0,onVisible:()=>{}};
  const run=async()=>{
    if(BINGE.poll!==poll)return;
    if(!alive()){ bingeStopPoll(); return; }
    if(document.hidden||poll.busy)return;
    poll.busy=true;
    try{ await tick(); }catch(error){ /* the last answer stays on screen */ }
    finally{ poll.busy=false; }
  };
  poll.onVisible=()=>{ if(!document.hidden)run(); };
  poll.timer=setInterval(run,BINGE_POLL_MS);
  document.addEventListener("visibilitychange",poll.onVisible);
  BINGE.poll=poll;
}

// ---- the strip's actions ------------------------------------------------------
/** Re-read the show on view after a write and repaint. */
async function bingeReread(){
  const current=BINGE.current;
  if(!current||location.hash!==`#/item/${current.ctx.pageId}`)return;
  const status=await bingeShow(current.ctx.showId,{force:true});
  if(!status||!BINGE.current||BINGE.current.ctx!==current.ctx)return;
  if(bingeNeedsPeople(status))await bingePeople();
  if(WATCH_ITEM_PAGE&&String(WATCH_ITEM_PAGE.id)===current.ctx.pageId)bingePaint(current.ctx,status);
}
/** A strip write's refusal, shown in the strip's own alert line. @param {any} error @param {string} op */
async function bingeStripRefused(error,op){
  const plan=bingeErrorPlan(error,op);
  if(plan.mode==="toast"){ toast(plan.text); BINGE.stripError=""; }
  else BINGE.stripError=plan.text;
  // The re-read paints the strip, with the message in its alert line.
  await bingeReread();
}
/**
 * Every strip and Skip control lands here.
 * @param {HTMLElement} button @param {string} action
 */
async function bingeAct(button,action){
  const current=BINGE.current;
  if(!current)return;
  const {ctx,status}=current;
  const invite=button.dataset.bingeInvite||"";
  BINGE.stripError="";
  const run=async(op,path,body=null,method="POST",after=null)=>{
    const busy=bingeBusyKey(action,invite);
    if(BINGE.busy.has(busy))return;
    BINGE.busy.add(busy);
    if(button instanceof HTMLButtonElement)button.disabled=true;
    try{
      await bingeWrite(path,body,method);
      if(after)after();
      await bingeReread();
    }catch(error){
      if(error&&error.status===401)return;
      await bingeStripRefused(error,op);
    }finally{
      BINGE.busy.delete(busy);
      // The re-read above may have painted while busy: enable whichever
      // button now carries this action.
      for(const el of Array.from(document.querySelectorAll(`[data-binge-action="${action}"]`))){
        if(el instanceof HTMLButtonElement&&(!invite||el.dataset.bingeInvite===invite))el.disabled=false;
      }
      if(button.isConnected&&button instanceof HTMLButtonElement)button.disabled=false;
    }
  };
  const show=encodeURIComponent(ctx.showId);
  switch(action){
    case "start": return openBingeStart(button);
    case "ask": return openBingeJoin(button,{mode:"ask",showId:ctx.showId,showTitle:ctx.showTitle});
    case "join": return openBingeJoin(button,{mode:"open",showId:ctx.showId,showTitle:ctx.showTitle});
    case "accept":{
      const invitation=bingeLocal(status).invitations.find(i=>String(i.id)===invite);
      if(!invitation)return;
      return openBingeJoin(button,{mode:"accept",showId:ctx.showId,showTitle:ctx.showTitle,invitation});
    }
    case "leave": return openBingeConfirm(button,"leave");
    case "end": return openBingeConfirm(button,"end");
    case "withdraw": return run("leave",`/binge/shows/${show}/leave`);
    case "decline": return run("decline",`/binge/invitations/${encodeURIComponent(invite)}/decline`);
    case "take_back": return run("take_back",`/binge/invitations/${encodeURIComponent(invite)}`,null,"DELETE",()=>toast(bingeText("toast.taken_back")));
    case "pick_up":{
      const pause=bingePauseNotice(status,ME,Math.floor(Date.now()/1000));
      const from=pause&&pause.kind==="paused"?pause.from:null;
      return run("join",`/binge/shows/${show}/join`,from?{from}:{});
    }
    case "skip": return run("skip",`/binge/episodes/${encodeURIComponent(button.closest("[data-binge-skip]")?.getAttribute("data-binge-skip")||ctx.itemId)}/skip`);
    case "unskip": return run("unskip",`/binge/episodes/${encodeURIComponent(button.closest("[data-binge-skip]")?.getAttribute("data-binge-skip")||ctx.itemId)}/skip`,null,"DELETE",()=>toast(bingeText("toast.unskipped")));
  }
}

// ---- dialogs ------------------------------------------------------------------
/**
 * Open a binge dialog through the shared `curationDialog` (native modal:
 * focus trap, Escape, closes on navigation), move focus to `focusSelector`,
 * and give focus back to the opener on close (or to the strip's first action
 * if the opener is gone).
 * @param {string} id @param {string} title @param {string} body @param {HTMLElement|null} opener @param {string} focusSelector
 */
function bingeDialog(id,title,body,opener,focusSelector){
  const d=curationDialog(id,title,body);
  d.classList.add("binge-dialog");
  d.addEventListener("close",()=>{
    if(opener&&opener.isConnected&&!(opener instanceof HTMLButtonElement&&opener.disabled))opener.focus({preventScroll:true});
    else bingeFocusFallback();
  });
  bingeFocusIn(d,focusSelector);
  return d;
}
/** @param {ParentNode} root @param {string} selector */
function bingeFocusIn(root,selector){
  const target=/** @type {HTMLElement|null} */(root.querySelector(selector));
  if(target)target.focus();
}
/** A dialog write's refusal: inline in the dialog, or close and toast. @param {HTMLDialogElement} d @param {any} error @param {string} op */
function bingeDialogRefused(d,error,op){
  const plan=bingeErrorPlan(error,op);
  if(plan.mode==="toast"){
    if(d.open)d.close();
    toast(plan.text);
    bingeAfterWrite();
    return plan;
  }
  const line=d.querySelector(".binge-error");
  if(line)line.textContent=plan.text;
  const primary=/** @type {HTMLButtonElement|null} */(d.querySelector("[data-binge-primary]"));
  if(primary){ primary.disabled=false; if(plan.retry)primary.textContent=bingeText("act.try_again"); primary.focus(); }
  if(plan.reread)bingeAfterWrite();
  return plan;
}

/** The Start at picker: season, then episode. @param {string} prefix */
function bingeStartAtHtml(prefix){
  return `<div class="binge-start-at" role="group" aria-labelledby="${prefix}-label">
    <span class="binge-start-label" id="${prefix}-label">${esc(bingeText("act.start_at"))}</span>
    <label class="binge-select">${esc(bingeText("act.season"))} <select id="${prefix}-season" onchange="bingeStartAtSeason('${prefix}')"><option value="1">1</option></select></label>
    <label class="binge-select">${esc(bingeText("act.episode"))} <select id="${prefix}-episode"><option value="1">1</option></select></label>
  </div>`;
}
/** @param {string} id */
function bingeSelect(id){ return /** @type {HTMLSelectElement|null} */(document.getElementById(id)); }
/** @param {any} itemId */
async function bingeChildren(itemId){
  const key=String(itemId);
  if(BINGE.seasons.has(key))return BINGE.seasons.get(key);
  const answer=await api(`/items/${encodeURIComponent(key)}`);
  const children=(answer&&answer.children)||[];
  BINGE.seasons.set(key,children);
  return children;
}
/**
 * Fill the Start at picker from the show's own seasons and episodes. The
 * default is `from` when given, else the viewer's next unwatched episode,
 * else S1 E1. A failed read leaves S1 E1, which the server also defaults to.
 * @param {string} prefix @param {any} showId @param {{season:number, episode:number}|null} from
 */
async function bingeFillStartAt(prefix,showId,from){
  const seasonSel=bingeSelect(`${prefix}-season`);
  if(!seasonSel)return;
  let seasons=[];
  try{ seasons=(await bingeChildren(showId)).filter(c=>c&&c.kind==="season"&&Number(c.season_number)>0); }
  catch(error){ return; }
  if(!seasons.length||!seasonSel.isConnected)return;
  seasonSel.dataset.seasons=JSON.stringify(seasons.map(s=>({n:Number(s.season_number),id:exactWireId(s)})));
  const unwatched=seasons.find(s=>s.rollup&&s.rollup.leaves>s.rollup.watched);
  const wantSeason=from?from.season:Number((unwatched||seasons[0]).season_number);
  seasonSel.innerHTML=seasons.map(s=>`<option value="${Number(s.season_number)}"${Number(s.season_number)===wantSeason?" selected":""}>${Number(s.season_number)}</option>`).join("");
  await bingeStartAtSeason(prefix,from?from.episode:null);
}
/** Load the chosen season's episodes into the episode picker. @param {string} prefix @param {number|null} [want] */
async function bingeStartAtSeason(prefix,want=null){
  const seasonSel=bingeSelect(`${prefix}-season`), episodeSel=bingeSelect(`${prefix}-episode`);
  if(!seasonSel||!episodeSel)return;
  const seasons=JSON.parse(seasonSel.dataset.seasons||"[]");
  const chosen=seasons.find(s=>s.n===Number(seasonSel.value));
  if(!chosen)return;
  let episodes=[];
  try{ episodes=(await bingeChildren(chosen.id)).filter(c=>c&&c.kind==="episode"&&c.episode_number!=null); }
  catch(error){ return; }
  if(!episodeSel.isConnected||Number(seasonSel.value)!==chosen.n||!episodes.length)return;
  const firstUnwatched=episodes.find(e=>!(e.watch&&e.watch.watched))||episodes[0];
  const pick=want!=null?want:Number(firstUnwatched.episode_number);
  episodeSel.innerHTML=episodes.map(e=>`<option value="${Number(e.episode_number)}"${Number(e.episode_number)===pick?" selected":""}>${Number(e.episode_number)}${e.title?` · ${esc(e.title)}`:""}</option>`).join("");
}
/** @param {string} prefix */
function bingeStartAtValue(prefix){
  const season=Number(bingeSelect(`${prefix}-season`)?.value||1), episode=Number(bingeSelect(`${prefix}-episode`)?.value||1);
  return {season:season>0?season:1,episode:episode>0?episode:1};
}

/** Start dialog (frame 1). @param {HTMLElement|null} opener */
async function openBingeStart(opener){
  const current=BINGE.current;
  if(!current)return;
  const {ctx,status}=current;
  const defaults=status.defaults||status;
  const approver=status.approver;
  const rules=[bingeText("rules.window",{lookahead:bingeCount(Number(defaults.lookahead)||0,"episode","episodes"),
      keep_after:bingeCount(Number(defaults.keep_after)||0,"episode","episodes")}),
    bingeText("rules.removal"),
    bingeText("pause_rule",{pause_days:Number(defaults.pause_days)||21}),
    approver?bingeText("rules.approval",{approver}):bingeText("rules.approval_unnamed")];
  const body=`<form class="binge-form" onsubmit="event.preventDefault();bingeSubmitStart(this)">
    <fieldset class="binge-fieldset"><legend>${esc(bingeText("act.members"))}</legend>
      <div class="binge-member-row"><span class="binge-member-name">${esc(bingeText("member.you"))}</span>${bingeStartAtHtml("binge-start")}</div>
      <ul class="binge-people" id="binge-people"><li class="muted">…</li></ul>
      <p class="muted binge-limit" id="binge-invite-limit" aria-live="polite"></p>
    </fieldset>
    <div class="binge-rules">${rules.map(r=>`<p>${esc(r)}</p>`).join("")}</div>
    <div class="binge-dialog-foot"><p class="binge-consent">${esc(bingeText("consent"))}</p>
    <p class="binge-error" role="alert"></p>
    <div class="binge-dialog-actions"><button type="submit" class="btnplay" data-binge-primary>${esc(approver?bingeText("act.ask",{approver}):bingeText("act.start_submit"))}</button><button type="button" class="ghost" onclick="this.closest('dialog').close()">${esc(bingeText("act.cancel"))}</button></div></div>
  </form>`;
  const d=bingeDialog("binge-start",bingeText("start.title",{show:ctx.showTitle}),body,opener,"#binge-start-season");
  d.dataset.showId=String(ctx.showId);
  const [people]=await Promise.all([bingePeople(),bingeFillStartAt("binge-start",ctx.showId,null)]);
  const list=d.querySelector("#binge-people");
  if(!list||!d.open)return;
  list.innerHTML=people.map(person=>`<li><label class="binge-person"><input type="checkbox" name="invite" value="${Number(person.id)}" onchange="bingeInviteChanged(this)"> <span>${esc(person.username)}</span></label><span class="binge-invite-note" hidden>${esc(bingeText("act.invite_note"))}</span></li>`).join("");
}
/** Show the invitee note, and hold the invitation count at the server's limit. @param {HTMLInputElement} box */
function bingeInviteChanged(box){
  const row=box.closest("li"), note=/** @type {HTMLElement|null} */(row?row.querySelector(".binge-invite-note"):null);
  if(note)note.hidden=!box.checked;
  const form=box.closest("form");
  if(!form)return;
  const boxes=Array.from(form.querySelectorAll('input[name="invite"]')).map(b=>/** @type {HTMLInputElement} */(b));
  const full=boxes.filter(b=>b.checked).length>=BINGE_MAX_INVITES;
  for(const b of boxes)if(!b.checked)b.disabled=full;
  const limit=form.querySelector("#binge-invite-limit");
  if(limit)limit.textContent=full?bingeText("act.invite_limit",{max:BINGE_MAX_INVITES}):"";
}
/** @param {HTMLFormElement} form */
async function bingeSubmitStart(form){
  const d=/** @type {HTMLDialogElement|null} */(form.closest("dialog"));
  if(!d)return;
  const primary=/** @type {HTMLButtonElement|null} */(form.querySelector("[data-binge-primary]"));
  if(primary)primary.disabled=true;
  const invite=Array.from(form.querySelectorAll('input[name="invite"]:checked')).map(b=>Number(/** @type {HTMLInputElement} */(b).value));
  try{
    await bingeWrite(`/binge/shows/${encodeURIComponent(d.dataset.showId||"")}/start`,{from:bingeStartAtValue("binge-start"),invite});
    d.close();
    toast(bingeText("toast.asked"));
    await bingeAfterWrite();
  }catch(error){
    if(error&&error.status===401)return;
    bingeDialogRefused(d,error,"start");
  }
}

/**
 * The join card (frame 5), three openings: `ask` (an outsider asks to join),
 * `accept` (an invitation), and `open` (a plan the owner opened, from the
 * show strip or the Home rail: the join is taken at once, with no
 * invitation id and nobody's OK).
 * @param {HTMLElement|null} opener
 * @param {{mode:"ask"|"accept"|"open", showId:any, showTitle:string, invitation?:any, from?:{season:number, episode:number}|null}} options
 */
function openBingeJoin(opener,options){
  const {mode,showId,showTitle,invitation}=options;
  const lead=mode==="accept"&&invitation
    ? `<p class="binge-lead">${esc(bingeText("invite.received",{name:bingePersonName(invitation.inviter),show:showTitle}))}</p>`
    : mode==="open"?`<p class="binge-lead">${esc(bingeText("invite.open_plan",{show:showTitle}))}</p>`:"";
  const primary=mode==="ask"?bingeText("act.ask_join"):bingeText("act.join");
  const secondary=mode==="ask"||mode==="open"
    ? `<button type="button" class="ghost" onclick="bingeJustWatch(this)">${esc(bingeText("just_watch_title"))}</button>`
    : mode==="accept"?`<button type="button" class="ghost" data-binge-decline onclick="bingeDeclineFromCard(this)">${esc(bingeText("act.decline"))}</button>`
    : `<button type="button" class="ghost" onclick="this.closest('dialog').close()">${esc(bingeText("act.cancel"))}</button>`;
  const body=`<form class="binge-form" onsubmit="event.preventDefault();bingeSubmitJoin(this)">
    ${lead}${bingeStartAtHtml("binge-join")}
    ${mode==="ask"||mode==="open"?`<p class="binge-rules">${esc(bingeText("what_comes_back"))}</p>`:""}
    <div class="binge-dialog-foot"><p class="binge-consent">${esc(bingeText("consent"))}</p>
    <p class="binge-error" role="alert"></p>
    <div class="binge-dialog-actions"><button type="submit" class="btnplay" data-binge-primary>${esc(primary)}</button>${secondary}</div></div>
  </form>`;
  const d=bingeDialog("binge-join",showTitle,body,opener,"#binge-join-season");
  d.dataset.mode=mode;d.dataset.showId=String(showId);
  if(invitation)d.dataset.invitation=String(invitation.id);
  bingeFillStartAt("binge-join",showId,options.from||null);
  return d;
}
/** @param {HTMLFormElement} form */
async function bingeSubmitJoin(form){
  const d=/** @type {HTMLDialogElement|null} */(form.closest("dialog"));
  if(!d)return;
  const primary=/** @type {HTMLButtonElement|null} */(form.querySelector("[data-binge-primary]"));
  if(primary)primary.disabled=true;
  const from=bingeStartAtValue("binge-join"), accept=d.dataset.mode==="accept", open=d.dataset.mode==="open";
  const path=accept?`/binge/invitations/${encodeURIComponent(d.dataset.invitation||"")}/accept`:`/binge/shows/${encodeURIComponent(d.dataset.showId||"")}/join`;
  try{
    await bingeWrite(path,{from});
    d.close();
    // Curator takes a join on an opened plan at once, unless the owner removed
    // this person; the strip says Joining until the poller sees them active.
    toast(bingeText(open?"local.joining":"toast.asked"));
    await bingeAfterWrite();
  }catch(error){
    if(error&&error.status===401)return;
    bingeDialogRefused(d,error,accept?"accept":"join");
  }
}
/** @param {HTMLButtonElement} button */
async function bingeDeclineFromCard(button){
  const d=/** @type {HTMLDialogElement|null} */(button.closest("dialog"));
  if(!d)return;
  button.disabled=true;
  try{
    await bingeWrite(`/binge/invitations/${encodeURIComponent(d.dataset.invitation||"")}/decline`);
    d.close();
    await bingeAfterWrite();
  }catch(error){
    if(error&&error.status===401)return;
    button.disabled=false;
    bingeDialogRefused(d,error,"decline");
  }
}
/** "Just watch, don't join": no call, nothing stored; the hold notice and OK. @param {HTMLElement} button */
function bingeJustWatch(button){
  const d=button.closest("dialog");
  const body=d?d.querySelector(".curation-body"):null;
  if(!d||!body)return;
  body.innerHTML=`<div class="binge-form"><h3 class="binge-subhead">${esc(bingeText("just_watch_title"))}</h3>
    <p>${esc(bingeText("just_watch_body"))}</p>
    <div class="binge-dialog-actions"><button type="button" class="btnplay" data-binge-ok onclick="this.closest('dialog').close()">${esc(bingeText("act.ok"))}</button></div></div>`;
  bingeFocusIn(body,"[data-binge-ok]");
}
/** Whatever is on screen re-reads: the show strip, or the Home rail. */
async function bingeAfterWrite(){
  await bingeReread();
  await bingeHomeRefresh();
}

/** Leave and End confirmations, focus on the safe choice. @param {HTMLElement|null} opener @param {"leave"|"end"} kind */
function openBingeConfirm(opener,kind){
  const current=BINGE.current;
  if(!current)return;
  const leave=kind==="leave";
  const body=`<p>${esc(bingeText(leave?"act.leave_confirm":"act.end_confirm"))}</p>
    <p class="binge-error" role="alert"></p>
    <div class="binge-dialog-actions"><button type="button" class="btnplay" data-binge-safe onclick="this.closest('dialog').close()">${esc(bingeText(leave?"act.stay":"act.keep"))}</button><button type="button" class="danger" data-binge-primary onclick="bingeConfirm(this,'${kind}')">${esc(bingeText(leave?"act.leave":"act.end"))}</button></div>`;
  const d=bingeDialog("binge-confirm",bingeText(leave?"act.leave":"act.end"),body,opener,"[data-binge-safe]");
  d.dataset.showId=String(current.ctx.showId);
}
/** @param {HTMLButtonElement} button @param {"leave"|"end"} kind */
async function bingeConfirm(button,kind){
  const d=/** @type {HTMLDialogElement|null} */(button.closest("dialog"));
  if(!d)return;
  button.disabled=true;
  try{
    await bingeWrite(`/binge/shows/${encodeURIComponent(d.dataset.showId||"")}/${kind}`);
    d.close();
    await bingeAfterWrite();
  }catch(error){
    if(error&&error.status===401)return;
    bingeDialogRefused(d,error,kind);
  }
}

// ---- Home: the "Binging" rail (frame 4) -------------------------------------
/**
 * What the rail draws: the overview, the local show items its cards open,
 * and the names invitations carry. Null draws nothing; a failure is null.
 */
async function bingeHomeRail(){
  let overview=null;
  try{ overview=await bingeOverview(); }catch(error){ return null; }
  if(overview===BINGE_STALE)return BINGE_STALE;
  if(!overview||overview.supported===false)return null;
  const local=bingeLocal(overview);
  const plans=Array.isArray(overview.plans)?overview.plans:[];
  const ids=[...new Set(plans.map(p=>p&&p.show).concat(local.invitations.map(i=>i&&i.show),bingeOpenPlans(overview).map(p=>p.show)).filter(id=>id!=null).map(String))].slice(0,24);
  // A show's title and poster are read once per visit, not on every poll.
  const items={};
  await Promise.all(ids.map(async id=>{
    if(!BINGE.items.has(id)){
      try{ const answer=await api(`/items/${encodeURIComponent(id)}`); if(answer&&answer.item)BINGE.items.set(id,answer.item); }
      catch(error){ return; /* a card without its show is left out */ }
    }
    if(BINGE.items.has(id))items[id]=BINGE.items.get(id);
  }));
  const people=local.invitations.length?await bingePeople().catch(()=>[]):[];
  return {overview,items,people};
}
/** @param {any} view the `bingeHomeRail` answer */
function bingeRailHtml(view){
  if(!view||!view.overview)return "";
  const overview=view.overview, local=bingeLocal(overview), me=bingeMe(overview,ME);
  const cards=[];
  const art=item=>`<div class="artbox">${artHtml(item,"",true)}</div>`;
  for(const invitation of local.invitations){
    const item=view.items[String(invitation.show)];
    if(!item)continue;
    const text=bingeText("invite.received",{name:bingeNameFor(invitation.inviter,view.people),show:item.title});
    cards.push(`<button type="button" class="poster k-show binge-card binge-invite" data-binge-key="inv-${esc(invitation.id)}" aria-haspopup="dialog" onclick="openBingeInvitation(this,'${esc(invitation.id)}')">${art(item)}<span class="meta"><span class="t">${esc(item.title)}</span><span class="s binge-card-line">${esc(text)}</span></span></button>`);
  }
  for(const plan of Array.isArray(overview.plans)?overview.plans:[]){
    const item=plan&&plan.show!=null?view.items[String(plan.show)]:null;
    if(!item)continue;
    const line=bingeRailLine(plan,view.people)||"", company=bingeRailWith(plan,me);
    const own=Array.isArray(plan.members)?plan.members.find(m=>m&&m.user_id===me):null;
    const next=own&&own.next&&own.state!=="paused"?bingeText("rail.next",{s:own.next.season,e:own.next.episode}):own&&own.state==="paused"?bingeText("member.paused",{name:bingeText("member.you")}):"";
    const id=esc(exactWireId(item));
    cards.push(`<a class="poster k-show binge-card" data-binge-key="plan-${Number(plan.plan_id)}" data-remote-item="${id}" href="#/item/${id}">${art(item)}<span class="meta"><span class="t">${esc(item.title)}</span>${line?`<span class="s binge-card-line">${esc(line)}</span>`:""}${next?`<span class="s binge-card-next">${esc(next)}</span>`:""}${company?`<span class="s binge-card-line">${esc(company)}</span>`:""}</span></a>`);
  }
  // Plans the owner opened that this person is not in: Join, taken at once.
  for(const plan of bingeOpenPlans(overview)){
    const item=plan.show!=null?view.items[String(plan.show)]:null;
    if(!item)continue;
    cards.push(`<button type="button" class="poster k-show binge-card binge-open" data-binge-key="open-${Number(plan.plan_id)}" aria-haspopup="dialog" aria-label="${esc(bingeText("invite.open_plan",{show:item.title}))}" onclick="openBingeOpenPlan(this,${Number(plan.plan_id)})">${art(item)}<span class="meta"><span class="t">${esc(item.title)}</span><span class="s binge-card-line">${esc(bingeText("rail.open"))}</span></span></button>`);
  }
  return cards.length?rail(esc(bingeText("rail.title")),cards.join(""),"binge"):"";
}
/** The Home page the rail is on, and how to tell it is still there. */
let BINGE_HOME=null;
/**
 * Keep the rail current while Home is on screen. Repaints only the rail's
 * own slot, in place.
 * @param {any} page the Home page model @param {() => boolean} alive
 */
function bingeWatchHome(page,alive){
  BINGE_HOME={page,alive};
  bingeStartPoll(`home:${PAGE_RENDER_GENERATION}`,alive,bingeHomeRefresh);
}
/** Re-read and repaint the rail, if Home is on view. */
async function bingeHomeRefresh(){
  const home=BINGE_HOME;
  if(!home||!home.alive())return;
  const value=await bingeHomeRail();
  if(!home.alive()||BINGE_HOME!==home||value===BINGE_STALE)return;
  home.page.binge=value;
  const slot=document.querySelector('[data-home-slot="binging"]');
  if(!slot)return;
  const hadFocus=slot.contains(document.activeElement);
  bingeMorph(slot,bingeRailHtml(value));
  // The morph syncs class attributes from fresh markup, which drops the arrow
  // state (can-l/can-r) a wired rail box carries; wire new boxes and re-sync
  // the kept ones.
  if(typeof wireRails==="function")wireRails();
  if(typeof railSync==="function")for(const box of Array.from(slot.querySelectorAll(".railbox")))railSync(box);
  if(hadFocus&&!slot.contains(document.activeElement)){
    const first=/** @type {HTMLElement|null} */(slot.querySelector(".binge-card")||document.querySelector("#main .home-customize button"));
    if(first)first.focus({preventScroll:true});
  }
}
/** The rail's invitation card opens the accept card. @param {HTMLElement} opener @param {string} id */
function openBingeInvitation(opener,id){
  const view=BINGE_HOME&&BINGE_HOME.page.binge;
  const invitation=view?bingeLocal(view.overview).invitations.find(i=>String(i.id)===id):null;
  const item=invitation?view.items[String(invitation.show)]:null;
  if(!invitation||!item)return;
  BINGE.people=view.people.length?view.people:BINGE.people;
  openBingeJoin(opener,{mode:"accept",showId:invitation.show,showTitle:String(item.title||""),invitation});
}
/** A plan the owner opened, from the rail: Join, with no invitation id. @param {HTMLElement} opener @param {number} planId */
function openBingeOpenPlan(opener,planId){
  const view=BINGE_HOME&&BINGE_HOME.page.binge;
  const plan=view?bingeOpenPlans(view.overview).find(p=>Number(p.plan_id)===planId):null;
  const item=plan?view.items[String(plan.show)]:null;
  if(!plan||!item)return;
  openBingeJoin(opener,{mode:"open",showId:plan.show,showTitle:String(item.title||"")});
}
