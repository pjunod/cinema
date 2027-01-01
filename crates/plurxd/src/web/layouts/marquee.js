"use strict";
// ---- layout: marquee -------------------------------------------------------
// The 2026-12-06 suite trial (docs/clients/MARQUEE-DESIGN-CONTRACT.md). Marquee
// owns navigation containers and presentation only: a sidebar at 1200 px and
// wider, the same sidebar as an icon rail from 840 to 1199 px, a bottom bar
// under 840 px, and a centred top tab pill on the TV surface. Palette roles come
// from applyTheme(); every page body is the shared Cinema renderer wearing
// [data-layout=marquee] CSS, rearranged in place where the contract's hierarchy
// differs (item detail). No fetch, poll or route lives here.
let MARQUEE_LIBRARIES=null,MARQUEE_LIB_SIGNATURE=null,MARQUEE_AUTH=null;
let MARQUEE_WIRING=null,MARQUEE_SEARCH_RESTORE=null;
const MARQUEE_SEARCH_PLACEHOLDER="Search your libraries";
function marqueeProfile(){
  if(MARQUEE_AUTH===AUTH_GENERATION)return;
  MARQUEE_AUTH=AUTH_GENERATION;MARQUEE_LIBRARIES=null;MARQUEE_LIB_SIGNATURE=null;
}
function marqueeLibraries(){marqueeProfile();return MARQUEE_LIBRARIES||LIBS_CACHE||[];}
function marqueeSurface(){return surfaceClass();}
// Contract §4: Home · Movies · Shows · Live TV · Search · Settings. Cinema's
// Movies and Shows are libraries, so the first movie library and the first
// show library take those places under their own names; destinations the
// contract omits (Libraries, Recordings, Library channels) keep their
// existing order between them and Search. Activity and Settings are pinned.
function marqueeDestinations(){
  const libs=marqueeLibraries();
  const movies=libs.find(l=>l.kind==="movies"),shows=libs.find(l=>l.kind==="shows");
  const featured=[movies,shows].filter(Boolean);
  const entries=[{id:"home",label:"Home",icon:"home",href:"#/"}];
  for(const lib of featured)entries.push({id:"library:"+lib.id,label:lib.name,icon:catalogLibGlyph(lib.kind,lib.is_anime||lib.anime),href:"#/library/"+lib.id,library:true});
  for(const [id,label,icon] of [["libraries","Libraries","stack"],["live-tv","Live TV","tv"],["recordings","Recordings","cam"],["library-channels","Library channels","film"]]){
    if(featureVisible(id))entries.push({id,label,icon,href:"#/"+id});
  }
  const others=libs.filter(l=>!featured.includes(l)).map(lib=>({id:"library:"+lib.id,label:lib.name,icon:catalogLibGlyph(lib.kind,lib.is_anime||lib.anime),href:"#/library/"+lib.id,library:true}));
  return {main:entries,libraries:others};
}
// Which entry is current. An item page lights the library it was opened
// from, the same way the breadcrumb names it.
function marqueeCurrent(entry){
  const route=location.hash||"#/";
  if(entry.library){
    if(route===entry.href)return true;
    return route.startsWith("#/item/")&&!!NAV_ORIGIN&&NAV_ORIGIN.href===entry.href;
  }
  if(entry.id==="home")return route==="#/"||route==="#"||(route.startsWith("#/item/")&&!(NAV_ORIGIN&&/^#\/(library|category)\//.test(NAV_ORIGIN.href)));
  if(entry.id==="libraries")return route==="#/libraries"||route.startsWith("#/shared");
  if(entry.id==="settings")return route.startsWith("#/settings")&&!route.startsWith("#/settings/remotes");
  return route==="#/"+entry.id||route.startsWith("#/"+entry.id+"/");
}
function marqueeLink(entry,extra=""){
  const on=marqueeCurrent(entry);
  return `<a href="${esc(entry.href)}" class="mq-link${extra}" data-marquee-destination="${esc(entry.id)}"${on?' aria-current="page"':""} title="${esc(entry.label)}">${catalogIcon(entry.icon)}<span class="mq-label">${esc(entry.label)}</span></a>`;
}
function marqueeSearchButton(extra=""){
  const on=(location.hash||"").startsWith("#/search/");
  return `<button type="button" class="mq-link${extra}" data-marquee-search${on?' aria-current="page"':""} onclick="marqueeSearch()" title="Search">${catalogIcon("search")}<span class="mq-label">Search</span></button>`;
}
function marqueeNavHtml(){
  const {main}=marqueeDestinations();
  return main.map(e=>marqueeLink(e)).join("")+marqueeSearchButton();
}
function marqueeLibsHtml(){
  const {libraries}=marqueeDestinations();
  if(!libraries.length)return "";
  return `<div class="mq-section" id="marquee-libs-label">Libraries</div><nav class="mq-nav" aria-labelledby="marquee-libs-label">${libraries.map(e=>marqueeLink(e)).join("")}</nav>`;
}
function marqueeFootHtml(){
  const activity={id:"activity",label:"Activity",icon:"act",href:"#/activity"};
  const settings=ME&&ME.is_admin?marqueeLink({id:"settings",label:"Settings",icon:"gear",href:"#/settings"}):"";
  return `${marqueeLink(activity)}${settings}`;
}
// The TV top tab pill: every destination and library in one centred row, with
// Settings as its own control at the trailing edge (contract §4).
function marqueeTabsHtml(){
  const {main,libraries}=marqueeDestinations();
  const tabs=[main[0],...main.slice(1).filter(e=>e.library),...libraries,...main.slice(1).filter(e=>!e.library)];
  return tabs.map(e=>marqueeLink(e," mq-tab")).join("")+marqueeSearchButton(" mq-tab");
}
function marqueeBottomHtml(){
  const home={id:"home",label:"Home",icon:"home",href:"#/"},live={id:"live-tv",label:"Live TV",icon:"tv",href:"#/live-tv"};
  const libraryOn=/^#\/(library\/|category\/|libraries$|shared)/.test(location.hash||"");
  return `${marqueeLink(home," mq-bar-item")}<button type="button" class="mq-link mq-bar-item" data-marquee-sheet aria-controls="marquee-side" aria-expanded="false"${libraryOn?' aria-current="page"':""} onclick="marqueeToggleSheet(event)">${catalogIcon("stack")}<span class="mq-label">Libraries</span></button>${featureVisible("live-tv")?marqueeLink(live," mq-bar-item"):""}${marqueeSearchButton(" mq-bar-item")}`;
}
function marqueeFillNav(){
  const nav=document.getElementById("marquee-nav");if(nav)nav.innerHTML=marqueeNavHtml();
  const libs=document.getElementById("marquee-libs");if(libs)libs.innerHTML=marqueeLibsHtml();
  const foot=document.getElementById("marquee-foot-nav");if(foot)foot.innerHTML=marqueeFootHtml();
  const tabs=document.getElementById("marquee-tabs");if(tabs)tabs.innerHTML=marqueeTabsHtml();
  const bottom=document.getElementById("marquee-bottom");if(bottom)bottom.innerHTML=marqueeBottomHtml();
}
function marqueeNavChanged(){marqueeFillNav();}
function marqueeLibsChanged(){MARQUEE_LIBRARIES=null;MARQUEE_LIB_SIGNATURE=null;marqueeFillNav();}
function marqueeSearch(){
  marqueeCloseSheet();
  const shell=document.querySelector("[data-layout-shell]");if(shell)shell.classList.add("mq-search-open");
  const q=/** @type {HTMLInputElement|null} */(document.getElementById("q"));
  if(q){q.focus();try{q.select();}catch(e){}}
}
// Under 840 px the sidebar is also the Libraries sheet: one element, so the
// destinations in it never disagree with the sidebar's. The chrome repaint on
// navigation drops the class, which is what closes it. The page scroll lock is
// a root class that app.css honours only under [data-layout=marquee] below
// 840 px, so widening the window or leaving the layout releases it by
// construction; no inline body style exists to outlive the sheet.
function marqueeToggleSheet(event){
  if(event){event.preventDefault();event.stopPropagation();}
  const shell=document.querySelector("[data-layout-shell]");if(!shell)return;
  const open=!shell.classList.contains("mq-open");
  shell.classList.toggle("mq-open",open);
  for(const button of Array.from(document.querySelectorAll("[data-marquee-sheet]")))button.setAttribute("aria-expanded",String(open));
  document.documentElement.classList.toggle("mq-sheet-open",open);
  const target=/** @type {HTMLElement|null} */(open?document.querySelector("#marquee-side .mq-sheet-close"):document.querySelector(".mq-bottom [data-marquee-sheet]"));
  if(target)target.focus();
}
function marqueeCloseSheet(){
  const shell=document.querySelector("[data-layout-shell]");
  if(shell&&shell.classList.contains("mq-open"))marqueeToggleSheet(null);
}
function marqueeChrome(active,inner){
  marqueeProfile();
  const search=captureSearchFocus(),surface=marqueeSurface(),searching=(location.hash||"").startsWith("#/search/");
  const root=document.documentElement;
  // A sheet left open by the previous paint is gone with that markup; so is
  // the scroll lock it took.
  root.classList.remove("mq-sheet-open");
  // The TV treatment (white focus, never amber) must also reach the player
  // modal and the Live TV host, which sit outside #app, so the surface is
  // stated on the root as well as on the shell.
  root.dataset.marqueeSurface=surface;
  // The header search is kept by identity across a layout switch, so the
  // placeholder it wore before Marquee is remembered and given back on leave.
  if(MARQUEE_SEARCH_RESTORE===null){
    const previous=/** @type {HTMLInputElement|null} */(LAYOUT_RECOMPOSING?document.getElementById("q"):null);
    MARQUEE_SEARCH_RESTORE=previous?previous.placeholder:marqueeDefaultPlaceholder();
  }
  const initial=esc((ME&&ME.username?ME.username[0]:"?").toUpperCase());
  const getapp=installAvailable()?`<button class="ghost sm getappbtn" onclick="showInstall()" title="Install the ${APP_NAME} app">Get app</button>`:"";
  const settings=ME&&ME.is_admin?marqueeLink({id:"settings",label:"Settings",icon:"gear",href:"#/settings"}," mq-tab mq-tv-settings"):"";
  mountLayoutFrame(`<div class="mq-shell${searching||search?" mq-search-open":""}" data-layout-shell data-marquee-surface="${surface}">
    <aside class="mq-side" id="marquee-side" aria-label="Cinema navigation">
      <div class="mq-side-head"><a class="mq-brand" href="#/"><span class="mq-dot" aria-hidden="true"></span><span class="mq-word">${APP_NAME}</span></a><button class="ghost mq-sheet-close" type="button" aria-label="Close libraries" onclick="marqueeToggleSheet(event)">✕</button></div>
      <nav class="mq-nav" id="marquee-nav" aria-label="Main">${marqueeNavHtml()}</nav>
      <div class="mq-libs" id="marquee-libs">${marqueeLibsHtml()}</div>
      <div class="mq-foot">
        <div class="mq-status"><button class="dvr-global" id="dvr-global" onclick="location.hash='#/activity'" aria-label="Recording status"></button><span class="activity" id="activity" onclick="location.hash='#/activity'"></span></div>
        <nav class="mq-nav" id="marquee-foot-nav" aria-label="Manage">${marqueeFootHtml()}</nav>
      </div>
    </aside>
    <header class="mq-top">
      <div class="mq-top-lead"><a class="mq-brand mq-top-brand" href="#/"><span class="mq-dot" aria-hidden="true"></span><span class="mq-word">${APP_NAME}</span></a></div>${nodeLabelHtml()}
      <nav class="mq-tabs" id="marquee-tabs" aria-label="Main">${marqueeTabsHtml()}</nav>
      ${headerSearchHtml(MARQUEE_SEARCH_PLACEHOLDER)}
      <div class="mq-ctl">${settings}
        <div class="mq-pop"><button class="ghost sm lookbtn" onclick="toggleLookMenu(event)" title="Appearance — layout, theme, light or dark, poster size" aria-label="Appearance" aria-haspopup="menu"><span class="tsw"></span><span class="mq-ctl-label">Appearance</span></button><div class="amenu lookmenu" id="lookmenu"></div></div>${getapp}
        <div class="mq-pop"><button class="ghost sm profile" onclick="toggleProfileMenu(event)" title="Account" aria-label="Account"><span class="pavatar">${initial}</span></button><div class="amenu" id="profilemenu"></div></div>
      </div>
    </header>
    <main id="main">${inner}</main>
    <nav class="mq-bottom" id="marquee-bottom" aria-label="Primary">${marqueeBottomHtml()}</nav>
  </div>`);
  const q=/** @type {HTMLInputElement|null} */(document.getElementById("q"));if(q)q.placeholder=MARQUEE_SEARCH_PLACEHOLDER;
  wireSearchInput(q);restoreSearchFocus(search);navKeyboardWireOnce();marqueeWire();
  if(!LAYOUT_RECOMPOSING)pollActivity();
}
// Home: the shared Home regions in the viewer's own order (Continue watching
// leads by default), with each library preview as a row rather than a wall.
// catalogHomeBody is exactly that composition; reusing it is the point of
// contract §7.3. Its sidebar cache is inert here (no #pxlibs to fill).
function marqueeHomeBody(page){
  if(!page.previewsPending&&!page.previewsError){
    const signature=JSON.stringify((page.libs||[]).map(l=>[l.id,l.name,l.kind]));
    if(signature!==MARQUEE_LIB_SIGNATURE){MARQUEE_LIBRARIES=page.libs||[];MARQUEE_LIB_SIGNATURE=signature;marqueeFillNav();}
  }
  return `<div class="mq-home"><h1 class="mq-page-title">Home</h1>${catalogHomeBody(page)}</div>`;
}
function marqueeLibraryShell(model){return `<div class="mq-library">${classicLibraryShell(model)}</div>`;}
// ---- item detail: contract §5 hierarchy --------------------------------------
// Title · one metadata line · quality pills · Play/Resume and the secondary
// actions · one selection line · synopsis · then technical detail behind a
// disclosure. The nodes are the shared renderer's own, moved — never copied —
// so the version panels, PREPLAY pickers and subtitle closures the layout
// recompose keeps by identity are the same elements.
function marqueeDefaultTrack(tracks,selected){return tracks.find(t=>t.index===selected)||null;}
function marqueeSelectionFacts(file,multi){
  const facts=[];
  if(!file)return facts;
  const auds=file.audio_streams||[],subs=file.subtitle_streams||[];
  const defaults=file.playback_defaults||{},audioDefault=defaults.audio||{},subtitleDefault=defaults.subtitle||{};
  let selection=null;
  try{selection=prePlaySelection(playbackFileContextForFile(file));}catch(e){selection=null;}
  selection=selection||{audio:null,subtitle:null};
  if(auds.length){
    const chosen=selection.audio!=null?marqueeDefaultTrack(auds,selection.audio):null,fallback=marqueeDefaultTrack(auds,audioDefault.selected_index);
    facts.push(["Audio",chosen?audioFactLabel(chosen):auds.length<2?audioFactLabel(auds[0]):fallback?`Default · ${audioFactLabel(fallback)}`:"Default"]);
  }
  if(file.video_codec||subs.length){
    const chosen=selection.subtitle!=null&&selection.subtitle!==-1?marqueeDefaultTrack(subs,selection.subtitle):null,fallback=marqueeDefaultTrack(subs,subtitleDefault.selected_index);
    facts.push(["Subtitles",!subs.length?"None":selection.subtitle===-1?"Off":chosen?subFactLabel(chosen):fallback?`Default · ${subFactLabel(fallback)}`:"Default · Off"]);
  }
  if(multi)facts.push(["Version",[resLabel(file.width,file.height),codecLabel(file.video_codec)].filter(Boolean).join(" ")||file.filename||"Default"]);
  return facts;
}
function marqueeSelectionHtml(facts){
  return facts.map(([label,value])=>`<span class="mq-sel-fact"><span class="mq-sel-label">${esc(label)}</span> <span class="mq-sel-value">${esc(value)}</span></span>`).join("");
}
function marqueeQualityPills(file){
  if(!file)return "";
  let pills=specBadges(file);
  if(!/vbadge audio/.test(pills)){
    const defaults=file.playback_defaults&&file.playback_defaults.audio;
    const track=marqueeDefaultTrack(file.audio_streams||[],defaults?defaults.selected_index:null)||(file.audio_streams||[])[0];
    const chip=playbackAudioChip(track);
    if(chip)pills+=`<span class="vbadge audio" title="${esc(chip.full)}">${mediaIcon("audio")}${esc(chip.text)}</span>`;
  }
  return pills;
}
function marqueeItemBody(page){
  const template=document.createElement("template");
  template.innerHTML=classicItemBody(page);
  const root=template.content;
  const head=root.querySelector(".dhead");
  if(!head)return `<div class="mq-detail">${template.innerHTML}</div>`;
  const meta=head.querySelector(":scope > .chips");if(meta)meta.classList.add("mq-meta");
  const file=page.playable||page.best||null;
  // Quality pills sit under the metadata line, for the file Play will use.
  let pills=head.querySelector(":scope > .vbadges");
  if(file&&page.shape==="versions"){
    const markup=marqueeQualityPills(file);
    if(markup){
      if(!pills){pills=document.createElement("div");pills.className="vbadges";head.querySelector("h1")?.after(pills);}
      pills.innerHTML=markup;
    }
  }
  if(pills){
    pills.classList.add("mq-pills");pills.removeAttribute("style");
    const meta=head.querySelector(":scope > .chips");if(meta)meta.after(pills);
  }
  const actions=head.querySelector(":scope > .actions");
  const anchor=head.querySelector(":scope > .playinfo")||actions;
  // One selection line under the primary actions; it opens the picker that
  // already exists inside the technical details.
  const versions=Array.from(head.querySelectorAll(":scope > .version"));
  let after=anchor;
  if(anchor&&page.shape==="versions"&&file&&file.available&&versions.length){
    const line=document.createElement("button");
    line.type="button";line.className="mq-selection";line.setAttribute("data-marquee-selection","");
    line.setAttribute("onclick","marqueeOpenSelection(this)");
    line.innerHTML=marqueeSelectionHtml(marqueeSelectionFacts(file,!!page.multi))+`<span class="mq-sel-change" aria-hidden="true">Change</span>`;
    line.setAttribute("aria-label","Audio, subtitles and version — change");
    anchor.after(line);after=line;
  }
  const overview=head.querySelector(":scope > p.overview");
  if(overview&&after){
    // The synopsis's More button travels with it (itemOverviewHtml).
    const more=overview.nextElementSibling;
    after.after(overview);after=overview;
    if(more&&more.matches(".overview-more")){after.after(more);after=more;}
  }
  if(versions.length){
    const details=document.createElement("details");details.className="mq-tech";
    details.innerHTML=`<summary>Technical details</summary>`;
    for(const version of versions)details.append(version);
    if(after)after.after(details);else head.append(details);
  }
  return `<div class="mq-detail">${template.innerHTML}</div>`;
}
function marqueeOpenSelection(line){
  const details=/** @type {HTMLDetailsElement|null} */(line.closest(".dhead")?.querySelector(".mq-tech"));
  if(!details)return;
  details.open=true;
  const target=/** @type {HTMLElement|null} */(details.querySelector(".preplay select")||details.querySelector("summary"));
  if(target){target.scrollIntoView({block:"center",behavior:window.matchMedia("(prefers-reduced-motion: reduce)").matches?"instant":"smooth"});target.focus({preventScroll:true});}
}
// The selection line repeats what the pickers say, read back from them after
// a change, so the two can never disagree.
function marqueeRefreshSelection(){
  const line=document.querySelector(".mq-detail [data-marquee-selection]");if(!line)return;
  const details=line.closest(".dhead")?.querySelector(".mq-tech .preplay");if(!details)return;
  const read=(selector)=>{const select=/** @type {HTMLSelectElement|null} */(details.querySelector(selector));return select&&select.selectedOptions[0]?select.selectedOptions[0].textContent.trim():null;};
  for(const [label,selector] of [["Audio",'select[id^="pp-a-"]'],["Subtitles",'select[id^="pp-s-"]']]){
    const value=read(selector);if(value==null)continue;
    for(const fact of Array.from(line.querySelectorAll(".mq-sel-fact")))if(fact.querySelector(".mq-sel-label")?.textContent===label){const node=fact.querySelector(".mq-sel-value");if(node)node.textContent=value;}
  }
}
// ---- player chrome: quality pills and the playback-method badge ---------------
// Placement only. Everything shown is already on PLAYER; nothing here starts,
// changes or observes a session. The row rides in the title bar, so it shows
// and hides with the controls the bar already owns.
function marqueePlaybackMethod(player){
  if(!player||!player.method)return null;
  const reason=Array.isArray(player.reasons)&&player.reasons.length?String(player.reasons[0]):"";
  if(player.method==="direct_play")return {label:"Direct Play",tone:"ok",icon:"✓",reason:""};
  if(player.method==="remux")return {label:"Direct Stream",tone:"info",icon:"⇄",reason:""};
  if(player.method==="transcode")return {label:"Transcode",tone:"info",icon:"ⓘ",reason};
  return null;
}
function marqueePlayerFacts(){
  const bar=document.getElementById("pbar"),title=document.getElementById("playTitle");
  if(!bar||!title)return;
  let row=document.getElementById("mq-pfacts");
  if(layoutId()!=="marquee"||typeof PLAYER==="undefined"||!PLAYER){if(row)row.replaceChildren();return;}
  if(!row){row=document.createElement("div");row.id="mq-pfacts";row.className="mq-pfacts";title.after(row);}
  const method=marqueePlaybackMethod(PLAYER);
  // The badge is the way into Playback info's Overview, which says the same
  // method in the same words and glyph (design §3.1).
  const said=method?(method.reason?`${method.label} — ${method.reason}`:method.label):"";
  const badge=method?`<button type="button" class="mq-method mq-${method.tone}" aria-haspopup="dialog" aria-label="${esc(said)}. Open playback info" title="${esc(said)}" onclick="marqueeOpenPlaybackInfo()"><span aria-hidden="true">${method.icon}</span>${esc(method.label)}${method.reason?`<span class="mq-method-why">${esc(method.reason)}</span>`:""}</button>`:"";
  let pills="";
  try{pills=playerFactBadges();}catch(e){pills="";}
  const html=`${badge}${pills?`<span class="vbadges">${pills}</span>`:""}`;
  if(row.innerHTML===html)return;
  // The badge is rebuilt when its words change; a viewer on it stays on it.
  const focused=document.activeElement instanceof HTMLElement&&document.activeElement.classList.contains("mq-method")&&row.contains(document.activeElement);
  row.innerHTML=html;
  if(focused)/** @type {HTMLElement|null} */(row.querySelector(".mq-method"))?.focus({preventScroll:true});
}
function marqueeOpenPlaybackInfo(){
  if(typeof PI_PLAYER==="undefined")return;
  if(PI_PLAYER.open)playbackInfoGo(PI_PLAYER,"overview");else playbackInfoOpen(PI_PLAYER,"overview");
}
function marqueeDefaultPlaceholder(){
  const template=document.createElement("template");template.innerHTML=headerSearchHtml();
  const input=/** @type {HTMLInputElement|null} */(template.content.querySelector("input"));
  return input?input.placeholder:"";
}
// marquee-sheet-key-adapter:begin
// The one key this layout owns: Escape closes the phone Libraries sheet, as it
// does Catalog's. Nothing here decodes a playback or remote key, and it stands
// aside while the lightbox or a modal is open so one press closes one thing.
function marqueeOnKeydown(event){
  if(layoutId()!=="marquee"||event.key!=="Escape")return;
  const modal=document.getElementById("modal");
  if(lightboxOpen()||(modal&&modal.classList.contains("open")))return;
  const shell=document.querySelector("[data-layout-shell]");
  if(shell&&shell.classList.contains("mq-open")){event.preventDefault();marqueeToggleSheet(null);}
}
function marqueeSheetKey(on){
  if(on)document.addEventListener("keydown",marqueeOnKeydown);
  else document.removeEventListener("keydown",marqueeOnKeydown);
}
// marquee-sheet-key-adapter:end
function marqueeOnChange(event){
  const target=/** @type {HTMLElement|null} */(event.target instanceof HTMLElement?event.target:null);
  if(layoutId()==="marquee"&&target&&target.closest(".mq-detail .preplay"))marqueeRefreshSelection();
}
// Tab reaches Scroll right before the posters scroll it away. Shift+Tab
// reaches Scroll left from the other end. Keep focus when a button vanishes.
function marqueeRailArrows(box,focused){
  const left=box.querySelector(".railarrow.l"),right=box.querySelector(".railarrow.r");
  if(!left||!right)return;
  if(box.firstElementChild===left){box.prepend(right);box.append(left);}
  if(focused!==right&&focused!==left)return;
  const canLeft=box.classList.contains("can-l"),canRight=box.classList.contains("can-r");
  if(!canLeft&&!canRight){
    // A rail may start with an unlinked Coming soon title. Prefer its
    // first live control. A wholly informational row can still keep focus.
    const strip=/** @type {HTMLElement|null} */(box.querySelector(".rowscroll"));
    if(!strip)return;
    const item=/** @type {HTMLElement|null} */(strip.querySelector('a[href],button:enabled,[tabindex="0"]'));
    if(!item)strip.tabIndex=-1;
    (item||strip).focus({preventScroll:true});
  }else if(focused===right&&!canRight)left.focus({preventScroll:true});
  else if(focused===left&&!canLeft)right.focus({preventScroll:true});
}
// Native Tab scrolling may leave part of the control beyond a strip's edge.
// Honour the strip and document scroll padding without changing the tab order.
function marqueeRevealFocus(event){
  const target=event.type==="resize"?document.activeElement:event.target;
  if(!(target instanceof HTMLElement)||!target.matches(":focus-visible"))return;
  // A Cluster repaint removes the old input before restoring focus with
  // preventScroll. Only reveal controls when moving between live elements.
  if(target.closest(".mq-home .railbox,.settabs")||
     (event.relatedTarget&&target.closest("#main .clusterwrap")&&window.matchMedia("(max-width:839px)").matches)){
    target.scrollIntoView({block:"nearest",inline:"nearest"});
  }
}
// Everything Marquee attaches outside its own chrome is attached on its first
// paint and released by leave(), so another layout runs with none of it.
function marqueeWire(){
  if(MARQUEE_WIRING)return;
  marqueeSheetKey(true);
  document.addEventListener("change",marqueeOnChange);
  document.addEventListener("focusin",marqueeRevealFocus);
  window.addEventListener("resize",marqueeRevealFocus);
  // The title bar becomes visible when the player drops its idle class; that
  // is the moment the facts must be current. The observer reads, never writes,
  // the player's own elements.
  // The title, the quality readout and the info panel are rewritten by the
  // player as the decision and the first frames arrive, so they are watched too.
  let observer=null;
  const player=document.getElementById("player");
  if(player&&typeof MutationObserver==="function"){
    observer=new MutationObserver(()=>{if(layoutId()==="marquee"&&!player.classList.contains("idle"))marqueePlayerFacts();});
    observer.observe(player,{attributes:true,attributeFilter:["class"]});
    for(const id of ["playTitle","pbqualitycurrent","pinfo"]){const node=document.getElementById(id);if(node)observer.observe(node,{childList:true,characterData:true,subtree:true});}
  }
  MARQUEE_WIRING={observer};
}
// Called by applyLayout() when the layout stops being Marquee, before the next
// layout's chrome is composed around the kept #main and header search.
function marqueeLeave(){
  const root=document.documentElement;
  root.classList.remove("mq-sheet-open");
  delete root.dataset.marqueeSurface;
  if(MARQUEE_WIRING){
    marqueeSheetKey(false);
    document.removeEventListener("change",marqueeOnChange);
    document.removeEventListener("focusin",marqueeRevealFocus);
    window.removeEventListener("resize",marqueeRevealFocus);
    if(MARQUEE_WIRING.observer)MARQUEE_WIRING.observer.disconnect();
    MARQUEE_WIRING=null;
  }
  const row=document.getElementById("mq-pfacts");if(row)row.remove();
  const q=/** @type {HTMLInputElement|null} */(document.getElementById("q"));
  if(q&&MARQUEE_SEARCH_RESTORE!==null&&q.placeholder===MARQUEE_SEARCH_PLACEHOLDER)q.placeholder=MARQUEE_SEARCH_RESTORE;
  MARQUEE_SEARCH_RESTORE=null;
}
function marqueeStickyFloor(){
  const top=document.querySelector(".mq-top");if(!top)return 0;
  const position=getComputedStyle(top).position;
  if(position!=="sticky"&&position!=="fixed")return 0;
  return Math.max(0,top.getBoundingClientRect().bottom);
}
LAYOUTS.marquee={name:"Marquee",surfaces:["desktop","mobile","tv"],chrome:marqueeChrome,views:{home:marqueeHomeBody,item:marqueeItemBody,library:{shell:marqueeLibraryShell}},navChanged:marqueeNavChanged,libsChanged:marqueeLibsChanged,stickyFloor:marqueeStickyFloor,leave:marqueeLeave};
