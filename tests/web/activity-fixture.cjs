"use strict";
// API fixtures for the Activity page, answering /api/v1/* for the full shipped
// shell in a browser test. Two servers:
//
//   busyCluster({unanswered})  a busy three-node cluster (atlas, birch, cedar)
//                              mirroring docs/mockups/activity-redesign.html
//   standaloneIdle()           a single server with nothing going on
//
// Field names follow the real responses (http/system.rs activity detail,
// internal_activity.rs, activity_starts.rs, cluster_operations.rs) and, for the
// routes the redesign adds (/cluster/jobs/overview and friends), the planned
// contract in the build plan. `server.tick` advances the data: numbers change
// and new rows appear, so a test can drive refreshes.
//
//   const server = busyCluster();
//   const reply = server.handle(new URL(url), "GET", body);  // -> {status, json}
//   server.tick++;
//
// Unknown /api/v1 paths answer {} and are listed in server.unknown.

const ID={
  atlas:"5deeeebc-41a1-4c3e-9d0a-0a7c11a7a501",
  birch:"8b1f0c22-5e7d-47a3-a6b4-2b3c4d5e6f02",
  cedar:"c3d4e5f6-0718-4293-a4b5-c6d7e8f90a03",
};
const NAMES={[ID.atlas]:"atlas",[ID.birch]:"birch",[ID.cedar]:"cedar"};
const MIN=60000;

function admin(){return {id:1,username:"dana",is_admin:true};}

