"use strict";
// ---- prepared replacement --------------------------------------------------
//
// The client half of a two-player handoff: the server stages a successor
// session, tells this client where its playlist is and what source position
// that playlist's zero maps to, and then waits. It never orders the switch —
// there is no `commit_replacement` action — so everything below is this
// client's decision, reported back as acknowledgement states.
//
// Two gates decide whether any of it ever runs, and they are independent. Gate
// A is `capabilities.dual_player_preparation`: a hardware claim, and the
// server stages nothing at all for a client that says false. Gate B is naming
// `prepare_replacement` in `supported_actions`: a vocabulary claim, which this
// build now makes unconditionally, because a client that declares it and is
// never offered a preparation behaves exactly as it did before.
//
// Settings → Playback owns Gate A for this browser ("Second player in this
// browser"). Its rows report what the last change measured, and nothing on
// that card gates the switch: an operator who wants the path on gets it on.
const PREPARED_HANDOFF_KEY="plurx.prepared_handoff";
// How far past the incumbent's current film position the successor must be
// buffered before this client will switch. A handoff that commits at the
// playhead hands the viewer a decoder with nothing in front of it.
const PREPARED_BUFFER_LEAD_MS=2000;
// Drift the successor may carry into the switch before it is seeked onto the
// incumbent's second. Below this a corrective seek costs more than it fixes:
// it flushes the buffer that was the whole point of preparing.
const PREPARED_ALIGN_SLACK_MS=250;
// How long a corrective alignment seek may take before this client stops
// believing it will land. The successor is muted and playing, so a seek that
// completes leaves only its own latency behind; one that does not complete is
// evidence about the successor, not about the incumbent.
const PREPARED_ALIGN_SEEK_MS=1500;
// Corrective seeks per commit. The incumbent keeps moving while each one runs,
// so a second measurement is worth taking and a third is a loop. The second
// aims ahead by half the media time the first one lost (alignPreparedReplacement).
const PREPARED_ALIGN_ATTEMPTS=2;
// Re-aims a successor gets when it falls behind the incumbent before it is
// ready, and the lead the first one aims ahead by. Each later re-aim doubles
// the lead: a successor that fell behind once opened slower than the last lead
// allowed for, and aiming it at the same distance again loses the same race.
const PREPARED_CHASE_ATTEMPTS=4;
// A native player's sound output takes time to start, and WebKit stops the
// picture and the clock while it does: 320-327 ms in the macOS 27.3 lab. The
// hidden successor therefore starts its sound at -60 dB, this much early, and
// must hold a steady clock before the frame proof. The start took 255-343 ms
// there, in steps of about one 4096-sample block, so aim for the middle and
// repeat a start that misses the incumbent's frame. Only a miss larger than
// one step says the usual time is wrong here.
const PREPARED_SOUND_VOLUME=0.001;
const PREPARED_SOUND_START_MS=300;
const PREPARED_SOUND_STEP_MS=85;
const PREPARED_SOUND_START_MAX_MS=800;
const PREPARED_SOUND_ATTEMPTS=3;
const PREPARED_SOUND_STEADY_MS=400;
const PREPARED_SOUND_STEADY_DRIFT_MS=10;
const PREPARED_SOUND_SETTLE_MS=1500;
// iOS reports a written volume back at first and reverts it from a later task.
const PREPARED_SOUND_VOLUME_HOLD_MS=100;
const PREPARED_CHASE_LEAD_MS=3000;
// A seek can leave one decoded frame from the old position in the callback
// queue. Prove the successor advances monotonically before it takes the
// picture; the incumbent remains visible while these frames are checked.
const PREPARED_MONOTONIC_FRAME_STEPS=3;
// A proven successor frame must still be recent when the incumbent advances.
// At 24/30 fps this spans one frame, leaving room under the 100 ms visible gap.
const PREPARED_HANDOFF_FRAME_AGE_MS=50;
// A frame is shown within a few refreshes of its callback. A display time
// further off than this is not on the page's clock.
const PREPARED_DISPLAY_CLOCK_MS=1000;
// Four increasing frames need roughly one eighth of a second at 30 fps;
// leave a bounded margin for callback jitter without holding two audio clocks.
const PREPARED_FRAME_PROOF_MS=800;
// A switch that never renders is a failed preparation, and the server is owed
// that answer rather than a 330-second silence.
const PREPARED_FIRST_FRAME_MS=8000;
// Retiring the old MSE decoder in the successor's first-frame callback can
// consume the next three Firefox display ticks. Let the new picture advance
// before scheduling that work in an idle turn, with a finite cleanup bound.
const PREPARED_RETIRE_ADVANCING_FRAMES=3;
const PREPARED_RETIRE_MAX_MS=2000;
const PREPARED_RETIRE_IDLE_TIMEOUT_MS=1000;
const PREPARED_TERMINAL_STATES=["committed","failed","aborted"];
// Unsent settlements, bounded. Two stagings can be unsettled at once — a
// supersede queues the old one's `aborted` while the new one is already
// reporting progress — and more than a few means the exchanges are not
// happening at all, at which point the server's deadline has settled them.
const PREPARED_ACK_QUEUE_MAX=4;
// Stagings this client has settled, remembered so a replay of one is
// recognised rather than built again. The server replays a `Prepare`
// byte-identically until it processes the acknowledgement.
const PREPARED_SETTLED_MEMORY=8;
// A detached reporter gets one bounded chance to settle commit → end. The
// server's durable deadline owns cleanup after this; the browser must not keep
// a player closure and retry timers alive forever after the viewer leaves.
const PREPARED_FINALIZATION_MS=3000;
// Time held back from the server's preparation deadline for the switch itself:
// alignment, frame proof and the `committed` exchange must land before the
// server reaps the offer. A tunable heuristic, not a measured bound; the
// server's refusal of a late commit and its 410 remain the backstop.
const PREPARED_COMMIT_RESERVE_MS=3000;
// Whether this browser will offer preparation for the current explicit ask.
// A failed action settles once; it never becomes a hidden session-wide gate.
function preparedHandoffOffered(p){
  return !!p&&preparedHandoffEnabled();
}
function preparedHandoffEnabled(){
  // Default on. Only a stored opt-out turns it off; a scope that refuses
  // storage cannot manufacture an opt-out the viewer never made.
  try{ return localStorage.getItem(PREPARED_HANDOFF_KEY)!=="0"; }catch(e){ return true; }
}
function setPreparedHandoffEnabled(on){
  try{ localStorage.setItem(PREPARED_HANDOFF_KEY,on?"1":"0"); }catch(e){}
}
// Source position represented by a session's own zero.
//
// Named after Android's `MediaOrigin.kt` and Apple's `sessionMediaOriginMs`
// rather than inventing a third vocabulary for the same two timelines. A VOD
// playlist is the whole immutable title, so its zero IS the source's zero; a
// live or recovery session's zero is wherever the server started cutting, and
// `media_origin_ms` is the server saying so. `start_seconds` is the older
// field that says the same thing, and is the fallback.
function sessionMediaOriginMs(session){
  if(!session||typeof session!=="object") return 0;
  if(session.vod&&(session.media_origin_ms==null||Number(session.media_origin_ms)===0)) return 0;
  const explicit=Number(session.media_origin_ms);
  if(Number.isSafeInteger(explicit)) return explicit;
  const seconds=Number(session.start_seconds);
  if(Number.isFinite(seconds)) return Math.max(0,Math.round(seconds*1000));
  return 0;
}
// How far into its own media a session's first picture is.
//
// `media_origin_ms` is that picture's film time, which is what a native HLS
// player calls zero. hls.js calls the media's earliest packet zero, usually
// audio kept from before the picture, so its film origin is this much earlier.
// The server writes it as a playlist comment: only hls.js needs it, and the
// playlist reaches it on every route that attaches a session.
function hlsPictureLeadMs(details){
  const found=/^#PLURX-PICTURE-LEAD-MS:(\d{1,6})\r?$/m.exec(String(details&&details.m3u8||""));
  return found?Number(found[1]):0;
}
// Every reload of a growing playlist repeats the lead. It applies once.
function onHlsPictureLead(hls,current,apply){
  let known=false;
  if(Hls.Events.LEVEL_LOADED) hls.on(Hls.Events.LEVEL_LOADED,(_,d)=>{
    if(known||!current()) return;
    known=true;
    apply(hlsPictureLeadMs(d&&d.details));
  });
}
// Film time from a player's local time. The commit boundary is expressed in
// film time, so a handoff that reasons in local time lands the viewer at the
// wrong second and reads as a seek bug rather than an alignment bug.
function realMediaPositionMs(localMs,baseMs){
  const local=Number(localMs);
  if(!Number.isFinite(local)) return 0;
  return Math.max(0,Math.round((Number(baseMs)||0)+local));
}
// The inverse: where a film position sits on a session whose zero is `baseMs`.
// This is the only thing that puts the second pipeline on the first's second.
function preparedLocalPositionMs(filmMs,baseMs){
  return Math.max(0,Math.round((Number(filmMs)||0)-(Number(baseMs)||0)));
}
// Where the incumbent is, in film time, right now.
function playbackFilmPositionMs(v,p){
  if(!v||!p) return 0;
  return realMediaPositionMs(Math.max(0,(v.currentTime||0)*1000),(p.offset||0)*1000);
}
// The queued settlement, if this exchange may carry it.
//
// A `committed` may not share an exchange with `demand:"end"` — the server
// answers 400 to that pair — so a commit that collides with a close waits for
// its own exchange instead of being dropped or renamed. Switching and then
// closing is two exchanges, in that order.
function pendingPlaybackControlAcknowledgement(p,demand){
  const queue=p&&p.controlAcknowledgements;
  if(!queue||!queue.length) return null;
  // Never hide the head. `playbackControlSnapshot` turns a same-turn
  // commit+end into the required active commit exchange; hiding it here loses
  // the only durable proof that the viewer reached the successor.
  return queue[0];
}

function queuePlaybackControlAcknowledgement(p,actionId,state,extra){
  if(!p||!actionId||!state) return null;
  const queue=p.controlAcknowledgements||(p.controlAcknowledgements=[]);
  // A QUEUE and not a slot, because two stagings can be unsettled at once: a
  // second `prepare` aborts the first, and the first's `aborted` is still
  // waiting for an exchange when the second's `metadata_ready` is queued. One
  // slot loses the abort, and the staging it belonged to then holds the
  // session's only preparation slot until the 330-second deadline.
  const at=queue.findIndex(entry=>entry.action_id===actionId);
  if(at!==-1){
    const pending=queue[at];
    // A terminal settlement outranks a progress one: a `failed` must not be
    // overwritten by a `metadata_ready` that was already in flight when the
    // pipeline died.
    if(PREPARED_TERMINAL_STATES.includes(pending.state)
      &&!PREPARED_TERMINAL_STATES.includes(state)) return pending;
    queue.splice(at,1);
  }
  const ack=Object.assign({action_id:actionId,state},extra||{});
  queue.push(ack);
  // Bounded, because an unsent queue is a leak with a wire cost. The oldest
  // goes first: a settlement nobody has managed to send in four preparations
  // is one the server's deadline has already reaped.
  while(queue.length>PREPARED_ACK_QUEUE_MAX) queue.shift();
  const reporter=p.controlReporter;
  if(state==="committed"&&p.preparedControlPending?.actionId===actionId
    &&typeof reporter?.finish==="function"){
    // Capture before decoder retirement. Later transport events may neither
    // replace this commit nor author ordinary predecessor observations.
    const observed=reporter.capture();
    if(observed){
      // A terminal predecessor may still owe older settlements before this
      // commit. Publish the commit before end, even when it is not queue head.
      const snapshot=observed.snapshot.demand==="end"
        ?Object.assign({},observed.snapshot,{demand:"active",
          playback_rate:Math.max(0.25,observed.snapshot.playback_rate||0)})
        :observed.snapshot;
      const captured=PlurxPlaybackControl.capture(snapshot,observed.intentGeneration,observed.owner);
      p.preparedControlPending.controlSnapshot=captured.snapshot;
      p.preparedControlPending.intentGeneration=captured.intentGeneration;
      reporter.finish(captured);
    }
  }else notifyPlaybackControl();
  return ack;
}

// The last exchange a predecessor is sent, once its server accepted the commit:
// the viewer is on the successor, so it need not run out its drain. Until the
// predecessor ends, the server refuses the successor's control (`425
// owner_transition`) and holds the predecessor's encoder: ten seconds a switch.
//
// Called from the accepted commit's own callback, the one place a reporter may
// follow a final exchange with another. Authored from the commit's capture, so
// it keeps that selection and demand; without `prepare_replacement`, so a
// session being given up stages nothing further. An owner older than the word
// answers 400, which stops the reporter; a relay turns that into a retryable
// 503, which the timer bounds. Nothing else reads this reporter again.
function finishPreparedPredecessor(reporter,committed){
  const accepted=reporter.acceptingCapture;
  const final=accepted&&PlurxPlaybackControl.capture(Object.assign({},accepted.snapshot,{
    acknowledgement:{action_id:committed.action_id,state:"switched",
      first_frame_unix_ms:committed.first_frame_unix_ms},
    supported_actions:(accepted.snapshot.supported_actions||PlurxPlaybackControl.SUPPORTED_ACTIONS)
      .filter(action=>action!==PlurxPlaybackControl.PREPARE_REPLACEMENT_ACTION),
  }),accepted.intentGeneration,accepted.owner);
  if(!final||!reporter.finish(final)){reporter.stop();return;}
  reporter.setTimer(()=>reporter.stop(),PREPARED_FINALIZATION_MS);
}

function settlePlaybackControlAcknowledgement(p,request){
  const sent=request&&request.acknowledgement;
  const queue=p&&p.controlAcknowledgements;
  if(!sent||!queue||!queue.length) return;
  // Matched on both fields rather than on identity: the reporter replays a
  // retried request, and the object it replays is the one that was queued.
  const at=queue.findIndex(entry=>entry.action_id===sent.action_id&&entry.state===sent.state);
  if(at!==-1){
    queue.splice(at,1);
    const change=p.directedChange;
    if(sent.state==="committed"&&change&&change.committedActionId===sent.action_id
       &&change.outcome==="committed"&&change.autoMove){
      // The successor's first control exchange must keep the rung it was
      // built for. Plain Auto is a *new* ask to the server and would stage an
      // immediate, unwanted replacement back toward the opening rung.
      change.committedActionId=null;
    }
    const pending=p.preparedControlPending;
    if(sent.state==="committed"&&pending&&pending.actionId===sent.action_id){
      p.preparedControlPending=null;
      // The old reporter must not publish another ordinary capture while the
      // successor reporter waits for its next event-loop turn. A Shared
      // predecessor has no drain to release: B retires it on the commit.
      const predecessor=p.controlReporter;
      p.controlReporter=null;
      if(predecessor){
        if(pending.sharedContext) predecessor.stop();
        else finishPreparedPredecessor(predecessor,sent);
      }
      // Only B's acceptance of the commit makes a Shared successor the
      // player's session: progress, status and any later reopen now name its
      // bound context. The predecessor is not released here; B supersedes it
      // through its own retirement owner.
      if(pending.sharedContext&&p.sessionId===pending.sessionId){
        p.fileContext=pending.sharedContext;
        p.meta={...(p.meta||{}),fileContext:pending.sharedContext};
        if(typeof sharedDeliveryCommitted==="function") sharedDeliveryCommitted(p);
      }
      if(pending.bootstrap&&p.sessionId===pending.sessionId){
        // The predecessor reporter owns the commit response; start the
        // successor reporter only after that callback has finished.
        setTimeout(()=>{
          if(PLAYER===p&&p.sessionId===pending.sessionId&&playbackOwnsAttachedMedia(p))
            startPlaybackControl(document.getElementById("video"),p,pending.bootstrap,
              !!pending.enhancementStatus&&p.enhancementStatus===pending.enhancementStatus);
        },0);
      }
    }
  }
  const pending=p.preparedControlPending,reporter=p.controlReporter;
  // An older staging may still owe an abort/progress ACK ahead of this
  // commit. Chain only explicit settlements, all on the frozen media turn.
  // An accepted in-flight head is also spent: advance its unsent final
  // before allocating another sequence. Never depend on duplicate settlement.
  const finalAck=reporter?.terminalCapture?.snapshot.acknowledgement;
  const acceptedQueuedHead=finalAck&&sent.action_id===finalAck.action_id&&sent.state===finalAck.state;
  if(pending?.controlSnapshot&&queue.length&&(reporter?.finalAccepted||acceptedQueuedHead)){
    // If an earlier in-flight request already settled the queued head, skip
    // that unsent final. Repeating an abort at a NEW sequence is not replay.
    const snapshot=Object.assign({},pending.controlSnapshot,{acknowledgement:queue[0]});
    reporter.finish(PlurxPlaybackControl.capture(snapshot,pending.intentGeneration,p.controlOwner));
  }
}

