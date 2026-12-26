"use strict";
// ---- the Up next card (PIPELINE-CONTRACT-BINGE.md "Screens", frame 3) --------
// At the natural end of an episode the player shows what comes next, for every
// show: one end-of-episode path, with a binge plan's states as extra states.
//
//   Ready              a playable file: 10 s countdown (autoplay on), Play now, Cancel
//   Almost ready       Curator is fetching it: progress, countdown held, what happens then, Skip, Close
//   Not available yet  searching, not aired, removed…: the reason, Skip, Close
//   Waiting on group   the plan waits for someone: their names, why, Close
//
// The next episode is found by `resolveNextEpisodePage`, as autoplay always
// did. The library learns of an episode only once its file is scanned, so the
// plan's own list says when an episode before it, or after its last one, is
// still on its way (`bingeUpNextMissing`): the card then names that one, and
// becomes the library's episode when it lands. The binge read was warmed 30 s
// before the end; if it failed or is slow the card is drawn from the library
// alone, so playback never waits on it.
// While the card is up the read and the episode are re-read every 30 s, and
// "Almost ready" turns into "Ready" (and starts the countdown) when the file
// lands. The card is inside the player, so it is on screen in fullscreen too.
// Keys reach it through the player's one input adapter (`handlePlayerKeydown`).

const UP_NEXT_COUNTDOWN_SEC=10;
const UP_NEXT_POLL_SEC=30;
/** @type {any} */
let UP_NEXT=null;
/** Below this player height the card goes compact (see upNextFit). */
const UP_NEXT_COMPACT_PX=480;
/** How long the end of the library's episodes waits for the plan's read. */
const UP_NEXT_PLAN_WAIT_MS=3000;
/**
 * How many polls the card keeps naming an episode Curator has on disk and the
 * library still does not list. It is usually scanned within one; it never is
 * when its file is filed under another episode.
 */
const UP_NEXT_LANDING_POLLS=4;

/** The show an episode page belongs to. @param {any} page */
function upNextShowId(page){
  const show=(page&&page.ancestors||[]).find(a=>a&&a.kind==="show");
  return show?exactWireId(show):null;
}
/** What the model needs to know about the next episode. @param {any} page */
function upNextFacts(page){
  const it=page.item;
  if(page.missing)return {season:it.season_number,episode:it.episode_number,itemId:null,playable:false,offloaded:false,missing:true};
  return {season:Number(it.season_number)||0,episode:Number(it.episode_number)||0,itemId:exactWireId(it),
    playable:!!(page.playable&&page.playable.available!==false),offloaded:!!it.offloaded};
}
/**
 * Put the right episode on the card: the one the plan is still fetching, or
 * the library's. Returns the page, null when there is neither. `shown` is
 * the page on the card now, which may be landing.
 * @param {any} status @param {any} after @param {any} library @param {any} [shown]
 */
function upNextPlace(status,after,library,shown=null){
  const landing=shown&&shown.missing&&(shown.landed||0)<=UP_NEXT_LANDING_POLLS?upNextFacts(shown):null;
  const gap=after?bingeUpNextMissing(status,ME,after,library?upNextFacts(library):null,landing):null;
  if(!gap)return library;
  if(shown&&shown.missing&&shown.item.season_number===gap.season&&shown.item.episode_number===gap.episode)return shown;
  return {id:null,missing:true,playable:null,ancestors:[],
    item:{kind:"episode",title:"",season_number:gap.season,episode_number:gap.episode}};
}
/** @param {any} card */
function upNextView(card){
  return bingeUpNextState(card.status,upNextFacts(card.page),ME,(typeof BINGE!=="undefined"&&BINGE.people)||[],autoNextOn());
}
/** @param {any} card */
function upNextTitle(card){
  const it=card.page.item, facts=upNextFacts(card.page);
  const number=facts.season>0&&facts.episode>0?`S${facts.season} E${facts.episode}`:"";
  return [number,it.title].filter(Boolean).join(" · ");
}
/** @param {string} action @param {string} label @param {string} [cls] */
function upNextButton(action,label,cls="ghost"){
  return `<button type="button" class="${cls}" data-upnext-action="${action}" onclick="upNextAct('${action}')">${esc(label)}</button>`;
}
/**
 * The card's markup for one moment. Pure but for its inputs, so the four
 * states are tested without a player.
 * @param {any} card @param {{state:string, line:string, reason:string|null, pct:number|null, canSkip:boolean, countdown:boolean}} view
 */
