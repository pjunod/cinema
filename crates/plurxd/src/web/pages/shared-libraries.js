"use strict";
// Shared catalogue routes never enter the local numeric item/library router.
function sharedCatalogueId(value){
  if(typeof value!=="string"||! /^(?:0|[1-9][0-9]{0,18})$/.test(value)
    ||value.length===19&&value>"9223372036854775807") throw new TypeError("Invalid shared identity");
  return value;
}
function sharedCatalogueUuid(value){
  if(typeof value!=="string"||!PLAYBACK_FILE_UUID.test(value)
    ||value==="00000000-0000-0000-0000-000000000000") throw new TypeError("Invalid shared identity");
  return value;
}
function sharedCatalogueLibraryReference(value){
  if(!value||typeof value!=="object") throw new TypeError("Invalid shared reference");
  return Object.freeze({import_id:sharedCatalogueUuid(value.import_id),server_id:sharedCatalogueUuid(value.server_id),
    catalogue_epoch:sharedCatalogueUuid(value.catalogue_epoch),library_id:sharedCatalogueId(value.library_id)});
}
function sharedCatalogueReference(value){
  return Object.freeze({...sharedCatalogueLibraryReference(value),item_id:sharedCatalogueId(value.item_id)});
}
function sharedCatalogueGroupKey(value){
  return JSON.stringify([sharedCatalogueUuid(value.import_id),sharedCatalogueUuid(value.server_id),sharedCatalogueUuid(value.catalogue_epoch)]);
}
function sharedCatalogueHref(value,kind="item"){
  if(!["item","library"].includes(kind)) throw new TypeError("Invalid shared route");
  const ref=sharedCatalogueLibraryReference(value);
  return `#/shared/${kind}/${ref.import_id}/${ref.server_id}/${ref.catalogue_epoch}/${ref.library_id}`+(kind==="item"?`/${sharedCatalogueId(value.item_id)}`:"");
}
/** @returns {{kind:"index"}|{kind:"library",q:string,sort:string,show:string,reference:ReturnType<typeof sharedCatalogueLibraryReference>}|{kind:"item",q:string,sort:string,show:string,reference:ReturnType<typeof sharedCatalogueReference>}} */
function sharedCatalogueRoute(hash){
  const parts=hash.split("?");if(parts.length>2) throw new TypeError("Invalid shared route");
  const params=new URLSearchParams(parts[1]||"");
  if(Array.from(params.keys()).some(key=>!["q","sort","show"].includes(key))||["q","sort","show"].some(k=>params.getAll(k).length>1)) throw new TypeError("Invalid shared query");
  const q=params.get("q")||"",sort=params.get("sort")||"title",show=params.get("show")||"all";
  if(!["title","added","year","resolution"].includes(sort)||!["all","unwatched","inprogress","watched"].includes(show)) throw new TypeError("Invalid shared query");
  if(q.length>512||/[\u0000-\u001f\u007f]/.test(q)) throw new TypeError("Invalid shared query");
  hash=parts[0];
  const filtered=!!q||sort!=="title"||show!=="all";
  if(hash==="#/libraries"||hash==="#/shared"){if(filtered) throw new TypeError("Invalid shared query");return {kind:"index"};}
  const match=/^#\/shared\/(item|library)\/([^/]+)\/([^/]+)\/([^/]+)\/([^/]+)(?:\/([^/]+))?$/.exec(hash);
  if(!match||match[1]==="item"&&!match[6]||match[1]==="library"&&match[6]) throw new TypeError("Invalid shared route");
  if(match[1]==="item"&&filtered) throw new TypeError("Invalid shared query");
  const library=sharedCatalogueLibraryReference({import_id:match[2],server_id:match[3],catalogue_epoch:match[4],library_id:match[5]});
  if(match[1]==="item") return {kind:"item",q,sort,show,reference:sharedCatalogueReference({...library,item_id:match[6]})};
  return {kind:"library",q,sort,show,reference:library};
}
function sharedCatalogueCurrent(capture){
  return capture.generation===PAGE_RENDER_GENERATION&&capture.auth===AUTH_GENERATION&&capture.token===TOKEN&&capture.origin===API&&capture.route===location.hash;
}
async function sharedCatalogueRead(path,capture,reuseLibraryLabels=false){return SHARED_ARTWORK.metadata(path,capture,reuseLibraryLabels);}
// A shared title in the local card format (core/cards.js card()): the same
// poster, resolution badge, watched mark and progress bar, plus one source
// label. The link is the shared route; no Source number enters the router.
function sharedCatalogueItemHtml(item,expected,capture=null,sourceName="",history=undefined){
  if(!item||item.source!=="shared") throw new TypeError("Invalid shared item");
  const ref=sharedCatalogueReference(item.reference);
  if(sharedCatalogueGroupKey(ref)!==sharedCatalogueGroupKey(expected)
    ||expected.library_id&&ref.library_id!==expected.library_id) throw new TypeError("Shared source changed");
  if(typeof item.title!=="string"||item.title.length>16384) throw new TypeError("Invalid shared item");
  const art=SHARED_ARTWORK.markup(item,expected,capture);
  const height=Number.isSafeInteger(item.resolution)&&item.resolution>0&&item.resolution<=65535?item.resolution:0;
  const res=height?`<span class="resbadge resgrad ${resClass(height)}">${esc(resLabel(0,height))}</span>`:"";
  const given=history===undefined?item.watch:history,watch=given&&typeof given==="object"?given:null,pct=watch?progressPct(watch):0;
  const watched=watch?.watched===true?'<span class="badge">✓</span>':"",prog=!watched&&pct>0&&pct<100?`<div class="prog"><i style="width:${pct}%"></i></div>`:"";
  const ep=item.kind==="episode"?`S${item.season_number||0}E${item.episode_number||0}`:"";
  const sub=item.kind==="episode"?ep:item.year?String(item.year):item.kind==="show"?"Series":"";
  const kind=["movie","show","season","episode"].includes(item.kind)?item.kind:"item";
  return `<a class="poster k-${kind}${!watched&&!prog?" unw":""}" href="${esc(sharedCatalogueHref(ref))}" title="${esc(item.title)}"><div class="artbox"><div class="art">${art||'<span class="shared-art-placeholder" aria-hidden="true">◇</span>'}</div>${watched}</div><div class="meta"><div class="t">${esc(item.title)}</div><div class="s"><span class="stxt">${esc(sub)}</span>${res}</div>${sourceName?`<div class="shared-card-source" title="${esc(sourceName)}">${esc(sourceName)}</div>`:""}</div>${prog}</a>`;
}
function sharedCatalogueSourcePill(name){return `<span class="pill acc sx-src">${esc(name)}</span>`;}
// Why a shared source cannot be read, in words that fit every kind of
// source (REQ-PLEX-4): the server's closed, neutral `reason` when it gives
// one, otherwise unreachable. Only an unreachable source comes back by
// itself; the others need its owner or an administrator.
const SHARED_SOURCE_REASONS=Object.freeze({
  source_unreachable:{title:"isn’t reachable right now.",library:"This library comes back by itself when it reconnects.",item:"This comes back by itself when it reconnects.",admin:'Admins can check the connection in <a href="#/settings/sharing">Settings → Sharing</a>.'},
  source_credentials_rejected:{title:"no longer accepts Cinema’s sign-in.",library:"An administrator needs to reconnect it.",item:"An administrator needs to reconnect it.",admin:'Admins can refresh it in <a href="#/settings/account">Settings → Account</a>, where it was imported.'},
  source_access_refused:{title:"refused access to this library.",library:"Its owner may have changed what is shared.",item:"Its owner may have changed what is shared.",admin:'Admins can check what it shares in <a href="#/settings/sharing">Settings → Sharing</a>.'},
  source_protocol:{title:"answered in a way Cinema does not understand.",library:"Try again later.",item:"Try again later.",admin:'Admins can check the connection in <a href="#/settings/sharing">Settings → Sharing</a>.'}});