// A definitively refused visible commit has two possible server owners.
// Reopen through the authoritative Start path, then end both old sessions.
// Transport ambiguity keeps retrying the exact commit instead of reopening.
function recoverSharedCommittedReplacement(p,pending){
  if(PLAYER!==p||p.preparedControlPending!==pending) return false;
  p.preparedControlPending=null;
  stopPlaybackControl(p);
  const accountToken=TOKEN;
  const predecessor=pending.predecessorSessionId||p.fileContext?.session_id;
  const successor=pending.sessionId;
  const position=positionForPlaybackIntent(document.getElementById("video"),p);
  const reopening=play(p.fileId,p.title||"",Math.round(position*1000),p.knownDur||0,p.meta);
  Promise.resolve(reopening).finally(()=>{
    releaseSession(predecessor,accountToken);
    if(successor!==predecessor) releaseSession(successor,accountToken);
  }).catch(()=>{});
  return true;
}

/** @returns {HTMLVideoElement|null} */
function preparedVideoElement(){
  return /** @type {HTMLVideoElement|null} */ (document.getElementById("video-prepared"));
}
// Created on the first preparation rather than shipped in the modal. The
// structural golden pins what `#player` contains, and a second `<video>` that
// exists on every page — including the ones that never prepare anything — is a
// decoder host the page has no use for. Once a switch has happened the retired
// element IS this element, so nothing is created twice.
function ensurePreparedVideoElement(){
  // Until its idle retirement runs, the hidden predecessor still has the old
  // element's listeners and decoder. Never reuse it for a new preparation.
  if(PLAYER&&PLAYER.preparedRetiring)
    retirePreparedPredecessor(PLAYER,PLAYER.preparedRetiring);
  const existing=preparedVideoElement();
  if(existing) return existing;
  const v=document.getElementById("video");
  if(!v||!v.parentNode) return null;
  const spare=document.createElement("video");
  spare.id="video-prepared";
  spare.muted=true;
  // The attributes the authoritative element carries, because after a switch
  // this element IS the authoritative one. A successor without
  // `x-webkit-airplay` would silently cost the viewer AirPlay for the rest of
  // the session, and nobody would connect that to a quality change.
  spare.setAttribute("playsinline","");
  spare.setAttribute("x-webkit-airplay","allow");
  spare.setAttribute("aria-hidden","true");
  spare.setAttribute("tabindex","-1");
  spare.style.display="none";
  v.parentNode.appendChild(spare);
  return spare;
}

function preparedState(p){
  return (p&&p.prepared)||null;
}
// One successor at a time.
//
// A repeated `action_id` is the SAME staging replayed — the server replays it
// byte-identically on every exchange until it settles — so it must not build a
// second pipeline. A different `action_id` while one is live aborts the old
// one first: the server allows one preparation per session, and a client that
// silently dropped the first would hold its slot until the 330 s deadline.
//
// `exchange` is the reply's control exchange ({clock,sent,reporter}); without
// one, or for an offer with no `expires_in_ms`, there is no deadline and the
// staging behaves exactly as it did before the field existed.
function handlePreparedReplacementAction(p,action,exchange){
  if(!p||!action) return null;
  if(!window.PlurxPlaybackControl||!PlurxPlaybackControl.validPreparation(action)) return null;
  // A staging this client has already settled is replayed until the server
  // processes the acknowledgement, which takes at least one more exchange —
  // and `p.prepared` is cleared the moment it settles. Without this, a commit
  // whose first frame is still pending, or an abort whose exchange has not
  // landed, is answered by BUILDING THE SAME PREPARATION AGAIN, on the element
  // the viewer is now watching.
  if(preparedSettlementDone(p,action.action_id)) return null;
  const existing=preparedState(p);
  // An offer answering a request sent before the latest clock discontinuity
  // says nothing about how long it has left now: it neither starts nor
  // continues staging. The next exchange, sent in this epoch, re-renders it.
  if(exchange&&!preparedExchangeCurrent(exchange)){
    clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"stale_offer",
      message:`offer ${String(action.action_id).slice(0,36)} answers a request sent before a clock discontinuity; `+
        `waiting for a fresh one`},playbackContext()));
    exchange.reporter?.notify();
    return existing;
  }
  // Shorten before the same-ID return, or a duplicate offer with less time
  // left could never tighten a running staging.
  if(existing&&existing.actionId===action.action_id){
    if(exchange) notePreparedDeadline(p,existing,action,exchange);
    return existing;
  }
  if(existing) abandonPreparedReplacement(p,"aborted","superseded by a newer preparation");
  // A refusal or an expiry can start a reopen, which owns a new intent and its
  // own chip.
  const offerIntent=p.controlIntentGeneration||0;
  const deadline=exchange?preparedOfferDeadline(action,exchange):null;
  if(deadline!=null&&exchange.clock.sample()>=deadline){
    // Already past the local deadline on arrival: never fetch a byte of it.
    markPreparedSettlement(p,action.action_id);
    queuePlaybackControlAcknowledgement(p,action.action_id,"failed");
    clientLog(Object.assign({level:"warn",event:"prepared_replacement",detail:"failed",
      message:`preparation of ${String(action.session_id).slice(0,36)} failed: expired before staging `+
        `(expires_in_ms=${action.expires_in_ms})`},playbackContext()));
    raisePlaybackSurface("log_only",{attached:playbackSurfaceGeneration(p)});
    fallBackDirectedChange(p,p.directedChange,"failed");
    declineUnstagedEnhancement(p,action,offerIntent,"offer_expired");
    return null;
  }
  const shared=preparedSharedSuccessor(p,action);
  if(shared===false){
    declineUnstagedEnhancement(p,action,offerIntent,"offer_unbound");
    return null;
  }
  const state=beginPreparedReplacement(p,action,shared);
  if(state&&exchange) notePreparedDeadline(p,state,action,exchange);
  return state;
}
// An offer that ends before a preparation state exists: no later failure path
// can settle the enhancement stage it was meant to finish.
function declineUnstagedEnhancement(p,action,offerIntent,reasonCode){
  const enhancement=typeof playbackEnhancementFromWire==="function"?playbackEnhancementFromWire(action.enhancement):null;
  if(enhancement&&preparedEnhancementPending(enhancement))
    declinePreparedEnhancement(p,{enhancementStatus:{stage:"preparing"},
      enhancementIntent:offerIntent},reasonCode);
}
// ---- the preparation deadline (docs/playback-control/PREPARATION-DEADLINE-ON-THE-WIRE.md)
//
// It governs only the reversible phase: while `p.prepared` is this staging,
// the incumbent is still the picture. From `exposePreparedReplacement` on,
// cleanup belongs to the reveal/rollback owner and then to commit settlement,
// and every callback below re-checks that before it acts.
function preparedExchangeCurrent(exchange){
  if(!exchange.clock||!exchange.sent) return true;
  // Sampling first catches a sleep that happened while the reply was in flight.
  exchange.clock.sample();
  return exchange.sent.epoch===exchange.clock.epoch;
}
// The local deadline, on the exchange clock's elapsed timeline: the request's
// send, plus what the server said was left, less the commit reserve. Null when
// the offer carries no deadline.
function preparedOfferDeadline(action,exchange){
  const ttl=action&&action.expires_in_ms;
  if(ttl==null||!exchange||!exchange.clock||!exchange.sent) return null;
  return exchange.sent.elapsed+Number(ttl)-PREPARED_COMMIT_RESERVE_MS;
}
// Record a current-epoch offer's deadline for its staging. Later responses
// for the same action only ever shorten it; one without the field keeps the
// earlier deadline. A revalidating staging needs a fresh, non-zero one: an
// explicit zero withdraws it, and a reply without the field (an older relay,
// or a replayed answer that never stores it) leaves it held and asks again.
// Holding is safe: the high-water deadline keeps running, and exposure
// withdraws a staging that is still revalidating.
function notePreparedDeadline(p,state,action,exchange){
  if(preparedState(p)!==state||state.actionId!==action.action_id) return;
  const deadline=preparedOfferDeadline(action,exchange);
  let d=state.deadline;
  const revalidated=!!(d&&d.revalidating);
  if(revalidated){
    if(action.expires_in_ms!=null&&!(Number(action.expires_in_ms)>0)){
      expirePreparedReplacement(p,state,"revalidation reply reports the preparation expired");
      return;
    }
    if(deadline==null){
      if(p.controlReporter&&p.controlReporter.clock===d.clock) p.controlReporter.notify();
      return;
    }
    d.revalidating=false;
    clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"revalidated",
      message:`prepared ${state.sessionId} revalidated: expires_in_ms=${action.expires_in_ms}`},playbackContext()));
  }
  if(deadline==null) return;
  if(!d){
    d=state.deadline={clock:exchange.clock,atElapsed:deadline,revalidating:false,timer:null,frame:null,serial:0};
  }else{
    // A newer attachment's clock: carry the remaining budget across.
    if(d.clock!==exchange.clock){
      d.atElapsed=exchange.clock.sample()+(d.atElapsed-d.clock.sample());
      d.clock=exchange.clock;
    }
    d.atElapsed=Math.min(d.atElapsed,deadline);
  }
  armPreparedDeadline(p,state);
  // A staging held while it revalidated resumes here: first the step that was
  // deferred, then its commit point.
  if(!revalidated||d.revalidating||preparedState(p)!==state) return;
  const deferred=state.deferredStep;
  state.deferredStep=null;
  if(deferred) deferred();
  if(preparedState(p)===state&&!d.revalidating&&state.state!=="committing")
    notePreparedBuffer(p,state);
}
function preparedDeadlineLive(p,state,actionId){
  return PLAYER===p&&preparedState(p)===state&&state.actionId===actionId
    &&!!state.deadline&&!PREPARED_TERMINAL_STATES.includes(state.state);
}
// True when the deadline has lapsed, in which case the staging is withdrawn.
function preparedDeadlineLapsed(p,state){
  const d=state&&state.deadline;
  if(!d||!preparedDeadlineLive(p,state,state.actionId)) return false;
  const elapsed=d.clock.sample();
  // The sample can itself report a discontinuity whose handler settles this.
  if(!preparedDeadlineLive(p,state,state.actionId)) return true;
  if(elapsed<d.atElapsed) return false;
  expirePreparedReplacement(p,state,`deadline passed ${Math.round(elapsed-d.atElapsed)} ms ago`);
  return true;
}
// Withdraw a reversible staging: stop fetching, free the successor, send the
// ordinary `failed`. `expired` is this client's own word, in its log only;
// the acknowledgement carries no reason.
function expirePreparedReplacement(p,state,detail){
  failPreparedReplacement(p,state,`expired: ${detail}`,"offer_expired");
}
// One timer for the remaining budget, re-armed from elapsed time after every
// firing, and a per-frame clock check while the page is painting. A queued
// callback from an older arming, another action, or a staging that is no
// longer reversible does nothing.
function armPreparedDeadline(p,state){
  const d=state.deadline;
  clearPreparedDeadline(state);
  // The lapse check samples the clock, and a discontinuity it reports re-arms
  // from inside; only the innermost arming survives.
  const serial=d.serial;
  if(preparedDeadlineLapsed(p,state)||d.serial!==serial||!preparedDeadlineLive(p,state,state.actionId)) return;
  const actionId=state.actionId;
  const ms=Math.min(0x7fffffff,Math.max(0,d.atElapsed-d.clock.elapsed));
  const armed=d.clock.arm(ms);
  d.timer=setTimeout(()=>{
    if(d.serial!==serial||!preparedDeadlineLive(p,state,actionId)) return;
    d.timer=null;
    // Late is a discontinuity, never a fresh relative timer.
    d.clock.fired(armed);
    if(d.serial===serial&&!preparedDeadlineLapsed(p,state)&&preparedDeadlineLive(p,state,actionId))
      armPreparedDeadline(p,state);
  },ms);
  if(typeof requestAnimationFrame==="function"){
    const frame=()=>{
      if(d.serial!==serial||!preparedDeadlineLive(p,state,actionId)) return;
      if(preparedDeadlineLapsed(p,state)||d.serial!==serial) return;
      d.frame=requestAnimationFrame(frame);
    };
    d.frame=requestAnimationFrame(frame);
  }
}
function clearPreparedDeadline(state){
  const d=state&&state.deadline;
  if(!d) return;
  d.serial++;
  if(d.timer!=null){ clearTimeout(d.timer); d.timer=null; }
  if(d.frame!=null&&typeof cancelAnimationFrame==="function"){
    try{ cancelAnimationFrame(d.frame); }catch(e){}
  }
  d.frame=null;
}
// Whether the staging may take its next reversible step. A lapsed deadline
// withdraws it; one awaiting revalidation holds it where it is.
function preparedDeadlineAllows(p,state){
  if(!state||!state.deadline) return true;
  if(preparedDeadlineLapsed(p,state)) return false;
  return preparedState(p)===state&&!state.deadline.revalidating;
}
// Run a one-shot reversible step (a metadata event that will not come again)
// now, or once the staging revalidates. A withdrawn staging drops it.
function preparedReversibleStep(p,state,step){
  if(preparedDeadlineAllows(p,state)) step();
  else if(preparedState(p)===state&&state.deadline?.revalidating) state.deferredStep=step;
}
// A clock discontinuity on the attachment's control clock. Elapsed time across
// it is unknown, so a staging with a deadline may continue only after a
// current-epoch reply re-renders its offer; ask for that reply now.
function notePreparedClockDiscontinuity(p,clock,reason){
  const state=preparedState(p), d=state&&state.deadline;
  if(!d||d.clock!==clock||!preparedDeadlineLive(p,state,state.actionId)) return;
  d.revalidating=true;
  clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"revalidate",
    message:`prepared ${state.sessionId} revalidating after a clock discontinuity (${reason})`},playbackContext()));
  // Re-armed from elapsed time, which may just have jumped.
  armPreparedDeadline(p,state);
  if(!preparedDeadlineLive(p,state,state.actionId)) return;
  if(p.controlReporter&&p.controlReporter.clock===clock) p.controlReporter.notify();
}
// Page lifecycle events that may hide elapsed time. Bound once per page.
function notePlaybackClockDiscontinuity(reason){
  const clock=PLAYER&&PLAYER.controlReporter&&PLAYER.controlReporter.clock;
  if(clock) clock.discontinuity(reason);
}
// Every current-intent reply. A current-epoch reply that does not carry a
// revalidating staging's offer is not evidence either way: the server leaves
// the action out of replies for reasons other than withdrawal (withdrawal by
// absence is deliberately not inferred; see the design's F-4). The staging
// stays held and the next exchange is requested; its own deadline still
// bounds it, and exposure withdraws it if it never revalidates.
function notePreparedDeadlineReply(p,exchange,offer){
  const state=preparedState(p), d=state&&state.deadline;
  if(!d||!d.revalidating||!exchange||exchange.clock!==d.clock) return;
  if(!preparedExchangeCurrent(exchange)) return;
  if(offer&&offer.action_id===state.actionId) return;
  if(p.controlReporter&&p.controlReporter.clock===d.clock) p.controlReporter.notify();
}
// A Shared session's successor is B's own second B session. Its offer binds
// whole through B's Shared Start grammar, under the accepted login, before a
// second pipeline is primed (`SHARED_DECISION.successor`): null for a Local
// session, the successor's bound context, or false for an offer that does not
// bind -- settled `failed` on the predecessor's channel, which withdraws it at
// B, and answered with the change's one P0 reopen.
function preparedSharedSuccessor(p,action){
  const context=p&&p.fileContext;
  if(!context||!context.source_ref||context.source_ref.kind==="local") return null;
  try{ return SHARED_DECISION.successor(context,action); }
  catch(error){
    markPreparedSettlement(p,action.action_id);
    queuePlaybackControlAcknowledgement(p,action.action_id,"failed");
    clientLog(Object.assign({level:"warn",event:"prepared_replacement",detail:"failed",
      message:`shared successor ${String(action.session_id).slice(0,36)} refused: the offer does not bind`},
      playbackContext()));
    raisePlaybackSurface("log_only",{attached:playbackSurfaceGeneration(p)});
    fallBackDirectedChange(p,p.directedChange,"failed");
    return false;
  }
}
// Settled stagings, so a replay is recognised rather than rebuilt. Bounded and
// keyed by `action_id`; a session sees a handful of these at most.
function preparedSettlementDone(p,actionId){
  return !!(p&&p.preparedSettled&&p.preparedSettled.includes(actionId));
}
function markPreparedSettlement(p,actionId){
  if(!p||!actionId) return;
  const settled=p.preparedSettled||(p.preparedSettled=[]);
  if(settled.includes(actionId)) return;
  settled.push(actionId);
  while(settled.length>PREPARED_SETTLED_MEMORY) settled.shift();
}