function upNextHtml(card,view){
  const counting=view.state==="ready"&&card.countdown!=null;
  const line=counting?bingeText("upnext.ready",{n:card.countdown}):view.state==="ready"?bingeText("upnext.kicker"):view.line;
  const actions=[];
  if(view.state==="ready"){
    actions.push(upNextButton("play",bingeText("upnext.play"),"btnplay"));
    actions.push(upNextButton("cancel",bingeText("upnext.cancel")));
  }else{
    if(view.canSkip&&view.state!=="group")actions.push(upNextButton("skip",bingeText("act.skip")));
    actions.push(upNextButton("close",bingeText("act.close"),view.canSkip&&view.state!=="group"?"ghost":"btnplay"));
  }
  const bar=view.state==="almost"&&view.pct!=null
    ? `<div class="upnext-bar" role="progressbar" aria-label="${esc(bingeText("upnext.almost_plain"))}" aria-valuemin="0" aria-valuemax="100" aria-valuenow="${view.pct}"><i style="width:${view.pct}%"></i></div>`:"";
  return `<p class="upnext-kicker" id="upnext-kicker">${esc(bingeText("upnext.kicker"))}</p>
    <h2 class="upnext-title" id="upnext-title">${esc(upNextTitle(card))}</h2>
    <p class="upnext-line" id="upnext-line" aria-live="polite" data-upnext-state="${esc(view.state)}">${esc(line)}</p>
    ${view.reason?`<p class="upnext-reason">${esc(view.reason)}</p>`:""}${bar}
    <p class="upnext-error" role="alert">${esc(card.error||"")}</p>
    <div class="upnext-actions">${actions.join("")}</div>`;
}

/**
 * At the natural end of a local episode: find the next one and raise the
 * card. False when there is no next episode (the caller then does what it
 * always did).
 * @param {any} p the player at its end
 */
async function showUpNextAtEnd(p){
  const continuation=playbackContinuation(p);
  const preparation=beginPlaybackPreparation(continuation);
  let page=null, after=null, status=null;
  try{
    page=await resolvePreparedNextEpisode(p,preparation,continuation);
    after=page?page.after||null:continuation()?await resolveEndedEpisode(p,preparation):null;
    // Nothing else can be shown yet, so this one read is worth a short wait.
    if(!page&&after&&after.showId!=null)status=await upNextStatus(after.showId);
  }catch(error){
    page=null;after=null;
    if(continuation())toast("Could not load the next episode. Choose it from the library to retry.");
  }
  finally{ preparation.finish(); }
  if(!continuation())return false;
  const first=page||upNextPlace(status,after,null);
  if(!first)return false;
  openUpNext(first,continuation,after);
  return true;
}
/** The show's plan, or null when it takes longer than the card may wait. @param {any} showId */
function upNextStatus(showId){
  return Promise.race([bingeShow(showId).catch(()=>null),
    new Promise(resolve=>setTimeout(()=>resolve(null),UP_NEXT_PLAN_WAIT_MS))]);
}
/** @param {any} page @param {() => boolean} continuation @param {any} [after] the episode just watched */
function openUpNext(page,continuation,after=null){
  closeUpNext(false);
  const host=document.getElementById("player");
  if(!host)return;
  const el=document.createElement("section");
  el.className="upnext";el.id="upnext";
  el.setAttribute("role","dialog");el.setAttribute("aria-modal","false");
  el.setAttribute("aria-labelledby","upnext-kicker upnext-title");el.setAttribute("aria-describedby","upnext-line");
  host.appendChild(el);
  const showId=upNextShowId(page)??(after?after.showId:null);
  const status=showId!=null?bingeCached(showId):null, library=page.missing?null:page;
  const card={el,page:upNextPlace(status,after,library,page)||page,library,after,continuation,showId,status,
    countdown:null,error:"",ticks:0,timer:0,busy:false,state:""};
  UP_NEXT=card;
  upNextRender(card,true);
  if(showId!=null)upNextRefresh(card,false);
  card.timer=setInterval(()=>upNextTick(card),1000);
}
/**
 * Paint the card. The countdown starts the first time the card is Ready
 * with autoplay on, and is held in every other state.
 * @param {any} card @param {boolean} [focus] move focus to the primary action
 */
