"use strict";
// ---- binge plans: the pure model (PIPELINE-CONTRACT-BINGE.md, "Screens") ----
// Everything the binge screens decide, with no DOM, no fetch and no clock of
// its own: who the viewer is to a plan, what each episode's badge says, what
// the Up next card shows, and how a refusal reads. `pages/binge.js` draws it;
// `tests/web/binge-model.test.js` runs these functions over the shared
// fixtures in `tests/contracts/binge/`, which the native clients read too.
// Cinema computes no window: every line here is something the read said.

// Every string the binge screens show. `tests/contracts/binge/copy.json` is
// the same table, and the test holds them equal so the three clients cannot
// drift. Checked against the owner's mockups on 2026-12-26.
const BINGE_COPY=Object.freeze({
  "consent":"Joining shares what you watch of this show with Curator, by name, even if \"Send watch state to Curator\" is off. The binge's members, whoever started it and this server's admins can see which episode you are on.",
  "just_watch_title":"Just watch, don't join",
  "just_watch_body":"Episodes you're watching are kept for up to 21 days. Curator is told someone is watching, not who. In a small household it may still be easy to guess.",
  "what_comes_back":"Episodes from your starting point that were removed will be downloaded again, as space allows.",
  "pause_rule":"If you stop watching for {pause_days} days while an episode is ready for you, you're paused and stop holding episodes. Play the show to pick up again.",
  "rules.window":"Keeps {lookahead} ready ahead of each person, and {keep_after} behind.",
  "rules.removal":"An episode this binge downloaded is removed once nobody in it is waiting for it. Anyone who is paused or skipped it isn't waited for. It never removes episodes that were already in the library.",
  "rules.approval":"{approver} approves a binge before it starts. After that, the first episode can take a while.",
  "rules.approval_unnamed":"The server's owner approves a binge before it starts. After that, the first episode can take a while.",
  "state.pending_approval":"Waiting for {approver} to approve",
  "state.active":"Binging · keeping {lookahead} ready",
  "state.caught_up":"Caught up · new episodes arrive as they air",
  "state.dormant":"Paused · nobody is watching right now",
  "state.open":"Open binge · anyone can join",
  "state.complete":"Finished · everyone has watched the last episode",
  "state.ended":"This binge has ended",
  "state.declined":"{approver} declined this binge",
  "state.declined_unnamed":"This binge was declined",
  "state.declined_reason":"Reason: {reason}",
  "waiting.space":"Waiting for space",
  "waiting.floor":"Waiting for space on the server",
  "waiting.approval":"Waiting for approval",
  "waiting.pack_over_budget":"The next season only comes as a pack that is too large for this binge",
  "waiting.library_blocked":"Waiting: the library already has a copy that blocks this one",
  "waiting.group":"Waiting for {names} to catch up",
  "waiting.group_unknown":"Waiting for others to catch up",
  "waiting.join":"Waiting for someone to join",
  "member.you":"You",
  "member.next":"{name} · next S{s} E{e}",
  "member.paused":"{name} · paused",
  "warn.pausing":"You'll stop holding episodes in {days}",
  "warn.paused":"You're paused. Pick up at S{s} E{e}?",
  "local.starting":"Asked · waiting for an answer",
  "local.from":"Starting at S{s} E{e}",
  "local.asked":"Asked to join",
  "local.joining":"Joining…",
  "local.leaving":"Leaving",
  "ep.ready":"Ready",
  "ep.downloading":"Downloading {pct}%",
  "ep.searching":"Searching",
  "ep.waiting_space":"Waiting for space",
  "ep.not_aired":"Airs {date}",
  "ep.not_in_window":"Not downloaded yet",
  "ep.offloaded":"Removed after watching",
  "ep.kept.keep_after":"Kept a little longer",
  "ep.kept.waiting_for":"Kept for {names}",
  "ep.kept.waiting_for_unknown":"Kept for someone",
  "ep.kept.wait":"Kept · just watched",
  "ep.kept.skip_wait":"Kept · waiting on a skipped episode",
  "ep.kept.in_progress":"Kept · being watched",
  "ep.kept.held":"Kept · someone is watching",
  "ep.kept.sync":"Kept · checking with the server",
  "ep.kept.offload_unavailable":"Kept",
  "ep.skipped":"Skipped",
  "act.start":"Start a binge",
  "act.start_submit":"Start",
  "start.title":"Binge {show}",
  "act.ask":"Ask {approver}",
  "act.start_at":"Start at",
  "act.season":"Season",
  "act.episode":"Episode",
  "act.members":"Who's binging",
  "act.invite_note":"Invited · chooses a starting point when they accept",
  "act.invite_limit":"You can invite up to {max} people.",
  "act.ask_join":"Ask to join",
  "act.join":"Join",
  "act.accept":"Accept",
  "act.decline":"Decline",
  "act.leave":"Leave binge",
  "act.leave_confirm":"Leave this binge? Episodes are no longer kept ready for you.",
  "act.stay":"Stay",
  "act.end":"End binge",
  "act.end_confirm":"End this binge for everyone? Episodes already downloaded stay in the library.",
  "act.keep":"Keep",
  "act.withdraw":"Withdraw",
  "act.take_back":"Take back",
  "act.pick_up":"Pick up at S{s} E{e}",
  "act.skip":"Skip this episode",
  "act.undo_skip":"Undo skip",
  "act.cancel":"Cancel",
  "act.close":"Close",
  "act.ok":"OK",
  "act.try_again":"Try again",
  "toast.asked":"Asked",
  "toast.unskipped":"Skip removed here. The episode stays skipped for the binge.",
  "toast.taken_back":"Invitation taken back",
  "invite.received":"{name} invited you to binge {show}",
  "invite.sent":"Invited {name}",
  "invite.open_plan":"Open binge · join {show}",
  "rail.title":"Binging",
  "rail.next":"Next S{s} E{e}",
  "rail.with":"With {names}",
  "rail.open":"Open to join",
  "upnext.kicker":"Up next",
  "upnext.ready":"Up next in {n}",
  "upnext.play":"Play now",
  "upnext.cancel":"Cancel",
  "upnext.almost":"Almost ready · {pct}%",
  "upnext.almost_plain":"Almost ready",
  "upnext.almost_auto":"Plays by itself once it's ready.",
  "upnext.almost_manual":"You can play it once it's ready.",
  "upnext.unavailable":"Not available yet",
  "upnext.missing":"The file for this episode is missing.",
  "upnext.group":"Waiting for {names} to catch up",
  "upnext.group_unknown":"Waiting for others to catch up",
  "upnext.group_body":"The binge is out of space until they catch up, pause or leave.",
  "err.upgrading":"The server is being upgraded. Try again in a few minutes.",
  "err.unsupported":"This Curator doesn't support binge plans.",
  "err.no_curator":"Binge plans need Curator to be connected.",
  "err.already_starting":"Your binge for this show is still being set up. Try again shortly.",
  "err.not_startable":"A binge can't be started on this show.",
  "err.plan_exists":"This show already has a binge. You can join it from the show's page.",
  "err.no_open_plan":"The binge hasn't opened yet. Try again shortly.",
  "err.not_pending":"This invitation was already answered or has expired.",
  "err.curator_unreachable":"Curator can't be reached right now. Try again.",
  "err.forbidden":"You can't do that for this binge.",
  "err.generic":"Something went wrong. Try again.",
});
// The most people one start may invite (the server's MAX_INVITES).
const BINGE_MAX_INVITES=20;
// A member's own pause is announced this far ahead.
const BINGE_PAUSE_WARN_DAYS=3;

