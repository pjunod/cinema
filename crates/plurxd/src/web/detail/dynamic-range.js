"use strict";
// ---- dynamic range: source, delivered format and display evidence ----------
// MEDIA-BADGES-PLAN.md §2. The chip above answers "what is this file?"; during
// playback the viewer is asking "what am I getting?", and those two answers
// differ constantly — a DV disc remux tone-mapped to an SDR H.264 transcode
// still showed a full-colour "DV P7".
//
// Use the browser's video presentation capability and retain the general
// display query for browsers that expose only that answer. The badge and the
// player share these signals. Neither query observes presented pixels.
function displayIsHdr(){
  try{
    return !!(window.matchMedia && (
      window.matchMedia("(video-dynamic-range: high)").matches ||
      window.matchMedia("(dynamic-range: high)").matches));
  }
  catch(e){ return false; }
}
// The coarse grade of a source, in the server's own vocabulary, so source and
// `delivered_dynamic_range` compare by string equality. hdrChip accepts a file
// whose `hdr` was never set but whose `hdr_format` names a grade, so this has
// to read both.
function sourceDynamicRange(f){
  const s=f.hdr_format||"";
  if(f.hdr==='dolby_vision'||/dolby/i.test(s)) return 'dolby_vision';
  if(f.hdr) return f.hdr;
  if(/hlg/i.test(s)) return 'hlg';
  return s?'hdr10':null;                                 // "HDR10+" / "HDR10"
}
// The source's Dolby Vision profile as a number.
//
// Column first, label second — the same order `playback::dolby_vision_profile`
// asks on the server, and it has to be the same order: the delivered profile
// beside it is derived from the column, so reading the label here would let a
// row whose two disagree invent an arrow ("DV P7 → DV P8") over a stream
// nothing converted. The label stays as the fallback for rows scanned before
// the columns existed.
//
// Null means no profile is known — a pre-column row, or a file that is not
// Dolby Vision — in which case there is nothing to compare against and the
// chip stays as it was rather than guessing.
function sourceDolbyVisionProfile(f){
  const column=f&&f.dolby_vision&&f.dolby_vision.profile;
  if(column) return Number(column);
  const m=/profile\s*(\d+)/i.exec((f&&f.hdr_format)||"");
  return m?Number(m[1]):null;
}
const RANGE_SHORT={dolby_vision:'DV',hdr10plus:'HDR10+',hdr10:'HDR10',hlg:'HLG',sdr:'SDR'};
const RANGE_LONG={dolby_vision:'Dolby Vision',hdr10plus:'HDR10+',hdr10:'HDR10',hlg:'HLG',sdr:'SDR'};
// HDR10+ is an attribute of an "hdr10" delivery, not a grade of its own: the
// server's `delivered_hdr10plus` sits beside `delivered_dynamic_range` as the
// Dolby Vision profile does beside "dolby_vision", and says whether the
// dynamic metadata rides on the HDR10 picture. Anything else is no answer.
function hdr10PlusAttribute(value){
  return ['copied','carried','generated','not_carried'].includes(value)?value:null;
}
// The grade a label names: "hdr10plus" for an HDR10 delivery that carries it.
// The grade itself stays "hdr10" everywhere a decision branches on it.
function hdr10PlusLabelRange(range,attribute){
  const known=hdr10PlusAttribute(attribute);
  return range==='hdr10'&&known&&known!=='not_carried'?'hdr10plus':range;
}
// The server's reason string already says *why* ("Dolby Vision metadata
// removed for this device; compatible HDR base kept") — better than anything
// this file could invent. Only borrow one that is actually about the picture.
function dynamicRangeReason(){
  try{
    if(typeof PLAYER==='undefined'||!PLAYER||!PLAYER.reasons) return null;
    return PLAYER.reasons.find(r=>r&&/dolby vision|hdr/i.test(r))||null;
  }catch(e){ return null; }
}
// (Source file, server-reported delivery, live browser capability) → badge.
// Arrows describe the delivered grade/profile; CSS never supplies a rendered
// grade. Ordinary browsers expose no observation of the actual display output.
// Missing delivery keeps the source-only chip rather than inventing a stream.
function dynamicRangeBadge(f, delivered, displayHdr, deliveredDvProfile, deliveredHdr10Plus){
  f=f||{};
  const chip=hdrChip(f); if(!chip) return null;
  let source=sourceDynamicRange(f);
  const lit={cls:chip.cls, text:chip.text, base:chip.text, arrow:null, full:chip.full,
    aria:chip.full||chip.text, panel:RANGE_LONG[source]||chip.text,
    off:false, source, rendered:null};
  if(!delivered) return lit;
  // With an answer about HDR10+, compare HDR10+ to HDR10+: a copied title is
  // unchanged, and one whose re-encode dropped the metadata is not. Without
  // one, both sides stay the coarse grade they always were.
  const hdr10plus=hdr10PlusAttribute(deliveredHdr10Plus);
  if(hdr10plus){
    if(f.hdr_format==='HDR10+'&&source==='hdr10') source='hdr10plus';
    delivered=hdr10PlusLabelRange(delivered,hdr10plus);
  }
  const capability=displayHdr?"browser reports HDR capability":"browser has not reported HDR capability";
  const output="display output unverified";
  const grade=RANGE_LONG[delivered]||String(delivered).toUpperCase();
  const profile=delivered==='dolby_vision'&&deliveredDvProfile
    ?` Profile ${deliveredDvProfile}`:"";
  const delivery=`Delivered ${grade}${profile}`;
  const evidence=`${delivery} · ${output} · ${capability}`;
  if(delivered===source){
    const sourceDv=sourceDolbyVisionProfile(f);
    if(source==='dolby_vision'&&deliveredDvProfile&&sourceDv&&deliveredDvProfile!==sourceDv){
      const arrow=`DV P${deliveredDvProfile}`;
      return {...lit,text:`${chip.text} → ${arrow}`,arrow,
        full:`${chip.full} — ${evidence} (converted for this browser)`,
        aria:`Dolby Vision Profile ${sourceDv}; ${evidence}`,
        panel:`${evidence} — converted for this browser`};
    }
    return {...lit,full:`${chip.full||chip.text} — ${evidence}`,
      aria:`${chip.full||chip.text}; ${evidence}`,panel:evidence};
  }
  // A server delivery change can explain a conversion; a CSS answer cannot.
  const note=dynamicRangeReason()||(delivered==='sdr'
    ?`tone-mapped from ${RANGE_LONG[source]||'the source grade'}`
    :source==='dolby_vision'?"Dolby Vision removed for this browser"
    :source==='hdr10plus'?"HDR10+ dynamic metadata not carried":null);
  const arrow=RANGE_SHORT[delivered]||String(delivered).toUpperCase();
  return {...lit,text:`${chip.text} → ${arrow}`,arrow,
    full:`${chip.full||chip.text} — ${evidence}${note?` (${note})`:""}`,
    aria:`${RANGE_LONG[source]||chip.text}; ${evidence}`,
    panel:`${evidence}${note?` — ${note}`:""}`,off:true};
}
// The badge for whatever this player is doing right now.
//
// One reader of `PLAYER`, so the four surfaces that paint the chip — the fact
// badges, the play overlay, the stats panel and the debug ledger — cannot pass
// `dynamicRangeBadge` three of its four arguments between them. Dropping one
// silently degrades the chip to the state it had before that argument existed,
// which is a correct-looking badge for the wrong delivery.
function effectiveHdrProcessing(report,generation,delivered){
  const sdr=delivered==='sdr'&&report?.sdr_processed===true&&report?.hdr10_enhanced===false;
  const p81=delivered==='dolby_vision'&&report?.profile81_reconstructed===true
    &&report.hdr10_enhanced===false&&report.sdr_processed!==true&&report.fel_contributed===true;
  const hdr10=delivered==='hdr10'&&report?.hdr10_enhanced===true&&report.sdr_processed!==true;
  if(!report||(!sdr&&!p81&&!hdr10)||typeof report.fel_contributed!=='boolean'
    ||typeof generation!=='string'||report.generation!==generation
    ||!/^([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$/i.test(generation)
    ||!Array.isArray(report.applied_operations)||!report.applied_operations.length
    ||report.applied_operations.length>16
    ||!report.applied_operations.every(op=>typeof op==='string'?op.length>0&&op.length<=64
      :op&&typeof op==='object'&&Object.keys(op).length===1
        &&op.DisplayTargetMapping&&Object.keys(op.DisplayTargetMapping).length===1
        &&(sdr?[100]:[400,500,600,800,1000,1400,1600,2000,2500,3000,4000,5000]).includes(op.DisplayTargetMapping.nits))
    ||sdr&&(!report.applied_operations.includes('Bt709Gamma24Conversion')||!report.applied_operations.some(op=>op?.DisplayTargetMapping?.nits===100))
    ||p81&&(!report.applied_operations.includes('LinearNlqResidual')||report.applied_operations.some(op=>op?.DisplayTargetMapping))) return null;
  return report;
}
function effectiveProcessingDetail(report){
  const names={PolynomialReshape:'RPU polynomial mapping',MmrReshape:'RPU MMR mapping',
    RpuColorConversion:'RPU color conversion',TargetMapping:'target mapping',CreativeTrimApplication:'creative trims'};
  const metadata=report.applied_operations.map(op=>names[op]).filter(Boolean).join(', ');
  return `${report.sdr_processed?`Dolby Vision–processed SDR (BT.709 gamma 2.4, ${report.applied_operations.includes('CreativeTrimApplication')?'creative trims applied':report.creative_trims_partial===true?'creative trims on some shots':'L1 only'})`:'Dolby Vision–enhanced HDR10'} · FEL used: ${report.fel_contributed?'yes':'no'}${metadata?` · Applied: ${metadata}`:''}`;
}
function clearEffectiveProcessing(p,keepEnhancementStatus=false){
  if(!p) return;
  const changed=!!p.effectiveProcessing||!!p.processingSkip||(!keepEnhancementStatus&&!!p.enhancementStatus);
  p.effectiveProcessing=null;
  p.processingSkip=null;
  if(!keepEnhancementStatus){
    p.enhancementStatus=null;
    p.enhancementStatusIntent=null;
  }
  if(changed&&typeof PLAYER!=='undefined'&&p===PLAYER&&typeof renderPlayerInfo==='function') renderPlayerInfo();
}
// The Dolby Vision enhancement the server says this session's picture carries
// (StartResponse.enhancement, crates/plurx-core/src/playback/enhancement.rs).
// The server computes it so every client renders the same pills and lines
// rather than reconstructing the delivery route; this only refuses what it
// cannot render. Absent (no Dolby Vision, an old server) is null; an SDR
// play has details and no active badges.
function playbackEnhancementFromWire(raw){
  const known=['FEL','RPU','DYN'];
  if(!raw||typeof raw!=='object'||!Array.isArray(raw.active)||!Array.isArray(raw.details)) return null;
  const active=[...new Set(raw.active.filter(badge=>known.includes(badge)))];
  // A detail line for a badge this client has no pill for (a newer server's
  // enhancement) still says something true, so the Playback info row keeps its
  // text; only the pills are limited to the badges `known` lists.
  const details=raw.details.filter(d=>d&&typeof d.badge==='string'&&typeof d.text==='string'
    &&d.text.length>0&&d.text.length<=240).map(d=>({badge:d.badge,active:d.active===true,text:d.text}));
  // The Dolby Vision metadata row of an unprocessed delivery rides along
  // unread; playerDvRows checks it when it is shown.
  const dv_metadata=raw.dv_metadata&&typeof raw.dv_metadata==='object'?raw.dv_metadata:null;
  // Full or minimal, as the server's complete-title scan classified the layer.
  const el_kind=['fel','mel'].includes(raw.el_kind)?raw.el_kind:null;
  return {active,details,requires_effective_processing:raw.requires_effective_processing===true,dv_metadata,el_kind};
}
// A late optional-upgrade refusal belongs only to the session generation
// that attempted it; it changes explanation text, never enhancement badges.
function processingSkipFromWire(raw,generation){
  return raw&&raw.generation===generation&&typeof generation==='string'&&generation.length>0
    &&typeof raw.reason==='string'&&raw.reason.trim().length>0&&[...raw.reason].length<=512
    &&!/[\u0000-\u001f\u007f-\u009f]/.test(raw.reason)?raw:null;
}
// The pending upgrade's stage (control `enhancement_status`, docs/API.md §10):
// what the player's one chip and its stage timeline show. Current generation
// only; anything this client cannot render is dropped, never guessed.
const ENHANCEMENT_STAGES=["first_frame","qualifying","preparing","declined"];
function enhancementStatusFromWire(raw,generation){
  if(!raw||typeof generation!=="string"||!generation||raw.generation!==generation) return null;
  if(!ENHANCEMENT_STAGES.includes(raw.stage)) return null;
  if(raw.reason!=null&&(typeof raw.reason!=="string"||!raw.reason.trim()||[...raw.reason].length>512)) return null;
  const blocking=raw.blocking&&["job","slot_trial","awaiting_first_frame"].includes(raw.blocking.type)?raw.blocking:null;
  return {stage:raw.stage,reason:raw.reason||null,reason_code:raw.reason_code||null,blocking};
}
function nextEnhancementStatus(previous,status,processing,expectsFel,acceptedReply=false){
  if(processing&&(!expectsFel||processing.fel_contributed===true)) return null;
  // A successful reply can retire a wait that never reached preparation,
  // including one for capacity, whose reason no longer holds.
  // Preparing can span publication and the later presentation receipt.
  if(acceptedReply&&!status&&(previous?.stage==="first_frame"||previous?.stage==="qualifying"
    ||previous?.reason_code==="capacity_busy")) return null;
  // A server preparation update can arrive after this browser refused the
  // same handoff. A newly accepted offer sets its own status directly.
  if(previous?.stage==="declined"&&previous.client_decline&&status?.stage!=="declined") return previous;
  return status||previous||null;
}
function preparedEnhancementPending(enhancement){
  return !!enhancement&&(enhancement.requires_effective_processing||enhancement.active.includes("FEL"));
}
function setPlayerEnhancementStatus(p,status){
  p.enhancementStatus=status;
  p.enhancementStatusIntent=status?(p.controlIntentGeneration||0):null;
  if(typeof PLAYER!=="undefined"&&p===PLAYER&&typeof renderPlayerInfo==="function") renderPlayerInfo();
}
const PREPARED_ENHANCEMENT_FAILURES={
  offer_expired:"The enhanced stream was not ready before the server's time limit for it.",
  offer_unbound:"The enhanced stream offered for this shared playback could not be accepted.",
  attach_failed:"The browser could not attach the enhanced stream.",
  playlist_parse_error:"The browser could not read the enhanced stream’s playlist.",
  manifest_error:"The browser could not load the enhanced stream’s playlist.",
  network_error:"The browser could not load part of the enhanced stream.",
  decode_error:"The browser could not decode the enhanced stream.",
  media_error:"The browser could not process the enhanced media.",
  unsupported_source:"The browser could not play the enhanced stream’s format.",
  stream_error:"The browser reported a playback error in the enhanced stream.",
  incumbent_pressure:"The original stream was running low on buffered video during the switch.",
  route_changed:"The prepared stream’s tracks or playback route changed during the switch.",
  successor_lag:"The enhanced picture could not catch up to the original picture.",
  intent_changed:"Playback changed before the enhanced picture could switch in.",
  alignment_buffer:"The enhanced stream did not have enough video buffered at the switch position.",
  alignment_seek:"The enhanced stream could not seek to the switch position in time.",
  alignment_drift:"The enhanced picture did not line up with the original picture in time.",
  alignment_hold:"The enhanced stream could not stay ready at the switch position.",
  resume_failed:"The browser could not resume the enhanced stream during the switch.",
  playback_rate_failed:"The browser could not play the enhanced stream at your current playback speed.",
  proof_unavailable:"The browser could not verify a decoded frame from the enhanced stream.",
  frame_misaligned:"The browser could not verify that the original and enhanced frames lined up.",
  quality_proof_expired:"The playback quality check expired before the switch.",
  frame_timeout:"The browser could not verify an aligned enhanced frame before the switch deadline.",
  first_frame_timeout:"The enhanced stream did not display a frame after the switch.",
};
function declinePreparedEnhancement(p,state,code,driftMs){
  if(!state.enhancementStatus||state.enhancementIntent!==(p.controlIntentGeneration||0)) return;
  let reason=Object.hasOwn(PREPARED_ENHANCEMENT_FAILURES,code)
    ?PREPARED_ENHANCEMENT_FAILURES[code]:"The browser could not verify the enhanced stream during the switch.";
  if(code==="alignment_drift"&&Number.isSafeInteger(driftMs)&&driftMs!==0){
    const direction=driftMs<0?"behind":"ahead of";
    reason=`At the switch, the enhanced picture was ${Math.abs(driftMs)} ms ${direction} the original picture.`;
  }
  setPlayerEnhancementStatus(p,{stage:"declined",reason_code:code||null,client_decline:true,
    reason:`${reason} Playback continued on the original picture.`});
}
const ENHANCEMENT_STAGE_WORDS={first_frame:"starting",qualifying:"qualifying",preparing:"preparing"};
// One step per stage of the timeline, in the order the server moves through
// them; the active step follows from `effective_processing`.
function enhancementStagesHtml(status){
  const order=["first_frame","qualifying","preparing","active"];
  const at=order.indexOf(status.stage);
  const job=status.blocking?.type==="job"?status.blocking:null;
  const steps=[
    ["first_frame","First frame",at>0?"Started on the ordinary picture":"Waiting for the first frame",""],
    ["qualifying","Qualifying",job?"Waiting for the title scan":"Checks the title’s measurement",
      job?.job_id?`<a class="r" href="#/enhancement-work/${encodeURIComponent(job.job_id)}">View job</a>`:""],
    ["preparing","Preparing",status.blocking?.type==="slot_trial"?"A short trial in a processing slot, not a job":"A short trial in a processing slot",""],
    ["active","Active","Switches at a segment boundary",""]];
  return `<ol class="stages">${steps.map(([id,label,detail,link],i)=>
    `<li class="stg ${i<at?"done":i===at?"current":"todo"}"><span class="m" aria-hidden="true"></span><span>${esc(label)}<span class="d">${esc(detail)}</span></span>${link}</li>`).join("")}</ol>`;
}
// Pending and declined upgrades share a chip. An active picture has its
// own processing badges.
let ENHANCEMENT_STAGES_OPEN=false;
function playerEnhancementChip(p){
  const status=p&&p.enhancementStatus;
  // The scan settled an optional layer check. Playback info carries the
  // explanation. Keep the terminal status so a previous wait stays cleared.
  if(status?.stage==="declined"&&status.reason_code==="dv_no_full_layer") return "";
  if(status?.stage==="declined"){
    const reason=status.reason||"The current picture will continue without this enhancement.";
    return `<details class="enh-stages"${ENHANCEMENT_STAGES_OPEN?" open":""} ontoggle="ENHANCEMENT_STAGES_OPEN=this.open"><summary class="vbadge enh" aria-label="Enhancement declined; show reason">Enhancement · declined</summary><div class="enh-pop"><p class="enh-reason">${esc(reason)}</p></div></details>`;
  }
  const word=status&&ENHANCEMENT_STAGE_WORDS[status.stage];
  if(!word) return "";
  return `<details class="enh-stages"${ENHANCEMENT_STAGES_OPEN?" open":""} ontoggle="ENHANCEMENT_STAGES_OPEN=this.open"><summary class="vbadge enh pending" aria-label="Enhancement ${esc(word)}; show its stages"><span class="enh-ring" aria-hidden="true"></span>Enhancement · ${esc(word)}</summary><div class="enh-pop">${
    enhancementStagesHtml(status)}${status.reason?`<p class="enh-reason">${esc(status.reason)}</p>`:""}</div></details>`;
}
function enhancementWithProcessingSkip(enhancement,raw,generation){
  const skip=processingSkipFromWire(raw,generation);
  if(!enhancement||!skip) return enhancement;
  return {...enhancement,details:enhancement.details.map(d=>!d.active
    &&['FEL','RPU'].includes(d.badge)&&d.text.startsWith(`${d.badge}: not used`)
      ?{...d,text:`${d.badge}: not used for this play — ${skip.reason}`}:d)};
}
// The current, generation-matching HDR10-E report — the same reading
// playerRangeBadge makes, for a caller that is not painting the range chip.
function playerEffectiveProcessing(p){
  if(!p) return null;
  const stream=typeof statsStreamFormat==="function"?statsStreamFormat(p):null;
  return effectiveHdrProcessing(p.effectiveProcessing,p.controlReporter?.bootstrap?.generation,
    stream?.dynamic_range||p.deliveredRange);
}
// What the player may show now. A processed delivery's FEL/RPU/DYN claim is
// only true while the report proving it is current: a seek, fallback or
// replacement clears the report, and with it every pill and the details row.
function playerEnhancement(p){
  const enhancement=p&&enhancementWithProcessingSkip(p.enhancement,p.processingSkip,p.controlReporter?.bootstrap?.generation);
  if(!enhancement) return null;
  const report=playerEffectiveProcessing(p);
  if(report?.profile81_reconstructed===true){
    // A Profile 8.1 reconstruction keeps the RPU in the delivered picture, so
    // the server's DYN still holds. The current report decides FEL (always
    // contributed in an accepted Profile 8.1 report) and RPU, the two things
    // the server itself applied; nothing the picture carries is dropped.
    // RPU means the server applied the RPU's polynomial/MMR reshaping, as the
    // server defines the badge; a line is shown only if one applies or was claimed.
    const reshaped=report.applied_operations.some(op=>op==='PolynomialReshape'||op==='MmrReshape');
    const claimedRpu=enhancement.details.some(d=>d.badge==='RPU');
    const details=[
      {badge:'FEL',active:true,text:'FEL: full enhancement layer reconstructed into the Dolby Vision Profile 8.1 picture'},
      ...(reshaped||claimedRpu?[{badge:'RPU',active:reshaped,text:reshaped
        ?'RPU: reshaping applied by the server; the Profile 8.1 RPU travels with the picture'
        :'RPU: no reshaping applied in this window'}]:[]),
      ...enhancement.details.filter(d=>!['FEL','RPU'].includes(d.badge))];
    const order=['FEL','RPU','DYN'];
    details.sort((a,b)=>{const i=order.indexOf(a.badge),j=order.indexOf(b.badge);
      return (i<0?order.length:i)-(j<0?order.length:j);});
    return {...enhancement,active:details.filter(d=>d.active&&order.includes(d.badge)).map(d=>d.badge),details};
  }
  if(!enhancement.requires_effective_processing) return enhancement;
  if(!report) return null;
  // Session creation can precede the first processed window. For these
  // routes the current execution report supersedes that provisional snapshot;
  // carried Dolby Vision routes keep the server-authored enhancement above.
  const operations=report.applied_operations;
  const rpuNames={PolynomialReshape:'polynomial reshaping',MmrReshape:'MMR reshaping',RpuColorConversion:'RPU color conversion'};
  const rpu=operations.filter(op=>typeof op==='string'&&Object.hasOwn(rpuNames,op)).map(op=>rpuNames[op]);
  const target=operations.find(op=>op?.DisplayTargetMapping)?.DisplayTargetMapping.nits;
  const trims=operations.includes('CreativeTrimApplication')?"with the colourist's creative trims"
    :report.creative_trims_partial===true?"with the colourist's creative trims on some shots":"L1 only; creative trims are not applied";
  // A minimal layer (MEL), as the server's title scan classified it, has no
  // detail to miss; the row is built from that fact, not from the snapshot
  // (enhancement.rs's processed-route MEL row).
  const mel=enhancement.el_kind==='mel';
  const current=[
    report.fel_contributed
      ?{badge:'FEL',active:true,text:`FEL: full enhancement layer reconstructed into the ${report.sdr_processed?'SDR ':''}picture`}
      :mel?{badge:'FEL',active:false,text:'MEL: minimal enhancement layer — it adds no picture detail; the Dolby grade is in the RPU'}
      :{badge:'FEL',active:false,text:'FEL: no enhancement-layer detail in this window'},
    {badge:'RPU',active:rpu.length>0,text:rpu.length?`RPU: ${rpu.join(', ')} applied by the server`:'RPU: no reshaping or colour conversion applied in this window'},
    {badge:'DYN',active:!!target,text:target?`DYN: per-shot Dolby display mapping for a ${target}-nit display by the server (${trims})`
      :'DYN: no per-shot Dolby display mapping applied in this window'}
  ];
  const details=current.filter(d=>d.badge!=='FEL'||d.active||mel||enhancement.details.some(old=>old.badge==='FEL'))
    .concat(enhancement.details.filter(d=>!['FEL','RPU','DYN'].includes(d.badge)));
  return {...enhancement,active:current.filter(d=>d.active).map(d=>d.badge),details};
}
// The Playback info row: the active badges, then one neutral line per
// enhancement — active or not — from the server or current execution report.
function playerEnhancementRow(p){
  const enhancement=playerEnhancement(p);
  if(!enhancement) return null;
  const p81=playerEffectiveProcessing(p)?.profile81_reconstructed===true;
  return {value:p81?'Profile 8.1 FEL':enhancement.active.length?enhancement.active.join(' · '):'None active',
    note:enhancement.details.length?enhancement.details.map(d=>d.text).join('\n'):null};
}
// The Playback info `Dolby Vision metadata` and `Display target` rows. The
// server writes every sub-row's text (docs/API.md); this pairs it with the
// contract's sub-row labels and refuses what it cannot show, deriving nothing.
// A processed delivery's rows belong to its current, generation-matching
// report and clear with it; any other delivery's come with the enhancement.
function dvRowText(text){
  return typeof text==='string'&&text.trim().length>0&&text.length<=512
    &&!/[\u0000-\u001f\u007f-\u009f]/.test(text)?text:null;
}
function dvSubRows(id,texts){
  const field=typeof PLAYBACK_INFO_FIELDS!=='undefined'?PLAYBACK_INFO_FIELDS.find(f=>f.id===id):null;
  const labels=field?.sub_rows;
  if(!Array.isArray(labels)||labels.length!==texts.length||!texts.every(dvRowText)) return null;
  return labels.map((label,i)=>`${label}: ${texts[i]}`).join('\n');
}
function playerDvRows(p){
  const enhancement=p?.enhancement;
  if(!enhancement) return {metadata:null,target:null};
  const report=enhancement.requires_effective_processing?playerEffectiveProcessing(p):null;
  const metadata=enhancement.requires_effective_processing?report?.dv_metadata:enhancement.dv_metadata;
  const target=report?.display_target;
  const row=(value,note)=>value&&note?{value,note}:null;
  return {
    metadata:metadata&&typeof metadata==='object'?row(dvRowText(metadata.applied?.text),
      dvSubRows('dv_metadata',[metadata.in_file?.text,metadata.applied?.text,metadata.left_for_display?.text])):null,
    target:target&&typeof target==='object'?row(dvRowText(target.mapped_for_text),
      dvSubRows('display_target',[target.reported_peak_text,target.mapped_for_text,target.title_peak_text])):null
  };
}
// The Playback info `HDR10+ metadata` row, written by the server for a title
// the scan found HDR10+ (docs/API.md): what the delivered stream carries, and
// what the display does with it. Same refusal rule as the Dolby Vision rows.
function playerHdr10PlusRow(p){
  const rows=p?.hdr10plus;
  if(!rows||typeof rows!=='object') return null;
  const delivered=dvRowText(rows.delivered?.text);
  const note=dvSubRows('hdr10plus_metadata',[rows.delivered?.text,rows.for_display?.text]);
  return delivered&&note?{value:delivered,note}:null;
}
function enhancementPills(enhancement){
  if(!enhancement||!enhancement.active.length) return '';
  return enhancement.active.map(badge=>{
    const detail=enhancement.details.find(d=>d.badge===badge&&d.active);
    const label=detail?detail.text:badge;
    return `<span class="vbadge enh" title="${esc(label)}" aria-label="${esc(label)}">${esc(badge)}</span>`;
  }).join('');
}
function playerRangeBadge(f){
  const stream=typeof statsStreamFormat==="function"?statsStreamFormat(PLAYER):null;
  const delivered=stream?.dynamic_range||PLAYER.deliveredRange;
  const badge=dynamicRangeBadge(f, delivered, displayIsHdr(), PLAYER.deliveredDvProfile,
    PLAYER.deliveredHdr10Plus);
  const generation=PLAYER.controlReporter?.bootstrap?.generation;
  const report=effectiveHdrProcessing(PLAYER.effectiveProcessing,generation,delivered);
  if(!report||report.profile81_reconstructed===true) return badge;
  const mark=report.sdr_processed?'SDR-E':'HDR10-E';
  const source=sourceDynamicRange(f),same=source===(report.sdr_processed?'sdr':'hdr10');
  const detail=effectiveProcessingDetail(report);
  const base=same?mark:badge?.base||mark;
  return {...(badge||{cls:'hdr',source,rendered:null,off:false}),base,
    text:same||!badge?mark:`${base} → ${mark}`,arrow:same||!badge?null:mark,
    full:`${detail} · display output unverified`,aria:detail,panel:detail};
}
// Object audio by the server's probe fact (API.md, `object_audio`). A track's
// title is only what someone typed, so it never decides this.
function objectAudioName(value){ return value==='truehd_atmos'||value==='eac3_joc'?'Dolby Atmos':value==='dts_x'?'DTS:X':null; }
function premiumAudio(f){ const streams=f.audio_streams||[], cs=streams.map(a=>(a.codec||'').toLowerCase());
  const objects=streams.map(a=>objectAudioName(a.object_audio)).find(Boolean);
  if(objects) return objects==='Dolby Atmos'?'Atmos':objects;
  if(cs.some(c=>c.includes('truehd'))) return 'TrueHD';
  if(cs.some(c=>c.includes('dts'))) return 'DTS';
  if(cs.some(c=>c.includes('eac3'))) return 'DD+';
  return null; }
function specBadges(f){
  const b=[];
  const r=resLabel(f.width,f.height); if(r) b.push(`<span class="vbadge res">${mediaIcon('resolution')}${r}</span>`);
  const c=codecLabel(f.video_codec); if(c) b.push(`<span class="vbadge codec">${mediaIcon('video')}${esc(c)}</span>`);
  if(f.bit_depth>=10) b.push(`<span class="vbadge depth">${f.bit_depth}-bit</span>`);
  const h=hdrChip(f); if(h) b.push(`<span class="vbadge ${h.cls}" title="${esc(h.full||h.text)}">${mediaIcon('dynamic')}${esc(h.text)}</span>`);
  // Keep the established movie badge policy (only premium audio) while giving
  // an audio-only source a useful primary-codec badge.
  const au=premiumAudio(f)||(!f.video_codec&&(f.audio_streams||[])[0]&&codecLabel(f.audio_streams[0].codec));
  if(au) b.push(`<span class="vbadge audio">${mediaIcon('audio')}${esc(au)}</span>`);
  return b.join("");
}
function playbackAudioChip(a){
  if(!a) return null;
  const codec=(a.codec||'').toLowerCase(), objects=objectAudioName(a.object_audio);
  let mark='', full='';
  if(objects){ mark=objects==='Dolby Atmos'?'ATMOS':objects; full=objects; }
  else if(codec==='eac3'||codec==='e-ac-3'){ mark='DD+'; full='Dolby Digital Plus'; }
  else if(codec==='ac3'||codec==='ac-3'){ mark='DD'; full='Dolby Digital'; }
  else if(codec==='truehd'){ mark='TRUEHD'; full='Dolby TrueHD'; }
  else if(codec==='dts'||codec==='dca'){ mark='DTS'; full='DTS'; }
  else if(codec){ mark=codec.toUpperCase(); full=mark; }
  if(!mark) return null;
  const channels=fmtChannels(a.channels), text=[mark,channels].filter(Boolean).join(' ');
  return {text,full:[full,channels].filter(Boolean).join(' ')};
}
// Session telemetry proves ordinary HDR-to-SDR mapping; a current execution
// report also proves Dolby display-target mapping, including HDR-to-HDR.
// `tone_mapped` is the session's own word on every pipeline (VA-API, QSV and
// libplacebo expose no peak); a server too old to send it is read from the
// peak it does send.
function playerToneMapping(p){
  if(!p) return false;
  const h=p.health;
  if(p.sessionId&&h?.id===p.sessionId){
    if(typeof h.tone_mapped==='boolean'){ if(h.tone_mapped) return true; }
    else if(Number.isFinite(h.tone_map_peak_nits)&&h.tone_map_peak_nits>0
      &&['cll','mdcv','default'].includes(h.tone_map_peak_source)) return true;
  }
  const report=playerEffectiveProcessing(p);
  // A Dolby Vision carrier is never display targeted: every report names the
  // reconstruction's own TargetMapping, and the display maps the picture.
  if(report?.profile81_reconstructed===true) return false;
  return !!report?.applied_operations.some(op=>op==='TargetMapping'||
    (typeof op==='object'&&op?.DisplayTargetMapping));
}
function playerFactBadges(){
  if(!PLAYER) return '';
  const s=PLAYER.source||{}, b=[];
  const r=resLabel(s.width,s.height); if(r) b.push(`<span class="vbadge res">${mediaIcon('resolution')}${r}</span>`);
  // Source vs delivered vs rendered, not source alone — this row is on screen
  // during playback, where "what am I getting?" is the question. The detail
  // page's specBadges() deliberately stays source-only: there is no session to
  // report on there.
  const h=playerRangeBadge(s);
  if(h) b.push(`<span class="vbadge ${h.cls}${h.off?' off':''}" title="${esc(h.full||h.text)}" aria-label="${
    esc(h.aria||h.text)}">${mediaIcon('dynamic')}<span class="vsrc">${esc(h.base)}</span>${
    h.arrow?`<span class="varrow">→ ${esc(h.arrow)}</span>`:''}</span>`);
  // Active Dolby Vision enhancements only, right after the range chip they
  // qualify; the reasons for the inactive ones live in the details panel.
  const enhancement=enhancementPills(playerEnhancement(PLAYER));
  if(enhancement) b.push(enhancement);
  const pending=playerEnhancementChip(PLAYER);
  if(pending) b.push(pending);
  if(playerToneMapping(PLAYER)) b.push('<span class="vbadge tonemap" title="Cinema is tone mapping this playback" aria-label="Cinema is tone mapping this playback">Tone mapping</span>');
  const au=playbackAudioChip(PLAYER.audio&&PLAYER.audio[PLAYER.curAudio]);
  if(au) b.push(`<span class="vbadge audio" title="${esc(au.full)}">${mediaIcon('audio')}${esc(au.text)}</span>`);
  return b.join('');
}