function upNextRender(card,focus=false){
  if(UP_NEXT!==card)return;
  const view=upNextView(card);
  if(view.state==="ready"&&card.countdown==null&&autoNextOn())card.countdown=UP_NEXT_COUNTDOWN_SEC;
  if(view.state!=="ready")card.countdown=null;
  const focused=document.activeElement instanceof HTMLElement&&card.el.contains(document.activeElement)
    ? document.activeElement.getAttribute("data-upnext-action"):null;
  const html=upNextHtml(card,view);
  if(typeof bingeMorph==="function")bingeMorph(card.el,html);else card.el.innerHTML=html;
  const changed=card.state!==view.state;
  card.state=view.state;
  upNextFit(card);
  // Focus goes into the card when it opens or its state changes under the
  // viewer's focus; a countdown tick or a poll keeps the focused button.
  const keep=focused?/** @type {HTMLElement|null} */(card.el.querySelector(`[data-upnext-action="${focused}"]`)):null;
  if(focus||(changed&&focused&&!keep)){
    const first=/** @type {HTMLElement|null} */(card.el.querySelector(".upnext-actions button"));
    if(first)first.focus({preventScroll:true});
  }else if(focused&&keep&&document.activeElement!==keep)keep.focus({preventScroll:true});
}
/**
 * A player smaller than the full screen (watch-and-browse, a phone) has no
 * room above its control bar: the card then covers the picture's lower edge
 * instead, compact, so its actions stay inside the player and on screen.
 * Re-measured every second, since the player can change size under the card.
 * @param {any} card
 */
function upNextFit(card){
  const host=card.el&&card.el.parentElement;
  if(!host||!card.el.classList||typeof host.getBoundingClientRect!=="function")return;
  const height=host.getBoundingClientRect().height;
  card.el.classList.toggle("is-compact",height>0&&height<UP_NEXT_COMPACT_PX);
}
/** One second of the card's life. @param {any} card */
function upNextTick(card){
  if(UP_NEXT!==card)return;
  if(!card.continuation()){ closeUpNext(false); return; }
  upNextFit(card);
  card.ticks++;
  if(card.ticks%UP_NEXT_POLL_SEC===0&&!document.hidden)upNextRefresh(card,true);
  if(card.countdown==null||card.busy)return;
  if(!autoNextOn()){ card.countdown=null; upNextRender(card); return; }
  card.countdown--;
  if(card.countdown<=0){ upNextGo(card); return; }
  upNextRender(card);
}
/**
 * Re-read the plan and the episode. A failed read keeps what is shown.
 * @param {any} card @param {boolean} force
 */