/**
 * A copy string with its `{name}` holes filled. A hole with no value stays
 * visible rather than reading as an empty gap.
 * @param {string} key @param {Record<string, string|number>} [vars]
 */
function bingeText(key,vars={}){
  const text=BINGE_COPY[key];
  if(typeof text!=="string")return key;
  return text.replace(/\{(\w+)\}/g,(hole,name)=>Object.prototype.hasOwnProperty.call(vars,name)?String(vars[name]):hole);
}
/** "1 episode", "3 episodes". @param {number} n @param {string} one @param {string} many */
function bingeCount(n,one,many){ return `${n} ${n===1?one:many}`; }
/** Names as a sentence fragment: "Sam", "Sam and Mia", "Sam, Mia and Jo". @param {string[]} names */
function bingeJoinNames(names){
  if(names.length<2)return names.join("");
  return `${names.slice(0,-1).join(", ")} and ${names[names.length-1]}`;
}
/** "Jan 8, 2027" from an ISO date, without the browser's locale. @param {string} iso */
function bingeDate(iso){
  const m=/^(\d{4})-(\d{2})-(\d{2})/.exec(iso||"");
  if(!m)return iso||"";
  const month=["Jan","Feb","Mar","Apr","May","Jun","Jul","Aug","Sep","Oct","Nov","Dec"][Number(m[2])-1]||"";
  return `${month} ${Number(m[3])}, ${m[1]}`;
}
/** A time from the read in unix seconds: Curator may send seconds or an ISO string. @param {any} value */
function bingeSeconds(value){
  if(typeof value==="number"&&Number.isFinite(value))return value;
  if(typeof value==="string"&&value){const ms=Date.parse(value);if(Number.isFinite(ms))return Math.floor(ms/1000);}
  return null;
}