// ---- the busy cluster -----------------------------------------------------------
function busyCluster({unanswered=false,arrive={}}={}){
  // The tick at which each new row first appears (default: the first refresh).
  const at={viewer:1,job:1,start:1,...arrive};
  const t0=Date.now();
  const server={tick:0,unanswered,unknown:[],requests:[],bodies:[],kind:"cluster",state:{}};
  const S=ms=>Math.floor(ms/1000);

  function workers(now,tick){
    const w=(heavy,hl,sw,sl,hw,hwl,accepting=true)=>({observed_at_ms:now-1000,heavy_limit:hl,heavy_in_use:heavy,heavy_available:Math.max(0,hl-heavy),
      accepting_work:accepting,hardware_used:hw,hardware_limit:hwl,software_used:sw,software_limit:sl,children:[],child_count:0,analysis_engine:"index-v7"});
    const out={[ID.atlas]:w(2,2,6+(tick%2),12,1,2),[ID.birch]:w(1,2,2,8,1,1)};
    if(!server.unanswered)out[ID.cedar]=w(1,2,3,8,0,2);
    return out;
  }
  function recordings(now,tick){
    const nowS=S(now);
    const evStart=nowS-1228-tick*3,lateStart=nowS-2400;
    return [
      {recording_id:"rec-news",id:"rec-news",title:"Evening News",guide_number:"7.1",channel_name:"KXTV",
        airing_start:evStart+60,airing_end:evStart+1860,capture_start:evStart,capture_end:evStart+1980,
        display_state:"Recording",display_detail:"",total_bytes_written:1.4e9+tick*24e6,can_stop:true,gap_count:0,gap_s:0,
        observation:{owner_node_id:ID.atlas,observation_age_ms:900,last_write_age_ms:1000,write_bps:1.2e6,attempt:1}},
      ...(server.unanswered?[]:[{recording_id:"rec-match",id:"rec-match",title:"Late Match",guide_number:"11.2",channel_name:"SPN",
        airing_start:lateStart+60,airing_end:lateStart+60+9000,capture_start:lateStart,capture_end:lateStart+9960,
        display_state:"Reconnecting",display_detail:"Tuner stream dropped 40 s ago. 2 gaps so far, 18 s missed.",total_bytes_written:3.9e9,can_stop:true,gap_count:2,gap_s:18,
        observation:{owner_node_id:ID.cedar,observation_age_ms:1200,last_write_age_ms:40000,write_bps:null,attempt:2}}]),
    ];
  }
  function deliveries(now,tick){
    const nowS=S(now);
    const rows=[
      {method:"transcode",presentation:"hls",user:"Dana",client:"Apple TV",file_id:101,item_id:201,title:"The Long Meridian",session_id:"sess-meridian",stop_kind:"session",stop_id:"sess-meridian",
        started_unix:nowS-2530,idle_seconds:0,delivered_bytes:2.6e9+tick*3e6,delivered_bps:8200000+tick*300000,node_id:ID.atlas,
        ingress_node_id:ID.atlas,worker_node_id:ID.atlas,via:"local",placement_attempts:[{unix:nowS-2530,node_id:ID.atlas,outcome:"placed"}]},
      {method:"hls-copy",presentation:"hls",user:"Lee",file_id:103,item_id:203,title:"Paper Moons",session_id:"sess-paper",stop_kind:"session",stop_id:"sess-paper",
        started_unix:nowS-3753,idle_seconds:0,delivered_bytes:4.1e9,delivered_bps:6100000,node_id:ID.birch,
        ingress_node_id:ID.atlas,worker_node_id:ID.birch,via:"remote_placement",
        placement_attempts:[{unix:nowS-3754,node_id:ID.atlas,outcome:"admission_refused",detail:"no GPU session free"},{unix:nowS-3753,node_id:ID.birch,outcome:"placed"}]},
    ];
    if(!server.unanswered)rows.splice(1,0,{method:"direct",user:"Sam",file_id:102,item_id:202,title:"Harbor Lights · S2 E4",stop_kind:"direct",stop_id:`direct-${"a".repeat(64)}`,
      started_unix:nowS-712,idle_seconds:0,delivered_bytes:1.9e9,delivered_bps:22400000-tick*100000,node_id:ID.cedar,
      client:"Apple TV",position_ms:1312000+tick*3000,position_age_ms:2000});
    // A new viewer arrives with the first refresh, appended after the others.
    if(tick>=at.viewer)rows.push({method:"remux",user:"Mia",file_id:109,item_id:209,title:"Copper Coast",session_id:"sess-copper",stop_kind:"session",stop_id:"sess-copper",
      started_unix:nowS-30,idle_seconds:0,delivered_bytes:4e7,delivered_bps:12000000,node_id:ID.birch,
      ingress_node_id:ID.birch,worker_node_id:ID.birch,via:"local",placement_attempts:[{unix:nowS-30,node_id:ID.birch,outcome:"placed"}]});
    return rows;
  }
  function sessions(tick){
    return [
      {id:"sess-meridian",target_height:1080,encoder:"hevc_videotoolbox",pid:48122,lease_mode:"explicit",lease_timeout_ms:30000,lease_state:"active",
        control_demand:"play",render_state:"rendering",production_policy:"explicit_demand",production_target_seconds:73,production_ahead_seconds:61+tick,
        ahead_seconds:58+tick,reported_position_ms:2530000+tick*3000,client_runway_ms:41000,suspend_count:6,recent_speed:2.31,producer_attempt:1,
        producer_state:"active",playlist_ready:true,published_segment:114+tick,next_media_sequence:115+tick,delivered_bps:8200000},
      {id:"sess-paper",target_height:2160,encoder:"copy",pid:20114,lease_mode:"explicit",lease_timeout_ms:30000,lease_state:"active",
        control_demand:"play",render_state:"rendering",production_policy:"explicit_demand",production_target_seconds:73,production_ahead_seconds:73,
        ahead_seconds:73,reported_position_ms:3753000+tick*3000,client_runway_ms:44000,suspend_count:11,recent_speed:3.02,producer_attempt:1,
        producer_state:"held",suspended:true,hold_reason:"time",resume_below_seconds:60,playlist_ready:true,published_segment:412,next_media_sequence:413},
      ...(tick>=at.viewer?[{id:"sess-copper",target_height:1080,lease_mode:"explicit",lease_timeout_ms:30000,lease_state:"active",control_demand:"play",
        render_state:"rendering",reported_position_ms:30000,client_runway_ms:20000,playlist_ready:true}]:[]),
    ];
  }
  function analysis(now,tick){
    return {available:true,paused:false,now_ms:now,
      // The queue's own health sample: what can start, what waits to retry.
      health:{verdict:"healthy",ready_24h:570,claimed_24h:600,eligible:198-tick*5,waiting:12,incompatible:2,oldest_queued_at_ms:now-29*MIN},
      source_io_holders:[
        {resource_key:"source_io:root/1",work_id:"job-nightferry",origin_job_kind:"fragment_index_build",origin_node_id:ID.atlas,priority:"background",lease_expires_at_ms:now+60000},
        {resource_key:"source_io:root/1",work_id:"sess-meridian",origin_node_id:ID.atlas,priority:"viewer",lease_expires_at_ms:now+60000},
        {resource_key:"source_io:root/2",work_id:"job-scan-tv",origin_job_kind:"library_scan",origin_node_id:ID.cedar,priority:"background",lease_expires_at_ms:now+60000},
        {resource_key:"source_io:root/2",work_id:"job-quiet3",origin_job_kind:"fragment_index_build",origin_node_id:ID.cedar,priority:"background",lease_expires_at_ms:now+60000},
        {resource_key:"source_io:root/1",work_id:"job-glass",origin_job_kind:"dv_title_scan",origin_node_id:ID.birch,priority:"background",lease_expires_at_ms:now+60000},
      ],
      source_capacity:{roots:[
        {root_id:1,library_name:"Movies",root_path:"/mnt/media/movies",readers:2},
        {root_id:2,library_name:"TV Shows",root_path:"/mnt/media/tv",readers:2},
        {root_id:3,library_name:"Movies 4K",root_path:"/mnt/media/movies-4k",readers:2},
      ]},
      progress:[
        {durable_job_id:"job-nightferry",durable_fence:1,node_id:ID.atlas,job_id:"local-nf",file_id:104,item_id:204,title:"Night Ferry",component:"fragment_index",started_at_ms:now-118000,updated_at_ms:now-500,stage:"indexing_fragments",bytes_read:9.8e9+tick*0.25e9,total_bytes:16.1e9,throughput_bps:84e6,eta_ms:118000-tick*3000,elapsed_ms:118000+tick*3000,pid:49011,program:"plurx-index"},
        ...(server.unanswered?[]:[{durable_job_id:"job-quiet3",durable_fence:1,node_id:ID.cedar,job_id:"local-qo3",file_id:110,item_id:210,title:"Quiet Orbit · S1 E3",component:"fragment_index",started_at_ms:now-40000,updated_at_ms:now-700,stage:"indexing_fragments",bytes_read:0.5e9+tick*0.24e9,total_bytes:4.2e9,throughput_bps:79e6,eta_ms:300000,elapsed_ms:40000+tick*3000,pid:8140,program:"plurx-index"}]),
      ]};
  }
  function processes(now){
    const p=(purpose,program,pid,cls,mins,observed)=>({purpose,program,pid,class:cls,started_at_ms:now-mins*MIN,applied:true,stoppable:true,observed});
    return {
      [ID.atlas]:[p("Transcode for The Long Meridian","ffmpeg",48122,"realtime",41),p("Live TV 7.1 for Ravi","ffmpeg",48301,"realtime",12),
        p("Recording Evening News","ffmpeg",48390,"realtime",19),p("Index build for Night Ferry","plurx-index",49011,"background",2,{nice:10,io_level:"idle"}),
        p("Pre-transcode Harbor Lights S2 E5","ffmpeg",49040,"background",7,{nice:10,io_level:"idle"})],
      [ID.birch]:[p("HLS copy for Paper Moons","ffmpeg",20114,"realtime",62),p("Title scan for Glass Harbor","plurx-dv",20933,"background",9,{nice:10,io_level:"idle"})],
      [ID.cedar]:[p("Recording Late Match","ffmpeg",7710,"realtime",49),p("Library scan TV Shows","ffprobe batch",8122,"background",6,{nice:10,io_level:"idle"}),
        p("Index build for Quiet Orbit S1 E3","plurx-index",8140,"background",3,{nice:10,io_level:"idle"})],
    };
  }
  function detail(){
    const now=Date.now(),tick=server.tick,nowS=S(now),procs=processes(now);
    const scan4k={library_id:3,library:"Movies 4K",status:{running:true,phase:"queued",error:"Can’t read /mnt/media/movies-4k"}};
    const scanTv={library_id:2,library:"TV Shows",status:{running:true,phase:"scanning",progress:{processed:1204+tick*10,found:3880,changed:0}}};
    const status=id=>({node_id:id,status:id===ID.cedar&&server.unanswered?"timed_out":"answered"});
    return {
      fixture_tick:tick,clustered:true,
      sessions:sessions(tick),deliveries:deliveries(now,tick),
      offline:[{id:"off-paper",kind:"send",title:"Paper Moons",user:"Lee",device:"iPhone",target_height:720,bytes_sent:1.1e9+tick*18e6,bytes_total:1.7e9,state:"sending",started_unix:nowS-14*60,node_id:ID.atlas}],
      scans:[],
      producing:{title:"Harbor Lights · S2 E5",reason:"next up for Sam",index:3,total:8,percent:48+tick,pid:49040,node_id:ID.atlas},
      retained_output:[{title:"Harbor Lights S2 E4",state:"retained",bytes:1.5e9,attached:false,nonce:"keep-1"},{title:"Night Ferry",state:"collecting",bytes:0.6e9,attached:true,nonce:"keep-2"}],
      retained_output_node:ID.atlas,
      trakt:{configured:true,linked:{trakt_username:"dana_w",last_sync_at:nowS-7200},syncing:false,note:null},
      live_tv:[{owner_node_id:ID.atlas,session_id:"live-kxtv",stop_id:`live-${"b".repeat(64)}`,channel_number:"7.1",channel_name:"KXTV",programme_title:"Evening News",
        user:"Ravi",client:"Android TV",age_seconds:720+tick*3,output_height:1080,encoder:"hardware",state:"active",tuner:1,pid:48301,shared_with_recording:true}],
      dvr:{version:1,availability:server.unanswered?"partial":"complete",observation_age_ms:800,active:recordings(now,tick),
        counts:{recording:1,reconnecting:server.unanswered?0:1},next:null},
      activity_nodes:[status(ID.atlas),status(ID.birch),status(ID.cedar)],
      node_hostnames:NAMES,
      source_processed:[{stop_id:"src-paper",session_id:"sess-paper",node_id:ID.birch,title:"Paper Moons",viewer:"Lee",grant:"Jo’s library",
        file_id:103,item_id:203,started_unix:nowS-3753,reason:"Processed Dolby Vision upgrade runs on Source"}],
      receiver_processed:[],
      analysis:analysis(now,tick),
      processes:procs[ID.atlas],
      local_node_id:ID.atlas,leader_node_id:ID.atlas,
      // This node and every peer that answered, each with its own processes,
      // kept output, producer, offline work and scans.
      nodes:{
        [ID.atlas]:{processes:procs[ID.atlas],retained_output:[{title:"Harbor Lights S2 E4",state:"retained",bytes:1.5e9,attached:false,nonce:"keep-1"},{title:"Night Ferry",state:"collecting",bytes:0.6e9,attached:true,nonce:"keep-2"}],
          producing:{title:"Harbor Lights · S2 E5",reason:"next up for Sam",index:3,total:8,percent:48+tick,pid:49040,node_id:ID.atlas},
          offline:[{id:"off-paper",kind:"send",title:"Paper Moons",user:"Lee",device:"iPhone",target_height:720,bytes_sent:1.1e9+tick*18e6,bytes_total:1.7e9,state:"sending",started_unix:nowS-14*60,node_id:ID.atlas}],scans:[]},
        [ID.birch]:{processes:procs[ID.birch],retained_output:[],producing:null,offline:[],scans:[scan4k]},
        ...(server.unanswered?{}:{[ID.cedar]:{processes:procs[ID.cedar],retained_output:[{title:"Quiet Orbit S1 E2",state:"retained",bytes:640e6,attached:false,nonce:"keep-3"}],producing:null,offline:[],scans:[scanTv]}}),
      },
      workers:workers(now,tick),
      worker_observed_nodes:Object.keys(workers(now,tick)),
    };
  }

  // ---- jobs -----------------------------------------------------------------------
  function jobs(){
    const now=Date.now(),tick=server.tick;
    const j=(o)=>({fence:1,priority:0,observed_at_ms:now,retry_supported:true,failed_attempts:0,yield_count:0,abandoned_count:0,...o});
    const list=[
      j({id:"job-nightferry",kind:"fragment_index_build",group:"analysis",title:"Night Ferry",state:"running",owner_node_id:ID.atlas,requested_by:"playback",priority:3,yield_count:1,created_at_ms:now-2*MIN,item_id:204,lease_expires_ms:now+30000}),
      j({id:"job-glass",kind:"dv_title_scan",group:"dv",title:"Glass Harbor",state:"running",owner_node_id:ID.birch,requested_by:"manual",front:true,created_at_ms:now-9*MIN,item_id:205,lease_expires_ms:now+30000}),
      j({id:"job-scan-tv",kind:"library_scan",group:"library",title:"Scanning TV Shows",state:"running",owner_node_id:ID.cedar,requested_by:"schedule",created_at_ms:now-6*MIN,library_id:2,lease_expires_ms:now+30000,observation:{stage:"scanning_files"}}),
      j({id:"job-scan-4k",kind:"library_scan",group:"library",title:"Movies 4K scan",state:"queued",blocked:true,refused_by:ID.birch,suggested_node:ID.atlas,requested_by:"manual",priority:2,created_at_ms:now-11*MIN,library_id:3,
        waiting_on:"root_unreadable:/mnt/media/movies-4k",reason:"Waiting for a node that can read /mnt/media/movies-4k",created_ms:now-11*MIN}),
      j({id:"job-tin",kind:"dv_refit",group:"dv",title:"Tin Lantern",state:"queued",position:2,requested_by:"schedule",created_at_ms:now-31*MIN,item_id:206}),
      j({id:"job-quiet4",kind:"fragment_index_build",group:"analysis",title:"Quiet Orbit · S1 E4",state:"queued",position:3,requested_by:"discovery",created_at_ms:now-4*MIN,item_id:207,
        reason:"Waiting for a source reader on TV Shows (2 of 2 in use)"}),
      j({id:"job-salt",kind:"prepare_copy",group:"prep",title:"Salt & Ember",state:"failed",owner_node_id:ID.atlas,requested_by:"playback",created_at_ms:now-60*MIN,updated_at_ms:now-55*MIN,
        error_code:"local_publish_failed",failed_attempts:3,item_id:208,retry:{job_id:"job-salt-retry",state:"running"}}),
      j({id:"job-amber",kind:"fragment_index_build",group:"analysis",title:"Amber Line",state:"failed",owner_node_id:ID.atlas,requested_by:"discovery",created_at_ms:now-90*MIN,updated_at_ms:now-80*MIN,
        error_code:"index_budget_exceeded",failed_attempts:2,item_id:212,retry:{job_id:"job-amber-retry",state:"succeeded"}}),
      j({id:"job-quiet3",kind:"fragment_index_build",group:"analysis",title:"Quiet Orbit · S1 E3",state:"running",owner_node_id:ID.cedar,requested_by:"discovery",created_at_ms:now-3*MIN,item_id:210,lease_expires_ms:now+30000}),
      j({id:"job-copper",kind:"fragment_index_build",group:"analysis",title:"Copper Coast",state:"failed",owner_node_id:ID.birch,requested_by:"discovery",created_at_ms:now-40*MIN,updated_at_ms:now-37*MIN,
        error_code:"source_unavailable",failed_attempts:5,item_id:209,retry:null}),
    ];
    if(tick>=at.job)list.push(j({id:"job-nova",kind:"fragment_index_build",group:"analysis",title:"Nova Station",state:"queued",position:4,requested_by:"discovery",created_at_ms:now-10000,item_id:211}));
    if(server.unanswered)return list.filter(x=>x.owner_node_id!==ID.cedar);
    return list;
  }
  function jobAttempts(id,now){
    const a=(node,outcome,startMin,durMs,code)=>({node_id:node,outcome,started_at_ms:now-startMin*MIN,finished_at_ms:outcome?now-startMin*MIN+durMs:null,error_code:code||null});
    return ({
      "job-nightferry":[a(ID.cedar,"yielded",3,40000,"foreground_preempted"),a(ID.atlas,null,2)],
      "job-glass":[a(ID.birch,null,9)],
      "job-scan-tv":[a(ID.cedar,null,6)],
      "job-scan-4k":[a(ID.birch,"yielded",10,0,"node_local_refusal"),a(ID.birch,"yielded",7,0,"node_local_refusal")],
      "job-salt":[a(ID.atlas,"failed",57,9000,"local_publish_failed"),a(ID.atlas,"failed",56,14000,"local_publish_failed"),a(ID.atlas,"failed",55,12000,"local_publish_failed")],
      "job-quiet3":[a(ID.cedar,null,1)],
      "job-copper":[a(ID.birch,"failed",40,2000,"source_unavailable"),a(ID.birch,"failed",39,2000,"source_unavailable"),a(ID.birch,"failed",38,2000,"source_unavailable"),a(ID.birch,"failed",37.5,2000,"source_unavailable"),a(ID.birch,"failed",37,2000,"source_unavailable")],
    })[id]||[];
  }
  function jobList(url){
    const q=url.searchParams,state=q.get("state")||"active",group=q.get("group"),node=q.get("node_id"),by=q.get("by"),text=(q.get("q")||"").toLowerCase();
    const limit=Number(q.get("limit")||50);
    const code=q.get("error_code");
    const inState=j=>state==="all"?true:state==="active"?["running","queued"].includes(j.state):state==="blocked"?!!j.blocked
      :state==="finished"?["succeeded","done"].includes(j.state):j.state===state;
    let rows=jobs().filter(j=>inState(j)&&(!group||j.group===group)&&(!node||j.owner_node_id===node||j.target_node_id===node)&&(!by||j.requested_by===by));
    // A cause lists that code's failures, leaving out rows a retry fixed.
    if(code)rows=rows.filter(j=>j.error_code===code&&!(j.retry&&j.retry.state==="succeeded"));
    if(text)rows=rows.filter(j=>[j.title,j.id].some(v=>String(v).toLowerCase().includes(text)));
    const order={running:0,queued:1,failed:2};
    rows.sort((a,b)=>(order[a.state]??3)-(order[b.state]??3)||(a.position||0)-(b.position||0));
    // The real queue is larger than the page; counts come from the overview.
    const o=overview(),gs=o.groups.filter(g=>!group||g.id===group);
    const total=!text&&!code&&!node&&!by&&state==="active"?gs.reduce((n,g)=>n+g.running+g.queued,0):rows.length;
    // Only the first page is modelled; a later page is the end of the list.
    if(q.get("cursor"))return {jobs:[],total,next_cursor:null,observed_at_ms:Date.now(),fixture_tick:server.tick,repairs:[],counts:{}};
    return {jobs:rows.slice(0,limit),total,next_cursor:total>rows.length?"after-"+rows.length:null,observed_at_ms:Date.now(),fixture_tick:server.tick,repairs:[],counts:{}};
  }
  function overview(){
    const now=Date.now(),tick=server.tick,all=jobs();
    const running=all.filter(j=>j.state==="running");
    const g=(id,o)=>groupRow(server,id,{pace_per_min:0,pace_window_ms:900000,completed_window:0,eta_ms:null,last_finished_ms:null,...o});
    const aq=212-tick*5+(tick>=at.job?1:0);
    return {observed_at_ms:now,fixture_tick:tick,node_hostnames:NAMES,...allState(server),running_total:running.length,
      groups:[
        g("library",{running:running.filter(j=>j.group==="library").length,blocked:1,last_finished_ms:now-14*MIN}),
        g("analysis",{running:running.filter(j=>j.group==="analysis").length,queued:aq,failed_24h:14,pace_per_min:38,completed_window:570,eta_ms:Math.round(aq/38*MIN),last_finished_ms:now-20000,churn:{window_ms:300000,retries:2,yields:1,lost_leases:0}}),
        g("dv",{running:running.filter(j=>j.group==="dv").length,queued:14,failed_24h:1,pace_per_min:0.4,eta_ms:35*MIN}),
        g("prep",{running:1,queued:4,failed_24h:1,pace_per_min:0.2}),
        g("subtitles",{last_finished_ms:now-5*60*MIN}),
        g("housekeeping",{last_finished_ms:now-3*60*MIN}),
      ],
      churn:{window_ms:300000,retries:3,yields:1,lost_leases:0},
      causes:[
        // retry_count is what Retry all would act on now: Salt & Ember already
        // has a live retry, so its cause offers none.
        {group:"analysis",kind:"fragment_index_build",code:"source_unavailable",count:9,retry_count:9,nodes:[ID.birch],retryable:true,last_ms:now-40000},
        {group:"analysis",kind:"fragment_index_build",code:"index_budget_exceeded",count:3,retry_count:3,nodes:[ID.atlas,ID.cedar],retryable:true,last_ms:now-50*MIN},
        {group:"analysis",kind:"fragment_index_build",code:"unsupported",count:2,retry_count:0,nodes:[ID.atlas],retryable:false,last_ms:now-3*60*MIN},
        {group:"prep",kind:"prepare_copy",code:"local_publish_failed",count:1,retry_count:0,nodes:[ID.atlas],retryable:false,last_ms:now-55*MIN},
        {group:"dv",kind:"dv_refit",code:"pipeline_superseded",count:1,retry_count:1,nodes:[ID.birch],retryable:true,last_ms:now-2*60*MIN},
      ],
      running:running.map(j=>({...j})),
      nodes:Object.fromEntries(Object.values(ID).map(id=>[id,{running:running.filter(j=>j.owner_node_id===id).length,queued_pinned:0}])),
      blocked:all.filter(j=>j.blocked).map(j=>({...j,reason:"birch can’t read /mnt/media/movies-4k. atlas or cedar can still run it when a slot frees up."})),
      finished:[
        {group:"library",kind:"library_scan",count:1,succeeded:1,failed:0,last_ms:now-14*MIN,node_id:ID.atlas,nodes:1,title:"Movies scan",took_ms:4*MIN,scan:{jobs:1,added:3,updated:1,unchanged:2114,removed:0}},
        {group:"analysis",kind:"fragment_index_build",count:118+tick*2,succeeded:118+tick*2,failed:0,last_ms:now-20000,node_id:null,nodes:3},
      ],
      oldest_queued_ms:{all:now-31*MIN,analysis:now-29*MIN,dv:now-31*MIN},
      overdue_manual:0};
  }
  function jobDetail(id){
    const now=Date.now(),job=jobs().find(j=>j.id===id);
    if(!job)return {status:404,json:{error:"no such job"}};
    const waiters=id==="job-nightferry"?[{consumer_kind:"playback",state:"waiting"}]:[];
    // The admin detail carries the decoded diagnostic of an index build's last attempt, inside the job.
    const index_diagnostic=id==="job-copper"?{selected_stream:0,expectation_provenance:"container_duration",expected_ms:5400000,covered_ms:1260000,output_bytes:182000,elapsed_ms:41000,budget_ms:600000,exit_category:"source_io",
      stderr_tail:["[matroska] read error at 0x3a1f0000","Error reading /srv/media/movies/Copper Coast.mkv: Input/output error"]}:null;
    return {json:{job:{...job,index_diagnostic},attempts:jobAttempts(id,now),waiters}};
  }

  // ---- starts ---------------------------------------------------------------------
  function starts(){
    const now=Date.now(),tick=server.tick;
    const ph=(...pairs)=>pairs.map(([name,ms,a=0,l=0,m=0])=>({name,ms,authority_reads:a,local_reads:l,mutations:m}));
    const idx=(status,extra={})=>({status,refusal:null,identities:2,present:status==="indexed"?2:0,action:{kind:"none"},...extra});
    const row=(o)=>({retryable:false,refusal:null,refusal_message:null,failure:null,authority_reads:3,local_reads:4,mutations:2,...o});
    const rows=[
      row({attempt:"st-meridian",at_unix_ms:now-6*MIN,node_id:ID.atlas,owner_node:ID.atlas,user_id:1,user:"Dana",file_id:101,title:"The Long Meridian",client_build:"Apple TV 2.14",route:"vod",
        outcome:"presented",ttff_ms:1800,elapsed_ms:1150,store_ms:96,session_id:"sess-meridian",phases:ph(["lookup",40,1],["plan",210,0,3],["vod",60,0,1],["worker",840,0,0,2]),index:idx("indexed")}),
      row({attempt:"st-tin",at_unix_ms:now-13*MIN,node_id:ID.cedar,owner_node:ID.cedar,user_id:2,user:"Sam",file_id:105,title:"Tin Lantern",client_build:"Web 2.14",route:"rolling",
        outcome:"presented",ttff_ms:9200,elapsed_ms:7700,store_ms:410,phases:ph(["lookup",60,1],["plan",240,0,4],["vod",5300,2,6,1],["worker",2100,0,0,2]),
        index:idx("pending",{action:{kind:"enqueue",method:"POST",path:"/api/v1/files/105/analysis",body:{components:["fragment_index"]}}})}),
      row({attempt:"st-paper-2",at_unix_ms:now-26*MIN,node_id:ID.atlas,owner_node:ID.birch,user_id:3,user:"Lee",file_id:103,title:"Paper Moons",client_build:"iPhone 2.13",route:"vod",
        outcome:"presented",ttff_ms:1600,elapsed_ms:1070,store_ms:120,phases:ph(["lookup",50,1],["placement",300,1,3],["vod",200,0,2],["dispatch",520,0,0,2]),index:idx("indexed")}),
      row({attempt:"st-paper-1",at_unix_ms:now-26*MIN-400,node_id:ID.atlas,owner_node:null,user_id:3,user:"Lee",file_id:103,title:"Paper Moons",client_build:"iPhone 2.13",route:null,
        outcome:"refused",refusal:"source_busy",refusal_message:"the source was at its reader limit",retryable:true,ttff_ms:null,elapsed_ms:30,store_ms:12,phases:ph(["lookup",30,1]),index:idx("indexed")}),
      row({attempt:"st-harbor",at_unix_ms:now-37*MIN,node_id:ID.cedar,owner_node:ID.cedar,user_id:2,user:"Sam",file_id:102,title:"Harbor Lights · S2 E4",client_build:"Web 2.14",route:null,
        outcome:"presented",ttff_ms:600,elapsed_ms:150,store_ms:18,phases:ph(["lookup",40,1],["plan",110,0,2]),index:idx("unsupported")}),
      row({attempt:"st-salt",at_unix_ms:now-55*MIN,node_id:ID.atlas,owner_node:ID.atlas,user_id:4,user:"Ravi",file_id:108,title:"Salt & Ember",client_build:"Android TV 2.12",route:"rolling",
        outcome:"failed",failure:"encoder_exit",ttff_ms:null,elapsed_ms:3360,store_ms:88,phases:ph(["lookup",50,1],["plan",230,0,3],["rolling",80,0,1],["worker",3000,0,0,2]),
        index:idx("pending",{action:{kind:"joining",request_id:"job-salt",state:"running"}})}),
      row({attempt:"st-copper",at_unix_ms:now-69*MIN,node_id:ID.birch,owner_node:ID.birch,user_id:1,user:"Dana",file_id:109,title:"Copper Coast",client_build:"Apple TV 2.14",route:"vod",
        outcome:"unobserved",ttff_ms:null,elapsed_ms:700,store_ms:40,phases:ph(["lookup",40,1],["plan",200,0,2],["vod",60,0,1],["worker",400,0,0,1]),
        index:idx("refused",{refusal:"the video format has no fixed timeline",identities:0})}),
    ];
    // A new start arrives with the first refresh, at the top (newest first).
    if(tick>=at.start)rows.unshift(row({attempt:"st-copper-mia",at_unix_ms:now-30000,node_id:ID.birch,owner_node:ID.birch,user_id:5,user:"Mia",file_id:109,title:"Copper Coast",client_build:"Web 2.14",route:"vod",
      outcome:"presented",ttff_ms:1300+tick*10,elapsed_ms:900,store_ms:50,phases:ph(["lookup",40,1],["plan",180,0,2],["vod",70,0,1],["worker",610,0,0,2]),index:idx("refused",{refusal:"the video format has no fixed timeline",identities:0})}));
    const shown=server.unanswered?rows.filter(r=>r.node_id!==ID.cedar):rows;
    const nodes=[ID.atlas,ID.birch,ID.cedar].map(id=>server.unanswered&&id===ID.cedar?{node_id:id,status:"unavailable",reason:"timed_out"}:{node_id:id,status:"answered",rows:shown.filter(r=>r.node_id===id).length});
    return {fixture_tick:tick,now_ms:now,limit:100,next_before:now-24*60*MIN,nodes,unavailable:server.unanswered?[ID.cedar]:[],observation:{},rows:shown,
      node_id:ID.atlas,clustered:true,directory_unavailable:false,node_hostnames:NAMES};
  }

  // ---- cluster status (ClusterOperationsAggregate) -------------------------------------
  function clusterStatus(){
    const now=Date.now();
    const rec=(id,voter=true)=>({node_id:id,hostname:NAMES[id],is_voter:voter,role:voter?"voter":"learner"});
    const obs=(id,leader)=>server.unanswered&&id===ID.cedar?{membership:rec(id),observation:"timed_out",sample_age_ms:null,error_class:"timeout"}
      :{membership:rec(id),observation:"answered",sample_age_ms:400,status:{build:"2.14.0",raft:{is_leader:leader,current_term:41,apply_lag_entries:0}}};
    return {schema_version:1,observed_at_unix_ms:now,
      membership:{local_node_id:ID.atlas,availability:"high_availability",nodes:[rec(ID.atlas),rec(ID.birch),rec(ID.cedar)],
        replication:{health:"healthy"},capacity:{voting_nodes:3,voting_failure_tolerance:1},protocol:{},recovery:{required:false}},
      nodes:[obs(ID.atlas,true),obs(ID.birch,false),obs(ID.cedar,false)],
      verdict:server.unanswered?{safe_to_restart_one:false,candidate_node_id:null,blockers:[{code:"peer_unreachable",message:"cedar did not answer",node_id:ID.cedar}],warnings:[]}
        :{safe_to_restart_one:true,candidate_node_id:ID.cedar,blockers:[],warnings:[]},maintenance:[]};
  }

  // ---- analysis group ---------------------------------------------------------------
  function coverage(){
    const c=(files,indexed,refused,o={})=>({files,indexed,partial:0,pending:files-indexed-refused,refused,unsupported:0,identities:files,identities_indexed:indexed,unavailable:0,unobserved:0,...o});
    return {last:{finished_at_ms:Date.now()-2*60*MIN,node_id:ID.atlas,elapsed_ms:94000,total:c(3640,3412,14),
      classes:{sdr:c(2410,2330,9),hdr10:c(812,760,3),dolby_vision_p8:c(418,322,2)}},running:null};
  }
  // Twelve requests under an older engine; with reassign_unavailable three more
  // whose node is offline move too.
  function reconcile(body){
    const n=body&&body.reassign_unavailable?15:12;
    return {candidates:Array.from({length:n},(_,i)=>({request_id:`req-${i}`,candidate_id:`cand-${i}`,eligible:true})),next_cursor:null,node_hostnames:NAMES};
  }

  function recEvents(id){
    const now=Date.now();
    const rows=id==="rec-match"
      ?[{occurred_at_ms:now-40*MIN,kind:"attempt_started"},{occurred_at_ms:now-39*MIN,kind:"first_bytes_written"},{occurred_at_ms:now-17*MIN,kind:"capture_interrupted",reason_code:"tuner_stream_dropped"},{occurred_at_ms:now-40000,kind:"retry_started",reason_code:"tuner_stream_dropped"}]
      :[{occurred_at_ms:now-20*MIN,kind:"attempt_started"},{occurred_at_ms:now-20*MIN+2000,kind:"first_bytes_written"}];
    return {rows,next:null};
  }
  function dvrRecent(){
    const nowS=S(Date.now());
    return {rows:[{id:"rec-morning",title:"Morning Report",state:"done",channel_name:"KXTV",guide_number:"7.1",airing_start:nowS-52*60,airing_end:nowS-22*60,bytes:2.2e9,item_id:301,file_id:401,gap_s:0}],next:null};
  }

  server.handle=(url,method="GET",body=null)=>route(server,url,method,body,{
    detail,overview,jobList,jobDetail,starts,clusterStatus,coverage,reconcile,recEvents,dvrRecent,
    settings:()=>({vod_index_mins:60,source_readers_per_root:2,analysis_max_attempts:5}),
  });
  server.ids=ID;server.names=NAMES;server.t0=t0;
  return server;
}

