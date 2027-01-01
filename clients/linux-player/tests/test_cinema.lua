-- Behavioral tests execute the shipped script; mpv's API is replaced at its boundary.
local script = arg[1] or 'plurx_player/scripts/cinema.lua'
local P, bindings, watchers, events, commands, timers, overlay = {}, {}, {}, {}, {}, {}, {}
local reads, read_overrides = {}, {}
local visibility_writes = 0
-- mpv's Lua loop (player/lua/defaults.lua) handles one event, then, once the
-- queue is empty, runs due timers and the idle handlers. Each event delivered
-- here is followed by that drain; watchers and raw_timers keep the bare callbacks so a test can
-- model a queue that holds several events at once.
local idles, raw_timers = {}, {}
local function drain() for _,f in ipairs(idles) do f() end end
local function drained(f) return function(...) f(...); drain() end end
-- Each overlay update or removal is one render; render_cost models its time.
local render_cost = 0
-- mpv applies binding changes only at a flush, which it runs before this script's idle handlers.
local flushes = 0
local now, mx, my, width, height = 0, 0, 0, 1280, 720
package.preload['mp'] = function() return {
    get_property_native=function(n)
        reads[n]=(reads[n] or 0)+1
        if read_overrides[n] then return read_overrides[n]() end
        return P[n]
    end,
    set_property_native=function(n,v)
        if n=='input-builtin-dragging' then P[n]=v; return end
        assert(n=='user-data/cinema-controls')
        assert(v.shown==not overlay.removed)
        visibility_writes=visibility_writes+1
        P[n]=v
    end,
    set_property=function(n,v) P[n]=v; commands[#commands+1]={'set',n,v} end,
    set_property_number=function(n,v) P[n]=v; commands[#commands+1]={'set',n,v} end,
    commandv=function(...) commands[#commands+1]={...} end,
    create_osd_overlay=function() overlay.renders=0
        overlay.update=function() overlay.removed=false; overlay.renders=overlay.renders+1; now=now+render_cost end
        overlay.remove=function() overlay.removed=true; overlay.renders=overlay.renders+1; now=now+render_cost end
        return overlay end,
    get_osd_size=function() return width,height end,
    get_mouse_pos=function() return mx,my end,
    get_time=function() return now end,
    add_forced_key_binding=function(k,n,f) bindings[n]=drained(f) end,
    add_key_binding=function(k,n,f) bindings[n]=drained(f) end,
    remove_key_binding=function(n) bindings[n]=nil end,
    observe_property=function(n,t,f) watchers[n]=watchers[n] or {}; table.insert(watchers[n],f) end,
    register_event=function(n,f) events[n]=drained(f) end,
    add_periodic_timer=function(t,f) raw_timers[#raw_timers+1]={period=t,f=f}; timers[#timers+1]=drained(f) end,
    register_idle=function(f) idles[#idles+1]=f end,
    flush_keybindings=function() flushes=flushes+1 end,
} end
package.preload['mp.options'] = function() return {read_options=function() end} end
package.preload['mp.assdraw'] = function() return {ass_new=function()
    local a={text=''}
    a.new_event=function(self) self.text=self.text..'\n' end
    a.append=function(self,s) self.text=self.text..s end
    a.draw_start=function() end; a.draw_stop=function() end; a.rect_cw=function() end; a.round_rect_cw=function() end
    return a
end} end
P={['time-pos']=5,duration=30,pause=false,['user-data/osc/film']={origin=60,duration=7200},
   ['track-list']={{type='audio',id=1,lang='eng',selected=true},{type='audio',id=2,lang='fra'},
                  {type='sub',id=3,lang='eng',selected=true}},sid=3}
dofile(script)
drain()
local function press(n) assert(bindings['cinema-'..n],n)() end
local function move(x,y) mx=x;my=y;press('move') end
local function down(x,y) move(x,y); assert(bindings['cinema-click'],'click target')( {event='down'} ) end
local function up(x,y) move(x,y); assert(bindings['cinema-click'],'release capture')( {event='up'} ) end
local function click(x,y) down(x,y);up(x,y) end
local function reset() commands={}; events['file-loaded']() end
-- Letting go of a scrub tells the launcher to stop fetching for it; that word
-- is counted only where it is the subject.
local function let_go(c) return c[2]=='cinema-scrub' and c[3]=='none' end
local function last() for i=#commands,1,-1 do if not let_go(commands[i]) then return commands[i] end end end
local function eq(a,b) assert(a==b,tostring(a)..' ~= '..tostring(b)) end
-- What a scrub sent besides asking for its picture, which is no part of a seek.
local function acted() local n=0; for _,c in ipairs(commands) do if not (c[2]=='cinema-scrub' or c[1]:find('^overlay%-')) then n=n+1 end end; return n end
-- A live film position uses origin + time; duration stays the full two hours.
assert(overlay.data:find('1:05',1,true)); assert(overlay.data:find('2:00:00',1,true))
-- Scrubbing previews only, then delegates an unavailable film position on release.
down(640,634); eq(acted(),0); assert(overlay.data:find('Enter to seek',1,true))
up(640,634); eq(last()[1],'script-message'); eq(last()[2],'osc-film-seek'); eq(tonumber(last()[3]),3600)
-- A target inside the held range seeks on the local stream, without adding origin twice.
reset(); local x=90+1100*72/7200; down(x,634);up(x,634)
eq(last()[1],'seek'); assert(math.abs(last()[2]-12)<0.001);eq(last()[3],'absolute+exact')
-- A scrub asks for its sheet once, draws its tile from the sheet's file, and
-- takes the picture down with the preview. It is never part of the seek.
local function sent(name) local n,found=0; for _,c in ipairs(commands) do if c[1]==name and not let_go(c) then n=n+1;found=c end end; return n,found end
local SCRUB='user-data/cinema-scrub'
reset();down(640,634);local n,ask=sent('script-message');eq(n,1);eq(ask[2],'cinema-scrub');eq(ask[3],'-1');press('escape');up(640,634)
n=0; for _,c in ipairs(commands) do if let_go(c) then n=n+1 end end; eq(n,1)
P[SCRUB]={interval_ms=10000,tile_width=320,tile_height=180,columns=5,rows=5,tile_count=720,ready_tiles=720,sheets={}}
reset();down(640,634);move(641,634);n,ask=sent('script-message');eq(n,1);eq(ask[3],'14');eq((sent('overlay-add')),0)
P[SCRUB].sheets['14']='/run/sheet.bgra';for _,f in ipairs(watchers[SCRUB]) do f() end;drain()
-- 1:00:06 is tile 360: sheet 14, column 0, row 2, centred on the pointer.
local _,add=sent('overlay-add');eq(add[3],math.floor(641-160));eq(add[4],720-132-180);eq(add[5],'/run/sheet.bgra')
eq(add[6],2*180*1600*4);eq(add[7],'bgra');eq(add[8],320);eq(add[9],180);eq(add[10],6400)
n=sent('overlay-add');P['time-pos']=6;watchers['time-pos'][1]();drain();eq((sent('overlay-add')),n)
up(641,634);n,ask=sent('script-message');eq(ask[2],'osc-film-seek');eq((sent('overlay-remove')),1);P['time-pos']=5
-- At the ends the picture stays in the window; one too small shows the time alone.
reset();down(91,634);_,add=sent('overlay-add');eq(add,nil);P[SCRUB].sheets['0']='/run/zero.bgra';move(90,634);_,add=sent('overlay-add');eq(add[3],8);eq(add[6],0);press('escape');up(90,634)
eq((sent('overlay-remove')),1)
width,height=640,200;reset();mx,my=25,176;down(25,176);assert(overlay.data:find('Enter to seek',1,true));eq((sent('overlay-add')),0);press('escape');up(25,176)
width,height=1280,720;P[SCRUB]=nil
-- Cancel an unfinished scrub without issuing a seek.
reset();down(640,634);press('escape');up(640,634);eq(acted(),0)
-- Relative transport buttons also cross the live stream's origin via the launcher.
reset();click(98,681);eq(last()[1],'script-message');eq(tonumber(last()[3]),55)
-- Keyboard seeking previews until Enter. Escape discards it.
reset();press('tab');press('tab');press('tab'); -- timeline is third after header buttons
press('right');eq(acted(),0);press('escape');eq(acted(),0)
press('right');press('enter');eq(last()[1],'seek');eq(last()[2],15)
-- Without timeline focus, arrows seek immediately, even when chrome was hidden.
reset();press('right');eq(last()[1],'seek');eq(last()[2],15)
-- Track selection uses actual mpv IDs; subtitles can be switched off.
reset();click(780,681);press('tab');press('enter');eq(P.aid,2)
reset();click(855,681);press('enter');eq(P.sid,'no')
-- Long lists remain navigable by keyboard rather than being silently truncated.
P['track-list']={};for i=1,20 do table.insert(P['track-list'],{type='audio',id=i,lang='eng'}) end
reset();click(780,681);for i=1,19 do press('down') end;press('enter');eq(P.aid,20)
-- Settings don't change any video or colour properties.
reset();click(1035,681);press('down');press('down');press('down');press('enter');eq(P.speed,1.25)
-- Visibility telemetry changes once per actual overlay transition, even
-- under repeated redraws. No renderer sampling on the controls thread.
eq(visibility_writes,1)
eq(P['user-data/cinema-controls'].shown,true)
eq(P['user-data/cinema-controls'].transition,1)
-- Four-second auto-hide, held open while paused or during a scrub.
reset();now=5;timers[1]();eq(overlay.removed,true)
eq(visibility_writes,2)
eq(P['user-data/cinema-controls'].shown,false)
eq(P['user-data/cinema-controls'].transition,2)
press('right');eq(overlay.removed,false);eq(last()[1],'seek')
eq(visibility_writes,3)
eq(P['user-data/cinema-controls'].shown,true)
eq(P['user-data/cinema-controls'].transition,3)
eq(reads['vo-passes'],nil)
-- Ordinary keyboard focus still permits auto-hide.
press('tab');now=10;timers[1]();eq(overlay.removed,true)
P.pause=true;reset();now=20;timers[1]();eq(overlay.removed,false)
P.pause=false;reset();down(640,634);now=30;timers[1]();eq(overlay.removed,false);press('escape')
-- Capability-bearing URLs are never shown as a title; ASS markup stays literal.
P['force-media-title']='https://media1/secret-session/master.m3u8';reset();assert(not overlay.data:find('secret-session',1,true))
P['force-media-title']='Movie {\\bord99}';reset();assert(overlay.data:find('Movie \\{',1,true))
-- Narrow windows wrap tools above the seek row and retain all transport actions.
width=560;reset();assert(overlay.data:find('Fullscreen',1,true)); click(155,681);eq(last()[1],'cycle');eq(last()[2],'pause')
-- Synthetic accessibility/IPC clicks arrive as press rather than down/up.
width=1280;reset();move(780,681);bindings['cinema-click']({event='press'})
assert(overlay.data:find('Audio tracks',1,true))
-- Complete VOD streams use local time, without the live-session offset.
P['user-data/osc/film']=nil;P.duration=7200;P['time-pos']=100
reset();click(222,681);eq(last()[1],'seek');eq(last()[2],110)
-- Native application data is observed, including while playback is paused.
local function update(name,value)
    P[name]=value
    for _,callback in ipairs(watchers[name] or {}) do callback(name,value) end
    drain()
end
local function context(extra)
    local value={metadata={title='Pilot {\\bord99}',series_title='The Expedition',kind='episode',
        overview='A remote crew crosses the ridge.',year=2026,season_number=1,episode_number=2,runtime_ms=2520000},
        next={file_id=8,item_id=80,metadata={title='Across the Valley'}},
        quality={selected='auto',choices={{id='auto',label='Auto'},{id='original',label='Original'},{id='1080',label='1080p'}}},
        autoplay_next=true,busy=false}
    for k,v in pairs(extra or {}) do value[k]=v end
    return value
end
width=1280;reset();update('user-data/cinema',context())
assert(overlay.data:find('The Expedition · S01 E02 · 2026 · 42 min',1,true))
assert(overlay.data:find('Pilot \\{',1,true));assert(overlay.data:find('Across the Valley',1,true))
-- Requested 1080p never masquerades as the currently decoded 2160p picture.
update('video-params',{w=3840,h=2160})
local c=context();c.quality.selected='1080';update('user-data/cinema',c)
assert(overlay.data:find('Manual · 2160p',1,true));assert(not overlay.data:find('Manual · 1080p',1,true))
-- Only the supplied quality catalogue can produce an actionable quality row.
reset();click(930,681);press('down');press('enter')
eq(last()[1],'script-message');eq(last()[2],'cinema-quality');eq(last()[3],'original')
-- Duplicate transitions are suppressed before Python has even published busy.
local count=#commands;click(1070,560);eq(#commands,count)
update('user-data/cinema',context({busy=true}));click(1070,560);eq(#commands,count)
assert(overlay.data:find('Updating playback',1,true))
update('user-data/cinema',context());click(1070,560)
eq(last()[1],'script-message');eq(last()[2],'cinema-next');eq(#last(),2)
-- No arbitrary target ID is sent by the overlay: the server resolves next.
update('user-data/cinema',context({next=false}));assert(not overlay.data:find('Next episode',1,true))
-- Autoplay appears in Settings and is explicitly changed through the launcher.
reset();update('user-data/cinema',context());click(1035,681)
for i=1,9 do press('down') end;press('enter')
eq(last()[2],'cinema-autoplay');eq(last()[3],'no')
-- An authoritative empty candidate array cannot invent manual quality options.
reset();update('user-data/cinema',context({quality={selected='auto',choices={}}}));click(930,681)
assert(overlay.data:find('Quality choices are unavailable',1,true));local count_before=#commands
press('enter');eq(#commands,count_before)
-- The title's own HDR10+ is a range choice, never a brightness mapping.
do
    local ranged=context({output={{id='auto',label='Dolby Vision',selected=true,choice='range'},
                                  {id='hdr10plus',label='HDR10+ (authored)',choice='range'}}})
    reset();update('user-data/cinema',ranged);click(930,681)
    assert(overlay.data:find('HDR10+ (authored)',1,true))
    for i=1,4 do press('down') end
    press('enter');eq(last()[2],'cinema-title');eq(last()[3],'range:hdr10plus')
    reset();update('user-data/cinema',context())
end
-- A disabled route explains itself and cannot dispatch a request. Returning
-- to Auto can clear a stale saved choice even when Auto is already playing.
do
    local scoped=context({output={{id='absolute',label='DV · Absolute'},
                                  {label='HDR10+',reason='No independent metadata selector'}}})
    scoped.quality.forget=true
    reset();update('user-data/cinema',scoped);click(930,681)
    assert(overlay.data:find('No independent metadata selector',1,true))
    for i=1,4 do press('down') end
    press('enter');eq(#commands,0)
    press('up');press('enter');eq(last()[2],'cinema-title');eq(last()[3],'brightness:absolute')
    reset();update('user-data/cinema',scoped);click(930,681);press('enter')
    eq(last()[2],'cinema-quality');eq(last()[3],'auto')
    reset();update('user-data/cinema',scoped);click(855,681);press('enter')
    eq(last()[2],'cinema-title');eq(last()[3],'sub:-1')
    reset();update('user-data/cinema',scoped);click(1035,681)
    for i=1,11 do press('down') end
    press('enter');eq(last()[3],'sub_delay:+')
    -- Picture output rows close the settings menu: speed 6, audio sync 3,
    -- autoplay 1, subtitle sync 3, zoom 3, reset 1, then desktop and TV.
    local tv=context({picture_output={chosen='desktop',active='desktop',connector='HDMI-A-1'}})
    reset();update('user-data/cinema',tv);click(1035,681)
    for i=1,18 do press('down') end
    assert(overlay.data:find('Picture on the TV',1,true) and overlay.data:find('HDMI-A-1',1,true))
    press('enter');eq(last()[2],'cinema-output');eq(last()[3],'tv')
    tv.picture_output={chosen='tv',active='desktop',connector='HDMI-A-1'}
    reset();update('user-data/cinema',tv);click(1035,681)
    for i=1,18 do press('down') end
    assert(overlay.data:find('next time you press Play',1,true))
    local unavailable=context({picture_output={chosen='desktop',active='desktop',
        reason='No television output is offered for lease'}})
    reset();update('user-data/cinema',unavailable);click(1035,681)
    for i=1,18 do press('down') end
    assert(overlay.data:find('No television output is offered for lease',1,true))
    press('enter');eq(#commands,0)
    reset();update('user-data/cinema',context())
end
-- Both Info entry points show playback observations, including changes without
-- a property notification. This executes the shipped script, not a row replica.
local function test_info_buttons_report_live_observations()
    local function contents()
        local pieces={overlay.data}
        for i=1,60 do press('down');pieces[#pieces+1]=overlay.data end
        return table.concat(pieces,'\n')
    end
    local function contains(value,part) assert(value:find(part,1,true),part..' missing') end
    reset();update('user-data/cinema',context({playback={mode='transcode',transport='hls',session='live'}}))
    P['video-codec']='HEVC';P['video-format']='hevc';P['idle-active']=false
    P['video-dec-params']={w=3840,h=2160}
    P['video-params']={w=3840,h=2160,pixelformat='cuda',['hw-pixelformat']='p010',
        gamma='pq',primaries='bt.2020',colormatrix='dolbyvision',colorlevels='limited'}
    P['osd-dimensions']={w=2560,h=1600,ml=0,mr=0,mt=80,mb=80}
    P['video-target-params']={gamma='pq',primaries='bt.2020',['max-luma']=465}
    P['current-vo']='gpu-next';P['current-gpu-context']='waylandvk';P['hwdec-current']='nvdec'
    P['estimated-vf-fps']=23.976;P['video-bitrate']=24500000
    P['frame-drop-count']=0;P['decoder-frame-drop-count']=2
    P['track-list']={{type='audio',selected=true,codec='eac3',lang='eng'}}
    P['audio-params']={channels='5.1',samplerate=48000,format='floatp'}
    P['audio-out-params']={channels='stereo',samplerate=48000,format='float'}
    P['current-ao']='pipewire';P['audio-bitrate']=768000;P['avsync']=-0.012;P['audio-delay']=0.05
    P['demuxer-cache-state']={['cache-duration']=17.25,['raw-input-rate']=4000000,['fw-bytes']=1234567}
    local previous=reads['hwdec-current'] or 0
    timers[1]();eq(reads['hwdec-current'] or 0,previous)
    click(1125,681)
    contains(overlay.data,'Playback info');assert(not overlay.data:find('A remote crew',1,true))
    local value=contents()
    for _,part in ipairs({'Method: Transcode','Segmented HLS','Live HLS session',
            'Stream frame (mpv decoder): 3840×2160','Player window size: 2560×1600','Video display area: 2560×1440',
            'cuda · p010','Dolby Vision (mpv matrix)','bt.2020 · pq','465 nits',
            'gpu-next · waylandvk','Decoder: nvdec','23.98 fps','24 Mb/s',
            'Dropped frames (renderer): 0','Dropped frames (decoder): 2','eac3 · eng',
            '5.1 · 48000 Hz · floatp','pipewire · stereo','768 kb/s','-12 ms','+50 ms',
            '17.2 s','32 Mb/s','1234567 B'}) do contains(value,part) end
    -- Paused samples still refresh; neither a notification nor transport command is needed.
    for i=1,60 do press('up') end
    for i=1,60 do
        if overlay.data:find('Decoder: nvdec',1,true) then break end
        press('down')
    end
    contains(overlay.data,'Decoder: nvdec')
    P.pause=true;P['frame-drop-count']=11;P['hwdec-current']='no'
    P['demuxer-cache-state']={['cache-duration']=2.5}
    timers[1]();contains(overlay.data,'Decoder: Software (mpv)')
    for i=1,60 do press('up') end
    value=contents();contains(value,'Software (mpv)');contains(value,'Dropped frames (renderer): 11')
    contains(value,'2.5 s');assert(not value:find('17.2 s',1,true))
    -- Late unavailable/malformed values replace old facts, never become zero or requested options.
    P['hwdec-current']=nil;P['frame-drop-count']=nil;P['video-dec-params']='unavailable'
    P['osd-dimensions']={w=1920};P['demuxer-cache-state']=nil
    P.hwdec='auto-safe';P.vo='gpu-next';P['current-vo']=nil;P['current-gpu-context']=nil
    P['video-codec']='https://media1/private?token=secret';P['video-format']='/private/media.mkv'
    P['video-target-params']={['max-luma']=0};P['estimated-vf-fps']=0/0
    timers[1]();for i=1,60 do press('up') end
    value=contents()
    for _,part in ipairs({'Stream frame (mpv decoder): Unavailable','Player window size: Unavailable','Video display area: Unavailable',
            'Decoder: Unavailable','Renderer: Unavailable','Dropped frames (renderer): Unavailable',
            'Frame rate (estimated): Unavailable','VO target peak: Unavailable',
            'Stream format: Unavailable','Demuxer buffered bytes: Unavailable'}) do contains(value,part) end
    assert(not value:find('token=secret',1,true));assert(not value:find('/private',1,true))
    assert(not value:find('auto-safe',1,true))
    press('escape');previous=reads['hwdec-current'];timers[1]();eq(reads['hwdec-current'],previous)
    click(1100,34);contains(overlay.data,'Playback info');contains(contents(),'Decoder: Unavailable')
    press('escape');P.pause=false
    -- A narrow panel wraps every diagnostic line; all rows remain reachable.
    width=560;reset();click(400,575);value=contents();contains(value,'Demuxer buffered bytes')
    contains(value,'Unavailable');assert(not value:find('A remote crew',1,true))
    width=1280;reset()
end
test_info_buttons_report_live_observations()
-- The core can lose a property between separate Lua requests. Alternating
-- getters prove each sample is checked and formatted from the same value.
local function test_info_reads_each_sync_sample_once()
    width=1280;reset();click(1125,681)
    for i=1,60 do
        if overlay.data:find('Audio delay (applied):',1,true) then break end
        press('down')
    end
    local calls={avsync=0,['audio-delay']=0}
    for name in pairs(calls) do
        local property=name
        read_overrides[property]=function()
            calls[property]=calls[property]+1
            if calls[property]%2==1 then return property=='avsync' and 0.012 or 0.025 end
        end
    end
    timers[1]();eq(calls.avsync,1);eq(calls['audio-delay'],1)
    assert(overlay.data:find('AV sync difference: +12 ms',1,true))
    assert(overlay.data:find('Audio delay (applied): +25 ms',1,true))
    timers[1]();eq(calls.avsync,2);eq(calls['audio-delay'],2)
    assert(overlay.data:find('AV sync difference: Unavailable',1,true))
    assert(overlay.data:find('Audio delay (applied): Unavailable',1,true))
    read_overrides={};reset()
end
test_info_reads_each_sync_sample_once()
local function test_info_dynamic_range_requires_transfer()
    width=1280;reset();click(1125,681)
    for i=1,60 do
        if overlay.data:find('Dynamic range:',1,true) then break end
        press('down')
    end
    press('down');press('down') -- keep the adjacent Input color row visible too
    for _,matrix in ipairs({'bt.709','bt.2020-ncl'}) do
        P['video-params']={colormatrix=matrix};timers[1]()
        assert(overlay.data:find('Dynamic range: Unavailable',1,true))
        assert(overlay.data:find('Input color: '..matrix,1,true))
    end
    for _,sample in ipairs({{'srgb','SDR (mpv transfer)'},{'bt.1886','SDR (mpv transfer)'},
            {'pq','PQ HDR'},{'hlg','HLG HDR'},{'unrecognized','Unavailable'}}) do
        P['video-params']={gamma=sample[1],colormatrix='bt.709'};timers[1]()
        assert(overlay.data:find('Dynamic range: '..sample[2],1,true))
    end
    reset()
end
test_info_dynamic_range_requires_transfer()
-- The processing pill follows the authoritative launcher fact, never source HDR.
reset();update('user-data/cinema',{tone_mapping=true})
assert(overlay.data:find('Tone mapping',1,true))
update('user-data/cinema',{tone_mapping=false})
assert(not overlay.data:find('Tone mapping',1,true))
update('user-data/cinema',{})
P['video-params']={gamma='pq'};timers[1]()
assert(not overlay.data:find('Tone mapping',1,true))
P['video-params']={}
-- Open menus win input over the underlying Next card at the same coordinates.
reset();update('user-data/cinema',context());click(930,681)
click(1070,565);assert(not last() or last()[2]~='cinema-next')
-- Compact controls occupy separate rows; next does not intercept transport.
width=560;reset();update('user-data/cinema',context());click(155,681)
eq(last()[1],'cycle');eq(last()[2],'pause')
click(250,575);press('down');press('enter');eq(last()[2],'cinema-quality')
-- Errors are escaped and visible while real transport remains usable.
reset();update('user-data/cinema',context({error='Quality refused {\\bord99}'}))
assert(overlay.data:find('Quality refused \\{',1,true));click(155,681);eq(last()[2],'pause')
-- An early EOF exposes recovery without advancing or issuing duplicate requests.
width=1280;reset();update('user-data/cinema',context());click(1125,681)
assert(overlay.data:find('Playback info',1,true))
update('user-data/cinema',context({retryable=true,error='Playback ended early.'}))
assert(not overlay.data:find('Method: ',1,true))
assert(overlay.data:find('Retry',1,true));click(640,150)
eq(last()[1],'script-message');eq(last()[2],'cinema-retry');eq(#last(),2)
local retry_commands=#commands;click(640,150);eq(#commands,retry_commands)
update('user-data/cinema',context({retryable=true,error='Playback ended early.',busy=true}))
click(640,150);eq(#commands,retry_commands)
update('user-data/cinema',context({retryable=false}));assert(not overlay.data:find('Retry',1,true))
-- Selecting the current Auto row is a no-op and never fences a later Next.
reset();update('user-data/cinema',context());click(930,681);press('enter')
eq(#commands,0);assert(not overlay.data:find('Playback quality',1,true))
click(1070,560);eq(last()[2],'cinema-next')
-- The same applies to selected Original; subsequent autoplay still reaches native.
reset();local original=context();original.quality.selected='original'
update('user-data/cinema',original);click(930,681);press('down');press('enter')
eq(#commands,0);assert(not overlay.data:find('Playback quality',1,true))
click(1035,681);for i=1,9 do press('down') end;press('enter')
eq(last()[2],'cinema-autoplay');eq(last()[3],'no')
-- Quality pills: what is playing, the web player's fact badges, beside the title.
local function pills_case(video, renderer, source, enhancement, audio)
    P['video-params']=video
    P['track-list']={{type='video',id=1,selected=true,['dolby-vision-profile']=video.profile},
        {type='audio',id=2,selected=true,codec='truehd',title='English',['demux-channel-count']=8}}
    reset()
    update('user-data/cinema-video',{source=source or {hdr='dolby_vision',dv_profile=7,dv_el_present=true},
        renderer=renderer,enhancement=enhancement,audio=audio or {objects={'Dolby Atmos'}}})
    return overlay.data
end
-- A pill is its own ASS event: the escaped text right after the override block.
local function has(data,value) return data:find('}'..value..'\n',1,true)~=nil end
local native={kind='native',label='shared native Dolby renderer',target_nits=1000}
local dv={w=3840,h=2160,colormatrix='dolbyvision',profile=7}
width=1280
-- Profile 7 through the private build: EL, RPU and DYN applied on this device;
-- FEL is never claimed locally, since full and minimal layers are not told apart.
local data=pills_case(dv,native)
for _,value in ipairs({'2160p','DV P7','EL','RPU','DYN','ATMOS 7.1'}) do assert(has(data,value),value) end
assert(not has(data,'FEL'));assert(not data:find('→',1,true))
-- A Profile 7 → 8.1 delivery is named; its pass-through RPU and dropped EL are not claimed.
data=pills_case({w=3840,h=2160,colormatrix='dolbyvision',profile=8},native)
assert(has(data,'DV P7 → DV P8'));assert(not has(data,'EL'));assert(not has(data,'RPU'));assert(has(data,'DYN'))
-- Dolby Vision removed on the way: an HDR10 picture claims no Dolby enhancement.
data=pills_case({w=3840,h=2160,colormatrix='bt.2020-ncl',gamma='pq',profile=7},native)
assert(has(data,'DV P7 → HDR10'));assert(not has(data,'RPU'));assert(not has(data,'DYN'))
-- The private build saying the frame had no RPU wins over mpv's matrix.
data=pills_case(dv,{kind='none',label='none (no Dolby Vision RPU)'})
assert(not has(data,'RPU'));assert(not has(data,'EL'))
-- A system mpv (no renderer line) still applies the RPU, but EL is not claimed.
data=pills_case(dv,nil);assert(has(data,'RPU'));assert(has(data,'DYN'));assert(not has(data,'EL'))
-- A named case runs at once; the name is what a Regression-Test field cites.
local function test(name,body) body() end
test('el_pill_follows_the_native_composition_level',function()
    -- An mpv that reports enhancement-layer composition decides EL for its native
    -- renderer as a level: the layer lost while mapping still succeeds clears it.
    -- Never read on a render: mpv answers it on the video-output thread, up to a
    -- frame later, and per-frame renders would then starve the hide timer.
    read_overrides['native-dovi-target-state']=function() error('native-dovi-target-state read on render') end
    local function native_state(composed) return {active=true,generation=1,['enhancement-layer-composed']=composed} end
    update('native-dovi-target-state',native_state(false))
    data=pills_case(dv,native);assert(not has(data,'EL'));assert(has(data,'RPU'));assert(has(data,'DYN'))
    assert(watchers['native-dovi-target-state'],'the overlay follows the level')
    update('native-dovi-target-state',native_state(true))
    assert(has(overlay.data,'EL'),'a change of the level redraws the pills')
    local reconstructed=native_state(true)
    reconstructed['physical-mapped']=false
    reconstructed['enhancement-layer-nlq-active']=true
    update('native-dovi-target-state',reconstructed)
    data=pills_case(dv,native)
    assert(has(data,'FEL')); assert(not has(data,'DYN')); assert(has(data,'RPU'))
    update('native-dovi-target-state',native_state(true))
    -- The level attests composition by itself, before any renderer line arrives
    -- and whatever the stream claims.
    data=pills_case(dv,nil,{hdr='dolby_vision',dv_profile=7});assert(has(data,'EL'))
    -- A renderer other than the native one keeps the inference from the stream.
    update('native-dovi-target-state',native_state(false))
    data=pills_case(dv,{kind='closed_form',label='closed-form CM v4.0'});assert(has(data,'EL'))
    -- An mpv whose property predates the level keeps the stream inference.
    update('native-dovi-target-state',{active=true,generation=1})
    data=pills_case(dv,native);assert(has(data,'EL'))
    data=pills_case(dv,native,{hdr='dolby_vision',dv_profile=7});assert(not has(data,'EL'))
    -- Still no EL without a Dolby Vision picture, whatever the level says.
    update('native-dovi-target-state',native_state(true))
    data=pills_case({w=3840,h=2160,colormatrix='bt.2020-ncl',gamma='pq',profile=7},native);assert(not has(data,'EL'))
    update('native-dovi-target-state',nil)
    read_overrides['native-dovi-target-state']=nil
end)
-- A carried route's server pill holds only while mpv renders Dolby Vision.
local carried={active={'DYN'},details={{badge='DYN',active=true,text='DYN: dynamic metadata reaches the display'}}}
data=pills_case({w=1920,h=1080,gamma='pq'},nil,{hdr='dolby_vision',dv_profile=8},carried)
assert(has(data,'1080p'));assert(has(data,'DV P8 → HDR10'));assert(not has(data,'DYN'))
data=pills_case({w=1920,h=1080,colormatrix='dolbyvision',profile=8},{kind='none',label='none (no Dolby Vision RPU)'},
    {hdr='dolby_vision',dv_profile=8},carried)
assert(not has(data,'DYN'))
-- A processed route's server pills and HDR10-E range stand as its report states.
data=pills_case({w=3840,h=2160,gamma='pq'},nil,nil,{active={'FEL','RPU','DYN'},processed='HDR10-E',
    details={{badge='FEL',active=true,text='FEL: full enhancement layer reconstructed into the picture'}}})
assert(has(data,'DV P7 → HDR10-E'));assert(has(data,'FEL'));assert(has(data,'RPU'));assert(has(data,'DYN'))
-- An SDR source has no range pill; the audio pill still shows.
data=pills_case({w=1280,h=720,gamma='bt.1886'},nil,{})
assert(has(data,'720p'));assert(not has(data,'SDR'));assert(has(data,'ATMOS 7.1'))
-- A narrow window drops audio and resolution before it would split the enhancement group.
width=560;data=pills_case(dv,native)
assert(has(data,'DV P7'));assert(has(data,'EL'));assert(has(data,'RPU'));assert(has(data,'DYN'))
assert(has(data,'2160p'));assert(not has(data,'ATMOS 7.1'))
update('user-data/cinema',{tone_mapping=true})
assert(has(overlay.data,'DV P7'));assert(not has(overlay.data,'DYN'),'whole group dropped, never split')
update('user-data/cinema',{})
width=1280
-- Playback info names the mapper and says why each enhancement is or is not active.
pills_case(dv,native);click(1125,681)
for i=1,60 do if overlay.data:find('Dolby Vision mapper:',1,true) then break end; press('down') end
assert(overlay.data:find('Dolby Vision mapper: shared native Dolby renderer',1,true))
for i=1,4 do press('down') end
assert(overlay.data:find('Dolby Vision enhancements: EL · RPU · DYN',1,true))
assert(overlay.data:find('● EL: the dual-layer Profile 7 stream',1,true))
update('native-dovi-target-state',{active=true,generation=1,['enhancement-layer-composed']=true})
timers[1]()
assert(overlay.data:find("● EL: plurx Player's Dolby renderer composed the enhancement layer",1,true))
assert(overlay.data:find('(full or minimal is not reported)',1,true))
update('native-dovi-target-state',nil)
-- Object audio is the server's probe fact for the playing track, never a title.
test('audio_pill_reads_object_facts_not_titles',function()
    local picture={w=1280,h=720,gamma='bt.1886'}
    assert(has(pills_case(picture,nil,{},nil,{objects={'DTS:X'}}),'DTS:X 7.1'))
    assert(has(pills_case(picture,nil,{},nil,{objects={''}}),'TRUEHD 7.1'),'no objects found')
    assert(has(pills_case(picture,nil,{},nil,{objects={'','Dolby Atmos'}}),'TRUEHD 7.1'),'lists that do not match mark nothing')
    assert(has(pills_case(picture,nil,{},nil,{delivered='Copy · EAC3 · 6 ch · Dolby Atmos',playing='Dolby Atmos'}),'ATMOS 7.1'))
    P['track-list'][2].title='Dolby Atmos';update('user-data/cinema-video',{source={},audio={playing=''}})
    assert(has(overlay.data,'TRUEHD 7.1'),'a title is not a fact')
end)
test('playback_info_says_what_audio_is_delivered_and_why',function()
    pills_case({w=1280,h=720,gamma='bt.1886'},nil,{},nil,{delivered='Copy · EAC3 · 6 ch · Dolby Atmos',playing='Dolby Atmos',reason='Its own track is sent'})
    click(1125,681)
    for i=1,60 do if overlay.data:find('Its own track is sent',1,true) then break end; press('down') end
    assert(overlay.data:find('Delivered audio: Copy · EAC3 · 6 ch · Dolby Atmos',1,true))
    assert(overlay.data:find('Its own track is sent',1,true))
end)
-- The server's complete-title scan names the layer: a MEL title's EL pill says
-- the composed layer is minimal and adds no picture detail, never FEL.
local mel_row='MEL: minimal enhancement layer delivered for the display — it adds no picture detail; the Dolby grade is in the RPU'
test('el_pill_names_the_scanned_layer_kind',function()
    local data=pills_case(dv,native,nil,{active={'DYN'},el_kind='mel',details={{badge='FEL',active=false,text=mel_row}}})
    assert(has(data,'MEL') and not has(data,'EL'),'a MEL title names its EL pill MEL')
    data=pills_case(dv,native,nil,{active={'DYN'},el_kind='fel'})
    assert(has(data,'FEL') and not has(data,'EL'),'a FEL title names its EL pill FEL')
    data=pills_case(dv,native,nil,{active={'FEL','DYN'},el_kind='fel'})
    local _,fels=data:gsub('}FEL\n','');eq(fels,1)
    assert(has(pills_case(dv,native,nil,{active={'DYN'}}),'EL'),'an unclassified layer keeps EL')
end)
-- The renderer names the composed layer from its own per-frame NLQ level,
-- before any title scan, and the server's el_kind is only the cross-check.
test('el_pill_names_the_renderer_layer_kind',function()
    read_overrides['native-dovi-target-state']=function() error('native-dovi-target-state read on render') end
    local function state(nlq) return {active=true,generation=1,['enhancement-layer-composed']=true,['enhancement-layer-nlq-active']=nlq} end
    update('native-dovi-target-state',state(true))
    local data=pills_case(dv,native,nil,{active={'DYN'}})
    assert(has(data,'FEL') and not has(data,'EL'),'an unscanned title with an active NLQ says FEL')
    update('native-dovi-target-state',state(false))
    assert(has(overlay.data,'MEL') and not has(overlay.data,'FEL'),'the pill follows the level')
    data=pills_case(dv,native,nil,{active={'DYN'},el_kind='mel'})
    assert(has(data,'MEL') and not has(data,'MEL!'),'agreement draws one plain name')
    -- A disagreement keeps the renderer's name, marked; the panel names both.
    data=pills_case(dv,native,nil,{active={'DYN'},el_kind='fel'})
    assert(has(data,'MEL!') and not has(data,'FEL'),'a disagreement is marked')
    update('native-dovi-target-state',state(true))
    data=pills_case(dv,native,nil,{active={'DYN'},el_kind='mel'})
    assert(has(data,'FEL!'),'a renderer FEL against a scanned MEL is marked')
    -- The server's own FEL claim is its side of the cross-check: never a
    -- second pill, and marked when the renderer disagrees.
    update('native-dovi-target-state',state(false))
    data=pills_case(dv,native,nil,{active={'FEL','DYN'}})
    assert(has(data,'MEL!') and not has(data,'FEL'),'a server FEL claim against a renderer MEL is marked')
    update('native-dovi-target-state',state(true))
    data=pills_case(dv,native,nil,{active={'FEL','DYN'},el_kind='fel'})
    local _,fels=data:gsub('}FEL\n','');eq(fels,1);assert(not has(data,'FEL!'))
    -- The level speaks only for a Dolby Vision picture.
    data=pills_case({w=3840,h=2160,colormatrix='bt.2020-ncl',gamma='pq',profile=7},native,nil,{active={'DYN'},el_kind='mel'})
    assert(not has(data,'FEL!') and not has(data,'FEL'))
    -- Without a renderer line the native level still names the layer.
    data=pills_case(dv,nil,nil,{active={'DYN'}});assert(has(data,'FEL'))
    -- No composed layer: no EL pill, whatever the NLQ field says.
    update('native-dovi-target-state',{active=true,generation=1,['enhancement-layer-composed']=false,['enhancement-layer-nlq-active']=false})
    data=pills_case(dv,native,nil,{active={'DYN'},el_kind='fel'})
    assert(not has(data,'FEL') and not has(data,'MEL') and not has(data,'EL'))
    -- An mpv without the field keeps the server's name alone.
    update('native-dovi-target-state',{active=true,generation=1,['enhancement-layer-composed']=true})
    data=pills_case(dv,native,nil,{active={'DYN'},el_kind='mel'})
    assert(has(data,'MEL') and not has(data,'MEL!'))
    -- Another renderer ignores the native level.
    update('native-dovi-target-state',state(true))
    data=pills_case(dv,{kind='closed_form',label='closed-form CM v4.0'},nil,{active={'DYN'},el_kind='mel'})
    assert(has(data,'MEL') and not has(data,'FEL!'))
    update('native-dovi-target-state',nil)
    read_overrides['native-dovi-target-state']=nil
end)
pills_case(dv,native,nil,{active={'DYN'},el_kind='mel',details={{badge='FEL',active=false,text=mel_row}}});click(1125,681)
for i=1,60 do if overlay.data:find('Dolby Vision mapper:',1,true) then break end; press('down') end
-- The panel wraps long rows; read its visible text as one run.
local function panel_run()
    local run={}
    for text in overlay.data:gmatch('\\an7[^}]*}([^\n]*)') do run[#run+1]=text end
    return table.concat(run,' ')
end
for i=1,4 do press('down') end
local first=panel_run();press('down');press('down')
local shown=first..' '..panel_run()
assert(shown:find(mel_row,1,true))
assert(shown:find('which pairs its enhancement layer — a minimal enhancement layer (MEL), which adds no picture detail',1,true))
assert(not shown:find('FEL: delivered',1,true))
assert(shown:find('Dolby Vision enhancements: MEL · RPU · DYN',1,true))
update('native-dovi-target-state',{active=true,generation=1,['enhancement-layer-composed']=true})
timers[1]()
assert(panel_run():find("rendered picture — a minimal enhancement layer (MEL), which adds no picture detail",1,true))
-- With the renderer's kind the row names its source and the cross-check.
update('native-dovi-target-state',{active=true,generation=1,['enhancement-layer-composed']=true,['enhancement-layer-nlq-active']=true})
timers[1]()
assert(panel_run():find("the full enhancement layer (FEL); the server's title scan says MEL, which disagrees",1,true))
update('native-dovi-target-state',{active=true,generation=1,['enhancement-layer-composed']=true,['enhancement-layer-nlq-active']=false})
timers[1]()
assert(panel_run():find("which adds no picture detail, as the server's title scan says",1,true))
update('native-dovi-target-state',nil)
update('user-data/cinema-video',{});P['video-params']={};P['track-list']={};reset()
-- No path, including the Info panel's 5 Hz refresh, ever reads the level synchronously.
eq(reads['native-dovi-target-state'],nil)
-- The server's Dolby Vision metadata and display target rows, under the three
-- headings. Every page of the panel is gathered; first occurrences give order.
local function info_text(provenance)
    P['video-params']=dv;reset()
    update('user-data/cinema-video',{source={hdr='dolby_vision',dv_profile=7,dv_el_present=true},
        renderer=native,provenance=provenance})
    click(1125,681)
    local pieces={overlay.data}
    for i=1,80 do press('down');pieces[#pieces+1]=overlay.data end
    for i=1,80 do press('up') end
    press('escape')
    return table.concat(pieces,'\n')
end
local function at(text,part) return assert(text:find(part,1,true),part..' missing') end
local metadata={value='HDR10+ dynamic metadata applied',rows={
    {label='In the file',text='Dolby Vision RPU, CM v4.0, L1 and L2 trims'},
    {label='Applied by Cinema',text='HDR10+ dynamic metadata applied'},
    {label='Left for the display',text='Nothing: the picture is fully mapped'}}}
local function target(mapped,reported,title)
    return {value=mapped,rows={{label='Reported peak',text=reported or '800 nits'},
        {label='Mapped for',text=mapped},{label='Title peak',text=title or '4000 nits'}}}
end
-- Targeted, not targeted and already fits.
for _,mapped in ipairs({'1000 nits','Not targeted — the display did not report a peak',
        'Not needed — the title already fits a 1000-nit display'}) do
    local text=info_text({dv_metadata=metadata,display_target=target(mapped)})
    at(text,'Dolby Vision metadata: HDR10+ dynamic metadata applied')
    at(text,'In the file: Dolby Vision RPU, CM v4.0')
    at(text,'Applied by Cinema: HDR10+ dynamic metadata applied')
    at(text,'Left for the display: Nothing')
    at(text,'Display target: '..mapped)
    at(text,'Reported peak: 800 nits');at(text,'Mapped for: '..mapped);at(text,'Title peak: 4000 nits')
    assert(at(text,'Dolby Vision metadata:')<at(text,'Display target:'))
    assert(at(text,'Left for the display:')<at(text,'Display target:'))
    assert(at(text,'Display target:')<at(text,'Renderer:'))
end
-- An unprocessed delivery has metadata and no display target; neither row says Unavailable.
local text=info_text({dv_metadata=metadata})
at(text,'Dolby Vision metadata:');assert(not text:find('Display target',1,true))
assert(not text:find('Dolby Vision metadata: Unavailable',1,true))
-- A missing or stale report leaves both rows out.
for _,none in ipairs({{},false}) do
    text=info_text(none or nil)
    assert(not text:find('Dolby Vision metadata',1,true));assert(not text:find('Display target',1,true))
    assert(not text:find('Left for the display',1,true))
end
-- Headings in order, with the new rows under Processing.
text=info_text({dv_metadata=metadata,display_target=target('1000 nits')})
local i,pr,o=at(text,'Input'),at(text,'Processing'),at(text,'Output')
assert(i<pr and pr<o)
assert(at(text,'Source dynamic range:')>i and at(text,'Source dynamic range:')<pr)
assert(at(text,'Dolby Vision metadata:')>pr and at(text,'Display target:')>pr and at(text,'Title peak:')<o)
assert(at(text,'Renderer:')>pr and at(text,'Renderer:')<o and at(text,'Player window size:')>o)
update('user-data/cinema-video',{});P['video-params']={};P['track-list']={};reset()
test('renders_coalesce_so_a_slow_render_cannot_starve_the_hide_timer',function()
    width=1280;P.pause=false;update('user-data/cinema',{});reset()
    local function deliver(name) for _,callback in ipairs(watchers[name]) do callback(name,P[name]) end end
    -- A burst of per-frame property changes queued together draws one frame,
    -- and only once the queue has drained.
    local before=overlay.renders
    for i=1,50 do
        P['time-pos']=i
        for _,name in ipairs({'time-pos','video-target-params','demuxer-cache-state','native-dovi-target-state'}) do deliver(name) end
    end
    eq(overlay.renders,before)
    drain();eq(overlay.renders,before+1);assert(overlay.data:find('}0:50\n',1,true),'the drawn frame is current')
    drain();eq(overlay.renders,before+1)
    -- The click binding a frame adds or removes reaches mpv in that same pass.
    move(0,360);assert(not bindings['cinema-click'])
    -- Over a control mpv must not take the drag to move the window with.
    eq(P['input-builtin-dragging'],true)
    move(640,634);assert(bindings['cinema-click']);eq(P['input-builtin-dragging'],false)
    move(0,360);eq(P['input-builtin-dragging'],true)
    local flushed=flushes;move(780,681);assert(bindings['cinema-click']);assert(flushes>flushed,'binding flushed')
    flushed=flushes;move(0,360);assert(not bindings['cinema-click']);assert(flushes>flushed,'unbinding flushed')
    -- mpv's loop at 24 fps with two property changes per frame, each render
    -- costing a whole frame (40 ms): synchronous renders never let the queue
    -- drain, so the hide timer never ran. Coalesced, it hides on time.
    -- (mpv coalesces a property's pending notifications; queuing each one
    -- here only lengthens the old backlog, as each render outlives a frame.)
    render_cost=0.04
    local timer,frame=raw_timers[1],1/24
    local queue,next_frame,due,start={},now,now+timer.period,now
    while now<start+20 and not overlay.removed do
        while next_frame<=now do
            queue[#queue+1]='time-pos';queue[#queue+1]='video-target-params'
            next_frame=next_frame+frame
        end
        if #queue>0 then
            local name=table.remove(queue,1);P['time-pos']=now;deliver(name)
        else
            if now>=due then due=now+timer.period;timer.f() end
            drain()
            if next_frame>now and due>now then now=math.min(next_frame,due) end
        end
    end
    render_cost=0
    eq(overlay.removed,true)
    assert(now-start<4+timer.period+0.1,'hidden after '..(now-start)..' s')
    reset()
end)
print('Cinema overlay: 32 control scenarios, 3 live playback Info regressions, 23 quality pill cases, the provenance rows and render coalescing passed')