/** @param {any} status */
function bingeLocal(status){
  const local=(status&&status.local)||{};
  const list=key=>Array.isArray(local[key])?local[key]:[];
  return {starting:list("starting"),asked:list("asked"),joined:list("joined"),leaving:list("leaving"),
    invitations:list("invitations"),invited:list("invited"),skips:list("skips")};
}
/** A plan is open while Curator has not ended or declined it. @param {any} state */
function bingePlanOpen(state){ return typeof state==="string"&&!["none","ended","declined"].includes(state); }
/**
 * Whether the owner opened this plan (Curator ADR 0033 §2, amended
 * 2026-12-19): anyone joins it at once, with no one's OK. Such a plan has no
 * requester (`requested_by` is null). @param {any} status
 */
function bingeOpenToJoin(status){ return !!status&&status.open===true&&bingePlanOpen(status.state); }
/** The join an outsider is offered: `join` (accepted at once) or `ask`. @param {any} status */
function bingeJoinKind(status){ return bingeOpenToJoin(status)?"join":"ask"; }
/**
 * The plans the owner opened that the viewer may join, from the overview's
 * `open_plans`. Curator leaves out the plans it knows the asker is in, but a
 * read can be anonymous or a moment old, so a plan the viewer already asked
 * to join, joined, is leaving, or is starting on the show is left out here.
 * @param {any} overview the `GET /binge` answer
 */
function bingeOpenPlans(overview){
  if(!overview||overview.supported===false||!Array.isArray(overview.open_plans))return [];
  const local=bingeLocal(overview);
  const mine=new Set([...local.asked,...local.joined,...local.leaving].map(Number));
  for(const plan of Array.isArray(overview.plans)?overview.plans:[])if(plan&&plan.plan_id!=null)mine.add(Number(plan.plan_id));
  const starting=new Set(local.starting.filter(s=>s&&s.show!=null).map(s=>String(s.show)));
  return overview.open_plans.filter(plan=>plan&&plan.plan_id!=null&&bingePlanOpen(plan.state)
    &&!mine.has(Number(plan.plan_id))&&!(plan.show!=null&&starting.has(String(plan.show))));
}
/** The caller's local user id: the read names it as `me`. @param {any} status @param {any} [me] */
function bingeMe(status,me){
  if(status&&status.me!=null)return status.me;
  return me&&me.id!=null?me.id:null;
}
/** The viewer's own `members` row, if the read lists them. @param {any} status @param {any} [me] */
function bingeOwnMember(status,me){
  const id=bingeMe(status,me);
  if(id==null||!status||!Array.isArray(status.members))return null;
  return status.members.find(m=>m&&m.user_id===id)||null;
}

/**
 * Who the viewer is to this show's binge, derived once per read and used by
 * every screen (PHASE3-PLAN §1). `off` draws nothing.
 * @param {any} status the `GET /binge/shows/{id}` answer, or null when there is none
 * @param {any} [me] `ME`, for its id when the read has no `me`
 * @returns {"off"|"no_plan"|"starting"|"invited"|"asked"|"member"|"leaving"|"outsider"}
 */