function sharedCatalogueUnreachableHtml(name,admin,library=true,reason=null){
  const why=SHARED_SOURCE_REASONS[typeof reason==="string"&&Object.hasOwn(SHARED_SOURCE_REASONS,reason)?reason:"source_unreachable"];
  return `<div class="empty" role="status"><strong>${esc(name)} ${why.title}</strong><br>${library?why.library:why.item} <button class="ghost sm" onclick="render()">Try again</button>${admin?`<br><span class="hint">${why.admin}</span>`:""}</div>`;
}
// A Plex server shared with the administrator who imported it is read and
// played with each viewer's own linked Plex account (T4c): Plex's own share
// decides what they see, and nobody is shown the importer's view. The
// viewer's library row says `account_link_required` before anything is
// read; a read refused with one of these codes says why after. Closed
// sentences, never the server's prose; linking is in Settings → Account.
const SHARED_ACCOUNT_REFUSALS=Object.freeze({
  sharing_plex_viewer_link_required:{text:"To watch from this Plex server, link a Plex account it is shared with.",link:"Link Plex account"},
  sharing_plex_viewer_relink_required:{text:"Plex no longer accepts your linked Plex account. Link it again to watch from this Plex server.",link:"Link it again"},
  sharing_plex_viewer_token_rejected:{text:"This Plex server refused your Plex account. Try again later, or ask the server's owner to check your access.",link:null},
  sharing_plex_account_unavailable:{text:"Plex could not confirm your linked Plex account right now. Try again shortly.",link:null}});
