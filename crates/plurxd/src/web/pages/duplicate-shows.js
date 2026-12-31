"use strict";
// Settings › Libraries › Find duplicates: shows that look like one series.
// The list only reads. Review asks the server for the exact plan, and Combine
// applies that plan and nothing newer: a changed catalogue is refused.

/** @type {Record<string,string>} Why a group cannot be combined, by blocker code. */
const DUPLICATE_BLOCKERS={
  conflicting_watch_history:"Someone has different progress on the same episode in each entry. Combining would lose one of them.",
  mixed_source_directories:"Their files are not all in one series folder. Cinema only combines entries that share one.",
  loose_in_library_root:"Some files are directly in the library folder, not in a series folder.",
  changed_while_checking:"These shows changed while Cinema was checking them. Check again.",
  conflicting_show_tmdb_ids:"They are matched to different TMDB shows. If that is wrong, use Fix Match first.",
  conflicting_provider_ids:"They, or some of their episodes, carry different TMDB or IMDb IDs.",
  split_provider_ids:"No single entry carries all of the TMDB and IMDb IDs. Use Fix Match on each one first.",
  conflicting_show_years:"They have different premiere years, so they may be different shows.",
  conflicting_release_year:"Some files name a different premiere year, so they may be different shows.",
  unverified_series_alias:"Some files name another series. If it is the same show, use Fix Match to give every entry the same TMDB match first.",
  incomplete_directory_owner_set:"Another show has files in the same folder and must be sorted out too.",
  episode_number_mismatch:"Some files disagree with the season or episode they are listed under.",
  release_number_mismatch:"Some files disagree with the episode number of their own folder.",
  missing_source_directory:"Some files are not in a recognizable series folder.",
  missing_show_source_evidence:"One of the entries has no files in the folder.",
  invalid_source_directory:"The files are not in a series folder below the library folder.",
  active_media_session:"Someone is watching one of these shows. Try again later.",
  channel_session_recipe:"A library channel is playing one of these shows. Try again later.",
  library_channel_entries:"A library channel uses one of these entries.",
  library_channel_recipe:"A library channel's rules name one of these entries.",
  dvr_recording:"A DVR recording belongs to one of these entries.",
  classification_overrides:"One of these entries has tags or genres set by hand.",
  watched_outbox:"Watch updates for these shows are still being sent to another service. Try again later.",
  artwork_repair:"Artwork for one of these entries is still being repaired. Try again later.",
  scan_reconcile_items:"A library scan is still working on these shows. Try again later.",
  duplicate_season_number:"One entry lists the same season twice.",
  duplicate_episode_number:"One entry lists the same episode twice.",
  missing_season_number:"One of the entries has a season without a number.",
  missing_episode_number:"One of the entries has an episode without a number.",
  invalid_show_set:"One of these entries no longer exists. Refresh the list.",
  repair_too_large:"There are too many shows, episodes or files to combine in one step.",
};

function duplicatePlural(n,one,many=`${one}s`){ return `${n} ${n===1?one:many}`; }
function duplicateShowName(show){ return show.year?`${show.title} (${show.year})`:show.title; }

/** The reasons under a blocked group. An unknown code keeps the server's words. */
function duplicateBlockersHtml(blockers){
  return `<ul class="dup-why">${(blockers||[]).map(b=>
    `<li>${esc(Object.hasOwn(DUPLICATE_BLOCKERS,b.code)?DUPLICATE_BLOCKERS[b.code]:b.detail)}</li>`).join("")}</ul>`;
}

/** What Combine will do, in the reviewed plan's own numbers. */
function duplicatePlanHtml(group,plan){
  const kept=group.shows.find(s=>s.id===plan.survivor_show_id);
  const removed=group.shows.filter(s=>s.id!==plan.survivor_show_id);
  const after=plan.expected_after_counts||{};
  return `<div class="dup-plan"><p><b>Keep</b> ${esc(kept?duplicateShowName(kept):"")}
      with ${duplicatePlural(Number(after.episodes||0),"episode")} and ${duplicatePlural(Number(after.files||0),"file")}.</p>
    <p><b>Remove</b> ${duplicatePlural(removed.length,"entry","entries")}: ${removed.map(s=>esc(duplicateShowName(s))).join(", ")}.</p>
    <p>Everyone's watch progress is kept. Files on disk are not touched. This can't be undone.</p></div>`;
}