function bingeRole(status,me){
  if(!status||status.supported===false)return "off";
  const local=bingeLocal(status);
  // A start the person withdrew, or a plan they are leaving, is pending:
  // nothing else may be offered until Curator has taken it back.
  if(local.leaving.length||local.starting.some(s=>s&&s.leaving))return "leaving";
  // Declined: the poller may not have cleared the membership or the accepted
  // start yet. A start still on its way is a newer request.
  if(status.state==="declined"&&!local.starting.some(s=>s&&!s.accepted))return "no_plan";
  if(local.joined.length)return "member";
  if(local.asked.length)return "asked";
  // A start that is not yet a membership: unanswered, or accepted by Curator
  // but not yet absorbed into `joined` by the plan poller. Either way the
  // person started this plan, so Start and Ask to join must not be offered.
  if(local.starting.some(s=>s&&!s.leaving))return "starting";
  if(local.invitations.length)return "invited";
  if(bingePlanOpen(status.state))return "outsider";
  return "no_plan";
}
/** A member's own state: `paused` from their row, else `active`. @param {any} status @param {any} [me] */
function bingeMemberState(status,me){
  const own=bingeOwnMember(status,me);
  return own&&own.state==="paused"?"paused":"active";
}
/** The requester or an admin may end an open plan. @param {any} status @param {any} [me] */
function bingeCanEnd(status,me){
  if(!status||!bingePlanOpen(status.state))return false;
  if(me&&me.is_admin)return true;
  const id=bingeMe(status,me);
  return id!=null&&!!status.requested_by&&status.requested_by.user_id===id;
}
/** An active member may skip a regular episode. @param {any} status @param {any} [me] */
function bingeCanSkip(status,me){
  return bingeRole(status,me)==="member"&&bingeMemberState(status,me)==="active";
}

/**
 * Display names for local user ids, from the read's own `members` (and the
 * invitable people, when known). Unknown people (`null`, or an id nobody
 * named) are counted, never guessed.
 * @param {any} status @param {any[]} ids @param {Array<{id:number, username:string}>} [people]
 */
function bingeNames(status,ids,people=[]){
  const known=[];let unknown=0;
  for(const id of ids||[]){
    const member=id==null?null:((status&&status.members)||[]).find(m=>m&&m.user_id===id&&m.user);
    const person=id==null||member?null:(people||[]).find(p=>p&&p.id===id);
    const name=member?member.user:person?person.username:null;
    if(name){ if(!known.includes(name))known.push(name); } else unknown++;
  }
  return {known,unknown};
}
/** "Sam", "Sam and others", or null when nobody is known. @param {{known:string[], unknown:number}} names */
function bingeNameText(names){
  if(!names.known.length)return null;
  return names.unknown?`${names.known.join(", ")} and others`:bingeJoinNames(names.known);
}

/**
 * The plan's state line and waiting line for the strip and the Home rail. A
 * declined plan waits for nothing; its second line is the owner's reason.
 * @param {any} status @param {Array<{id:number, username:string}>} [people]
 * @returns {{state:string|null, waiting:string|null}}
 */
function bingeStatusLine(status,people=[]){
  if(!status||status.supported===false)return {state:null,waiting:null};
  const approver=status.approver||"the approver";
  let state=null;
  switch(status.state){
    case "pending_approval": state=bingeText("state.pending_approval",{approver}); break;
    case "active": state=bingeText("state.active",{lookahead:bingeCount(Number(status.lookahead)||0,"episode","episodes")}); break;
    case "dormant": state=bingeText(status.open===true?"state.open":"state.dormant"); break;
    case "caught_up": case "complete": case "ended": state=bingeText(`state.${status.state}`); break;
    case "declined": state=status.approver?bingeText("state.declined",{approver}):bingeText("state.declined_unnamed"); break;
    default: state=null;
  }
  let waiting=null;
  if(status.state==="declined"){
    if(status.declined_reason)waiting=bingeText("state.declined_reason",{reason:status.declined_reason});
  }else if(status.waiting==="group"){
    const who=bingeNameText(bingeNames(status,status.waiting_for||[],people));
    waiting=who?bingeText("waiting.group",{names:who}):bingeText("waiting.group_unknown");
  }else if(typeof status.waiting==="string"&&Object.prototype.hasOwnProperty.call(BINGE_COPY,`waiting.${status.waiting}`)){
    waiting=bingeText(`waiting.${status.waiting}`);
  }
  return {state,waiting};
}

