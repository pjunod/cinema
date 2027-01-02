"use strict";
// ---- a directed selection change ------------------------------------------
//
// The prepared handoff has been built on the server and on all three clients
// for a milestone and no viewer action has ever reached it, because the one
// path that could reach it reopened the stream synchronously instead: `play()`
// nulls `PLAYER.mediaAttachment`, and both the reporter's `capture` and its
// `onExchange` refuse to speak for any other attachment, so the exchange that
// carried the ask never left and a `Prepare` could not have been handled if it
// had. The functions below are that path -- publish the new selection, keep
// the incumbent playing, wait for the successor the server builds -- with
// exactly ONE reopen as the answer to every way it can go wrong.
const PREPARED_OFFER_BOUND_MS=12000;
const PREPARED_OFFER_CADENCE_MS=500;
// A continuous change settles on presentation of its target rendition. §4.2
// bounds the wait without promising a false 30-second presentation: until the
// target holds a reservation, a 30-second active-time control budget applies;
// after that, the deadline is the target boundary's presentation plus 2 s of
// active play. Film time is that active clock -- it stops while paused or
// waiting and moves at the playback rate -- so a healthy 60-second prebuffer
// is never declared unobserved. Missing the deadline settles
// `observation_unknown` (never retained_current, never a reopen), so a target
// that is never observed cannot latch Auto or leave the change unsettled.
const CONTINUOUS_CONTROL_BUDGET_MS=30000;
const CONTINUOUS_OBSERVATION_GRACE_SECONDS=2;
const CONTINUOUS_OBSERVATION_POLL_MS=500;
// `askPlaybackControl` cannot serve this and cannot be made to. Its waiter
// settles on the FIRST exchange at or after its floor, and a `Prepare` arrives
// on a later exchange than the one that carried the ask -- the server has to
// read the new selection, decide, and build a candidate first. This waiter
// lives in the same list under the same floor discipline, stays armed across
// exchanges, and is settled by rule rather than by arrival.
//
// It deliberately does NOT touch `p.mediaAttachment`. That guard is exactly
// what dropped every `Prepare` this client was ever offered; the reporter must
// keep owning the media for the whole wait, and the incumbent keeps playing
// and keeps being heard while it runs.
async function awaitPreparedOffer(p,tappedAt){
  if(!p) return "timed_out";
  const reporter=p.controlReporter;
  if(!reporter||reporter.stopped) return "timed_out";
  // Read BEFORE the notify, exactly as `askPlaybackControl` does: the request
  // carrying this selection is the next NEW one the reporter starts, and a
  // replayed retry keeps its old sequence. The identity is pinned with it,
  // because `resetForOwner` zeroes the counter on a 409.
  const minSequence=(Number(reporter.sequence)||0)+1;
  const generation=reporter.bootstrap&&reporter.bootstrap.generation;
  const controlEpoch=reporter.bootstrap&&reporter.bootstrap.control_epoch;
  const intentGeneration=p.controlIntentGeneration||0;
  const trigger=notifyPlaybackControl();
  // A notify that enqueued nothing will never produce a request carrying this
  // selection, so waiting the bound out for it spends twelve seconds on an
  // exchange that is not going to happen.
  if(!trigger) return "timed_out";
  if(!p.controlWaiters) p.controlWaiters=[];
  const waiters=p.controlWaiters;
  return await new Promise((resolve)=>{
    const waiter={kind:"offer",minSequence,generation,controlEpoch,
      intentGeneration,tappedAt,player:p,preparedActionId:null,settled:false,
      timer:null,cadence:null,confirm:null,
      firstStagingAtMs:null,offerReceivedAtMs:null,
      settle:(outcome)=>{
        if(waiter.settled) return;
        waiter.settled=true;
        clearTimeout(waiter.timer); waiter.timer=null;
        clearTimeout(waiter.cadence); waiter.cadence=null;
        clearTimeout(waiter.confirm); waiter.confirm=null;
        const at=waiters.indexOf(waiter);
        if(at!==-1) waiters.splice(at,1);
        // `clearPlaybackControlWaiters` settles everything with null, and it
        // is called for an owner change, a reporter that stopped, and every
        // viewer command. None of those is this ask's answer, and all of them
        // mean something newer owns the player -- so none of them earns a
        // reopen on this ask's behalf.
        resolve(outcome||"superseded");
      },
      // An ordinary waiter gets a fresh window on every exchange that is not
      // its own. This one is bounded from the tap and ignores the extension.
      extend:()=>{},
      // The preparation is built after `settlePlaybackControlWaiters` returns,
      // further down the same `onExchange`. Confirming on the next turn is
      // what lets the bound below tell "offered and built" from "offered and
      // dropped" instead of reporting a handoff that does not exist.
      confirmPrepared:()=>{
        if(waiter.settled) return;
        waiter.confirm=null;
        if(preparedOfferSuperseded(waiter)){ waiter.settle("superseded"); return; }
        if(preparedOfferBuilt(waiter.player,waiter.preparedActionId))
          waiter.settle("prepared");
      }};
    waiter.timer=setTimeout(()=>{
      waiter.timer=null;
      // A staging this client was offered and never built still holds the
      // session's one preparation slot until the server's deadline, and the
      // reopen's successor would inherit a session that can never prepare
      // again. Hand it back before giving up on it.
      if(waiter.preparedActionId&&!preparedOfferBuilt(p,waiter.preparedActionId))
        queuePlaybackControlAcknowledgement(p,waiter.preparedActionId,"aborted");
      waiter.settle("timed_out");
    },Math.max(0,(sharedPlaybackActive(p)?SHARED_RECOVERY_MS:PREPARED_OFFER_BOUND_MS)-(performance.now()-tappedAt)));
    waiters.push(waiter);
    // A reporter that stopped between the notify and here will never exchange
    // again, so nothing but the bound would ever settle this.
    if(reporter.stopped) waiter.settle("superseded");
  });
}
// A seek, another menu choice, a close: anything that replaces viewer intent
// retires this ask without earning it a reopen of its own.
function preparedOfferSuperseded(waiter){
  const p=waiter&&waiter.player;
  return !p||(p.controlIntentGeneration||0)!==waiter.intentGeneration;
}
// "This client built what it was offered." True while the preparation is live,
// while its commit is settling, and after a commit that has already settled --
// a staging whose media is already buffered passes through all three before
// the confirmation above runs.
function preparedOfferBuilt(p,actionId){
  if(!p||!actionId) return false;
  const live=preparedState(p);
  if(live&&live.actionId===actionId) return true;
  if(p.preparedCommitting&&p.preparedCommitting.actionId===actionId) return true;
  return preparedSettlementDone(p,actionId);
}
// The rules, in one place, run for every offer waiter on every exchange.
function settlePreparedOfferWaiter(p,waiter,mine,response,error){
  if(preparedOfferSuperseded(waiter)){ waiter.settle("superseded"); return; }
  // An exchange FAILURE does not settle this one, and that is the difference
  // from the stall waiter beside it. A stalled viewer cannot wait, so "no
  // answer" is an answer they can act on; here the incumbent is playing
  // perfectly and only the ask is unanswered, so the bound decides.
  if(error||!response||!mine) return;
  const action=response.action||null;
  if(action&&window.PlurxPlaybackControl
     &&action.type===PlurxPlaybackControl.PREPARE_ACTION_TAG){
    if(waiter.offerReceivedAtMs==null){
      waiter.offerReceivedAtMs=performance.now();
      clientLog(Object.assign({level:"info",event:"prepared_offer_timing",
        detail:"offer_received",
        message:`prepared offer received at_ms=${Math.round(waiter.offerReceivedAtMs)} `+
          `ask_elapsed_ms=${Math.round(waiter.offerReceivedAtMs-waiter.tappedAt)} `+
          `staging_elapsed_ms=${waiter.firstStagingAtMs==null?"none":Math.round(waiter.offerReceivedAtMs-waiter.firstStagingAtMs)}`},
        playbackContext()));
    }
    waiter.preparedActionId=action.action_id||null;
    // The server replays a `Prepare` byte-identically until it processes the
    // acknowledgement, so a replay of one this client already built settles at
    // once. A first offer waits for `onExchange` to have its turn -- this must
    // not build a second pipeline on the element the viewer is watching.
    if(preparedOfferBuilt(p,waiter.preparedActionId)){ waiter.settle("prepared"); return; }
    if(waiter.confirm==null) waiter.confirm=setTimeout(waiter.confirmPrepared,0);
    return;
  }
  const preparation=response.delivery&&response.delivery.preparation;
  // ABSENT IS NOT A DECLINE. A relay peer running an older build does not
  // evaluate this field at all, and reading its silence as "no" would turn
  // every switch against one into the immediate reopen this milestone exists
  // to remove. Only the explicit value declines; absent stays armed and lets
  // the bound decide.
  if(preparation==="none"){ waiter.settle("declined"); return; }
  if(preparation==="staging"&&waiter.firstStagingAtMs==null){
    waiter.firstStagingAtMs=performance.now();
    clientLog(Object.assign({level:"info",event:"prepared_offer_timing",
      detail:"staging_seen",
      message:`prepared staging seen at_ms=${Math.round(waiter.firstStagingAtMs)} `+
        `ask_elapsed_ms=${Math.round(waiter.firstStagingAtMs-waiter.tappedAt)}`},
      playbackContext()));
  }
  if(preparation==="staging"&&waiter.cadence==null){
    // Staging is progress, not an answer. Come back sooner than ordinary
    // cadence so the offer is collected as soon as it exists rather than up to
    // a whole exchange interval later.
    waiter.cadence=setTimeout(()=>{
      waiter.cadence=null;
      const live=waiter.player&&waiter.player.controlReporter;
      if(!waiter.settled&&live&&!live.stopped) try{ live.notify(); }catch(e){}
    },PREPARED_OFFER_CADENCE_MS);
  }
}
// One owner per directed change. Optional manual and Auto targets retain the
// incumbent on failure; a recovery target keeps its existing single reopen.
// `change.settled` prevents a decline, timeout and supersession from settling
// the same request twice.
//
// `fallback` is optional and is how Auto keeps its own reopen: the automatic
// controller goes through `requestPlaybackMediaChange` so the create carries
// the rung, where the menu goes through `play()`.
async function requestQualityChange(p,reason,fallback,autoMove,standingSelection){
  if(!p) return "superseded";
  const retained=p.qualityRetainedSelection;
  const previous=standingSelection||(retained&&retained.selection)||(p.controlLastRequest&&p.controlLastRequest.selection);
  if(retained?.change?.noticeIntent) playbackSurfaceStep({intent_superseded:retained.change.noticeIntent});
  supersedeDirectedChange(p);
  p.qualityRetainedSelection=null;
  const change={intentGeneration:p.controlIntentGeneration||0,
    incumbentSessionId:p.sessionId,standingSelection:previous||null,
    retainIncumbent:reason==="manual"&&!!p.started&&playbackOwnsAttachedMedia(p),
    tappedAt:performance.now(),settled:false,reason:reason||"manual",
    fallback:fallback||null,autoMove:autoMove||null,commitTimer:null,
    outcome:null,outcomeAt:null};
  p.directedChange=change;
  const selection=playbackControlSelection(p);
  if(p.continuousQuality&&continuousQualitySelectionCompatible(p,selection)){
    const candidate=continuousQualityCandidate(p,selection);
    change.continuousOwner=p.continuousQuality;
    change.continuousAttachment=p.mediaAttachment;
    change.discoveryAbort=new AbortController();
    const discoveryDeadline=change.tappedAt+PREPARED_OFFER_BOUND_MS;
    const discoveryTimer=setTimeout(()=>change.discoveryAbort.abort(),Math.max(0,discoveryDeadline-performance.now()));
    let outcome;
    try{
      const pendingCompanion=p.continuousQuality.family.version===2
        &&!p.continuousQuality.family.video.some(row=>row.candidate_id===candidate.id);
      const wireSelection=pendingCompanion?playbackControlSelection(p,true):null;
      const accepted=!pendingCompanion||(continuousQualityCandidate(p,wireSelection)?.id===candidate.id
        &&await awaitContinuousSelectionAcceptance(p,change,wireSelection,discoveryDeadline));
      outcome=accepted?await p.continuousQuality.choose(candidate.id,()=>p.directedChange===change
        &&(p.controlIntentGeneration||0)===change.intentGeneration,
        {signal:change.discoveryAbort.signal,deadlineMs:discoveryDeadline}):
        p.directedChange===change?'retained_current':'superseded';
    }finally{
      clearTimeout(discoveryTimer);change.discoveryAbort.abort();change.discoveryAbort=null;
    }
    if(p.directedChange!==change)return "superseded";
    if(outcome==="continuous"){
      change.outcome=outcome;change.outcomeAt=performance.now();
      change.continuousCandidateId=candidate.id;
      const ledger=p.continuousQuality.protocol.ledger;
      const newest=ledger?.transactions.find(tx=>tx.intent_revision===ledger.latest_intent_revision)?.transaction_id;
      // Name the choice by its lineage root, so a later re-Prepare of the same
      // target still settles it (settleContinuousDirectedChange).
      change.continuousTransactionId=newest&&typeof p.continuousQuality.transactionRoot==="function"
        ?p.continuousQuality.transactionRoot(newest):newest;
      if(!settleContinuousDirectedChange(p))armContinuousObservation(p,change);
      notifyPlaybackControl();return outcome;
    }
    // A newer intent fenced this ask while it was still this change's own:
    // settle it, as the prepared path does, so nothing waits on it forever.
    if(outcome==="superseded"){settleDirectedChange(p,change,"superseded");return outcome;}
    fallBackDirectedChange(p,change,outcome);return outcome;
  }
  // Keep transport reports live while learning the owner's strict-reader
  // floor. Publish the new recipe only after this negotiation turn settles.
  if(previous) p.qualityNegotiatingSelection={change,selection:previous};
  try{ await discoverQualityControl(p); }
  finally{ if(p.qualityNegotiatingSelection&&p.qualityNegotiatingSelection.change===change) p.qualityNegotiatingSelection=null; }
  if(p.directedChange!==change||(p.controlIntentGeneration||0)!==change.intentGeneration){
    settleDirectedChange(p,change,"superseded"); return "superseded";
  }
  change.qualityIntent=qualityControlSupported(p)?qualityMediaIntent(p):null;
  let outcome="timed_out";
  try{ outcome=await awaitPreparedOffer(p,change.tappedAt); }catch(e){ outcome="timed_out"; }
  // A change already settled while the waiter confirmed -- a commit that beat
  // the confirmation, or an offer that did not bind and took its reopen --
  // keeps the outcome it settled with.
  if(p.directedChange===change&&!change.settled){ change.outcome=outcome; change.outcomeAt=performance.now(); }
  // A prepared successor is now this change's business: its commit settles it,
  // and its failure reopens through the same owner.
  if(outcome==="prepared") return outcome;
  if(outcome==="superseded"){ settleDirectedChange(p,change,"superseded"); return outcome; }
  fallBackDirectedChange(p,change,outcome);
  return outcome;
}
// A pending companion cannot discover its init while the primary source is
// refilling. The accepted parent sequence first names the exact candidate;
// only then may the existing family/Prepare path spend this same deadline.
function awaitContinuousSelectionAcceptance(p,change,selection,deadlineMs){
  const reporter=p?.controlReporter,signal=change?.discoveryAbort?.signal;
  if(!reporter||reporter.stopped||!signal||signal.aborted||performance.now()>=deadlineMs)return Promise.resolve(false);
  const minSequence=(Number(reporter.sequence)||0)+1;
  const generation=reporter.bootstrap?.generation,controlEpoch=reporter.bootstrap?.control_epoch;
  const trigger=notifyPlaybackControl();
  if(!trigger)return Promise.resolve(false);
  if(!p.controlWaiters)p.controlWaiters=[];
  const waiters=p.controlWaiters;
  return new Promise(resolve=>{
    const waiter={kind:'continuous_selection',minSequence,generation,controlEpoch,
      selection,intentGeneration:change.intentGeneration,change,settled:false,
      settle:accepted=>{
        if(waiter.settled)return;
        waiter.settled=true;signal.removeEventListener('abort',abort);
        const at=waiters.indexOf(waiter);if(at!==-1)waiters.splice(at,1);
        resolve(accepted===true);
      },extend:()=>{}};
    const abort=()=>waiter.settle(false);
    signal.addEventListener('abort',abort,{once:true});waiters.push(waiter);
    if(reporter.stopped||signal.aborted)waiter.settle(false);
  });
}
// The one reopen.
//
// Position is sampled NOW rather than at the tap. The incumbent kept playing
// for the whole wait -- up to the full bound -- and reopening at where the
// viewer was twelve seconds ago is a visible jump backwards on top of a
// quality change that already cost them a rebuffer.
function fallBackDirectedChange(p,change,why){
  if(!p||!change) return false;
  if(change.settled||p.directedChange!==change) return false;
  // A pause, resume or seek since the ask belongs to the viewer, so this change
  // may not reopen over it. It is still over: left unsettled, it would read as
  // a change in progress for as long as this stream plays.
  if((p.controlIntentGeneration||0)!==change.intentGeneration){
    settleDirectedChange(p,change,"superseded"); return false;
  }
  change.settled=true;
  if(change.commitTimer!=null){ clearTimeout(change.commitTimer); change.commitTimer=null; }
  change.outcome=why;
  change.outcomeAt=performance.now();
  if(change.retainIncumbent&&p.sessionId!==change.incumbentSessionId){
    // Exposure already changed the authoritative session. Its presentation
    // and recovery owner settle that state; this older optional ask cannot
    // declare retention or reopen over it after an acknowledgement is lost.
    change.cancellationOutcome="observation_unknown";
    return true;
  }
  // Manual preferences survive a declined optional target. The wire follows
  // the attached incumbent until Retry or an explicit restart owns a new ask.
  if(change.retainIncumbent&&p.sessionId===change.incumbentSessionId
    &&playbackOwnsAttachedMedia(p)&&change.standingSelection){
    const staged=preparedState(p);
    if(staged) abandonPreparedReplacement(p,"aborted","manual_quality_target_failed");
    p.qualityRetainedSelection={selection:change.standingSelection,
      intentGeneration:change.intentGeneration,sessionId:p.sessionId,change};
    settleQualityCancellation(p,change).then(outcome=>{change.cancellationOutcome=outcome;});
    change.noticeIntent="quality:"+change.intentGeneration+":"+change.tappedAt;
    raisePlaybackSurface("change_failed",{context:"change",intent:change.noticeIntent,
      title:"Quality change did not complete. Keeping the current stream.",
      detail:"Your preference is saved. Retry, or choose Apply with restart in Quality.",actions:["retry"]});
    notifyPlaybackControl();
    clientLog(Object.assign({level:"info",event:"quality_switch",detail:why,reason:"manual",
      message:"Optional manual quality target failed; keeping the current stream"},playbackContext()));
    return true;
  }
  // A voluntary trial may fail without interrupting a healthy incumbent.
  // Abort its one successor, restore the standing selection and back off.
  if(change.autoMove&&change.autoMove.retainIncumbent){
    const move=change.autoMove, now=performance.now();
    const staged=preparedState(p);
    if(staged) abandonPreparedReplacement(p,"aborted","auto_trial_failed");
    const cancellation=settleQualityCancellation(p,change);
    if(cancellation&&cancellation.then) cancellation.then(outcome=>{
      change.cancellationOutcome=outcome;
      clientLog(Object.assign({level:"info",event:"quality_cancellation",detail:outcome,
        message:"Optional quality target cancellation: "+outcome},playbackContext()));
    });
    p.autoRequestedHeight=null;
    if(p.abr){
      p.abr.requestedCandidateId=move.previousCandidateId||null;
      const state=p.abr.candidateState||{};
      if(move.candidateId) state.failedUntilMs={...(state.failedUntilMs||{}),[move.candidateId]:now+300000};
      else {
        p.abr.failedHeights=p.abr.failedHeights||new Set();
        p.abr.failedHeights.add(move.to);
      }
      state.upgradeSinceMs=null;
      p.abr.candidateState=state;
      p.abr.switching=false;
    }
    releaseAutoFallback(p);
    notifyPlaybackControl();
    clientLog(Object.assign({level:"info",event:"auto_quality_decision",detail:why,
      message:"Automatic quality trial did not complete; keeping the current stream"},playbackContext()));
    return true;
  }
  const v=document.getElementById("video");
  const pos=positionForPlaybackIntent(v,p);
  // The reopen's own create carries the rung explicitly, so the ask on the
  // wire has done its job and would otherwise keep re-announcing itself.
  p.autoRequestedHeight=null;
  if(change.autoMove&&p.abr){ p.abr.switching=false; releaseAutoFallback(p); }
  clientLog(Object.assign({level:"warn",event:"quality_switch",
    detail:`via=fallback why=${why}`,reason:change.reason||"manual",
    message:`prepared handoff did not carry the change (${why}); reopening the stream`},
    playbackContext()));
  // The fallback can replace PLAYER before it rejects. Keep its original
  // owner and trigger; clientLog otherwise fills identity from the new player.
  const context={session_id:p.sessionId||null,attempt:p.attemptId||null,
    file_id:p.fileId||null,title:p.title||null,method:p.method||null,
    vcodec:p.source?.video_codec||null,delivered_range:p.deliveredRange||null,
    delivered_dv_profile:p.deliveredDvProfile||null,reason:change.reason||"manual",control:{}};
  const trigger=String(why||"unknown").replace(/[^a-zA-Z0-9_.-]/g,"_").slice(0,64);
  const failed=error=>{
    // Error messages may contain a capability URL. Names/codes identify the
    // failure class without copying credentials or an unbounded response.
    const name=String(error?.name||"Error").replace(/[^a-zA-Z0-9_.-]/g,"_").slice(0,48);
    const rawCode=String(error?.code||error?.streamFailure?.code||"");
    const code=/^[a-zA-Z][a-zA-Z0-9_.-]{0,47}$/.test(rawCode)?rawCode:"";
    const rawStatus=error?.status??error?.status_code;
    const status=Number.isInteger(rawStatus)&&rawStatus>=100&&rawStatus<=599?rawStatus:null;
    clientLog(Object.assign({level:"error",event:"quality_fallback_failed",
      code:status,detail:`trigger=${trigger};cause=${name}${code?":"+code:""}${status?";http="+status:""}`,
      message:"The quality recovery failed after its prepared handoff failed"},context));
  };
  try{
    let running;
    if(change.fallback) running=change.fallback(why);
    else{
      PENDING_ATTEMPT_REASON="quality";
      // Publish the destination only when its reopen owns the new attempt.
      beginPlaybackControlSeek(p,pos);
      running=play(p.fileId,p.title||"",Math.round(pos*1000),p.knownDur||0,p.meta);
    }
    if(running&&running.catch) running.catch(failed);
  }catch(error){ failed(error); }
  return true;
}
// A directed change that ended without a reopen: the successor took the
// picture, or something newer replaced the whole ask.
function retainedQualityChange(p){
  const retained=p&&p.qualityRetainedSelection;
  return retained&&retained.sessionId===p.sessionId
    &&retained.intentGeneration===(p.controlIntentGeneration||0)?retained:null;
}
function retryQualityChange(){
  const p=PLAYER, retained=retainedQualityChange(p);
  if(!retained) return false;
  closeMenu();
  // Retry is a new media intent even when the saved preference is identical.
  const holder=p.abr||p;
  if(holder.mediaIntent) holder.mediaIntent.recipeKey=null;
  playbackSurfaceStep({intent_superseded:retained.change.noticeIntent});
  return requestQualityChange(p,"manual",null,null,retained.selection);
}
function applyQualityWithRestart(){
  const p=PLAYER, retained=retainedQualityChange(p);
  if(!retained||!p.fileId) return false;
  closeMenu();
  playbackSurfaceStep({intent_superseded:retained.change.noticeIntent});
  p.qualityRetainedSelection=null;
  const pos=positionForPlaybackIntent(document.getElementById("video"),p);
  PENDING_ATTEMPT_REASON="quality";
  beginPlaybackControlSeek(p,pos);
  return play(p.fileId,p.title||"",Math.round(pos*1000),p.knownDur||0,p.meta);
}
// The earliest film second the chosen target (or its re-Prepare lineage)
// holds media for: the boundary whose presentation settles the choice.
function continuousTargetBoundary(p,change){
  const owner=p&&p.continuousQuality,ledger=owner&&owner.protocol&&owner.protocol.ledger;
  if(!ledger||!change) return null;
  const root=id=>typeof owner.transactionRoot==="function"?owner.transactionRoot(id):id;
  let boundary=null;
  for(const tx of ledger.transactions||[]){
    if(root(tx.transaction_id)!==change.continuousTransactionId) continue;
    for(const interval of [...(tx.reserved||[]),...(tx.appended||[])]){
      const at=Number(interval.from_tick)/Number(interval.timescale);
      if(Number.isFinite(at)&&(boundary===null||at<boundary)) boundary=at;
    }
  }
  return boundary;
}
function continuousObservationDue(p,change,activeMs){
  const boundary=continuousTargetBoundary(p,change);
  if(boundary===null) return activeMs>=CONTINUOUS_CONTROL_BUDGET_MS;
  const v=/** @type {HTMLVideoElement|null} */ (document.getElementById("video"));
  if(!v) return false;
  const film=((p&&p.offset)||0)+(Number(v.currentTime)||0);
  return film>=boundary+CONTINUOUS_OBSERVATION_GRACE_SECONDS*Math.max(Number(v.playbackRate)||1,0);
}
function armContinuousObservation(p,change){
  let activeMs=0,last=performance.now();
  const poll=()=>{
    change.commitTimer=null;
    if(p.directedChange!==change||change.settled||settleContinuousDirectedChange(p)) return;
    const v=/** @type {HTMLVideoElement|null} */ (document.getElementById("video")),now=performance.now();
    if(v&&!v.paused&&!v.seeking) activeMs+=now-last;
    last=now;
    if(continuousObservationDue(p,change,activeMs)){
      settleDirectedChange(p,change,"observation_unknown","continuous");
      return;
    }
    change.commitTimer=setTimeout(poll,CONTINUOUS_OBSERVATION_POLL_MS);
  };
  change.commitTimer=setTimeout(poll,CONTINUOUS_OBSERVATION_POLL_MS);
}
function settleContinuousDirectedChange(p){
  const change=p?.directedChange,ledger=p?.continuousQuality?.protocol?.ledger;
  if(!change||change.settled||change.outcome!=="continuous"||!ledger
     ||p.continuousQualityPresented?.candidate_id!==change.continuousCandidateId) return false;
  // The newest transaction settles this choice when it is the choice's own or
  // the adapter's re-Prepare of that same target (its lineage root).
  const owner=p.continuousQuality,root=id=>typeof owner.transactionRoot==="function"?owner.transactionRoot(id):id;
  const transaction=ledger.transactions.find(tx=>tx.intent_revision===ledger.latest_intent_revision
    &&root(tx.transaction_id)===change.continuousTransactionId);
  if(!transaction||transaction.intent_revision!==ledger.latest_intent_revision
     ||transaction.intent_superseded||transaction.cancel_requested
     ||transaction.first_presented_tick==null||transaction.first_presented_at_ms==null) return false;
  const committed=settleDirectedChange(p,change,"committed","continuous");
  if(committed) p.autoRequestedHeight=null;
  return committed;
}
function settleDirectedChange(p,change,why,detail){
  const owned=change||(p&&p.directedChange);
  if(!p||!owned||owned.settled||p.directedChange!==owned) return false;
  owned.settled=true;
  owned.discoveryAbort?.abort();
  if(owned.commitTimer!=null){ clearTimeout(owned.commitTimer); owned.commitTimer=null; }
  owned.outcome=why;
  owned.outcomeAt=performance.now();
  if(detail!=null) owned.detail=detail;
  // The successor is visible, but the server has not accepted its committed
  // acknowledgement yet. Keep the exact selection that staged it until that
  // exchange succeeds: changing to plain Auto here makes the server reject
  // the commit as a different ask and retire the stream we just exposed.
  if(why!=="committed"||!owned.autoMove) p.autoRequestedHeight=null;
  // An unobserved continuous target is still the rung future loads request.
  if(why!=="committed"&&why!=="observation_unknown"&&owned.autoMove&&owned.autoMove.candidateId&&p.abr)
    p.abr.requestedCandidateId=owned.autoMove.previousCandidateId||null;
  if(owned.autoMove&&p.abr){
    if(why==="committed"){
      const now=performance.now(), move=owned.autoMove;
      if(move.candidateId){
        p.qualityCandidateId=move.candidateId;
        const state=p.abr.candidateState||{};
        state.lastSwitchMs=now;
        state.upgradeSinceMs=null;
        if(!move.emergency) state.switchTimesMs=(state.switchTimesMs||[])
          .filter(at=>now-at<3600000).concat(now).slice(-6);
        p.abr.candidateState=state;
      }
      p.autoHeight=typeof move.to==='number'?move.to:null;
      Object.assign(p.abr,{lastSwitchAtMs:now,stableSinceMs:now,
        mildSamples:0,upgradeSinceMs:null,previousRunway:null});
      recordAutoSwitch(p,move.from,move.to,move.switchReason,
        positionForPlaybackIntent(document.getElementById("video"),p),p.sessionId);
    }
    p.abr.switching=false;
    releaseAutoFallback(p);
  }
  return true;
}
// A viewer command, a teardown, a stream replacement. The ask is retired and
// nothing owes it a reopen.
function supersedeDirectedChange(p){
  const change=p&&p.directedChange;
  const settled=settleDirectedChange(p,change,"superseded");
  if(settled&&change.qualityIntent) settleQualityCancellation(p,change).then(outcome=>{change.cancellationOutcome=outcome;});
  return settled;
}
// The server cancels a preparation the moment the incumbent reports `waiting`
// or `stalled`, so an automatic move made from a stalled picture would spend
// the whole offer bound to be told no. A stalled reopen stays a reopen.
function directedChangeIncumbentReady(p,v){
  if(!p||!v||!p.started) return false;
  if(v.error||v.ended||p.waitAt) return false;
  if(!playbackOwnsAttachedMedia(p)) return false;
  return v.paused||Number(v.readyState)>=3;
}
// Settle every waiter whose request has now been answered. An exchange that
// failed settles them too, with null: "no answer" is an answer a stalled
// viewer can act on immediately, and making them wait out the full bound for
// it would add six seconds to a stall for nothing.
function settlePlaybackControlWaiters(p,request,response,error){
  const waiters=p&&p.controlWaiters;
  if(!waiters||!waiters.length) return;
  // The new owner has its own sequence space and did not answer this
  // observation. Let the reporter adopt it, but release every current recovery
  // owner immediately rather than extending a frozen wait to the hard cap.
  if(error&&error.code==="owner_changed"){
    clearPlaybackControlWaiters(p);
    return;
  }
  const sequence=Number(request&&request.sequence);
  if(!Number.isSafeInteger(sequence)) return;
  const action=(response&&response.action)||null;
  for(const waiter of waiters.slice()){
    const mine=sequence>=waiter.minSequence
      && request.generation===waiter.generation
      && request.control_epoch===waiter.controlEpoch;
    // An offer waiter is settled by rule, never by arrival: the exchange that
    // answers a directed change is rarely the one that carried it.
    if(waiter.kind==="offer"){ settlePreparedOfferWaiter(p,waiter,mine,response,error); continue; }
    if(waiter.kind==='continuous_selection'){
      if(p.directedChange!==waiter.change||(p.controlIntentGeneration||0)!==waiter.intentGeneration){
        waiter.settle(false);continue;
      }
      if(mine&&JSON.stringify(request.selection)===JSON.stringify(waiter.selection)
        &&response?.accepted_sequence===request.sequence&&!error)waiter.settle(true);
      continue;
    }
    if(mine) waiter.settle(action); else waiter.extend();
  }
  // A stop that follows its own last exchange leaves a reporter that will never
  // exchange again; anything still waiting on it is waiting on nothing.
  if(p.controlReporter&&p.controlReporter.stopped) clearPlaybackControlWaiters(p);
}
// Abandon every outstanding ask. Called when the reporter goes away, so a
// stalled owner falls through to its own behaviour at once rather than waiting
// out a bound for an exchange that can no longer happen.
function clearPlaybackControlWaiters(p){
  const waiters=p&&p.controlWaiters;
  if(!waiters) return;
  for(const waiter of waiters.slice()) waiter.settle(null);
}
// Readiness is an extensible relay value. Only the exact value this client
// understands authorizes a retry; absent and future values are both silence,
// never an inferred ready state.
function subtitleReadinessMeansReady(delivery){
  return !!delivery&&delivery.subtitle_readiness==="ready";
}
// One transition, one retry. The state belongs to the reporter generation and
// is reset by `startPlaybackControl`; repeated control cadence at `ready`
// cannot turn into a subtitle request storm.
function subtitleReadinessRetryTransition(state,delivery){
  const ready=subtitleReadinessMeansReady(delivery);
  const intent=state.controlIntentGeneration||0;
  const revision=delivery&&delivery.subtitle_revision||null;
  // The empty segment can precede the first control exchange; a missed
  // warming observation must not suppress recovery for the whole intent.
  const retry=ready&&(state.subtitleReadinessReady!==true||state.subtitleReadinessIntent!==intent||state.subtitleReadinessRevision!==revision);
  state.subtitleReadinessReady=ready;
  state.subtitleReadinessIntent=intent;
  state.subtitleReadinessRevision=revision;
  return retry;
}
// A failed caption is a caption notice. Exact unavailable observations spend
// one notice per selection/seek intent without changing video or track state.
function subtitleReadinessUnavailableNotice(player,delivery){
  if(!player||!delivery||delivery.subtitle_readiness!=="unavailable"
    ||player.burnedSub!=null||player.curSub==null||player.curSub<0
    ||nativeHlsSubtitleOrdinal(player,player.curSub)<0) return false;
  const intent=player.controlIntentGeneration||0;
  if(player._subtitleUnavailableIntent===intent&&player._subtitleUnavailableIndex===player.curSub) return false;
  player._subtitleUnavailableIntent=intent;
  player._subtitleUnavailableIndex=player.curSub;
  return true;
}
function nativeHlsSubtitleOrdinal(player,index){
  const track=player?.subs?.find(track=>track.index===index);
  if(!track?.native)return -1;
  // A local decision and its later HLS create can see different catalogs.
  // Select a remembered saved track through the ID-bound sidecar on this file.
  if((player.fileContext==null||player.fileContext.source_ref?.kind==="local")&&track.downloaded_subtitle_id
    &&player.preplay?.subtitleTrackId===track.downloaded_subtitle_id)return -1;
  // Refreshing the file's catalog does not add renditions to the attached HLS master.
  const native=player.mediaAttachment?.nativeSubtitles||player.subs.filter(track=>track.native===true);
  return native.findIndex(rendition=>track.downloaded_subtitle_id
    ? rendition.downloaded_subtitle_id===track.downloaded_subtitle_id
    : rendition.index===index&&!rendition.downloaded_subtitle_id);
}
// Re-selecting a subtitle rendition asks the HLS engine for the current
// segment again. Video stays attached throughout; this is subtitle I/O only.
// Put the cues on screen once the server says the track is ready, without
// touching the video.
//
// The obvious move — re-select the rendition so hls.js fetches the segment
// again — does not work, and that is measured rather than assumed. Against
// hls.js 1.6.16 (the build bundled when this was measured), `subtitleTrack = -1` then back, the same wrapped
// in `subtitleDisplay` off/on, a bounce through a sibling rendition, a purge
// of the fragment tracker, and a reselect with a nudge seek all leave the
// cue count at zero and produce exactly ONE request for the segment. hls.js
// does not re-request a subtitle fragment it has already processed, and the
// minified build exposes no stream controller to reach past it. So the empty
// `WEBVTT` body the server published while the sidecar was warming is what
// that rendition shows for the rest of the session.
//
// hls.js keeps already-processed empty fragments. Deliver the representation
// the server has actually published through the existing file route instead.
// Window cues share the whole track's absolute source timeline and accumulate
// on this one script track; complete publication replaces that partial view.
function retryReadyNativeSubtitle(player,delivery){
  if(!player||player.burnedSub!=null||player.curSub==null||player.curSub<0) return false;
  const ordinal=nativeHlsSubtitleOrdinal(player,player.curSub);
  if(ordinal<0) return false;
  if(player.hls){
    applyReadySubtitleSidecar(player,player.curSub,delivery&&delivery.subtitle_revision);
    return true;
  }
  if(!player.sessionId) return false;
  const video=/** @type {HTMLVideoElement} */ (document.getElementById("video"));
  const track=video&&video.textTracks&&video.textTracks[ordinal];
  if(!track) return false;
  track.mode="disabled";
  track.mode="showing";
  return true;
}
// Kept as the legacy whole-track entry point for older peers without revisions.
async function applyReadySubtitleSidecar(player,index){
  return applyReadySubtitleRevision(player,index,arguments[2]||null);
}
async function applyReadySubtitleRevision(player,index,revision){
  const video=/** @type {HTMLVideoElement} */ (document.getElementById("video"));
  if(!video) return;
  const off=player.offset||0;
  const intent=player.controlIntentGeneration||0;
  const session=player.sessionId;
  const context=player.fileContext;
  const fileId=player.fileId;
  const bootstrap=player.controlReporter&&player.controlReporter.bootstrap;
  const generation=bootstrap&&bootstrap.generation;
  const epoch=bootstrap&&bootstrap.control_epoch;
  const pending=player._subtitleSidecarRequest;
  if(pending&&pending.index===index&&pending.off===off&&pending.intent===intent
    &&pending.revision===revision&&pending.video===video&&pending.session===session
    &&pending.generation===generation&&pending.epoch===epoch) return;
  const request={index,off,intent,revision,video,session,generation,epoch};
  player._subtitleSidecarRequest=request;
  const serial=player._subtitleSidecarSerial=(player._subtitleSidecarSerial||0)+1;
  let text,complete;
  try{
    // The attached playlist owns the media namespace (including receiver
    // sessions). A file URL can point at an ingress with no worker cache.
    const playlist=player.probeUrl;
    const base=typeof playlist==="string"?playlist.split("?")[0].replace(/[^/]*$/,""):null;
    if(revision&&(!base||!session||!/^[A-Za-z0-9.-]{1,192}$/.test(revision)||revision.includes(".."))) return;
    const url=revision?tok(base+"subs/"+index+"/cached-"+revision):subUrl(index);
    const r=await fetch(url);
    // A revision can disappear after observation. Empty or absent snapshots
    // spend this observation and preserve usable cues; cadence cannot retry it.
    if(r.status===204) return;
    if(!r.ok) throw new Error("HTTP "+r.status);
    complete=revision?r.headers.get("x-plurx-subtitle-complete")==="true":true;
    text=await r.text();
  }catch(err){
    return;
  }finally{
    if(player._subtitleSidecarRequest===request) player._subtitleSidecarRequest=null;
  }
  if(PLAYER!==player||document.getElementById("video")!==video||player.curSub!==index
    ||(player.offset||0)!==off||(player.controlIntentGeneration||0)!==intent
    ||player.sessionId!==session||player.fileContext!==context||player.fileId!==fileId
    ||player._subtitleSidecarSerial!==serial
    ||(player.controlReporter&&player.controlReporter.bootstrap&&player.controlReporter.bootstrap.generation)!==generation
    ||(player.controlReporter&&player.controlReporter.bootstrap&&player.controlReporter.bootstrap.control_epoch)!==epoch) return;
  const Cue=window.VTTCue||window.TextTrackCue;
  const cues=[];
  for(const c of vttParse(text)){
    const en=c.end-off;
    if(en<=0) continue;
    try{ cues.push(new Cue(Math.max(0,c.start-off),en,c.text)); }catch(err){}
  }
  if(!cues.length) return;
  if(!video._vsubs) video._vsubs=video.addTextTrack("subtitles","");
  const track=video._vsubs;
  if(track.mode==="disabled") track.mode="hidden";
  const same=video._subtitleCueOwner&&video._subtitleCueOwner.player===player
    &&video._subtitleCueOwner.index===index&&video._subtitleCueOwner.off===off
    &&video._subtitleCueOwner.intent===intent;
  const existing=new Set();
  const key=c=>JSON.stringify([c.startTime,c.endTime,c.text]);
  const previous=Array.from(track.cues||[]),retained=[],fresh=[];
  // A window never removes an active or future cue from another window.
  // Expired cues retire as delivery advances, bounding the ordinary view.
  for(const c of previous){
    if(!complete&&same&&c.endTime>=Number(video.currentTime||0)-60){
      retained.push(c);existing.add(key(c));
    }
  }
  for(const cue of cues){
    if(existing.has(key(cue))) continue;
    fresh.push(cue);existing.add(key(cue));
  }
  // Also bound pathological overlapping long cues. Refuse a snapshot before
  // mutating the track, so an over-budget publication preserves valid cues.
  if(retained.length+fresh.length>65536
    ||retained.concat(fresh).reduce((bytes,c)=>bytes+c.text.length*2,0)>16*1024*1024) return;
  const keep=new Set(retained);
  for(const c of previous){if(!keep.has(c)){try{track.removeCue(c);}catch(err){}}}
  let added=0;
  for(const cue of fresh){try{track.addCue(cue);added++;}catch(err){}}
  if(!added&&!retained.length) return;
  video._subtitleCueOwner={player,index,off,intent};
  if(player.hls){
    // Keep rendition I/O alive: it owns warming the next window. An empty
    // script-track label excludes it from hls.js native-selection polling.
    try{ if(complete) player.hls.subtitleTrack=-1; else player.hls.subtitleDisplay=false; }catch(err){}
  }
  track.mode="showing";
  player._subOff=off;
}
function startPlaybackControl(v,p,bootstrap,keepEnhancementStatus=false){
  stopPlaybackControl(p,keepEnhancementStatus);
  p.controlLastRequest=null;
  p.controlLastResponse=null;
  p.controlLastExchangeAt=null;
  p.controlLastError=null;
  p.controlLastFailureLogAt=null;
  p.subtitleReadinessReady=undefined;
  if(!bootstrap || !window.PlurxPlaybackControl) return null;
  try{
    const attachment=p.mediaAttachment;
    const generationOwner=/** @type {typeof startPlaybackControl & {captureGeneration?:number}} */ (startPlaybackControl);
    const owner=Object.freeze({lifecycleId:CONTROL_CLIENT_ID,
      attachmentGeneration:generationOwner.captureGeneration=(generationOwner.captureGeneration||0)+1});
    // Keep observations on this control generation's physical source through
    // exposure. First-frame proof freezes its final commit before retirement.
    const capture=()=>p.mediaAttachment===attachment&&playbackOwnsAttachedMedia(p,true)
      ?PlurxPlaybackControl.capture(playbackControlSnapshot(document.getElementById("video"),p,
        p.preparedCommitting?.predecessor?.controlObservation
          ||p.preparedControlPending?.controlObservation),
        p.controlIntentGeneration||0,owner):null;
    // A Shared session also names B's successor transaction; dual-player
    // preparation stays the Developer switch every session honours.
    const shared=sharedPlaybackActive(p);
    // The preparation deadline's clock and discontinuity epoch, run from this
    // attachment's start so even its first offer is checked.
    const clock=typeof PlurxPlaybackControl.ElapsedClock==="function"
      ?new PlurxPlaybackControl.ElapsedClock({
        onDiscontinuity:reason=>notePreparedClockDiscontinuity(p,clock,reason)}):null;
    const reporter=new PlurxPlaybackControl.Reporter({bootstrap,
      clientInstanceId:CONTROL_CLIENT_ID,sharedSuccessor:shared,
      capture,clock,
      send:(url,body,signal,budgetMs)=>sendPlaybackControl(url,body,signal,
        p.controlReporter===reporter&&p.mediaAttachment===attachment?candidateLinkReceipt(p,shared?p.fileContext:p.fileId):null,shared?budgetMs:null),
      onAuthorityLost:()=>{
        if(p.controlReporter===reporter&&p.mediaAttachment===attachment)
          clearEffectiveProcessing(p);
      },
      onExchange:({request,response,error,capture:captured,sent})=>{
        if(continueStoppingPlaybackControl(p,reporter,v,request,response,captured)) return;
        if(!playbackOwnsAttachedMedia(p,true)||p.controlReporter!==reporter
          ||p.mediaAttachment!==attachment||captured.owner.lifecycleId!==owner.lifecycleId
          ||captured.owner.attachmentGeneration!==owner.attachmentGeneration) return;
        if(shared){
          const reconnecting=[503,429].includes(error?.status)&&error.code==="sharing_source_reconnecting";
          if(error?.status===410&&(error.code==="session_ended"||error.terminalReason==="session_ended")){
            endSharedPlayback(p);
            return;
          }
          if(reconnecting&&error.recoverySpent){
            showSharedRecovery(p,"control",true);
            finishSharedOutage(p);
            return;
          }
          if(response||reconnecting||error?.status===410){
            showSharedRecovery(p,"control",reconnecting);
            if(reconnecting) return;
          }
        }
        const switching=!!(p.preparedCommitting||p.preparedControlPending);
        // Old progress/commit responses settle protocol work only. Their
        // delivery reports and actions cannot describe the visible successor.
        if(switching){
          settlePlaybackControlWaiters(p,request,response,error);
          const pending=p.preparedControlPending;
          const status=Number(error?.status);
          const definitive=error&&(error.name==="PlaybackControlProtocolError"
            ||(Number.isFinite(status)&&status>=400
              &&![408,425,429,503].includes(status)));
          const terminal=!!response&&(response.action?.type==="terminal"||request.demand==="end");
          if((definitive||terminal)&&pending)
            recoverSharedCommittedReplacement(p,pending);
          else if((definitive||terminal)&&p.preparedCommitting){
            // No first frame may earn a commit after its reporter has lost
            // authority. Restore the retained incumbent before normal error
            // handling below records that source's terminal verdict.
            cancelPreparedFirstFrame(p);
          }else{
            if(response) settlePlaybackControlAcknowledgement(p,request);
            return;
          }
          if(pending) return;
        }
        if(captured.intentGeneration===(p.controlIntentGeneration||0)){
          const processing=effectiveHdrProcessing(response?.effective_processing,
            reporter.bootstrap.generation,p.deliveredRange);
          const processingChanged=JSON.stringify(p.effectiveProcessing)!==JSON.stringify(processing);
          p.effectiveProcessing=processing;
          const skip=processingSkipFromWire(response?.processing_skip,reporter.bootstrap.generation);
          const skipChanged=JSON.stringify(p.processingSkip)!==JSON.stringify(skip);
          p.processingSkip=skip;
          // A reply can omit a stage while the verified successor is being
          // handed over. The current reporter still owns the pending chip.
          const received=typeof enhancementStatusFromWire==="function"
            ?enhancementStatusFromWire(response?.enhancement_status,reporter.bootstrap.generation):null;
          const expectsFel=p.enhancement?.el_kind==="fel"||!!p.enhancement?.active?.includes("FEL");
          const previous=p.enhancementStatusIntent===captured.intentGeneration?p.enhancementStatus:null;
          const status=response?.action?.type==="terminal"||request.demand==="end"
            ||Number(error?.status)===410
            ||typeof nextEnhancementStatus!=="function"?null
            :nextEnhancementStatus(previous,received,processing,expectsFel,!!response);
          const statusChanged=JSON.stringify(p.enhancementStatus||null)!==JSON.stringify(status);
          p.enhancementStatus=status;
          p.enhancementStatusIntent=status?captured.intentGeneration:null;
          if((processingChanged||skipChanged||statusChanged)&&p===PLAYER&&typeof renderPlayerInfo==="function") renderPlayerInfo();
        }
        p.controlLastRequest=request;
        settlePlaybackControlWaiters(p,request,response,error);
        // An acknowledgement the server accepted is spent; one whose exchange
        // failed stays queued for the next.
        const committedBeforeEnd=!!(response&&request.demand==="active"
          &&request.render_state==="ended"
          &&request.acknowledgement&&request.acknowledgement.state==="committed");
        if(response) settlePlaybackControlAcknowledgement(p,request);
        // The active demand above was synthetic solely because commit+end is
        // invalid. Wake the real end snapshot immediately after the server
        // accepts that commit; ordinary cadence may be a full minute.
        if(committedBeforeEnd) reporter.notify();
        // The wire tag is `prepare`; the DECLARED name is
        // `prepare_replacement`, and switching on the declared name here is
        // the mistake that produces a silent no-op rather than a failure.
        //
        // The exchange carries this request's send mark: an offer may start or
        // continue staging only if it answers a request sent in the clock's
        // current epoch, and its `expires_in_ms` counts from that send. A
        // staging revalidating after a discontinuity is settled by any
        // current-epoch reply, with or without its offer.
        if(response&&captured.intentGeneration===(p.controlIntentGeneration||0)){
          const exchange={clock,sent,reporter};
          const offer=response.action
            &&response.action.type===PlurxPlaybackControl.PREPARE_ACTION_TAG?response.action:null;
          if(offer) handlePreparedReplacementAction(p,offer,exchange);
          notePreparedDeadlineReply(p,exchange,offer);
        }
        if(captured.intentGeneration===(p.controlIntentGeneration||0)&&response&&response.delivery){
          if(subtitleReadinessRetryTransition(p,response.delivery)) retryReadyNativeSubtitle(p,response.delivery);
          if(subtitleReadinessUnavailableNotice(p,response.delivery)) toast("Couldn't load that subtitle track");
        }
        // A terminal verdict can arrive on any exchange, and the reporter
        // stops on it — correctly, since it owns no recovery. But a stall an
        // later in the same lease would then find no reporter to ask and fall
        // through to the client's own guess, discarding the one answer the
        // server was sure of. Ruling D1 says the verdict is armed rather than
        // executed; this is where it is armed. It outlives the reporter and a
        // same-title session replacement, but not the lease.
        if(response&&response.action&&response.action.type==="terminal"){
          if(shared&&response.action.code==="session_ended"){
            endSharedPlayback(p);
            return;
          }
          const previous=p.sessionTerminal;
          const authority=previous&&previous.sessionId===p.sessionId&&previous.attachment===attachment
            &&['serving_fenced','authority_fenced'].includes(previous.reason);
          p.sessionTerminal=authority?previous:{sessionId:p.sessionId,attachment,reason:response.action.code||null};
          p.controlVerdict=response.action;
          p.controlVerdictExpiresAt=performance.now()+bootstrap.lease_timeout_ms;
        }
        if(response){
          const recovered=p.controlLastError;
          // Advisory only, and read by nothing that decides anything: the
          // Developer card shows the server's own last word on preparing so an
          // operator can tell "declined" from "never asked".
          p.controlLastPreparation=(response.delivery&&response.delivery.preparation)||null;
          p.controlLastResponse=response;
          if(response.effective_selection)
            p.deliveredSelection={sessionId:p.sessionId,selection:response.effective_selection};
          p.controlLastExchangeAt=Date.now();
          p.controlLastError=null;
          if(recovered) clientLog({level:"info",event:"playback_control",detail:"recovered",
            message:"playback-control exchange recovered; legacy recovery remained authoritative"});
        }
        if(error){
          const pending=p.preparedControlPending;
          if(shared&&pending?.sharedContext&&request.acknowledgement?.state==="committed"
            &&request.acknowledgement.action_id===pending.actionId){
            recoverSharedCommittedReplacement(p,pending);
            return;
          }
          const now=Date.now(), message=String(error.message||error);
          p.controlLastError={at:now,message};
          if(Number(error.status)===410){
            const previous=p.sessionTerminal;
            const authority=previous&&previous.sessionId===p.sessionId&&previous.attachment===attachment
              &&['serving_fenced','authority_fenced'].includes(previous.reason);
            p.sessionTerminal=authority?previous:{sessionId:p.sessionId,attachment,reason:error.terminalReason||null};
          }
          // The paused presentation was retired: Play must open the one
          // replacement rather than resume a loader into a dead playlist.
          if(PlaybackPolicy.isPauseGraceExpiry(error)&&PlaybackPolicy.parksPausedPlaybackError(
            {wantsPlayback:p.wantsPlayback,sessionId:p.sessionId,vod:p.vod})
            &&!PlaybackPolicy.pausedRetirementCurrent(p.pausedRetirement,p.sessionId)){
            p.pausedRetirement={sessionId:p.sessionId};
          }
          if(!p.controlLastFailureLogAt||now-p.controlLastFailureLogAt>=60000){
            p.controlLastFailureLogAt=now;
            // §3.3 row 18: the reporter owns no recovery, so a refused exchange
            // — `session_gone` on a committed successor's first one included —
            // changes nothing the viewer can see. The event is the only trace.
            raisePlaybackSurface("log_only",{attached:playbackSurfaceGeneration(p)});
            clientLog({level:"warn",event:"playback_control",
              detail:String(error.code||error.name||"exchange_failed"),message});
          }
        }
      }});
    p.controlReporter=reporter;
    // Kept so `flushPreparedSettlement` can build a capture this reporter will
    // accept after the player has stopped owning the media. Nothing else reads
    // it, and it is replaced with the reporter it belongs to.
    p.controlOwner=owner;
    reporter.start();
    return reporter;
  }catch(error){
    p.controlLastError={at:Date.now(),message:String(error&&error.message||error)};
    return null;
  }
}
// `requestId` is the SAME identity across a retry sequence (M5 §4.6.1). The
// server persists a create's answer under `request_id`, so replaying one
// recovers the session it already made instead of spawning a second encoder —
// which is what makes retrying a "still building" 503 safe at all. Absent, a
// fresh identity is minted, exactly as every caller had before.
async function openSession(fileId, opts, signal=null, requestId=null, restartSessionId=null, retry=null){
  const contract=vodClientContract();
  const body=Object.assign({},opts||{},
    {playback_id:PLAYBACK_ID,request_id:requestId||newRequestId(),source_telemetry:"film-v1"},contract.session);
  // The picture a reopen for another audio output keeps. Never on the wire.
  const playing=body.playing||null;
  delete body.playing;
  // The capabilities the plan was derived from, on the request that acts on
  // it. Without this the server has only the body's echo of its own decision
  // to go on, and an echo cannot carry `convert_dolby_vision` — no client has
  // ever been able to ask for a conversion, so the field is not on the wire
  // and the session keeps the `false` it was built with unless the server
  // derives it blind. Every create goes through here, so the remux open, the
  // transcode fallback, seeks and audio switches all send it from one place.
  // It is also the last build on the fleet holding
  // `plan_derivation.legacy_trusted` off zero.
  // A replay of one request_id can return the first attempt's session.
  // Keep its decoder evidence and engine even across a devicechange.
  const frozen=retry?.admission;
  const caps=frozen?frozen.caps:((typeof PLAYER!=="undefined"&&PLAYER&&PLAYER.capsSnapshot)
    ||currentCapsDocument());
  // A split request is a claim about this start's engine (hls.js plays the
  // alternate audio group; Safari's native parser ignores it), so the caps
  // token rides only this create. `split_audio:false` stays on the wire as
  // the explicit muxed request.
  // Without a usable caps document the legacy flag carries the request.
  const splitAv=body.split_audio===true&&capsDocumentIsUsable(caps);
  if(splitAv) delete body.split_audio;
  if(capsDocumentIsUsable(caps)){
    body.caps=splitAv
      ?Object.assign({},caps,{transports:[...(caps.transports||[]).filter(t=>t!=="hls-split-av-v1"),"hls-split-av-v1"]})
      :caps;
    // The other half of the same question. `/decision` is asked with the
    // quality menu's force on the query string; a create that hands the server
    // the document but not the force is re-derived under `Force::Auto`, which
    // is a DIFFERENT question — and for the two cases where Auto and Original
    // disagree it answers worse. On `Quality → Original` for a 4K title above
    // this browser's HEVC ceiling, Auto derives a transcode and therefore
    // `preserve_dolby_vision = false`, so the viewer who asked for the
    // untouched original gets the Dolby Vision stripped and the server logs a
    // `plan_mismatch` against its own player. The same happens wherever a
    // learned decode limit applies, which Original exists to bypass.
    //
    // Sent only alongside the caps because `overrides` is read only by
    // `review_client_plan`, which only runs when the document is usable.
    const force=(typeof qualityForce==="function")?qualityForce():"auto";
    if(force && force!=="auto") body.overrides=Object.assign({force},body.overrides||{});
  }
  // The viewer turned "Keep a reusable copy" off for this playback; every
  // create of it (open, fallback, seek, audio switch) carries that choice.
  if(typeof retainOutputOn==="function"&&!retainOutputOn())
    body.overrides=Object.assign({},body.overrides||{},{retain_output:false});
  // HEVC copy can select native HLS even on an otherwise MSE browser.
  // Keep the flat fallback and v2 evidence on the same MP4 decoder.
  const player=typeof PLAYER!=="undefined"?PLAYER:null;
  const hevcCopy=!!body.copy&&["hevc","h265","hevc10"].includes(String(player?.source?.video_codec||"").toLowerCase());
  const transport=frozen?frozen.transport:(typeof plannedHlsTransport==="function"?plannedHlsTransport(hevcCopy):null);
  if(transport&&opts?.presentation!=="direct"){
    body.transport=transport;
    if(!frozen&&body.caps){
      const codecs=browserAudioCodecs(transport);
      body.caps={...body.caps,audio:codecs.split(","),audio_sink_version:2,
        audio_sinks:browserAudioSinks(codecs,browserOutputChannelsCached(),transport,!heightRenderFailed(player,fileId))};
    }
  }
  if(retry&&!frozen) retry.admission={transport,caps:body.caps};
  // Do not update the installed claim until the matching response attaches.
  // A failed or superseded create leaves the incumbent's route unchanged.
  const rememberAudio=info=>{
    if(player&&info&&body.caps?.audio_sinks){
      if(!player.sessionAudioClaims) player.sessionAudioClaims=new WeakMap();
      player.sessionAudioClaims.set(info,{audio:body.caps.audio,audio_sinks:body.caps.audio_sinks,
        audio_sink_version:body.caps.audio_sink_version});
      if(!player.sessionAudioTransports) player.sessionAudioTransports=new WeakMap();
      player.sessionAudioTransports.set(info,transport);
    }
    return info;
  };
  const fileContext=playbackFileContext(fileId);
  if(fileContext.source_ref.kind!=="local"){
    // The same start clock a Local create sends; B carries it to the Source.
    const startupRemainingMs=typeof preparationRemainingMs==='function'?preparationRemainingMs(signal):null;
    // Shared initial Start never inherits a Local control/recovery envelope.
    // Actual supplied unsupported fields are refused by the typed adapter.
    if(opts&&opts.presentation==="direct"){
      // Original bytes: no segment budget, HLS transport, rung or native
      // subtitle group exists for them, and the Source refuses a subtitle ask.
      body.presentation="direct";
      for(const field of ["block_budget_secs","transport","height","copy","native_subtitles","subtitle"]) delete body[field];
      return SHARED_DECISION.start(fileContext,body,signal,startupRemainingMs);
    }
    const natives=(player&&player.subs||[]).filter(sub=>sub.native===true);
    if(natives.length){body.native_subtitles=true;if(natives.some(sub=>sub.index===player.curSub))body.subtitle=player.curSub;}
    if(body.height==null&&!Object.hasOwn(opts||{},"height"))delete body.height;
    return rememberAudio(await SHARED_DECISION.start(fileContext,body,signal,startupRemainingMs));
  }
  // HLS sessions carry native WebVTT renditions whenever this server says a
  // track can become one. Publishing the group up front lets a later subtitle
  // selection and a readiness-directed re-fetch stay inside the current video
  // item rather than reopening it.
  if(player&&qualityForce()==='auto'&&SERVER&&SERVER.playback_display_aware_auto
    &&SERVER.display_aware_auto_protocol==='route-v1'){
    // The intent below names the height: a body height can leave Auto's own
    // policy, and here it is only the last one Auto settled on.
    if(playing) delete body.height;
    // A retained quality change carries its own row, so its own grade.
    const retained=body.reopen_reason==='route'&&body.candidate_id
      &&(player.qualityCandidates||[]).find(row=>row.id===body.candidate_id);
    const hdr10=playing?playing.hdr10:retained?retained.grade==='hdr10':null;
    if(hdr10!=null){ if(hdr10) body.hdr10=true; else delete body.hdr10; }
    const id=body.candidate_id||!playing&&player.abr&&player.abr.requestedCandidateId||player.qualityCandidateId;
    const candidate=qualityCatalogSelectionCurrent(player)
      &&(player.qualityCandidates||[]).find(row=>row.id===id);
    const selection=playbackControlSelection(player);
    if(candidate&&((candidate.route==='encode')===!body.copy)
      &&(body.height==null||body.height===candidate.target_height)
      &&(!playing||candidate.target_height===playing.height&&(candidate.grade==='hdr10')===playing.hdr10)
      &&qualityCandidateNameable(player,candidate,body.caps?.audio_sinks)){
      selection.quality={mode:'auto',candidate_id:id,
        ...(candidate.route==='encode'?{height:candidate.target_height}:{})};
    }else{
      // A compatibility recovery may change route without choosing a catalog
      // recipe. Never let the incumbent's identity undo that explicit change.
      // The server binds an unnamed copy to its own copy row.
      const height=playing?playing.height:body.height;
      selection.quality={mode:'auto',...(!body.copy&&height>0?{height}:{})};
    }
    body.quality_auto=true;
    body.intent=qualityMediaIntent(player,selection);
  }
  delete body.candidate_id;
  // Said on every session: a subtitle burned later in this playback inherits it.
  if(typeof imageSubtitlesForHdr==="function"&&imageSubtitlesForHdr()) body.subtitle_burn_pq=true;
  const natives=(player&&player.subs||[]).filter(s=>s.native===true);
  if(natives.length){
    body.native_subtitles=true;
    if(natives.some(s=>s.index===player.curSub)) body.subtitle=player.curSub;
  }
  // Where this start sits in the control ordering, so a server that has since
  // accepted a later seek can refuse to produce a destination the viewer has
  // already scrolled past. The client's own `_seekToken` discards the response
  // either way; this saves the server the work rather than the client the
  // confusion. Omitted when no exchange has been accepted yet — a first play
  // has no earlier ask to be stale against.
  const acceptedSequence=player&&Math.max(
    Number(player.controlReporter&&player.controlReporter.sequence)||0,
    Number(player.controlSequenceFloor)||0);
  if(Number.isFinite(acceptedSequence)&&acceptedSequence>0) body.control_sequence=acceptedSequence;
  // A null height is the *absence* of a request, not a request for nothing:
  // sending the key would have the server clamp null to its floor.
  if(body.height==null) delete body.height;
  const following=PLAYER&&PLAYER.libraryChannel;
  if(following){
    const result=await api(`/library-channels/${encodeURIComponent(following.channel_id)}/sessions`,{
      method:"POST",signal,body:{generation_id:following.generation_id,
        occurrence:following.occurrence,tune_sequence:following.tune_sequence,playback:body}});
    if(!result||!result.playback||!result.library_channel
      ||Number(result.library_channel.tune_sequence)!==Number(following.tune_sequence))
      throw Object.assign(new Error("The channel tune response was stale."),{code:"channel_occurrence_changed"});
    PLAYER.libraryChannel=Object.assign({},following,result.library_channel);
    return rememberAudio(result.playback);
  }
  // A forced recovery creates a new attachment even while the failed one
  // still owns its session id. Only that exact continuous predecessor may
  // enroll a fresh family; healthy replacement paths keep their incumbent.
  const continuous=body.transport==='hlsjs'&&(!player?.sessionId
      ||player.sessionId===restartSessionId&&player.continuousQualityBootstrap)
    ?await openContinuousQualitySession(playbackFileContext(fileId).source_ref.file_id,body,player,signal,restartSessionId):null;
  if(continuous) return rememberAudio(continuous);
  const linkReceipt=typeof candidateLinkReceipt==='function'?candidateLinkReceipt(player,fileId):null;
  // Every attempt, the first and each retry of the ladder, tells the server
  // what this preparation still has, so the server answers inside it rather
  // than on a 10 s guess.
  const startupRemainingMs=typeof preparationRemainingMs==='function'?preparationRemainingMs(signal):null;
  return rememberAudio(await api(playbackFileApiPath(fileId,"hls/sessions"),{method:"POST",body,signal,linkReceipt,startupRemainingMs}));
}
// A cancellable wait. The newer intent's abort is the same signal the create
// itself is carrying, so a retry sleeping between attempts is cancelled by the
// thing that cancels the attempts (M5: "any newer intent cancels the whole
// sequence").
function playbackRetryDelay(ms, signal){
  return new Promise((resolve,reject)=>{
    const superseded=()=>Object.assign(new Error("Playback preparation superseded."),
      {name:"AbortError"});
    if(signal&&signal.aborted) return reject(superseded());
    let timer=null;
    const cancel=()=>{ if(timer!=null){clearTimeout(timer);timer=null;} reject(superseded()); };
    timer=setTimeout(()=>{
      timer=null;
      if(signal) signal.removeEventListener("abort",cancel);
      resolve();
    },ms);
    if(signal) signal.addEventListener("abort",cancel,{once:true});
  });
}
// The context a failed create will be classified in, computed the way
// `failPreparation` computes it — from the PREDECESSOR, because that is the
// player still standing when the failure is surfaced. A create over an
// attached predecessor is a refused CHANGE (§3.3 row 7) and keeps today's
// banner; row 6's retry is the START context and nothing else.
function playbackCreateRetryContext(){
  const p=PLAYER, predecessor=(p&&p.mediaPredecessor)||p;
  return predecessor&&predecessor.started?"change":"start";
}
// M5 addition 1 — the create "not yet" retry (contract §3.3 row 6).
//
// The same create, under the same request identity, on the review's ladder
// (1 s · 2 s · 4 s), bounded by an ABSOLUTE 60 s deadline from the first
// attempt. Three properties the review asked for, and each is a line here:
//
//   * the deadline is absolute, so a server that holds every create for a
//     minute cannot stretch the sequence — the watchdog fires on the clock,
//     not between attempts;
//   * a success that lands AFTER the deadline is released, never attached: the
//     viewer has already been told this attempt is over, and an encoder nobody
//     is watching is a hardware slot held for nobody;
//   * a newer intent aborts the signal, which cancels the attempt in flight
//     and the sleep between attempts alike.
//
// When the ladder or the deadline is spent the OWNER stops the player and
// raises `exhausted` (§3.0, §3.4) — this function is that owner, which is why
// the stop is here and not in the presenter.
//
// `answeredLocally(failure)` lets a call site that has a better answer than
// waiting keep it: `startCopyHls` turns `vod_index_pending` into a progressive
// remux immediately, and making it wait seven seconds for a stream it can
// already play would be a regression dressed as a recovery.
async function openSessionRetryingNotYet(fileId, opts, signal, options){
  const settings=options||{};
  const where=settings.context||playbackCreateRetryContext();
  const answeredLocally=settings.answeredLocally||null;
  // The preparation owner this sequence runs inside, and the only absolute
  // bound it has (ruling 2). Every shipped create already runs inside one —
  // `startCopyHls` refuses to open without it — and M5's own 60 s watchdog
  // could never fire behind a 20 s one, so it is gone rather than left as a
  // branch that reads like a bound and is not. Refuse an ownerless sequence
  // rather than leave the next caller an unbounded one.
  const preparation=settings.preparation||null;
  if(!preparation) throw Object.assign(
    new Error("A create-retry sequence needs a preparation owner to bound and cancel it."),
    {name:"TypeError"});
  const requestId=newRequestId();
  const began=Date.now();
  const sequence={raised:false,refusal:null};
  const pendingSessions=new Set();
  const superseded=()=>Object.assign(new Error("Playback preparation superseded."),
    {name:"AbortError"});
  // Two things about the raise below, both of them decisions rather than
  // accidents. The DETAIL is the server's own sentence, the last thing it said
  // about this stream: both ways the sequence ends have one — the ladder is
  // spent only after a refusal, and the preparation deadline ends the SEQUENCE
  // only when one has already arrived — so the viewer reads why the stream is
  // not here rather than "Playback could not prepare." And the class's
  // `keep_waiting` is deliberately ABSENT from the ACTIONS; putting it back
  // would be a regression rather than a fix. §3.1's web Keep waiting is
  // `armStall` re-armed, and on this path nothing is attached: the watchdog it
  // arms calls `stallDiagnose`, which returns on its first line
  // (`!playbackOwnsAttachedMedia(p)`). The button would clear the prompt and do
  // nothing, leaving a stopped black player whose only way out is the chrome's
  // Close. Try again re-runs the whole open, which IS the honest "one more
  // bounded attempt" here. Ruled 2026-09-13, alongside the ruling that put the
  // action on the two STALL sites, where there is a detector to re-arm.
  const exhaust=reason=>{
    if(!sequence.raised){
      sequence.raised=true;
      stopPlayerForExhaustion();
      raisePlaybackSurface("owner_exhausted",{context:where,player_stopped:true,
        title:"Playback is stalled.",
        detail:(sequence.refusal&&sequence.refusal.message)
          ||"the server did not finish starting this stream",
        actions:["retry","close"]});
    }
    return Object.assign(new Error("The server did not finish starting this stream."),
      {name:"PlaybackCreateExhausted",surfaceRaised:true,createRetryReason:reason});
  };
  // What the preparation deadline MEANS to a sequence the server has been
  // answering "not yet" to: this owner's ladder ending, on the owner's clock.
  // Nothing to answer with before the first refusal — a create that is merely
  // slow is a preparation that timed out, and says so.
  preparation.expiry=()=>(sequence.refusal?exhaust("preparation_deadline"):null);
  try{
    for(let attempt=0;;attempt+=1){
      if(signal&&signal.aborted) throw superseded();
      let info;
      try{
        info=await openSession(fileId,opts,signal,requestId,settings.continuousRestartSessionId||null,sequence);
      }catch(error){
        const failure=error&&error.streamFailure;
        if(failure?.code==='media_session_handoff_pending'&&failure.pending_session_id)
          pendingSessions.add(failure.pending_session_id);
        if(signal&&signal.aborted) throw superseded();
        if(answeredLocally&&failure&&answeredLocally(failure)) throw error;
        const source=PlaybackPolicy.createRefusalSource(failure,where);
        const step=PlaybackPolicy.createRetryStep({
          attempt,elapsedMs:Date.now()-began,source});
        if(step.action==="fail") throw error;
        // The refusal this sequence is about, kept before either ending can
        // use it: the ladder's own exhaustion and the preparation deadline's
        // read the same sentence.
        sequence.refusal=failure;
        if(step.action==="exhausted") throw exhaust(step.reason);
        // Still building. One fault for the sequence, not one per attempt: the
        // ring is for distinct faults, and a viewer watching a spinner does not
        // need four identical rows behind it.
        const explained=PlaybackPolicy.streamFailureOverlay(failure);
        raisePlaybackSurface("create_503_not_yet",{context:where,
          title:explained?explained.title:"Still preparing this stream…",
          detail:explained?explained.detail:failure.message},{once:true});
        clientLog(Object.assign({level:"info",event:"create_retry",
          detail:failure.code||String(failure.status),
          message:`the server is still building this stream — retrying in ${step.delayMs}ms`},
          playbackContext()));
        await playbackRetryDelay(step.delayMs,signal);
        continue;
      }
      // A session the sequence no longer owns belongs to nobody. Reachable now
      // that the preparation deadline is the one that ends this: it aborts the
      // signal, and the create already in flight still lands.
      if(signal&&signal.aborted){
        pendingSessions.delete(info&&info.session_id);
        releaseSession(info&&info.session_id);
        throw superseded();
      }
      // The successful response transfers this same family's ownership to
      // its attachment. Earlier refused families still belong to this owner.
      pendingSessions.delete(info&&info.session_id);
      return info;
    }
  }finally{
    for(const session of pendingSessions) releaseSession(session);
    // A hook left behind would answer the NEXT operation's deadline with this
    // sequence's exhaustion.
    preparation.expiry=null;
  }
}
// Take on a newly-opened session's identity, and attach it.
//
// One function for the same reason `transcodeOpts` is one function: SIX paths
// open a session — cold start, seek, audio switch, subtitle switch, the
// copy-HLS path, the transcode fallback — and a response field wired into five
// of them is a bug that only appears on the sixth. That is exactly how seeking
// came to drop the burned subtitle, and `vod` would have gone the same way.
//
// `wantSec` is where the viewer expects to be in film time. Every HLS response
// maps through this response's source origin onto the item's local clock.
// The returned absolute position is also what the stall watchdog is armed with.
function attachSession(v, t, info, wantSec){
  clearEffectiveProcessing(t);
  if(t.fileContext&&playbackFileContext(t.fileContext).source_ref.kind!=="local"){
    const context=playbackFileContext(t.fileContext),bound=info&&info._sharedContext;
    if(!bound||playbackFileKey(bound)!==playbackFileKey(context)||bound.session_id!==info.session_id)playbackFileReject();
  }
  stopPlaybackControl(t);
  t.controlRenderOverride=null;
  t.controlObservationOverride=null;
  t.offset=Number.isSafeInteger(info.media_origin_ms)?info.media_origin_ms/1000:(Number.isFinite(info.start_seconds)?info.start_seconds:0);
  t.encoder=info.encoder||null;
  // Another session's sample does not describe this one: Playback info and
  // the server rows wait for this session's first answer.
  t.health=null; t.healthObservedAt=null; delete t.healthPollFailed;
  t.sessionId=info.session_id||null;
  t.deliveredSelection={sessionId:t.sessionId,
    selection:{height:info.height,dynamic_range:info.delivered_dynamic_range||null}};
  const installedAudio=t.sessionAudioClaims?.get(info);
  if(installedAudio&&t.capsSnapshot){
    t.capsSnapshot={...t.capsSnapshot,...installedAudio};
    t.audioClaimTransport=t.sessionAudioTransports?.get(info)||null;
    // A devicechange during a slow create may have compared the previous
    // engine's claim. Recheck after the new session owns the attachment.
    if(t.sessionId&&t===PLAYER) scheduleAudioRouteCheck();
  }
  t.deliveredAudio=info.delivered_audio&&typeof info.delivered_audio==='object'?info.delivered_audio:null;
  // It describes this session and the track it was started for; a soundtrack
  // switch inside the session leaves it behind.
  const deliveredTrack=t.audio&&t.audio[t.curAudio];
  t.deliveredAudioFor=t.deliveredAudio&&t.sessionId&&deliveredTrack&&Number.isSafeInteger(deliveredTrack.index)
    ?{session:t.sessionId,track:deliveredTrack.index}:null;
  if(t.fileContext&&playbackFileContext(t.fileContext).source_ref.kind!=="local"){
    t.fileContext=info._sharedContext;
    t.meta={...(t.meta||{}),fileContext:t.fileContext};
  }
  t.streamId=null;
  t.vod=!!info.vod&&t.offset===0;
  t.rangePresentation=!t.vod;
  if(Array.isArray(info.ladder)&&info.ladder.length) t.ladder=info.ladder;
  t.qualityCandidates=Array.isArray(info.quality_candidates)?info.quality_candidates:null;
  t.measuredCandidateOutputs=Array.isArray(info.measured_candidate_outputs)?info.measured_candidate_outputs:null;
  t.qualityCandidateId=info.quality_candidate_id||null;
  t.qualityProtocol=info.display_aware_auto_protocol==='route-v1'?'route-v1':null;
  if(t.abr){
    t.abr.requestedCandidateId=t.qualityCandidateId;
    installQualityCatalogContext(t);
  }
  if(info.prior_kbps>0) t.priorKbps=info.prior_kbps;
  // The one site every session passes through — transcode start, startCopyHls,
  // startTranscodeFallback, the subtitle burn, rung and audio re-opens — so the
  // badge follows the session and not the decision. Absent (an old server, or a
  // create whose source lookup came back None) keeps whatever we had: the
  // decision's value is still the best answer. MEDIA-BADGES-PLAN.md §3.2.
  if(info.delivered_dynamic_range) t.deliveredRange=info.delivered_dynamic_range;
  // Absent means "this session carries no Dolby Vision", which is an answer,
  // so it is written unconditionally where the range beside it is not: a
  // session that stripped must clear a profile an earlier decision reported.
  if(info.delivered_dynamic_range) t.deliveredDvProfile=info.delivered_dolby_vision_profile||null;
  // HDR10+ follows the session the same way, and its absence is no answer
  // (a re-encode owned by another node), so it never keeps a predecessor's.
  if(info.delivered_dynamic_range) t.deliveredHdr10Plus=info.delivered_hdr10plus??null;
  // The enhancement belongs to this session, so a replacement never inherits
  // its predecessor's: absent is "no Dolby Vision enhancement here".
  t.enhancement=playbackEnhancementFromWire(info.enhancement);
  // The HDR10+ row is this session's too; absent means not an HDR10+ title.
  t.hdr10plus=info.hdr10plus&&typeof info.hdr10plus==='object'?info.hdr10plus:null;
  // …and repaint, or the chip keeps its pre-session HTML forever while the
  // one-second stats panel follows the new truth. That is how "DV P7 → HDR10"
  // sat beside "Dynamic range: SDR" on a tone-mapped reference episode I: both
  // surfaces call dynamicRangeBadge() with the same arguments, but only the
  // panel repaints. renderPlayerInfo() is otherwise painted once, at session
  // open — before the route is chosen and before the forced-burn override.
  // MEDIA-BADGES-PLAN.md requires the chip and the panel row to agree.
  t.continuousQualityBootstrap=info.continuous_quality||null;
  t.probeUrl=info.playlist_url;
  const into = Math.max(0,(Number(wantSec)||0)-(t.offset||0));
  t.controlPositionHintSec=(t.offset||0)+into;
  attachHls(v, info.playlist_url, into);
  // The legacy range hint can survive a response that omits its grade.
  // The quality control uses only this attachment's reported range.
  if(t.mediaAttachment){
    t.mediaAttachment.qualityRange=info.delivered_dynamic_range||null;
    t.mediaAttachment.qualityHdr10Plus=info.delivered_dynamic_range?info.delivered_hdr10plus??null:null;
  }
  startPlaybackControl(v,t,info.control||null);
  t.effectiveProcessing=effectiveHdrProcessing(info.effective_processing,
    t.controlReporter?.bootstrap?.generation,info.delivered_dynamic_range);
  // A new session has no skipped upgrade yet. Without this, the first control
  // exchange saw undefined -> null as a change and repainted the panel.
  t.processingSkip=null;
  t.enhancementStatus=null;
  if(t===PLAYER) renderPlayerInfo();
  markPlaybackControlSeekExecuted(t,wantSec||0);
  return into + (t.offset||0);
}
// Tell the server we are finished with a stream. Without this the encoder
// lives on for the idle timeout plus a reaper tick — over a minute of a
// hardware slot held for nobody — every time a player closes or replaces its
// stream. `keepalive` is what makes it survive the page going away, and is
// also why the route authenticates by session id rather than by header.
// Release once `settled` answers. A page that goes away first sends it then.
const WAITING_RELEASES=new Map();
function releaseSessionAfter(sessionId,settled,token){
  WAITING_RELEASES.set(sessionId,token);
  settled.catch(()=>{}).then(()=>{
    if(WAITING_RELEASES.delete(sessionId))releaseSession(sessionId,token);
  });
}
function releaseWaitingSessions(){
  for(const [sessionId,token] of [...WAITING_RELEASES]){
    WAITING_RELEASES.delete(sessionId);releaseSession(sessionId,token);
  }
}
function releaseSession(sessionId,token=TOKEN){
  if(!sessionId) return;
  const current=typeof PLAYER==="undefined"?null:PLAYER;
  const owner=[current,current?.mediaPredecessor].find(p=>p
    &&(p.sessionId===sessionId||p.sharedDirect?.session_id===sessionId));
  const context={session_id:sessionId,attempt:owner?.attemptId||null,
    file_id:owner?.fileId||null,title:owner?.title||null,method:owner?.method||null,
    vcodec:owner?.source?.video_codec||null,delivered_range:owner?.deliveredRange||null,
    delivered_dv_profile:owner?.deliveredDvProfile||null,reason:"release",control:{}};
  const failed=(error,status=null)=>{
    const name=String(error?.name||"Error").replace(/[^a-zA-Z0-9_.-]/g,"_").slice(0,48);
    const rawCode=String(error?.code||"");
    const code=/^[a-zA-Z][a-zA-Z0-9_.-]{0,47}$/.test(rawCode)?rawCode:"";
    clientLog(Object.assign({level:"error",event:"session_release_failed",code:status,
      detail:status?`http=${status}`:`cause=${name}${code?":"+code:""}`,
      message:"The server session could not be released; cleanup is unconfirmed"},context));
  };
  try{
    fetch(API+`/hls/${sessionId}`,{method:"DELETE",keepalive:true,
      headers:token?{"authorization":"Bearer "+token}:{}}).then(response=>{
        if(!response.ok) failed(null,response.status);
      },error=>failed(error));
  }catch(error){ failed(error); }
}
// A Shared direct session ends with the attachment that reads it: the same
// DELETE retires it. B also retires it after 300 s with no open body and no
// byte request, which is why a resume after a long pause can find it gone.
function releaseSharedDirect(p){
  const direct=p&&p.sharedDirect;
  if(!direct) return;
  p.sharedDirect=null;
  releaseSession(direct.session_id);
}
// Take on a Shared direct session and attach its byte URL. Direct play has no
// playlist, status or control exchange, Local or Shared, so nothing here names
// an HLS session or starts a reporter: the B session lives in `sharedDirect`,
// owned by the attachment minted below, and the URL carries its binding.
function attachSharedDirect(v,t,info,wantSec){
  const context=playbackFileContext(t.fileContext),bound=info&&info._sharedContext;
  if(context.source_ref.kind==="local"||!bound||info.presentation!=="direct"
    ||playbackFileKey(bound)!==playbackFileKey(context)||bound.session_id!==info.session_id
    ||info.url!==playbackFileUrl(bound,"direct")) playbackFileReject();
  const at=Math.max(0,wantSec||0);
  stopPlaybackControl(t);
  t.controlRenderOverride=null;
  t.controlObservationOverride=null;
  t.fileContext=bound;
  t.meta={...(t.meta||{}),fileContext:bound};
  t.sessionId=null; t.streamId=null; t.vod=false; t.offset=0;
  t.method='direct_play'; t.copyHls=false; t.started=false; t.enhancement=null; t.hdr10plus=null;
  t.directUrl=info.url; t.probeUrl=info.url;
  if(t===PLAYER) renderPlayerInfo();
  resetMediaSource(v);
  const attachment=beginPlaybackMediaAttachment(t,{sourceVideo:true});
  const direct={session_id:info.session_id,attachment,timeline:false};
  t.sharedDirect=direct;
  setPlaybackMediaSource(v,info.url);
  markPlaybackControlSeekExecuted(t,at);
  v.onloadedmetadata=()=>{
    if(!attachment.current()) return;
    v.onloadedmetadata=null;
    direct.timeline=true;
    applyPlaybackAttachmentPosition(v,t,attachment,at); };
  applyPlaybackTransportIntent(v,t);
  return at;
}
// The element could not read its Shared direct session: B retired it after a
// long pause, or the transfer failed. Answered once, through the ordinary
// media-change owner, by a fresh direct Start at the current position. The
// allowance belongs to an attachment that reached a timeline, so a successor
// that fails before its metadata cannot restart again: its error takes the
// ordinary failure path. Only a network error (2) — what a refused byte range
// is — qualifies; a decode or format error is not an expiry and keeps the
// compatibility rescue.
function restartSharedDirectAfterError(v,p,code){
  const direct=p&&p.sharedDirect;
  if(!direct||!direct.timeline||!direct.attachment.current()||code!==2) return false;
  direct.timeline=false;
  const pos=positionForPlaybackIntent(v,p);
  beginPlaybackControlSeek(p,pos,false);
  clientLog(Object.assign({level:"info",event:"shared_direct_restart",detail:"media_error_"+code,
    message:"the shared direct session could not be read — starting a fresh one at the saved position"},
    playbackContext()));
  requestPlaybackMediaChange(p,{method:'direct_play',copyHls:false,sharedDirect:true,reason:"direct-expired"})
    .catch(()=>{});
  return true;
}