function beginPreparedReplacement(p,action,sharedContext=null){
  const v=document.getElementById("video"), spare=ensurePreparedVideoElement();
  if(!v||!spare||PLAYER!==p) return null;
  // Two origins, and they are not the same number.
  //
  // `offeredOriginMs` is what the server said, echoed verbatim in the commit —
  // it drops a commit that names a different one, silently, because the origin
  // is how it tells "the client built what I offered" from "the client built
  // something else and is asking me to publish it".
  //
  // The offer owns its explicit origin. It contains no immutable whole-title
  // proof, so never inherit the predecessor's VOD timeline for this successor.
  const offeredOriginMs=Number(action.media_origin_ms);
  if(!Number.isSafeInteger(offeredOriginMs)) return null;
  const originMs=sessionMediaOriginMs({vod:false,media_origin_ms:offeredOriginMs});
  const filmMs=playbackFilmPositionMs(v,p);
  // A replacement that begins encoding at the incumbent's current second
  // spends its entire preparation chasing a moving playhead. Begin up to three
  // seconds ahead when the incumbent already has enough runway to play
  // until that second. The buffer gate below still requires overlap with the
  // actual incumbent position before exposure, so this cannot skip content.
  const startLeadMs=Math.min(PREPARED_BUFFER_LEAD_MS+1000,
    Math.max(0,Math.round((bufferRunway(v)-3)*1000)));
  const stageAtMs=performance.now();
  const state={actionId:action.action_id,sessionId:action.session_id,
    fileId:p.fileId,
    candidateRecipeDigest:(p.qualityCandidates||[]).find(row=>row.id===action.effective_selection?.candidate_id)?.recipe_digest?.slice(),
    playlistUrl:action.playlist_url,controlBootstrap:action.control||null,
    deliveredAudio:action.delivered_audio&&typeof action.delivered_audio==='object'?action.delivered_audio:null,
    // The successor's own enhancement claim, parsed as on a create response;
    // absent (an older server) stays null.
    enhancement:typeof playbackEnhancementFromWire==="function"?playbackEnhancementFromWire(action.enhancement):null,
    enhancementStatus:null,enhancementIntent:null,
    hdr10plus:action.hdr10plus&&typeof action.hdr10plus==='object'?action.hdr10plus:null,
    deliveredDvProfile:action.effective_selection?.dynamic_range==='dolby_vision'
      ?action.delivered_dolby_vision_profile??null:null,
    deliveredHdr10Plus:action.delivered_hdr10plus??null,
    sharedContext,
    mediaOriginMs:originMs,offeredOriginMs,vod:false,
    selection:action.effective_selection,
    startAtSec:preparedLocalPositionMs(filmMs+startLeadMs,originMs)/1000,
    stageAtMs,bufferReadyAtMs:null,overlapProofReadyAtMs:null,
    state:"building",hls:null,metadata:false,buffered:false,deferredStep:null,
    warmFrameReady:false,warmFrameCallbackId:null,soundTried:false,
    exposeFrameTimer:null,exposeFrameCallbackId:null,handoffFrameCallbackId:null,
    overlapPhase:null,
    overlapListeners:null,incumbentElement:v,
    incumbentStyle:{position:v.style.position,inset:v.style.inset,
      zIndex:v.style.zIndex,pointerEvents:v.style.pointerEvents},
    incumbentHls:null,incumbentLoadPaused:false,incumbentResumeTimer:null,
    frameTimer:null,framePollTimer:null,frameListener:null,startedAt:Date.now()};
  p.prepared=state;
  if(state.controlBootstrap&&typeof preparedEnhancementPending==="function"&&preparedEnhancementPending(state.enhancement)){
    state.enhancementStatus={stage:"preparing"};
    state.enhancementIntent=p.controlIntentGeneration||0;
    // The current picture can already be enhanced. Its proof cannot settle
    // the prepared picture, which owns this stage from exposure onward.
    if(!playerEffectiveProcessing(p)) setPlayerEnhancementStatus(p,state.enhancementStatus);
  }
  clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"staged",
    message:`preparing ${action.session_id} at film ${Math.round(filmMs/1000)}s `+
      `(origin ${Math.round(offeredOriginMs/1000)}s, ${preparedSelectionText(action.effective_selection)}) `+
      `stage_at_ms=${Math.round(stageAtMs)} start_lead_ms=${startLeadMs}`},
    playbackContext()));
  try{
    spare.muted=true;
    // Both pictures keep their final geometry while the successor decodes.
    // The incumbent remains the visible and authoritative layer until the
    // successor has advanced under it after the audio handoff.
    v.style.position="absolute";
    v.style.inset="0";
    v.style.zIndex="2";
    spare.style.position="absolute";
    spare.style.inset="0";
    spare.style.opacity="";
    spare.style.pointerEvents="none";
    spare.style.zIndex="1";
    spare.style.display="";
    if(typeof spare.requestVideoFrameCallback==="function"){
      try{ state.warmFrameCallbackId=requestPlaybackVideoFrame(spare,()=>{
        state.warmFrameCallbackId=null;
        if(preparedState(p)===state) state.warmFrameReady=true;
      }); }catch(e){}
    }
    const native=preferNativeHls(spare,state.selection)||!window.Hls||!Hls.isSupported();
    clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"attachment",
      message:`attaching ${native?"native HLS":"MSE"} `+
        `for ${preparedSelectionText(state.selection)}`},playbackContext()));
    if(native) preparedNativeAttach(p,state,spare);
    else preparedHlsAttach(p,state,spare);
  }catch(error){
    failPreparedReplacement(p,state,String(error&&error.message||error),"attach_failed");
    return null;
  }
  return state;
}