// ---- the standalone, idle server ------------------------------------------------------
function standaloneIdle(){
  const server={tick:0,unanswered:false,unknown:[],requests:[],bodies:[],kind:"standalone",state:{}};
  const S=ms=>Math.floor(ms/1000);
  function detail(){
    const now=Date.now(),nowS=S(now);
    return {fixture_tick:server.tick,clustered:false,sessions:[],deliveries:[],offline:[],scans:[],producing:null,retained_output:[],retained_output_node:"solo-node",
      trakt:{configured:false,linked:null,syncing:false,note:null},live_tv:[],
      dvr:{version:1,availability:"complete",observation_age_ms:500,active:[],counts:{},
        next:{title:"Evening News",capture_start:nowS+40*60,airing_start:nowS+41*60,channel_name:"7.1 KXTV"}},
      source_processed:[],receiver_processed:[],
      analysis:{available:true,paused:false,now_ms:now,discovery:{every_mins:15,last_ms:now-3*MIN,next_ms:now+12*MIN},source_io_holders:[],source_capacity:{roots:[{root_id:1,library_name:"Movies",root_path:"/srv/media/movies",readers:2}]},progress:[]},
      processes:[],
      workers:{"solo-node":{observed_at_ms:now-1000,heavy_limit:2,heavy_in_use:0,heavy_available:2,accepting_work:true,hardware_used:0,hardware_limit:1,software_used:0,software_limit:8,children:[],child_count:0}},
      worker_observed_nodes:["solo-node"]};
  }
  function overview(){
    const now=Date.now();
    const g=(id,o={})=>groupRow(server,id,{pace_per_min:0,pace_window_ms:900000,completed_window:0,eta_ms:null,last_finished_ms:null,...o});
    return {observed_at_ms:now,fixture_tick:server.tick,...allState(server),running_total:0,
      groups:[g("library",{last_finished_ms:now-14*MIN}),g("analysis",{last_finished_ms:now-9*MIN}),g("dv"),g("prep"),g("subtitles"),g("housekeeping",{last_finished_ms:now-3*60*MIN})],
      churn:{window_ms:300000,retries:0,yields:0,lost_leases:0},causes:[],running:[],blocked:[],
      finished:[{group:"library",kind:"library_scan",count:1,succeeded:1,failed:0,last_ms:now-14*MIN,node_id:null,nodes:1,title:"Movies scan",took_ms:4*MIN,scan:{jobs:1,added:3,updated:1,unchanged:2114,removed:0}},
        {group:"analysis",kind:"fragment_index_build",count:3,succeeded:3,failed:0,last_ms:now-9*MIN,node_id:null,nodes:1}],
      oldest_queued_ms:{},overdue_manual:0,next_check_ms:now+38*MIN};
  }
  server.handle=(url,method="GET",body=null)=>route(server,url,method,body,{
    detail,overview,
    jobList:()=>({jobs:[],total:0,next_cursor:null,observed_at_ms:Date.now(),fixture_tick:server.tick,repairs:[],counts:{}}),
    jobDetail:()=>({status:404,json:{error:"no such job"}}),
    starts:()=>({fixture_tick:server.tick,now_ms:Date.now(),limit:100,next_before:null,nodes:[{node_id:"solo-node",status:"answered",rows:0}],unavailable:[],observation:{},rows:[],node_id:"solo-node",clustered:false,directory_unavailable:false,node_hostnames:{}}),
    clusterStatus:()=>({status:404,json:{error:"not clustered"}}),
    coverage:()=>({last:{finished_at_ms:Date.now()-60*MIN,total:{files:812,indexed:812,refused:0,unsupported:0}},running:null}),
    reconcile:()=>({candidates:[],next_cursor:null}),
    recEvents:()=>({rows:[],next:null}),
    dvrRecent:()=>({rows:[],next:null}),
    settings:()=>({vod_index_mins:15,source_readers_per_root:2,analysis_max_attempts:5}),
  });
  return server;
}