async function upNextRefresh(card,force){
  try{
    const reads=[card.showId!=null?bingeShow(card.showId,{force}):Promise.resolve(null)];
    if(force)reads.push(upNextRead(card).catch(()=>null));
    const shown=card.page;
    const [status,page]=await Promise.all(reads);
    if(UP_NEXT!==card)return;
    if(status)card.status=status;
    // A Skip may have moved the card on while this was reading.
    if(card.page===shown){
      if(page&&(shown.missing||page.id===shown.id))card.library=page;
      if(force&&shown.missing&&bingeOnDisk(bingeEpisodeState(card.status,shown.item.season_number,shown.item.episode_number)))
        shown.landed=(shown.landed||0)+1;
      const place=upNextPlace(card.status,card.after,card.library,shown);
      // Nothing is coming after all: the episode ends as it would have.
      if(!place&&card.status){ closeUpNext(true); return; }
      card.page=place||shown;
    }
    upNextRender(card);
  }catch(error){ /* the card stays as it was */ }
}
/**
 * The library's next episode, read again. One only the plan knows is looked
 * for from the episode just watched, since its item is new when it lands.
 * @param {any} card
 */
async function upNextRead(card){
  if(card.page.missing){
    const preparation=beginPlaybackPreparation(card.continuation);
    try{ return await resolveNextEpisodePage(card.after.itemId,preparation); }
    finally{ preparation.finish(); }
  }
  const id=card.page.id;
  return itemPageModel(id,await api(`/items/${encodeURIComponent(id)}`),await libsCached());
}
/** Play the card's episode, as autoplay does. @param {any} card */
async function upNextGo(card){
  if(UP_NEXT!==card||!card.continuation())return;
  const page=card.page;
  closeUpNext(false);
  await openNextEpisodePage(page);
}
/**
 * Every card button lands here.
 * @param {string} action
 */
async function upNextAct(action){
  const card=UP_NEXT;
  if(!card)return;
  if(action==="play")return upNextGo(card);
  if(action==="cancel"||action==="close")return closeUpNext(true);
  if(action==="skip")return upNextSkip(card);
}
/**
 * Skip this episode for the plan, then move the card to the one after it.
 * @param {any} card
 */
async function upNextSkip(card){
  if(card.busy)return;
  card.busy=true;card.error="";
  const skipped=card.page;
  try{
    await api(`/binge/episodes/${encodeURIComponent(skipped.id)}/skip`,{method:"POST",body:{}});
    if(card.showId!=null)card.status=await bingeShow(card.showId,{force:true})||card.status;
    const preparation=beginPlaybackPreparation(card.continuation);
    let next=null;
    try{ next=await resolveNextEpisodePage(skipped.id,preparation); }
    finally{ preparation.finish(); }
    if(UP_NEXT!==card)return;
    const facts=upNextFacts(skipped);
    card.after={itemId:skipped.id,season:facts.season,episode:facts.episode,showId:card.showId};
    card.library=next;
    const place=upNextPlace(card.status,card.after,next);
    if(!place){ closeUpNext(true); return; }
    card.page=place;card.countdown=null;card.state="";
    upNextRender(card,true);
  }catch(error){
    if(UP_NEXT!==card||(error&&error.status===401))return;
    const plan=bingeErrorPlan(error,"skip");
    if(plan.mode==="toast")toast(plan.text);else card.error=plan.text;
    upNextRender(card);
  }finally{ card.busy=false; }
}
/**
 * Take the card down. With `returnFocus`, focus goes back to the player's
 * transport, which is what the viewer was on before the episode ended.
 * @param {boolean} returnFocus
 */
function closeUpNext(returnFocus){
  const card=UP_NEXT;
  if(!card)return;
  UP_NEXT=null;
  clearInterval(card.timer);
  const hadFocus=card.el.contains(document.activeElement);
  card.el.remove();
  if(returnFocus||hadFocus){
    const target=/** @type {HTMLElement|null} */(document.getElementById("pbplay")||document.getElementById("pbclose"));
    if(target)target.focus({preventScroll:true});
  }
}
/** Warm the next episode's binge read while the current one ends. @param {any} page */
function upNextWarm(page){
  const showId=page?upNextShowId(page):null;
  if(showId!=null)bingeShow(showId).catch(()=>null);
}
