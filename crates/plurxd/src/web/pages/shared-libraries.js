"use strict";
// C5 decisions are scoped to one file and one selection. The summary never
// grants playback. A click still obtains fresh details and an authorized Start.
// C5 effective on an import is only the receiver policy. An unknown
// grant still enforces its own policy. Display only the facts we have.
function sharedImportCaps(share){
  const local=share?.effective,source=share?.source_limits;
  if(!source||source==="unknown")return local;
  const result={...local};
  for(const key of ["max_height","max_bitrate_kbps"]){
    if(source[key]!=null&&(result[key]==null||source[key]<result[key]))result[key]=source[key];
  }
  for(const key of ["allow_hdr","allow_dolby_vision","allow_dv_processing"]){
    if(source[key]===false)result[key]=false;
  }
  return result;
}
function sharedLimitSummary(share){
  const limits=sharedImportCaps(share);
  if(!limits)return "";
  return [limits.max_height?"Up to "+sharedHeight(limits.max_height):"",sharedRate(limits.max_bitrate_kbps)].filter(Boolean).join(" · ");
}
function sharedHeight(height){
  return Number(height)===2160?"4K":height>0?Number(height)+"p":"";
}
function sharedRate(kbps){
  return Number(kbps)>0?(Math.round(Number(kbps)/100)/10)+" Mb/s":"";
}
function sharedCinema(source){
  return !source?"The other Cinema":/Cinema$/i.test(source)?source:source+(/s$/i.test(source)?"’":"’s")+" Cinema";
}
// Binding a ceiling and changing this particular delivery are distinct.
function sharedChangedFields(limits,party){
  const fields={resolution:"max_height",bitrate:"max_bitrate_kbps",hdr:"allow_hdr",dolby_vision:"allow_dolby_vision",dv_processing:"allow_dv_processing"};
  return (limits?.reduced||[]).map(change=>fields[change]).filter(k=>k&&limits?.bound_by?.[k]===party);
}
function sharedLimitFieldsByParty(limits,party){
  const labels={max_height:"resolution",max_bitrate_kbps:"bitrate",allow_hdr:"HDR",allow_dolby_vision:"Dolby Vision",allow_dv_processing:"DV processing"};
  return sharedChangedFields(limits,party).map(k=>labels[k]);
}
function sharedLimitReason(limits,cinema,party){
  const l=limits?.effective,changed=sharedChangedFields(limits,party);
  if(!l||!changed.length)return "";
  const caps=[],off=[];
  if(changed.includes("max_height")&&l.max_height)caps.push(sharedHeight(l.max_height));
  if(changed.includes("max_bitrate_kbps")&&l.max_bitrate_kbps)caps.push(sharedRate(l.max_bitrate_kbps));
  for(const [k,label] of [["allow_hdr","HDR"],["allow_dolby_vision","Dolby Vision"],["allow_dv_processing","DV processing"]]){
    if(changed.includes(k)&&l[k]===false)off.push(label);
  }
  const who=party==="source"?cinema:party==="receiver"?"This server":"This device";
  return caps.length||off.length?who+" allows "+(caps.length?"up to "+caps.join(" and "):"playback")+(off.length?", without "+off.join(" or "):"")+".":"";
}
function sharedLinkLine(fit){
  if(!fit?.measured||!fit.link_kbps)return "Not measured yet";
  return sharedRate(fit.link_kbps)+" measured"+(fit.delivered_kbps?" · stream needs "+sharedRate(fit.delivered_kbps):"");
}
function sharedLimitInfo(plan){
  if(!plan)return "";
  const {limits,fit,cinema}=plan;
  const row=(label,value)=>`<dt>${label}</dt><dd>${esc(value)}</dd>`;
  const parties=[["source",cinema],["receiver","This server"],["device","This device"]];
  const reasons=parties.map(([party,name])=>[name,sharedLimitFieldsByParty(limits,party)]);
  const by=reasons.filter(([,fields],i)=>i<2||fields.length).map(([name,fields])=>name+" ("+(fields.join(", ")||"none")+")");
  if(fit?.link_bound)by.push("Link speed");
  return `<dl class="sx-info" data-pi-key="shared-limits">${row("Limited by",limits?by.join(" · "):"Limits cannot be listed")}${row("Served by",cinema+", through this server")}${row("Link from sharer",sharedLinkLine(fit))}</dl>`;
}
function sharedLimitPlan(decision,source){
  const limits=decision.limits,fit=decision.fit,original=decision.source||{};
  const cinema=sharedCinema(source);
  const blocked=!!limits?.reduced?.length;
  const capped=Number(limits?.effective?.max_height)||0;
  const candidate=decision.quality_candidate_id==null?null:decision.quality_candidates?.find(c=>c.id===decision.quality_candidate_id);
  const height=decision.shared_rung?.height||candidate?.target_height||decision.target_height||
    (original.height&&capped?Math.min(original.height,capped):original.height);
  const range=decision.delivered_dynamic_range||original.dynamic_range||original.hdr_format||original.hdr;
  const selected=decision.delivered_dolby_vision_profile!=null||decision.keep_dolby_vision?"dv":range;
  const hdr=selected==="sdr"||limits?.effective?.allow_hdr===false?"SDR":/dv|dolby/i.test(selected)?
    (limits?.effective?.allow_dolby_vision===false?"HDR10":"Dolby Vision"):/hdr10|hlg/i.test(selected)?String(selected).toUpperCase():"";
  const reasons=["source","receiver","device"].map(p=>sharedLimitReason(limits,cinema,p)).filter(Boolean);
  return {limits,fit,cinema,original,blocked,height,hdr,reasons,method:decision.method};
}
function sharedPlanHtml(plan){
  const {limits,fit,cinema,blocked,height,hdr,reasons,method,original}=plan;
  if(!limits&&!fit)return "Couldn’t check right now";
  const link=!!fit?.link_bound,measured=fit?.measured&&fit.link_kbps>0;
  const rate=sharedRate(fit?.delivered_kbps),initial=sharedRate(fit?.original_kbps),speed=sharedRate(fit?.link_kbps);
  const originalQuality=method!=="transcode"&&!blocked&&!link;
  const quality=[sharedHeight(height),hdr].filter(Boolean).join(" ");
  const title=originalQuality?"Plays as the original":(quality?"Plays in "+quality:"Plays converted")+(link&&rate?" at "+rate:"");
  const by=["source","receiver","device"].filter(p=>sharedLimitFieldsByParty(limits,p).length)
    .map(p=>p==="source"?cinema:p==="receiver"?"this server":"this device");
  const pill=blocked&&by.length?"Limited by "+by.join(" and "):link?"Fitted to your link":fit?.original_fits===true?"Fits your link":"";
  const badge=(v,cls="")=>v?`<span class="vbadge ${cls}">${esc(v)}</span>`:"";
  const before=blocked?badge(sharedHeight(original.height),"res off")+(/dv|dolby/i.test(original.dynamic_range||original.hdr_format||original.hdr)?badge("DV","dv off"):"")+badge(initial,"off"):link&&initial?badge(initial+" original","off"):"";
  const after=badge(sharedHeight(height),"res")+badge(hdr,hdr==="Dolby Vision"?"dv":"hdr")+badge(rate);
  const explanation=blocked?reasons.join(" ")+(method==="transcode"?" It converts this title as you watch.":""):
    link&&initial&&measured?`The original needs ${initial} and the link to ${cinema} has been ${speed}. Auto picked a version that fits.`:"";
  const delivered=Number(fit?.delivered_kbps),initialRate=Number(fit?.original_kbps),available=Number(fit?.link_kbps);
  const width=Math.max(0,Math.min(100,100*delivered/(link?initialRate:available)));
  const marker=link?Math.min(100,100*available/initialRate):width;
  const meter=measured&&Number.isFinite(width)?`<div class="sx-meter"><b style="width:${width}%"></b><i style="left:${Number.isFinite(marker)?marker:width}%"></i></div>`:"";
  const methodLabel=method==="direct_play"?"Direct play":method==="remux"?"Direct Stream":"Transcode";
  return `<div class="sx-plan${blocked?" acc":link?" warn":""}"><strong>${esc(title)}</strong>
    ${pill?`<span class="pill ${blocked?"acc":link?"warn":"ok"}">${esc(pill)}</span>`:""}
    <div class="sx-limits">${before?before+" → ":""}${after} ${methodLabel}</div>
    ${explanation?`<p>${esc(explanation)}</p>`:""}${meter}
    <div class="sx-link"><span>${esc(link?"Original "+initial:rate?"Needs "+rate:"")}</span><span>${esc(measured?(link?"Link ":originalQuality?"Link to "+cinema+": ":"Link: ")+speed:"Link not measured yet")}</span></div>
    ${link&&!blocked?`<button class="ghost sm" data-original>Play the original anyway</button> <small>It may buffer.</small>`:""}</div>`;
}
function sharedRefusalHtml(code,source,sourceLimits=null,file=null){
  const cinema=sharedCinema(source);
  const owner=source?.replace(/(?:’s|'s|’) Cinema$/i,"")||"the sharer";
  const cap=Number(sourceLimits?.max_height),height=Number(file?.height);
  const resolution=cap>0&&height>cap;
  const over=resolution?" allows up to "+sharedHeight(cap)+" and does not convert titles over its limits.":" does not convert titles that are over its limits.";
  const request=resolution?"allow "+sharedHeight(height)+" or conversion":"raise the limits or allow conversion";
  const reasons={
    sharing_limits_not_offered:cinema+over+" Ask "+owner+" to "+request+" for your share.",
    sharing_limits_unsatisfiable:"Ask "+source+" or this server’s administrator to raise the limits or allow a compatible format.",
    sharing_share_streams_full:cinema+" has no streams left for this share. Wait for a viewer to stop or ask "+source+" to allow more streams."
  };
  const reason=Object.hasOwn(reasons,code)?reasons[code]:"";
  if(!reason)return "Couldn’t check right now";
  return `<div class="sx-plan bad"><strong>Can’t play on this share</strong> <span class="pill bad">${code==="sharing_limits_not_offered"?"Over "+esc(owner)+"’s limits":"Playback limit"}</span><p>${esc(reason)}</p></div>`;
}
async function sharedCheckPlan(mount,ref,capture,trail,first,crumbs){
  const target=mount?.querySelector("#shared-plan");
  if(!target||!first)return;
  const current=()=>sharedCatalogueCurrent(capture)&&target.isConnected&&mount.querySelector("#shared-plan")===target;
  try{
    const fresh=await SHARED_DECISION.details(ref);
    if(!current())return;
    if(fresh.detail.delivery_status!=="available")throw new Error("Playback unavailable");
    const selected=fresh.files.find(f=>f.context.source_file_id===first.file_id);
    if(!selected)throw new Error("Shared file changed");
    const decision=await askDecision(selected.context,qualityForce(),prePlaySelection(selected.context));
    if(!current())return;
    const plan=sharedLimitPlan({...decision,source:{...selected.file,...decision.source}},trail.source);
    target.innerHTML=sharedPlanHtml(plan);
    const original=target.querySelector("[data-original]");
    if(original)original.onclick=async()=>{
      if(!current())return;
      original.disabled=true;
      try{await sharedCatalogueLaunchSelection(ref,first.file_id,current,false,crumbs,trail.source,true);}
      catch{if(current())target.textContent="Couldn’t play the original. Try Play.";}
      finally{if(current())original.disabled=false;}
    };
  }catch(error){
    if(current())target.innerHTML=sharedRefusalHtml(error?.code,trail.source,capture.shares?.get(ref.import_id)?.source_limits,first);
  }
}
function sharedGridBadge(item,height,share){
  const original=resLabel(0,height);
  const facts=share?.effective||share?.source_limits?share:item;
  const limits=sharedImportCaps(facts);
  if(!limits)return original;
  const capped=limits.max_height&&height>limits.max_height;
  const range=item.dynamic_range;
  const sdr=range&&range!=="sdr"&&limits.allow_hdr===false;
  const dv=range==="dv"&&limits.allow_dolby_vision===false;
  if(!capped&&!sdr&&!dv)return original;
  if(facts?.source_limits?.when_over_limit==="dont_offer"&&
     (height>facts.source_limits.max_height||sdr&&facts.source_limits.allow_hdr===false||dv&&facts.source_limits.allow_dolby_vision===false))return original+" · Over limit";
  return original+" → "+[capped?sharedHeight(limits.max_height):"",sdr?"SDR":dv?"No DV":""].filter(Boolean).join(" ");
}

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
  const share=capture?.shares?.get(ref.import_id)||expected;
  const res=height?`<span class="resbadge resgrad ${resClass(height)}">${esc(sharedGridBadge(item,height,share))}</span>`:"";
  const given=history===undefined?item.watch:history,watch=given&&typeof given==="object"?given:null,pct=watch?progressPct(watch):0;
  const watched=watch?.watched===true?'<span class="badge">✓</span>':"",prog=!watched&&pct>0&&pct<100?`<div class="prog"><i style="width:${pct}%"></i></div>`:"";
  const ep=item.kind==="episode"?`S${item.season_number||0}E${item.episode_number||0}`:"";
  const sub=item.kind==="episode"?ep:item.year?String(item.year):item.kind==="show"?"Series":"";
  const kind=["movie","show","season","episode"].includes(item.kind)?item.kind:"item";
  return `<a class="poster k-${kind}${!watched&&!prog?" unw":""}" href="${esc(sharedCatalogueHref(ref))}" title="${esc(item.title)}"><div class="artbox"><div class="art">${art||'<span class="shared-art-placeholder" aria-hidden="true">◇</span>'}</div>${watched}${res}</div><div class="meta"><div class="t">${esc(item.title)}</div><div class="s"><span class="stxt">${esc(sub)}</span></div>${sourceName?`<div class="shared-card-source" title="${esc(sourceName)}">${esc(sourceName)}</div>`:""}</div>${prog}</a>`;
}
function sharedCatalogueSourcePill(name){return `<span class="pill acc sx-src">${esc(name)}</span>`;}
function sharedCatalogueUnreachableHtml(name,admin,library=true){
  return `<div class="empty" role="status"><strong>${esc(name)}${/s$/i.test(name)?"’":"’s"} Cinema isn’t reachable right now.</strong><br>${library?"This library comes back by itself when their Cinema reconnects.":"This comes back by itself when their Cinema reconnects."} <button class="ghost sm" onclick="render()">Try again</button>${admin?'<br><span class="hint">Admins can check the connection in <a href="#/settings/sharing">Settings → Sharing</a>.</span>':""}</div>`;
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
// the title belongs to the other Cinema.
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
  return `<div class="hero shared-detail">${backdrop?`<div class="shared-backdrop" aria-hidden="true">${backdrop}</div>`:""}<div class="dwrap"><div class="poster shared-detail-poster"><div class="art">${poster||'<span class="shared-art-placeholder" aria-hidden="true">◇</span>'}</div></div><div class="dhead">${crumbs}<h1>${esc(item.title||"")}</h1><div class="chips">${chips.map(v=>`<span>${esc(String(v))}</span>`).join("")}${source?sharedCatalogueSourcePill("Shared by "+source):""}</div>${badges?`<div class="vbadges" style="margin-top:10px">${badges}</div>`:""}${presentation.air_date?`<p class="muted">Released ${esc(presentation.air_date)}</p>`:""}${ratings?`<div class="shared-ratings" aria-label="Ratings">${ratings}</div>`:""}${item.overview?`<p class="overview">${esc(item.overview)}</p>`:""}${acts}${note}${launch&&playable?'<div id="shared-plan" role="status"><div class="sx-plan">Checking how this will play…</div></div>':""}<div id="shared-play-note"></div>${detail.files.map((file,index)=>{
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
    capture.shares=new Map([...groups.values()].map(group=>[group.import_id,group]));
    const ref=parsed.reference,group=groups.get(sharedCatalogueGroupKey(ref));
    if(!group||!group.assigned.has(ref.library_id)) throw new Error("This shared library is not assigned to you.");
    await sharedCatalogueLimits(group,capture);
    if(!sharedCatalogueCurrent(capture))return;
    const source=sharedCatalogueSourceName(group),base=`/shared/imports/${ref.import_id}`;
    // Watch history is kept per episode, so Show applies to movie libraries.
    let libraryName="Shared library",watchable=true;
    try{const reply=await sharedCatalogueRead(`${base}/libraries`,capture,true);if(sharedCatalogueGroupKey(reply)!==sharedCatalogueGroupKey(ref)||!Array.isArray(reply.libraries)||reply.libraries.length>64)throw new Error("Shared source changed");const lib=reply.libraries.find(l=>l.library_id===ref.library_id);if(typeof lib?.name==="string"&&lib.name)libraryName=lib.name;watchable=lib?.kind!=="shows";}
    catch(error){
      // The other Cinema is away: keep the page in place with the standard empty box.
      paint(pageHead([{href:"#/",label:"Home"},{href:"#/libraries",label:"Libraries"},{label:"Library"}],"")+`<h2 class="phtitle">${esc(source)}${sharedCatalogueSourcePill(source)}</h2>`+sharedCatalogueUnreachableHtml(source,admin));
      if(sharedCatalogueCurrent(capture)) setPagePhase(capture.route,generation,"settled");return;
    }
    const facts=capture.shares.get(ref.import_id),summary=sharedLimitSummary(facts);
    const libHref=sharedCatalogueHref(ref,"library"),crumbs=[{href:"#/",label:"Home"},{href:"#/libraries",label:"Libraries"},{href:libHref,label:libraryName}];
    if(parsed.kind==="item") await sharedCatalogueItemPage(parsed,ref,base,capture,paint,{source,crumbs,admin});
    else{
      const head=pageHead([...crumbs.slice(0,2),{href:"",label:libraryName}],"")+`<h2 class="phtitle">${esc(libraryName)}${sharedCatalogueSourcePill(source)}</h2>${summary?`<p class="sub">${esc(summary)} on this share</p>`:facts.source_limits==="unknown"?"<p class=muted>Limits cannot be listed</p>":""}`;
      paint(`${head}<div id="shared-libbar">${sharedCatalogueLibbarHtml(parsed,["title"],watchable)}</div><div id="libbody"><div id="shared-items" class="grid shared-grid"></div></div>`);
      sharedCatalogueWireLibbar(parsed,ref,capture);
      await sharedCatalogueLoadPage(`${base}/libraries/${ref.library_id}/items`,ref,capture,"shared-items",{q:parsed.q,sort:parsed.sort,show:watchable?parsed.show:"all"},page=>{
        if(Array.isArray(page.sorts)&&page.sorts.length>1){const bar=document.getElementById("shared-libbar");if(bar&&!document.getElementById("shared-sort")){bar.innerHTML=sharedCatalogueLibbarHtml(parsed,page.sorts.filter(s=>SHARED_SORTS.some(([v])=>v===s)),watchable);sharedCatalogueWireLibbar(parsed,ref,capture);}}
        const count=document.getElementById("libcount");if(count&&Number.isSafeInteger(page.total))count.textContent=`${page.total.toLocaleString()} ${page.total===1?"item":"items"}`;
      },()=>paint(`${head}${sharedCatalogueUnreachableHtml(source,admin)}`));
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
// Limit reads are local, once per assigned import per view. A legacy server
// can still browse while its limits are unavailable. Never query per title.
async function sharedCatalogueLimits(group,capture){
  // C5's management read is admin-only. Assigned viewers use the limits
  // projected by the catalogue, without making an administrative request.
  if(!sharedCatalogueCurrent(capture)||group.effective||typeof ME==="undefined"||!ME?.is_admin)return;
  try{
    const facts=await api("/sharing/imports/"+sharedCatalogueUuid(group.import_id)+"/limits");
    if(sharedCatalogueCurrent(capture)&&facts?.effective){
      group.effective=facts.effective;
      group.source_limits=facts.source_limits;
    }
  }catch{/* An older receiver still serves its catalogue. */}
}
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
  const [reply]=await Promise.all([
    sharedCatalogueRead(`/shared/imports/${group.import_id}/libraries`,capture),
    sharedCatalogueLimits(group,capture)
  ]);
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
  capture.shares=new Map(groups.map(group=>[group.import_id,group]));
  await sharedCatalogueEach(Array.from(imports),capture,async([importId,entries])=>{
    const group=groups.find(g=>g.import_id===importId);if(!group) return;
    const wanted=entries.filter(e=>group.assigned.has(e.library_id)).map(entry=>({entry,row:(home.layout||[]).includes(entry),
      ref:{import_id:group.import_id,server_id:group.server_id,catalogue_epoch:group.catalogue_epoch,library_id:entry.library_id}}));
    // A tile can be opened before the Source has said what the library is called.
    for(const w of wanted) if(!w.row) found(w.entry.key,{ref:w.ref,name:""});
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
  await sharedCatalogueEach(importIds,capture,async importId=>{
    const reply=await sharedCatalogueRead(`/shared/imports/${importId}/libraries`,capture);
    for(const lib of Array.isArray(reply.libraries)?reply.libraries:[])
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
  capture.shares=new Map([...groups.values()].map(group=>[group.import_id,group]));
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
      try{
        const libraries=await sharedCatalogueGroupLibraries(group,capture);
        // The receiver admits one catalogue read per import at a time.
        const sections=[];
        for(const lib of libraries)sections.push(await (async()=>{
          const ref={import_id:group.import_id,server_id:group.server_id,catalogue_epoch:group.catalogue_epoch,library_id:lib.library_id};
          let page;try{page=await sharedCatalogueRead(`/shared/imports/${group.import_id}/libraries/${lib.library_id}/items?limit=12`,capture);}catch(_){page=null;}
          const libName=typeof lib.name==="string"&&lib.name?lib.name:"Shared library",href=sharedCatalogueHref(ref,"library");
          const total=Number.isSafeInteger(page?.total)?page.total.toLocaleString():"";
          const cards=Array.isArray(page?.items)?page.items.slice(0,12).map(item=>sharedCatalogueItemHtml(item,ref,capture)).join(""):"";
          return `<h2 class="section"><a href="${esc(href)}">${esc(libName)}</a>${sharedCatalogueSourcePill(name)} <a class="muted" style="font-size:12px" href="${esc(href)}">· view all${total?` (${total})`:""}</a></h2>${page?`<div class="grid">${cards||'<div class="empty">No items.</div>'}</div>`:sharedCatalogueUnreachableHtml(name,admin)}`;
        })());
        html=sections.join("")||`<h2 class="section">${esc(name)}${sharedCatalogueSourcePill(name)}</h2><div class="empty">No libraries are currently available.</div>`;
      }catch(_){html=`<h2 class="section">${esc(name)}${sharedCatalogueSourcePill(name)}</h2>${sharedCatalogueUnreachableHtml(name,admin)}`;}
      if(!sharedCatalogueCurrent(capture))return;
      const el=document.getElementById(`shared-source-${index}`);if(el){el.innerHTML=html;SHARED_ARTWORK.hydrate(el);}
  });
  await sectionsDone;
  if(sharedCatalogueCurrent(capture))await rail();
}
async function sharedCatalogueItemPage(parsed,ref,base,capture,paint,trail){
  let detail;
  try{detail=await sharedCatalogueRead(`${base}/items/${ref.item_id}`,capture);}
  catch(error){paint(pageHead(trail.crumbs.concat([{label:"Title"}]),"")+(error?.status===404?'<div class="empty" role="status">This title is no longer shared with you.</div>':sharedCatalogueUnreachableHtml(trail.source,trail.admin,false)));return;}
  const item=detail.item,current=sharedCatalogueReference(item?.reference);
  if(sharedCatalogueGroupKey(current)!==sharedCatalogueGroupKey(ref)||current.library_id!==ref.library_id||current.item_id!==ref.item_id) throw new Error("Shared source changed");
  if(!Array.isArray(detail.files)||detail.files.length>64) throw new Error("Shared details unavailable");
  const launch=detail.delivery_status==="available";
  const crumbs=trail.crumbs.concat([{label:item.title||"Title"}]);
  paint(sharedCatalogueDetailHtml(detail,ref,capture,{source:trail.source,crumbs}));
  const mount=document.getElementById("shared-catalogue");
  if(launch&&detail.files.length)void sharedCheckPlan(mount,ref,capture,trail,detail.files[0],crumbs);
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
      try{await sharedCataloguePlay(ref,file.file_id,capture,fromStart,crumbs,trail.source);}
      catch(error){if(sharedCatalogueCurrent(capture)&&note&&["sharing_limits_not_offered","sharing_limits_unsatisfiable","sharing_share_streams_full"].includes(error?.code))note.innerHTML=sharedRefusalHtml(error.code,trail.source,capture.shares?.get(ref.import_id)?.source_limits,file);
      else if(sharedCatalogueCurrent(capture)&&note)note.innerHTML=`<div class="sx-note bad" role="status"><strong>${esc(trail.source)}${/s$/i.test(trail.source)?"’":"’s"} Cinema isn’t reachable right now.</strong> This can’t play until it reconnects. <button class="ghost sm" onclick="render()">Try again</button><span class="hint">${esc(error.message||"")}</span></div>`;}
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
async function sharedCataloguePlay(reference,fileId,capture,fromStart=false,crumbs=null,sharedSourceName=null){
  return sharedCatalogueLaunch(reference,sharedCatalogueId(fileId),()=>sharedCatalogueCurrent(capture),fromStart,crumbs,sharedSourceName);
}
// A null file selects the first file of the fresh details (next episode).
async function sharedCatalogueLaunch(reference,fileId,stillCurrent,fromStart=false,crumbs=null,sharedSourceName=null){
  return sharedCatalogueLaunchSelection(reference,fileId,stillCurrent,fromStart,crumbs,sharedSourceName,false);
}
// The preview's override belongs to this launch. Auto-next and ordinary
// Play use the same source identity and the current Quality preference.
async function sharedCatalogueLaunchSelection(reference,fileId,stillCurrent,fromStart,crumbs,sharedSourceName,original){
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
    {...fresh.detail.item,runtime_ms:fresh.detail.item.presentation?.runtime_ms||duration,fileContext:selected.context,sharedReference:ref,sharedSourceName,sharedOriginal:original,...(crumbs?{sharedCrumbs:crumbs}:{})});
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
