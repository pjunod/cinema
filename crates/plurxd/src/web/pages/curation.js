"use strict";
// ---- custom tags, saved rows and Home order (CUSTOM-TAGS-PLAN.md §5) --------
// Tags are the reader's own labels on titles (household or private), rows are
// saved rules over them, and Home is drawn in the order the reader chose. The
// server decides who may see and change what; this file only draws it.

const CURATION={tags:null,at:0,canManage:false};
const TAG_SWATCH={violet:"#a78bfa",blue:"#60a5fa",teal:"#2dd4bf",green:"#4ade80",lime:"#a3e635",
  amber:"#fbbf24",orange:"#fb923c",red:"#f87171",pink:"#f472b6",slate:"#94a3b8"};
const HOME_BUILTIN=["continue_watching","next_up","binging","watchlist","favorites","recently_added","coming_soon","shortcuts"];
const HOME_BUILTIN_NAMES={continue_watching:"Continue watching",next_up:"Next up",binging:"Binging",watchlist:"Watchlist",
  favorites:"Favorites",recently_added:"Recently added",coming_soon:"Coming soon",shortcuts:"Shortcuts"};
const HOME_DESTINATIONS={"dest:live_tv":{title:"Live TV",feature:"live-tv",href:"#/live-tv"},
  "dest:recordings":{title:"Recordings",feature:"recordings",href:"#/recordings"},
  "dest:channels":{title:"Library channels",feature:"library-channels",href:"#/library-channels"}};
const HOME_PLACES=[["off","Off"],["shortcut","Shortcut"],["row","Row"]];
// Per person: the next account signed in on this browser must not paint in
// the previous one's order.
function homeOrderKey(){return `plurx.home.order.v2.${ME&&ME.id!=null?ME.id:"anon"}`;}
/** @param {string} id */
function dialogById(id){return /** @type {HTMLDialogElement|null} */(document.getElementById(id));}
/** @param {string} id */
function fieldValue(id){const el=/** @type {HTMLInputElement|HTMLSelectElement|null} */(document.getElementById(id));return el?el.value:"";}
/** @param {ParentNode} root @param {string} selector */
function inputIn(root,selector){return /** @type {HTMLInputElement|null} */(root.querySelector(selector));}
/** @param {ParentNode} root @param {string} selector */
function inputsIn(root,selector){return /** @type {NodeListOf<HTMLInputElement>} */(root.querySelectorAll(selector));}
const LOCK_ICON=`<svg class="tag-lock" width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" aria-label="Only you"><rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/></svg>`;

async function curationTags(force){
  if(!force&&CURATION.tags&&Date.now()-CURATION.at<30000) return CURATION.tags;
  const r=await api("/tags");
  CURATION.tags=r.tags||[];CURATION.canManage=!!r.can_manage_household;CURATION.at=Date.now();
  return CURATION.tags;
}
function tagChip(t,extra=""){
  const color=TAG_SWATCH[t.color]||TAG_SWATCH.slate;
  return `<span class="tag-chip${t.archived?" archived":""}" style="--tag:${color}"><span class="tag-dot" aria-hidden="true"></span>${t.scope==="private"?LOCK_ICON:""}${esc(t.name)}${extra}</span>`;
}

// ---- Home ------------------------------------------------------------------
// The keys Home draws, in order. The server's answer wins; before it lands the
// last answer this browser saw is used, so a rearranged Home does not paint in
// the default order first and then jump. With neither, only the built-ins are
// drawn until the answer arrives — which libraries are rows is not yet known —
// and if it cannot arrive, every library is, as on a Home nobody arranged.
function homeOrder(p){
  if(p.homeRows&&Array.isArray(p.homeRows.layout)) return p.homeRows.layout.map(e=>e.key);
  try{const cached=JSON.parse(localStorage.getItem(homeOrderKey())||"null");if(Array.isArray(cached))return cached;}catch(e){/* storage may be unavailable */}
  return p.rowsError?HOME_BUILTIN.concat((p.libs||[]).map(l=>`library:${l.id}`)):HOME_BUILTIN;
}
function homeRowRail(id,row){
  const head=`${esc(row.title)} <a class="muted" style="font-size:12px" href="#/row/${Number(id)}">· see all (${Number(row.total)||0})</a>`;
  const more=row.total>row.items.length?`<a class="seeall" href="#/row/${Number(id)}">See all</a>`:"";
  return rail(head,row.items.map(i=>card(i)).join("")+more,"row");
}
// One local library's row, drawn the way the layout draws libraries. A library
// with no titles has no row.
function homeLibraryShelf(p,key,libraryRow){
  const s=(p.sections||[]).find(section=>`library:${section.key}`===key);
  if(!s||!s.items.length) return "";
  return libraryRow({title:esc(s.name),href:s.href,total:s.total,photos:s.items.some(i=>i.kind==="photo"),
    wall:()=>grid(s.items),cards:()=>s.items.map(i=>card(i)).join("")});
}
function homeSharedShelf(p,key,libraryRow){
  const shared=p.shared&&p.shared[key];
  const entry=p.homeRows&&(p.homeRows.layout||[]).find(e=>e.key===key);
  if(!entry||!shared||!shared.items) return "";
  try{
    const cards=shared.items.map(item=>sharedCatalogueItemHtml(item,shared.ref,p.sharedCapture)).join("");
    return libraryRow({title:esc(shared.name||"Shared library")+sharedCatalogueSourcePill(`From ${entry.source_name}`),
      href:sharedCatalogueHref(shared.ref,"library"),total:shared.total,photos:false,
      wall:()=>`<div class="grid shared-grid">${cards}</div>`,cards:()=>cards});
  }catch(e){return "";}  // A Source that changed under the page draws nothing.
}
// A Shortcuts tile is a picture of what it opens (HOME-LIBRARY-PLACEMENT.md
// §2.1): the newest titles' artwork under its name, or its icon when there
// is none.
const HOME_TILE_ICONS={
  library:'<rect x="4" y="4" width="4" height="16" rx="1"/><rect x="10" y="4" width="4" height="16" rx="1"/><path d="M17 6l3 13"/>',
  row:'<rect x="4" y="4" width="7" height="7" rx="1.5"/><rect x="13" y="4" width="7" height="7" rx="1.5"/><rect x="4" y="13" width="7" height="7" rx="1.5"/><rect x="13" y="13" width="7" height="7" rx="1.5"/>',
  "dest:live_tv":'<rect x="3" y="7" width="18" height="12" rx="2"/><path d="M8 3l4 4 4-4"/>',
  "dest:recordings":'<circle cx="12" cy="12" r="8"/><circle cx="12" cy="12" r="3" fill="currentColor"/>',
  "dest:channels":'<path d="M4 7h16M4 12h16M4 17h10"/>'};