const SHARED_ACCOUNT_LINK_REQUIRED="account_link_required";
function sharedCatalogueAccountHtml(name,code){
  const why=SHARED_ACCOUNT_REFUSALS[Object.hasOwn(SHARED_ACCOUNT_REFUSALS,code)?code:"sharing_plex_viewer_link_required"];
  const action=why.link?`<a class="ghost sm" href="#/settings/account" data-shared-plex-link="1">${why.link}</a>`:'<button class="ghost sm" onclick="render()">Try again</button>';
  return `<div class="empty" role="status"><strong>${esc(name)} plays with your own Plex account.</strong><br>${why.text} ${action}</div>`;
}
// A failed catalogue read: the viewer's own Plex account when that is why,
// otherwise the source's closed reason.
function sharedCatalogueFailureHtml(name,admin,library,error){
  return typeof error?.code==="string"&&Object.hasOwn(SHARED_ACCOUNT_REFUSALS,error.code)
    ?sharedCatalogueAccountHtml(name,error.code)
    :sharedCatalogueUnreachableHtml(name,admin,library,error?.reason);
}
// A Play that failed: a typed refusal is its own sentence (the closed map in
// core/shared-decision.js); an unreachable or unexplained one says the source
// is away, in words that fit every kind of source.
function sharedCataloguePlayFailureHtml(source,error){
  const reason=typeof error?.reason==="string"?error.reason:null;
  const away=!error?.code||((error.code==="sharing_source_unavailable"||error.code==="sharing_decision_unavailable")&&(!reason||reason==="source_unreachable"));
  const head=away?`<strong>${esc(source)} isn’t reachable right now.</strong> This can’t play until it reconnects. `:"";
  return `<div class="sx-note bad" role="status">${head}<button class="ghost sm" onclick="render()">Try again</button><span class="hint">${esc(error?.message||"")}</span></div>`;
}
function sharedCatalogueError(error){return `<div class="empty" role="status">Shared source unavailable. ${esc(error.message||"Try again.")} <button class="ghost sm" onclick="render()">Retry</button></div>`;}
function sharedCatalogueSourceName(group){return typeof group.source_name==="string"&&group.source_name.trim()?group.source_name:"Shared source";}
function sharedCatalogueFileHtml(file,index,many,launch){
  const video=[file.video_codec&&codecLabel(file.video_codec),file.width&&file.height?`${file.width}×${file.height}`:"",file.hdr_format||hdrLabel(file.hdr),file.bit_depth?`${file.bit_depth}-bit`:"",fmtMbps(file.bitrate)].filter(Boolean).join(" · ");
  const facts=[file.container&&file.container.toUpperCase(),fmtSize(Number(file.size)),file.duration_ms?fmtDur(file.duration_ms):""].filter(Boolean).join(" · ");
  const audio=(file.audio_streams||[]).map(a=>`<span class="trk">${esc(audioFactLabel(a))}</span>`).join("");
  const subs=(file.subtitle_streams||[]).map(s=>`<span class="trk">${esc(subFactLabel(s))}</span>`).join("");
  const title=[file.height?resLabel(file.width,file.height):"",file.video_codec?codecLabel(file.video_codec):"",file.hdr_format||hdrLabel(file.hdr)].filter(Boolean).join(" · ")||`Version ${index+1}`;
  return `<section class="version shared-version"><div class="vh"><h3 class="vt" style="margin:0">${esc(title)}</h3>${many?`<button class="ghost sm" data-shared-play="${index}"${launch?"":" disabled"}>Play this version</button>`:""}</div><dl class="specs"><dt>Video</dt><dd>${esc(video||"—")}</dd><dt>Audio</dt><dd><div class="trks">${audio||"None"}</div></dd><dt>Subtitles</dt><dd><div class="trks">${subs||"None"}</div></dd><dt>File</dt><dd>${esc(facts||"—")}</dd></dl></section>`;
}
// The local item page: poster, facts, one large Play or Resume, then the
// file details. Edit, artwork refresh and file management are not offered:
// the title belongs to its source.
function sharedCatalogueDetailHtml(detail,ref,capture,trail=null){
  const item=detail.item,launch=detail.delivery_status==="available",watch=detail.watch||{};
  const presentation=item.presentation||{},first=detail.files[0],runtime=presentation.runtime_ms||detail.files.find(f=>f.duration_ms)?.duration_ms;
  const source=trail?.source||"";
  const chips=[item.year,item.kind==="episode"&&item.season_number!=null?`Season ${item.season_number}`:"",item.episode_number!=null?`Episode ${item.episode_number}`:"",runtime?fmtDur(runtime):"",...(item.genres||[])].filter(v=>v!==null&&v!==undefined&&v!=="");
  const ratings=ratingsHtml(presentation.ratings);
  const poster=SHARED_ARTWORK.markup(item,ref,capture),backdrop=SHARED_ARTWORK.markup(item,ref,capture,true);
  const playable=(item.kind==="movie"||item.kind==="episode")&&first;
  const position=Number.isSafeInteger(watch.position_ms)?watch.position_ms:0,duration=first?.duration_ms||runtime||0;
  const resume=playable&&!watch.watched&&position>3000&&(!duration||position<duration-3000);
  const left=resume&&duration?duration-position:duration,ends=left?endsAt(left):"";
  const watchable=item.kind==="movie"||item.kind==="episode";
  const acts=playable||watchable?`<div class="actions">${playable?`<button class="btnplay" data-shared-play="0"${launch?"":" disabled"}>▶ ${resume?`Resume · ${esc(fmtDur(position))}`:"Play"}</button>`:""}${playable&&resume?`<button class="ghost" data-shared-play="0" data-shared-start="1"${launch?"":" disabled"}>Start over</button>`:""}${watchable?`<button class="ghost" data-shared-watched="${watch.watched?0:1}">${watch.watched?"Mark unwatched":"Mark watched"}</button>`:""}</div>${playable&&launch&&left?`<div class="playinfo">${resume?fmtDur(left)+" left":fmtDur(left)}${ends?" · ends ~"+ends:""}</div>`:""}`:"";
  const note=!launch&&playable?'<div class="sx-note" role="status">Playback is not available for this shared item yet.</div>':"";
  const crumbs=trail?pageHead(trail.crumbs):`<p class="crumbs"><a href="${esc(sharedCatalogueHref(ref,"library"))}">Library</a></p>`;
  const badges=first?specBadges(first):"";
  return `<div class="hero shared-detail">${backdrop?`<div class="shared-backdrop" aria-hidden="true">${backdrop}</div>`:""}<div class="dwrap"><div class="poster shared-detail-poster"><div class="art">${poster||'<span class="shared-art-placeholder" aria-hidden="true">◇</span>'}</div></div><div class="dhead">${crumbs}<h1>${esc(item.title||"")}</h1><div class="chips">${chips.map(v=>`<span>${esc(String(v))}</span>`).join("")}${source?sharedCatalogueSourcePill("Shared by "+source):""}</div>${badges?`<div class="vbadges" style="margin-top:10px">${badges}</div>`:""}${presentation.air_date?`<p class="muted">Released ${esc(presentation.air_date)}</p>`:""}${ratings?`<div class="shared-ratings" aria-label="Ratings">${ratings}</div>`:""}${item.overview?`<p class="overview">${esc(item.overview)}</p>`:""}${acts}${note}<div id="shared-play-note"></div>${detail.files.map((file,index)=>{
    sharedCatalogueId(file.file_id);
    const fileRef=sharedCatalogueReference(file.reference?.item);
    if(JSON.stringify(fileRef)!==JSON.stringify(ref)||file.reference.file_id!==file.file_id) throw new Error("Shared file changed");
    return sharedCatalogueFileHtml(file,index,detail.files.length>1,launch);
  }).join("")}</div></div></div>${["show","season"].includes(item.kind)?`<h2 class="section">${item.kind==="show"?"Seasons":"Episodes"}</h2>`:""}<div id="shared-children" class="grid shared-grid"></div>`;
}
const SHARED_SORTS=Object.freeze([["title","Title (A–Z)"],["added","Recently added"],["year","Year"],["resolution","Resolution"]]);
const SHARED_SHOWS=Object.freeze([["all","Everything"],["unwatched","Unwatched"],["inprogress","In progress"],["watched","Watched"]]);
function sharedCatalogueLibbarHtml(parsed,sorts,watchable=true){
  const sortSelect=sorts.length>1?`<span class="lbl">Sort</span><select id="shared-sort" aria-label="Sort">${SHARED_SORTS.filter(([v])=>sorts.includes(v)).map(([v,l])=>`<option value="${v}"${parsed.sort===v?" selected":""}>${l}</option>`).join("")}</select>`:"";
  return `<div class="libbar"><form class="row" id="shared-search" role="search">${sortSelect}${watchable?`<span class="lbl"${sortSelect?' style="margin-left:8px"':""}>Show</span><select id="shared-show" aria-label="Watch status">${SHARED_SHOWS.map(([v,l])=>`<option value="${v}"${parsed.show===v?" selected":""}>${l}</option>`).join("")}</select>`:""}<input class="sx-libsearch" id="shared-query" name="q" type="search" maxlength="512" placeholder="Search this library…" aria-label="Search this library" value="${esc(parsed.q)}"></form><span class="muted" id="libcount" style="font-size:13px"></span></div>`;
}
async function viewSharedCatalogue(generation=++PAGE_RENDER_GENERATION){
  const capture={generation,auth:AUTH_GENERATION,token:TOKEN,origin:API,route:location.hash};
  const parsed=sharedCatalogueRoute(capture.route);
  const admin=typeof ME!=="undefined"&&!!ME?.is_admin;
  layoutChrome("libraries",`<div id="shared-catalogue"><div class="empty">Loading…</div></div>`);
  setPagePhase(capture.route,generation,"shell");
  const paint=html=>{if(!sharedCatalogueCurrent(capture)) return false;const el=document.getElementById("shared-catalogue");if(!el) return false;el.innerHTML=html;SHARED_ARTWORK.hydrate(el);setPagePhase(capture.route,generation,"content");return true;};
  if(parsed.kind==="index"){
    await librariesIndex(capture,paint,admin);
    if(sharedCatalogueCurrent(capture)) setPagePhase(capture.route,generation,"settled");
    return;
  }
  try{
    const groups=await sharedCatalogueAssigned(capture);
    const ref=parsed.reference,group=groups.get(sharedCatalogueGroupKey(ref));
    if(!group||!group.assigned.has(ref.library_id)) throw new Error("This shared library is not assigned to you.");
    const source=sharedCatalogueSourceName(group),base=`/shared/imports/${ref.import_id}`;
    // A shared Plex server and no Plex account of the viewer's that it is
    // shared with: nothing is read, the viewer is asked to link one.
    if(group.availability===SHARED_ACCOUNT_LINK_REQUIRED){
      paint(pageHead([{href:"#/",label:"Home"},{href:"#/libraries",label:"Libraries"},{label:"Library"}],"")+`<h2 class="phtitle">${esc(source)}${sharedCatalogueSourcePill(source)}</h2>`+sharedCatalogueAccountHtml(source,"sharing_plex_viewer_link_required"));
      if(sharedCatalogueCurrent(capture)) setPagePhase(capture.route,generation,"settled");return;
    }
    // Watch history is kept per episode, so Show applies to movie libraries.
    let libraryName="Shared library",watchable=true;
    try{const reply=await sharedCatalogueRead(`${base}/libraries`,capture,true);if(sharedCatalogueGroupKey(reply)!==sharedCatalogueGroupKey(ref)||!Array.isArray(reply.libraries)||reply.libraries.length>64)throw new Error("Shared source changed");const lib=reply.libraries.find(l=>l.library_id===ref.library_id);if(typeof lib?.name==="string"&&lib.name)libraryName=lib.name;watchable=lib?.kind!=="shows";}
    catch(error){
      // The source is away: keep the page in place with the standard empty box.
      paint(pageHead([{href:"#/",label:"Home"},{href:"#/libraries",label:"Libraries"},{label:"Library"}],"")+`<h2 class="phtitle">${esc(source)}${sharedCatalogueSourcePill(source)}</h2>`+sharedCatalogueFailureHtml(source,admin,true,error));
      if(sharedCatalogueCurrent(capture)) setPagePhase(capture.route,generation,"settled");return;
    }
    const libHref=sharedCatalogueHref(ref,"library"),crumbs=[{href:"#/",label:"Home"},{href:"#/libraries",label:"Libraries"},{href:libHref,label:libraryName}];
    if(parsed.kind==="item") await sharedCatalogueItemPage(parsed,ref,base,capture,paint,{source,crumbs,admin});
    else{
      const head=pageHead([...crumbs.slice(0,2),{href:"",label:libraryName}],"")+`<h2 class="phtitle">${esc(libraryName)}${sharedCatalogueSourcePill(source)}</h2>`;
      paint(`${head}<div id="shared-libbar">${sharedCatalogueLibbarHtml(parsed,["title"],watchable)}</div><div id="libbody"><div id="shared-items" class="grid shared-grid"></div></div>`);
      sharedCatalogueWireLibbar(parsed,ref,capture);
      await sharedCatalogueLoadPage(`${base}/libraries/${ref.library_id}/items`,ref,capture,"shared-items",{q:parsed.q,sort:parsed.sort,show:watchable?parsed.show:"all"},page=>{
        if(Array.isArray(page.sorts)&&page.sorts.length>1){const bar=document.getElementById("shared-libbar");if(bar&&!document.getElementById("shared-sort")){bar.innerHTML=sharedCatalogueLibbarHtml(parsed,page.sorts.filter(s=>SHARED_SORTS.some(([v])=>v===s)),watchable);sharedCatalogueWireLibbar(parsed,ref,capture);}}
        const count=document.getElementById("libcount");if(count&&Number.isSafeInteger(page.total))count.textContent=`${page.total.toLocaleString()} ${page.total===1?"item":"items"}`;
      },error=>paint(`${head}${sharedCatalogueFailureHtml(source,admin,true,error)}`));
    }
  }catch(error){paint(sharedCatalogueError(error));}
  if(sharedCatalogueCurrent(capture)) setPagePhase(capture.route,generation,"settled");
}
function sharedCatalogueWireLibbar(parsed,ref,capture){
  const form=/** @type {HTMLFormElement|null} */(document.getElementById("shared-search"));if(!form)return;
  const go=()=>{if(!sharedCatalogueCurrent(capture))return;
    const q=String((/** @type {HTMLInputElement|null} */(document.getElementById("shared-query")))?.value||""),sort=(/** @type {HTMLSelectElement|null} */(document.getElementById("shared-sort")))?.value||parsed.sort,show=(/** @type {HTMLSelectElement|null} */(document.getElementById("shared-show")))?.value||parsed.show;
    const params=new URLSearchParams();if(q)params.set("q",q);if(sort!=="title")params.set("sort",sort);if(show!=="all")params.set("show",show);
    const href=sharedCatalogueHref(ref,"library")+(params.toString()?"?"+params.toString():"");
    if(location.hash===href) void render();else location.hash=href;};
  form.onsubmit=event=>{event.preventDefault();go();};
  for(const id of ["shared-sort","shared-show"]){const el=document.getElementById(id);if(el)el.onchange=go;}
}
// The viewer's assigned shared libraries, grouped by the share they come from.
async function sharedCatalogueAssigned(capture){
  const assigned=await sharedCatalogueRead("/shared/libraries",capture);
  if(!Array.isArray(assigned.libraries)||assigned.libraries.length>2048) throw new Error("Shared assignments unavailable");
  const groups=new Map();
  for(const row of assigned.libraries){const key=sharedCatalogueGroupKey(row);sharedCatalogueId(row.library_id);
    if(!groups.has(key)) groups.set(key,{...row,assigned:new Set()});groups.get(key).assigned.add(row.library_id);if(groups.get(key).assigned.size>64) throw new Error("Shared assignments unavailable");}
  if(groups.size>32) throw new Error("Shared assignments unavailable");
  return groups;
}
// One share's library labels, limited to the libraries assigned to the viewer.
async function sharedCatalogueGroupLibraries(group,capture){
  const reply=await sharedCatalogueRead(`/shared/imports/${group.import_id}/libraries`,capture);
  if(sharedCatalogueGroupKey(reply)!==sharedCatalogueGroupKey(group)||!Array.isArray(reply.libraries)||reply.libraries.length>64) throw new Error("Shared source changed");
  return reply.libraries.filter(lib=>group.assigned.has(sharedCatalogueId(lib.library_id)));
}
// Runs `work` over `entries`, four at a time, until the page is left. One
// entry's failure never stops the others: its own caller has already drawn
// whatever it has to say about it, or draws nothing.
async function sharedCatalogueEach(entries,capture,work){
  let next=0;
  await Promise.all(Array.from({length:Math.min(4,entries.length)},async()=>{
    while(next<entries.length&&sharedCatalogueCurrent(capture)){const index=next++;try{await work(entries[index],index);}catch(_){/* see above */}}
  }));
}
// The shared libraries Home shows: a Row's name and first page, a Shortcut's
// name, link and the newest titles its tile pictures. `found(key,library)` is called as each becomes known; a Row
// whose Source does not answer is never reported, so nothing stale is drawn.
async function sharedCatalogueHome(home,capture,found){
  const imports=new Map();
  for(const entry of [...(home.layout||[]),...(home.shortcuts||[])]){
    if(entry.kind!=="shared_library") continue;
    if(!imports.has(entry.import_id)) imports.set(entry.import_id,[]);
    imports.get(entry.import_id).push(entry);
  }
  const groups=Array.from((await sharedCatalogueAssigned(capture)).values());
  await sharedCatalogueEach(Array.from(imports),capture,async([importId,entries])=>{
    const group=groups.find(g=>g.import_id===importId);if(!group) return;
    const wanted=entries.filter(e=>group.assigned.has(e.library_id)).map(entry=>({entry,row:(home.layout||[]).includes(entry),
      ref:{import_id:group.import_id,server_id:group.server_id,catalogue_epoch:group.catalogue_epoch,library_id:entry.library_id}}));
    // A tile can be opened before the Source has said what the library is called.
    for(const w of wanted) if(!w.row) found(w.entry.key,{ref:w.ref,name:""});
    // A server that waits for the viewer to link a Plex account is not read:
    // its tile opens the page that says so, and its rows are left out.
    if(group.availability===SHARED_ACCOUNT_LINK_REQUIRED) return;
    const names=new Map((await sharedCatalogueGroupLibraries(group,capture)).map(lib=>[lib.library_id,typeof lib.name==="string"?lib.name:""]));
    // The receiver admits one catalogue read per import at a time.
    for(const w of wanted){
      const name=names.get(w.entry.library_id)||"";
      if(!w.row) found(w.entry.key,{ref:w.ref,name});
      if(!sharedCatalogueCurrent(capture)) return;
      // A row's first page; a tile is drawn from the same newest titles.
      const limit=12;
      try{
        const page=await sharedCatalogueRead(`/shared/imports/${importId}/libraries/${w.ref.library_id}/items?limit=${limit}`,capture);
        if(Array.isArray(page.items)&&page.items.length)
          found(w.entry.key,{ref:w.ref,name,items:page.items.slice(0,limit),total:Number.isSafeInteger(page.total)?page.total:null});
      }catch(_){/* That Source is away: its row waits, and its tile stays plain, until it answers. */}
    }
  });
}
// The names of the shared libraries Customize Home lists, by layout key.
async function sharedCatalogueNames(importIds,capture,found){
  const groups=Array.from((await sharedCatalogueAssigned(capture)).values());
  await sharedCatalogueEach(importIds,capture,async importId=>{
    // A server that waits for the viewer to link a Plex account is not read.
    const group=groups.find(g=>g.import_id===importId);if(!group||group.availability===SHARED_ACCOUNT_LINK_REQUIRED) return;
    for(const lib of await sharedCatalogueGroupLibraries(group,capture))
      if(typeof lib.name==="string"&&lib.name) found(`shared:${importId}:${sharedCatalogueId(lib.library_id)}`,lib.name);
  });
}
// #/libraries: what is on this server, then what is shared with the viewer.
function librariesLocalHtml(previews,admin){
  if(!previews.length) return `<div class="empty">No libraries yet.${admin?' Add one in <a href="#/settings/libraries">Settings</a>.':""}</div>`;
  return `<div class="library-cards">${previews.map(({library,total})=>`<a class="card library-card" href="#/library/${Number(library.id)}"><strong>${esc(library.name)}</strong><span class="muted">${esc(libCategory(library).name)}${total==null?"":` · ${esc(Number(total).toLocaleString())} ${Number(total)===1?"title":"titles"}`}</span></a>`).join("")}</div>`;
}
async function librariesIndex(capture,paint,admin){
  if(!paint('<div class="pagehead"><h2 class="phtitle" style="margin-top:0">Libraries</h2></div><h3 class="libraries-part">On this server</h3><div id="libraries-local"><div class="empty">Loading…</div></div><div id="libraries-shared"></div>'))return;
  const into=(id,html)=>{if(!sharedCatalogueCurrent(capture)) return false;const el=document.getElementById(id);if(!el) return false;el.innerHTML=html;SHARED_ARTWORK.hydrate(el);return true;};
  const local=async()=>{
    try{const batch=await api("/home/previews");into("libraries-local",librariesLocalHtml(batch.libraries||[],admin));}
    catch(error){into("libraries-local",`<div class="empty" role="status">Libraries on this server are unavailable right now. <button class="ghost sm" onclick="render()">Retry</button></div>`);}
  };
  const shared=async()=>{
    if(!featureVisible("shared")) return;
    try{await sharedCatalogueIndex(await sharedCatalogueAssigned(capture),capture,html=>into("libraries-shared",html),admin);}
    catch(error){into("libraries-shared",sharedCatalogueError(error));}
  };
  await Promise.all([local(),shared()]);
}
// Shared with you, in Home's format: one section per library with its first
// row of titles, a source label and "view all". An unreachable Cinema keeps
// its sections with the standard empty box, so nothing silently disappears.
async function sharedCatalogueIndex(groups,capture,paint,admin){
  const entries=Array.from(groups.values()).sort((a,b)=>sharedCatalogueSourceName(a).localeCompare(sharedCatalogueSourceName(b),undefined,{numeric:true,sensitivity:"base"})||a.import_id.localeCompare(b.import_id));
  if(!entries.length) return;
  const head='<h3 class="libraries-part">Shared with you</h3>';
  if(!paint(head+`<section id="shared-continue-section" hidden><h2 class="section">Continue watching</h2><div class="railbox"><button class="railarrow l" aria-label="Scroll shared titles left" onclick="railScroll(this,-1)">‹</button><div class="rowscroll" id="shared-continue" data-shelf-key="Shared Continue Watching" data-shelf-kind="shared"></div><button class="railarrow r" aria-label="Scroll shared titles right" onclick="railScroll(this,1)">›</button></div></section>${entries.map((group,index)=>`<div id="shared-source-${index}"><h2 class="section">${esc(sharedCatalogueSourceName(group))}${sharedCatalogueSourcePill(sharedCatalogueSourceName(group))}</h2><div class="empty">Loading…</div></div>`).join("")}`))return;
  // Continue watching across every share, in the local rail format; read
  // after the sections so it never competes with them for a Source.
  const rail=async()=>{
    try{
      const reply=await sharedCatalogueRead("/shared/continue-watching?limit=200",capture);
      if(!Array.isArray(reply.groups)||reply.groups.length>32) throw new Error("Shared history unavailable");
      const cards=[];
      for(const g of reply.groups){const group=groups.get(sharedCatalogueGroupKey(g));if(!group)continue;
        try{const r=await sharedCatalogueRead(`/shared/imports/${group.import_id}/continue-watching?limit=200`,capture);
          if(sharedCatalogueGroupKey(r)!==sharedCatalogueGroupKey(group)||!Array.isArray(r.items)||r.items.length>200||r.availability!=="online")continue;
          // One foreign or unassigned title rejects that Source's whole history.
          const expected={import_id:group.import_id,server_id:group.server_id,catalogue_epoch:group.catalogue_epoch};
          // The item object itself is passed on: artwork is authorized for the exact metadata object.
          if(r.items.some(entry=>entry?.item?.source!=="shared"||sharedCatalogueGroupKey(sharedCatalogueReference(entry.item.reference))!==sharedCatalogueGroupKey(expected)||!group.assigned.has(entry.item.reference.library_id)))continue;
          for(const entry of r.items.slice(0,20))cards.push(sharedCatalogueItemHtml(entry.item,expected,capture,sharedCatalogueSourceName(group),entry.watch??entry.item.watch));
        }catch(_){/* That Cinema's history waits until it is reachable. */}
        if(!sharedCatalogueCurrent(capture))return;
      }
      const rail=document.getElementById("shared-continue"),section=document.getElementById("shared-continue-section");
      if(rail&&section&&cards.length){rail.innerHTML=cards.slice(0,40).join("");section.hidden=false;SHARED_ARTWORK.hydrate(rail);if(typeof wireRails==="function")wireRails();}
    }catch(_){/* Continue watching is optional on this page. */}
  };
  const sectionsDone=sharedCatalogueEach(entries,capture,async(group,index)=>{
      const name=sharedCatalogueSourceName(group);
      let html;
      if(group.availability===SHARED_ACCOUNT_LINK_REQUIRED)html=`<h2 class="section">${esc(name)}${sharedCatalogueSourcePill(name)}</h2>${sharedCatalogueAccountHtml(name,"sharing_plex_viewer_link_required")}`;
      else try{
        const libraries=await sharedCatalogueGroupLibraries(group,capture);
        // The receiver admits one catalogue read per import at a time.
        const sections=[];
        for(const lib of libraries)sections.push(await (async()=>{
          const ref={import_id:group.import_id,server_id:group.server_id,catalogue_epoch:group.catalogue_epoch,library_id:lib.library_id};
          let page,failure=null;try{page=await sharedCatalogueRead(`/shared/imports/${group.import_id}/libraries/${lib.library_id}/items?limit=12`,capture);}catch(error){page=null;failure=error;}
          const libName=typeof lib.name==="string"&&lib.name?lib.name:"Shared library",href=sharedCatalogueHref(ref,"library");
          const total=Number.isSafeInteger(page?.total)?page.total.toLocaleString():"";
          const cards=Array.isArray(page?.items)?page.items.slice(0,12).map(item=>sharedCatalogueItemHtml(item,ref,capture)).join(""):"";
          return `<h2 class="section"><a href="${esc(href)}">${esc(libName)}</a>${sharedCatalogueSourcePill(name)} <a class="muted" style="font-size:12px" href="${esc(href)}">· view all${total?` (${total})`:""}</a></h2>${page?`<div class="grid">${cards||'<div class="empty">No items.</div>'}</div>`:sharedCatalogueFailureHtml(name,admin,true,failure)}`;
        })());
        html=sections.join("")||`<h2 class="section">${esc(name)}${sharedCatalogueSourcePill(name)}</h2><div class="empty">No libraries are currently available.</div>`;
      }catch(error){html=`<h2 class="section">${esc(name)}${sharedCatalogueSourcePill(name)}</h2>${sharedCatalogueFailureHtml(name,admin,true,error)}`;}
      if(!sharedCatalogueCurrent(capture))return;
      const el=document.getElementById(`shared-source-${index}`);if(el){el.innerHTML=html;SHARED_ARTWORK.hydrate(el);}
  });
  await sectionsDone;
  if(sharedCatalogueCurrent(capture))await rail();
}
async function sharedCatalogueItemPage(parsed,ref,base,capture,paint,trail){
  let detail;
  try{detail=await sharedCatalogueRead(`${base}/items/${ref.item_id}`,capture);}
  catch(error){paint(pageHead(trail.crumbs.concat([{label:"Title"}]),"")+(error?.status===404?'<div class="empty" role="status">This title is no longer shared with you.</div>':sharedCatalogueFailureHtml(trail.source,trail.admin,false,error)));return;}
  const item=detail.item,current=sharedCatalogueReference(item?.reference);
  if(sharedCatalogueGroupKey(current)!==sharedCatalogueGroupKey(ref)||current.library_id!==ref.library_id||current.item_id!==ref.item_id) throw new Error("Shared source changed");
  if(!Array.isArray(detail.files)||detail.files.length>64) throw new Error("Shared details unavailable");
  const launch=detail.delivery_status==="available";
  const crumbs=trail.crumbs.concat([{label:item.title||"Title"}]);
  paint(sharedCatalogueDetailHtml(detail,ref,capture,{source:trail.source,crumbs}));
  const mount=document.getElementById("shared-catalogue");
  const watchButton=mount?.querySelector("button[data-shared-watched]");
  if(watchButton instanceof HTMLButtonElement)watchButton.onclick=async()=>{
    if(!sharedCatalogueCurrent(capture))return;watchButton.disabled=true;
    try{await sharedCatalogueSetWatched(ref,watchButton.dataset.sharedWatched==="1");if(sharedCatalogueCurrent(capture))void render();}
    catch(error){if(sharedCatalogueCurrent(capture)){watchButton.disabled=false;watchButton.title=error.message||"Shared watch state unavailable";}}
  };
  if(mount)for(const button of mount.querySelectorAll("button[data-shared-play]")){
    if(!(button instanceof HTMLButtonElement))continue;
    const index=Number(button.dataset.sharedPlay),file=detail.files[index],fromStart=button.dataset.sharedStart==="1";
    if(!file||!Number.isInteger(index)||index<0||index>=detail.files.length)continue;
    button.onclick=async()=>{if(!launch||!sharedCatalogueCurrent(capture))return;button.disabled=true;
      const note=document.getElementById("shared-play-note");if(note)note.innerHTML="";
      try{await sharedCataloguePlay(ref,file.file_id,capture,fromStart,crumbs);}
      catch(error){if(sharedCatalogueCurrent(capture)&&note)note.innerHTML=sharedCataloguePlayFailureHtml(trail.source,error);}
      finally{if(sharedCatalogueCurrent(capture))button.disabled=!launch;}
    };
  }
  // Children are other items of the same library: bind the page to the
  // library reference, not to this parent's item identity.
  if(["show","season"].includes(item.kind))
    await sharedCatalogueLoadPage(`${base}/items/${ref.item_id}/children`,sharedCatalogueLibraryReference(ref),capture,"shared-children");
}
async function sharedCatalogueLoadPage(path,ref,capture,mount,params={},onPage=null,onUnreachable=null){
  let cursor=null,loading=false,seen=new Set(),seenItems=new Set(),knownTotal=false;
  const query=new Map();for(const [k,v] of Object.entries(params))if(v&&!(k==="sort"&&v==="title")&&!(k==="show"&&v==="all"))query.set(k,String(v));
  const queryText=Array.from(query,([k,v])=>`${k}=${encodeURIComponent(v)}`).join("&");
  const load=async()=>{
    if(loading||!sharedCatalogueCurrent(capture)) return;loading=true;
    const el=document.getElementById(mount);if(!el){loading=false;return;}
    let reopen=false;
    const prior=/** @type {HTMLButtonElement|null} */(el.querySelector("button[data-shared-more]"));if(prior) prior.disabled=true;
    try{
      const page=await sharedCatalogueRead(path+"?limit=100"+(queryText?"&"+queryText:"")+(cursor?`&cursor=${encodeURIComponent(cursor)}`:""),capture);
      if(!Array.isArray(page.items)||page.items.length>100) throw new Error("Shared page unavailable");
      const next=page.next_cursor;
      if(next!==null&&next!==undefined&&(typeof next!=="string"||next.length>4096||!next||seen.has(next))) throw new Error("Shared cursor unavailable");
      const accepted=[],pageKeys=new Set();
      for(const item of page.items){const r=sharedCatalogueReference(item.reference),key=JSON.stringify([r.import_id,r.server_id,r.catalogue_epoch,r.library_id,r.item_id]);
        if(!seenItems.has(key)&&!pageKeys.has(key)){pageKeys.add(key);if(seenItems.size+accepted.length>=5000) throw new Error("Search this library to narrow the results.");accepted.push([key,sharedCatalogueItemHtml(item,ref,capture)]);}
      }
      const html=accepted.map(row=>row[1]).join("");
      if(!sharedCatalogueCurrent(capture)) return;
      if(!cursor&&onPage)onPage(page);
      for(const row of accepted) seenItems.add(row[0]);
      if(prior) prior.remove();el.insertAdjacentHTML("beforeend",html||(!cursor&&!next?`<div class="empty">${query.has("q")||query.has("show")?"Nothing matches.":"No items."}</div>`:""));SHARED_ARTWORK.hydrate(el);
      cursor=next||null;
      if(Number.isSafeInteger(page.total))knownTotal=true;
      if(!knownTotal){const count=document.getElementById("libcount");if(count&&mount==="shared-items")count.textContent=`${seenItems.size.toLocaleString()}${cursor?"+":""} ${seenItems.size===1&&!cursor?"item":"items"}`;}
      if(cursor&&seenItems.size>=5000){el.insertAdjacentHTML("beforeend",'<p class="muted">Search this library to narrow the results.</p>');}
      else if(cursor){seen.add(cursor);const button=document.createElement("button");button.className="ghost";button.dataset.sharedMore="true";button.textContent="Load more";button.onclick=load;el.appendChild(button);}
    }catch(error){if(sharedCatalogueCurrent(capture)){
      if(cursor&&SHARED_CATALOGUE_REOPEN.includes(error?.code)) reopen=true;
      else if(prior) prior.disabled=false;else if(onUnreachable&&!cursor)onUnreachable(error);else el.innerHTML=sharedCatalogueError(error);}}
    finally{loading=false;}
    // An expired, substituted or refused Source cursor is a typed fresh open:
    // retrying the same cursor can never succeed. One open per request, from
    // the first page, so this cannot become a restart loop.
    if(reopen&&sharedCatalogueCurrent(capture)){
      cursor=null;seen=new Set();seenItems=new Set();
      el.innerHTML='<p class="muted" role="status">This list changed or its place expired, so it was reopened from the start.</p>';
      await load();
    }
  };
  await load();
}
const SHARED_CATALOGUE_REOPEN=Object.freeze(["sharing_cursor_expired","sharing_query_changed","sharing_cursor_invalid"]);