/**
 * The Home rail's line for a plan: what it is waiting for, else its state. A
 * plan nobody approved keeps its state line, which names the approver.
 * @param {any} plan @param {Array<{id:number, username:string}>} [people]
 */
function bingeRailLine(plan,people=[]){
  const line=bingeStatusLine(plan,people);
  return plan&&["pending_approval","declined"].includes(plan.state)?line.state:line.waiting||line.state;
}
/**
 * "With Sam and Mia": the other people watching along, or null when there are
 * none. Someone paused holds nothing, so they are not named.
 * @param {any} plan @param {any} me the viewer's local id
 */
function bingeRailWith(plan,me){
  const names=[];
  for(const member of plan&&Array.isArray(plan.members)?plan.members:[]){
    if(!member||!member.user||member.state!=="active"||(member.user_id!=null&&member.user_id===me))continue;
    if(!names.includes(member.user))names.push(String(member.user));
  }
  return names.length?bingeText("rail.with",{names:bingeJoinNames(names)}):null;
}

/** The read's entry for one episode, matched by number. @param {any} status @param {number} season @param {number} episode */
function bingeEpisodeState(status,season,episode){
  if(!status||!Array.isArray(status.episodes))return null;
  return status.episodes.find(e=>e&&e.season===season&&e.episode===episode)||null;
}
/** Whether this person skipped the episode item here. @param {any} status @param {any} itemId */
function bingeSkipped(status,itemId){
  if(itemId==null)return false;
  return bingeLocal(status).skips.some(s=>s&&String(s.episode)===String(itemId));
}
/** @param {number} progress 0..1 or 0..100 */
function bingePercent(progress){
  const n=Number(progress);
  if(!Number.isFinite(n)||n<0)return 0;
  return Math.min(100,Math.round(n<=1?n*100:n));
}
const BINGE_BADGE_ICONS=Object.freeze({ready:"✓",downloading:"↓",searching:"⌕",waiting_space:"⋯",not_aired:"◷",
  not_in_window:"○",offloaded:"↥",kept:"⏸",skipped:"↷"});
/**
 * The badge one episode row carries: text and an icon, never colour alone.
 * An unknown state or reason gives no badge.
 * @param {any} status @param {number} season @param {number} episode @param {any} [itemId] @param {any[]} [people]
 * @returns {{state:string, text:string, icon:string}|null}
 */
function bingeBadge(status,season,episode,itemId,people=[]){
  if(!status||status.supported===false||!(season>0))return null;
  if(bingeSkipped(status,itemId))return {state:"skipped",text:bingeText("ep.skipped"),icon:BINGE_BADGE_ICONS.skipped};
  const entry=bingeEpisodeState(status,season,episode);
  if(!entry)return null;
  const badge=text=>({state:String(entry.state),text,icon:BINGE_BADGE_ICONS[entry.state]||""});
  switch(entry.state){
    case "ready": case "searching": case "waiting_space": case "not_in_window": case "offloaded":
      return badge(bingeText(`ep.${entry.state}`));
    case "downloading": return badge(bingeText("ep.downloading",{pct:bingePercent(entry.progress)}));
    case "not_aired": return badge(bingeText("ep.not_aired",{date:bingeDate(entry.air_date)}));
    case "kept":{
      if(entry.reason==="waiting_for"){
        const who=bingeNameText(bingeNames(status,entry.waiting_for||[],people));
        return badge(who?bingeText("ep.kept.waiting_for",{names:who}):bingeText("ep.kept.waiting_for_unknown"));
      }
      const key=`ep.kept.${entry.reason}`;
      return Object.prototype.hasOwnProperty.call(BINGE_COPY,key)?badge(bingeText(key)):null;
    }
    default: return null;
  }
}

/**
 * The viewer's pause notice: paused (with where to pick up) or pausing soon.
 * @param {any} status @param {any} me @param {number} now unix seconds
 * @returns {{kind:"paused", text:string, from:{season:number, episode:number}}|{kind:"pausing", text:string}|null}
 */