const HOME_TILE_POSTERS=["movie","show","book","audiobook"];
// A title's picture for a tile, or "" when it has none: its poster where
// posters stand side by side, otherwise its wide picture, and the other where
// that one is missing.
function homeTileSource(it){
  const poster=(typeof gridPosterSource==="function"?gridPosterSource(it):it.poster)||"";
  const src=(HOME_TILE_POSTERS.includes(it.kind)?poster||it.backdrop:it.backdrop||poster)
    ||(it.kind==="photo"?`/api/v1/items/${Number(it.id)}/photo?size=thumb`:"");
  return src?`<img loading="lazy" decoding="async" src="${esc(tok(src))}" alt="">`:"";
}
// The same choice for a shared title, drawn from its Source.
function homeSharedTileSource(shared,capture){
  return item=>{
    const wide=!HOME_TILE_POSTERS.includes(item.kind);
    return SHARED_ARTWORK.markup(item,shared.ref,capture,wide)||SHARED_ARTWORK.markup(item,shared.ref,capture,!wide);
  };
}
// The pictures a tile shows, newest first: up to three posters side by side
// when the newest title with artwork has a poster, otherwise that one picture.
function homeTileArt(items,source=homeTileSource){
  const drawn=[];
  for(const it of items||[]){
    let html="";
    try{html=source(it);}catch(e){/* A Source that changed under the page: no picture. */}
    if(!html) continue;
    const poster=HOME_TILE_POSTERS.includes(it.kind);
    if(!drawn.length&&!poster) return [html];
    if(poster) drawn.push(html);
    if(drawn.length===3) break;
  }
  return drawn;
}
function homeTileCount(total){
  const n=Number(total);
  return Number.isSafeInteger(n)&&n>0?`${n.toLocaleString()} ${n===1?"title":"titles"}`:"";
}
// What one Shortcuts tile says, shows and opens, or null when it cannot be opened.
function homeShortcut(p,s){
  if(s.kind==="library"){
    const library=(p.libs||[]).find(l=>l.id===s.library_id);
    const section=(p.sections||[]).find(x=>x.key===String(s.library_id));
    return {title:s.title||(library&&library.name)||"Library",sub:"On this server",href:`#/library/${Number(s.library_id)}`,
      icon:"library",art:homeTileArt(section&&section.items)};
  }
  if(s.kind==="shared_library"){
    const shared=p.shared&&p.shared[s.key];
    if(!shared) return null;
    return {title:shared.name||s.source_name,sub:shared.name?`From ${s.source_name}`:"",href:sharedCatalogueHref(shared.ref,"library"),
      icon:"library",art:homeTileArt(shared.items,homeSharedTileSource(shared,p.sharedCapture))};
  }
  if(s.kind==="destination"){
    const d=HOME_DESTINATIONS[s.key];
    return d&&featureVisible(d.feature)?{title:d.title,sub:"",href:d.href,icon:s.key,art:[]}:null;
  }
  if(s.kind!=="row") return null;
  const row=p.homeRows&&p.homeRows.rows&&p.homeRows.rows[s.row_id];
  return {title:s.title,sub:homeTileCount(row&&row.total),href:`#/row/${Number(s.row_id)}`,icon:"row",art:homeTileArt(row&&row.items)};
}
function homeShortcutTile(t){
  const picture=t.art.length
    ?`<span class="shortcut-art" data-count="${t.art.length}" aria-hidden="true">${t.art.join("")}</span>`
    :`<svg class="shortcut-icon" aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">${HOME_TILE_ICONS[t.icon]||HOME_TILE_ICONS.library}</svg>`;
  return `<a class="shortcut-tile${t.art.length?"":" shortcut-plain"}" href="${esc(t.href)}">${picture}<span class="shortcut-label"><strong>${esc(t.title)}</strong>${t.sub?`<span>${esc(t.sub)}</span>`:""}</span></a>`;
}
function homeShortcutsRail(p){
  const tiles=((p.homeRows&&p.homeRows.shortcuts)||[]).map(s=>homeShortcut(p,s)).filter(Boolean);
  return tiles.length?rail("Shortcuts",tiles.map(homeShortcutTile).join(""),"shortcuts"):"";
}
// Every Home layout's shelves, in the reader's order, one region slot each.
// A slot is emitted even when empty so a region that lands later (lists,
// Coming soon, a library, a custom row) has its place to paint into.
function homeRegions(p,libraryRow){
  const hub=k=>(p.hubs&&p.hubs[k])||[];
  const lists=p.lists||{};
  const listRail=(key,heading)=>(lists[key]||[]).length
    ? rail(heading,lists[key].map(i=>card(i)).join("")+`<a class="seeall" href="#/list/${key}">See all</a>`,"list") : "";
  const soon=(p.soon&&p.soon.entries&&p.soon.entries.length)?rail("Coming soon",p.soon.entries.map(comingCard).join("")):"";
  const shelves={
    continue_watching:["hubs",hub("continue_watching").length?rail("Continue watching",hub("continue_watching").map(i=>card(i,true)).join(""),"watch"):""],
    next_up:["hubs",hub("next_up").length?rail("Next up",hub("next_up").map(i=>card(i,true)).join(""),"watch"):""],
    // The binge plans rail: drawn only while the person has a plan or an
    // invitation, and only when the server supports binge plans.
    binging:["binge",bingeRailHtml(p.binge)],
    watchlist:["hubs",listRail("watchlist","Watchlist")],
    favorites:["hubs",listRail("favorite","Favorites")],
    recently_added:["hubs",hub("recently_added").length?rail("Recently added",hub("recently_added").map(i=>card(i)).join("")):""],
    coming_soon:["soon",soon],
  };
  const lead=installBannerHtml()+(p.hubsError?`<div class="hint">Home recommendations are unavailable right now.</div>`:"")
    +`<div class="home-customize"><button class="ghost sm" onclick="openCustomizeHome()">Customize Home</button></div>`;
  const rowsStatus=p.rowsError?`<div class="hint">Custom rows and Home order are unavailable right now.</div>`:"";
  const slot=(region,key,html)=>`<div data-home-region="${region}" data-home-slot="${key}">${html}</div>`;
  let out=slot("hubs","lead",lead)+slot("rows","status",rowsStatus);
  // Keys without a shelf here (the server's compatibility `libraries` entry
  // among them) draw nothing.
  for(const key of homeOrder(p)){
    if(shelves[key]) out+=slot(shelves[key][0],key,shelves[key][1]);
    else if(key==="shortcuts") out+=slot("rows",key,homeShortcutsRail(p));
    else if(key.startsWith("library:")) out+=slot("previews",key,homeLibraryShelf(p,key,libraryRow));
    else if(key.startsWith("shared:")) out+=slot("shared",key,homeSharedShelf(p,key,libraryRow));
    else if(/^row:\d+$/.test(key)){
      const id=key.slice(4),row=p.homeRows&&p.homeRows.rows&&p.homeRows.rows[id];
      out+=slot("rows",key,row?homeRowRail(id,row):"");
    }
  }
  // Previews only matter to someone who has a library on Home as a row.
  const placed=homeOrder(p).some(key=>key.startsWith("library:"));
  const libraries=placed&&p.previewsPending?`<div class="empty">Loading library previews…</div>`
    :placed&&p.previewsError?`<div class="empty">Library previews are unavailable right now.</div>`
    :p.libs.length?""
    :`<div class="empty">No libraries yet.${ME&&ME.is_admin?' Add one in <a href="#/settings/libraries">Settings</a>.':""}</div>`;
  return out+slot("previews","status",libraries);
}
// Called when /home/rows lands: remember the order, and say whether what is
// on screen was drawn in a different one (then the page is redrawn whole).
function homeRowsArrived(p,value){
  const before=homeOrder(p).join(",");
  p.homeRows=value;
  try{localStorage.setItem(homeOrderKey(),JSON.stringify((value.layout||[]).map(e=>e.key)));}catch(e){/* best effort */}
  return homeOrder(p).join(",")!==before;
}

