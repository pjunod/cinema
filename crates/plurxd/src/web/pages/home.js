"use strict";
// ---- the page-model seam --------------------------------------------------
// Every converted route splits in two: a loader that fetches and returns a
// plain JSON-shaped object (no DOM, no HTML), and a layout renderer that turns
// that object into markup. Shared behaviour wiring runs after, once, for every
// layout.
//
//   hash route ─▶ loadPage(route) ─▶ page model ─▶ LAYOUTS[cur].views.x(page)
//                    (fetches)      (plain data)      (body HTML)
//                                                          │
//                                                          ▼
//                                                  shared wiring
//
// Why the split rather than a chrome callback around the existing views: the
// views own the whole sequence today — install chrome, fetch, assemble, replace
// #main, wire. A registry wrapped around that either fetches twice or has each
// layout renderer reaching into route-specific globals. Route by route, Home
// first; activity, settings, search, auth and the player keep their existing
// renderers behind the layout chrome until a gate converts them.
//
// Turn the fixed-size server batch into the layout-neutral Home model. The
// browser never fans out by local library: every roster size is the same four
// HTTP requests (/hubs, /home/previews, /coming-soon, and /home/rows for the
// reader's order, library placement, Shortcuts and custom rows). Only a shared
// library the reader chose to show, as a row or a tile, is read on its own, from
// its Source.
function buildHomeSections(batch){
  const previews=(batch&&batch.libraries)||[];
  return {libs:previews.map(preview=>preview.library),
    sections:previews.map(({library,items,total})=>({key:String(library.id),name:library.name,items,total,href:`#/library/${library.id}`}))};
}
async function viewHome(generation=++PAGE_RENDER_GENERATION){
  const route=location.hash;
  const page={kind:"home",
    hubs:{continue_watching:[],next_up:[],recently_added:[]},lists:{watchlist:[],favorite:[]},
    soon:{configured:false,entries:[]},libs:[],sections:[],shared:{},sharedCapture:null,
    hubsPending:true,previewsPending:true,soonPending:true,rowsPending:true,bingePending:true,
    hubsError:false,previewsError:false,soonError:false,rowsError:false,bingeError:false,
    homeRows:null,homeReorder:false,binge:null};
  registerLayoutPresentation(()=>recomposeHomePresentation(page),()=>!page.hubsPending||!page.previewsPending);
  const current=()=>generation===PAGE_RENDER_GENERATION&&location.hash===route;
  const commit=(name,content=false)=>{
    if(!current()) return;
    const main=document.getElementById("main"); if(!main) return;
    // The reader's order differs from what was drawn: redraw Home whole
    // rather than shuffle regions that are already painted.
    if(page.homeReorder){
      page.homeReorder=false;
      const whole=document.createElement("template");
      whole.innerHTML=layoutView("home",page)||`<div class="empty">Nothing here yet.</div>`;
      titleLogoKeep(main,whole.content);
      main.replaceChildren(whole.content);
    }else{
      const template=document.createElement("template");
      const keepPhotos=name==="previews"?null:PHOTO_SET, keepLightboxAt=LB_AT;
      template.innerHTML=layoutView("home",page)||`<div class="empty">Nothing here yet.</div>`;
      if(keepPhotos){ PHOTO_SET=keepPhotos; LB_AT=keepLightboxAt; }
      const incoming=template.content.querySelectorAll(`[data-home-region="${name}"]`);
      for(const next of incoming){
        const slot=next.dataset.homeSlot;
        const old=main.querySelector(`[data-home-region="${name}"][data-home-slot="${slot}"]`);
        if(old){ titleLogoKeep(old,next); old.replaceWith(next); }
      }
    }
    wireRails();
    homeHydrateShared(page,main);
    if(content) setPagePhase(route,generation,"content");
    if(name==="previews") restoreScroll();
  };
  layoutChrome("home",layoutView("home",page));
  setPagePhase(route,generation,"shell");
  const region=(name,promise,apply)=>promise.then(value=>{
    if(!current()) return;
    page[`${name}Pending`]=false; const meaningful=apply(value); commit(name,meaningful);
  }).catch(error=>{
    if(error&&error.status===401) throw error;
    if(!current()) return;
    page[`${name}Pending`]=false; page[`${name}Error`]=true;
    if(name==="rows") page.homeReorder=true;
    const visible=name==="hubs"||name==="previews";
    if(visible) setPageFailure(route,generation,`${name}_error`);
    commit(name,visible);
  });
  await Promise.allSettled([
    region("hubs",api("/hubs"),value=>{
      page.hubs=value;
      return ["continue_watching","next_up","recently_added"].some(key=>(value[key]||[]).length);
    }),
    region("previews",api("/home/previews"),value=>{
      Object.assign(page,buildHomeSections(value));
      // Without /home/rows the order is derived from this roster.
      if(page.rowsError) page.homeReorder=true;
      return true; // even an empty roster paints the useful "No libraries" state
    }),
    region("soon",api("/coming-soon"),value=>{ page.soon=value; return !!(value.entries||[]).length; }),
    // The reader's Home order, Shortcuts and custom rows (HOME-LIBRARY-PLACEMENT.md §2).
    region("rows",api("/home/rows"),value=>{
      page.homeReorder=homeRowsArrived(page,value);
      // Not awaited: a slow Source must not hold Home's settled state.
      if([...(value.layout||[]),...(value.shortcuts||[])].some(e=>e.kind==="shared_library")){
        page.sharedCapture={generation,auth:AUTH_GENERATION,token:TOKEN,origin:API,route};
        void sharedCatalogueHome(value,page.sharedCapture,(key,library)=>{
          if(!current()) return;
          page.shared[key]=library;
          commit("shared");
          commit("rows");   // the Shortcuts tile for it
        }).catch(()=>{ /* Home stays whole without shared libraries. */ });
      }
      return false;
    }),
    // The Binging rail (GET /binge): absent until it lands, absent if it fails.
    region("binge",bingeHomeRail(),value=>{ page.binge=value; return false; }),
    // The reader's lists paint into the hubs region, so a person with none
    // sees exactly the Home they always did.
    Promise.all([api("/lists/watchlist?limit=20"),api("/lists/favorite?limit=20")]).then(([w,f])=>{
      if(!current()) return;
      page.lists={watchlist:w.items||[],favorite:f.items||[]};
      if(page.lists.watchlist.length||page.lists.favorite.length) commit("hubs",!page.hubsPending);
    }).catch(()=>{ /* Home stays whole without the lists. */ }),
  ]);
  if(!current()) return;
  setPagePhase(route,generation,"settled");
  bingeWatchHome(page,current);
}
// Shared posters are authorized canvases: they paint only once they are in the
// document.
function homeHydrateShared(page,root){
  if(page.sharedCapture) SHARED_ARTWORK.hydrate(root);
}

// #/list/watchlist · #/list/favorite — one of the reader's lists, whole.
async function viewList(list){
  const generation=PAGE_RENDER_GENERATION,route=location.hash;
  const title=list==="favorite"?"Favorites":"Watchlist";
  layoutChrome("home",`<div class="empty">Loading…</div>`);
  let r;
  try{ r=await api(`/lists/${encodeURIComponent(list)}`); }
  catch(e){ if(generation===PAGE_RENDER_GENERATION&&location.hash===route) document.getElementById("main").innerHTML=`<div class="empty">${esc(e.message)}</div>`; return; }
  if(generation!==PAGE_RENDER_GENERATION||location.hash!==route) return;
  setOrigin(route,title);
  const items=r.items||[];
  const head=pageHead([{href:"#/",label:"Home"},{label:title}],title);
  const empty=list==="favorite"
    ? "Nothing here yet. Use the heart on a movie or show to add it."
    : "Nothing here yet. Add movies and shows with Watchlist on their page; a movie leaves once you have watched it.";
  document.getElementById("main").innerHTML=head+(items.length?grid(items):`<div class="empty">${empty}</div>`);
}