function bingePauseNotice(status,me,now){
  if(bingeRole(status,me)!=="member")return null;
  const own=bingeOwnMember(status,me);
  if(!own)return null;
  if(own.state==="paused"){
    const next=own.next&&own.next.season>0?own.next:{season:1,episode:1};
    return {kind:"paused",text:bingeText("warn.paused",{s:next.season,e:next.episode}),from:{season:next.season,episode:next.episode}};
  }
  const at=bingeSeconds(own.pauses_at);
  if(at==null||!(now>0))return null;
  const left=at-now;
  if(left<0||left>BINGE_PAUSE_WARN_DAYS*86400)return null;
  const days=Math.max(1,Math.ceil(left/86400));
  return {kind:"pausing",text:bingeText("warn.pausing",{days:bingeCount(days,"day","days")})};
}
/** One member chip's text. @param {any} member @param {any} [me] */
function bingeMemberChip(member,me){
  const name=member.user_id!=null&&member.user_id===me?bingeText("member.you"):String(member.user||"");
  if(member.state==="paused")return bingeText("member.paused",{name});
  if(member.next&&member.next.season!=null)return bingeText("member.next",{name,s:member.next.season,e:member.next.episode});
  return name;
}

/** What the plan is getting now. */
const BINGE_FETCHING=["downloading","searching","waiting_space"];
/**
 * The episode that comes after `after` in the plan and is not in the library
 * yet, so the Up next card can name it: the library learns of an episode only
 * once its file is scanned. Null when the library's own next is the answer.
 *
 * `library` is the library's next episode, or null at its end. When there is
 * one, only an active member is told of an episode before it, and only of one
 * the plan is getting now: anything else would hold up an episode that can
 * play. One Curator already has on disk is never named, since a file holding
 * two episodes is one item here, except `landing`: the missing episode the
 * card already shows, whose file is on disk and about to be scanned. Episodes
 * a member has watched or skipped (before their own next) are passed over.
 * @param {any} status @param {any} me
 * @param {{season:number, episode:number}|null} after
 * @param {{season:number, episode:number}|null} library
 * @param {{season:number, episode:number}|null} [landing]
 * @returns {{season:number, episode:number}|null}
 */
function bingeUpNextMissing(status,me,after,library,landing=null){
  if(!status||status.supported===false||!Array.isArray(status.episodes)||!after||!(after.season>0))return null;
  if(library&&!(library.season>0))return null;
  const active=bingeCanSkip(status,me);
  if(library&&!active)return null;
  const mine=bingeRole(status,me)==="member"?bingeOwnMember(status,me):null;
  if(active&&mine&&!mine.next)return null; // nothing left for them
  const own=mine?mine.next:null;
  /** @param {any} a @param {any} b */
  const order=(a,b)=>a.season-b.season||a.episode-b.episode;
  /** @param {any} e */
  const coming=e=>bingeOnDisk(e)?!!landing&&order(e,landing)===0:!library||BINGE_FETCHING.includes(e.state);
  const next=status.episodes
    .filter(e=>e&&e.season>0&&order(e,after)>0&&!(own&&order(e,own)<0)&&!(library&&order(e,library)>=0)&&coming(e))
    .sort(order)[0];
  return next?{season:next.season,episode:next.episode}:null;
}
/** Whether Curator has the episode's file. @param {any} entry */
function bingeOnDisk(entry){ return !!entry&&(entry.state==="ready"||entry.state==="kept"); }

/**
 * What the Up next card shows for the next episode (PHASE3-PLAN §2.5).
 * Playback never waits on binge: a playable file is Ready whatever the read
 * says, and with no read the card is drawn from the library alone.
 * @param {any} status the show's read, or null when it failed or is slow
 * @param {{season:number, episode:number, itemId?:any, playable:boolean, offloaded?:boolean, missing?:boolean}} next
 *   `missing`: only the plan knows it, so there is no item to skip
 * @param {any} [me] @param {any[]} [people]
 * @param {boolean} [autoplay] whether the card counts down once it is Ready
 * @returns {{state:"ready"|"almost"|"unavailable"|"group", line:string, reason:string|null, pct:number|null, canSkip:boolean, countdown:boolean}}
 */