function duplicateGroupHtml(group,index){
  const state=group.view||"list";
  const shows=group.shows.map(s=>`<li><a href="#/item/${encodeURIComponent(s.id)}">${esc(duplicateShowName(s))}</a>
      <span class="muted">${duplicatePlural(s.episodes,"episode")} · ${duplicatePlural(s.files,"file")}</span>
      ${s.folders.map(f=>`<span class="pathchip">${esc(f)}</span>`).join(" ")}</li>`).join("");
  const button=(act,label,cls="ghost")=>
    `<button type="button" class="${cls} sm" data-dup="${act}" data-index="${index}"${group.busy?' aria-disabled="true"':""}>${label}</button>`;
  const blocked=group.status==="blocked";
  let foot="";
  if(state==="done") foot=`<p class="dup-done">Combined.</p>`;
  else if(state==="stale") foot=`<p class="dup-blocked">Part of this group was just combined. Refresh the list to see what is left.</p>`;
  else if(state==="unknown") foot=`<div class="row dup-actions">${button("check","Check result")}</div>`;
  else if(state==="review") foot=`${duplicatePlanHtml(group,group.plan)}<div class="row dup-actions">${button("cancel","Cancel")}${button("combine","Combine","primary")}</div>`;
  else foot=`${blocked?`<p class="dup-blocked">Can't be combined yet</p>${duplicateBlockersHtml(group.blockers)}`:""}
    <div class="row dup-actions">${button("review",blocked?"Check again":"Review")}</div>`;
  return `<li class="dup-group" data-dup-group="${index}">
    <p class="muted">${group.reason==="folder"?"Same series folder":"Same TMDB or IMDb match"}</p>
    <ul class="dup-shows">${shows}</ul>${foot}
    <p class="hint" role="status">${esc(group.busy||"")}</p>
    <p class="err" role="alert">${esc(group.error||"")}</p></li>`;
}

function openDuplicateShows(button){
  const id=button.dataset.libraryId;
  const library=SETTINGS_DATA?.libs?.find(l=>String(l.id_text??l.id)===id);
  if(!library) return;
  const base=`/libraries/${encodeURIComponent(id)}/identity-repairs`;
  const dialog=curationDialog("duplicate-shows",`Duplicate shows in ${library.name}`,`
    <p class="hint">Shows that share a series folder or a TMDB or IMDb match. Nothing changes until you review a group and press Combine.</p>
    <p data-dup-status role="status"></p>
    <p data-dup-error class="err" role="alert"></p>
    <ul class="dup-groups" data-dup-groups></ul>
    <div class="row" style="justify-content:flex-end"><button type="button" class="ghost sm" data-dup="refresh">Refresh list</button><button type="button" class="ghost sm" data-dup="more" hidden>Show more</button></div>`);
  const status=dialog.querySelector("[data-dup-status]");
  const error=dialog.querySelector("[data-dup-error]");
  const list=dialog.querySelector("[data-dup-groups]");
  const more=/** @type {HTMLButtonElement} */(dialog.querySelector('[data-dup="more"]'));
  const refresh=/** @type {HTMLButtonElement} */(dialog.querySelector('[data-dup="refresh"]'));
  const controller=new AbortController();
  dialog.addEventListener("close",()=>controller.abort(),{once:true});
  /** @type {any[]} */
  const groups=[];
  let next="";

  const paint=index=>{
    if(!dialog.open) return;
    const row=list.querySelector(`[data-dup-group="${index}"]`);
    const focused=row?.contains(document.activeElement);
    if(row) row.outerHTML=duplicateGroupHtml(groups[index],index);
    else list.insertAdjacentHTML("beforeend",duplicateGroupHtml(groups[index],index));
    // Replacing the row drops the pressed button; keep the keyboard in the row.
    if(focused) /** @type {HTMLElement|null} */(list.querySelector(`[data-dup-group="${index}"] button`))?.focus();
  };
  const load=async()=>{
    more.disabled=refresh.disabled=true;
    error.textContent="";
    status.textContent="Looking for duplicate shows…";
    try{
      const page=await api(`${base}/duplicates${next?`?after=${encodeURIComponent(next)}`:""}`,{signal:controller.signal});
      if(!dialog.open) return;
      for(const group of page.groups){ groups.push(group); paint(groups.length-1); }
      next=page.next||"";
      more.hidden=!next;
      status.textContent=groups.length
        ?(next?`Showing ${groups.length} possible duplicates. There are more.`
          :`${duplicatePlural(groups.length,"possible duplicate")} listed.`)
        :"No duplicate shows found.";
    }catch(e){
      if(!dialog.open) return;
      status.textContent="";
      error.textContent=e.message;
      more.hidden=false;
      more.textContent=groups.length?"Show more":"Try again";
      more.disabled=refresh.disabled=false;
      return;
    }
    more.textContent="Show more";
    more.disabled=refresh.disabled=false;
  };
  // One group at a time per button, with the outcome shown in its own row.
  const run=async(index,busy,work)=>{
    const group=groups[index];
    if(group.busy) return;
    group.busy=busy; group.error=""; paint(index);
    try{ await work(group); }
    catch(e){ group.error=e.message; }
    finally{ group.busy=""; paint(index); }
  };
  const settle=(group,plan)=>{
    if(plan.status==="applied"){
      group.view="done";
      // A wider ID match can list a show that no longer exists.
      groups.forEach((other,index)=>{
        if(other===group||!other.show_ids.some(id=>group.show_ids.includes(id))) return;
        other.view="stale"; other.error=""; paint(index);
      });
      return;
    }
    if(plan.status==="applying"){
      group.view="unknown";
      group.error="Cinema is still combining this group. Check again in a moment.";
      return;
    }
    if(plan.status==="outcome_unknown"){
      // The server will not learn more about this plan; the catalogue knows.
      group.view="list";
      group.error="Cinema can't tell whether this was combined. Refresh the list: if the group is gone, it was.";
      return;
    }
    group.view="list";
    group.error="This group was not combined. Review it again.";
  };
  const actions={
    review:index=>run(index,"Checking…",async group=>{
      const plan=await api(`${base}/preview`,{method:"POST",body:{show_ids:group.show_ids}});
      group.plan=plan;
      group.blockers=plan.blockers;
      group.status=plan.blockers.length?"blocked":"ready";
      group.view=plan.blockers.length?"list":"review";
    }),
    cancel:index=>{ const group=groups[index]; if(group.busy) return; group.view="list"; group.error=""; paint(index); },
    combine:index=>run(index,"Combining…",async group=>{
      const {plan_id,fingerprint}=group.plan;
      try{
        settle(group,await api(`${base}/${encodeURIComponent(plan_id)}/apply`,{method:"POST",body:{fingerprint}}));
      }catch(e){
        // No answer, or an uncertain one, may still have been applied.
        if(!e.status||e.status>=500) group.view="unknown";
        // The scan holding the library finishes; this plan stays usable.
        else if(e.code!=="repair_busy") group.view="list";
        throw e;
      }
    }),
    check:index=>run(index,"Checking…",async group=>{
      try{ settle(group,await api(`${base}/${encodeURIComponent(group.plan.plan_id)}`)); }
      catch(e){
        if(e.code!=="repair_plan_expired") throw e;
        // The plan is gone, so ask the catalogue instead of guessing.
        group.view="list";
        throw new Error("Cinema no longer has that plan. Refresh the list to see the result.");
      }
    }),
  };
  dialog.addEventListener("click",event=>{
    const target=/** @type {HTMLElement} */(event.target).closest("[data-dup]");
    if(!(target instanceof HTMLButtonElement)||target.disabled) return;
    if(target.dataset.dup==="more") void load();
    else if(target.dataset.dup==="refresh"){
      if(groups.some(group=>group.busy)) return;
      groups.length=0; next=""; list.replaceChildren();
      void load();
    }
    else actions[target.dataset.dup]?.(Number(target.dataset.index));
  });
  void load();
}