// ---- Customize Home ----------------------------------------------------------
let HOME_EDIT=null;
function curationDialog(id,title,body){
  document.getElementById(id)?.remove();
  const d=document.createElement("dialog");d.id=id;d.className="card curation-dialog";
  d.setAttribute("aria-labelledby",`${id}-title`);
  d.innerHTML=`<div class="row" style="justify-content:space-between;align-items:center"><h2 id="${id}-title">${esc(title)}</h2><button class="ghost sm" aria-label="Close" onclick="this.closest('dialog').close()">✕</button></div><div class="curation-body">${body}</div>`;
  const close=()=>d.close();window.addEventListener("hashchange",close);
  d.addEventListener("close",()=>{window.removeEventListener("hashchange",close);d.remove();});
  document.body.appendChild(d);d.showModal();return d;
}
async function openCustomizeHome(){
  const d=curationDialog("customize-home","Customize Home",`<p class="muted">Loading…</p>`);
  try{
    const r=await api("/home/layout");
    if(!d.open)return;
    HOME_EDIT={entries:r.entries.map(e=>({key:e.key,hidden:!!e.hidden})),shortcuts:(r.shortcuts||[]).slice(),
      libraries:r.libraries||[],destinations:r.destinations||[],sharedNames:{},tab:"rows",
      rows:r.rows||[],canManage:r.can_manage_household,isAdmin:r.is_admin,source:r.source};
    paintCustomizeHome();
    homeEditNames(HOME_EDIT);
  }catch(e){if(d.isConnected)d.querySelector(".curation-body").textContent=e.message;}
}
// Shared libraries carry no name here: ask their Sources, and show the Source's
// name alone until one answers.
function homeEditNames(edit){
  const imports=[...new Set(edit.libraries.filter(l=>l.scope==="shared").map(l=>l.import_id))];
  if(!imports.length)return;
  const capture={generation:PAGE_RENDER_GENERATION,auth:AUTH_GENERATION,token:TOKEN,origin:API,route:location.hash};
  void sharedCatalogueNames(imports,capture,(key,name)=>{
    if(HOME_EDIT!==edit)return;
    edit.sharedNames[key]=name;paintCustomizeHome();
  }).catch(()=>{ /* Each share keeps its server's name. */ });
}
// A library's place is not stored: it follows from the layout.
function homePlace(edit,key){
  if(edit.shortcuts.includes(key))return "shortcut";
  const entry=edit.entries.find(e=>e.key===key);
  return entry&&!entry.hidden?"row":"off";
}
function homeSetPlace(edit,key,place){
  let entry=edit.entries.find(e=>e.key===key);
  if(!entry){entry={key,hidden:true};edit.entries.push(entry);}
  entry.hidden=place!=="row";
  if(place!=="shortcut")edit.shortcuts=edit.shortcuts.filter(k=>k!==key);
  else if(!edit.shortcuts.includes(key))edit.shortcuts.push(key);
}
// The Rows list: everything with an entry, except libraries that are not rows.
function homeListed(edit,entry){
  return !/^(library|shared):/.test(entry.key)||homePlace(edit,entry.key)==="row";
}
function homeLibraryName(library){
  return library.scope==="shared"?HOME_EDIT.sharedNames[library.key]||library.source_name:library.name;
}
function homeEntryLabel(key){
  if(HOME_BUILTIN_NAMES[key]) return [HOME_BUILTIN_NAMES[key],"built-in",null];
  const library=HOME_EDIT.libraries.find(l=>l.key===key);
  if(library) return [homeLibraryName(library),library.scope==="shared"?`shared library · From ${library.source_name}`:"library",null];
  const row=HOME_EDIT.rows.find(r=>`row:${r.id}`===key);
  return row?[row.title,row.scope==="household"?"household row":"my row",row]:[key,"",null];
}
// Home leaves out a custom row that matches nothing, so this panel is where
// it says so, and why: the tags its rule needs that no title carries yet.
function homeRowEmptyNote(row,hidden){
  if(row.matching!==0)return "";
  const tags=row.empty_tags||[];
  const link=t=>`<a href="#/tag/${t.id}${t.editable?"/suggested":""}" onclick="this.closest('dialog').close()">${esc(t.name)}</a>`;
  const why=tags.length?`no titles are tagged ${tags.map(link).join(", ")} yet`
    :"no playable titles match its rule";
  return `<span class="home-entry-empty">${hidden?"Empty":"Empty, so not on Home"}: ${why}.</span>`;
}
// `data-home-focus` names a control across repaints, so the keyboard keeps its
// place after a change.
function homeButton(focus,label,call,{disabled=false,aria="",pressed=null,cls="ghost sm"}={}){
  return `<button type="button" class="${cls}" data-home-focus="${esc(focus)}"${aria?` aria-label="${esc(aria)}"`:""}${pressed===null?"":` aria-pressed="${pressed}"`}${disabled?" disabled":""} onclick="${esc(call)}">${label}</button>`;
}
function homeMoveButtons(focus,label,first,last,call){
  return homeButton(`${focus}:up`,"↑",`${call},-1)`,{disabled:first,aria:`Move ${label} up`})
    +homeButton(`${focus}:down`,"↓",`${call},1)`,{disabled:last,aria:`Move ${label} down`});
}
function homeRowsTab(){
  const listed=HOME_EDIT.entries.map((e,i)=>({e,i})).filter(({e})=>homeListed(HOME_EDIT,e));
  const rows=listed.map(({e,i},at)=>{
    const [label,kind,row]=homeEntryLabel(e.key);
    return `<li class="home-entry${e.hidden?" hidden-entry":""}">
      <span class="home-entry-name">${esc(label)} <span class="muted">${esc(kind)}</span>${row?homeRowEmptyNote(row,e.hidden):""}</span>
      <span class="row" style="gap:4px">
        ${homeMoveButtons(e.key,label,at===0,at===listed.length-1,`moveHomeEntry(${i}`)}
        <label class="row" style="gap:4px"><input type="checkbox" data-home-focus="${esc(e.key)}:show" ${e.hidden?"":"checked"} onchange="showHomeEntry(${i},this.checked)">Show</label>
        ${row&&row.editable?`<button class="ghost sm" onclick="openRowEditor(${row.id})">Edit</button>`:""}
      </span></li>`;
  }).join("");
  const source=HOME_EDIT.source==="household"?"You are using the household default.":HOME_EDIT.source==="user"?"This is your own arrangement.":"This is the standard Home.";
  return `<p class="muted">${source} Hidden rows stay here so you can bring them back.</p><ol class="home-entries">${rows}</ol>`;
}
function homeLibrariesTab(){
  const groups=new Map();
  for(const library of HOME_EDIT.libraries){
    const id=library.scope==="shared"?library.import_id:"";
    if(!groups.has(id))groups.set(id,{title:library.scope==="shared"?`From ${library.source_name}`:"On this server",libraries:[]});
    groups.get(id).libraries.push(library);
  }
  const places=Array.from(groups.values()).map(group=>`<h3 class="home-part">${esc(group.title)}</h3><ul class="home-entries">${group.libraries.map(library=>{
    const name=homeLibraryName(library),place=homePlace(HOME_EDIT,library.key);
    return `<li class="home-entry"><span class="home-entry-name">${esc(name)}</span><span class="home-places" role="group" aria-label="${esc(name)} on Home">${HOME_PLACES.map(([value,label])=>
      homeButton(`${library.key}:${value}`,label,`placeHomeLibrary(${JSON.stringify(library.key)},'${value}')`,{pressed:place===value})).join("")}</span></li>`;
  }).join("")}</ul>`).join("");
  const n=HOME_EDIT.shortcuts.length;
  const shortcuts=HOME_EDIT.shortcuts.map((key,i)=>{
    const destination=HOME_DESTINATIONS[key];
    const [label,kind]=destination?[destination.title,featureVisible(destination.feature)?"":"not available right now"]:homeEntryLabel(key);
    return `<li class="home-entry"><span class="home-entry-name">${esc(label)} <span class="muted">${esc(kind)}</span></span><span class="row" style="gap:4px">
      ${homeMoveButtons(`shortcut:${key}`,label,i===0,i===n-1,`moveHomeShortcut(${i}`)}
      ${homeButton(`shortcut:${key}:remove`,"✕",`removeHomeShortcut(${i})`,{aria:`Remove ${label} from Shortcuts`})}</span></li>`;
  }).join("");
  const offered=HOME_EDIT.destinations.filter(key=>HOME_DESTINATIONS[key]&&featureVisible(HOME_DESTINATIONS[key].feature))
    .map(key=>[key,HOME_DESTINATIONS[key].title])
    .concat(HOME_EDIT.rows.map(r=>[`row:${r.id}`,r.title]))
    .filter(([key])=>!HOME_EDIT.shortcuts.includes(key));
  return `<p class="muted">Row gives a library its own poster row on Home. Shortcut puts a tile for it in the Shortcuts row. Off leaves it in Libraries.</p>
    ${HOME_EDIT.libraries.length?`<div class="row home-set-all"><span>Set all libraries to</span>${HOME_PLACES.map(([value,label])=>homeButton(`all:${value}`,label,`placeAllHomeLibraries('${value}')`)).join("")}</div>`:""}
    ${places}
    <h3 class="home-part">In the Shortcuts row</h3>
    ${n?`<ol class="home-entries">${shortcuts}</ol>`:`<p class="muted">Nothing yet.</p>`}
    ${offered.length?`<label>Add a shortcut <select data-home-focus="add-shortcut" onchange="addHomeShortcut(this.value)"><option value="">Choose…</option>${offered.map(([key,label])=>`<option value="${esc(key)}">${esc(label)}</option>`).join("")}</select></label>`:""}
    <p class="muted">A shortcut can be a library, Live TV, Recordings, Library channels or one of your rows.</p>`;
}
function paintCustomizeHome(){
  const d=dialogById("customize-home");if(!d||!HOME_EDIT)return;
  const focus=/** @type {HTMLElement|null} */(document.activeElement)?.dataset?.homeFocus;
  const rows=HOME_EDIT.tab!=="libraries";
  const tab=(id,label)=>homeButton(`tab:${id}`,label,`showHomeTab('${id}')`,{pressed:rows===(id==="rows")});
  const body=d.querySelector(".curation-body");
  body.innerHTML=`<div class="home-tabs" role="group" aria-label="Customize">${tab("rows","Rows")}${tab("libraries","Libraries")}</div>
    ${rows?homeRowsTab():homeLibrariesTab()}
    <div class="row" style="gap:8px;flex-wrap:wrap;margin-top:12px">
      ${rows?`<button onclick="openRowEditor()">Add a row</button>
      <a class="ghost sm" href="#/tags" onclick="this.closest('dialog').close()">Manage tags</a>`:""}
      <span style="flex:1"></span>
      ${HOME_EDIT.source==="user"?`<button class="ghost" onclick="resetHomeLayout()">Reset</button>`:""}
      ${HOME_EDIT.isAdmin?`<button class="ghost" onclick="saveHomeLayout(true)">Save as household default</button>`:""}
      <button onclick="saveHomeLayout(false)">Save</button>
    </div><p id="customize-home-error" role="status"></p>`;
  if(focus) Array.from(/** @type {NodeListOf<HTMLElement>} */(body.querySelectorAll("[data-home-focus]"))).find(el=>el.dataset.homeFocus===focus)?.focus();
}
function showHomeTab(tab){HOME_EDIT.tab=tab;paintCustomizeHome();}
function showHomeEntry(i,show){
  const entry=HOME_EDIT.entries[i];
  if(/^(library|shared):/.test(entry.key))homeSetPlace(HOME_EDIT,entry.key,show?"row":"off");
  else entry.hidden=!show;
  paintCustomizeHome();
}
function placeHomeLibrary(key,place){homeSetPlace(HOME_EDIT,key,place);paintCustomizeHome();}
function placeAllHomeLibraries(place){
  for(const library of HOME_EDIT.libraries)homeSetPlace(HOME_EDIT,library.key,place);
  paintCustomizeHome();
}
function addHomeShortcut(key){
  if(!key||HOME_EDIT.shortcuts.includes(key))return;
  HOME_EDIT.shortcuts.push(key);paintCustomizeHome();
}
// A library taken out of Shortcuts is Off: its entry is already hidden.
function removeHomeShortcut(i){HOME_EDIT.shortcuts.splice(i,1);paintCustomizeHome();}
function moveHomeShortcut(i,step){
  const s=HOME_EDIT.shortcuts,j=i+step;if(j<0||j>=s.length)return;
  [s[i],s[j]]=[s[j],s[i]];paintCustomizeHome();
}
// Moves past library entries the Rows list does not show.
function moveHomeEntry(i,step){
  const e=HOME_EDIT.entries;let j=i+step;
  while(j>=0&&j<e.length&&!homeListed(HOME_EDIT,e[j]))j+=step;
  if(j<0||j>=e.length)return;
  [e[i],e[j]]=[e[j],e[i]];paintCustomizeHome();
}
// The household default can only place household rows: the admin's own private
// rows stay in their own layout, not everyone's.
function homeLayoutBody(edit,household){
  const privateKeys=new Set(household?edit.rows.filter(r=>r.scope==="private").map(r=>`row:${r.id}`):[]);
  return {entries:edit.entries.filter(e=>!privateKeys.has(e.key)),shortcuts:edit.shortcuts.filter(k=>!privateKeys.has(k))};
}
async function saveHomeLayout(household){
  const d=dialogById("customize-home");
  try{
    await api(household?"/home/default-layout":"/home/layout",{method:"PUT",body:homeLayoutBody(HOME_EDIT,household)});
    if(d)d.close();toast(household?"Household default saved":"Home saved");
    if(location.hash==="#/"||location.hash===""||location.hash==="#") render();
  }catch(e){const el=d&&d.querySelector("#customize-home-error");if(el)el.textContent=e.message;}
}
async function resetHomeLayout(){
  try{await api("/home/layout",{method:"DELETE"});dialogById("customize-home")?.close();toast("Home reset");render();}
  catch(e){toast(e.message);}
}

// ---- row editor --------------------------------------------------------------
let ROW_EDIT=null;
async function openRowEditor(rowId){
  if(ROW_EDIT?.saving)return;
  const [tags,libs]=await Promise.all([curationTags(true),libsCached()]);
  if(ROW_EDIT?.saving||!dialogById("customize-home")?.open)return;
  const existing=rowId?(HOME_EDIT&&HOME_EDIT.rows||[]).find(r=>r.id===rowId):null;
  const spec=existing?JSON.parse(JSON.stringify(existing.spec)):{all_of:[],any_of:[],none_of:[],libraries:[],kinds:[],sort:"recently_tagged",unwatched:"first"};
  // A deleted tag's condition matches nothing; editing the row drops it.
  const known=new Set(tags.map(t=>t.id));
  for(const g of ["all_of","any_of","none_of"]) spec[g]=(spec[g]||[]).filter(t=>t.tag==null||known.has(t.tag));
  ROW_EDIT={id:rowId||null,title:existing?existing.title:"",scope:existing?existing.scope:"private",spec,tags:tags.filter(t=>!t.archived),libs,saving:false};
  const d=curationDialog("row-editor",rowId?"Edit row":"New row","");
  paintRowEditor(d);
}
function rowTermGroup(group,label){
  const on=new Set((ROW_EDIT.spec[group]||[]).filter(t=>t.tag!=null).map(t=>t.tag));
  const genres=(ROW_EDIT.spec[group]||[]).filter(t=>t.genre!=null).map(t=>t.genre);
  return `<fieldset class="row-group"><legend>${label}</legend>
    <div class="row" style="flex-wrap:wrap;gap:6px">${ROW_EDIT.tags.map(t=>`<label class="tag-pick"><input type="checkbox" ${on.has(t.id)?"checked":""} onchange="toggleRowTerm('${group}',${t.id},this.checked)">${tagChip(t)}</label>`).join("")||'<span class="muted">No tags yet.</span>'}</div>
    <label class="muted">Genres (comma separated) <input value="${esc(genres.join(", "))}" onchange="setRowGenres('${group}',this.value)"></label></fieldset>`;
}
function paintRowEditor(d){
  d=d||dialogById("row-editor");if(!d||!ROW_EDIT)return;
  const s=ROW_EDIT.spec,opt=(v,l,cur)=>`<option value="${v}"${v===cur?" selected":""}>${l}</option>`;
  const libs=new Set(s.libraries||[]),kinds=new Set(s.kinds||[]);
  d.querySelector(".curation-body").innerHTML=`
    <label>Row title <input id="row-title" maxlength="80" value="${esc(ROW_EDIT.title)}" oninput="ROW_EDIT.title=this.value"></label>
    ${rowTermGroup("all_of","Must have all of")}${rowTermGroup("any_of","Has any of")}${rowTermGroup("none_of","Leave out")}
    <fieldset class="row-group"><legend>Where</legend><div class="row" style="flex-wrap:wrap;gap:10px">
      ${ROW_EDIT.libs.map(l=>`<label class="row" style="gap:4px"><input type="checkbox" ${libs.has(l.id)?"checked":""} onchange="toggleRowList('libraries',${l.id},this.checked)">${esc(l.name)}</label>`).join("")}
      <span class="muted">(none ticked = every library)</span></div>
      <div class="row" style="gap:10px">${["movie","show"].map(k=>`<label class="row" style="gap:4px"><input type="checkbox" ${kinds.has(k)?"checked":""} onchange="toggleRowList('kinds','${k}',this.checked)">${k==="show"?"Shows":"Movies"}</label>`).join("")}</div></fieldset>
    <div class="row" style="gap:12px;flex-wrap:wrap">
      <label>Sort <select onchange="ROW_EDIT.spec.sort=this.value;rowPreview()">${opt("recently_tagged","Recently tagged",s.sort)}${opt("added","Date added",s.sort)}${opt("released","Release year",s.sort)}${opt("title","Title",s.sort)}${opt("shuffle_daily","Shuffle (daily)",s.sort)}</select></label>
      <label>Watched <select onchange="ROW_EDIT.spec.unwatched=this.value;rowPreview()">${opt("any","Show everything",s.unwatched)}${opt("first","Unwatched first",s.unwatched)}${opt("only","Unwatched only",s.unwatched)}</select></label>
      <label>Show <input type="number" min="1" max="50" style="width:70px" value="${Number(s.limit)||20}" onchange="ROW_EDIT.spec.limit=Math.max(1,Math.min(50,Number(this.value)||20))"></label>
    </div>
    ${CURATION.canManage&&!ROW_EDIT.id?`<div class="row" style="gap:12px"><span>Who sees it</span><label class="row" style="gap:4px"><input type="radio" name="row-scope" ${ROW_EDIT.scope!=="household"?"checked":""} onchange="ROW_EDIT.scope='private'">Just me</label><label class="row" style="gap:4px"><input type="radio" name="row-scope" ${ROW_EDIT.scope==="household"?"checked":""} onchange="ROW_EDIT.scope='household'">Household</label></div>`:""}
    <div class="row" style="gap:8px;margin-top:10px"><span id="row-preview" class="muted" aria-live="polite"></span><span style="flex:1"></span>
      ${ROW_EDIT.id?`<button class="ghost" onclick="deleteRow(${ROW_EDIT.id})">Delete row</button>`:""}
      <button id="row-save" ${ROW_EDIT.saving?"disabled":""} onclick="saveRow()">${ROW_EDIT.id?"Save row":"Add to Home"}</button></div>
    <p id="row-editor-error" role="status"></p>`;
  rowPreview();
}
function toggleRowTerm(group,id,on){
  const list=ROW_EDIT.spec[group]=(ROW_EDIT.spec[group]||[]).filter(t=>t.tag!==id);
  if(on){for(const g of ["all_of","any_of","none_of"]) if(g!==group) ROW_EDIT.spec[g]=(ROW_EDIT.spec[g]||[]).filter(t=>t.tag!==id);list.push({tag:id});}
  paintRowEditor();
}
function setRowGenres(group,value){
  const genres=value.split(",").map(s=>s.trim()).filter(Boolean);
  ROW_EDIT.spec[group]=(ROW_EDIT.spec[group]||[]).filter(t=>t.genre==null).concat(genres.map(g=>({genre:g})));
  rowPreview();
}
function toggleRowList(field,value,on){
  const list=new Set(ROW_EDIT.spec[field]||[]);on?list.add(value):list.delete(value);
  ROW_EDIT.spec[field]=[...list];rowPreview();
}
let ROW_PREVIEW_TIMER=0;
function rowPreview(){
  clearTimeout(ROW_PREVIEW_TIMER);
  ROW_PREVIEW_TIMER=setTimeout(async()=>{
    const el=document.getElementById("row-preview");if(!el)return;
    try{const r=await api("/rows/preview",{method:"POST",body:{spec:ROW_EDIT.spec,limit:1}});
      el.textContent=r.total?`${r.total} matching title${r.total===1?"":"s"}`:"No playable titles match. This row will appear on Home when a title matches.";}
    catch(e){el.textContent=e.message;}
  },250);
}
async function saveRow(){
  const d=dialogById("row-editor"),edit=ROW_EDIT,home=HOME_EDIT;
  const homeDialog=dialogById("customize-home"),route=location.hash;
  if(!d?.open||!edit||edit.saving)return;
  edit.saving=true;
  const button=inputIn(d,"#row-save");
  if(button)button.disabled=true;
  try{
    const body={title:edit.title,spec:edit.spec};
    const row=edit.id?await api(`/rows/${edit.id}`,{method:"PATCH",body})
      :await api("/rows",{method:"POST",body:{...body,scope:edit.scope}});
    d.close();
    if(home&&HOME_EDIT===home&&homeDialog?.open&&dialogById("customize-home")===homeDialog&&location.hash===route){
      home.rows=home.rows.filter(r=>r.id!==row.id).concat([row]);
      if(!home.entries.some(e=>e.key===`row:${row.id}`)) home.entries.push({key:`row:${row.id}`,hidden:false});
      paintCustomizeHome();
      render();
    }
    toast(edit.id?"Row saved":"Row added. Save in Customize Home to keep any changes to the order.");
  }catch(e){
    const err=d.querySelector("#row-editor-error");if(err)err.textContent=e.message;
  }finally{
    edit.saving=false;
    const currentButton=inputIn(d,"#row-save");
    if(currentButton)currentButton.disabled=false;
  }
}
async function deleteRow(id){
  if(!confirm("Delete this row? Its tags stay as they are."))return;
  try{await api(`/rows/${id}`,{method:"DELETE"});dialogById("row-editor")?.close();
    if(HOME_EDIT){HOME_EDIT.rows=HOME_EDIT.rows.filter(r=>r.id!==id);HOME_EDIT.entries=HOME_EDIT.entries.filter(e=>e.key!==`row:${id}`);HOME_EDIT.shortcuts=HOME_EDIT.shortcuts.filter(k=>k!==`row:${id}`);paintCustomizeHome();}
    toast("Row deleted");}
  catch(e){toast(e.message);}
}

// ---- #/row/<id>: a row's whole result ----------------------------------------
async function viewRow(id){
  const generation=PAGE_RENDER_GENERATION,route=location.hash;
  layoutChrome("home",`<div class="empty">Loading…</div>`);
  let r,rows;
  try{[r,rows]=await Promise.all([api(`/rows/${encodeURIComponent(id)}/items?limit=200`),api("/rows")]);}
  catch(e){if(generation===PAGE_RENDER_GENERATION&&location.hash===route)document.getElementById("main").innerHTML=`<div class="empty">${esc(e.message)}</div>`;return;}
  if(generation!==PAGE_RENDER_GENERATION||location.hash!==route)return;
  const row=(rows.rows||[]).find(x=>String(x.id)===String(id));
  const title=row?row.title:"Row";
  setOrigin(route,title);
  document.getElementById("main").innerHTML=pageHead([{href:"#/",label:"Home"},{label:title}],title)
    +`<p class="muted">${Number(r.total)||0} titles${r.total>r.items.length?` · showing the first ${r.items.length}`:""}</p>`
    +(r.items.length?grid(r.items):`<div class="empty">Nothing matches this row right now.</div>`);
}

// ---- detail page: the title's tags -----------------------------------------
async function paintItemTags(id,generation){
  const page=WATCH_ITEM_PAGE;
  if(!page||!page.item||["season","episode"].includes(page.item.kind)
    ||(["folder","photo"].includes(page.item.kind)&&page.item.parent_id!=null))return;
  let on,tags;
  try{[on,tags]=await Promise.all([api(`/items/${encodeURIComponent(id)}/tags`),curationTags()]);}
  catch(e){return;}
  if(generation!==PAGE_RENDER_GENERATION||location.hash!==`#/item/${id}`)return;
  const main=document.getElementById("main");if(!main)return;
  let host=document.getElementById("item-tags");
  if(!host){
    host=document.createElement("div");host.id="item-tags";host.className="item-tags";
    const anchor=main.querySelector(".actions");
    if(anchor)anchor.parentNode.insertBefore(host,anchor);else (main.querySelector("h1")||main.firstElementChild||main).insertAdjacentElement("afterend",host);
  }
  // Title ids are 64-bit: they stay text here, because Number() rounds the
  // large ones to a title that does not exist.
  const itemId=exactWireId(page.item);
  host.dataset.itemId=itemId;
  host.innerHTML=`<span class="item-tags-label">Tags</span>`
    +(on.tags||[]).map(t=>`<a class="tag-link" href="#/tag/${t.id}">${tagChip(t)}</a>${t.editable?`<button class="tag-x" aria-label="Remove ${esc(t.name)}" onclick="setItemTag('${itemId}',${t.id},false)">✕</button>`:""}`).join("")
    +`<button class="ghost sm tag-add" aria-haspopup="dialog" onclick="openTagPicker('${itemId}')">+ Add tag</button>`;
}
/** @param {string} itemId @param {number} tagId @param {boolean} on */
async function setItemTag(itemId,tagId,on){
  try{
    const current=await api(`/items/${itemId}/tags`);
    const ids=new Set((current.tags||[]).filter(t=>t.editable).map(t=>t.id));
    on?ids.add(tagId):ids.delete(tagId);
    await api(`/items/${itemId}/tags`,{method:"PUT",body:{tag_ids:[...ids]}});
    LIB_TAGS.sets.delete(tagId);CURATION.at=0;paintItemTags(itemId,PAGE_RENDER_GENERATION);
  }catch(e){toast(e.message);}
}
async function openTagPicker(itemId){
  const tags=await curationTags(true);
  const d=curationDialog("tag-picker","Add a tag",`<form onsubmit="event.preventDefault();tagPickerEnter('${itemId}')"><label>Tag <input id="tag-picker-q" autocomplete="off" enterkeyhint="done" placeholder="Type to find or create…" oninput="paintTagPicker('${itemId}')"></label></form><div id="tag-picker-list"></div>${CURATION.canManage?`<div class="row" style="gap:12px"><span class="muted">New tags are</span><label class="row" style="gap:4px"><input type="radio" name="tag-new-scope" value="private" checked>Just me</label><label class="row" style="gap:4px"><input type="radio" name="tag-new-scope" value="household">Household</label></div>`:""}<p id="tag-picker-error" role="status"></p>`);
  d.dataset.tags=JSON.stringify(tags.filter(t=>t.editable&&!t.archived));
  paintTagPicker(itemId);inputIn(d,"#tag-picker-q")?.focus();
}
function paintTagPicker(itemId){
  const d=dialogById("tag-picker");if(!d)return;
  const q=(inputIn(d,"#tag-picker-q")?.value||"").trim(),key=q.toLocaleLowerCase();
  const tags=JSON.parse(d.dataset.tags||"[]").filter(t=>!key||t.name.toLocaleLowerCase().includes(key));
  const exact=tags.some(t=>t.name.toLocaleLowerCase()===key);
  d.querySelector("#tag-picker-list").innerHTML=tags.slice(0,30).map(t=>`<button class="ghost tag-option" onclick="setItemTag('${itemId}',${t.id},true);document.getElementById('tag-picker')?.close()">${tagChip(t)} <span class="muted">${t.item_count}</span></button>`).join("")
    +(q&&!exact?`<button class="tag-option tag-create" onclick="tagPickerEnter('${itemId}')">Create “${esc(q)}”</button>`:"");
}
async function tagPickerEnter(itemId){
  const d=dialogById("tag-picker");if(!d||d.dataset.saving)return;
  const q=(inputIn(d,"#tag-picker-q")?.value||"").trim();if(!q)return;
  const status=d.querySelector("#tag-picker-error");
  const existing=JSON.parse(d.dataset.tags||"[]").find(t=>t.name.toLocaleLowerCase()===q.toLocaleLowerCase());
  d.dataset.saving="1";if(status)status.textContent=existing?"":"Creating…";
  try{
    const scope=inputIn(d,'input[name="tag-new-scope"]:checked')?.value||"private";
    const tag=existing||await api("/tags",{method:"POST",body:{name:q,scope}});
    d.close();await setItemTag(itemId,tag.id,true);
  }catch(e){if(status)status.textContent=e.message;}
  finally{delete d.dataset.saving;}
}

// ---- library grid: tag filter and bulk tagging -------------------------------
// The grid loads the whole library and filters in the browser, so a tag filter
// is one id set per chosen tag, applied in the same pass as the other filters.
// Every title id here is exact text (exactWireId), never a Number.
const LIB_TAGS={include:new Set(),exclude:new Set(),mode:"any",sets:new Map(),select:null,shown:[]};
async function tagItemIds(id){
  if(!LIB_TAGS.sets.has(id)){
    const r=await api(`/tags/${id}/item-ids`);LIB_TAGS.sets.set(id,new Set(r.item_ids_text||(r.item_ids||[]).map(String)));
  }
  return LIB_TAGS.sets.get(id);
}
function libraryTagFilterActive(){return LIB_TAGS.include.size>0||LIB_TAGS.exclude.size>0;}
function libraryTagMatch(it){
  const has=id=>(LIB_TAGS.sets.get(id)||new Set()).has(exactWireId(it));
  for(const id of LIB_TAGS.exclude) if(has(id)) return false;
  if(!LIB_TAGS.include.size) return true;
  const inc=[...LIB_TAGS.include];
  return LIB_TAGS.mode==="all"?inc.every(has):inc.some(has);
}
// Called from the grid's draw with the filtered list, so "select all" means
// what is on screen after every filter.
function libraryTagFilter(items){
  const out=libraryTagFilterActive()?items.filter(libraryTagMatch):items;
  LIB_TAGS.shown=out.map(exactWireId);
  return out;
}
function curationLibraryTools(){
  LIB_TAGS.include.clear();LIB_TAGS.exclude.clear();LIB_TAGS.sets.clear();LIB_TAGS.select=null;
  return `<div class="search-tools library-tag-tools"><button class="ghost sm" id="library-tag-button" aria-haspopup="dialog" onclick="openLibraryTagFilter()">Tags ▾</button><span id="library-tag-chips" class="row" style="gap:6px;flex-wrap:wrap"></span><button class="ghost sm" id="library-select-button" onclick="toggleLibrarySelect()">Select</button></div>`;
}
async function openLibraryTagFilter(){
  const tags=await curationTags(true);
  const d=curationDialog("library-tag-filter","Filter by tags",`<p class="muted">Tick to show titles with a tag; choose “Leave out” to hide them.</p>
    <div class="row" style="gap:12px"><label class="row" style="gap:4px"><input type="radio" name="tag-mode" ${LIB_TAGS.mode!=="all"?"checked":""} onchange="LIB_TAGS.mode='any'">Any of them</label><label class="row" style="gap:4px"><input type="radio" name="tag-mode" ${LIB_TAGS.mode==="all"?"checked":""} onchange="LIB_TAGS.mode='all'">All of them</label></div>
    <ul class="tag-filter-list">${tags.map(t=>{const v=LIB_TAGS.include.has(t.id)?"in":LIB_TAGS.exclude.has(t.id)?"out":"";
      return `<li>${tagChip(t)} <span class="muted">${t.item_count}</span><select aria-label="${esc(t.name)}" data-tag="${t.id}"><option value=""${v===""?" selected":""}>—</option><option value="in"${v==="in"?" selected":""}>Show</option><option value="out"${v==="out"?" selected":""}>Leave out</option></select></li>`;}).join("")||'<li class="muted">No tags yet. Add them on a title, or select titles here and tag them.</li>'}</ul>
    <div class="row" style="gap:8px"><button class="ghost" onclick="clearLibraryTags()">Clear</button><span style="flex:1"></span><button onclick="applyLibraryTagFilter()">Apply</button></div>`);
  return d;
}
async function applyLibraryTagFilter(){
  const d=dialogById("library-tag-filter");if(!d)return;
  LIB_TAGS.include.clear();LIB_TAGS.exclude.clear();
  for(const s of /** @type {NodeListOf<HTMLSelectElement>} */(d.querySelectorAll("select[data-tag]"))){const id=Number(s.dataset.tag);if(s.value==="in")LIB_TAGS.include.add(id);if(s.value==="out")LIB_TAGS.exclude.add(id);}
  try{await Promise.all([...LIB_TAGS.include,...LIB_TAGS.exclude].map(tagItemIds));}catch(e){toast(e.message);return;}
  d.close();paintLibraryTagChips();LIB_PAGE_AT=0;if(LIB_VIEW)LIB_VIEW.draw(LIB_VIEW.done);
}
function clearLibraryTags(){
  LIB_TAGS.include.clear();LIB_TAGS.exclude.clear();dialogById("library-tag-filter")?.close();
  paintLibraryTagChips();if(LIB_VIEW)LIB_VIEW.draw(LIB_VIEW.done);
}
function paintLibraryTagChips(){
  const host=document.getElementById("library-tag-chips");if(!host)return;
  const byId=new Map((CURATION.tags||[]).map(t=>[t.id,t]));
  const chip=(id,neg)=>{const t=byId.get(id);if(!t)return"";return `<button class="tag-filter-chip" aria-label="Remove filter ${esc(t.name)}" onclick="LIB_TAGS.${neg?"exclude":"include"}.delete(${id});paintLibraryTagChips();LIB_VIEW&&LIB_VIEW.draw(LIB_VIEW.done)">${neg?"not ":""}${tagChip(t," ✕")}</button>`;};
  host.innerHTML=[...LIB_TAGS.include].map(id=>chip(id,false)).join("")+[...LIB_TAGS.exclude].map(id=>chip(id,true)).join("")
    +(LIB_TAGS.include.size>1?`<span class="muted">${LIB_TAGS.mode==="all"?"all of these":"any of these"}</span>`:"");
}
function libraryPickClick(ev){
  if(!LIB_TAGS.select)return;
  const card=ev.target.closest("[data-remote-item]");if(!card)return;
  ev.preventDefault();ev.stopPropagation();
  const id=card.dataset.remoteItem;
  LIB_TAGS.select.has(id)?LIB_TAGS.select.delete(id):LIB_TAGS.select.add(id);
  card.classList.toggle("tag-picked",LIB_TAGS.select.has(id));
  paintLibrarySelectBar();
}
function toggleLibrarySelect(){
  const body=document.getElementById("libbody");if(!body)return;
  if(LIB_TAGS.select){
    LIB_TAGS.select=null;body.classList.remove("tag-select-mode");
    body.removeEventListener("click",libraryPickClick,true);
    body.querySelectorAll(".tag-picked").forEach(el=>el.classList.remove("tag-picked"));
    document.getElementById("library-select-bar")?.remove();
  }else{
    LIB_TAGS.select=new Set();body.classList.add("tag-select-mode");
    body.addEventListener("click",libraryPickClick,true);
    paintLibrarySelectBar();
  }
  const b=document.getElementById("library-select-button");if(b)b.textContent=LIB_TAGS.select?"Done selecting":"Select";
}
function paintLibrarySelectBar(){
  let bar=document.getElementById("library-select-bar");
  if(!LIB_TAGS.select){bar?.remove();return;}
  if(!bar){bar=document.createElement("div");bar.id="library-select-bar";bar.className="select-bar";bar.setAttribute("role","toolbar");document.body.appendChild(bar);}
  const n=LIB_TAGS.select.size,all=LIB_TAGS.shown.length;
  bar.innerHTML=`<b>${n} selected</b>${all>n?`<button class="linklike" onclick="LIB_TAGS.shown.forEach(id=>LIB_TAGS.select.add(id));document.querySelectorAll('#libbody [data-remote-item]').forEach(c=>c.classList.add('tag-picked'));paintLibrarySelectBar()">Select all ${all} shown</button>`:""}
    <button ${n?"":"disabled"} onclick="openBulkTag()">Tag…</button><button class="ghost" onclick="LIB_TAGS.select.clear();document.querySelectorAll('#libbody .tag-picked').forEach(c=>c.classList.remove('tag-picked'));paintLibrarySelectBar()">Clear</button><button class="ghost" onclick="toggleLibrarySelect()">Done</button>`;
}
async function openBulkTag(){
  const tags=(await curationTags(true)).filter(t=>t.editable&&!t.archived);
  try{await Promise.all(tags.map(t=>tagItemIds(t.id)));}catch(e){toast(e.message);return;}
  const picked=[...LIB_TAGS.select];
  const state=t=>{const set=LIB_TAGS.sets.get(t.id);const c=picked.filter(id=>set.has(id)).length;return c===0?"none":c===picked.length?"all":"some";};
  const d=curationDialog("bulk-tag",`Tag ${picked.length} title${picked.length===1?"":"s"}`,`<ul class="tag-filter-list">${tags.map(t=>{const s=state(t);
      return `<li><label class="row" style="gap:6px"><input type="checkbox" data-tag="${t.id}" data-was="${s}" ${s==="all"?"checked":""}>${tagChip(t)}</label><span class="muted">${s==="some"?`on ${picked.filter(id=>LIB_TAGS.sets.get(t.id).has(id)).length} of ${picked.length}`:s==="all"?`on all ${picked.length}`:""}</span></li>`;}).join("")}</ul>
    <label>New tag <input id="bulk-new-tag" placeholder="Name"></label>
    <div class="row" style="gap:8px"><span style="flex:1"></span><button onclick="applyBulkTag()">Apply</button></div><p id="bulk-tag-error" role="status"></p>`);
  inputsIn(d,'input[data-was="some"]').forEach(i=>{i.indeterminate=true;});
}
async function applyBulkTag(){
  const d=dialogById("bulk-tag");if(!d)return;
  const picked=[...LIB_TAGS.select];
  try{
    const newName=(inputIn(d,"#bulk-new-tag")?.value||"").trim();
    const jobs=[];
    // The server takes at most 5000 titles a request; a large selection is
    // sent in slices.
    const send=(id,field)=>{for(let i=0;i<picked.length;i+=5000)jobs.push(api(`/tags/${id}/items`,{method:"POST",body:{[field]:picked.slice(i,i+5000)}}));};
    if(newName){const t=await api("/tags",{method:"POST",body:{name:newName,scope:"private"}});send(t.id,"add");}
    for(const box of inputsIn(d,"input[data-tag]")){
      if(box.indeterminate)continue;
      const id=Number(box.dataset.tag),was=box.dataset.was;
      if(box.checked&&was!=="all")send(id,"add");
      if(!box.checked&&was!=="none")send(id,"remove");
    }
    await Promise.all(jobs);
    LIB_TAGS.sets.clear();CURATION.at=0;
    await Promise.all([...LIB_TAGS.include,...LIB_TAGS.exclude].map(tagItemIds));
    d.close();toast("Tags updated");if(LIB_VIEW)LIB_VIEW.draw(LIB_VIEW.done);
  }catch(e){const el=d.querySelector("#bulk-tag-error");if(el)el.textContent=e.message;}
}

// ---- #/tags and #/tag/<id>[/suggested|/rejected|/settings] -------------------
async function viewTags(){
  const generation=PAGE_RENDER_GENERATION,route=location.hash;
  layoutChrome("home",`<div class="empty">Loading…</div>`);
  let tags;try{tags=await curationTags(true);}catch(e){document.getElementById("main").innerHTML=`<div class="empty">${esc(e.message)}</div>`;return;}
  if(generation!==PAGE_RENDER_GENERATION||location.hash!==route)return;
  setOrigin(route,"Tags");
  const list=tags.map(t=>`<li><a href="#/tag/${t.id}">${tagChip(t)}</a> <span class="muted">${t.item_count} title${t.item_count===1?"":"s"}${t.scope==="private"?" · only you":""}${t.archived?" · archived":""}</span></li>`).join("");
  document.getElementById("main").innerHTML=pageHead([{href:"#/",label:"Home"},{label:"Tags"}],"Tags")
    +`<div class="row" style="gap:8px;margin-bottom:12px"><input id="new-tag-name" placeholder="New tag name" style="max-width:260px">${CURATION.canManage?`<select id="new-tag-scope"><option value="private">Just me</option><option value="household">Household</option></select>`:""}<button onclick="createTagFromIndex()">Create</button></div>`
    +(list?`<ul class="tag-index">${list}</ul>`:`<div class="empty">No tags yet. Open a movie or show and use “Add tag”, or select titles in a library.</div>`);
}
async function createTagFromIndex(){
  const name=fieldValue("new-tag-name").trim();if(!name)return;
  try{const t=await api("/tags",{method:"POST",body:{name,scope:fieldValue("new-tag-scope")||"private"}});location.hash=`#/tag/${t.id}/settings`;}
  catch(e){toast(e.message);}
}
async function viewTag(id,tab="items"){
  const generation=PAGE_RENDER_GENERATION,route=location.hash;
  layoutChrome("home",`<div class="empty">Loading…</div>`);
  let tag;
  try{tag=(await curationTags(true)).find(t=>String(t.id)===String(id));}catch(e){tag=null;}
  if(generation!==PAGE_RENDER_GENERATION||location.hash!==route)return;
  const main=document.getElementById("main");
  if(!tag){main.innerHTML=`<div class="empty">That tag does not exist, or is not yours to see.</div>`;return;}
  setOrigin(route,tag.name);
  const tabs=[["items",`Tagged (${tag.item_count})`]];
  if(tag.editable)tabs.push(["suggested","Suggested"],["rejected","Rejected"],["settings","Settings"]);
  if(!tabs.some(([k])=>k===tab))tab="items";
  main.innerHTML=pageHead([{href:"#/",label:"Home"},{href:"#/tags",label:"Tags"},{label:tag.name}],tag.name)
    +`<p>${tagChip(tag)} <span class="muted">${tag.scope==="private"?"Only you see this tag.":"Everyone in the household sees this tag."}</span></p>`
    +`<nav class="tag-tabs" aria-label="Tag sections">${tabs.map(([k,l])=>`<a href="#/tag/${tag.id}${k==="items"?"":"/"+k}" ${k===tab?'aria-current="page"':""}>${l}</a>`).join("")}</nav><div id="tag-tab"><div class="empty">Loading…</div></div>`;
  const host=document.getElementById("tag-tab");
  try{
    if(tab==="items"){const r=await api(`/tags/${tag.id}/items?limit=200`);host.innerHTML=r.items.length?grid(r.items):`<div class="empty">Nothing carries this tag yet.</div>`;}
    else if(tab==="suggested")await paintSuggestions(tag,host);
    else if(tab==="rejected"){const r=await api(`/tags/${tag.id}/rejected?limit=200`);host.innerHTML=r.items.length?`<p class="muted">These never come back as suggestions unless you restore them.</p><ul class="suggestions">${r.items.map(i=>`<li>${card(i)}<button class="ghost sm" onclick="reviewSuggestion(${tag.id},{restore:['${exactWireId(i)}']})">Restore</button></li>`).join("")}</ul>`:`<div class="empty">Nothing rejected.</div>`;}
    else host.innerHTML=tagSettingsHtml(tag);
  }catch(e){host.innerHTML=`<div class="empty">${esc(e.message)}</div>`;}
}
async function paintSuggestions(tag,host){
  const r=await api(`/tags/${tag.id}/suggestions?limit=120`);
  const terms=`<div class="card tag-terms"><label>Suggest titles whose TMDB keywords or labels include <input id="tag-terms" value="${esc((tag.suggest_terms||[]).join(", "))}" placeholder="gay theme, lgbt, queer"></label><button class="ghost sm" onclick="saveTagTerms(${tag.id})">Save terms</button><p class="hint">Nothing is tagged until you accept it. Broad keywords can match a single minor character — check before accepting.</p></div>`;
  if(!(tag.suggest_terms||[]).length){host.innerHTML=terms+`<div class="empty">Add a few keywords above to see suggested titles.</div>`;return;}
  host.innerHTML=terms+(r.total?`<div class="row" style="gap:8px;margin:10px 0"><b>${r.total} suggested</b><span style="flex:1"></span><button onclick="if(confirm('Tag all ${r.total} suggested titles?'))reviewSuggestion(${tag.id},{accept_all:true})">Accept all ${r.total}</button></div>
    <ul class="suggestions">${r.suggestions.map(s=>`<li>${card(s.item)}<span class="muted">matched <b>${esc(s.matched.join(", "))}</b></span><span class="row" style="gap:6px"><button class="ghost sm" onclick="reviewSuggestion(${tag.id},{reject:['${exactWireId(s.item)}']})">Reject</button><button class="sm" onclick="reviewSuggestion(${tag.id},{accept:['${exactWireId(s.item)}']})">Accept</button></span></li>`).join("")}</ul>`
    :`<div class="empty">No open suggestions. New titles that match will show up here.</div>`);
}
async function reviewSuggestion(tagId,body){
  try{await api(`/tags/${tagId}/suggestions`,{method:"POST",body});CURATION.at=0;render();}catch(e){toast(e.message);}
}
async function saveTagTerms(tagId){
  const terms=fieldValue("tag-terms").split(",").map(s=>s.trim()).filter(Boolean);
  try{await api(`/tags/${tagId}`,{method:"PATCH",body:{suggest_terms:terms}});CURATION.at=0;render();}catch(e){toast(e.message);}
}
function tagSettingsHtml(tag){
  const others=(CURATION.tags||[]).filter(t=>t.id!==tag.id&&t.editable&&t.scope===tag.scope);
  return `<div class="card tag-settings">
    <label>Name <input id="tag-name" maxlength="64" value="${esc(tag.name)}"></label>
    <fieldset><legend>Colour</legend><div class="row" style="gap:6px;flex-wrap:wrap">${Object.keys(TAG_SWATCH).map(c=>`<label class="swatch" style="--tag:${TAG_SWATCH[c]}"><input type="radio" name="tag-color" value="${c}" ${tag.color===c?"checked":""}><span aria-hidden="true"></span><span class="sr-only">${c}</span></label>`).join("")}</div></fieldset>
    <div class="row" style="gap:8px"><button onclick="saveTagSettings(${tag.id})">Save</button><button class="ghost" onclick="archiveTag(${tag.id},${!tag.archived})">${tag.archived?"Unarchive":"Archive"}</button></div>
    <p class="hint">Archiving hides a tag from pickers but keeps it on its titles and in its rows.</p>
    ${others.length?`<div class="row" style="gap:8px"><label>Merge into <select id="tag-merge">${others.map(t=>`<option value="${t.id}">${esc(t.name)}</option>`).join("")}</select></label><button class="ghost" onclick="mergeTag(${tag.id})">Merge</button></div>`:""}
    <div><button class="ghost danger" onclick="deleteTag(${tag.id})">Delete tag</button></div><p id="tag-settings-error" role="status"></p></div>`;
}
async function saveTagSettings(id){
  const name=fieldValue("tag-name"),color=inputIn(document,'input[name="tag-color"]:checked')?.value;
  try{await api(`/tags/${id}`,{method:"PATCH",body:{name,color}});CURATION.at=0;toast("Tag saved");render();}
  catch(e){const el=document.getElementById("tag-settings-error");if(el)el.textContent=e.message;}
}
async function archiveTag(id,archived){try{await api(`/tags/${id}`,{method:"PATCH",body:{archived}});CURATION.at=0;render();}catch(e){toast(e.message);}}
async function mergeTag(id){
  const into=Number(fieldValue("tag-merge"));if(!into||!confirm("Merge this tag into the chosen one? Its titles and rows move over and this tag is deleted."))return;
  try{await api(`/tags/${id}/merge`,{method:"POST",body:{into}});CURATION.at=0;location.hash=`#/tag/${into}`;}catch(e){toast(e.message);}
}
async function deleteTag(id){
  try{await api(`/tags/${id}`,{method:"DELETE"});CURATION.at=0;location.hash="#/tags";}
  catch(e){
    if(e.status===409&&confirm(`${e.message}\n\nDelete anyway?`)){
      try{await api(`/tags/${id}?force=1`,{method:"DELETE"});CURATION.at=0;location.hash="#/tags";}catch(err){toast(err.message);}
    }else if(e.status!==409)toast(e.message);
  }
}

// ---- Settings → Users: the manage_tags grant ---------------------------------
async function toggleManageTags(userId,grant){
  try{await api(`/users/${userId}/grants`,{method:"PUT",body:{grants:grant?["manage_tags"]:[]}});toast(grant?"Can now manage household tags":"Household tag management removed");render();}
  catch(e){toast(e.message);}
}
async function paintUserGrants(){
  for(const cell of /** @type {NodeListOf<HTMLElement>} */(document.querySelectorAll("[data-user-grants]"))){
    try{const r=await api(`/users/${cell.dataset.userGrants}/grants`);const on=(r.grants||[]).includes("manage_tags");
      cell.innerHTML=`<button class="ghost sm" onclick="toggleManageTags(${Number(cell.dataset.userGrants)},${!on})">${on?"Remove tag management":"Allow tag management"}</button>`;}
    catch(e){/* the row keeps its other controls */}
  }
}
// After the users table is painted (same task), fill each grant button.
function queueUserGrants(){queueMicrotask(paintUserGrants);return "";}
// A selection bar belongs to the grid it was opened on.
window.addEventListener("hashchange",()=>{document.getElementById("library-select-bar")?.remove();LIB_TAGS.select=null;});
// A grid redraw rebuilds the cards; selected ones keep their highlight.
function curationRepaintPicks(){
  if(!LIB_TAGS.select)return;
  document.querySelectorAll("#libbody [data-remote-item]").forEach(c=>{
    const el=/** @type {HTMLElement} */(c);
    el.classList.toggle("tag-picked",LIB_TAGS.select.has(el.dataset.remoteItem));
  });
}