function bingeUpNextState(status,next,me,people=[],autoplay=false){
  const usable=status&&status.supported!==false?status:null;
  const canSkip=!!usable&&next.season>0&&!next.missing&&bingeCanSkip(usable,me);
  const ready={state:/** @type {"ready"} */("ready"),line:bingeText("upnext.kicker"),reason:null,pct:null,canSkip:false,countdown:true};
  if(next.playable)return ready;
  const entry=usable&&next.season>0?bingeEpisodeState(usable,next.season,next.episode):null;
  // Waiting for the group is the plan holding *this person's* next episode, so
  // only someone in the plan (or asking to be) is told to wait for it.
  const inPlan=!!usable&&["member","asked"].includes(bingeRole(usable,me));
  if(inPlan&&usable.waiting==="group"&&!(entry&&(entry.state==="ready"||entry.state==="kept"))){
    const who=bingeNameText(bingeNames(usable,usable.waiting_for||[],people));
    // The person waited for has nobody else to wait on.
    const own=bingeMe(usable,me), held=own!=null&&(usable.waiting_for||[]).includes(own);
    return {state:"group",line:who?bingeText("upnext.group",{names:who}):bingeText("upnext.group_unknown"),
      reason:held?null:bingeText("upnext.group_body"),pct:null,canSkip:false,countdown:false};
  }
  const then=bingeText(autoplay?"upnext.almost_auto":"upnext.almost_manual");
  if(entry&&entry.state==="downloading"){
    const pct=bingePercent(entry.progress);
    return {state:"almost",line:bingeText("upnext.almost",{pct}),reason:then,pct,canSkip,countdown:false};
  }
  // Curator has it, the library has not caught up yet.
  if(entry&&(entry.state==="ready"||entry.state==="kept"))
    return {state:"almost",line:bingeText("upnext.almost_plain"),reason:then,pct:null,canSkip,countdown:false};
  const badge=entry?bingeBadge(usable,next.season,next.episode,null,people):null;
  const reason=badge?badge.text:next.offloaded?bingeText("ep.offloaded"):bingeText("upnext.missing");
  return {state:"unavailable",line:bingeText("upnext.unavailable"),reason,pct:null,canSkip,countdown:false};
}

/**
 * How a refusal renders (PHASE3-PLAN §2.8). `op` is the write:
 * start, join, accept, decline, leave, end, skip, unskip, take_back.
 * `inline` keeps the dialog open with the message in it; `toast` closes it.
 * @param {any} error the thrown `api()` error
 * @param {string} op
 * @returns {{text:string, mode:"inline"|"toast", close:boolean, reread:boolean, retry:boolean, keep:boolean}}
 */
function bingeErrorPlan(error,op){
  const status=error&&typeof error.status==="number"?error.status:0;
  const code=error&&typeof error.code==="string"?error.code:null;
  const inline=(key,extra={})=>Object.assign({text:bingeText(key),mode:/** @type {"inline"} */("inline"),close:false,reread:false,retry:false,keep:false},extra);
  const toast=(text,extra={})=>Object.assign({text,mode:/** @type {"toast"} */("toast"),close:true,reread:true,retry:false,keep:false},extra);
  const invitation=op==="accept"||op==="decline"||op==="take_back";
  if(status===409){
    switch(code){
      case "upgrading": return inline("err.upgrading",{reread:true});
      case "unsupported": return inline("err.unsupported",{reread:true});
      case "no_curator": return inline("err.no_curator");
      case "already_starting": return inline("err.already_starting",{reread:true});
      case "not_startable": return inline("err.not_startable");
      case "plan_exists": return toast(bingeText("err.plan_exists"));
      case "no_open_plan": return op==="accept"?inline("err.no_open_plan",{keep:true,retry:true}):toast(bingeText("err.no_open_plan"));
      case "not_pending": return toast(bingeText("err.not_pending"));
      default: return inline("err.generic",{retry:true});
    }
  }
  if(status===502)return inline("err.curator_unreachable",{retry:true});
  if(status===403)return toast(bingeText("err.forbidden"));
  if(status===404&&invitation)return toast(bingeText("err.not_pending"));
  if(status===400)return toast(error&&error.message?String(error.message):bingeText("err.generic"),{reread:false});
  return inline("err.generic",{retry:true});
}
/** The sentence for a refusal, wherever it is shown. @param {any} error @param {string} [op] */
function bingeErrorText(error,op="start"){ return bingeErrorPlan(error,op).text; }
