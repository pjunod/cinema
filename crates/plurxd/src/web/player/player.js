"use strict";
// ---- player ---------------------------------------------------------------
// Three playback methods (server /decision picks one):
//  direct_play → native <video>, client-side seek/resume
//  remux       → progressive fMP4 from ffmpeg, server fast-seek for resume
//  transcode   → HLS via hls.js (ffmpeg tone-maps/re-encodes), offset resume
/**
 * The one playback object. `buildPlayer()` (decode-tiers.js) mints a new one
 * per title and every reopen mutates it in place; the idle literal below is
 * what the page holds before the first play and after a close. Fields that
 * literal does not carry are optional here, which with `strict` off only
 * means "may be absent"; a property this list does not name is a diagnostic
 * `scripts/web-types` reports (docs/clients/WEB-TYPE-CHECKING-AND-PLAYER-
 * DECOMPOSITION.md §3.4). Server documents are `any` on purpose: typing
 * them is a later ratchet, and a wrong type here is worse than none.
 * Times are film seconds unless the name says `Ms` or `At`; `At` is a
 * `performance.now()` or epoch millisecond reading as the comment says.
 * @typedef {Object} Player
 *
 * Identity and the decision
 * @property {number|string|null} fileId          the media file being played
 * @property {Object} [fileContext]             explicit B-relative file identity
 * @property {string} [title]
 * @property {any} [sharedPlan]            current shared playback limits and measured fit
 * @property {any} [meta]                  the item card's metadata (book parts, poster, episode facts)
 * @property {string} [method]             direct_play | remux | transcode — mutates as the session moves
 * @property {string} [decidedMethod]      the DECISION's method; never mutated (sessionHeight)
 * @property {WeakMap<object, any>} [sessionAudioClaims] audio negotiated per pending create response
 * @property {WeakMap<object, any>} [sessionAudioTransports] the HLS engine each pending create's audio claim names
 * @property {string|null} [audioClaimTransport] the HLS engine the installed audio claim names
 * @property {string} [heightRenderFailedFile] the file_base of the file whose 7.1.4 render failed, so its creates claim no heights
 * @property {any} [capsSnapshot]          the capability document the decision was asked with
 * @property {{inFlight:boolean,refused:string|null}} [audioRoute] output-route reopen state: one in flight, the last refused (session|claim)
 * @property {boolean} [requiresHls]       the delivery can only be served as HLS
 * @property {{index:number,track:number,hls:any}|null} [requestedAudio] a pending in-place soundtrack switch, until hls.js confirms it
 * @property {any} [decodeRetest]          a learned decode limit this open is re-testing
 * @property {any} [learnedLimit]          the learned decode-limit view the decision was rerouted by
 * @property {string[]} [reasons]          the decision's reasons, for the stats panel
 * @property {number} [declared]           the container's declared audio offset, ms
 * @property {boolean} [transcodeAudio]
 * @property {boolean} [preserveDolbyVision]
 * @property {boolean} [retainOutputOff]  this playback opted out of keeping a reusable copy
 * @property {boolean} [burnKeepsHdr10]    a subtitle burned into this HDR10 encode keeps HDR10
 * @property {boolean} [requestHdr10]      what `/decision` asked the session to preserve; survives reopens
 * @property {string|null} deliveredRange  the grade on the wire (decision, then each session's report)
 * @property {string|null} [sourceVideoRange] the server's range for the unchanged source video; null after a transcode decision
 * @property {string|null} [sourceVideoHdr10Plus] that same answer's `delivered_hdr10plus`, the HDR10+ attribute of `sourceVideoRange`
 * @property {number|null} deliveredDvProfile
 * @property {string|null} deliveredHdr10Plus `delivered_hdr10plus` as the server sent it (copied · carried · generated · not_carried); the badge validates it
 * @property {any} [effectiveProcessing] the accepted current-generation DV processing report behind HDR10-E, or null
 * @property {any} [processingSkip] the current-generation optional-upgrade refusal shown as the FEL/RPU skip reason, or null
 * @property {any} [enhancementStatus] the current-generation pending-upgrade stage behind the one enhancement chip, or null
 * @property {number|null} [enhancementStatusIntent] intent that owns the enhancement chip
 * @property {{active:string[],details:{badge:string,active:boolean,text:string}[],requires_effective_processing:boolean,dv_metadata:object|null}|null} [enhancement] this session's server-computed DV enhancement (FEL / RPU / DYN), or null
 * @property {{delivered:{carried:boolean,text:string},for_display:{carried:boolean,text:string}}|null} [hdr10plus] this session's server-written HDR10+ metadata row, or null for any other title
 * @property {boolean} [copyHls]           the HLS session copies the video stream
 * @property {boolean} [vod]               the session answered with a VOD (fixed) playlist
 * @property {boolean} [rangePresentation] the session presents a bounded range of a growing title, so its playlist end is not the title end
 * @property {string|null} [encoder]       the session's encoder, once one reports
 *
 * Position and duration
 * @property {number} offset               film position of media-time zero, seconds
 * @property {number} knownDur             duration the item card knew, ms
 * @property {number} durMs                best known duration, ms
 * @property {number} bookOffset           audiobook: this part's offset in the book, ms
 * @property {number} bookDuration         audiobook: whole-book duration, ms
 * @property {any[]|null} bookParts        audiobook: the parts, in order
 * @property {number|null} [endedAt]       position of the last `ended` event
 * @property {number} [endedTries]         consecutive `ended` events at the same position
 * @property {number|null} [stallFrom]     position the current stall started at
 *
 * Tracks and subtitles
 * @property {any[]} [audio]               the decision's audio tracks; `default` marks the effective one
 * @property {any[]} [subs]                the decision's subtitle tracks
 * @property {number} [curAudio]           index into `audio`
 * @property {string|null} [selectedAudioRendition] the stable HLS ID confirmed for the current attachment
 * @property {number} [curSub]             index into `subs`, -1 for none
 * @property {number|null} [burnedSub]     the subtitle burned into the picture, if any
 * @property {any} [preplay]               this playback's pre-play track choice, carried across reopens
 * @property {number} [aoffset]            the viewer's audio offset for this session, ms
 * @property {{kind:"off"}|{kind:"source",index:number}|{kind:"translation",asset_id:string}} [captionIntent] explicit caption owner, independent of numeric source tracks
 * @property {number} [captionIntentSerial] fences every source and translation caption selection
 * @property {any} [_subOff]               the subtitle-offset control's state
 * @property {number} [_subtitleUnavailableIntent] caption failure notice's selection/seek intent
 * @property {number} [_subtitleUnavailableIndex] caption failure notice's track ordinal
 * @property {any} [_subtitleSidecarRequest] current cached-caption read with source/session/owner fences
 * @property {number} [_subtitleSidecarSerial] orders cached-caption completions
 * @property {number} [subtitleReadinessIntent] latest caption readiness observation's intent
 * @property {string|null} [subtitleReadinessRevision] latest observed caption publication
 *
 * Markers (intro / credits)
 * @property {any[]} markers
 * @property {boolean} autoskip
 * @property {Set<any>} [_markerOffers]    markers already offered this playback
 * @property {number} [_lastMarkerSkipEndMs]
 *
 * Source and URLs
 * @property {any} source                  the decision's source facts (duration, container, streams)
 * @property {string|null} [probeUrl]      the URL the current attach is reading
 * @property {string|null} [directUrl]     the direct-play URL
 * @property {{session_id:string,attachment:{current:()=>boolean},timeline:boolean}|null} [sharedDirect] the Shared direct B session the current attachment reads
 * @property {string} [segSrc]             the HLS playlist the segment table was read from
 * @property {number[]|null} [segTimes]    HLS segment start times, film seconds
 * @property {number|null} [_segIdx]       segment the stats panel last located
 * @property {any} [segBytes]              per-segment byte sizes, for the stats panel
 *
 * The session
 * @property {string|null} [sessionId]
 * @property {Object|null} [deliveredAudio] the server's delivered_audio for the current session
 * @property {{session:string,track:number}|null} [deliveredAudioFor] the session and audio track deliveredAudio was started for
 * @property {{sessionId:string}|null} [pausedRetirement] the rolling session the pause grace retired; Play reopens
 * @property {string|null} [streamId]
 * @property {any} [health]                the session's last health report
 * @property {number} [healthObservedAt]   performance.now() the health report arrived
 * @property {() => boolean} [healthPollFailed]   whether the failed poll still belongs to this attachment
 * @property {Map<string,boolean>} [cachedTranscodeSessions] per session: its first status sample was already complete
 * @property {any} [decisionSentStream]     the play decision's sent_stream (direct play)
 * @property { {value:string,session?:string|null,stream?:string|null,attachment:any} } [_lastEncodeSpeed]    the last encode speed sample, kept as the final one
 * @property {string|null} [attemptId]     `a<n>`, one per open attempt (stats and telemetry)
 * @property {string|null} [attemptReason] cold-start | resume | seek | quality | …
 * @property {number} [attemptAt]          performance.now() at the attempt
 * @property {{id:string}|null} [diagnosticAttempt] the attempt's diagnostic owner until media attaches
 * @property {any} [openToken]             the open attempt's token (PLAY_OPEN_GATE)
 * @property {{began:number,current:function():boolean,owner:any,promise:Promise<any>,page:any}|null} [nextEpisodePreparation] bounded read-only successor metadata
 * @property {any} [pendingOpenAttempt]    the open attempt this player was minted for, until it settles
 * @property {any} [retiringOpenAttempt]   an open attempt being retired by a reopen
 * @property {Player|null} [mediaPredecessor] the outgoing player kept until preparation succeeds
 * @property {boolean} [internalMediaReset] the next media reset is ours, not a fault
 * @property {any} [mediaAttachment]       the current media attachment token
 * @property {any} [retainedCaptionAttachment] incumbent decoder retained during a full replacement open or its refusal
 * @property {number} [frameDropAuthGeneration] authentication generation that owns frame-drop observations
 * @property {{count:number,last:number}} [frameDropBudget] current attachment's incident count and cooldown time
 * @property {{sessionId:string|null,attachment:any,reason:string|null,message?:string}|null} [sessionTerminal] definitive terminal fact bound to the current attachment
 * @property {{key:string,sinceMs:number,lastMs:number}|null} [recoveryHealth] contiguous healthy recovery evidence
 * @property {any} [playPermissionDenied] browser permission refusal retained until a new attachment
 * @property {any} [transportCommand] original transport command awaiting an actual element transition
 * @property {number} [_transportCommandSequence] causal command ordinal within this attempt
 * @property {{attachment:any,banner:HTMLElement,channels:Map<string,number>}|null} [sharedRecovery] active reconnects
 * @property {any} [terminalStop]          the stop that ended this player, once one did
 * @property {boolean} [samplingStopped]
 * @property {number} [_mediaAttachmentOrdinal] the last attachment token's id (beginPlaybackMediaAttachment)
 *
 * Progress reporting (reportProgress)
 * @property {any} [timelineAttachment]    the attachment that reached a timeline; a zero position posts only from it
 * @property {number|null} [lastBeatMs]    position the last progress beat posted, ms; null after a failed post
 * @property {number|null} [lastBeatAt]    performance.now() of that beat
 * @property {any} [lastBeatAttachment]    the attachment that beat was posted from
 *
 * hls.js
 * @property {any} hls                     the Hls instance (typed `any` via types/globals.d.ts)
 * @property {any} [hlsStartup]            the startup episode of the current attach (attachHls)
 * @property {boolean} [nativeMuxedStartupRetried] this playback has attempted its one muxed startup retry
 * @property {number} [hlsRetryUsed]       the one automatic hls.js retry, 0 or 1
 * @property {boolean} [triedFallback]     the remux → transcode fallback was already taken
 * @property {any} [bufTarget]             hls.js buffer targets (bufferTargets(): fwd, back, budget)
 * @property {number} [bufSegSecs]         segment duration the buffer target was sized for
 * @property {number} [_levelAt]           performance.now() of the last LEVEL_LOADED
 * @property {boolean} [_levelLive]        the last loaded level was a live playlist
 * @property {any} [_hlsEvt]               per-event-name hls.js counters for the stats panel
 * @property {any} [marks]                 per-kind performance.now() marks (frag, …) for the stats panel
 * @property {number} [_segFetch]          performance.now() of the last segment fetch
 * @property {number} [_chaseAt]           performance.now() of the last live-edge chase
 *
 * Stats panel
 * @property {number|null} [_fpsVal]       smoothed measured frame rate
 * @property {{total:number,at:number}} [_statsFrames] the frame count and time the rate was last measured from
 *
 * Quality ladder and adaptive bitrate
 * @property {any[]} [ladder]              the quality rungs on offer
 * @property {any[]|null} [qualityCandidates] source- and decoder-specific server catalog; null uses legacy rungs
 * @property {{generation:string,control_epoch:number,schedule_url:string,family_url:string,family:any,primary_candidate_id:string,selection:any}|null} [continuousQualityBootstrap] attachment-owned continuous family enrollment
 * @property {any[]|null} [measuredCandidateOutputs] bounded HTTP-only full-output cost provenance
 * @property {string|null} [qualityCandidateId] the server-confirmed active route
 * @property {any} [continuousQuality] the reservation-bound continuous attachment
 * @property {any} [qualityRetainedSelection] the retained incumbent selection while a requested change waits
 * @property {Map<string,any>} [continuousQualityStarts] in-flight continuous family starts, keyed by attempt
 * @property {string} [continuousQualityObservation] the newest continuous adapter fault, for diagnostics
 * @property {string} [continuousQualityObservationStack] that fault's bounded stack, for diagnostics
 * @property {Array<{at_ms:number,message:string}>} [continuousQualityObservations] bounded continuous fault history
 * @property {{candidate_id:string,width:number,height:number,film_tick:number,timescale:number}|null} [continuousQualityPresented] the continuous rendition last seen on screen
 * @property {{key:string,supported:boolean,response:any}|null} [qualityControlSupport] the owner's quality-control feature answer
 * @property {{key:string,promise:Promise<any>}|null} [qualityControlDiscovery] the in-flight quality-control feature discovery
 * @property {{change:any,selection:any}|null} [qualityNegotiatingSelection] the incumbent selection reported while a change negotiates
 * @property {string|null} [qualityProtocol] protocol negotiated with the actual session owner
 * @property {number|null} [priorKbps]     the bandwidth estimate carried from the last playback
 * @property {number|null} [autoHeight]    the rung Auto started or settled on
 * @property {number|null} [autoRequestedHeight] the rung Auto last asked the server for
 * @property {number|null} [bandwidthSeedBps] a replacement's inherited bandwidth estimate
 * @property {any} [abr]                   the adaptive controller's per-playback state
 * @property {any} [pendingMediaChange]    a quality or track change waiting for its session
 * @property {string|null} [inFlightChangeKey] the change whose session is in flight
 * @property {any} [bufferLimits]
 *
 * Start, stalls and recovery
 * @property {boolean} started             the first frame has been presented
 * @property {number} [playStartedAt]      performance.now() of the click
 * @property {number|null} [ttffMs]        time to first frame
 * @property {number} [stalls]
 * @property {any} [stallsByKind]          {supply, decode, …} counts
 * @property {number} [stallRecoveries]
 * @property {any} [recoveringStall]       the stall-recovery snapshot in progress
 * @property {any} [stallPrompt]
 * @property {any} [hitches]               {back, …} small-stall counters
 * @property {number} [hitchArmedAt]       performance.now() the hitch detector armed
 * @property {number} [_hitchReported]     hitches already reported
 * @property {any} [rescuedNote]           why a stall rescue changed the stream (stats panel)
 * @property {string} [surfaceTranscodeReason] why the surface moved this playback to a transcode
 * @property {any} [decodeInfo]            Nullable MediaCapabilities predictions, fenced to attached representation
 * @property {any} [decodeProbeOwner]      HLS instance and attachment supplying diagnostic media events
 * @property {number} [decodeProbeGeneration] Latest asynchronous diagnostic request
 * @property {any} [decodeProbePending]    Pending request attachment, representation key and generation
 * @property {number} [mediaRecoveries]    media-error recoveries this playback
 * @property {number|null} [mediaRecoveredAtMs]
 * @property {boolean} [refusedOriginal]   the browser refused the original stream
 * @property {boolean} [decodeRescued]     a decode-limit rescue already fired
 * @property {boolean} [autoFallbackInFlight] the one automatic session-open claim (claimAutoFallback)
 * @property {number|null} [waitAt]       performance.now() the current wait began
 * @property {number|null} [waitStartedRunway] buffer runway when that wait began, seconds
 * @property {boolean} [waitReported]
 * @property {number|null} [waitReportedMs]
 * @property {string|null} [waitReportedDetail]
 * @property {number|null} [waitNudgedAt]  the wait began-time a nudge was already spent on
 * @property {any} [surfaceState]          the presenter's shared state (PLAYBACK_SURFACE)
 * @property {any} [qualityChrome]         last presented dimensions and transient quality notice
 * @property {any} [progressWatch]         the presentation-progress watch ({key, clock, frames, at, startedAt, fired})
 * @property {number|null} [presentationAdvancedAt] performance.now() the presented position last advanced
 * @property {{attachment:any,element:HTMLMediaElement}|null} [transportPresentation] actual presentation proof for the current attachment and element
 * @property {{attachment:any,element:HTMLMediaElement,intentGeneration:number,source:string|null,nativeExecution?:number,record:any,settled?:boolean,cancelledReason?:string,previous?:any}|null} [transportPlayInvocation] latest owned play invocation
 * @property {{attachment:any,since:number,done:boolean}|null} [startupEvidence] frame-driven first presentation sample owed to the current attachment
 * @property {number} [stallDeferrals]     times the current wait deferred to the server's verdict
 * @property {number|null} [stallDeferralsAt] the wait began-time those deferrals count against
 *
 * Playback control (the reporter and intent)
 * @property {boolean} [wantsPlayback]     the viewer's intent, not the element's `paused`
 * @property {any} [controlSeek]           the control-plane seek in flight
 * @property {number} [controlSeekSequence]
 * @property {number} [controlIntentGeneration]
 * @property {number} [controlSequenceFloor]
 * @property {number} [controlPresentedFrames] attachment-owned frame callback receipts, independent of timestamp validity
 * @property {boolean} [controlHasFrameCallbacks]
 * @property {any} [controlFrameCancel]    cancels the frame-callback loop
 * @property {()=>void} [controlFrameRearm] renews observation for the current attachment
 * @property {any} [controlFrameObservation] native observation-channel diagnosis; never frame proof
 * @property {any} [controlReporter]       the PlaybackControl reporter for this player
 * @property {any[]} [controlWaiters]      callers waiting for the reporter's next exchange
 * @property {number} [controlPresentationEpoch]
 * @property {any} [controlLastPreparation] the last delivery.preparation the server reported
 * @property {any} [controlRenderOverride] a prepared switch's render override, until committed
 * @property {any} [controlObservationOverride] a prepared switch's observation override, until committed
 * @property {any} [directedChange]        the directed quality/track change in flight
 * @property {any} [controlOwner]          the owner the reporter was started for (flushPreparedSettlement)
 * @property {any} [controlLastRequest]    the reporter's last request, for the Developer card
 * @property {any} [controlLastResponse]   the server's last answer
 * @property {{sessionId:string|null,selection:any}|null} [deliveredSelection] the effective selection the server last said a session delivers: its create response, its control answer, or the prepared offer it committed
 * @property {number|null} [controlLastExchangeAt] Date.now() of that answer
 * @property {{at:number,message:string}|null} [controlLastError] the last refused exchange, until one succeeds
 * @property {number|null} [controlLastFailureLogAt] Date.now() the last refusal was logged (one per minute)
 * @property {any} [controlVerdict]        an armed terminal action from the server, until its lease lapses
 * @property {number|null} [controlVerdictExpiresAt] performance.now() the armed verdict lapses
 * @property {any[]} [controlAcknowledgements] prepared-action acknowledgements queued for the next exchange
 * @property {number|null} [controlPositionHintSec] film position reports claim until frames flow
 * @property {boolean} [subtitleReadinessReady] the last subtitle readiness seen (one retry per transition)
 *
 * Prepared replacement (a staged successor for a quality or track change)
 * @property {any} [prepared]              the successor being prepared, until it settles
 * @property {any} [preparedCommitting]    the prepared successor being committed
 * @property {any} [preparedRetiring]      a proven switch's hidden predecessor awaiting idle teardown
 * @property {any} [preparedControlPending] the committed successor awaiting its control acknowledgement
 * @property {any[]} [preparedSettled]     action ids already settled, so a late commit is refused
 * @property {any} [switchCommit]          the last prepared switch's commit timing
 * @property {any[]} [switchFrames]        frame samples taken around a prepared switch
 *
 * Library channels
 * @property {any} [libraryChannel]        the channel this playback follows, if any
 * @property {boolean} [libraryChannelReplacing]
 *
 * Timers (DOM timer ids)
 * @property {number|null} timer           the 5 s sampling / progress tick
 * @property {number|null} [autoTimer]     the 1 s Auto quality decision tick
 * @property {number|null} idleTimer       control auto-hide
 * @property {number|null} [stallTimer]
 * @property {number|null} waitTimer
 * @property {number|null} [progressTimer]
 *
 * Chrome, seek bar and menus
 * @property {number|null} _seekPreview    seek-bar hover position, seconds
 * @property {number|null} _seekPending    keyboard seek target, seconds
 * @property {boolean} [_seekDragging]
 * @property {number} [_streamProbeOrdinal] sequence of same-attachment diagnostic probes
 * @property {number} [_seekToken]         generation of the latest seek
 * @property {string} _lastFocusedControl  the control focus returns to
 * @property {any} _opener                 the element that opened the player
 * @property {any} _openerClick
 * @property {any} [_menuOpener]
 * @property {boolean} [_menuDismissedByPointer]
 * @property {any} [_statsOpener]
 */