// Fresh B details mint the opaque context. Displayed cached file facts never
// become a Play authority, and Source numbers never enter the Local router.
async function sharedCataloguePlay(reference,fileId,capture,fromStart=false,crumbs=null){
  return sharedCatalogueLaunch(reference,sharedCatalogueId(fileId),()=>sharedCatalogueCurrent(capture),fromStart,crumbs);
}
// A null file selects the first file of the fresh details (next episode).
async function sharedCatalogueLaunch(reference,fileId,stillCurrent,fromStart=false,crumbs=null){
  const ref=sharedCatalogueReference(reference),id=fileId===null?null:sharedCatalogueId(fileId);
  if(!stillCurrent())throw new Error("Shared page changed.");
  const fresh=await SHARED_DECISION.details(ref);
  if(!stillCurrent()||fresh.detail.delivery_status!=="available")throw new Error("Shared playback is not available yet.");
  const selected=id===null?fresh.files[0]:fresh.files.find(entry=>entry.context.source_file_id===id);
  if(!selected)throw new Error("Shared file changed.");
  const watch=fresh.detail.watch;
  const position=watch?.position_ms??0,duration=selected.file.duration_ms??0;
  if(!Number.isSafeInteger(position)||position<0||!Number.isSafeInteger(duration)||duration<0)throw new Error("Shared timeline unavailable.");
  const resume=fromStart?0:playbackResumeMs(watch,duration);
  return play(selected.context.source_file_id,fresh.detail.item.title||"Shared item",resume,duration,
    {...fresh.detail.item,runtime_ms:fresh.detail.item.presentation?.runtime_ms||duration,fileContext:selected.context,sharedReference:ref,...(crumbs?{sharedCrumbs:crumbs}:{})});
}
// B-private explicit watched state; the server takes the next history
// sequence, so a beat sent before this click cannot restore the old position.
async function sharedCatalogueSetWatched(reference,watched){
  const ref=sharedCatalogueReference(reference);
  if(typeof watched!=="boolean")throw new TypeError("Invalid shared watched state");
  return api(`/shared/imports/${ref.import_id}/items/${ref.item_id}/watched`,{method:"POST",body:{watched}});
}
// Next episode follows Source hierarchy and order through B: next in the
// season, else the first episode of the next season. It returns a full Shared
// reference for a new authorized start and never derives a Local item ID.
async function sharedCatalogueNextEpisode(reference,read){
  const ref=sharedCatalogueReference(reference),base=`/shared/imports/${ref.import_id}`,group=sharedCatalogueGroupKey(ref);
  const owned=value=>{const r=sharedCatalogueReference(value);if(sharedCatalogueGroupKey(r)!==group)throw new Error("Shared source changed");return r;};
  const detail=async id=>{const item=(await read(`${base}/items/${sharedCatalogueId(id)}`))?.item;
    if(!item||owned(item.reference).item_id!==id)throw new Error("Shared source changed");return item;};
  const children=async(id,kind)=>{
    const rows=[],ids=new Set();let cursor=null;
    for(let page=0;page<10;page++){
      const reply=await read(`${base}/items/${sharedCatalogueId(id)}/children?limit=200`+(cursor?`&cursor=${encodeURIComponent(cursor)}`:""));
      if(!Array.isArray(reply?.items)||reply.items.length>200)throw new Error("Shared children unavailable");
      for(const row of reply.items){const r=owned(row.reference);if(row.kind===kind&&!ids.has(r.item_id)){ids.add(r.item_id);rows.push(r);}}
      cursor=reply.next_cursor||null;if(!cursor)return rows;
    }
    throw new Error("Shared season unavailable");
  };
  const current=await detail(ref.item_id);
  if(current.kind!=="episode"||!current.parent)return null;
  const season=owned(current.parent),episodes=await children(season.item_id,"episode");
  const at=episodes.findIndex(row=>row.item_id===ref.item_id);
  if(at>=0&&episodes[at+1])return episodes[at+1];
  const seasonItem=await detail(season.item_id);
  if(!seasonItem.parent)return null;
  const seasons=await children(owned(seasonItem.parent).item_id,"season");
  const index=seasons.findIndex(row=>row.item_id===season.item_id),next=index<0?null:seasons[index+1];
  if(!next)return null;
  return (await children(next.item_id,"episode"))[0]||null;
}