// ---- group state ----------------------------------------------------------------------
// Run, Drain and Pause are kept per fixture server, keyed by group ("" for all
// work), so a control's effect shows on the next read like the real queue's.
function groupRow(server,id,o){
  const st=server.state[id]||{};
  const state=st.paused?"paused":st.draining?"draining":"running";
  return {id,running:0,queued:0,blocked:0,failed_24h:0,state,paused:state==="paused",drainable:true,churn:{window_ms:300000,retries:0,yields:0,lost_leases:0},...o};
}
function allState(server){
  const st=server.state[""]||{};
  return {state_all:st.paused?"paused":st.draining?"draining":"running",paused_all:!!st.paused,draining_all:!!st.draining,drainable:true};
}
// The server keeps the two exclusive: pausing clears the drain, draining the pause.
function setGroupState(server,body,flag){
  const key=body&&body.group||"",on=!!(body&&body[flag]);
  server.state[key]={...(server.state[key]||{}),[flag]:on,...(on?{[flag==="paused"?"draining":"paused"]:false}:{})};
}

// ---- routing --------------------------------------------------------------------------
function route(server,url,method,body,h){
  const p=url.pathname.replace(/^\/api\/v1/,"");
  server.requests.push(`${method} ${p}${url.search}`);
  if(method!=="GET")server.bodies.push({path:p,body});
  const ok=json=>({status:200,json});
  const wrap=v=>v&&v.json!==undefined&&(v.status||v.json)?{status:v.status||200,json:v.json}:ok(v);
  if(p==="/cluster/jobs/pause"&&method==="POST"){setGroupState(server,body,"paused");return ok({ok:true});}
  if(p==="/cluster/jobs/drain"&&method==="POST"){setGroupState(server,body,"draining");return ok({ok:true});}
  if(p==="/server")return ok({name:"Cinema",setup_required:false});
  if(p==="/me")return ok(admin());
  // Every signed-in page asks for nearby sign-ins; no poll_after ends the asking.
  if(p==="/auth/device-sign-ins/nearby")return ok({requests:[]});
  if(p==="/libraries")return ok([{id:1,name:"Movies",kind:"movies",scan_interval_mins:60,last_scan_at:Math.floor(Date.now()/1000)-22*60},{id:2,name:"TV Shows",kind:"shows",scan_interval_mins:0,last_scan_at:null}]);
  if(p==="/dvr/reminders/due")return ok([]);
  if(p==="/auth/device-sign-ins/nearby")return ok({requests:[],poll_after:null});
  if(p==="/features")return ok({});
  if(p==="/activity")return ok([]);
  if(p==="/activity/detail")return ok(h.detail());
  if(p==="/cluster/jobs/overview")return ok(h.overview());
  if(p==="/cluster/jobs"&&method==="GET")return ok(h.jobList(url));
  let m=/^\/cluster\/jobs\/([^/]+)$/.exec(p);
  if(m&&method==="GET")return wrap(h.jobDetail(decodeURIComponent(m[1])));
  if(p==="/activity/starts")return ok(h.starts());
  if(p==="/cluster/status")return wrap(h.clusterStatus());
  if(p==="/settings")return ok(h.settings());
  if(p==="/analysis/coverage")return ok(h.coverage());
  if(p==="/analysis/reconcile")return ok(h.reconcile(body));
  if(p==="/analysis/reopen")return ok({candidates:[]});
  m=/^\/dvr\/recordings\/([^/]+)\/events$/.exec(p);
  if(m)return ok(h.recEvents(decodeURIComponent(m[1])));
  if(p==="/dvr/recordings")return ok(h.dvrRecent());
  if(p==="/dvr/attention")return ok({rows:[]});
  if(p==="/dvr/overview")return ok(h.detail().dvr);
  if(method!=="GET")return ok({note:"fixture accepted"});
  server.unknown.push(`${method} ${p}`);
  return ok({});
}