/** @type {Player} */
let PLAYER={fileId:null,timer:null,offset:0,hls:null,knownDur:0,durMs:0,markers:[],source:null,started:false,idleTimer:null,autoskip:false,deliveredRange:null,deliveredDvProfile:null,deliveredHdr10Plus:null,waitTimer:null,bookOffset:0,bookDuration:0,bookParts:null,_seekPreview:null,_seekPending:null,_lastFocusedControl:"pbplay",_opener:null,_openerClick:null};
let PENDING_LIBRARY_CHANNEL_PLAYBACK=null;
let LIBRARY_CHANNEL_RETURN=null;
let PLAYER_WIRED=false;
// Native HLS (`video.src = playlist.m3u8`) is for real Safari ONLY — it's what
// makes AirPlay work (an MSE stream can't be flung to an Apple TV). The trap:
// modern Chrome answers "maybe" to canPlayType('application/vnd.apple.mpegurl')
// because it grew a half-working built-in HLS player — which downloads the
// playlist and first segment and then silently never plays (the gray-screen
// bug). So the gate is the WebKit AirPlay API, which only Safari has, never
// canPlayType alone. Everyone else gets hls.js (MSE), which is the tested path.
function useNativeHls(video){
  return PlaybackPolicy.nativeHlsAvailable({
    canPlayNativeHls:!!video.canPlayType('application/vnd.apple.mpegurl'),
    hasWebKitPlaybackTarget:window.WebKitPlaybackTargetAvailabilityEvent !== undefined,
    hlsJsSupported:!!(window.Hls && Hls.isSupported())
  });
}
// Which HLS transport to actually use. hls.js (MSE) plays inline so OUR controls
// + scrubber sit on top (the Chrome experience); Safari's native HLS instead
// hands the stream to its own player — "Live Broadcast", no scrubber, and our
// overlay is gone. So on Safari prefer hls.js and reserve native HLS for the one
// case that needs it: HEVC, which Safari won't decode through MSE. Trade-off:
// AirPlay of a *stream* needs native HLS (MSE can't be flung to an Apple TV), so
// AirPlaying a transcode/remux from Safari is sacrificed — direct-play files
// (played from a plain video.src) still AirPlay.
function streamIsHevc(selection=null){
  if(selection?.codec==='server_selected'){
    // The encoder contract delivers HDR10 as HEVC Main10 and processed
    // Dolby Vision as HEVC Profile 8.1. Use the built successor's grade.
    return selection.dynamic_range==='hdr10'||selection.dynamic_range==='dolby_vision';
  }
  if(selection?.codec==='source'||(PLAYER?.method!=='transcode'&&PLAYER?.copyHls)){
    const c=((PLAYER.source&&PLAYER.source.video_codec)||"").toLowerCase();
    return c==='hevc'||c==='h265'||c==='hevc10';
  }
  return false;
}
function hlsJsSupported(){
  return !!(window.Hls && Hls.isSupported());
}
function preferNativeHls(video,selection=null){
  return PlaybackPolicy.hlsTransport({
    nativeHls:useNativeHls(video), hevcCopy:streamIsHevc(selection),
    hlsJsSupported:hlsJsSupported()
  })==='native';
}
// The transport this session will actually be attached with, named at create
// so the server knows how this client tears the stream down.
//
// It is the same `PlaybackPolicy.hlsTransport` decision `preferNativeHls`
// makes at attach, given the same inputs — a guess from the user agent would
// be worth nothing, and a disagreement between the two would leave a session
// eligible for a short retired promise that its real teardown does not earn.
// `hevcCopy` has to be passed in because `streamIsHevc` reads `PLAYER.copyHls`,
// which a first copy open has not set yet.
//
// Returns null when the answer cannot be decided here. An absent field is the
// conservative class on the server, which is the right answer for "unknown".
function plannedHlsTransport(hevcCopy){
  try{
    const video=document.getElementById("video");
    if(!video) return null;
    return PlaybackPolicy.hlsTransport({
      nativeHls:useNativeHls(video), hevcCopy:!!hevcCopy,
      hlsJsSupported:hlsJsSupported()
    })==='native'?"native":"hlsjs";
  }catch(e){ return null; }
}
// The last refusal the server explained.
//
// hls.js consumes the HTTP response and hands its ERROR event only the status
// line (verified in the vendored build: `response:{url,data:void 0,code:
// o.status,text:o.statusText}`), so the `{code, message}` body naming the
// actual cause never reaches the error handler. Catching it at the transport
// is the only place it exists.
//
// Two guards against this file's documented stale-reason trap (PLAYBACK.md,
// "The error fallback"): it is cleared whenever a stream is attached, and it
// is stamped, so a segment refused at minute two cannot be produced as the
// confident explanation for a fatal error at minute forty.
let STREAM_FAILURE=null;
function clearStreamFailure(){ STREAM_FAILURE=null; }
function boundStreamFailureBody(body){
  if(typeof body!=="string") return null;
  return body.length<=PlaybackPolicy.STREAM_FAILURE_BODY_MAX_CHARS?body:null;
}
function decodeStreamFailureBytes(value){
  try{
    let bytes=null;
    if(value instanceof ArrayBuffer) bytes=new Uint8Array(value);
    else if(ArrayBuffer.isView(value)) bytes=new Uint8Array(value.buffer,value.byteOffset,value.byteLength);
    if(!bytes||bytes.byteLength>PlaybackPolicy.STREAM_FAILURE_BODY_MAX_CHARS) return null;
    return boundStreamFailureBody(new TextDecoder("utf-8",{fatal:false}).decode(bytes));
  }catch(e){ return null; }
}
// Media requests use ArrayBuffer responses, while manifest requests normally
// use text. Read only the property allowed by the declared response type:
// Safari throws InvalidStateError when responseText is touched on binary XHR.
// Blob is the one asynchronous case and is bounded before decoding.
function streamFailureResponseBodyNow(xhr){
  if(!xhr) return null;
  const type=String(xhr.responseType||"").toLowerCase();
  try{
    if(type===""||type==="text") return boundStreamFailureBody(xhr.responseText);
    if(type==="json"){
      if(typeof xhr.response==="string") return boundStreamFailureBody(xhr.response);
      const source=xhr.response;
      if(!source||typeof source!=="object") return null;
      const selected={};
      for(const key of ["code","message","error","film_position_ms","retry_after_ms"]){
        if(Object.prototype.hasOwnProperty.call(source,key)) selected[key]=source[key];
      }
      return boundStreamFailureBody(JSON.stringify(selected));
    }
    if(type==="arraybuffer") return decodeStreamFailureBytes(xhr.response);
  }catch(e){}
  return null;
}
async function streamFailureResponseBody(xhr){
  const immediate=streamFailureResponseBodyNow(xhr);
  if(immediate!=null) return immediate;
  if(!xhr||String(xhr.responseType||"").toLowerCase()!=="blob") return null;
  try{
    const blob=xhr.response;
    if(!blob||blob.size>PlaybackPolicy.STREAM_FAILURE_BODY_MAX_CHARS
      ||typeof blob.arrayBuffer!=="function") return null;
    return decodeStreamFailureBytes(await blob.arrayBuffer());
  }catch(e){ return null; }
}
async function observeStreamFailureResponse(xhr,evidence,current){
  const body=await streamFailureResponseBody(xhr);
  if(typeof current==="function"&&!current()) return null;
  return noteStreamFailure(Number(xhr&&xhr.status)||0,body,evidence);
}
function noteStreamFailure(status, body, evidence){
  const parsed=PlaybackPolicy.parseStreamFailure({status:status, body:body});
  if(!parsed) return null;
  const owned=evidence||{};
  const previous=STREAM_FAILURE;
  // A completion from an older manifest request cannot replace a newer
  // diagnosis. The attachment identity is checked by the caller; the ordinal
  // orders requests within that attachment.
  if(previous&&owned.attachment&&previous.attachment===owned.attachment
    &&previous.resource===owned.resource
    &&previous.request_ordinal!=null&&owned.request_ordinal!=null
    &&Number(previous.request_ordinal||0)>Number(owned.request_ordinal||0)) return previous;
  // Retirement is an attachment fact, not a retryable probe opinion. Later
  // generic refusals cannot rename its cause while the same session is bound.
  if(previous&&previous.code==='serving_fenced'&&previous.attachment
    &&previous.attachment===owned.attachment) return previous;
  Object.assign(parsed,{at:Date.now()},owned);
  if(parsed.code==='serving_fenced'&&owned.attachment&&typeof PLAYER!=='undefined'
    &&PLAYER&&PLAYER.mediaAttachment===owned.attachment){
    PLAYER.sessionTerminal={sessionId:PLAYER.sessionId,attachment:owned.attachment,
      reason:'serving_fenced',message:parsed.message};
  }
  STREAM_FAILURE=parsed;
  return parsed;
}
// A successful reload belongs to one hls.js instance. Only that instance may
// clear its retryable playlist refusal: a late success event from a destroyed
// predecessor must not erase the current stream's explanation, and a level
// reload is not evidence that some terminal segment refusal recovered.
function clearStreamFailureFor(hls){
  const retryable=STREAM_FAILURE &&
    PlaybackPolicy.hlsStartupResponseAction(STREAM_FAILURE)==="retry";
  if(retryable && PLAYER && PLAYER.hls===hls
    &&(!STREAM_FAILURE.attachment||STREAM_FAILURE.attachment===PLAYER.mediaAttachment))
    clearStreamFailure();
}
function currentStreamFailureOverlay(){
  const terminal=PLAYER&&PLAYER.sessionTerminal;
  if(terminal&&terminal.attachment===PLAYER.mediaAttachment
    &&terminal.sessionId===PLAYER.sessionId
    &&['serving_fenced','authority_fenced'].includes(terminal.reason)) return {
      title:'The server retired this stream.',
      detail:terminal.message||'Playback authority was lost. Your place is saved; reopen the stream to continue.',
      retryable:false};
  if(STREAM_FAILURE&&STREAM_FAILURE.attachment&&PLAYER
    &&STREAM_FAILURE.attachment!==PLAYER.mediaAttachment) return null;
  return PlaybackPolicy.streamFailureOverlay(STREAM_FAILURE,Date.now());
}
// Session creation fails before `attachHls`, so the preserved typed refusal is
// classified here. Returning false lets callers keep their generic handling for
// an unstructured network/server error; true means a fault carrying the
// server's own sentence has been raised and the caller has nothing to add.
//
// `context` is the caller's, because only the caller knows whether a
// predecessor still has the picture — which is the difference between a failed
// start and a refused change (contract §3.3 rows 4-10).
function showSessionOpenFailure(error,context){
  const failure=error&&error.streamFailure;
  if(!failure) return false;
  failure.at=Date.now();
  STREAM_FAILURE=failure;
  const explained=currentStreamFailureOverlay();
  if(!explained) return false;
  const where=context||playbackSurfaceContext(PLAYER);
  // A refusal no row claims is still a refusal the server explained, and the
  // sentence is the whole reason this function exists. It falls to the row its
  // context makes true — the owner having nothing left, or a change that was
  // refused — rather than back to the caller's generic "could not prepare".
  const source=PlaybackPolicy.classifyStreamFailure({
    status:failure.status,code:failure.code,context:where})
    ||(where==="change"?"change_failed":"owner_stopped");
  if(PLAYER) clientLog(Object.assign({level:"error",event:"stream_refused",
    detail:failure.code||String(failure.status), message:explained.detail},
    playbackContext()));
  // The owner's decision, taken here rather than by the table: a refusal the
  // table answers with a blocking class is the server saying this attempt is
  // over, so there is nothing left to try and the player stops before the
  // surface goes over it (§3.2, §3.4). Ruled 2026-09-13: row 3 (401/403) wins
  // in every context, a pending change included — a stream nobody is
  // authorised for is not a stream the predecessor's playback can outlive.
  const spent=playbackSurfaceSourceIsBlocking(source,where);
  if(spent) stopPlayerForExhaustion();
  raisePlaybackSurface(source,{context:where,player_stopped:spent,
    title:explained.title,detail:explained.detail,
    intent:where==="change"&&!spent?playbackSurfaceIntent(PLAYER):null,
    position_ms:failure.position_ms==null?null:failure.position_ms});
  toast(explained.retryable?"Still starting…":"Playback failed");
  return true;
}
function vodClientContract(){
  // P3 measured this exact vendored hls.js policy. Keep the fragment request's
  // first-byte timer and the server declaration in one place: the server must
  // answer two seconds before hls.js aborts, leaving room for the typed 503 to
  // reach the retry controller. Seven error retries extend the measured
  // 1/2/4/8/8… ladder past the producer's 30-second materialization watchdog.
  const firstByteMs=10000;
  const serverMarginMs=2000;
  return {
    session:{
      presentation:"vod",
      block_budget_secs:(firstByteMs-serverMarginMs)/1000
    },
    fragLoadPolicy:{default:{
      maxTimeToFirstByteMs:firstByteMs,
      maxLoadTimeMs:120000,
      timeoutRetry:{maxNumRetry:4,retryDelayMs:0,maxRetryDelayMs:0},
      errorRetry:{maxNumRetry:7,retryDelayMs:1000,maxRetryDelayMs:8000}
    }}
  };
}
function playbackAttemptTerminallyStopped(player,attachment){
  const stopped=player&&player.terminalStop;
  return !!(stopped&&stopped.attachment===(attachment||player.mediaAttachment));
}
function hlsStartupCurrent(player,episode){
  return !!(player&&episode&&PLAYER===player&&player.hlsStartup===episode
    &&(episode.transport==='native'?player.hls==null:player.hls===episode.hls)
    &&episode.attachment.current()
    &&!playbackAttemptTerminallyStopped(player,
      episode.mediaAttachment||player.mediaAttachment));
}
function hlsStartupIncomplete(player){
  const episode=player&&player.hlsStartup;
  return !!(episode&&!['presenting','cancelled','observation_unavailable'].includes(episode.state));
}
function hlsStartupManifestRequest(context){
  return !!(context&&(context.type==='manifest'||/\.m3u8(?:\?|$)/i.test(String(context.url||''))));
}
function abortHlsStartupLoaders(episode,detachMetadata=false){
  if(!episode) return;
  for(const loader of [...episode.loaders]){
    try{loader.abort()}catch(e){}
    try{loader.destroy()}catch(e){}
  }
  episode.loaders.clear();
  if(detachMetadata&&episode.native?.metadataListener){
    episode.native.video.removeEventListener('loadedmetadata',episode.native.metadataListener);
    episode.native.metadataListener=null;
  }
  if(detachMetadata&&episode.native?.audioListener){
    episode.native.audioList?.removeEventListener('change',episode.native.audioListener);
    episode.native.audioList?.removeEventListener('addtrack',episode.native.audioListener);
    episode.native.audioListener=null;
    episode.native.audioList=null;
  }
}
function cancelHlsStartup(player,reason){
  const episode=player&&player.hlsStartup;
  if(!episode||episode.state==='cancelled') return;
  if(episode.state==='presenting'){
    episode.establishedSuspension=null;
    abortHlsStartupLoaders(episode,true);
    return;
  }
  clearTimeout(episode.native?.deadlineTimer);
  episode.pausedSeek?.pending.pausedStartupCleanup?.();
  episode.state='cancelled'; episode.cancelledReason=reason||'cancelled';
  clearTimeout(episode.retry.timer); episode.retry.timer=null;
  abortHlsStartupLoaders(episode,true);
}
function completeHlsStartup(player){
  const episode=player&&player.hlsStartup;
  if(!episode||!hlsStartupCurrent(player,episode)||!['active','observation_unavailable'].includes(episode.state)
    ||player.controlSeek?.executed) return false;
  episode.state='presenting';
  clearTimeout(episode.native?.deadlineTimer);
  if(episode.pausedSeek?.positioned){
    clearTimeout(episode.pausedSeek.timer); episode.pausedSeek=null;
  }
  clearTimeout(episode.retry.timer); episode.retry.timer=null;
  clearTimeout(player.stallTimer); player.stallTimer=null;
  reportTtff();
  clientLog(Object.assign({level:'info',event:'hls_startup_presenting',
    detail:`manifest=${episode.manifestState};level=${episode.levelState};media=${episode.mediaLoaded?'yes':'no'}`,
    message:`HLS startup presented after ${Math.round(performance.now()-episode.startedAt)}ms`},
    playbackContext()));
  return true;
}
function configureHlsStartupDeadline(player,graceMs){
  const episode=player&&player.hlsStartup;
  if(!episode||!hlsStartupCurrent(player,episode)||['presenting','observation_unavailable'].includes(episode.state)) return;
  const grace=Number(graceMs)||PlaybackPolicy.HLS_STARTUP.cold_deadline_ms;
  episode.deadlineMs=Math.min(episode.deadlineMs,performance.now()+grace);
  if(episode.transport==='native') armNativeHlsDeadline(player,episode);
  episode.pausedSeek?.armDeadline?.();
}
function notePlaybackPlayRejection(player,invocation,error){
  const video=invocation.element, record=invocation.record;
  const current=PLAYER===player&&player.transportPlayInvocation===invocation
    &&player.mediaAttachment===invocation.attachment
    &&document.getElementById("video")===video
    &&(player.controlIntentGeneration||0)===invocation.intentGeneration
    &&player.wantsPlayback===true
    &&(video.getAttribute?.("src")||video.currentSrc||video.src||null)===invocation.source
    &&player.hlsStartup?.native?.execution===invocation.nativeExecution;
  const name=typeof error?.name==='string'&&/^[A-Za-z][A-Za-z0-9_]{0,79}$/.test(error.name)?error.name:'Error';
  const code=Number.isSafeInteger(error?.code)?error.code:null;
  const status=Number.isSafeInteger(error?.status)&&error.status>=0&&error.status<=999?error.status:null;
  const cancelled=name==='AbortError'&&!!invocation.cancelledReason;
  // A changed attachment fences effects; it does not prove why the original
  // browser command rejected. Keep even late failures visible on their owner.
  clientLog({level:cancelled?'info':'warn',event:cancelled?'transport_play_cancelled':'transport_play_rejected',
    message:cancelled?'An owned media command cancelled pending Play.':current?'The browser rejected the requested playback command.':'A retired playback command was rejected.',
    detail:`${cancelled?'cancelled:'+invocation.cancelledReason:current?'rejected':'late_rejection'}:${name}:code=${code??'none'}:status=${status??'none'}`,code,
    attempt:record.attempt,session_id:record.session,file_id:record.file_id,title:record.title,
    method:record.method,vcodec:record.vcodec,
    transport:record});
  const episode=player.hlsStartup;
  if(!cancelled&&current&&episode&&hlsStartupCurrent(player,episode)
    &&['active','observation_unavailable'].includes(episode.state)){
    // Keep the command failure separate from decoder evidence and viewer
    // Pause. Permission refusal stops below; other failures retain the
    // startup owner's existing absolute diagnosis deadline.
    episode.playRejection={name,code,status};
    // The observation deadline is already concluded. This current transport
    // refusal owns an immediate diagnosis; it never restarts that deadline.
    if(episode.state==='observation_unavailable'&&name!=='NotAllowedError')
      exhaustHlsStartup(player,'transport_play_rejected');
  }
  if(current&&!invocation.cancelledReason&&name==='NotAllowedError'&&!player.playPermissionDenied){
    // Permission is a transport refusal, never evidence of missing bytes or a
    // failed decoder. Retire every automatic owner now, before its stall clock
    // can spend a reopen on the same unapproved element. Keep the viewer's
    // intent and destination for an explicit gesture-bound retry.
    player.playPermissionDenied={attachment:invocation.attachment,element:video};
    endWait(false);
    stopPlayerForExhaustion();
    raisePlaybackSurface("owner_stopped",{player_stopped:true,
      title:"Your browser needs permission to play.",
      detail:"Choose Try again to allow playback. Your place and track choices are saved.",
      actions:["retry","close"]});
  }
}
function diagnoseHlsStartup(player){
  const episode=player&&player.hlsStartup;
  if(episode?.playRejection) return {title:'The browser could not start playback.',
    detail:`The browser rejected Play (${episode.playRejection.name}). Retry to issue a new playback request.`};
  if(episode?.state==='observation_unavailable')return {
    title:'Playback observation is unavailable.',
    detail:'The movie clock and decoder advanced, but the browser did not deliver frame observations before the startup deadline. Presentation could not be verified. Playback continues; choose Try again to restart, or Close to leave playback.'};
  const failure=episode&&episode.latestFailure;
  const explained=failure&&PlaybackPolicy.streamFailureOverlay(failure,Date.now());
  if(episode?.transport==='native'&&episode.state==='exhausted'&&failure?.message) return {
    title:'The native stream could not start.',detail:failure.message};
  if(explained&&failure.code==='startup_timeout') return {
    title:'The stream did not become ready in time.',detail:explained.detail};
  if(episode&&episode.manifestState!=='parsed'){
    const status=failure&&failure.status;
    return {title:'The stream playlist could not be loaded.',
      detail:failure&&failure.message?failure.message:
        `The playlist did not load before the startup deadline${status?` (HTTP ${status})`:''}.`};
  }
  if(episode?.transport==='native'&&episode.native.attached) return {
    title:'Playback did not start.',
    detail:'The native playlists were ready, but no presentation progress was observed. The decoder cause is not known.'};
  // A parsed master names no segments. hls.js requests fragments only from a
  // loaded level playlist, so missing media is not the cause until it loads.
  if(episode&&episode.transport!=='native'&&!episode.mediaLoaded&&episode.levelState!=='loaded'){
    const status=episode.levelState==='failed'&&failure&&failure.status;
    return {title:'The video playlist could not be loaded.',
      detail:episode.levelState==='failed'&&failure&&failure.message?failure.message:
        `The stream playlist loaded, but the video playlist did not load before the startup deadline${status?` (HTTP ${status})`:''}.`};
  }
  if(episode&&!episode.mediaLoaded) return {
    title:'The video data did not arrive in time.',
    detail:'The playlist loaded, but no media arrived before the startup deadline.'};
  return {title:'Playback did not start.',
    detail:'Media arrived, but no presented frame or advancing audio clock was observed. Try again; the decoder cause is not known.'};
}
// Independent clock/decode progress diagnoses only the sensor channel. Its
// freshness and every observation identity must still belong to this element.
function nativeHlsObservationUnavailable(player,episode){
  const observer=player&&player.controlFrameObservation, video=episode?.native?.video;
  return !!(episode?.transport==='native'&&episode.native.attached&&video
    &&document.getElementById("video")===video&&observer?.unavailable
    &&observer.attachment===player.mediaAttachment&&observer.element===video
    &&observer.epoch===(player.controlPresentationEpoch||0)
    &&observer.intent===(player.controlSeek?.sequence||0)
    &&observer.intentGeneration===(player.controlIntentGeneration||0)
    &&observer.lastAdvanceAt!=null
    &&performance.now()-observer.lastAdvanceAt>=0
    &&performance.now()-observer.lastAdvanceAt<PLAYBACK_SAMPLING_PERIOD_MS*3
    &&!video.seeking&&!video.paused&&!video.ended&&!video.error&&!document.hidden
    &&player.wantsPlayback!==false&&!player.playPermissionDenied
    &&!episode.decoderFailed&&!episode.playRejection&&!currentStreamFailureOverlay());
}
function concludeNativeHlsObservation(player,episode){
  if(!hlsStartupCurrent(player,episode)||!playbackOwnsAttachedMedia(player)
    ||episode.state!=='active'||!nativeHlsObservationUnavailable(player,episode)) return false;
  episode.state='observation_unavailable';
  clearTimeout(episode.native.deadlineTimer);episode.native.deadlineTimer=null;
  clearTimeout(player.stallTimer);player.stallTimer=null;
  const intent=playbackSurfaceIntent(player),owner=playbackSurfaceObservationOwner(player);
  const attached=playbackSurfaceGeneration(player);
  // This observer owns both attached-media waits and pending-destination
  // preparation. Conclude each exact scope; neither withdrawal proves the
  // destination or settles its seek, and other intents/owners remain fenced.
  for(const scopeIntent of intent==null?[null]:[null,intent])
    playbackSurfaceStep({observation_unavailable:owner,attached,intent:scopeIntent});
  const diagnosis=diagnoseHlsStartup(player);
  raisePlaybackSurface("degraded_notice",{title:diagnosis.title,detail:diagnosis.detail,
    actions:["retry","close"],intent});
  clientLog(Object.assign({level:'warn',event:'native_frame_observation',detail:'observation_unavailable_deadline',
    message:diagnosis.detail},playbackContext()));
  return true;
}
function exhaustHlsStartup(player,reason,sourceOwner=null){
  const episode=player&&player.hlsStartup;
  if(sourceOwner&&(sourceOwner.player!==player||sourceOwner.episode!==episode
    ||!sourceOwner.current())) return false;
  if(episode?.transport==='native'&&['deadline','paused_past_deadline'].includes(reason)
    &&performance.now()>=episode.deadlineMs&&concludeNativeHlsObservation(player,episode)) return true;
  if(!episode||!hlsStartupCurrent(player,episode)||episode.state==='presenting'
    ||episode.state==='cancelled') return false;
  if(episode.transport==='native'){
    if(episode.diagnosisScheduled) return true;
    episode.diagnosisScheduled=true;
    clearTimeout(episode.native.deadlineTimer);
    clearTimeout(player.stallTimer);player.stallTimer=null;
  }
  if(episode.state!=='exhausted'){
    episode.state='exhausted'; episode.exhaustedReason=reason||'deadline';
    clearTimeout(episode.retry.timer); episode.retry.timer=null;
    abortHlsStartupLoaders(episode,true);
    try{episode.hls.stopLoad()}catch(e){}
  }
  const seekSequence=player.controlSeekSequence||0;
  const diagnose=()=>{
    if(!hlsStartupCurrent(player,episode)
      ||(player.controlSeekSequence||0)!==seekSequence) return;
    // Pause can land after the terminal response but before this task. Keep
    // its source and seek fences intact when Play consumes the same result.
    if(sourceOwner&&player.wantsPlayback===false){
      episode.native.deferredDiagnosis=diagnose;
      return;
    }
    stallDiagnose(sourceOwner).catch(()=>{});
  };
  setTimeout(diagnose,0);
  return true;
}
function armHlsStartupRetry(video,player,episode){
  if(episode.transport==='native') return armNativeHlsReadiness(video,player,episode);
  clearTimeout(episode.retry.timer);
  const delay=Math.max(0,episode.retry.dueMs-performance.now());
  episode.retry.timer=setTimeout(()=>{
    episode.retry.timer=null;
    if(!hlsStartupCurrent(player,episode)) return cancelHlsStartup(player,'ownership_changed');
    if(episode.state==='paused') return;
    if(episode.retry.intentGeneration!==(player.controlIntentGeneration||0)){
      episode.retry.state='cancelled'; return;
    }
    if(episode.state!=='presenting'&&performance.now()>=episode.deadlineMs)
      return exhaustHlsStartup(player,'deadline');
    const seekLoading=episode.pausedSeek?.pending===player.controlSeek
      &&episode.pausedSeek?.attachment===player.mediaAttachment
      &&episode.pausedSeek?.intentGeneration===(player.controlIntentGeneration||0);
    if(player.wantsPlayback===false&&!seekLoading) return pauseHlsStartup(player);
    episode.retry.state='dispatched'; player.hlsRetryUsed=1;
    const at=Math.max(0,Number(video&&video.currentTime)||0);
    const missing=episode.state!=='presenting'&&episode.manifestState!=='parsed';
    const action=missing?'reload_manifest':'resume_loading';
    clientLog(Object.assign({level:'info',event:'hls_retry',detail:episode.retry.detail,
      action,ordinal:episode.dispatches+1,
      elapsed_ms:Math.round(performance.now()-episode.startedAt),
      remaining_ms:Math.max(0,Math.round(episode.deadlineMs-performance.now())),
      message:missing?'reloading the current manifest after its initial load failed'
        :`resuming the established stream at ${at.toFixed(1)}s after a fatal network error`},
      playbackContext()));
    try{
      if(missing) episode.hls.loadSource(episode.playlistUrl);
      else episode.hls.startLoad(at);
    }catch(e){ exhaustHlsStartup(player,'retry_dispatch_failed'); }
  },delay);
}
function pauseHlsStartup(player){
  const episode=player&&player.hlsStartup;
  if(!episode||!hlsStartupCurrent(player,episode)
    ||!['active','presenting','observation_unavailable'].includes(episode.state)) return false;
  if(['presenting','observation_unavailable'].includes(episode.state)){
    if(episode.retry.state==='reserved') episode.retry.state='cancelled';
    clearTimeout(episode.retry.timer); episode.retry.timer=null;
    if(!episode.establishedSuspension){
      episode.establishedSuspension={attachment:player.mediaAttachment,
        intentGeneration:player.controlIntentGeneration||0};
    }
    try{episode.hls.stopLoad()}catch(e){}
    if(player.controlSeek?.executed&&player.controlSeek.localVodSeek)
      resumePausedVodSeek(document.getElementById("video"),player,player.controlSeek);
    return true;
  }
  if(player.controlSeek?.executed&&player.wantsPlayback===false
    &&episode.transport!=='native'
    &&resumePausedStartupSeek(document.getElementById("video"),player,player.controlSeek)) return true;
  episode.state='paused';
  const positioned=episode.pausedSeek;
  if(positioned?.positioned&&positioned.attachment===player.mediaAttachment
    &&(player.controlIntentGeneration||0)===positioned.intentGeneration+1)
    positioned.intentGeneration=player.controlIntentGeneration||0;
  clearTimeout(episode.retry.timer); episode.retry.timer=null;
  abortHlsStartupLoaders(episode);
  try{episode.hls.stopLoad()}catch(e){}
  return true;
}
// Pause suspends HLS fetching, but a committed VOD seek still needs bytes for
// its one target frame. This lease belongs to that seek and attachment only;
// its cleanup restores suspension without changing the viewer's Pause intent.
function resumePausedVodSeek(video,player,pending){
  const episode=player&&player.hlsStartup;
  if(player?.wantsPlayback!==false||!player.vod||!pending?.executed
    ||!pending.localVodSeek||player.controlSeek!==pending
    ||pending.attachment!==player.mediaAttachment||pending.element!==video
    ||!hlsStartupCurrent(player,episode)||episode.state!=='presenting'
    ||episode.transport==='native') return null;
  const lease={pending,attachment:player.mediaAttachment,
    intentGeneration:player.controlIntentGeneration||0};
  episode.pausedSeek=lease;
  const needsLoading=!playbackSeekBufferCovers(video,player,pending.targetMs);
  episode.establishedSuspension=needsLoading?null:{attachment:player.mediaAttachment,
    intentGeneration:player.controlIntentGeneration||0};
  const cleanup=()=>{
    if(episode.pausedSeek!==lease) return;
    episode.pausedSeek=null;
    if(!hlsStartupCurrent(player,episode)||player.mediaAttachment!==lease.attachment
      ||player.wantsPlayback!==false) return;
    episode.establishedSuspension={attachment:player.mediaAttachment,
      intentGeneration:player.controlIntentGeneration||0};
    try{episode.hls.stopLoad()}catch(e){}
  };
  pending.pausedLoadCleanup=cleanup;
  if(needsLoading){
    const at=Math.max(0,pending.targetMs/1000-(player.offset||0));
    try{episode.hls.startLoad(at);}catch(e){cleanup();return null;}
  }
  return cleanup;
}
// A reopened seek needs its first playlist and target frame even under Pause.
// This temporary loader owner expires at the attachment's original deadline;
// neither Pause nor a retry grants another startup window.
function resumePausedStartupSeek(video,player,pending){
  const episode=player&&player.hlsStartup;
  if((player?.wantsPlayback!==false&&!episode?.pausedSeek?.positioned)
    ||!pending?.executed||player.controlSeek!==pending
    ||pending.element!==video||pending.attachment!==player.mediaAttachment
    ||!hlsStartupCurrent(player,episode)||episode.transport==='native'
    ||!['active','paused'].includes(episode.state)) return null;
  const generation=player.controlIntentGeneration||0;
  const previous=episode.pausedSeek;
  if(previous?.pending===pending&&previous.intentGeneration===generation)
    return pending.pausedStartupCleanup;
  previous?.pending.pausedStartupCleanup?.(false,true);
  pending.pausedStartupCleanup?.(false,true);
  clearTimeout(previous?.timer);
  const wasPaused=episode.state==='paused';
  episode.state='active'; episode.intentGeneration=generation;
  const lease={pending,attachment:player.mediaAttachment,intentGeneration:generation,timer:null};
  episode.pausedSeek=lease;
  const cleanup=(presented=false,keepLoading=false,positioned=false)=>{
    if(episode.pausedSeek===lease&&positioned&&player.wantsPlayback===false
      &&hlsStartupCurrent(player,episode)){
      // Buffer positioning has no presented-frame authority. Preserve this
      // loader owner and its original deadline until Play supplies a frame.
      lease.positioned=true;episode.state='paused';
      try{episode.hls.stopLoad()}catch(e){}
      return;
    }
    clearTimeout(lease.timer);
    if(episode.pausedSeek!==lease) return;
    episode.pausedSeek=null;
    if(!hlsStartupCurrent(player,episode)) return;
    if(presented&&completeHlsStartup(player)){
      // The owned target frame proves this attachment ready under Pause.
      // A paused clock never advances to clear preparation in the normal tick.
      playbackSurfaceStep({presenting:true,attached:playbackSurfaceGeneration(player)});
    }
    if(player.wantsPlayback===false&&!keepLoading){
      if(episode.state==='presenting') episode.establishedSuspension={
        attachment:player.mediaAttachment,intentGeneration:player.controlIntentGeneration||0};
      try{episode.hls.stopLoad()}catch(e){}
    }
  };
  pending.pausedStartupCleanup=cleanup;
  lease.armDeadline=()=>{
    clearTimeout(lease.timer);
    lease.timer=setTimeout(()=>{
      if(episode.pausedSeek===lease&&(player.controlSeek===pending
        ||lease.positioned&&player.controlSeek===null)&&episode.state!=='presenting'
        &&hlsStartupCurrent(player,episode)) exhaustHlsStartup(player,'paused_seek_deadline');
    },Math.max(0,episode.deadlineMs-performance.now()));
  };
  lease.armDeadline();
  if(performance.now()>=episode.deadlineMs){
    exhaustHlsStartup(player,'paused_seek_deadline');return cleanup;
  }
  if(episode.manifestState==='parsed'){
    const at=Math.max(0,pending.targetMs/1000-(player.offset||0));
    try{episode.hls.startLoad(at);}catch(e){exhaustHlsStartup(player,'paused_seek_dispatch_failed');}
  }else if(episode.retry.state==='reserved'){
    episode.retry.intentGeneration=generation;
    armHlsStartupRetry(video,player,episode);
  }else if(wasPaused||episode.loaders.size===0){
    // The first request was suppressed or an older target stopped it.
    // Use the existing single corrective reload rather than a new retry owner.
    if(episode.retry.state==='unused'){
      episode.retry.state='reserved';episode.retry.dueMs=performance.now();
      episode.retry.detail='paused_seek_after_startup_pause';
      episode.retry.intentGeneration=generation;
      armHlsStartupRetry(video,player,episode);
    }else exhaustHlsStartup(player,'paused_seek_retry_spent');
  }
  return cleanup;
}
function resumeHlsStartup(video,player){
  const episode=player&&player.hlsStartup;
  if(!episode||!hlsStartupCurrent(player,episode)) return false;
  if(episode.state==='exhausted'&&episode.native?.deferredDiagnosis&&player.wantsPlayback!==false){
    const diagnose=episode.native.deferredDiagnosis;
    episode.native.deferredDiagnosis=null;
    diagnose();
    return true;
  }
  if(['presenting','observation_unavailable'].includes(episode.state)){
    const suspended=episode.establishedSuspension;
    if(!suspended||suspended.attachment!==player.mediaAttachment
      ||player.wantsPlayback===false) return false;
    // Pause and Play are consecutive viewer intents. A seek, replacement, or
    // other command between them advances the generation again and retires
    // this suspension instead of reviving an older loader decision.
    if((player.controlIntentGeneration||0)!==suspended.intentGeneration+1){
      episode.establishedSuspension=null;
      return false;
    }
    const at=Math.max(0,Number(video&&video.currentTime)||0);
    if(episode.transport==='native'){
      episode.establishedSuspension=null;applyPlaybackTransportIntent(video,player);return true;
    }
    try{
      episode.hls.startLoad(at);
      episode.establishedSuspension=null;
      clientLog(Object.assign({level:'info',event:'hls_loader_resumed',position:at,
        message:`resuming the established stream loader at ${at.toFixed(1)}s`},
        playbackContext()));
      return true;
    }catch(e){ return false; }
  }
  const lease=episode.pausedSeek;
  if(lease?.positioned){
    if(episode.state!=='paused'||player.controlSeek!==null
      ||lease.attachment!==player.mediaAttachment||lease.pending.element!==video
      ||player.wantsPlayback===false
      ||(player.controlIntentGeneration||0)!==lease.intentGeneration+1) return false;
    episode.state='active';
    if(performance.now()>=episode.deadlineMs) return exhaustHlsStartup(player,'paused_past_deadline');
    lease.intentGeneration=player.controlIntentGeneration||0;
    episode.intentGeneration=lease.intentGeneration;
    try{episode.hls.startLoad(Math.max(0,Number(video.currentTime)||0));return true;}
    catch(e){return exhaustHlsStartup(player,'paused_seek_dispatch_failed');}
  }
  if(episode.state==='active'&&lease&&lease.pending===player.controlSeek
    &&lease.pending.executed&&lease.attachment===player.mediaAttachment
    &&lease.pending.element===video&&player.wantsPlayback!==false
    &&(player.controlIntentGeneration||0)===lease.intentGeneration+1){
    lease.intentGeneration=player.controlIntentGeneration||0;
    episode.intentGeneration=lease.intentGeneration;
    if(episode.retry.state==='reserved'){
      episode.retry.intentGeneration=lease.intentGeneration;
      armHlsStartupRetry(video,player,episode);
    }
    return true;
  }
  if(episode.state!=='paused') return false;
  episode.intentGeneration=player.controlIntentGeneration||0;
  if(episode.transport==='native'){
    episode.state='active';
    if(performance.now()>=episode.deadlineMs)
      return exhaustHlsStartup(player,'paused_past_deadline',
        nativeHlsSourceOwner(video,player,episode,episode.native.execution));
    armNativeHlsDeadline(player,episode);
    if(!episode.native.attached) armNativeHlsReadiness(video,player,episode);
    else if(episode.native.pendingError?.execution===episode.native.execution&&!episode.native.classifying){
      const pending=episode.native.pendingError;episode.native.pendingError=null;
      classifyNativeHlsError(video,player,pending.code,pending.message).catch(()=>{});
    }else applyPlaybackTransportIntent(video,player);
    return true;
  }
  if(performance.now()>=episode.deadlineMs){
    episode.state='active'; return exhaustHlsStartup(player,'paused_past_deadline');
  }
  if(episode.retry.state==='dispatched'){
    episode.state='active'; return exhaustHlsStartup(player,'corrective_reload_interrupted');
  }
  episode.state='active';
  if(episode.retry.state==='unused'){
    episode.retry.state='reserved'; episode.retry.dueMs=performance.now();
    episode.retry.detail='resume_after_startup_pause';
  }
  if(episode.retry.state!=='reserved') return false;
  episode.retry.intentGeneration=player.controlIntentGeneration||0;
  armHlsStartupRetry(video,player,episode);
  return true;
}
function noteCompletedAutoTransfer(p,bytes,loading,now,networkDetails=null,url=null,mediaDurationMs=null){
  if(!p||!p.abr) return;
  const elapsed=Number(loading&&loading.end)-Number(loading&&loading.start);
  if(!(Number(bytes)>0)||!(elapsed>0)) return;
  const age=PlaybackPolicy.AUTO_DEFAULTS.recentSampleMaxAgeMs;
  const recent=(p.abr.completedTransfers||[]).filter(row=>
    row.atMs<=now&&now-row.atMs<=age).slice(-31);
  recent.push({bytes:Number(bytes),startedAtMs:now-elapsed,endedAtMs:now,atMs:now});
  p.abr.completedTransfers=recent;
  const video=/** @type {HTMLVideoElement|null} */ (document.getElementById("video"));
  if(document.hidden||!video||video.paused||video.seeking||p.controlSeek) return;
  const evidence=completedQualityTransfer(networkDetails,url,loading,now,bytes);
  if(evidence){
    p.abr.qualityTransfer={...evidence,media_duration_ms:mediaDurationMs,attachment:p.mediaAttachment,
      session_id:p.sessionId,candidate_id:p.qualityCandidateId};
    if(sharedPlaybackActive(p)&&mediaDurationMs>0&&evidence.elapsed_ms>mediaDurationMs)
      queueAutoControllerTick(p,true);
  }
}
const QUALITY_RESOURCE_TIMING_LIMIT=128;
const qualityResourceTimingRows=new Map();
let qualityResourceTimingObserver=null;
function rememberQualityResourceTimings(entries){
  for(const entry of entries){
    try{if(!new URL(entry.name,location.href).pathname.startsWith('/api/v1/hls/'))continue;}
    catch(_){continue;}
    const row={name:entry.name,startTime:entry.startTime,responseStart:entry.responseStart,
      responseEnd:entry.responseEnd,encodedBodySize:entry.encodedBodySize,transferSize:entry.transferSize};
    qualityResourceTimingRows.delete(row.name);qualityResourceTimingRows.set(row.name,row);
    while(qualityResourceTimingRows.size>QUALITY_RESOURCE_TIMING_LIMIT)
      qualityResourceTimingRows.delete(qualityResourceTimingRows.keys().next().value);
  }
}
function observeQualityResourceTimings(){
  if(qualityResourceTimingObserver!==null)return;
  qualityResourceTimingObserver=false;
  if(typeof PerformanceObserver!=='function')return;
  let observer;
  try{
    observer=new PerformanceObserver(list=>rememberQualityResourceTimings(list.getEntries()));
    observer.observe({type:'resource',buffered:true});qualityResourceTimingObserver=observer;
  }catch(_){observer?.disconnect();}
}
// The browser's resource timing buffer can drop a response before hls.js
// reports it loaded. The observed row is offered alongside the retained
// entries, never in place of them: the completed-response join below still
// requires exactly one match, so a retained duplicate stays ambiguous.
function qualityResourceTimingObserved(name){
  observeQualityResourceTimings();
  if(qualityResourceTimingObserver)rememberQualityResourceTimings(qualityResourceTimingObserver.takeRecords());
  return qualityResourceTimingRows.get(name)||null;
}
function completedQualityTransfer(networkDetails,url,loading,now,bytes){
  // Upgrade evidence needs a completed network body from bytes already sealed
  // by the server. hls.js load averages alone cannot distinguish cache hits,
  // producer waits or revalidated bodies from a fresh link measurement.
  try{
    if(!networkDetails||networkDetails.status!==200
      ||networkDetails.getResponseHeader("X-Plurx-Producer-Paced")!=="0"||!url) return;
    const name=new URL(url,location.href).href;
    if(new URL(name).origin!==new URL(location.href).origin) return;
    const started=Number(loading.start), ended=Number(loading.end);
    if(!Number.isSafeInteger(Number(bytes))||!(Number(bytes)>0)
      ||!Number.isFinite(started)||!Number.isFinite(ended)||!(ended>started)) return;
    // The API's explicit resource entry-type filter narrows its broad DOM type.
    const retained=/** @type {PerformanceResourceTiming[]} */
      (performance.getEntriesByName(name,"resource"));
    const observed=typeof qualityResourceTimingObserved==='function'?qualityResourceTimingObserved(name):null;
    const entries=observed&&!retained.some(timing=>timing.startTime===observed.startTime
      &&timing.responseEnd===observed.responseEnd&&timing.encodedBodySize===observed.encodedBodySize)
      ?[...retained,observed]:retained;
    // Never borrow the latest same-URL request. Coarse or ambiguous timer
    // joins cannot prove which completed response supplied this nonce.
    const matches=entries.filter(timing=>timing.encodedBodySize===Number(bytes)
      &&timing.transferSize>=timing.encodedBodySize&&timing.responseEnd>timing.responseStart
      &&Math.abs(timing.responseEnd-ended)<=5&&Math.abs(timing.startTime-started)<=5
      &&now>=timing.responseEnd&&now-timing.responseEnd<=15000);
    if(matches.length!==1) return;
    const timing=matches[0];
    const mediaHeader=networkDetails.getResponseHeader("X-Plurx-Link-Media-Duration-Ms");
    const mediaDuration=typeof mediaHeader==='string'&&/^[1-9][0-9]{0,9}$/.test(mediaHeader)
      &&Number(mediaHeader)<=4294967295?Number(mediaHeader):null;
    return {bytes:timing.encodedBodySize,origin:new URL(name).origin,
      receipt:networkDetails.getResponseHeader("X-Plurx-Link-Receipt"),
      server_media_duration_ms:mediaDuration,
      etag:networkDetails.getResponseHeader("ETag"),object_name:new URL(name).pathname.split('/').at(-1),
      elapsed_ms:timing.responseEnd-timing.responseStart,atMs:timing.responseEnd,completed:true,
      from_cache:false,producer_paced:false};
  }catch(e){}
}
// The local recovery budget follows the one-minute Source lease. Scope the
// outage to the visible attachment and let its existing loader own dispatch.
const SHARED_RECOVERY_MS=60000;
function sharedPlaybackActive(p){
  const ref=p?.fileContext?.source_ref;
  return !!ref&&ref.kind!=="local";
}
// One producer wait plus remote connection setup, including playlist reads.
// Give B two seconds less than the browser. Keep the longer body allowance
// and the existing finite hls.js error/timeout policies.
const SHARED_FIRST_BYTE_MS=40000;
function sharedHlsLoadPolicies(){
  const fragment=vodClientContract().fragLoadPolicy.default;
  const manifest=PlaybackPolicy.HLS_STARTUP.manifest_load_policy.default;
  const playlist={default:{...manifest,maxTimeToFirstByteMs:SHARED_FIRST_BYTE_MS,maxLoadTimeMs:45000}};
  return {fragLoadPolicy:{default:{...fragment,maxTimeToFirstByteMs:SHARED_FIRST_BYTE_MS}},
    manifestLoadPolicy:playlist,playlistLoadPolicy:playlist};
}
function sharedSourceLabel(p){
  const name=String(p.meta?.sharedSourceName||"").trim();
  return name&&name!=="Shared source"?name+(/s$/i.test(name)?"'":"'s")+" Cinema":"the sharing host";
}
function showSharedRecovery(p,channel,waiting){
  if(!p||p!==PLAYER||!sharedPlaybackActive(p)||playbackAttemptTerminallyStopped(p)) return;
  let state=p.sharedRecovery;
  if(state&&state.attachment!==p.mediaAttachment){
    state.banner.remove();
    p.sharedRecovery=state=null;
  }
  if(!waiting){
    if(!state) return;
    state.channels.delete(channel);
    if(!state.channels.size){ state.banner.remove(); p.sharedRecovery=null; }
    return;
  }
  if(!state){
    const host=document.getElementById("player");
    if(!host) return;
    const banner=document.createElement("div"),spin=document.createElement("span");
    banner.className="shared-reconnecting";
    banner.setAttribute("role","status");
    spin.setAttribute("aria-hidden","true");
    banner.append(spin,"Reconnecting to "+sharedSourceLabel(p)+". Playing from your buffer.");
    host.append(banner);
    p.sharedRecovery=state={attachment:p.mediaAttachment,banner,channels:new Map()};
  }
  if(state.channels.has(channel)) return;
  const since=performance.now();
  state.channels.set(channel,since);
  // Only a Receiver-confirmed outage may extend a cold or seek startup.
  // Repeated replies for this channel cannot refresh the original bound.
  const episode=p.hlsStartup;
  if(channel!=="control"&&episode?.state==="active"&&episode.mediaAttachment===p.mediaAttachment){
    episode.deadlineMs=Math.max(episode.deadlineMs,since+SHARED_RECOVERY_MS);
    if(episode.transport==="native") armNativeHlsDeadline(p,episode);
    episode.pausedSeek?.armDeadline?.();
  }
}
function endSharedPlayback(p){
  if(PLAYER!==p||playbackAttemptTerminallyStopped(p)) return;
  p.sessionTerminal={sessionId:p.sessionId,attachment:p.mediaAttachment,reason:"session_ended"};
  p.sharedRecovery?.banner.remove();
  p.sharedRecovery=null;
  stopPlayerForExhaustion();
  raisePlaybackSurface("decoder_failed",{player_stopped:true,
    title:"Shared playback ended",actions:["close"]});
}
function finishSharedOutage(p){
  if(PLAYER!==p||!p.sharedRecovery||p.sharedRecovery.attachment!==p.mediaAttachment) return;
  const title=sharedSourceLabel(p)+" stopped responding.";
  p.sharedRecovery.banner.remove();
  p.sharedRecovery=null;
  stopPlayerForExhaustion();
  raisePlaybackSurface("decoder_failed",{player_stopped:true,title,actions:["close","retry"]});
}
function setSharedMediaBudget(xhr,url){
  if(new URL(url,location.href).origin!==location.origin) return;
  // Without an authorization header the stock loader opens the XHR
  // inside openAndSendXhr. Open it here before declaring our budget.
  if(xhr.readyState===0) xhr.open("GET",url,true);
  xhr.setRequestHeader("x-plurx-budget-ms",String(SHARED_FIRST_BYTE_MS-2000));
}
// hls.js owns cancellation, dispatch and the outstanding fragment. Give its
// XHR retry scheduler the Receiver's interval before hls.js discards the body
// and classifies the status as a fragment/playlist failure.
function sharedReconnectDelay(reply,retryAfter){
  if(reply?.code!=="sharing_source_reconnecting") return null;
  const hint=Number(retryAfter??1)*1000;
  const delay=Number.isSafeInteger(reply.retry_after_ms)&&reply.retry_after_ms>=0
    ?reply.retry_after_ms:hint;
  return Math.max(250,Number.isFinite(delay)&&delay>=0?delay:1000);
}
function sharedMediaReply(loader,p,xhr){
  if(loader.stats.aborted||!loader.callbacks||!loader.context||p!==PLAYER) return false;
  // A successful playlist refresh cannot clear a failed fragment.
  const resource=loader.context.frag?"media":"playlist";
  if(xhr.status>=200&&xhr.status<300){
    showSharedRecovery(p,resource,false);
    return false;
  }
  if(![503,429,410].includes(xhr.status)){
    if(xhr.status>=400) showSharedRecovery(p,resource,false);
    return false;
  }
  let reply=null;
  try{ reply=JSON.parse(streamFailureResponseBodyNow(xhr)); }catch(e){}
  if(xhr.status===410){
    if(reply?.code!=="session_ended") return false;
    endSharedPlayback(p);
    return true;
  }
  const delay=sharedReconnectDelay(reply,xhr.getResponseHeader("Retry-After"));
  if(delay==null){
    showSharedRecovery(p,resource,false);
    return false;
  }
  xhr._plurxReconnecting=true;
  showSharedRecovery(p,resource,true);
  const since=p.sharedRecovery?.channels.get(resource);
  if(since==null) return false;
  if(performance.now()-since+delay>=SHARED_RECOVERY_MS){
    finishSharedOutage(p);
    return true;
  }
  // Consume one of hls.js's existing dispatches. Its destroy/abort path
  // cancels the retry on seek or detach. Never reuse that send after expiry.
  loader.retry({maxNumRetry:loader.stats.retry+1,retryDelayMs:delay,maxRetryDelayMs:delay});
  return true;
}