function preparedSelectionText(selection){
  if(!selection) return "unknown delivery";
  const delivery=selection.codec==="source"?"direct":"transcode";
  const grade=selection.dynamic_range?` ${selection.dynamic_range}`:"";
  return `${selection.height||0}p${grade} ${delivery}${selection.quality_auto?" auto":""}`;
}
function preparedHlsAttach(p,state,spare){
  observeQualityResourceTimings();
  const tgt=bufferTargets(p&&p.bufSegSecs);
  const voluntary=!!(p.directedChange&&(p.directedChange.retainIncumbent||p.directedChange.autoMove?.retainIncumbent));
  const StockLoader=Hls.DefaultConfig&&Hls.DefaultConfig.loader;
  const hls=new Hls({preferManagedMediaSource:false,
    maxBufferLength:voluntary?Math.min(12,tgt.fwd):tgt.fwd,
    ...(voluntary?{maxMaxBufferLength:12}:{}),
    backBufferLength:voluntary?0:tgt.back,
    ...(tgt.budgeted?{maxBufferSize:tgt.fwdBytes}:{}),
    ...(StockLoader?{loader:createPreparedHlsLoader(StockLoader,p,state)}:{}),
    fragLoadPolicy:vodClientContract().fragLoadPolicy,
    ...(sharedPlaybackActive(p)?sharedHlsLoadPolicies():{}),
    // Told before the first fragment, exactly as the incumbent was: seeking
    // after attach downloads the opening of the successor and throws it away,
    // which on a prepared handoff is the entire cost the preparation exists to
    // avoid.
    startPosition:state.startAtSec>0?state.startAtSec:-1,
    xhrSetup:x=>{ if(TOKEN) x.setRequestHeader("authorization","Bearer "+TOKEN); }});
  // The EWMA the incumbent paid to learn, so the successor's first rung choice
  // is not a cold guess on a link this client has been measuring all along.
  // Deliberately one-way: what the successor measures is not written back, so
  // a pipeline that fails on its way up cannot drag the incumbent's estimate
  // down with it.
  const seed=PlaybackPolicy.bandwidthSeedBps({
    outgoingEstimateBps:p&&p.bandwidthSeedBps, priorKbps:p&&p.priorKbps});
  if(seed) try{ hls.bandwidthEstimate=seed; }catch(e){}
  state.hls=hls;
  // The successor and incumbent share the viewer's link. Give the lower
  // bitrate successor a bounded first-fragment window while the incumbent
  // continues playing its buffered media. Restore incumbent loading on every
  // failed/aborted preparation and after at most six seconds if no handoff occurred.
  const incumbent=p&&p.hls;
  const pauseMs=Math.min(6000,Math.max(0,(bufferRunway(document.getElementById("video"))-3)*1000));
  if(!voluntary&&pauseMs>0&&incumbent&&typeof incumbent.stopLoad==="function"
     &&typeof incumbent.startLoad==="function"){
    try{
      incumbent.stopLoad();
      state.incumbentHls=incumbent;
      state.incumbentLoadPaused=true;
      state.incumbentResumeTimer=setTimeout(()=>resumePreparedIncumbentLoad(p,state),pauseMs);
    }catch(e){}
  }
  const incumbentElement=state.incumbentElement;
  const current=()=>preparedState(p)===state&&PLAYER===p
    &&document.getElementById("video")===incumbentElement
    &&preparedVideoElement()===spare;
  // An append can finish while the successor's first range is still ahead
  // of the incumbent. Advancing into that existing range changes readiness
  // without another append. Observe the incumbent's clock with the same gate;
  // the overlap-listener owner clears these on commit, failure and teardown.
  const checkReadiness=()=>{
    // An already-queued event must not detach the frame-proof listeners that
    // replace these, or observe a newer preparation on the same elements.
    if(state.overlapListeners!==readinessListeners) return;
    if(!current()||!playbackOwnsAttachedMedia(p)){
      detachPreparedOverlapListeners(state);
      return;
    }
    notePreparedBuffer(p,state);
  };
  const readinessListeners=[["timeupdate",checkReadiness],["progress",checkReadiness]];
  state.overlapListeners=readinessListeners;
  for(const [name,listener] of readinessListeners)
    incumbentElement.addEventListener(name,listener);
  hls.loadSource(state.playlistUrl);
  hls.attachMedia(spare);
  // `offeredOriginMs` stays the server's own number: the commit must name it.
  onHlsPictureLead(hls,current,ms=>{state.mediaOriginMs-=ms;});
  hls.on(Hls.Events.MANIFEST_PARSED,()=>{
    if(!current()) return;
    preparedReversibleStep(p,state,()=>{
      if(!current()) return;
      notePreparedMetadata(p,state);
      // Muted and hidden, and playing: a paused successor's clock does not track
      // the incumbent's, and every second of drift is a corrective seek at the
      // switch.
      try{ const started=spare.play(); if(started&&started.catch) started.catch(()=>{}); }catch(e){}
    });
  });
  if(Hls.Events.BUFFER_APPENDED) hls.on(Hls.Events.BUFFER_APPENDED,()=>{
    checkReadiness();
  });
  if(Hls.Events.FRAG_LOADED) hls.on(Hls.Events.FRAG_LOADED,(_,d)=>{
    notePreparedHlsFragmentLoaded(p,state,d);
  });
  hls.on(Hls.Events.ERROR,(_,d)=>{
    if(!current()||!d||!d.fatal) return;
    const {error_code}=playbackControlHlsFatal(d,state.metadata).observation;
    const detail=String(d.details||d.type||"hls.js fatal error");
    // A playlist parse failure is about the playlist even when hls.js
    // groups it with media failures in the broader playback diagnostic.
    const reason=/^(manifest|level|playlist)ParsingError$/i.test(detail)?"playlist_parse_error":
      {manifest:"manifest_error",network:"network_error",decoder:"decode_error",media:"media_error"}[error_code];
    failPreparedReplacement(p,state,detail,reason||"stream_error");
  });
}
// After the first visible frame, the successor needs the same recovery and
// observations as an ordinary HLS attachment. Until that proof, rollback owns
// a failed exposure. Keep the attachment token captured by the reporter that
// still owes the prepared commit acknowledgement.
function adoptPreparedHls(p,state,video){
  const hls=state.hls;
  if(!hls||p.hls!==hls||state.hlsAdopted) return;
  const mediaAttachment=p.mediaAttachment;
  const attachment={current:()=>PLAYER===p&&p.mediaAttachment===mediaAttachment
    &&p.hls===hls&&document.getElementById("video")===video
    &&!playbackAttemptTerminallyStopped(p,mediaAttachment)};
  const {startup}=hlsStartupEpisode(p,attachment,state.playlistUrl,state.startAtSec);
  startup.hls=hls;
  startup.state='presenting';
  startup.manifestState='parsed';
  startup.levelState='loaded';
  startup.mediaLoaded=true;
  p.hlsRetryUsed=0;
  state.hlsAdopted=true;
  const observesCurrent=()=>attachment.current()&&p.hlsStartup===startup
    &&playbackOwnsAttachedMedia(p)&&!playbackAttemptTerminallyStopped(p,mediaAttachment);
  wireHlsObservers(hls,startup,video,observesCurrent);
  hls.on(Hls.Events.ERROR,onHlsError(hls,startup,video,observesCurrent));
}
// The staged pipeline does not own the viewer's bandwidth history until it is
// exposed. Once attached it must measure its own fragments: otherwise the
// predecessor's last sample ages out, and a later cliff can only take the slow
// two-sample voluntary path even while the successor's hls.js EWMA falls.
function attachedPreparedHls(p,state){
  return PLAYER===p&&p.hls===state.hls&&p.sessionId===state.sessionId
    &&!playbackAttemptTerminallyStopped(p);
}
function createPreparedHlsLoader(StockLoader,p,state){
  return class PlurxPreparedLoader extends StockLoader{
    readystatechange(){
      // The staging owns its own network failures until the session and
      // delivered file context are both authoritative. In particular a
      // retired spare cannot stop, or clear an outage on, the incumbent.
      if(this.loader?.readyState===4&&state.hlsAdopted&&state.sharedContext
        &&p.fileContext===state.sharedContext&&attachedPreparedHls(p,state)
        &&sharedMediaReply(this,p,this.loader)) return;
      return super.readystatechange();
    }
    load(context,config,callbacks){
      this.plurxMediaProgress=null;
      return super.load(context,config,callbacks);
    }
    openAndSendXhr(xhr,context,config){
      if(sharedPlaybackActive(p)) setSharedMediaBudget(xhr,context.url);
      if(context&&context.frag&&context.frag.type==='main'
        &&context.frag.duration>0&&typeof xhr.addEventListener==='function'){
        xhr.addEventListener('progress',event=>{
          if(!attachedPreparedHls(p,state)||!(xhr.status>=200&&xhr.status<300)) return;
          const loaded=Number(event&&event.loaded),now=performance.now();
          if(!(loaded>0)) return;
          const previous=this.plurxMediaProgress;
          if(!previous||previous.xhr!==xhr||loaded<previous.bytes){
            this.plurxMediaProgress={xhr,bytes:loaded,at:now};
            return;
          }
          const bytes=loaded-previous.bytes;
          if(now-previous.at<1500||bytes<16*1024) return;
          this.plurxMediaProgress={xhr,bytes:loaded,at:now};
          const kbps=PlaybackPolicy.transferSampleKbps({loadedBytes:bytes,
            loadingStartMs:previous.at,loadingEndMs:now});
          if(kbps&&p.abr){
            if(xhr.getResponseHeader("X-Plurx-Producer-Paced")==="0")
              p.abr.qualityPressureTransfer={bps:kbps*1000,atMs:now,attachment:p.mediaAttachment,
                mediaBps:Number(xhr.getResponseHeader("Content-Length"))*8/context.frag.duration};
            p.abr.recentEstimateKbps=kbps;
            p.abr.recentEstimateAtMs=now;
            p.abr.recentEstimateSource='progress';
            p.abr.recentEstimateUrl=String(context.url||'');
            scheduleUrgentAutoControllerTick(p,kbps,now);
          }
        });
      }
      return super.openAndSendXhr(xhr,context,config);
    }
  };
}
function notePreparedHlsFragmentLoaded(p,state,d){
  if(state.hlsAdopted) return;
  if(preparedState(p)===state&&d&&d.frag&&d.frag.type==='main'){
    const stats=d.frag.stats||d.stats||{};
    const proof=completedQualityTransfer(d.networkDetails,d.frag.url,stats.loading,performance.now(),stats.loaded);
    if(proof){
      const owned=candidateTransferOriginCurrent(proof)&&proof.receipt&&proof.etag
        &&new URL(d.frag.url,location.href).pathname.split('/').includes(state.sessionId)
        &&PlaybackPolicy.qualityTransferBps({...proof,age_ms:performance.now()-proof.atMs})>0;
      if(owned){
        state.linkReportedReceipts=state.linkReportedReceipts||new Set();
        if(state.linkReportedReceipts.size<8&&!state.linkReportedReceipts.has(proof.receipt)){
          clientLog({event:'candidate_link_sample',message:'Completed staged candidate body',session_id:state.sessionId,
            link_sample:{receipt:proof.receipt,object_name:proof.object_name,etag:proof.etag,
              body_bytes:proof.bytes,body_duration_ms:Math.round(proof.elapsed_ms),age_ms:Math.round(performance.now()-proof.atMs),
              network_load:true,from_cache:false,producer_paced:false,cause:'link',negative:false,
              media_duration_ms:proof.server_media_duration_ms??null,presenting:false,stalled:false,runway_ms:0}});
          state.linkReportedReceipts.add(proof.receipt);
        }
        const sample={...proof,stage:state,pipeline:state.hls,file_id:state.fileId,session_id:state.sessionId,
          candidate_id:state.selection?.candidate_id,recipe_digest:state.candidateRecipeDigest?.slice(),
          segment_id:String(d.frag.url||''),media_duration_ms:proof.server_media_duration_ms,
          media_start_ms:Number.isFinite(d.frag.start)?d.frag.start*1000:null};
        state.qualityTransfer=sample;
        const samples=state.qualityTransfers||[];
        state.qualityTransfers=samples.filter(row=>row.segment_id!==sample.segment_id
          &&proof.atMs-row.atMs<=15000).slice(-7);
        state.qualityTransfers.push(sample);
        notePreparedBuffer(p,state);
      }
    }
  }
  if(!attachedPreparedHls(p,state)||!p.abr) return;
  const stats=d&&((d.frag&&d.frag.stats)||d.stats);
  const loaded=stats&&(stats.loaded||stats.total);
  const loading=stats&&stats.loading||{};
  const kbps=loaded>0&&d.frag&&d.frag.duration>0
    ?PlaybackPolicy.transferSampleKbps({loadedBytes:loaded,
      loadingStartMs:loading.start,loadingEndMs:loading.end}):null;
  if(!kbps) return;
  const now=performance.now(),url=String(d.frag.url||'');
  if(d.frag.type==='main') noteCompletedAutoTransfer(p,loaded,loading,now,d.networkDetails,d.frag.url,d.frag.duration*1000);
  // A completed request can average bytes from both sides of a cliff. Keep
  // the fresher within-request progress delta until a new request measures it.
  if(p.abr.recentEstimateSource==='progress'&&p.abr.recentEstimateUrl===url
    &&now-p.abr.recentEstimateAtMs<=3000) return;
  p.abr.recentEstimateKbps=kbps;
  p.abr.recentEstimateAtMs=now;
  p.abr.recentEstimateSource='complete';
  p.abr.recentEstimateUrl=url;
  if(d.frag.type==='main') scheduleUrgentAutoControllerTick(p,kbps,now);
}
function resumePreparedIncumbentLoad(p,state){
  if(!state) return;
  if(state.incumbentResumeTimer!=null){
    clearTimeout(state.incumbentResumeTimer);
    state.incumbentResumeTimer=null;
  }
  if(!state.incumbentLoadPaused) return;
  state.incumbentLoadPaused=false;
  if(p&&p.hls===state.incumbentHls){
    try{ state.incumbentHls.startLoad(-1); }catch(e){}
  }
}
// Native HLS: the session id in the URL is the credential, same as the
// incumbent's path.
function preparedNativeAttach(p,state,spare){
  const current=()=>preparedState(p)===state&&PLAYER===p;
  const onMetadata=()=>{
    spare.removeEventListener("loadedmetadata",onMetadata);
    if(current()) preparedReversibleStep(p,state,onMetadataAllowed);
  };
  const onMetadataAllowed=()=>{
    if(!current()) return;
    // Aim at the incumbent's second NOW, not at the one recorded at staging:
    // opening a 4K Dolby Vision stream can take longer than the whole staging
    // lead, and the incumbent kept playing for all of it.
    const incumbent=document.getElementById("video");
    const aimSec=incumbent?preparedChaseTargetSec(p,state,incumbent,PREPARED_CHASE_LEAD_MS):state.startAtSec;
    if(aimSec>0) try{ spare.currentTime=aimSec; }catch(e){}
    notePreparedMetadata(p,state);
    try{ const started=spare.play(); if(started&&started.catch) started.catch(()=>{}); }catch(e){}
  };
  const onProgress=()=>{ if(current()) notePreparedBuffer(p,state); };
  const onError=()=>{
    if(!current()) return;
    const code=spare.error?.code;
    const reason=code===2?"network_error":code===3?"decode_error":code===4?"unsupported_source":"stream_error";
    failPreparedReplacement(p,state,`the successor element reported an error (code=${code??"unknown"})`,reason);
  };
  state.nativeListeners=[["loadedmetadata",onMetadata],["progress",onProgress],
    ["timeupdate",onProgress],["error",onError]];
  for(const pair of state.nativeListeners) spare.addEventListener(pair[0],pair[1]);
  spare.src=tok(state.playlistUrl);
}
// The manifest parsed and the tracks are known. Progress states are optional —
// the server behaves correctly without them — but they are how an operator
// sees how far a preparation got before it died.
function notePreparedMetadata(p,state){
  if(state.metadata) return;
  state.metadata=true;
  state.state="metadata_ready";
  queuePlaybackControlAcknowledgement(p,state.actionId,"metadata_ready");
}
// How far the successor is buffered, in FILM time, through the range that
// contains its own playhead. A range that does not contain the playhead is not
// runway; it is a gap the decoder will stop at.
function preparedBufferedThroughMs(state,spare){
  try{
    const local=spare.currentTime||0;
    for(let i=0;i<spare.buffered.length;i++){
      if(spare.buffered.start(i)<=local+0.25&&spare.buffered.end(i)>=local){
        return Math.max(0,Math.round(state.mediaOriginMs+spare.buffered.end(i)*1000));
      }
    }
  }catch(e){}
  return null;
}
function preparedQualityProofReady(p,state){
  const move=p.directedChange?.autoMove, id=move?.candidateId;
  // A shared height offer has already been bound to its successor by
  // preparedSharedSuccessor. It has no local candidate or transfer receipt.
  // Verify the requested rung at both readiness and exposure.
  if(state.sharedContext&&!id&&move?.to>0)
    return preparedState(p)===state&&!state.selection?.candidate_id&&state.selection?.height===move.to;
  if(!id||state.selection?.candidate_id!==id) return false;
  const candidate=(p.qualityCandidates||[]).find(row=>row.id===id);
  const now=performance.now(), proof=state.qualityTransfer;
  const bps=PlaybackPolicy.qualityTransferBps(proof?{...proof,age_ms:now-proof.atMs}:null);
  if(!candidate) return false;
  if(!preparedTransferOwned(p,state,candidate,proof,now)) return false;
  const output=measuredCandidateOutput(p,candidate);
  if(!output){
    if(!unknownStageableOriginal(p,candidate)||now-state.stageAtMs<0||now-state.stageAtMs>15000) return false;
    const samples=(state.qualityTransfers||[]).filter(row=>preparedTransferOwned(p,state,candidate,row,now)
      &&Number.isFinite(row.media_start_ms)&&row.media_start_ms>=0
      &&row.media_duration_ms>0&&row.media_duration_ms===row.server_media_duration_ms
      &&/^seg[0-9]+\.m4s$/.test(row.object_name));
    const receipts=new Set(),objects=new Set();
    const ordered=samples.slice().sort((a,b)=>a.media_start_ms-b.media_start_ms);
    for(let index=0;index<ordered.length;index++){
      const row=ordered[index];
      if(receipts.has(row.receipt)||objects.has(row.object_name)
        ||index>0&&ordered[index-1].media_start_ms+ordered[index-1].media_duration_ms>row.media_start_ms+1) return false;
      receipts.add(row.receipt);objects.add(row.object_name);
    }
    return PlaybackPolicy.qualityOriginalTrialMargin(ordered.map(row=>({...row,age_ms:now-row.atMs})));
  }
  if(!(bps>=output.peak_bps*1.8)) return false;
  return candidate.route!=="encode"||candidate.complete_cache===true
    ||state.qualityHealthAtMs!=null
      &&PlaybackPolicy.qualityEncodeProof(state.qualityHealth,id,now-state.qualityHealthAtMs)
      &&state.qualityHealth.active_encode_milli_realtime>=1150;
}
function preparedTransferOwned(p,state,candidate,proof,now){
  return !!(proof&&PLAYER===p&&preparedState(p)===state&&proof.stage===state
    &&proof.pipeline===state.hls&&proof.file_id===state.fileId&&state.fileId===p.fileId&&proof.session_id===state.sessionId
    &&proof.candidate_id===candidate.id&&Array.isArray(proof.recipe_digest)
    &&proof.recipe_digest.length===32&&proof.recipe_digest.every((byte,index)=>byte===candidate.recipe_digest[index])
    &&Array.isArray(state.candidateRecipeDigest)&&state.candidateRecipeDigest.length===32
    &&state.candidateRecipeDigest.every((byte,index)=>byte===candidate.recipe_digest[index])
    &&candidateTransferOriginCurrent(proof)&&typeof proof.receipt==='string'
    &&/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(proof.receipt)
    &&proof.etag&&PlaybackPolicy.qualityTransferBps({...proof,age_ms:now-proof.atMs})>0);
}
// Reuse the existing health timer only while a voluntary successor is staged.
// Receipt and exact staging identity fence every response; incumbent health
// cannot establish that the successor's different encoder recipe can keep up.
async function pollPreparedQualityHealth(p){
  const state=preparedState(p), move=p?.directedChange?.autoMove;
  if(!state||!move?.retainIncumbent||PREPARED_TERMINAL_STATES.includes(state.state)
    ||state.qualityHealthInFlight||!state.sessionId) return;
  const candidate=(p.qualityCandidates||[]).find(row=>row.id===move.candidateId);
  if(!candidate||candidate.route!=="encode"||candidate.complete_cache) return;
  const now=performance.now();
  if(state.qualityHealthPollAtMs!=null&&now-state.qualityHealthPollAtMs<2000) return;
  state.qualityHealthPollAtMs=now;
  state.qualityHealthInFlight=true;
  const controller=new AbortController(), timer=setTimeout(()=>controller.abort(),2000);
  try{
    const health=await api(`/hls/${encodeURIComponent(state.sessionId)}/status`,{signal:controller.signal});
    if(PLAYER!==p||preparedState(p)!==state||p.directedChange?.autoMove!==move
      ||!playbackOwnsAttachedMedia(p)||PREPARED_TERMINAL_STATES.includes(state.state)) return;
    state.qualityHealth=health;
    state.qualityHealthAtMs=performance.now();
    notePreparedBuffer(p,state);
  }catch(e){}finally{clearTimeout(timer);state.qualityHealthInFlight=false;}
}
function notePreparedBuffer(p,state){
  const v=/** @type {HTMLVideoElement|null} */ (document.getElementById("video")), spare=preparedVideoElement();
  if(!v||!spare) return;
  if(p.directedChange&&(p.directedChange.retainIncumbent||p.directedChange.autoMove?.retainIncumbent)
    &&(p.waitAt||v.seeking||(!v.paused&&bufferRunway(v)<10))){
    failPreparedReplacement(p,state,"incumbent pressure during voluntary trial",
      v.seeking?"intent_changed":"incumbent_pressure");
    return;
  }
  if(p.directedChange&&p.directedChange.autoMove&&p.directedChange.autoMove.retainIncumbent){
    const id=p.directedChange.autoMove.candidateId;
    if(!state.selection||state.selection.candidate_id!==id){
      failPreparedReplacement(p,state,"prepared route identity changed","route_changed");return;
    }
    if(!preparedQualityProofReady(p,state)) return;
  }
  if(state.chasing) return;
  // No re-aim, buffer claim or commit past the deadline or while revalidating;
  // revalidation calls back in here.
  if(!preparedDeadlineAllows(p,state)) return;
  const filmMs=playbackFilmPositionMs(v,p);
  if(preparedSuccessorBehind(p,state,spare,filmMs)){
    preparedChaseIncumbent(p,state,v,spare,filmMs);
    return;
  }
  const through=preparedBufferedThroughMs(state,spare);
  if(through==null) return;
  // The successor may start ahead to catch up quickly. Wait until its first
  // buffered range also covers the exact incumbent second to avoid a skip.
  let coversIncumbent=false;
  for(let i=0;i<spare.buffered.length;i++){
    const start=state.mediaOriginMs+spare.buffered.start(i)*1000;
    const end=state.mediaOriginMs+spare.buffered.end(i)*1000;
    if(start<=filmMs+250&&end>=filmMs){ coversIncumbent=true; break; }
  }
  if(!coversIncumbent) return;
  const target=filmMs+PREPARED_BUFFER_LEAD_MS;
  if(through<target) return;
  if(!state.buffered){
    state.buffered=true;
    state.state="buffer_ready";
    state.bufferReadyAtMs=performance.now();
    clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"buffer_ready",
      message:`prepared ${state.sessionId} buffer ready at_ms=${Math.round(state.bufferReadyAtMs)} `+
        `stage_elapsed_ms=${Math.round(state.bufferReadyAtMs-state.stageAtMs)} `+
        `through_ms=${through} film_ms=${Math.round(filmMs)}`},playbackContext()));
    queuePlaybackControlAcknowledgement(p,state.actionId,"buffer_ready",
      {buffered_through_ms:through});
  }
  commitPreparedReplacement(p,state);
}
// The successor plays muted at normal speed from wherever it was aimed, and
// a browser buffers only a bounded window around the successor's OWN playhead.
// A successor whose playhead is behind the incumbent's second therefore never
// catches up: it advances no faster than the incumbent does, and its buffer
// window trails it. That is how a Safari viewer watched DYN for a whole film
// while a verified Profile 8.1 successor played 40 s behind, unseen, until the
// server's preparation deadline reaped it. Behind means its playhead is earlier
// than the incumbent's second and nothing it has buffered covers that second.
//
// Only a successor that has started counts: hls.js parses its manifest (which
// is `metadata`) before it applies `startPosition`, and until the first append
// the element reports time zero with nothing buffered. Judging that "behind"
// would spend re-aims on a successor that has not begun.
//
// A voluntary hls.js trial keeps no back buffer, so a successor re-aimed ahead
// of the incumbent would evict everything behind its own playhead and could
// never cover the incumbent's second: re-aiming would trade behind-forever for
// ahead-forever. Those trials keep their own bounded proof and pressure exits.
function preparedSuccessorBehind(p,state,spare,filmMs){
  if(!state.metadata||state.buffered||spare.seeking) return false;
  if(!(Number(spare.readyState)>=2)||!(spare.buffered&&spare.buffered.length>0)) return false;
  if(state.hls&&p.directedChange&&(p.directedChange.retainIncumbent||p.directedChange.autoMove?.retainIncumbent)) return false;
  const local=Number(spare.currentTime);
  if(!Number.isFinite(local)) return false;
  if(state.mediaOriginMs+local*1000>=filmMs) return false;
  try{
    for(let i=0;i<spare.buffered.length;i++){
      const start=state.mediaOriginMs+spare.buffered.start(i)*1000;
      const end=state.mediaOriginMs+spare.buffered.end(i)*1000;
      if(start<=filmMs+250&&end>=filmMs) return false;
    }
  }catch(e){}
  return true;
}
function preparedChaseTargetSec(p,state,v,leadMs){
  return Math.max(0,preparedLocalPositionMs(playbackFilmPositionMs(v,p)+leadMs,state.mediaOriginMs)/1000);
}
// Re-aim a successor that fell behind at the incumbent's current second plus a
// lead, a bounded number of times. Running out is a failed preparation, said
// as such, so the server's slot is released now rather than at its deadline.
function preparedChaseIncumbent(p,state,v,spare,filmMs){
  const attempt=state.chaseAttempts||0;
  const lagMs=Math.round(filmMs-(state.mediaOriginMs+(Number(spare.currentTime)||0)*1000));
  if(attempt>=PREPARED_CHASE_ATTEMPTS){
    failPreparedReplacement(p,state,`successor stayed ${lagMs} ms behind the incumbent after ${attempt} re-aims`,"successor_lag");
    return;
  }
  state.chaseAttempts=attempt+1;
  state.chasing=true;
  const leadMs=PREPARED_CHASE_LEAD_MS*(2**attempt);
  const wanted=preparedChaseTargetSec(p,state,v,leadMs);
  clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"chase",
    message:`prepared ${state.sessionId} ${lagMs} ms behind the incumbent; `+
      `re-aim ${attempt+1}/${PREPARED_CHASE_ATTEMPTS} at local ${wanted.toFixed(3)}s lead_ms=${leadMs}`},
    playbackContext()));
  preparedAlignSeek(spare,wanted).then((landed)=>{
    state.chasing=false;
    if(!landed) clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"chase",
      message:`prepared ${state.sessionId} re-aim ${attempt+1} did not report seeked within ${PREPARED_ALIGN_SEEK_MS} ms`},
      playbackContext()));
    if(PLAYER===p&&preparedState(p)===state&&preparedVideoElement()===spare
       &&!PREPARED_TERMINAL_STATES.includes(state.state)) notePreparedBuffer(p,state);
  });
}
// The switch.
//
// Order matters and it is not negotiable: the successor becomes visible and
// audible, the predecessor remains recoverable, and only once a frame has
// actually rendered is the predecessor retired and `committed` sent. The
// commit is a claim that the switch happened, and the store CAS that follows
// moves the playback pointer; destroying the predecessor before that proof
// turns a failed successor into an unrecoverable black player.
// A coarse 250ms window can contain several decoded frames. Once the
// incumbent has measured its cadence, align its clock within one frame before
// asking the independent decoded-pair guard to prove exposure. Unknown cadence
// retains the coarse fallback; it never relaxes the decoded exposure guard.
function preparedClockAlignmentSlackMs(p){
  const fps=Number(p&&p.hitches&&p.hitches.fps);
  return Number.isFinite(fps)&&fps>0
    ?Math.min(PREPARED_ALIGN_SLACK_MS,1000/fps):PREPARED_ALIGN_SLACK_MS;
}
function commitPreparedReplacement(p,state){
  const v=document.getElementById("video"), spare=preparedVideoElement();
  if(!v||!spare||PLAYER!==p||preparedState(p)!==state) return false;
  if(state.state==="committing"||state.state==="committed") return false;
  if(!playbackOwnsAttachedMedia(p)) return false;
  // The switch begins here: not past the deadline, and not while revalidating
  // after a clock discontinuity (revalidation resumes it).
  if(state.deadline&&!preparedDeadlineAllows(p,state)) return false;
  detachPreparedOverlapListeners(state);
  state.state="committing";
  const filmMs=playbackFilmPositionMs(v,p);
  const wanted=preparedLocalPositionMs(filmMs,state.mediaOriginMs)/1000;
  const drift=Math.abs((spare.currentTime||0)-wanted)*1000;
  // Already on the incumbent's second: nothing to wait for, and the exposure
  // is the same synchronous block it has always been. A native successor whose
  // sound can start early still takes that start, or the swap would pause.
  if(!(!state.hls&&preparedSoundWanted(v,spare))&&drift<=preparedClockAlignmentSlackMs(p)) return exposePreparedReplacementAtFrame(p,state,v,spare);
  // Otherwise finish aligning BEFORE the successor is seen or heard. The
  // corrective seek used to be the line above, with nothing between it and the
  // element swap; a seek is asynchronous, so the successor had nothing decoded
  // at its new position at the moment it took the picture, and the runway
  // measured before the seek was never evidence about the position after it.
  alignPreparedReplacement(p,state,v,spare);
  return true;
}
// Phase one of the switch: put the successor on the incumbent's second while
// the incumbent is still the one being seen and heard.
//
// Chase deliberately aims ahead. Native HLS must retain that decoded position:
// seeking backward can restart Safari's decoder and spend both seek bounds.
// Hold the muted successor until the incumbent reaches it instead. If native
// playback is behind despite covering the incumbent in its buffer, first seek
// forward to a buffered fixed point: seeking to the moving clock always leaves
// seek latency behind. MSE keeps its two corrective seeks and buffer checks.
async function alignPreparedReplacement(p,state,v,spare){
  const live=()=>PLAYER===p&&preparedState(p)===state
    &&document.getElementById("video")===v&&preparedVideoElement()===spare
    &&playbackOwnsAttachedMedia(p);
  if(!state.hls) return alignNativePreparedReplacement(p,state,v,spare,live);
  // A seek aimed at the incumbent's clock lands behind it by the seek's own
  // latency: the incumbent keeps playing while the muted successor seeks. At
  // 24 fps one seek of about 42ms is already a frame, the whole slack, so
  // aiming every attempt at the clock fails every attempt with the target
  // buffered and runway to spare (a production node, 2026-12-10: drift_ms=-43 twice). Each
  // later attempt therefore aims ahead by half the media time the previous one
  // measurably lost; an attempt that overshot earns no lead. Half, because the
  // next seek's latency is unknown: anywhere from none to the last one's, it
  // then lands within half the loss either way, where a full lead overshoots a
  // fast second seek by the whole loss. The lead never exceeds half the clock
  // slack (half a frame once cadence is known), so an instant seek lands at most
  // half a frame ahead: already inside the decoded-frame proof, with nothing
  // left for that step to pull together by rate.
  let lastAlignment="",lastFailure="alignment_seek",lastDriftMs,leadMs=0;
  for(let attempt=0;attempt<PREPARED_ALIGN_ATTEMPTS;attempt++){
    if(!live()) return false;
    const wanted=Math.max(0,
      (preparedLocalPositionMs(playbackFilmPositionMs(v,p),state.mediaOriginMs)+leadMs)/1000);
    const from=spare.currentTime, startedAt=performance.now();
    const landed=await preparedAlignSeek(spare,wanted);
    if(!live()) return false;
    const target=preparedLocalPositionMs(playbackFilmPositionMs(v,p),state.mediaOriginMs)/1000;
    const ranges=[];
    try{ for(let i=0;i<Math.min(spare.buffered.length,4);i++)
      ranges.push([Math.round(spare.buffered.start(i)*1000),Math.round(spare.buffered.end(i)*1000)]); }catch(e){}
    lastAlignment=`attempt=${attempt+1} seeked=${landed} elapsed_ms=${Math.round(performance.now()-startedAt)} `+
      `from_ms=${Math.round(from*1000)} wanted_ms=${Math.round(wanted*1000)} lead_ms=${Math.round(leadMs)} `+
      `landed_ms=${Math.round(spare.currentTime*1000)} drift_ms=${Math.round((spare.currentTime-target)*1000)} `+
      `seeking=${spare.seeking} ready_state=${spare.readyState} buffered=${preparedAlignedBuffered(spare)} `+
      `ranges_ms=${JSON.stringify(ranges)}`;
    clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"align_seek",
      message:`prepared ${state.sessionId} alignment ${lastAlignment}`},playbackContext()));
    // `readyState` answers for the element, not for this position, and a seek
    // that landed in a hole reports HAVE_FUTURE_DATA about a range the
    // playhead is not in. Both questions have to be asked here.
    const buffered=landed&&preparedAlignedBuffered(spare);
    lastFailure=!landed?"alignment_seek":!buffered?"alignment_buffer":"alignment_drift";
    if(buffered){
      const filmMs=playbackFilmPositionMs(v,p);
      const target=preparedLocalPositionMs(filmMs,state.mediaOriginMs)/1000;
      const driftMs=((spare.currentTime||0)-target)*1000;
      lastDriftMs=Math.round(driftMs);
      if(Math.abs(driftMs)<=preparedClockAlignmentSlackMs(p))
        return exposePreparedReplacementAtFrame(p,state,v,spare);
      leadMs=Math.min(preparedClockAlignmentSlackMs(p)/2,Math.max(0,leadMs-driftMs/2));
    }
  }
  if(!live()) return false;
  // Out of seeks, but buffered and near enough for the decoded-frame step to
  // pull together by rate. It proves the same picture under its own deadline,
  // so a miss of a few milliseconds past one frame is its to judge. Without
  // both pictures' callbacks nothing there corrects it.
  if(lastFailure==="alignment_drift"&&Math.abs(lastDriftMs)<=PREPARED_ALIGN_SLACK_MS&&streamHasVideo(p,spare)
    &&typeof v.requestVideoFrameCallback==="function"&&typeof spare.requestVideoFrameCallback==="function")
    return exposePreparedReplacementAtFrame(p,state,v,spare);
  // The incumbent is untouched and still playing. `failPreparedReplacement`
  // settles the staging with the server and hands the directed change its one
  // reopen.
  failPreparedReplacement(p,state,`could not align: ${lastAlignment}`,lastFailure,lastDriftMs);
  return false;
}
// Native readiness chooses WHEN to resume, never whether to seek backward.
// Incumbent-relative buffer_ready can leave less than a second past the
// successor itself (the Safari replay had only 496ms). Pause and warm it.
async function alignNativePreparedReplacement(p,state,v,spare,live){
  const wantsSound=preparedSoundWanted(v,spare);
  // A mute change empties a held WebKit player's buffer. Wait, within a seek's
  // bound, until the incumbent's range is back with this much to aim into.
  const refilled=async(roomMs,extraMs)=>{
    const until=performance.now()+PREPARED_ALIGN_SEEK_MS;
    while(live()&&!v.paused&&!v.seeking&&p.wantsPlayback!==false&&performance.now()<until
      &&!preparedForwardAim(p,state,v,spare,roomMs,extraMs)) await preparedAlignPause(state,20);
  };
  // All of this is known before anything about the player changes.
  const skipped=!wantsSound?null:!preparedSoundRoom(p,state,v)?"no-time-for-fallback"
    :!preparedForwardAim(p,state,v,spare,(PREPARED_SOUND_START_MS+100)*Number(v.playbackRate),
      PREPARED_SOUND_SETTLE_MS*Number(v.playbackRate))?"thin-buffer":"";
  let sounding=skipped===""&&await startPreparedSound(state,v,spare,live);
  if(!live()) return false;
  let soundLeadMs=PREPARED_SOUND_START_MS, resilenced=false;
  state.soundTried=sounding;
  if(wantsSound&&!sounding&&live()) clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"align_sound",
    message:`prepared ${state.sessionId} hidden sound start skipped=${skipped||"volume-not-settable"} `+
      `runway_ms=${Math.round(bufferRunway(v)*1000)}`},playbackContext()));
  const drift=()=>spare.currentTime*1000-preparedLocalPositionMs(playbackFilmPositionMs(v,p),state.mediaOriginMs);
  // Already aligned, and its sound cannot start early: today's immediate proof.
  if(wantsSound&&!sounding&&!spare.paused&&!spare.seeking&&Math.abs(drift())<=preparedClockAlignmentSlackMs(p))
    return exposePreparedReplacementAtFrame(p,state,v,spare);
  // Today's silent start: the fallback wherever sound cannot start early.
  // It aims afresh, with room to load what muting emptied.
  const silence=async()=>{
    sounding=false;resilenced=true;
    try{ spare.pause(); }catch(e){}
    spare.muted=true;
    try{ spare.volume=v.volume; }catch(e){}
    // Paused, it would load no further than its current segment.
    try{ const running=spare.play();if(running&&running.catch) running.catch(()=>{}); }catch(e){}
    await refilled(PREPARED_BUFFER_LEAD_MS/2*Number(v.playbackRate),0);
  };
  if(sounding){
    await refilled((soundLeadMs+100)*Number(v.playbackRate),PREPARED_SOUND_SETTLE_MS*Number(v.playbackRate));
    if(!live()) return false;
  }
  for(let attempt=1;;attempt++){
    const rate=Number(v.playbackRate);
    // A sounding start needs room ahead of the incumbent for its lead; one
    // made silent again needs room to refill.
    const roomMs=sounding?(soundLeadMs+100)*rate:resilenced?PREPARED_BUFFER_LEAD_MS/2*rate:0;
    let deadlineAtMs=Infinity;
    if(roomMs-drift()>preparedClockAlignmentSlackMs(p)){
      const startedAt=performance.now();
      if(!live()) return false;
      if(v.paused||v.seeking||p.wantsPlayback===false||!Number.isFinite(rate)||!(rate>0)){
        failPreparedReplacement(p,state,"native forward alignment: viewer-intent","intent_changed");return false;
      }
      const aim=preparedForwardAim(p,state,v,spare,sounding?roomMs:0,sounding?PREPARED_SOUND_SETTLE_MS*rate:0);
      if(!aim){
        if(sounding){ await silence();if(!live()) return false;continue; }
        failPreparedReplacement(p,state,"native forward alignment has insufficient contiguous buffer","alignment_buffer");return false;
      }
      const {wanted,target}=aim;
      deadlineAtMs=startedAt+(wanted-target)*1000/rate+PREPARED_ALIGN_SEEK_MS;
      try{ spare.pause(); }catch(e){ failPreparedReplacement(p,state,"could not pause native successor","alignment_hold");return false; }
      const landed=await preparedAlignSeek(spare,wanted);
      if(!live()) return false;
      if(v.paused||v.seeking||p.wantsPlayback===false||Number(v.playbackRate)!==rate){
        failPreparedReplacement(p,state,"native forward alignment: viewer-intent","intent_changed");return false;
      }
      clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"align_forward",
        message:`prepared ${state.sessionId} native forward alignment seeked=${landed} `+
          `elapsed_ms=${Math.round(performance.now()-startedAt)} wanted_ms=${Math.round(wanted*1000)} `+
          `landed_ms=${Math.round(spare.currentTime*1000)} seeking=${spare.seeking} ready_state=${spare.readyState}`},playbackContext()));
      if(!landed&&sounding){ await silence();if(!live()) return false;continue; }
      if(!landed){ failPreparedReplacement(p,state,"native forward alignment seek timed out","alignment_seek");return false; }
    }
    const held=await holdPreparedNativeSuccessor(p,state,v,spare,deadlineAtMs,sounding?soundLeadMs:null);
    if(!live()) return false;
    if(held==="sound-missed"){ await silence();if(!live()) return false;continue; }
    if(!held) return false;
    let started;
    try{
      spare.playbackRate=v.playbackRate;
      started=spare.play();
    }catch(e){
      if(sounding){ await silence();if(!live()) return false;continue; }
      failPreparedReplacement(p,state,"native successor could not resume","resume_failed"); return false;
    }
    if(!sounding){
      if(started&&started.catch) started.catch(()=>{
        if(live()&&state.state==="committing") failPreparedReplacement(p,state,"native successor could not resume","resume_failed");
      });
      return exposePreparedReplacementAtFrame(p,state,v,spare);
    }
    const sound=await settlePreparedSound(p,state,v,spare,started,live);
    if(!live()) return false;
    if(sound.reason==="viewer-intent"){
      failPreparedReplacement(p,state,"native sound start: viewer-intent","intent_changed");return false;
    }
    clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"align_sound",
      message:`prepared ${state.sessionId} hidden sound start attempt=${attempt} result=${sound.reason} `+
        `lead_ms=${Math.round(soundLeadMs)} drift_ms=${sound.driftMs==null?"none":Math.round(sound.driftMs)}`},playbackContext()));
    // The frame proof allows one frame. Without a known cadence, assume film's.
    if(sound.reason==="steady"&&Math.abs(sound.driftMs)<=Math.min(1000/24,preparedClockAlignmentSlackMs(p)))
      return exposePreparedReplacementAtFrame(p,state,v,spare);
    if(sound.reason!=="steady"||attempt>=PREPARED_SOUND_ATTEMPTS||!preparedSoundRoom(p,state,v)){
      await silence();if(!live()) return false;
    }else if(Math.abs(sound.driftMs/rate)>PREPARED_SOUND_STEP_MS)
      soundLeadMs=Math.min(PREPARED_SOUND_START_MAX_MS,Math.max(0,soundLeadMs-sound.driftMs/rate));
  }
}
// A fixed point ahead of the incumbent, inside the one buffered range that
// contains it. Keep the existing post-seek runway through the advancing-frame
// proof, plus landing/poll tolerance. Those frames consume media time at every
// playback rate; a later disjoint range is not buffered evidence here.
function preparedForwardAim(p,state,v,spare,roomMs,extraMs){
  const target=preparedLocalPositionMs(playbackFilmPositionMs(v,p),state.mediaOriginMs)/1000;
  const slackMs=preparedClockAlignmentSlackMs(p);
  const reserve=(PREPARED_BUFFER_LEAD_MS/2+extraMs+(PREPARED_MONOTONIC_FRAME_STEPS+2)*slackMs)/1000;
  try{
    for(let i=0;i<spare.buffered.length;i++){
      if(spare.buffered.start(i)<=target&&spare.buffered.end(i)>=target){
        const lead=Math.min(PREPARED_CHASE_LEAD_MS/1000,spare.buffered.end(i)-target-reserve);
        return lead*1000>slackMs+roomMs?{wanted:target+lead,target}:null;
      }
    }
  }catch(e){}
  return null;
}
// Owned like every other wait here, so supersede and teardown cancel it.
function preparedAlignPause(state,ms){
  return new Promise((resolve)=>{
    state.exposeFrameTimer=setTimeout(()=>{ state.exposeFrameTimer=null;resolve(); },ms);
  });
}
// A muted or silent viewer has no sound to start.
function preparedSoundWanted(v,spare){
  return !v.muted&&v.volume>PREPARED_SOUND_VOLUME&&typeof spare.volume==="number";
}
// A sounding start is worth trying only while the silent one would still fit
// after it: in the incumbent's runway and before the preparation deadline.
function preparedSoundRoom(p,state,v){
  const rate=Number(v.playbackRate);
  if(!(rate>0)) return false;
  // Both aims, both refills and the sounding start's settling.
  const aims=2*PREPARED_CHASE_LEAD_MS;
  const waits=2*PREPARED_ALIGN_SEEK_MS+PREPARED_SOUND_SETTLE_MS+PREPARED_SOUND_VOLUME_HOLD_MS;
  if(bufferRunway(v)*1000<aims+waits*rate+PREPARED_BUFFER_LEAD_MS) return false;
  const d=state.deadline;
  return !d||d.atElapsed-d.clock.sample()>=aims/rate+waits+PREPARED_ALIGN_SEEK_MS+PREPARED_FRAME_PROOF_MS;
}
// Whether the hidden successor can start its sound now, inaudibly. iOS keeps a
// page from setting `volume`; unmuting there would play both soundtracks
// aloud. WebKit names that state, and the volume must also still hold after
// the task that would revert it.
async function startPreparedSound(state,v,spare,live){
  if(!preparedSoundWanted(v,spare)) return false;
  const quiet=()=>spare.volume<=PREPARED_SOUND_VOLUME*2;
  try{
    try{ if(spare.matches(":volume-locked")) return false; }catch(e){ /* not WebKit */ }
    spare.volume=PREPARED_SOUND_VOLUME;
    if(quiet()) await preparedAlignPause(state,PREPARED_SOUND_VOLUME_HOLD_MS);
    if(!live()) return false;
    if(!quiet()||!preparedSoundWanted(v,spare)){
      spare.volume=v.volume;return false;
    }
    spare.muted=false;
    return true;
  }catch(e){ spare.muted=true;return false; }
}
// The successor's clock moves in steps while its sound starts, and can cross
// the incumbent's on the way. Only a clock that then stays steady is aligned.
function settlePreparedSound(p,state,v,spare,started,live){
  return new Promise((resolve)=>{
    const startedAt=performance.now();
    let done=false,steadyFrom=null,steadyAt=startedAt,driftMs=null;
    state.overlapPhase="native-sound-start";
    const finish=(reason)=>{
      if(done) return;
      done=true;
      if(state.exposeFrameTimer!=null){ clearTimeout(state.exposeFrameTimer);state.exposeFrameTimer=null; }
      resolve({reason,driftMs});
    };
    const check=()=>{
      state.exposeFrameTimer=null;
      if(done) return;
      if(!live()){ finish("stale-owner");return; }
      if(v.paused||v.seeking||p.wantsPlayback===false){ finish("viewer-intent");return; }
      const now=performance.now();
      driftMs=spare.currentTime*1000-preparedLocalPositionMs(playbackFilmPositionMs(v,p),state.mediaOriginMs);
      if(spare.paused||steadyFrom==null||Math.abs(driftMs-steadyFrom)>PREPARED_SOUND_STEADY_DRIFT_MS){
        steadyFrom=driftMs;steadyAt=now;
      }else if(now-steadyAt>=PREPARED_SOUND_STEADY_MS&&preparedAlignedBuffered(spare)){ finish("steady");return; }
      if(now-startedAt>=PREPARED_SOUND_SETTLE_MS){ finish("unsteady");return; }
      state.exposeFrameTimer=setTimeout(check,20);
    };
    if(started&&started.catch) started.catch(()=>finish("refused"));
    check();
  });
}
// A bounded rendezvous, driven by the incumbent rather than the paused spare.
// Reuse the exposure timer/listener ownership so supersede and teardown cancel
// the wait. No seek, element swap, or audio transfer occurs during the hold.
function holdPreparedNativeSuccessor(p,state,v,spare,deadlineAtMs=Infinity,soundLeadMs=null){
  return new Promise((resolve)=>{
    const live=()=>PLAYER===p&&preparedState(p)===state
      &&document.getElementById("video")===v&&preparedVideoElement()===spare
      &&playbackOwnsAttachedMedia(p);
    const rate=Number(v.playbackRate), startedAt=performance.now();
    const sounding=soundLeadMs!=null;
    let settled=false;
    const finish=(ok,reason)=>{
      if(settled) return;
      settled=true;
      if(state.exposeFrameTimer!=null){ clearTimeout(state.exposeFrameTimer); state.exposeFrameTimer=null; }
      detachPreparedOverlapListeners(state);
      // Missing an early sound start costs only the early start: the caller
      // aims again and resumes silently.
      if(!ok&&sounding&&live()&&["successor not ready at rendezvous","deadline",
        "incumbent passed held position"].includes(reason)){ resolve("sound-missed");return; }
      if(!ok&&live()) failPreparedReplacement(p,state,`native alignment hold: ${reason}`,
        reason==="viewer-intent"?"intent_changed":reason==="insufficient incumbent runway"?"incumbent_pressure":
          reason==="successor lost held buffer"||reason==="successor not ready at rendezvous"?"alignment_buffer":"alignment_hold");
      resolve(ok);
    };
    if(!live()||v.paused||v.seeking||p.wantsPlayback===false||!(rate>0)){
      finish(false,"viewer-intent");return;
    }
    try{ spare.pause(); }catch(e){ finish(false,"could not pause successor");return; }
    const requested=Number(spare.currentTime);
    const aheadMs=requested*1000-preparedLocalPositionMs(playbackFilmPositionMs(v,p),state.mediaOriginMs);
    if(!Number.isFinite(requested)||bufferRunway(v)*1000<aheadMs+PREPARED_BUFFER_LEAD_MS){
      finish(false,"insufficient incumbent runway");return;
    }
    const budgetMs=Math.min(
      Math.min(aheadMs,PREPARED_CHASE_LEAD_MS*2**(PREPARED_CHASE_ATTEMPTS-1))/rate+PREPARED_ALIGN_SEEK_MS,
      deadlineAtMs-startedAt);
    let held=null, warmed=false;
    state.overlapPhase="native-align-hold";
    const through=preparedBufferedThroughMs(state,spare);
    const future=through==null?"none":Math.round(through-state.mediaOriginMs-requested*1000);
    clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"align_hold",
      message:`prepared ${state.sessionId} holding native successor at_ms=${Math.round(requested*1000)} `+
        `ahead_ms=${Math.round(aheadMs)} future_ms=${future} seeking=${spare.seeking} `+
        `ready_state=${spare.readyState} budget_ms=${Math.round(budgetMs)}`},playbackContext()));
    const check=()=>{
      if(settled) return;
      if(!live()){ finish(false,"stale-owner");return; }
      if(v.paused||v.seeking||p.wantsPlayback===false||Number(v.playbackRate)!==rate){
        finish(false,"viewer-intent");return;
      }
      if(!spare.paused){ finish(false,"successor resumed during hold");return; }
      // Entry, seek completion, and warming share ONE deadline. A queued old
      // seeked event is not evidence that the current seek finished.
      if(performance.now()-startedAt>=budgetMs){ finish(false,"deadline");return; }
      if(held==null&&!spare.seeking){
        held=Number(spare.currentTime);
        const ahead=held*1000-preparedLocalPositionMs(playbackFilmPositionMs(v,p),state.mediaOriginMs);
        if(!Number.isFinite(held)||bufferRunway(v)*1000<Math.max(0,ahead)+PREPARED_BUFFER_LEAD_MS){
          finish(false,"insufficient incumbent runway");return;
        }
      }else if(held!=null&&spare.seeking){
        finish(false,"successor sought during hold");return;
      }
      if(held!=null){
        if(Math.abs(Number(spare.currentTime)-held)*1000>preparedClockAlignmentSlackMs(p)){
          finish(false,"held position changed");return;
        }
        // A paused WebKit player keeps only its current segment and loads the
        // rest once it runs. An inaudible early start needs just that start;
        // the frame proof still asks for the whole lead before the swap.
        const buffered=sounding?preparedAlignedBuffered(spare,0,soundLeadMs+100)
          :preparedAlignedBuffered(spare);
        // WebKit empties a held player's buffer when its sound is turned on or
        // off, then refills it. The rendezvous still requires it full.
        if(warmed&&!buffered&&!state.soundTried){ finish(false,"successor lost held buffer");return; }
        warmed=buffered;
        const target=preparedLocalPositionMs(playbackFilmPositionMs(v,p),state.mediaOriginMs)/1000;
        const resumeAt=held-(sounding?soundLeadMs*rate/1000:0);
        if(target>=resumeAt){
          // A late sounding start is measured and corrected; only the picture's
          // own position is a missed rendezvous.
          if((target-held)*1000>preparedClockAlignmentSlackMs(p)){
            finish(false,"incumbent passed held position");return;
          }
          if(!buffered){ finish(false,"successor not ready at rendezvous");return; }
          clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"align_resume",
            message:`prepared ${state.sessionId} resuming native successor held_at_ms=${Math.round(held*1000)} `+
              `elapsed_ms=${Math.round(performance.now()-startedAt)} drift_ms=${Math.round((held-target)*1000)}`},playbackContext()));
          finish(true,"");return;
        }
      }
      if(state.exposeFrameTimer!=null) clearTimeout(state.exposeFrameTimer);
      state.exposeFrameTimer=setTimeout(check,10);
    };
    state.overlapListeners=["timeupdate","pause","seeking","ratechange"].map(name=>[name,check]);
    for(const [name,listener] of state.overlapListeners) v.addEventListener(name,listener);
    check();
  });
}
// Resolve true when the element says the seek completed, false on the bound.
function preparedAlignSeek(spare,wanted){
  return new Promise((resolve)=>{
    let done=false, timer=null;
    const finish=(ok)=>{
      if(done) return;
      done=true;
      clearTimeout(timer);
      try{ spare.removeEventListener("seeked",onSeeked); }catch(e){}
      resolve(ok);
    };
    const onSeeked=()=>finish(true);
    try{ spare.addEventListener("seeked",onSeeked); }catch(e){ resolve(false); return; }
    timer=setTimeout(()=>finish(false),PREPARED_ALIGN_SEEK_MS);
    try{ spare.currentTime=wanted; }catch(e){ finish(false); }
  });
}
// Decoded, through the range that contains the playhead it just moved to, with
// half the ordinary lead in front of it. Half, not the whole lead: this is a
// re-check after a seek the preparation already earned its runway for, and
// demanding the full lead again would fail a successor that is fine.
function preparedAlignedBuffered(spare,advance=0,leadMs=PREPARED_BUFFER_LEAD_MS/2){
  try{
    if(!(Number(spare.readyState)>=3)) return false;
    const at=spare.currentTime||0, need=at+advance+leadMs/1000;
    const start=at+(advance>0?0:0.25);
    for(let i=0;i<spare.buffered.length;i++){
      if(spare.buffered.start(i)<=start&&spare.buffered.end(i)>=need) return true;
    }
  }catch(e){}
  return false;
}
// A decoded successor frame under the incumbent proves the prepared layer is
// presenting. Require increasing media-time steps after any alignment seek:
// a queued pre-seek frame can otherwise step the visible picture backward.
// Keep the incumbent's audio with its visible picture through this proof.
// Compare the two decoded pictures at one display instant. Frame cadence
// comes from adjacent callbacks, including dropped callback frame counts.
function preparedFrameCadence(previous,current){
  if(!previous||!current) return null;
  const frames=current.presentedFrames-previous.presentedFrames;
  const seconds=current.mediaTime-previous.mediaTime;
  const interval=seconds/frames;
  return Number.isInteger(frames)&&frames>0&&Number.isFinite(interval)
    &&interval>0&&interval<=1?interval:null;
}
// WebKit stamps an MSE frame's display time on a clock of that element's own,
// so two players' stamps differ by seconds for the same picture. Without a
// shared display clock, measure twice: by when each frame was delivered, which
// can be a refresh late, and by when its player's clock reached it, which
// cannot see a picture lagging that clock. The worse of the two counts.
function preparedFramesShareDisplayClock(...frames){
  return frames.every(frame=>Number.isFinite(frame?.displayMs)
    &&Math.abs(frame.displayMs-frame.callbackMs)<=PREPARED_DISPLAY_CLOCK_MS);
}
// When, on the page's clock, the player's own clock reached this frame.
function preparedFrameDueMs(element,mediaTime){
  return performance.now()-(Number(element.currentTime)-mediaTime)*1000/Number(element.playbackRate);
}
function preparedFrameOffsetSeconds(incumbent,target,rate){
  if(!incumbent||!target||!Number.isFinite(rate)||rate<=0) return NaN;
  const offset=clock=>target.filmSeconds+(incumbent[clock]-target[clock])*rate/1000-incumbent.filmSeconds;
  if(preparedFramesShareDisplayClock(incumbent,target)) return offset("displayMs");
  const delivered=offset("callbackMs"),due=offset("dueMs");
  if(!Number.isFinite(delivered)||!Number.isFinite(due)) return NaN;
  return Math.abs(delivered)>Math.abs(due)?delivered:due;
}
function preparedFramesMeet(incumbent,target,frameSeconds,rate){
  return Number.isFinite(frameSeconds)&&frameSeconds>0
    &&Math.abs(preparedFrameOffsetSeconds(incumbent,target,rate))<=frameSeconds+1e-9;
}
function exposePreparedReplacementAtFrame(p,state,v,spare){
  const voluntary=!!(p.directedChange&&(p.directedChange.retainIncumbent||p.directedChange.autoMove?.retainIncumbent));
  if(voluntary&&streamHasVideo(p,spare)&&typeof spare.requestVideoFrameCallback!=="function"){
    failPreparedReplacement(p,state,"no parallel video presentation proof","proof_unavailable");
    return false;
  }
  if(!streamHasVideo(p,spare))
    return exposePreparedReplacement(p,state,v,spare,playbackFilmPositionMs(v,p));
  // Decoded-frame proof compares pictures at the viewer's rate and refuses a
  // successor running at any other. An MSE successor primed at the element
  // default, so a viewer at another rate failed every handoff as lost
  // alignment. Take the viewer's rate now, as native resume already does.
  try{ spare.playbackRate=v.playbackRate; }
  catch(e){ failPreparedReplacement(p,state,"could not match the viewer's rate","playback_rate_failed");return false; }
  // No frame callbacks: the successor still has to show decoded frames at the
  // aligned position before it takes the picture. `readyState` and a landed
  // seek describe the element, not this position.
  if(typeof spare.requestVideoFrameCallback!=="function")
    return exposePreparedReplacementAfterDecodedFrames(p,state,v,spare);
  // Buffer readiness can precede the first warm callback. The aligned,
  // advancing frame proof below is the actual presentation evidence; rejecting
  // the handoff here would reopen an otherwise ready successor at the cliff.
  let settled=false,priorMediaTime=null,advancingSteps=0;
  let priorFrame=null,targetFrame=null,frameSeconds=null;
  let incumbentFrame=null,lastIncumbentFrameAt=null;
  let previousOffset=null,trim=null,corrected=false;
  const restoreRate=()=>{
    if(!trim) return true;
    try{ spare.playbackRate=trim.rate; }catch(e){ return false; }
    trim=null;
    state.restorePreparedFrameRate=null;
    return true;
  };
  let videoCallbacks=0,badFrames=0,lastFrameAt=null,lastAdvancingFrameAt=null;
  state.overlapPhase="video";
  const live=()=>PLAYER===p&&preparedState(p)===state
    &&document.getElementById("video")===v&&preparedVideoElement()===spare
    &&playbackOwnsAttachedMedia(p);
  const finish=(ready,reason="frame-proof")=>{
    if(settled) return;
    settled=true;
    if(state.exposeFrameTimer!=null){ clearTimeout(state.exposeFrameTimer); state.exposeFrameTimer=null; }
    if(state.exposeFrameCallbackId!=null)
      try{ cancelPlaybackVideoFrame(spare,state.exposeFrameCallbackId); }catch(e){}
    state.exposeFrameCallbackId=null;
    if(state.warmFrameCallbackId!=null)
      try{ cancelPlaybackVideoFrame(spare,state.warmFrameCallbackId); }catch(e){}
    state.warmFrameCallbackId=null;
    if(state.handoffFrameCallbackId!=null)
      try{ cancelPlaybackVideoFrame(v,state.handoffFrameCallbackId); }catch(e){}
    state.handoffFrameCallbackId=null;
    if(!live()) return;
    const pairRate=trim?trim.adjusted:Number(v.playbackRate);
    restoreRate();
    if(voluntary&&(p.waitAt||v.paused||v.seeking||bufferRunway(v)<10
      ||(p.directedChange?.autoMove?.retainIncumbent&&!preparedQualityProofReady(p,state)))){
      failPreparedReplacement(p,state,"quality proof expired or incumbent pressure before voluntary commit",
        v.paused||v.seeking?"intent_changed":p.waitAt||bufferRunway(v)<10?"incumbent_pressure":"quality_proof_expired");
      return;
    }
    if(ready){
      state.overlapProofReadyAtMs=performance.now();
      clientLog(Object.assign({level:"info",event:"prepared_replacement",
        detail:"proof_ready",
        message:`prepared ${state.sessionId} overlap proof ready at_ms=${Math.round(state.overlapProofReadyAtMs)} `+
          `buffer_elapsed_ms=${Math.round(state.overlapProofReadyAtMs-state.bufferReadyAtMs)} `+
          `video_callbacks=${videoCallbacks}`},playbackContext()));
      exposePreparedReplacement(p,state,v,spare,playbackFilmPositionMs(v,p));
      return;
    }
    const phase=state.overlapPhase;
    const target=preparedLocalPositionMs(playbackFilmPositionMs(v,p),state.mediaOriginMs)/1000;
    const driftMs=Math.round(Math.abs((spare.currentTime||0)-target)*1000);
    const buffered=preparedAlignedBuffered(spare);
    const callbackAgeMs=lastFrameAt==null?null:Math.round(performance.now()-lastFrameAt);
    // Positive: the successor's picture is ahead of the incumbent's.
    const offsetMs=Math.round(preparedFrameOffsetSeconds(incumbentFrame,targetFrame,pairRate)*1000);
    const diagnostic=`phase=${phase} offset_ms=${Number.isFinite(offsetMs)?offsetMs:"none"} video_callbacks=${videoCallbacks} `+
      `bad_frames=${badFrames} `+
      `last_frame_age_ms=${callbackAgeMs==null?"none":callbackAgeMs} `+
      `drift_ms=${driftMs} ready_state=${spare.readyState} buffered=${buffered}`;
    // A timed-out or misaligned successor has not earned exposure. The
    // incumbent is still visible and audible, so failure can restore it.
    failPreparedReplacement(p,state,`${reason}: ${diagnostic}`,reason==="viewer-intent"?"intent_changed":
      reason==="lost-alignment"?"frame_misaligned":reason.endsWith("callback-error")?"proof_unavailable":"frame_timeout");
  };
  const requestFrame=()=>{
    if(settled) return;
    try{ state.exposeFrameCallbackId=requestPlaybackVideoFrame(spare,observe); }
    catch(e){ finish(false,"frame-callback-error"); }
  };
  const exposeAfterIncumbentFrame=()=>{
    // Keep both frame callbacks alive until a recent advancing successor frame
    // and the incumbent's next frame meet. The successor can pause or step
    // backward after its third proof frame while we wait for the incumbent.
    state.overlapPhase="incumbent-frame";
    requestFrame();
    if(settled) return;
    requestIncumbentFrame();
  };
  const tryExposeAtFrames=()=>{
    if(v.paused||v.seeking||spare.paused||spare.seeking||p.wantsPlayback===false){
      finish(false,"viewer-intent");
      return true;
    }
    const rate=Number(v.playbackRate);
    if(Number(spare.playbackRate)!==(trim?trim.adjusted:rate)
      ||(trim&&rate!==trim.rate)||!preparedAlignedBuffered(spare)){
      finish(false,"lost-alignment");
      return true;
    }
    const now=performance.now();
    if(lastAdvancingFrameAt==null||lastIncumbentFrameAt==null
      ||now-lastAdvancingFrameAt>PREPARED_HANDOFF_FRAME_AGE_MS
      ||now-lastIncumbentFrameAt>PREPARED_HANDOFF_FRAME_AGE_MS) return false;
    // The two decoders can deliver callbacks for the same display tick in
    // either order. Recheck when either picture arrives, under the original
    // deadline, instead of comparing only the incumbent's new frame against
    // the successor's preceding frame. Exposure still requires the same
    // decoded one-frame tolerance and fresh evidence from both observers.
    if(trim){
      if(targetFrame===trim.successorFrame||incumbentFrame===trim.incumbentFrame) return false;
      const offset=preparedFrameOffsetSeconds(incumbentFrame,targetFrame,trim.adjusted);
      if(!Number.isFinite(frameSeconds)
        ||!(trim.adjusted>rate?offset>=-frameSeconds/2:offset<=frameSeconds/2)) return false;
      if(!restoreRate()){ finish(false,"frame-alignment-rate");return true; }
      clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"align_frame_rate",
        message:`prepared ${state.sessionId} restored rate after decoded offset reached ${Math.round(offset*1000)} ms`},playbackContext()));
      if(state.exposeFrameCallbackId!=null)
        cancelPlaybackVideoFrame(spare,state.exposeFrameCallbackId);
      if(state.handoffFrameCallbackId!=null)
        cancelPlaybackVideoFrame(v,state.handoffFrameCallbackId);
      state.exposeFrameCallbackId=null;
      state.handoffFrameCallbackId=null;
      state.overlapPhase="corrected-video";
      priorFrame=null;targetFrame=null;frameSeconds=null;
      priorMediaTime=null;advancingSteps=0;lastAdvancingFrameAt=null;
      incumbentFrame=null;lastIncumbentFrameAt=null;
      requestFrame();
      return true;
    }
    if(preparedFramesMeet(incumbentFrame,targetFrame,frameSeconds,rate)){
      finish(true);
      return true;
    }
    if(!state.hls||corrected||!Number.isFinite(frameSeconds)) return false;
    // Converge the hidden decoder with the incumbent without flushing it:
    // faster when it is behind, slower when it landed ahead. Wait for a
    // repeated offset and restore the viewer's rate before new proof.
    const offset=preparedFrameOffsetSeconds(incumbentFrame,targetFrame,rate);
    if(!(Math.abs(offset)>frameSeconds&&Math.abs(offset)*1000<=PREPARED_ALIGN_SLACK_MS)){
      previousOffset=null;
      return false;
    }
    if(previousOffset?.frame===targetFrame) return false;
    const stable=previousOffset&&Math.abs(previousOffset.seconds-offset)<=frameSeconds/2;
    previousOffset={frame:targetFrame,seconds:offset};
    const behind=offset<0,adjusted=behind?Math.min(4,rate*1.5):rate/2;
    if(!stable||(behind&&!(adjusted>rate))
      ||!preparedAlignedBuffered(spare,behind?-offset:0)) return false;
    corrected=true;
    try{ spare.playbackRate=adjusted; }
    catch(e){ finish(false,"frame-alignment-rate");return true; }
    trim={rate,adjusted,successorFrame:targetFrame,incumbentFrame};
    state.restorePreparedFrameRate=restoreRate;
    clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"align_frame_rate",
      message:`prepared ${state.sessionId} trimming decoded ${behind?"lag":"lead"} of ${Math.round(Math.abs(offset)*1000)} ms at rate ${adjusted}`},playbackContext()));
    return false;
  };
  const requestIncumbentFrame=()=>{
    if(settled) return;
    try{
      state.handoffFrameCallbackId=requestPlaybackVideoFrame(v,(now,meta)=>{
        state.handoffFrameCallbackId=null;
        if(settled) return;
        if(!live()){ finish(false,"stale-owner"); return; }
        if(v.paused||v.seeking||spare.paused||spare.seeking||p.wantsPlayback===false){
          finish(false,"viewer-intent"); return;
        }
        if(!Number.isFinite(meta?.mediaTime)){ finish(false,"lost-alignment"); return; }
        incumbentFrame={
          filmSeconds:realMediaPositionMs(Number(meta?.mediaTime)*1000,(p.offset||0)*1000)/1000,
          displayMs:meta?.expectedDisplayTime,callbackMs:now,
          dueMs:preparedFrameDueMs(v,Number(meta.mediaTime))
        };
        lastIncumbentFrameAt=performance.now();
        if(!tryExposeAtFrames()) requestIncumbentFrame();
      });
    }catch(e){ finish(false,"incumbent-frame-callback-error"); }
  };
  const observe=(now,meta)=>{
    state.exposeFrameCallbackId=null;
    if(settled) return;
    if(!live()){ finish(false,"stale-owner"); return; }
    lastFrameAt=performance.now();
    videoCallbacks++;
    const mediaTime=Number(meta&&meta.mediaTime);
    // A seek may leave old-position frames queued after `seeked`. Increasing
    // timestamps alone can then prove the wrong position. Keep the incumbent
    // visible until each proof frame is also on its current film second.
    const frame={mediaTime,presentedFrames:Number(meta?.presentedFrames),
      filmSeconds:mediaTime+state.mediaOriginMs/1000,
      displayMs:meta?.expectedDisplayTime,callbackMs:now,
      dueMs:preparedFrameDueMs(spare,mediaTime)};
    if(Number.isFinite(mediaTime)&&mediaTime>=0){
      frameSeconds=preparedFrameCadence(priorFrame,frame);
      priorFrame=frame;
      targetFrame=frame;
      if(priorMediaTime!=null&&mediaTime<=priorMediaTime) badFrames++;
      advancingSteps=priorMediaTime!=null&&mediaTime>priorMediaTime
        ?advancingSteps+1:0;
      priorMediaTime=mediaTime;
      lastAdvancingFrameAt=advancingSteps>=PREPARED_MONOTONIC_FRAME_STEPS
        ?performance.now():null;
      if(advancingSteps>=PREPARED_MONOTONIC_FRAME_STEPS){
        if(v.paused||v.seeking||spare.paused||spare.seeking){
          finish(false,"viewer-intent");
          return;
        }
        if(state.overlapPhase==="incumbent-frame"){
          if(!tryExposeAtFrames()) requestFrame();
        }
        else if(typeof v.requestVideoFrameCallback==="function") exposeAfterIncumbentFrame();
        else finish(true);
        return;
      }
    }else{
      badFrames++;
      priorFrame=null;targetFrame=null;frameSeconds=null;
      priorMediaTime=null;
      advancingSteps=0;
      lastAdvancingFrameAt=null;
    }
    requestFrame();
  };
  const intentChanged=()=>{
    if(!live()||v.paused||v.seeking){ finish(false,"viewer-intent"); return; }
  };
  state.overlapListeners=[["pause",intentChanged],["seeking",intentChanged],
    ["volumechange",intentChanged],["ratechange",intentChanged]];
  for(const [name,listener] of state.overlapListeners)
    v.addEventListener(name,listener);
  state.exposeFrameTimer=setTimeout(()=>finish(false,"deadline"),PREPARED_FRAME_PROOF_MS);
  requestFrame();
  return true;
}
// The decoded-frame counter (`getVideoPlaybackQuality().totalVideoFrames`, or
// WebKit's `webkitDecodedFrameCount`), or null where the engine has neither.
function preparedDecodedFrameCount(element){
  try{
    const quality=typeof element.getVideoPlaybackQuality==="function"
      ?element.getVideoPlaybackQuality():null;
    const count=Number(quality?.totalVideoFrames??element.webkitDecodedFrameCount);
    return Number.isFinite(count)?count:null;
  }catch(e){ return null; }
}
// The proof for an engine without `requestVideoFrameCallback`. A seek into a
// buffer hole leaves `readyState` at HAVE_FUTURE_DATA about a range the
// playhead is not in, so readiness was never evidence of a picture. Wait,
// under the same bound as the callback proof, for the decoder to count
// PREPARED_MONOTONIC_FRAME_STEPS new frames while the successor's clock
// advances on the incumbent's second with runway in front of it. An engine
// with no decoded-frame counter cannot prove a frame and is refused; the
// incumbent is untouched either way.
function exposePreparedReplacementAfterDecodedFrames(p,state,v,spare){
  const initial=preparedDecodedFrameCount(spare);
  if(initial==null){
    failPreparedReplacement(p,state,"no decoded-frame observation on this engine","proof_unavailable");
    return false;
  }
  const live=()=>PLAYER===p&&preparedState(p)===state
    &&document.getElementById("video")===v&&preparedVideoElement()===spare
    &&playbackOwnsAttachedMedia(p);
  const started=performance.now();
  let priorTime=Number(spare.currentTime)||0;
  state.overlapPhase="decoded-frames";
  const observe=()=>{
    state.exposeFrameTimer=null;
    if(!live()) return;
    if(v.paused||v.seeking||spare.paused||spare.seeking||p.wantsPlayback===false){
      failPreparedReplacement(p,state,"viewer-intent","intent_changed");
      return;
    }
    const count=preparedDecodedFrameCount(spare);
    const at=Number(spare.currentTime)||0;
    const target=preparedLocalPositionMs(playbackFilmPositionMs(v,p),state.mediaOriginMs)/1000;
    const advancing=at>priorTime;
    priorTime=at;
    if(count!=null&&count-initial>=PREPARED_MONOTONIC_FRAME_STEPS&&advancing
      &&Math.abs(at-target)*1000<=preparedClockAlignmentSlackMs(p)&&preparedAlignedBuffered(spare)){
      exposePreparedReplacement(p,state,v,spare,playbackFilmPositionMs(v,p));
      return;
    }
    if(performance.now()-started>=PREPARED_FRAME_PROOF_MS){
      failPreparedReplacement(p,state,`decoded-frame deadline: frames=${count==null?"none":count-initial} `+
        `drift_ms=${Math.round(Math.abs(at-target)*1000)} ready_state=${spare.readyState}`,"frame_timeout");
      return;
    }
    state.exposeFrameTimer=setTimeout(observe,40);
  };
  state.exposeFrameTimer=setTimeout(observe,40);
  return true;
}
// Phase two: the exposure, unchanged. Intent is sampled at the last reversible
// boundary, mute and rate are applied before display, the elements swap, and
// the predecessor stays alive and hidden until a real successor frame proves
// rollback is no longer needed.
function exposePreparedReplacement(p,state,v,spare,filmMs){
  // The last reversible point. Past the deadline, or with a discontinuity not
  // yet revalidated, the staging is withdrawn rather than shown. After this
  // the deadline no longer applies: its timers are cleared, and any already
  // queued find the staging no longer reversible.
  if(state.deadline){
    if(!preparedDeadlineAllows(p,state)){
      if(preparedState(p)===state) expirePreparedReplacement(p,state,"clock discontinuity not revalidated before exposure");
      return false;
    }
    clearPreparedDeadline(state);
  }
  const predecessor=p.hls, retired=v;
  // The timer is only for a still-authoritative incumbent. Keep the paused
  // state for rollback, which explicitly restarts this pipeline if exposure
  // fails its first-frame proof.
  if(state.incumbentResumeTimer!=null){
    clearTimeout(state.incumbentResumeTimer);
    state.incumbentResumeTimer=null;
  }
  // Intent is sampled at the last reversible boundary. Preparation can take
  // seconds, during which the viewer may pause, mute, or change rate.
  const intent={
    wantsPlayback:p.wantsPlayback!==false,
    muted:!!retired.muted,
    volume:retired.volume,
    playbackRate:retired.playbackRate,
    defaultPlaybackRate:retired.defaultPlaybackRate
  };
  detachPreparedOverlapListeners(state);
  state.overlapPhase="exposed";
  state.predecessor={hls:predecessor,element:retired,sessionId:p.sessionId,
    probeUrl:p.probeUrl,offset:p.offset,vod:p.vod,rangePresentation:p.rangePresentation,wantsPlayback:p.wantsPlayback,
    method:p.method,copyHls:p.copyHls,autoHeight:p.autoHeight,encoder:p.encoder,
    qualityCandidateId:p.qualityCandidateId,deliveredRange:p.deliveredRange,
    deliveredDvProfile:p.deliveredDvProfile,deliveredHdr10Plus:p.deliveredHdr10Plus,
    qualityRange:p.mediaAttachment?.qualityRange,qualityHdr10Plus:p.mediaAttachment?.qualityHdr10Plus,
    nativeSubtitles:p.mediaAttachment?.nativeSubtitles,
    enhancement:p.enhancement||null,hdr10plus:p.hdr10plus||null,health:p.health,healthObservedAt:p.healthObservedAt,
    presentationAdvancedAt:p.presentationAdvancedAt,
    muted:intent.muted,volume:intent.volume,playbackRate:intent.playbackRate,
    defaultPlaybackRate:intent.defaultPlaybackRate};
  // Only source-owned observation fields are retained. This is not a second
  // player: current viewer intent, selection and ACK queue remain on p.
  const context={};
  for(const key of ["sessionId","offset","hls","started","waitAt","controlSeek",
    "_seekPreview","controlPositionHintSec","bookOffset","durMs","knownDur",
    "controlRenderOverride","controlObservationOverride"])
    context[key]=p[key];
  context.controlSeek=p.controlSeek?{...p.controlSeek}:null;
  context.mediaAttachment={nativePositionPending:!!p.mediaAttachment?.nativePositionPending};
  state.predecessor.controlObservation={element:retired,context};
  // Authoritative before visible, so anything that reads PLAYER.hls during the
  // swap reads the instance that owns the picture.
  const enhancesPicture=!!state.enhancementStatus&&state.enhancementIntent===(p.controlIntentGeneration||0);
  clearEffectiveProcessing(p,enhancesPicture);
  if(enhancesPicture&&p.enhancementStatus!==state.enhancementStatus)
    setPlayerEnhancementStatus(p,state.enhancementStatus);
  // The successor's own enhancement, as its StartResponse reported it (null
  // when the server sent none); the predecessor's is kept for a rollback. The
  // report cleared above still gates any `requires_effective_processing` claim.
  p.enhancement=state.enhancement||null;
  p.hls=state.hls;
  p.hdr10plus=state.hdr10plus||null;
  p.sessionId=state.sessionId;
  p.deliveredAudio=state.deliveredAudio||null;
  // Bound to this session and the track it was started for, as on a create.
  const deliveredTrack=p.audio&&p.audio[p.curAudio];
  p.deliveredAudioFor=p.deliveredAudio&&p.sessionId&&deliveredTrack&&Number.isSafeInteger(deliveredTrack.index)
    ?{session:p.sessionId,track:deliveredTrack.index}:null;
  // The committed offer is the server's word on what this session delivers.
  // Control answers owner_transition until the predecessor drains, so its
  // last response still describes the session that was replaced.
  p.deliveredSelection={sessionId:state.sessionId,selection:state.selection||null};
  // A prepared swap can retain the reporter attachment. Its new session
  // still owns a new media demand and runway history.
  if(p.abr){
    p.abr.qualityPressureTransfer=null;
    if(p.abr.candidateState){
      p.abr.candidateState.previousRunwayMs=null;
      p.abr.candidateState.mildSamples=0;
    }
  }
  p.probeUrl=state.playlistUrl;
  p.offset=state.mediaOriginMs/1000;
  p.vod=!!state.vod&&state.mediaOriginMs===0;
  p.rangePresentation=!p.vod;
  const candidate=(p.qualityCandidates||[]).find(row=>row.id===state.selection?.candidate_id);
  if(!candidate&&state.sharedContext&&state.selection?.height>0){
    p.method="transcode";
    p.copyHls=false;
    p.autoHeight=state.selection.height;
    p.qualityCandidateId=null;
    p.encoder=null;
  }
  if(candidate){
    p.qualityCandidateId=candidate.id;
    p.method=candidate.route==='encode'?'transcode':'remux';
    p.copyHls=candidate.route!=='encode';
    p.autoHeight=candidate.route==='encode'?candidate.target_height:null;
    p.encoder=null;
    p.deliveredRange=candidate.grade;
  }
  // The built successor's delivery overrides the candidate's PQ base grade.
  // This also applies when the predecessor's catalog lacks the new candidate.
  if(state.selection?.dynamic_range) p.deliveredRange=state.selection.dynamic_range;
  if(p.mediaAttachment){
    p.mediaAttachment.qualityRange=state.selection?.dynamic_range||null;
    p.mediaAttachment.qualityHdr10Plus=state.selection?.dynamic_range?state.deliveredHdr10Plus??null:null;
    // A prepared index does not promise a subtitle group. On a master, embedded tracks
    // keep their ordinals. A saved track can move between the two manifests,
    // so use its stable file-scoped WebVTT URL for the successor.
    const native=p.mediaAttachment.nativeSubtitles||(p.subs||[]).filter(track=>track.native===true);
    p.mediaAttachment.nativeSubtitles=state.playlistUrl.split(/[?#]/,1)[0].endsWith("/index.m3u8")
      ? [] : native.filter(track=>!track.downloaded_subtitle_id&&!track.track_id);
  }
  p.deliveredDvProfile=state.deliveredDvProfile??null;
  p.deliveredHdr10Plus=state.deliveredHdr10Plus??null;
  p.health=null;
  p.healthObservedAt=null;
  p.presentationAdvancedAt=null;
  p.prepared=null;
  // Still this player's business until its first frame settles: the watchdog
  // below has to be cancellable by a teardown, or it fires eight seconds after
  // the player is gone and files a `failed` against a staging nobody is
  // watching any more.
  p.preparedCommitting=state;
  markPreparedSettlement(p,state.actionId);
  // Apply audio and rate before exposure. In particular, a muted incumbent
  // must never leak one audible successor frame during the DOM swap.
  spare.muted=intent.muted;
  try{
    spare.volume=intent.volume;
    spare.defaultPlaybackRate=intent.defaultPlaybackRate;
    spare.playbackRate=intent.playbackRate;
  }catch(e){}
  spare.style.display="";
  // The prepared video already fills the player in its own compositor layer.
  // Put it above the incumbent without removing the old media layer from
  // layout: Gecko can defer the first visible successor frame when display:none
  // tears down that layer in the same turn as the reveal. Idle retirement will
  // remove the muted old element after the successor is advancing visibly.
  spare.style.pointerEvents="";
  spare.style.zIndex="3";
  spare.removeAttribute("aria-hidden");
  retired.style.pointerEvents="none";
  retired.muted=true;
  retired.setAttribute("aria-hidden","true");
  // The element the rest of the page addresses is `#video`. Swapping the ids
  // rather than moving nodes keeps every `getElementById("video")` correct
  // without touching the modal's structure — but only the lookups. Everything
  // bound to the old NODE has to move too, which is what `adoptPlaybackMediaElement`
  // is for. The retired element remains alive and hidden until a real successor
  // frame proves that rollback is no longer needed.
  retired.id="video-prepared";
  spare.id="video";
  adoptPlaybackMediaElement(p,spare);
  // Deliberately NOT a new media attachment. `startPlaybackControl` captured
  // the current one and refuses to capture a snapshot against any other, so
  // beginning one here would wedge the reporter — and the `committed` this
  // switch is about to earn would never reach an exchange.
  resetPlaybackTransportEvents(spare);
  p.wantsPlayback=intent.wantsPlayback;
  if(intent.wantsPlayback){
    // Native WebKit can pause on unmute without a new gesture. Its resume is
    // needed; the already-playing hls.js successor needs no second play call
    // at the compositor boundary, where reactivating its audio can delay the
    // first visible frame. The first-frame watchdog still owns rollback.
    if(!state.hls||spare.paused)
      try{ const resumed=spare.play(); if(resumed&&resumed.catch) resumed.catch(()=>{}); }catch(e){}
  }else{
    try{ spare.pause(); }catch(e){}
  }
  // The delivery badges and the info panel are painted from the session, and
  // the session just changed. Without this they describe the predecessor for
  // the rest of the film — on a handoff whose entire purpose was to change what
  // is being delivered.
  // M3. The swap has happened; record when, and which element is on each side
  // of it. Two assignments, no await, nothing read back by anything that
  // decides anything.
  notePreparedSwitchCommit(p,retired,spare);
  // Rebuilding the title/badge DOM is presentation work. The successor is
  // already authoritative for telemetry; paint the changed badges with the
  // bounded idle retirement instead of blocking its first visible frame.
  preparedFirstFrame(p,state,spare,unixMs=>{
    adoptPreparedHls(p,state,spare);
    notePreparedSwitchFirstFrame(p);
    state.state="committed";
    if(p.preparedCommitting===state) p.preparedCommitting=null;
    // The switch the viewer asked for happened. Nothing owes them a reopen,
    // and the rung they asked for is the one being delivered.
    if(p.directedChange&&p.directedChange.autoMove)
      p.directedChange.committedActionId=state.actionId;
    p.preparedControlPending={actionId:state.actionId,sessionId:state.sessionId,
      predecessorSessionId:state.predecessor?.sessionId||null,
      bootstrap:state.controlBootstrap,sharedContext:state.sharedContext,
      enhancementStatus:enhancesPicture?p.enhancementStatus:null,
      controlObservation:state.predecessor?.controlObservation};
    settleDirectedChange(p,p.directedChange,"committed",
      Math.round(performance.now()-((p.directedChange&&p.directedChange.tappedAt)||performance.now())));
    queuePlaybackControlAcknowledgement(p,state.actionId,"committed",
      {first_frame_unix_ms:unixMs,committed_media_origin_ms:state.offeredOriginMs});
    deferPreparedPredecessorRetirement(p,state,spare);
    reportPreparedSeamAfterWindow(p,state,"committed");
    const committedAtMs=performance.now();
    clientLog(Object.assign({level:"info",event:"prepared_replacement",detail:"committed",
      message:`switched to ${state.sessionId} at film ${Math.round(filmMs/1000)}s `+
        `commit_at_ms=${Math.round(committedAtMs)} `+
        `stage_elapsed_ms=${Math.round(committedAtMs-state.stageAtMs)} `+
        `proof_elapsed_ms=${state.overlapProofReadyAtMs==null?"none":Math.round(committedAtMs-state.overlapProofReadyAtMs)}`},
      playbackContext()));
  },()=>{
    // Switched, and nothing rendered. The honest answer is `failed`: the
    // server is owed a settlement either way, and reporting a commit that did
    // not happen would write it to a durable row and move the playback pointer
    // to a session showing the viewer nothing.
    state.state="failed";
    if(p.preparedCommitting===state) p.preparedCommitting=null;
    if(rollbackPreparedReplacement(p,state,spare)&&typeof declinePreparedEnhancement==="function")
      declinePreparedEnhancement(p,state,"first_frame_timeout");
    queuePlaybackControlAcknowledgement(p,state.actionId,"failed");
    reportPreparedSeamAfterWindow(p,state,"switched_without_a_frame");
    // Rolled back to the incumbent, which is the quality the viewer was
    // already watching -- so the change they asked for still has not happened
    // and still owes them its one reopen.
    fallBackDirectedChange(p,p.directedChange,"failed");
    clientLog(Object.assign({level:"error",event:"prepared_replacement",detail:"no_first_frame",
      message:`successor ${state.sessionId} rendered no frame before its frame deadline`},
      playbackContext()));
  });
  return true;
}