// ---- the browser side -------------------------------------------------------------------
// Playwright from PLAYWRIGHT_MODULE (the Make target sets it), else the default
// `playwright` package. Chromium from PLAYWRIGHT_CHROMIUM, else Playwright's own.
const fs=require("node:fs"),path=require("node:path");
function playwright(){return require(process.env.PLAYWRIGHT_MODULE||"playwright");}
function launchChromium(){
  const options={headless:true};
  if(process.env.PLAYWRIGHT_CHROMIUM)options.executablePath=process.env.PLAYWRIGHT_CHROMIUM;
  return playwright().chromium.launch(options);
}
const WEB_ROOT=path.resolve(__dirname,"../../crates/plurxd/src/web");
// Serve the full shipped shell (index.html and /assets/*) from the source tree
// and answer /api/v1/* from `server`. Everything else is refused.
async function routeShell(page,server,host="activity.test"){
  await page.addInitScript(()=>{
    localStorage.setItem("plurx_token","fixture");localStorage.setItem("plurx_theme","noirr");localStorage.setItem("plurx_appearance","dark");
  });
  await page.route("**/*",async request=>{
    const url=new URL(request.request().url()),p=url.pathname;
    if(url.hostname!==host)return request.abort();
    if(p==="/"||p.startsWith("/assets/")){
      const file=path.join(WEB_ROOT,p==="/"?"index.html":p.slice(8));
      const type=p==="/"?"text/html":p.endsWith(".css")?"text/css":p.endsWith(".svg")?"image/svg+xml":p.endsWith(".png")?"image/png":p.endsWith(".webmanifest")?"application/manifest+json":"text/javascript";
      return fs.existsSync(file)&&fs.statSync(file).isFile()?request.fulfill({contentType:type,body:fs.readFileSync(file)}):request.fulfill({status:404,body:""});
    }
    if(p.startsWith("/api/v1/")){
      let body=null;try{body=request.request().postDataJSON();}catch{body=null;}
      const reply=server.handle(url,request.request().method(),body);
      return request.fulfill({status:reply.status,contentType:"application/json",body:JSON.stringify(reply.json)});
    }
    return request.fulfill({status:404,body:""});
  });
}

module.exports={busyCluster,standaloneIdle,NODE_IDS:ID,NODE_NAMES:NAMES,launchChromium,routeShell,WEB_ROOT};