function createHlsStartupLoader(StockLoader,episode){
  return class PlurxStartupLoader extends StockLoader{
    constructor(config){ super(config); episode.loaders.add(this); this.plurxRequestOrdinal=0; }
    load(context,config,callbacks){
      this.plurxContext=context;
      this.plurxIntentGeneration=episode.player.controlIntentGeneration||0;
      this.plurxMediaProgress=null;
      return super.load(context,config,callbacks);
    }
    openAndSendXhr(xhr,context,config){
      if(sharedPlaybackActive(episode.player)) setSharedMediaBudget(xhr,context.url);
      // The bundled hls.js reports a fragment's throughput only after its
      // final byte. At a cliff, that can outlast the remaining buffer. Its
      // XHR loader still exposes progress byte counts: measure a full 1.5 s
      // delta within one main-video fragment, leaving the stock onprogress
      // handler and completed-fragment sample intact. Never use the time to
      // first byte as bandwidth evidence; a slow producer would look like a
      // slow link.
      if(context&&context.frag&&context.frag.type==='main'
        &&context.frag.duration>0&&typeof xhr.addEventListener==='function'){
        xhr.addEventListener('progress',event=>{
          const player=episode.player;
          if(!hlsStartupCurrent(player,episode)
            ||this.plurxIntentGeneration!==(player.controlIntentGeneration||0)) return;
          // Error bodies can also arrive in several progress chunks. A 503
          // must never become the bandwidth evidence for an Auto downshift.
          if(!(xhr.status>=200&&xhr.status<300)) return;
          const loaded=Number(event&&event.loaded),now=performance.now();
          if(!(loaded>0)) return;
          const previous=this.plurxMediaProgress;
          if(!previous||previous.xhr!==xhr||loaded<previous.bytes){
            this.plurxMediaProgress={xhr,bytes:loaded,at:now};
            return;
          }
          const elapsed=now-previous.at,bytes=loaded-previous.bytes;
          if(elapsed<1500||bytes<16*1024) return;
          this.plurxMediaProgress={xhr,bytes:loaded,at:now};
          const kbps=PlaybackPolicy.transferSampleKbps({loadedBytes:bytes,
            loadingStartMs:previous.at,loadingEndMs:now});
          if(kbps&&player.abr){
            if(xhr.getResponseHeader("X-Plurx-Producer-Paced")==="0")
              player.abr.qualityPressureTransfer={bps:kbps*1000,atMs:now,attachment:player.mediaAttachment,
                mediaBps:Number(xhr.getResponseHeader("Content-Length"))*8/context.frag.duration};
            player.abr.recentEstimateKbps=kbps;
            player.abr.recentEstimateAtMs=now;
            player.abr.recentEstimateSource='progress';
            player.abr.recentEstimateUrl=String(context.url||'');
            scheduleUrgentAutoControllerTick(player,kbps,now);
          }
        });
      }
      if(hlsStartupManifestRequest(context)){
        const attached=hlsStartupCurrent(episode.player,episode);
        // A replacement can finish attaching while the viewer is paused.
        // Suppress its request without retiring the attachment: cancelled
        // startup cannot be resumed and an already-started player skips its
        // watchdog, leaving the preparation surface up forever.
        const pausedSeek=episode.pausedSeek;
        const seekLoading=attached&&pausedSeek
          &&pausedSeek.attachment===episode.player.mediaAttachment
          &&pausedSeek.pending===episode.player.controlSeek&&pausedSeek.pending.executed
          &&pausedSeek.intentGeneration===(episode.player.controlIntentGeneration||0);
        if(attached&&episode.player.wantsPlayback===false&&!seekLoading
          &&['active','paused'].includes(episode.state)){
          pauseHlsStartup(episode.player);
          try{this.abort()}catch(e){}
          try{this.destroy()}catch(e){}
          return;
        }
        const current=attached
          &&this.plurxIntentGeneration===(episode.player.controlIntentGeneration||0)
          &&(episode.player.wantsPlayback!==false||seekLoading);
        // Presentation retires startup accounting, not the loader. Ordinary
        // level refreshes still cross the same ownership/intent gate, but no
        // longer consume the startup request ceiling.
        if(episode.state==='presenting'){
          if(current) return super.openAndSendXhr(xhr,context,config);
          try{this.abort()}catch(e){}
          try{this.destroy()}catch(e){}
          return;
        }
        const action=PlaybackPolicy.hlsStartupSendAction({state:episode.state,
          nowMs:performance.now(),deadlineMs:episode.deadlineMs,
          dispatches:episode.dispatches,current});
        if(action!=='send'){
          if(action==='exhaust') exhaustHlsStartup(episode.player,'manifest_dispatch_limit');
          else if(action==='cancel') episode.state='cancelled';
          try{this.abort()}catch(e){}
          try{this.destroy()}catch(e){}
          return;
        }
        this.plurxRequestOrdinal=++episode.dispatches;
        // Level playlists also cross this gate. They do not undo a parsed
        // master, which an early Pause/Play must resume without loadSource;
        // their own readiness is the separate level state.
        if(context.type==='level'){
          if(episode.levelState!=='loaded') episode.levelState='loading';
        }else if(episode.manifestState!=='parsed') episode.manifestState='loading';
        episode.requestStartedAt=performance.now();
        clientLog(Object.assign({level:'info',event:'hls_manifest_dispatch',
          ordinal:this.plurxRequestOrdinal,
          elapsed_ms:Math.round(performance.now()-episode.startedAt),
          remaining_ms:Math.max(0,Math.round(episode.deadlineMs-performance.now())),
          message:`sending manifest request ${this.plurxRequestOrdinal}`},playbackContext()));
      }
      return super.openAndSendXhr(xhr,context,config);
    }
    readystatechange(){
      const xhr=this.loader,context=this.context;
      if(xhr?.readyState===4&&sharedPlaybackActive(episode.player)
        &&hlsStartupCurrent(episode.player,episode)
        &&this.plurxIntentGeneration===(episode.player.controlIntentGeneration||0)
        &&sharedMediaReply(this,episode.player,xhr)) return;
      if(xhr&&xhr.readyState===4&&hlsStartupManifestRequest(context)
        &&hlsStartupCurrent(episode.player,episode)){
        xhr._plurxStartupObserved=true;
        if(xhr.status>=400){
          const evidence={
            attachment:episode.player.mediaAttachment,resource:'manifest',
            request_ordinal:this.plurxRequestOrdinal};
          const failure=noteStreamFailure(xhr.status,streamFailureResponseBodyNow(xhr),evidence);
          if(!failure) observeStreamFailureResponse(xhr,evidence,()=>
            hlsStartupCurrent(episode.player,episode)
            &&this.plurxIntentGeneration===(episode.player.controlIntentGeneration||0)).catch(()=>{});
          const level=context.type==='level';
          if(level&&episode.levelState!=='loaded') episode.levelState='failed';
          episode.latestFailure=failure||{status:xhr.status,code:null,
            message:(xhr.status===401||xhr.status===403)
              ?'Sign in again before retrying playback.'
              :`The ${level?'video playlist':'manifest'} request failed with HTTP ${xhr.status}.`,
            at:Date.now(),attachment:episode.player.mediaAttachment,
            request_ordinal:this.plurxRequestOrdinal};
          if(PlaybackPolicy.hlsStartupResponseAction({status:xhr.status,
            code:failure&&failure.code})==='terminal'){
            STREAM_FAILURE=episode.latestFailure;
            clearTimeout(this.requestTimeout); xhr.onreadystatechange=null; xhr.onprogress=null;
            const callbacks=this.callbacks;
            if(callbacks) callbacks.onError({code:xhr.status,text:xhr.statusText},context,xhr,this.stats);
            return;
          }
        }
      }
      return super.readystatechange();
    }
    destroy(){ episode.loaders.delete(this); return super.destroy(); }
  };
}
// One application retry per attachment, shared by initial-manifest and
// established-stream network recovery. An unloaded manifest must be reloaded;
// startLoad has no levels to start in that state.
function scheduleHlsNetworkRetry(video,player,detail){
  if(!player||player.hls==null||playbackAttemptTerminallyStopped(player,player.mediaAttachment))
    return false;
  const episode=player.hlsStartup;
  if(episode&&hlsStartupCurrent(player,episode)
    &&['active','presenting'].includes(episode.state)){
    if(episode.retry.state!=='unused') return false;
    episode.retry.state='reserved';
    player.hlsRetryUsed=1;
    episode.retry.detail=String(detail&&detail.details||detail||'network');
    episode.retry.dueMs=performance.now()+PlaybackPolicy.HLS_RETRY.delay_ms;
    episode.retry.intentGeneration=player.controlIntentGeneration||0;
    armHlsStartupRetry(video,player,episode);
    return true;
  }
  if(!PlaybackPolicy.hlsRetryAllowed({used:player.hlsRetryUsed||0})) return false;
  player.hlsRetryUsed=(player.hlsRetryUsed||0)+1;
  const hls=player.hls,attempt=player.attemptId||null,attachment=player.mediaAttachment;
  setTimeout(()=>{
    if(!PLAYER||PLAYER!==player||PLAYER.hls!==hls||PLAYER.attemptId!==attempt
      ||playbackAttemptTerminallyStopped(player,attachment)) return;
    const at=Math.max(0,Number(video&&video.currentTime)||0);
    try{hls.startLoad(at)}catch(e){}
  },PlaybackPolicy.HLS_RETRY.delay_ms);
  return true;
}
function attachHls(video, playlistUrl, startAt){
  const attachedPlayer=PLAYER;
  const attachment=beginHlsAttachment(video,attachedPlayer);
  if(!preferNativeHls(video) && window.Hls && Hls.isSupported()){
    const {tgt,startup}=hlsStartupEpisode(attachedPlayer,attachment,playlistUrl,startAt);
    const observesCurrent=()=>attachment.current()&&attachedPlayer.hls===startup.hls
      &&playbackOwnsAttachedMedia(attachedPlayer)
      &&!playbackAttemptTerminallyStopped(attachedPlayer,startup.mediaAttachment);
    const hls=constructHls(startup,tgt,video,startAt,observesCurrent);
    // Not one of the observers: a prepared successor adopts those after it has
    // already applied its own lead.
    onHlsPictureLead(hls,observesCurrent,ms=>{
      PLAYER.offset=(PLAYER.offset||0)-ms/1000;
      // `startAt` was aimed before the lead was known. Aim again before the
      // first fragment, or the viewer lands that much early.
      if(ms>0&&startAt>0&&startup.state==='active') hls.startLoad(startAt+ms/1000);
    });
    wireHlsObservers(hls,startup,video,observesCurrent);
    hls.on(Hls.Events.ERROR,onHlsError(hls,startup,video,observesCurrent));
  }else{
    attachNativeHls(video,playlistUrl,startAt,attachedPlayer,attachment);
  }
}
function beginHlsAttachment(video,attachedPlayer){
  rememberPlaybackTransportIntent(video,attachedPlayer);
  attachedPlayer.internalMediaReset=true;
  pausePlaybackInternally(video);
  // Always tear the incumbent down first. Overwriting PLAYER.hls used to strand
  // the old instance: nothing else held a reference, but hls.js keeps polling a
  // media playlist that never gets #EXT-X-ENDLIST, so it lived on invisibly,
  // re-fetching every few seconds forever. Each seek and audio switch added
  // another. Also cancels the previous session's segment fetches, which is the
  // client half of the server's supersede.
  teardownHls();
  const attachment=beginPlaybackMediaAttachment(attachedPlayer);
  // A new stream owns its own explanations. Whatever the last one was refused
  // for is now stale, and a stale reason is worse than no reason.
  clearStreamFailure();
  // …and its own retry budget. ONE `startLoad` per attach, shared between the
  // network-class fatal and the `segment_503_not_yet` row (M5 §4.6.2): the
  // budget is per ATTACH, not per source, so two refusals of different kinds
  // cannot produce two retries. Reset here because this is the attach.
  attachedPlayer.hlsRetryUsed=0;
  return attachment;
}
function hlsStartupEpisode(attachedPlayer,attachment,playlistUrl,startAt,transport='hlsjs'){
  // Buffer targets, in SECONDS, and deliberately not in bytes.
  //
  // An earlier version of this raised maxBufferSize to 400MB on the theory
  // that hls.js's 60MB default was a hard cap binding before the 30s target
  // — which would have made 4K unable to hold more than ~10s. That was
  // backwards. hls.js computes its target as
  //   min(max(8*maxBufferSize/bitrate, maxBufferLength), maxMaxBufferLength)
  // so maxBufferLength is a FLOOR the byte value can only extend, never
  // undercut: the stock config was already targeting 30s of 4K. What
  // actually bounds a big forward buffer is the browser's own MSE quota,
  // which varies by platform, device memory class, and version, and which
  // no hls.js setting can raise — it arrives as BUFFER_FULL_ERROR and
  // hls.js shrinks its own target in response.
  //
  // So: tune seconds, and move the byte target WITH them rather than leaving
  // it at the stock 60 MB — hls.js takes the larger of the two, so a stock
  // byte target is a floor under the seconds, not a cap on them (see
  // applyBufferTargets). backBufferLength is bounded (hls.js keeps
  // everything by default) because the server already prunes played-past
  // segments and a two-hour 4K session would otherwise grow the tab's memory
  // for the whole film.
  const tgt=bufferTargets(PLAYER&&PLAYER.bufSegSecs);
  PLAYER.bufTarget=tgt;
  const startup={player:attachedPlayer,attachment,playlistUrl,transport,
    native:transport==='native'?{execution:0,attached:false,busy:false,reloadUsed:false,
      classifying:false,retries:0,metadataListener:null,deadlineTimer:null}:null,
    startAt:Math.max(0,Number(startAt)||0),hls:null,state:'active',
    manifestState:'unknown',levelState:'unknown',mediaLoaded:false,decoderFailed:false,
    startedAt:performance.now(),
    deadlineMs:performance.now()+PlaybackPolicy.HLS_STARTUP.cold_deadline_ms,
    dispatches:0,loaders:new Set(),latestFailure:null,
    intentGeneration:attachedPlayer.controlIntentGeneration||0,
    evidenceOrdinal:0,establishedSuspension:null,
    mediaAttachment:attachedPlayer.mediaAttachment,
    retry:{state:'unused',dueMs:null,detail:null,timer:null,intentGeneration:null}};
  attachedPlayer.hlsStartup=startup;
  return {tgt,startup};
}
function constructHls(startup,tgt,video,startAt,observesCurrent){
  observeQualityResourceTimings();
  const attachedPlayer=startup.player;
  const playlistUrl=startup.playlistUrl;
  const StockLoader=Hls.DefaultConfig&&Hls.DefaultConfig.loader;
  const continuous=attachedPlayer.continuousQualityBootstrap
    ?continuousQualityAdapter(attachedPlayer,video,startup.attachment,attachedPlayer.continuousQualityBootstrap):null;
  attachedPlayer.continuousQuality=continuous;
  const hls=new Hls({preferManagedMediaSource:false,
    ...(continuous?{autoStartLoad:false,progressive:false,
      // Plurx owns every reserved rung, including when the viewer chose Auto.
      // hls.js must not clear that manual level and fetch an unreserved
      // companion after a preparation or delivery error.
      preserveManualLevelOnError:true,
      fLoader:continuous.loader(createHlsStartupLoader(StockLoader,startup))}:{}),
    maxBufferLength:tgt.fwd,
    backBufferLength:tgt.back,
    ...(tgt.budgeted?{maxBufferSize:tgt.fwdBytes}:{}),
    ...(StockLoader?{loader:createHlsStartupLoader(StockLoader,startup)}:{}),
    manifestLoadPolicy:PlaybackPolicy.HLS_STARTUP.manifest_load_policy,
    // HLS may be immutable VOD or the bounded sliding recovery presentation.
    // Both use the same finite fragment retry budget: rolling publication
    // advertises only completed objects and keeps removed URLs readable
    // through Grace, so an unbounded client retry would hide a real terminal
    // retirement rather than make a late object safer.
    fragLoadPolicy:vodClientContract().fragLoadPolicy,
    ...(sharedPlaybackActive(attachedPlayer)?sharedHlsLoadPolicies():{}),
    // Told before the first fragment loads, not seeked afterwards. Seeking
    // after attach downloads the opening of the film and throws it away —
    // on a 4K cache hit that is tens of megabytes and several seconds of
    // the viewer watching a spinner to arrive where they already were.
    startPosition:(startAt>0?startAt:-1),
    // `load` rather than a property assignment: hls.js installs its own
    // onreadystatechange *after* this hook runs, so anything set there is
    // overwritten — an added listener coexists with it and sees the body
    // hls.js is about to throw away.
    xhrSetup:x=>{
      if(TOKEN) x.setRequestHeader("authorization","Bearer "+TOKEN);
      x.addEventListener("load",()=>{
        if(!observesCurrent()||x.status<400||x._plurxStartupObserved||x._plurxReconnecting) return;
        const intentGeneration=attachedPlayer.controlIntentGeneration||0;
        const evidence={attachment:attachedPlayer.mediaAttachment,
          intent_generation:intentGeneration,
          resource:/\.m3u8(?:\?|$)/i.test(String(x.responseURL||''))?'manifest':'media',
          request_ordinal:++startup.evidenceOrdinal};
        observeStreamFailureResponse(x,evidence,()=>observesCurrent()
          &&attachedPlayer.controlIntentGeneration===intentGeneration).catch(()=>{});
      });
    }});
  const estimateSeed=PlaybackPolicy.bandwidthSeedBps({
    outgoingEstimateBps:PLAYER&&PLAYER.bandwidthSeedBps,
    priorKbps:PLAYER&&PLAYER.priorKbps
  });
  if(estimateSeed){
    // hls.js exposes this setter so a restart does not throw away the EWMA
    // it just paid to learn. A server prior seeds only the first instance;
    // an outgoing live estimate always wins after that.
    try{ hls.bandwidthEstimate=estimateSeed; }catch(e){}
    PLAYER.bandwidthSeedBps=estimateSeed;
  }
  startup.hls=hls;
  PLAYER.hls=hls;
  if(continuous)continuous.bind(hls,startAt);
  hls.loadSource(playlistUrl);
  hls.attachMedia(video);
  return hls;
}
function wireHlsObservers(hls,startup,video,observesCurrent){
  const attachedPlayer=startup.player;
  const attachment=startup.attachment;
  if(Hls.Events.MANIFEST_LOADING) hls.on(Hls.Events.MANIFEST_LOADING,()=>{
    if(observesCurrent()) startup.manifestState='loading';
  });
  if(Hls.Events.MANIFEST_LOADED) hls.on(Hls.Events.MANIFEST_LOADED,()=>{
    // hls.js parses synchronously inside MANIFEST_LOADED dispatch; our
    // later listener can run after MANIFEST_PARSED. Keep that stronger fact.
    if(observesCurrent()&&startup.manifestState!=='parsed') startup.manifestState='loaded';
  });
  resetPlaybackTransportEvents(video);
  if(Hls.Events.AUDIO_TRACK_SWITCHED) hls.on(Hls.Events.AUDIO_TRACK_SWITCHED,(_,data)=>{
    if(observesCurrent()) splitAudioSwitched(attachedPlayer,hls,data&&data.id);
  });
  hls.on(Hls.Events.ERROR,(_,data)=>{
    if(observesCurrent()&&data&&data.details===Hls.ErrorDetails.AUDIO_TRACK_LOAD_ERROR)
      splitAudioRefused(attachedPlayer,hls,attachedPlayer.requestedAudio&&attachedPlayer.requestedAudio.track);
  });
  // A subtitle chosen before the rendition list arrived is dropped on the
  // floor: `hls.subtitleTrack = n` with no tracks yet sets nothing, and
  // nothing re-applies it. That is one of the ways a viewer selects a
  // subtitle, sees no error, and gets no cues — and it is most likely on
  // the pre-play selection, which is applied at the moment the session
  // opens. Re-apply on the edge where the list becomes real.
  if(Hls.Events.SUBTITLE_TRACKS_UPDATED) hls.on(Hls.Events.SUBTITLE_TRACKS_UPDATED,()=>{
    if(!observesCurrent()) return;
    const p=attachedPlayer;
    if(!p||p.burnedSub!=null||!(p.curSub>=0)) return;
    const ordinal=nativeHlsSubtitleOrdinal(p,p.curSub);
    if(ordinal<0) return;
    try{ if(hls.subtitleTrack!==ordinal) hls.subtitleTrack=ordinal; }catch(err){}
  });
  hls.on(Hls.Events.MANIFEST_PARSED,()=>{
    if(observesCurrent()) startup.manifestState='parsed';
    // A newer native seek still belongs to this attachment. It must not
    // suppress the only play request when the manifest finally arrives.
    if(attachment.current()) applyPlaybackTransportIntent(video,attachedPlayer);
  });
  // Timestamps for the hitch detector to blame things on. A count of hitches
  // says the picture stuttered; only an attribution says which subsystem to
  // fix, and these three are the only things happening on a cadence that
  // could plausibly produce one every few seconds:
  //   flush   hls.js asking the browser to DROP buffered video. It does this
  //           to honour backBufferLength and again whenever the quota bites,
  //           and a removal that lands near the playhead is visible.
  //   frag    a segment boundary — 1.75s apart on this source.
  //   append  new data handed to the SourceBuffer.
  if(Hls.Events.BUFFER_FLUSHING) hls.on(Hls.Events.BUFFER_FLUSHING,(_,d)=>{
    if(!observesCurrent()) return;
    markEvent("flush");
    const p=PLAYER; if(!p||!p.marks) return;
    // How far BEHIND the picture the eviction ended. A few seconds is the
    // interesting case: that is the browser being asked to free memory in
    // the region the decoder is still working in.
    const end=d&&isFinite(d.endOffset)?d.endOffset:null;
    p.marks.flushEdge=end==null?null:+((video.currentTime||0)-end).toFixed(1);
  });
  if(Hls.Events.FRAG_CHANGED) hls.on(Hls.Events.FRAG_CHANGED,()=>{
    if(observesCurrent()) markEvent("frag");
  });
  // The playlist is the only place the real append granularity is written
  // down. TARGETDURATION tracks the longest segment published so far, so a
  // session that later cuts a longer one re-tunes again.
  if(Hls.Events.LEVEL_LOADED) hls.on(Hls.Events.LEVEL_LOADED,(_,d)=>{
    if(!observesCurrent()) return;
    startup.levelState='loaded';
    // A retry that loaded the playlist succeeded. Its earlier 503 is stale
    // now, not after an arbitrary wall-clock TTL; otherwise an unrelated
    // later fatal is confidently mislabeled "Still preparing".
    clearStreamFailureFor(hls);
    const t=d&&d.details&&d.details.targetduration;
    if(t>0) retuneBuffer(t);
    // Feed the reload keeper below: when the playlist last arrived, and
    // whether it is still growing.
    PLAYER._levelAt=performance.now();
    PLAYER._levelLive=!!(d&&d.details&&d.details.live);
  });
  // The largest segment this session has actually appended, in BYTES.
  //
  // Every other figure available before this one is a derivation — seconds
  // times an average bitrate, or a server-side ceiling — and the derivation
  // was wrong by 2x on a real film, because a long segment is long exactly
  // when the picture is cheap. This is the number the quota is charged in,
  // read from the transfer that just happened.
  if(Hls.Events.FRAG_LOADED) hls.on(Hls.Events.FRAG_LOADED,(_,d)=>{
    if(!observesCurrent()) return;
    startup.mediaLoaded=true;
    const stats=d&&((d.frag&&d.frag.stats)||d.stats);
    const b=stats&&(stats.total||stats.loaded);
    const p=PLAYER; if(!p||p.hls!==hls||!(b>0)) return;
    const loading=stats.loading||{};
    const sampleKbps=d.frag&&d.frag.duration>0
      ? PlaybackPolicy.transferSampleKbps({
          loadedBytes:stats.loaded||b,
          loadingStartMs:loading.start,
          loadingEndMs:loading.end
        })
      : null;
    if(sampleKbps&&p.abr){
      const now=performance.now();
      if(d.frag.type==='main') noteCompletedAutoTransfer(p,stats.loaded||b,loading,now,d.networkDetails,d.frag.url,d.frag.duration*1000);
      // The completed fragment's full-load average can include fast bytes
      // from before a cliff. Preserve a fresher within-fragment byte delta
      // until the next request supplies its own measurement.
      const recentProgress=p.abr.recentEstimateSource==='progress'
        &&p.abr.recentEstimateUrl===String(d.frag&&d.frag.url||'')
        &&now-p.abr.recentEstimateAtMs<=3000;
      if(!recentProgress){
        p.abr.recentEstimateKbps=sampleKbps;
        p.abr.recentEstimateAtMs=now;
        p.abr.recentEstimateSource='complete';
        p.abr.recentEstimateUrl=String(d.frag&&d.frag.url||'');
        if(d.frag.type==='main') scheduleUrgentAutoControllerTick(p,sampleKbps,now);
      }
    }
    if(b<=(p.segBytes|0)) return;
    p.segBytes=b;
    retuneBuffer(p.bufSegSecs||((d.frag.duration>0)?d.frag.duration:1), true);
  });
  if(Hls.Events.BUFFER_APPENDED) hls.on(Hls.Events.BUFFER_APPENDED,()=>{
    if(observesCurrent()) markEvent("append");
  });
}
function onHlsError(hls,startup,video,observesCurrent){
  const attachedPlayer=startup.player;
  // Buffer pressure, classified. "It stopped buffering" has four unrelated
  // causes and they need different fixes: the browser refusing more data
  // (quota — the ceiling we cannot raise), an append that failed for another
  // reason, a decode error, or simply nothing arriving. Reporting them as
  // one event would leave the M0 buffer question unanswerable.
  return (_,d)=>{
    if(!observesCurrent()) return;
    // Counted here, but a FATAL one still falls through to the rescue below:
    // hls.js gives up on a segment after `appendErrorMaxRetry`, and a buffer
    // failure that has become terminal is a dead player, not a statistic.
    if(d.details===Hls.ErrorDetails.BUFFER_FULL_ERROR){ reportBufferLimit("quota", d); if(!d.fatal) return; }
    if(d.details===Hls.ErrorDetails.BUFFER_APPEND_ERROR){ reportBufferLimit("append", d); if(!d.fatal) return; }
    if(!d.fatal){
      // The stall family names its mechanism — bufferStalledError,
      // bufferNudgeOnStall, bufferSeekOverHole — and this handler used to
      // drop every non-fatal on the floor. A deterministic 3-second stop
      // at 12.5 s emitted its own explanation into this function on every
      // play, and nothing kept it. First three per kind per session: the
      // first occurrence is the diagnosis, the count is the pattern, and
      // the thousandth would bury both.
      const det=String(d.details||"");
      if(/stall|nudge|hole|gap/i.test(det)){
        const p=PLAYER;
        if(p){
          if(/bufferstallederror/i.test(det)){
            const stallRunway=bufferRunway(video);
            noteAutoStall(p,
              stallRunway<SUPPLY_RUNWAY_SECS?'supply':'decode',p.waitAt);
          }
          p._hlsEvt=p._hlsEvt||{};
          const n=(p._hlsEvt[det]=(p._hlsEvt[det]||0)+1);
          if(n<=3) clientLog(Object.assign({level:"warn",event:"player_event",
            detail:det,
            message:`hls.js ${det}${d.reason?` — ${d.reason}`:""} at ${(video.currentTime||0).toFixed(1)}s (#${n})`},
            playbackContext(), {runway:bufferRunway(video)}));
        }
      }
      return;
    }
    console.warn("[cinema] hls.js fatal",d.type,d.details);
    const paused=PLAYER;
    if(paused&&PlaybackPolicy.parksPausedPlaybackError({wantsPlayback:paused.wantsPlayback,
      sessionId:paused.sessionId,vod:paused.vod,
      networkFailure:d.type===Hls.ErrorTypes.NETWORK_ERROR})){
      // Paused on a rolling session: the pause grace retired it (§9.5). The
      // error is for nobody; stop polling and let Play open the replacement.
      paused.pausedRetirement={sessionId:paused.sessionId};
      try{hls.stopLoad()}catch(e){}
      clientLog(Object.assign({level:"info",event:"paused_retirement",
        detail:"parked:"+String(d.details||d.type),
        message:"paused rolling session failed its playlist — Play reopens at the saved position"},
        playbackContext()));
      return;
    }
    const hlsFailure=playbackControlHlsFatal(d,!!(PLAYER&&PLAYER.started));
    const isMedia=hlsFailure.media_failure;
    const mediaAction=PlaybackPolicy.hlsMediaFatalAction({
      type:d.type,details:d.details,sourceBufferName:d.sourceBufferName||null,
      retryUsed:attachedPlayer.hlsRetryUsed||0,
      itemRecoveries:attachedPlayer.mediaRecoveries||0,
      recoveredAtMs:attachedPlayer.mediaRecoveredAtMs,
      nowMs:performance.now()
    });
    if(mediaAction==="recover"||mediaAction==="swap_audio"){
      attachedPlayer.hlsRetryUsed=(attachedPlayer.hlsRetryUsed||0)+1;
      attachedPlayer.mediaRecoveries=(attachedPlayer.mediaRecoveries||0)+1;
      attachedPlayer.mediaRecoveredAtMs=performance.now();
      clientLog(Object.assign({level:"warn",event:"hls_media_recovery",
        detail:String(d.details||d.type||"media"),message:mediaAction},playbackContext()));
      raisePlaybackSurface("owner_recovery_step",{context:attachedPlayer.started?"attached":"start",
        title:"Recovering the decoder…",detail:"hls.js is repairing the current media attachment"});
      try{
        if(mediaAction==="swap_audio") hls.swapAudioCodec();
        else hls.recoverMediaError();
        return;
      }catch(error){
        clientLog({level:"warn",event:"hls_media_recovery",detail:"call_failed",
          message:String(error&&error.message||error)});
      }
    }
    if(isMedia) startup.decoderFailed=true;
    const controlTrigger=notifyPlaybackControl("failed",hlsFailure.observation);
    clientLog(Object.assign({level:"error",event:"hls_fatal",detail:d.type,message:d.details,
      control_trigger:controlTrigger}, playbackContext()));
    if(finishStallRecovery("failed",String(d.details||d.type||"hls.js fatal error"))){
      showStallRecoveryFailure("hls.js could not resume the stream ("+d.details+").");
      return;
    }
    // The rescue the progressive path has had all along.
    //
    // On this transport the <video> element's own `error` never fires for a
    // media failure: hls.js owns the MediaSource, consumes the failure, and
    // reports it here — so a copy stream this browser's decoder will not
    // take used to end at a toast with the player dead. A fatal media/codec
    // error IS terminal (hls.js retries nothing further unless the app calls
    // recoverMediaError, and a decoder that refused these samples refuses
    // them again), so restart the playback as a transcode at position.
    //
    // Same guards as the <video> rescue, and for the same reasons: only a
    // copy path is rescuable — a transcode already IS the fallback, and
    // re-opening one on its own error is the infinite loop — and only once
    // per item, via the `triedFallback` flag those two share. It lives on
    // PLAYER, which a seek mutates in place and a new item replaces, so
    // "once" means once per item and not once per stream. Network fatals are
    // deliberately left alone: a different encode does not fix an
    // unreachable server, and re-encoding a title because the wifi dropped
    // is the "downgrade on a guess" this whole change refuses to do.
    const fallback=PLAYER && PlaybackPolicy.fallbackAction({
      method:PLAYER.method,
      alreadyTried:PLAYER.triedFallback,
      playbackIsReal:false,
      mediaFailure:isMedia
    });
    if(fallback==='transcode'){
      PLAYER.triedFallback=true;
      const rejection=streamRejectionFacts();
      // `isMedia` is hls.js's own classification, and it is exactly the
      // question the profile sentence needs: a network fatal is not the
      // profile whatever the session was handed.
      const note=streamRejectionNote(rejection,PLAYER.method,d.details,isMedia);
      clientLog(streamRejectionReport(rejection,{detail:d.type,
        message:streamRejectionMessage(rejection,PLAYER.method,d.details,isMedia),
        control_trigger:controlTrigger}));
      raisePlaybackSurface("owner_recovery_step",{
        title:"Stream rejected — switching to transcode…",detail:note});
      startTranscodeFallback("stream-rejected",note);
      return;
    }
    // Say what the server said. This used to be "the server couldn't build
    // this stream — see Settings → Logs" for every cause alike: a producer
    // that exited non-zero, a session superseded by another device, an
    // ffmpeg build with no `subtitles` filter, and — the case that made this
    // a defect rather than a wording problem — a session the server was
    // still successfully starting. The refusal body names which; the
    // overlay is only useful if it repeats that instead of sending someone
    // to a log file on a headless box.
    const startupFailure=hlsStartupIncomplete(PLAYER)&&PLAYER.hlsStartup.latestFailure;
    if(startupFailure&&PlaybackPolicy.hlsStartupResponseAction(startupFailure)==='terminal')
      STREAM_FAILURE=startupFailure;
    const explained=currentStreamFailureOverlay();
    // The class decides whether the picture stops. hls.js has called
    // stopLoad() and the element keeps playing whatever it buffered — up to
    // half a minute of it — so a refusal that is still "not yet" gets an
    // indicator over a moving picture rather than the full screen that used
    // to sit there calling it a failed start (§2.1, closed by §3.3 rows 9-12).
    const where=hlsStartupIncomplete(PLAYER)?"start":PLAYER&&PLAYER.started?"attached":"start";
    const refusal=explained?PlaybackPolicy.classifyStreamFailure({
      status:STREAM_FAILURE.status,code:STREAM_FAILURE.code,context:where}):null;
    if(explained){
      clientLog(Object.assign({level:"error",event:"stream_refused",
        detail:STREAM_FAILURE.code||String(STREAM_FAILURE.status),
        message:explained.detail,control_trigger:controlTrigger}, playbackContext()));
    }
    if(refusal){
      // The site's own decision, not the table's (§3.4).
      const spent=playbackSurfaceSourceIsBlocking(refusal,where);
      if(spent) stopPlayerForExhaustion();
      raisePlaybackSurface(refusal,{context:where,player_stopped:spent,
        title:explained.title,detail:explained.detail,
        position_ms:STREAM_FAILURE.position_ms==null?null:STREAM_FAILURE.position_ms});
      // A "not yet" the server explained is the other half of M5's shared
      // hls.js budget: the picture is still moving, so one reload at the
      // current position is worth a try before the reopen path runs.
      if(explained.retryable
        &&PlaybackPolicy.hlsStartupResponseAction(STREAM_FAILURE)==='retry'
        &&(refusal==="segment_503_not_yet"||hlsStartupIncomplete(PLAYER)))
        scheduleHlsNetworkRetry(video,PLAYER,d);
      toast(explained.retryable?"Still starting…":"Playback failed");
      return;
    }
    // A NETWORK fatal is not the owner out of rungs. hls.js has called
    // stopLoad() and the element still holds everything it buffered — up to
    // half a minute of it — and `persistentWait`'s reopen, with its budget
    // untouched, is the thing that fixes exactly this. Stopping here would
    // throw the buffer away AND tear down the detector that would have used
    // it, so §3.0 does not authorise it: the owner has plenty left to try.
    // Row 13, and the picture keeps playing under an indicator.
    if(!isMedia){
      raisePlaybackSurface("owner_recovery_step",{context:where,
        title:"Reconnecting…",
        detail:"the stream connection failed ("+d.details+") — recovering"});
      // M5: one bounded reload at the current position before the reopen
      // path. The classification above is untouched — this is a retry INSIDE
      // `recovering`, not a new class.
      scheduleHlsNetworkRetry(video,PLAYER,String(d.details||d.type||"network"));
      toast("Reconnecting…");
      return;
    }
    // A media/codec fatal with the rescue ladder spent: a decoder that
    // refused these samples refuses them again, and there is no rung left.
    // Contract §3.4: the owner stops the player, then raises.
    stopPlayerForExhaustion();
    raisePlaybackSurface("owner_stopped",{context:where,player_stopped:true,
      title:explained?explained.title:"Playback failed to start ("+d.details+").",
      detail:explained?explained.detail:"the server couldn't build this stream — see Settings → Logs"});
    toast(explained?"Playback failed":"Playback failed ("+d.details+")");
  };
}
function attachNativeHls(video,playlistUrl,startAt,attachedPlayer,attachment){
  const {startup}=hlsStartupEpisode(attachedPlayer,attachment,playlistUrl,startAt,'native');
  startup.native.video=video;
  attachment.token.nativePositionPending=true;
  if(attachedPlayer.controlFrameRearm)attachedPlayer.controlFrameRearm();
  armNativeHlsDeadline(attachedPlayer,startup);
  attachedPlayer.segSrc=null; attachedPlayer.segTimes=null; attachedPlayer._segIdx=null;
  if(attachedPlayer.wantsPlayback===false) startup.state='paused';
  // The caller still owns pendingOpenAttempt / pendingMediaChange until its
  // attachment continuation settles. Start on the next task, after that
  // handover, rather than cancelling the only fetch before it can dispatch.
  else armNativeHlsReadiness(video,attachedPlayer,startup,0);
}
// Use the current startup episode; no source assignment or decoder fallback
// occurs until the master and selected media playlist have become usable.
function armNativeHlsDeadline(player,episode){
  if(episode.state==='observation_unavailable') return;
  clearTimeout(episode.native.deadlineTimer);
  episode.native.deadlineTimer=setTimeout(()=>{
    episode.native.deadlineTimer=null;
    if(episode.state==='active')
      exhaustHlsStartup(player,'deadline',
        nativeHlsSourceOwner(episode.native.video,player,episode,episode.native.execution));
  },Math.max(0,episode.deadlineMs-performance.now()));
}
// Source-execution authority is independent of presentation observations.
// It names one episode, element, attachment and execution.
function nativeHlsSourceOwner(video,player,episode,execution,mediaEvent=false){
  const attachment=episode?.mediaAttachment,sourceUrl=episode?.native?.sourceUrl;
  const current=()=>{
    if(!episode||episode.transport!=='native'||episode.native.video!==video
      ||document.getElementById('video')!==video
      ||player?.mediaAttachment!==attachment||episode.attachment.token!==attachment
      ||episode.native.execution!==execution||episode.state==='cancelled'
      ||!hlsStartupCurrent(player,episode)||!playbackOwnsAttachedMedia(player,true)) return false;
    if(!mediaEvent) return true; // This execution may still be fetching before assignment.
    if(!episode.native.attached||episode.native.sourceExecution!==execution
      ||!sourceUrl||episode.native.sourceUrl!==sourceUrl) return false;
    try{
      const selected=video.currentSrc||video.getAttribute('src')||video.src;
      return !!selected&&new URL(selected,location.href).href===sourceUrl;
    }catch(error){return false;}
  };
  return Object.freeze({player,video,episode,attachment,execution,current});
}
function nativeHlsCurrent(player,episode,execution,intent){
  return hlsStartupCurrent(player,episode)&&episode.transport==='native'
    &&playbackOwnsAttachedMedia(player,true)
    &&episode.native.execution===execution&&episode.state==='active'
    &&player.wantsPlayback!==false&&(player.controlIntentGeneration||0)===intent;
}
function nativeHlsResourceUrl(uri,parent){
  const origin=new URL(parent,location.href),child=new URL(uri,origin);
  const scope=origin.pathname.slice(0,origin.pathname.lastIndexOf('/')+1);
  if(child.origin!==origin.origin||!child.pathname.startsWith(scope))
    throw Object.assign(new Error('The HLS playlist points outside this session.'),{terminal:true});
  for(const key of ['token']) if(!child.searchParams.has(key)&&origin.searchParams.has(key))
    child.searchParams.set(key,origin.searchParams.get(key));
  return child.href;
}
// Readiness consumes the full VOD timeline, including processed two-second
// windows. Keep a finite media-document budget comparable to the retained
// rendition manifest (4 MiB), plus the bounded acquisition-start tag. A master
// or an error response is a different, small document; init has its own bound.
const NATIVE_HLS_BODY_LIMITS=Object.freeze({playlist:4*1024*1024+72,master:65536,error:65536,init:1048576});
async function nativeHlsFetch(player,episode,url,{init=false,sourceOwner=null}={}){
  const execution=episode.native.execution,intent=player.controlIntentGeneration||0;
  const owner=sourceOwner||nativeHlsSourceOwner(episode.native.video,player,episode,execution);
  const current=()=>owner.current()&&nativeHlsCurrent(player,episode,execution,intent);
  if(!current()) throw Object.assign(new Error('Native readiness was superseded.'),{cancelled:true});
  if(performance.now()>=episode.deadlineMs||(!init&&episode.dispatches>=PlaybackPolicy.HLS_STARTUP.manifest_dispatch_ceiling))
    throw Object.assign(new Error('Native readiness budget exhausted.'),{terminal:true});
  const ordinal=init?++episode.evidenceOrdinal:++episode.dispatches;
  const ctl=new AbortController(),loader={abort:()=>ctl.abort(),destroy:()=>{}};
  episode.loaders.add(loader);
  let timer,abortListener,bodyReader;
  const remaining=Math.min(12000,Math.max(0,episode.deadlineMs-performance.now()));
  const bound=new Promise((_,reject)=>{
    abortListener=()=>{bodyReader?.cancel().catch(()=>{});
      reject(Object.assign(new Error('Native readiness cancelled.'),{cancelled:true}));};
    ctl.signal.addEventListener('abort',abortListener,{once:true});
    timer=setTimeout(()=>{reject(new Error('Native readiness request timed out.'));ctl.abort();},remaining);
  });
  try{
    return await Promise.race([bound,(async()=>{
      const headers=init?{Range:'bytes=0-1048575'}:{};
      if(sharedPlaybackActive(player)&&new URL(url,location.href).origin===location.origin)
        headers["x-plurx-budget-ms"]=String(Math.max(1,Math.floor(remaining)-2000));
      const res=await fetch(url,{signal:ctl.signal,headers,cache:'no-store',redirect:'error'});
      const max=!res.ok?NATIVE_HLS_BODY_LIMITS.error:
        init?NATIVE_HLS_BODY_LIMITS.init:NATIVE_HLS_BODY_LIMITS.playlist;
      if(!res.body?.getReader) throw Object.assign(new Error('Native readiness response has no bounded body.'),{terminal:true});
      const reader=res.body.getReader(),chunks=[];bodyReader=reader;let size=0;
      if(ctl.signal.aborted){reader.cancel().catch(()=>{});throw Object.assign(new Error('Native readiness cancelled.'),{cancelled:true});}
      try{
        while(true){const {done,value}=await reader.read();if(done) break;
          size+=value.byteLength;if(size>max) throw Object.assign(new Error('Native readiness body exceeds its byte limit.'),{terminal:true});
          chunks.push(value);
        }
      }finally{reader.cancel().catch(()=>{});}
      if(!current()) throw Object.assign(new Error('Native readiness was superseded.'),{cancelled:true});
      const bytes=new Uint8Array(size);let at=0;for(const chunk of chunks){bytes.set(chunk,at);at+=chunk.byteLength;}
      if(!res.ok){
        const text=new TextDecoder().decode(bytes);
        if(sharedPlaybackActive(player)){
          let body=null;
          try{ body=JSON.parse(text); }catch(e){}
          if(res.status===410&&body?.code==="session_ended"){
            endSharedPlayback(player);
            throw Object.assign(new Error("Session ended"),{cancelled:true});
          }
          const delay=[429,503].includes(res.status)?sharedReconnectDelay(body,res.headers.get("Retry-After")):null;
          if(delay!=null){
            showSharedRecovery(player,"native",true);
            throw Object.assign(new Error("Shared readiness deferred"),{sharedDelay:delay});
          }
        }
        const failure=noteStreamFailure(res.status,text,{attachment:episode.mediaAttachment,
          resource:init?'native_init':'native_readiness',request_ordinal:ordinal});
        episode.latestFailure=failure||{status:res.status,message:`HLS readiness returned HTTP ${res.status}.`};
        throw Object.assign(new Error(episode.latestFailure.message||'The stream is not ready.'),{
          terminal:res.status<500||PlaybackPolicy.hlsStartupResponseAction(episode.latestFailure)==='terminal'});
      }
      if(init){
        // Init availability is transfer evidence, never sample decode proof.
        const mime=String(res.headers.get('content-type')||'');
        const box=String.fromCharCode(...bytes.slice(4,8));
        if(!size||/json|html/.test(mime)||bytes.length<8||!['ftyp','moov'].includes(box))
          throw Object.assign(new Error('The initialization response was not media.'),{terminal:true});
        return {bytes,url:res.url||url};
      }
      const text=new TextDecoder().decode(bytes);
      if(!text.trimStart().startsWith('#EXTM3U'))
        throw Object.assign(new Error('The HLS readiness response is not a playlist.'),{terminal:true});
      // The initial URL can itself be a scalar media playlist. Classify from
      // its grammar before applying the smaller master budget, not its URL.
      if(size>NATIVE_HLS_BODY_LIMITS.master&&/^#EXT-X-(?:I-FRAME-)?STREAM-INF:/m.test(text))
        throw Object.assign(new Error('Native readiness master exceeds its byte limit.'),{terminal:true});
      return {text,url:res.url||url};
    })()]);
  }finally{clearTimeout(timer);ctl.signal.removeEventListener('abort',abortListener);ctl.abort();episode.loaders.delete(loader);}
}
function nativeHlsAttributes(line){
  const values=Object.create(null);
  const fields=line.slice(line.indexOf(':')+1);
  const attr=/([A-Z0-9-]+)=(?:"([^"]*)"|([^",]+))(?:,|$)/gy;
  for(let offset=0;offset<fields.length;){
    attr.lastIndex=offset;
    const match=attr.exec(fields);
    if(!match||Object.hasOwn(values,match[1]))
      throw Object.assign(new Error('The HLS master has invalid attributes.'),{terminal:true});
    values[match[1]]=match[2]??match[3];
    offset=attr.lastIndex;
  }
  return values;
}
function nativeHlsTimeline(media){
  const times=parseSegTimes(media.text);
  if(!times.length||!times.every(time=>Number.isFinite(time)&&time>0))
    throw Object.assign(new Error('The media playlist contains no usable segments.'),{terminal:true});
}
async function nativeHlsPlaylists(player,episode,sourceOwner){
  episode.manifestState='loading';
  const master=await nativeHlsFetch(player,episode,tok(episode.playlistUrl),{sourceOwner});
  let media=master,audio=null,renditions=[],defaultAudio=null;
  const lines=master.text.split(/\r?\n/).map(line=>line.trim());
  const variants=lines.map((line,i)=>line.startsWith('#EXT-X-STREAM-INF:')?i:-1).filter(i=>i>=0);
  if(variants.length){
    if(variants.length!==1) throw Object.assign(new Error('Native readiness requires one session video variant.'),{terminal:true});
    const uri=lines[variants[0]+1];
    if(!uri||uri.startsWith('#')) throw Object.assign(new Error('The HLS master has no selected media URI.'),{terminal:true});
    const {AUDIO:group}=nativeHlsAttributes(lines[variants[0]]);
    let audioUri=null;
    if(group){
      episode.native.hasSeparateAudio=true;
      const choices=lines.filter(line=>line.startsWith('#EXT-X-MEDIA:')).map(nativeHlsAttributes)
        .filter(attrs=>attrs.TYPE==='AUDIO'&&attrs['GROUP-ID']===group);
      const defaults=choices.filter(row=>row.DEFAULT==='YES');
      renditions=choices.map(row=>({
        stable:row['STABLE-RENDITION-ID'],name:row.NAME,language:row.LANGUAGE,uri:row.URI,
      }));
      const identities=new Set(renditions.map(row=>row.stable));
      if(defaults.length!==1||identities.size!==renditions.length
        ||renditions.some(row=>!/^a[0-9]+$/.test(row.stable||'')||!row.name||!row.uri))
        throw Object.assign(new Error('The HLS master has an ambiguous audio group.'),{terminal:true});
      for(const row of renditions) row.uri=nativeHlsResourceUrl(row.uri,master.url);
      audioUri=nativeHlsResourceUrl(defaults[0].URI,master.url);
      defaultAudio=defaults[0]['STABLE-RENDITION-ID'];
    }
    const videoUri=nativeHlsResourceUrl(uri,master.url);
    if(audioUri===videoUri) throw Object.assign(new Error('The HLS audio URI matches the video URI.'),{terminal:true});
    media=await nativeHlsFetch(player,episode,videoUri,{sourceOwner});
    if(audioUri){
      audio=await nativeHlsFetch(player,episode,audioUri,{sourceOwner});
      nativeHlsTimeline(audio);
    }
  }
  nativeHlsTimeline(media);
  episode.manifestState='parsed';
  return {...media,audio,renditions,defaultAudio};
}
function nativeRenditionForTrack(choices,track,tracks){
  const exact=choices.find(row=>track.id===row.stable);
  if(exact) return exact;
  if(!track.label||tracks.filter(other=>other.label===track.label).length!==1) return null;
  const named=choices.filter(row=>row.name===track.label);
  return named.length===1?named[0]:null;
}
function observeNativeAudio(video,player,episode){
  const list=video.audioTracks;
  if(!list?.addEventListener||!episode.native.audioRenditions?.length) return;
  const owner=nativeHlsSourceOwner(video,player,episode,episode.native.execution,true);
  if(!owner.current()) return;
  if(episode.native.audioList!==list){
    const observed=()=>{
      if(!owner.current()) return;
      const tracks=Array.from(list),enabled=tracks.filter(track=>track.enabled);
      const rendition=track=>nativeRenditionForTrack(episode.native.audioRenditions,track,tracks);
      const selected=enabled.length===1?rendition(enabled[0]):null;
      const first=episode.native.defaultAudio;
      if(first&&selected?.stable!==first){
        const matches=tracks.filter(track=>rendition(track)?.stable===first);
        if(matches.length===1) for(const track of tracks) track.enabled=track===matches[0];
        return;
      }
      if(!selected) return;
      episode.native.defaultAudio=null;
      const ordinal=player.audio?.findIndex(track=>'a'+track.index===selected.stable)??-1;
      player.selectedAudioRendition=selected.stable;
      if(ordinal>=0&&ordinal!==player.curAudio){
        if(typeof aiCaptionRetirePlayback==='function') aiCaptionRetirePlayback();
        if(typeof translationRetire==='function') translationRetire('audio changed');
        player.curAudio=ordinal;
        player.mediaAttachment.audioOrdinal=player.audio[ordinal].index;
        if(typeof externalTimingAudioChanged==='function') externalTimingAudioChanged(player);
        if(!first&&typeof rememberPlaybackSelection==='function') rememberPlaybackSelection('audio',player.audio[ordinal].index);
        if(typeof renderPlayerInfo==='function') renderPlayerInfo();
      }
    };
    episode.native.audioList?.removeEventListener('change',episode.native.audioListener);
    episode.native.audioList?.removeEventListener('addtrack',episode.native.audioListener);
    episode.native.audioList=list;
    episode.native.audioListener=observed;
    list.addEventListener('change',observed);
    list.addEventListener('addtrack',observed);
  }
  episode.native.audioListener?.();
}
function selectNativeAudio(video,player,index){
  const episode=player.hlsStartup,list=video.audioTracks,wanted=player.audio?.[index];
  if(episode?.transport!=='native'||!list||!wanted||!episode.native.audioRenditions?.length
    ||episode.native.defaultAudio
    ||!nativeHlsSourceOwner(video,player,episode,episode.native.execution,true).current()) return false;
  const tracks=Array.from(list),matches=tracks.filter(track=>
    nativeRenditionForTrack(episode.native.audioRenditions,track,tracks)?.stable==='a'+wanted.index);
  if(matches.length!==1) return false;
  observeNativeAudio(video,player,episode);
  for(const track of tracks) track.enabled=track===matches[0];
  return true;
}
function armNativeHlsReadiness(video,player,episode,delayMs){
  clearTimeout(episode.retry.timer);
  const wait=delayMs??Math.min(4000,1000*2**Math.min(episode.native.retries++,2));
  episode.retry.timer=setTimeout(()=>{
    episode.retry.timer=null;
    if(hlsStartupCurrent(player,episode)&&episode.state==='active')
      runNativeHlsReadiness(video,player,episode).catch(()=>{});
  },Math.min(wait,Math.max(0,episode.deadlineMs-performance.now())));
}
// Reuse the attachment's authority owner after every asynchronous readiness
// boundary. A retired session must never be reloaded or codec-rescued.
function nativeHlsRecoverAuthority(video,player,episode,execution,sourceOwner){
  const owner=sourceOwner||nativeHlsSourceOwner(video,player,episode,execution);
  if(!owner.current()||!['active','paused'].includes(episode.state)) return false;
  return recoverServingFencedAttachment(video,player,owner);
}
function nativeHlsAuthenticationRefused(player,episode,sourceOwner){
  const failure=episode.latestFailure;
  if(!sourceOwner.current()||![401,403].includes(failure?.status)) return false;
  // Cancel startup work before handing the typed refusal to the existing
  // authentication surface, which owns Sign in / Close in every context.
  cancelHlsStartup(player,'authentication_refused');
  return showSessionOpenFailure({streamFailure:failure},'start');
}
async function runNativeHlsReadiness(video,player,episode){
  if(episode.native.busy||episode.state!=='active'||!hlsStartupCurrent(player,episode)) return;
  const execution=episode.native.execution,intent=player.controlIntentGeneration||0;
  const sourceOwner=nativeHlsSourceOwner(video,player,episode,execution);
  if(performance.now()>=episode.deadlineMs) return exhaustHlsStartup(player,'deadline',sourceOwner);
  // An asynchronous handover may still be pending at the first wakeup.
  // Retain one bounded retry under the original deadline; do not dispatch
  // for a player that does not yet own the media, or abandon its startup.
  if(!playbackOwnsAttachedMedia(player,true)) return armNativeHlsReadiness(video,player,episode);
  if(!sourceOwner.current()) return;
  const readinessAt=performance.now();
  episode.native.busy=true;
  try{
    const media=await nativeHlsPlaylists(player,episode,sourceOwner);
    if(nativeHlsRecoverAuthority(video,player,episode,execution,sourceOwner)) return;
    if(!sourceOwner.current()||!nativeHlsCurrent(player,episode,execution,intent)) return;
    if(player.sharedRecovery) showSharedRecovery(player,"native",false);
    player.segSrc=media.url;player.segTimes=parseSegTimes(media.text);player._segIdx=null;
    episode.native.audioRenditions=media.renditions;
    episode.native.defaultAudio=media.defaultAudio;
    player.selectedAudioRendition=null;
    clearStreamFailure();episode.latestFailure=null;
    player.controlRenderOverride=null;
    const expectedSource=new URL(tok(episode.playlistUrl),location.href).href;
    const go=()=>{
      if(!video.currentSrc||new URL(video.currentSrc,location.href).href!==expectedSource||video.readyState<1)return;
      video.removeEventListener('loadedmetadata',go);episode.native.metadataListener=null;
      observeNativeAudio(video,player,episode);
      if(hlsStartupCurrent(player,episode)&&playbackOwnsAttachedMedia(player,true)&&episode.native.execution===execution
        &&['active','paused'].includes(episode.state))
        applyPlaybackAttachmentPosition(video,player,episode.attachment,episode.startAt);
    };
    episode.native.metadataListener=go;video.addEventListener('loadedmetadata',go);
    episode.native.frameBaseline=video.getVideoPlaybackQuality?.().totalVideoFrames||0;
    episode.native.attached=true;
    clientLog(Object.assign({level:'info',event:'native_hls_readiness',
      execution,dispatches:episode.dispatches,
      elapsed_ms:Math.round(performance.now()-episode.startedAt),
      readiness_ms:Math.round(performance.now()-readinessAt),
      remaining_ms:Math.max(0,Math.round(episode.deadlineMs-performance.now())),
      message:'Current master and selected media playlist are ready; attaching native HLS.'},playbackContext()));
    episode.native.sourceUrl=expectedSource;episode.native.sourceExecution=execution;
    setPlaybackMediaSource(video,tok(episode.playlistUrl));
    applyPlaybackTransportIntent(video,player);
  }catch(error){
    if(nativeHlsRecoverAuthority(video,player,episode,execution,sourceOwner)) return;
    if(!sourceOwner.current()||!nativeHlsCurrent(player,episode,execution,intent)) return;
    if(nativeHlsAuthenticationRefused(player,episode,sourceOwner)) return;
    if(error.sharedDelay!=null){
      if(performance.now()+error.sharedDelay>=episode.deadlineMs) finishSharedOutage(player);
      else armNativeHlsReadiness(video,player,episode,error.sharedDelay);
      return;
    }
    if(error.terminal){
      if(await retryNativeMuxed(player,episode,sourceOwner)) return;
      episode.latestFailure=episode.latestFailure||{message:error.message};
      exhaustHlsStartup(player,'native_readiness_refused',sourceOwner);
    }
    else if(!error.cancelled) armNativeHlsReadiness(video,player,episode);
  }finally{
    episode.native.busy=false;
    // A pause can abort a request while Resume has already arrived. Join its
    // settlement before scheduling another fetch, retaining the same clock.
    if(episode.state==='active'&&!episode.native.attached
      &&hlsStartupCurrent(player,episode)&&(player.controlIntentGeneration||0)!==intent)
      armNativeHlsReadiness(video,player,episode);
  }
}
async function retryNativeMuxed(player,episode,owner){
  if(!episode.native.hasSeparateAudio||player.nativeMuxedStartupRetried||!owner.current()
    ||typeof requestPlaybackMediaChange!=='function') return false;
  player.nativeMuxedStartupRetried=true;
  const copyHls=player.method!=='transcode'&&!!player.copyHls;
  if(!copyHls&&player.method!=='transcode') return false;
  return await requestPlaybackMediaChange(player,{method:player.method,copyHls,splitAudio:false,
    reason:'native_muxed_startup'});
}
async function classifyNativeHlsError(video,player,code,message,sourceOwner=null){
  const episode=player&&player.hlsStartup;
  if(!episode||episode.transport!=='native'||episode.native.video!==video
    ||!episode.native.attached||![3,4].includes(code)
    ||episode.state==='presenting'||!hlsStartupCurrent(player,episode)) return false;
  const owner=sourceOwner||nativeHlsSourceOwner(video,player,episode,episode.native.execution,true);
  if(!owner.current()) return false;
  if(episode.state==='observation_unavailable'){
    // A real element rejection remains authoritative after the observation
    // deadline. It must not be swallowed by the concluded sensor outcome.
    episode.decoderFailed=true;
    episode.latestFailure={message:message||'The native decoder rejected the stream.'};
    return exhaustHlsStartup(player,'native_media_error',owner);
  }
  if(episode.native.classifying) return true;
  if(episode.state==='paused'||player.wantsPlayback===false){
    episode.native.pendingError={code,message,execution:episode.native.execution};return true;
  }
  episode.native.classifying=true;
  const execution=episode.native.execution,intent=player.controlIntentGeneration||0;
  const current=()=>owner.current()&&nativeHlsCurrent(player,episode,execution,intent);
  try{
    const media=await nativeHlsPlaylists(player,episode,owner);
    if(nativeHlsRecoverAuthority(video,player,episode,execution,owner)) return true;
    if(!current()) throw Object.assign(new Error('Native classification was superseded.'),{cancelled:true});
    for(const member of [media,media.audio].filter(Boolean)){
      const init=/^#EXT-X-MAP:.*?URI="([^"]+)"/m.exec(member.text);
      if(!init) throw Object.assign(new Error('The native init shape could not be verified.'),{terminal:true});
      await nativeHlsFetch(player,episode,nativeHlsResourceUrl(init[1],member.url),{init:true,sourceOwner:owner});
    }
    if(nativeHlsRecoverAuthority(video,player,episode,execution,owner)) return true;
    if(!current()) return true;
    if(!episode.native.reloadUsed){
      episode.native.reloadUsed=true;episode.native.execution++;
      abortHlsStartupLoaders(episode,true);episode.native.attached=false;
      player.controlRenderOverride=null;
      player.internalMediaReset=true;pausePlaybackInternally(video,'native_reload');
      video.removeAttribute('src');video.load();resetPlaybackTransportEvents(video);
      runNativeHlsReadiness(video,player,episode).catch(()=>{});
      return true;
    }
    if(await retryNativeMuxed(player,episode,owner)) return true;
    if(!current()) return true;
    if(player.triedFallback) return exhaustHlsStartup(player,'fallback_spent',owner);
    if(!qualityCatalogSelectionCurrent(player)||!Array.isArray(player.qualityCandidates)){
      episode.latestFailure={message:'The compatible route could not be verified for this selection.'};
      return exhaustHlsStartup(player,'compatible_route_unverified',owner);
    }
    const encode=player.qualityCandidates.some(row=>row?.route==='encode'&&row.decoder_compatible===true);
    if(!encode){episode.latestFailure={message:'No compatible encode route is available for this selection.'};
      return exhaustHlsStartup(player,'candidate_encode_route_unavailable',owner);}
    player.triedFallback=true;
    const evidence=video.readyState>=1||video.videoWidth>0
      ||(video.getVideoPlaybackQuality?.().totalVideoFrames||0)>episode.native.frameBaseline;
    const note=evidence?'Native rejection after media readiness.':'Native rejection unverified, refused before decode.';
    notifyPlaybackControl('failed');clearStall();
    clientLog(Object.assign({level:'warn',event:'native_hls_rejected',code,
      message:note+(message?' '+message:'')},playbackContext()));
    startTranscodeFallback('stream-rejected',note);
    return true;
  }catch(error){
    if(nativeHlsRecoverAuthority(video,player,episode,execution,owner)) return true;
    if(!current()){
      if(owner.current()
        &&['paused','active'].includes(episode.state))
        episode.native.pendingError={code,message,execution};
      return true;
    }
    if(nativeHlsAuthenticationRefused(player,episode,owner)) return true;
    if(error.terminal){
      if(await retryNativeMuxed(player,episode,owner)) return true;
      episode.latestFailure=episode.latestFailure||{message:error.message};
      exhaustHlsStartup(player,'native_readiness_refused',owner);
    }
    else if(!error.cancelled){
      episode.native.execution++;episode.native.attached=false;
      abortHlsStartupLoaders(episode,true);
      player.internalMediaReset=true;pausePlaybackInternally(video,'native_readiness');
      video.removeAttribute('src');video.load();resetPlaybackTransportEvents(video);
      armNativeHlsReadiness(video,player,episode);
    }
    return true;
  }finally{
    episode.native.classifying=false;
    const pending=episode.native.pendingError;
    if(pending&&pending.execution===episode.native.execution&&episode.state==='active'
      &&hlsStartupCurrent(player,episode)&&playbackOwnsAttachedMedia(player,true)&&player.wantsPlayback!==false){
      episode.native.pendingError=null;
      classifyNativeHlsError(video,player,pending.code,pending.message).catch(()=>{});
    }
  }
}
