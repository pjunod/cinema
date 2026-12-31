-- Cinema's playback chrome, drawn inside mpv's existing video surface.
-- No video, colour, decoder or server-session options belong in this script.
local mp = require 'mp'
local assdraw = require 'mp.assdraw'
local opts = {accent = '6EA8FE', hide_ms = 4000}
require('mp.options').read_options(opts, 'cinema')
local overlay = mp.create_osd_overlay('ass-events')
local S = {shown = true, touched = 0, buttons = {}, focus = nil, menu = nil,
           row = 1, preview = nil, dragging = false, hover = nil, mouse_bound = false,
           native = {}}
local W, H = 1280, 720
local render, activity, mouse, click, key, play_pause
-- Every handler asks for a frame; one frame is drawn when the event queue
-- has drained. mpv's Lua loop runs timers only once wait_event returns none
-- and idle handlers just after them, so a render costing a whole video frame
-- can never keep the hide timer from running however often properties change.
local dirty = false
local function invalidate() dirty = true end
local function number(v) return type(v) == 'number' and v == v and math.abs(v) < math.huge end
local function clamp(v, lo, hi) return math.max(lo, math.min(hi, v)) end
local function prop(name, fallback) local v = mp.get_property_native(name); if v == nil then return fallback end; return v end
local function bgr(rgb) return rgb:sub(5,6)..rgb:sub(3,4)..rgb:sub(1,2) end
local accent = opts.accent:match('^%x%x%x%x%x%x$') and bgr(opts.accent) or 'FEA86E'
local function escape(s)
    -- Break ASS's backslash escapes with an invisible separator; braces are literal.
    return tostring(s or ''):gsub('\\', '\\\239\187\191'):gsub('{', '\\{'):gsub('\n', '\\N')
end
local function cinema()
    local value = prop('user-data/cinema', {})
    return type(value) == 'table' and value or {}
end
local function metadata()
    local value = cinema().metadata
    return type(value) == 'table' and value or {}
end
local function clean(value)
    return type(value) == 'string' and value or ''
end
local function title()
    if clean(metadata().title) ~= '' then return metadata().title end
    local value = prop('force-media-title', '')
    if value == '' then value = prop('metadata/by-key/title', 'Cinema') end
    -- Never display capability-bearing playback URLs as the movie's title.
    if value:match('^%a[%w+.-]*://') then return 'Cinema' end
    return value
end
local function time(s)
    if not number(s) then return '--:--' end
    s = math.floor(math.max(0, s))
    if s >= 3600 then return string.format('%d:%02d:%02d', math.floor(s/3600), math.floor(s/60)%60, s%60) end
    return string.format('%d:%02d', math.floor(s/60), s%60)
end
local function film()
    local f = prop('user-data/osc/film')
    if type(f) == 'table' and number(f.origin) and number(f.duration) and f.duration > 0 then return f end
end
local function duration() local f = film(); return f and f.duration or prop('duration', 0) end
local function position() local f = film(); return (f and f.origin or 0) + prop('time-pos', 0) end
local function seek(target)
    local d, f = duration(), film()
    if not number(target) or not number(d) or d <= 0 then return end
    target = clamp(target, 0, math.max(0, d - 0.05))
    local local_target = target - (f and f.origin or 0)
    local held = prop('duration', 0)
    if f and (local_target < 0 or local_target > held) then
        mp.commandv('script-message', 'osc-film-seek', tostring(target))
    else
        mp.commandv('seek', local_target, 'absolute+exact')
    end
end
local function label(track)
    local parts = {}
    if track.title and track.title ~= '' then parts[#parts+1] = track.title end
    if track.lang then parts[#parts+1] = track.lang end
    if track.codec then parts[#parts+1] = track.codec:upper() end
    if #parts == 0 then parts[1] = 'Track '..tostring(track.id) end
    return table.concat(parts, ' · ')
end
-- Metadata is prose, not ASS. Wrap by Unicode codepoint so long titles,
-- unbroken words and non-ASCII synopsis text remain readable in a clipped panel.
local function wrapped(value, columns)
    local lines, line, count = {}, '', 0
    local function flush()
        if line ~= '' then lines[#lines+1] = line; line=''; count=0 end
    end
    for paragraph in (clean(value):sub(1,16384)..'\n'):gmatch('(.-)\n') do
        for word in paragraph:gmatch('%S+') do
            local chars = {}
            for c in word:gmatch('[^\128-\191][\128-\191]*') do chars[#chars+1]=c end
            if count > 0 then
                if count+1+#chars > columns then flush()
                else line=line..' '; count=count+1 end
            end
            for _,c in ipairs(chars) do
                if count == columns then flush() end
                line=line..c; count=count+1
            end
        end
        flush()
    end
    return lines
end
local function metadata_details(m)
    local parts = {}
    if clean(m.series_title) ~= '' then parts[#parts+1]=m.series_title end
    if number(m.season_number) and number(m.episode_number) then
        parts[#parts+1]=string.format('S%02d E%02d',m.season_number,m.episode_number)
    end
    if number(m.year) then parts[#parts+1]=tostring(m.year) end
    if number(m.runtime_ms) and m.runtime_ms > 0 then
        parts[#parts+1]=string.format('%d min',math.floor(m.runtime_ms/60000+0.5))
    end
    if #parts == 0 and clean(m.air_date) ~= '' then parts[1]=m.air_date end
    return table.concat(parts,' · ')
end
local function busy() return cinema().busy == true or S.request_pending ~= nil end
local function request(name,value)
    if busy() then return end
    S.request_pending=name
    if value then mp.commandv('script-message',name,value)
    else mp.commandv('script-message',name) end
    activity()
end
local function next_episode()
    local next = cinema().next
    return type(next) == 'table' and type(next.metadata) == 'table' and next or nil
end
-- Read only documented mpv observations. Missing values stay unknown, including
-- after a file/quality transition; requested options never stand in for output.
local function observed(value)
    if type(value) ~= 'string' or value == '' or value:find('://',1,true)
            or value:match('^[/~]') or value:find('token=',1,true) then return nil end
    return value:gsub('[%c]',' '):sub(1,300)
end
local function measurement(value, format)
    if number(value) and value >= 0 then return string.format(format,value) end
end
local function dimensions(p, x, y)
    if number(p[x]) and p[x]>0 and number(p[y]) and p[y]>0 then
        return string.format('%d×%d',p[x],p[y])
    end
end
local function joined(...)
    local values={}
    for i=1,select('#',...) do
        local value=select(i,...)
        if value then values[#values+1]=value end
    end
    if #values>0 then return table.concat(values,' · ') end
end
local function bitrate(value)
    if not number(value) or value<0 then return nil end
    if value<1000000 then return string.format('%.0f kb/s',value/1000) end
    return string.format(value<10000000 and '%.1f Mb/s' or '%.0f Mb/s',value/1000000)
end
local function audio_format(p)
    return joined(observed(p['hr-channels']) or observed(p.channels),
        measurement(p.samplerate,'%.0f Hz'),observed(p.format))
end
-- ---- quality pills: the web player's fact badges, drawn inside mpv --------
-- crates/plurxd/src/web/detail/dynamic-range.js `playerFactBadges`: resolution,
-- dynamic range (source → what is delivered), the active Dolby Vision
-- enhancements, then audio. The launcher supplies what only it knows
-- (badges.py: the file's grade, the server's enhancement, the renderer line);
-- everything about the current picture is read from mpv here.
local PILL = {res='6EA8FE', hdr='12B3A6', dv='C99A2B', audio='7F8FE0', enh='4BB9B2'}
local RANGE_SHORT = {dolby_vision='DV', hdr10='HDR10', hlg='HLG', sdr='SDR'}
local SDR_GAMMA = {srgb=true,['bt.1886']=true,['gamma2.2']=true,['gamma2.4']=true}
-- EL is this player's own fact. The private mpv's native-dovi-target-state
-- reports enhancement-layer-composed as a level: true while the picture its
-- native Dolby renderer reconstructs has the enhancement layer composed in. From
-- +rogdv5.8 it also reports enhancement-layer-nlq-active, the renderer's own
-- per-frame decision whether that composed layer is full (FEL: an active NLQ
-- residual) or minimal (MEL: an identity one). The EL pill follows that level
-- like the composition level. The server's complete-title classification (the
-- enhancement's el_kind) is the cross-check: when both name the layer and
-- disagree, the pill keeps the renderer's name with a mark and the Info row
-- names both. An mpv without the field keeps the server's name alone.
local ENHANCEMENTS = {'FEL','EL','RPU','DYN'}
local EL_KIND = {fel=' — the full enhancement layer (FEL)',
    mel=' — a minimal enhancement layer (MEL), which adds no picture detail'}
-- A badge's pill text. The EL pill names the layer FEL for a full layer and
-- MEL for a minimal one: the native renderer's kind when it reports one,
-- otherwise the server's title scan, as the panel does; an unnamed layer
-- keeps EL. A FEL label already on a pill (the server's own FEL claim) is not
-- drawn twice, and when the renderer names the layer that claim is only the
-- server's side of the cross-check.
local EL_LABEL = {fel='FEL', mel='MEL'}
-- The kind the native renderer reports for the presented picture: 'fel',
-- 'mel', or nil when it reports none (older mpv, another renderer, or no
-- composed layer).
local function renderer_el_kind(view)
    local n,r=view.native,view.renderer
    if r and r.kind~='native' then return nil end
    if view.p.colormatrix~='dolbyvision' then return nil end
    if n['enhancement-layer-composed']~=true then return nil end
    local nlq=n['enhancement-layer-nlq-active']
    if type(nlq)~='boolean' then return nil end
    return nlq and 'fel' or 'mel'
end
-- The renderer's kind, then the server's; the second value is true when both
-- name the layer and disagree.
-- The server's side: its title scan, else its own active FEL claim.
local function server_el_kind(view)
    local e=view.enhancement
    if not e then return nil end
    if EL_LABEL[e.el_kind] then return e.el_kind end
    for _,badge in ipairs(type(e.active)=='table' and e.active or {}) do
        if badge=='FEL' then return 'fel' end
    end
end
local function el_kind(view)
    local scan=server_el_kind(view)
    local mine=renderer_el_kind(view)
    if mine then return mine,scan~=nil and scan~=mine,scan end
    return scan,false,scan
end
local function badge_labels(badges,view)
    local k,disagree=el_kind(view)
    local kind=EL_LABEL[k] and (EL_LABEL[k]..(disagree and '!' or ''))
    local named=renderer_el_kind(view)~=nil
    local labels,seen={},{}
    for _,badge in ipairs(badges) do
        local label=((badge=='EL' or (badge=='FEL' and named)) and kind) or badge
        if not seen[label] then seen[label]=true; labels[#labels+1]=label end
    end
    return labels
end
local function table_of(value) return type(value)=='table' and value or {} end
-- One read of each property per render; the info timer runs at 5 Hz.
local function snapshot()
    local view={facts=table_of(prop('user-data/cinema-video')),p=table_of(prop('video-params'))}
    for _,track in ipairs(table_of(prop('track-list'))) do
        if type(track)=='table' and track.selected then
            if track.type=='video' and not view.video then view.video=track end
            if track.type=='audio' and not view.audio then view.audio=track end
        end
    end
    view.source=table_of(view.facts.source)
    view.renderer=type(view.facts.renderer)=='table' and view.facts.renderer or nil
    view.enhancement=type(view.facts.enhancement)=='table' and view.facts.enhancement or nil
    -- The pending upgrade's stage (badges.pending_enhancement): one pill while
    -- it is pending, gone once it is active or declined.
    view.pending=type(view.facts.pending)=='table' and type(view.facts.pending.label)=='string'
        and view.facts.pending or nil
    -- Delivered by its observer, never read here: mpv answers a read of this
    -- property on its video-output thread, which can take a whole frame.
    -- Renders follow every frame, so reading it would keep this script's event
    -- queue from ever draining, and mpv runs the hide timer only once it has.
    view.native=S.native
    return view
end
-- detail/helpers.js resLabel, on the frame mpv decodes rather than the file.
local function resolution(w,h)
    if not (number(w) and number(h)) or w<=0 or h<=0 then return nil end
    local short,long=math.min(w,h),math.max(w,h)
    if long>=3200 or short>=1700 then return '2160p' end
    if long>=2300 or short>=1300 then return '1440p' end
    if long>=1600 or short>=900 then return '1080p' end
    if long>=1100 or short>=650 then return '720p' end
    if long>=700 or short>=400 then return '480p' end
    return string.format('%dp',short)
end
-- dynamic-range.js sourceDynamicRange / sourceDolbyVisionProfile.
local function source_range(s)
    local f=clean(s.hdr_format):lower()
    if s.hdr=='dolby_vision' or f:find('dolby',1,true) then return 'dolby_vision' end
    if clean(s.hdr)~='' then return s.hdr end
    if f:find('hlg',1,true) then return 'hlg' end
    if f~='' then return 'hdr10' end
end
local function source_profile(s)
    if number(s.dv_profile) then return s.dv_profile end
    local m=clean(s.hdr_format):lower():match('profile%s*(%d+)')
    return m and tonumber(m) or nil
end
-- What mpv renders now, from its decoded colour matrix and transfer.
local function delivered_range(p)
    if p.colormatrix=='dolbyvision' then return 'dolby_vision' end
    if p.gamma=='pq' then return 'hdr10' end
    if p.gamma=='hlg' then return 'hlg' end
    if SDR_GAMMA[p.gamma] then return 'sdr' end
end
local function delivered_profile(track)
    local value=track and track['dolby-vision-profile']
    return number(value) and value>0 and value or nil
end
local function range_pill(view)
    local s,p=view.source,view.p
    local source=source_range(s)
    if not source then return nil end
    local profile,base=source_profile(s)
    if source=='dolby_vision' then base=profile and ('DV P'..profile) or 'DV'
    else
        local f=clean(s.hdr_format)
        base=(f~='' and #f<=12) and f or RANGE_SHORT[source] or source:upper()
    end
    local pill={text=base,colour=source=='dolby_vision' and PILL.dv or PILL.hdr}
    -- playerRangeBadge: a current server-processing report names what arrives.
    local processed=view.enhancement and view.enhancement.processed
    if processed=='HDR10-E' or processed=='SDR-E' then
        local same=source==(processed=='SDR-E' and 'sdr' or 'hdr10')
        pill.text=same and processed or (base..' → '..processed)
        return pill
    end
    local delivered=delivered_range(p)
    if not delivered then return pill end
    if delivered==source then
        local now=delivered_profile(view.video)
        if source=='dolby_vision' and now and profile and now~=profile then pill.text=base..' → DV P'..now end
        return pill
    end
    pill.text=base..' → '..(RANGE_SHORT[delivered] or delivered:upper()); pill.off=true
    return pill
end
-- The server's enhancement for this session, then what mpv did on this device.
-- A carried Dolby Vision route's server pills describe what the display does
-- with the stream, and here the display is mpv: they hold only while mpv
-- renders Dolby Vision and the private build has not said the frame had no
-- RPU. A processed route's pills (FEL/RPU/DYN baked in by the server, proved
-- by its current report) describe the picture and stand as stated. mpv applies
-- RPU and DYN itself; RPU is not claimed on a Profile 7 → 8.1 delivery, whose
-- reshaping is a pass-through without the enhancement layer.
local function enhancement_state(view)
    local s,r,p=view.source,view.renderer,view.p
    local rendering=delivered_range(p)=='dolby_vision' and not (r and r.kind=='none')
    -- A declined physical map can still leave a fully reconstructed FEL
    -- picture. It does not attest a local per-shot display mapping.
    local declined = view.native['physical-mapped']==false and (not r or r.kind=='native')
    local details,order={},{}
    local function put(badge,active,value)
        if not details[badge] then order[#order+1]=badge end
        details[badge]={active=active,text=value}
    end
    local server=view.enhancement
    if server then
        for _,d in ipairs(table_of(server.details)) do
            if type(d)=='table' and type(d.badge)=='string' and type(d.text)=='string' then put(d.badge,false,d.text) end
        end
        local holds=server.processed or rendering or (delivered_range(p)==nil and not (r and r.kind=='none'))
        for _,badge in ipairs(table_of(server.active)) do
            if type(badge)=='string' and holds and not (declined and badge=='DYN' and not server.processed) then
                if details[badge] then details[badge].active=true else put(badge,true,badge) end
            end
        end
    end
    if rendering then
        local how=({native="plurx Player's Dolby renderer",closed_form="plurx Player's closed-form mapping",
            libplacebo="libplacebo's built-in Dolby Vision mapping"})[r and r.kind] or "mpv's Dolby Vision mapping"
        local target=r and number(r.target_nits) and string.format(' for a %d-nit target',r.target_nits) or ''
        local now,was=delivered_profile(view.video),source_profile(s)
        if not (was==7 and now==8) then put('RPU',true,'RPU: reshaping applied on this device by '..how) end
        if not declined then
            put('DYN',true,'DYN: per-shot Dolby display mapping on this device'..target..' by '..how)
        end
        -- The level speaks for the native renderer. Other renderers, and mpv
        -- builds without the level, keep the inference from the stream.
        local k,disagree,scan=el_kind(view)
        local kind=EL_KIND[k] or ' (full or minimal is not reported)'
        if disagree then
            kind=kind.."; the server's title scan says "..EL_LABEL[scan]..', which disagrees'
        elseif scan and renderer_el_kind(view) then
            kind=kind..", as the server's title scan says"
        end
        local composed=view.native['enhancement-layer-composed']
        if type(composed)=='boolean' and not (r and r.kind~='native') then
            if composed then
                put('EL',true,"EL: plurx Player's Dolby renderer composed the enhancement layer into the rendered picture"..kind)
            end
        elseif r and now==7 and s.dv_el_present==true then
            put('EL',true,'EL: the dual-layer Profile 7 stream reached this device, which pairs its enhancement layer'..kind)
        end
    end
    -- Display order: FEL, EL, RPU, DYN, then any badge a newer server adds.
    local active,sorted,known={},{},{}
    for _,badge in ipairs(ENHANCEMENTS) do
        known[badge]=true
        if details[badge] then
            sorted[#sorted+1]=badge
            if details[badge].active then active[#active+1]=badge end
        end
    end
    for _,badge in ipairs(order) do if not known[badge] then sorted[#sorted+1]=badge end end
    return active,details,sorted
end
local CHANNELS={[8]='7.1',[7]='6.1',[6]='5.1',[2]='2.0',[1]='Mono'}
-- Object audio of the playing track by the server's probe fact, never by its
-- title: of the delivered track in a session, of the same-numbered file track
-- in a direct play, and nothing when the two lists do not match.
local function playing_objects(view)
    local facts=table_of(view.facts.audio)
    if type(facts.playing)=='string' then return facts.playing end
    local at,count=nil,0
    for _,track in ipairs(table_of(prop('track-list'))) do
        if type(track)=='table' and track.type=='audio' and not track.external then
            count=count+1
            if track.selected then at=count end
        end
    end
    local objects=table_of(facts.objects)
    return at and count==#objects and type(objects[at])=='string' and objects[at] or ''
end
-- dynamic-range.js playbackAudioChip, on the track mpv is playing.
local function audio_pill(track,objects)
    if not track then return nil end
    local codec,mark=clean(track.codec):lower(),nil
    if objects=='Dolby Atmos' then mark='ATMOS'
    elseif objects~='' then mark=clean(objects)
    elseif codec=='eac3' or codec=='e-ac-3' then mark='DD+'
    elseif codec=='ac3' or codec=='ac-3' then mark='DD'
    elseif codec=='truehd' then mark='TRUEHD'
    elseif codec=='dts' or codec=='dca' then mark='DTS'
    elseif codec~='' then mark=codec:upper():sub(1,12) end
    if not mark then return nil end
    local n=track['demux-channel-count']
    if not number(n) then n=table_of(prop('audio-params'))['channel-count'] end
    local channels=number(n) and (CHANNELS[n] or (n>0 and string.format('%dch',n))) or nil
    return {text=channels and (mark..' '..channels) or mark,colour=PILL.audio}
end
-- Pills in display order, each tagged with the priority it keeps in a narrow
-- window: range first, then the enhancement group (all of it or none, since
-- a missing pill reads as "not active"), then resolution, then audio.
local function quality_pills(view)
    local pills={}
    local res=resolution(view.p.w,view.p.h)
    if res then pills[#pills+1]={text=res,colour=PILL.res,rank=3} end
    local range=range_pill(view)
    if range then range.rank=1; pills[#pills+1]=range end
    for _,label in ipairs(badge_labels((enhancement_state(view)),view)) do pills[#pills+1]={text=label,colour=PILL.enh,rank=2} end
    if view.pending then pills[#pills+1]={text=view.pending.label,colour=PILL.enh,rank=2} end
    local audio=audio_pill(view.audio,playing_objects(view))
    if audio then audio.rank=4; pills[#pills+1]=audio end
    return pills
end
local function playback_info()
    local r={}
    local columns=math.max(20,math.floor((math.min(680,W-48)-32)/9))
    local function row(label,value)
        for _,line in ipairs(wrapped(label..': '..(value or 'Unavailable'),columns)) do
            r[#r+1]={text=line}
        end
    end
    local function table_prop(name)
        local value=prop(name)
        return type(value)=='table' and value or {}
    end
    local p=table_prop('video-params')
    local decoded=table_prop('video-dec-params')
    local target=table_prop('video-target-params')
    local osd=table_prop('osd-dimensions')
    local cache=table_prop('demuxer-cache-state')
    local facts=cinema().playback
    facts=type(facts)=='table' and facts or {}
    local methods={direct='Direct play',remux='Remux',transcode='Transcode'}
    local transports={progressive='Progressive file · range requests',hls='Segmented HLS'}
    local sessions={none='No server-side session',live='Live HLS session',vod='VOD HLS session'}
    -- Three groups, as in the other clients. Input: what the file and stream
    -- are, as the source facts and mpv's decoded-stream observations report.
    -- Processing: how the server and this device handled it (method, transport,
    -- session, Dolby Vision mapper, enhancements and the server's metadata and
    -- display-target rows, renderer, decoder, decoded audio). Output: what
    -- reaches the screen and speakers, and playback state and rates.
    -- Headings are plain text lines.
    local function heading(name) r[#r+1]={text=name} end
    local view=snapshot()
    local source=view.source
    heading('Input')
    row('Source dynamic range',joined(observed(source.hdr_format) or RANGE_SHORT[source_range(source) or ''],
        source.dv_el_present==true and 'enhancement layer present' or nil))
    row('Stream format',joined(observed(prop('video-format')),observed(prop('video-codec'))))
    row('Stream frame (mpv decoder)',dimensions(decoded,'w','h'))
    row('Pixel format',joined(observed(p.pixelformat),observed(p['hw-pixelformat'])))
    local range
    local sdr={srgb=true,['bt.1886']=true,['gamma2.2']=true,['gamma2.4']=true}
    if p.colormatrix=='dolbyvision' then range='Dolby Vision (mpv matrix)'
    elseif p.gamma=='pq' then range='PQ HDR'
    elseif p.gamma=='hlg' then range='HLG HDR'
    elseif sdr[p.gamma] then range='SDR (mpv transfer)' end
    row('Dynamic range',range)
    row('Input color',joined(observed(p.primaries),observed(p.gamma),observed(p.colormatrix),observed(p['colorlevels'])))
    local selected
    for _,track in ipairs(prop('track-list',{})) do
        if track.type=='audio' and track.selected then selected=track; break end
    end
    row('Stream audio track',selected and joined(observed(selected.codec),observed(selected.lang),observed(prop('user-data/cinema-audio-rendition'))))
    heading('Processing')
    row('Method',methods[facts.mode])
    row('Transport',transports[facts.transport])
    row('Session',sessions[facts.session])
    row('Dolby Vision mapper',observed((view.renderer or {}).label))
    local active,details,order=enhancement_state(view)
    if #order==0 then
        row('Dolby Vision enhancements',source_range(source)=='dolby_vision' and 'None reported' or 'Not a Dolby Vision source')
    else
        local names=badge_labels(active,view)
        row('Dolby Vision enhancements',#names>0 and table.concat(names,' · ') or 'None active')
        for _,badge in ipairs(order) do
            for _,line in ipairs(wrapped((details[badge].active and '● ' or '○ ')..details[badge].text,columns)) do
                r[#r+1]={text=line}
            end
        end
    end
    -- The stage timeline of a pending upgrade, one step per line.
    if view.pending then
        local steps={'first_frame','qualifying','preparing','active'}
        local names={first_frame='First frame',qualifying='Qualifying',preparing='Preparing',active='Active'}
        local at=0
        for i,step in ipairs(steps) do if step==view.pending.stage then at=i end end
        row('Pending enhancement',type(view.pending.waits)=='string' and view.pending.waits or names[view.pending.stage])
        for i,step in ipairs(steps) do
            r[#r+1]={text=(i<at and '● ' or i==at and '◉ ' or '○ ')..names[step]}
        end
    end
    -- The server's two rows, already validated by the launcher; an absent row
    -- is omitted rather than shown as Unavailable.
    local provenance=type(view.facts.provenance)=='table' and view.facts.provenance or {}
    for _,spec in ipairs({{'dv_metadata','Dolby Vision metadata'},{'display_target','Display target'}}) do
        local item=provenance[spec[1]]
        if type(item)=='table' and type(item.value)=='string' then
            row(spec[2],item.value)
            for _,sub in ipairs(table_of(item.rows)) do
                if type(sub)=='table' and type(sub.label)=='string' and type(sub.text)=='string' then
                    for _,line in ipairs(wrapped(sub.label..': '..sub.text,columns)) do r[#r+1]={text=line} end
                end
            end
        end
    end
    row('Renderer',joined(observed(prop('current-vo')),observed(prop('current-gpu-context'))))
    local hw=observed(prop('hwdec-current'))
    row('Decoder',hw=='no' and 'Software (mpv)' or hw)
    -- The server's answer for this session: copied or converted, and why.
    local sound=table_of(view.facts.audio)
    if type(sound.delivered)=='string' then
        row('Delivered audio',clean(sound.delivered))
        if type(sound.reason)=='string' then
            for _,line in ipairs(wrapped(clean(sound.reason),columns)) do r[#r+1]={text=line} end
        end
    end
    row('Decoded audio',audio_format(table_prop('audio-params')))
    heading('Output')
    local state
    if prop('eof-reached')==true then state='Ended'
    elseif prop('paused-for-cache')==true then state='Buffering'
    elseif prop('pause')==true then state='Paused'
    elseif prop('pause')==false and prop('idle-active')==false then state='Playing' end
    row('Player state',state)
    local total=duration()
    row('Position',number(prop('time-pos')) and (time(position())..' / '..
        (number(total) and total>0 and time(total) or 'Unavailable')) or nil)
    row('Player window size',dimensions(osd,'w','h'))
    if number(osd.w) and number(osd.h) and number(osd.ml) and number(osd.mr)
            and number(osd.mt) and number(osd.mb) then
        row('Video display area',dimensions({w=osd.w-osd.ml-osd.mr,
            h=osd.h-osd.mt-osd.mb},'w','h'))
    else row('Video display area') end
    row('VO target color',joined(observed(target.primaries),observed(target.gamma)))
    row('VO target peak',number(target['max-luma']) and target['max-luma']>0
        and measurement(target['max-luma'],'%.0f nits') or nil)
    row('Device audio output',joined(observed(prop('current-ao')),audio_format(table_prop('audio-out-params'))))
    row('Frame rate (estimated)',measurement(prop('estimated-vf-fps'),'%.2f fps'))
    row('Dropped frames (renderer)',measurement(prop('frame-drop-count'),'%.0f'))
    row('Dropped frames (decoder)',measurement(prop('decoder-frame-drop-count'),'%.0f'))
    row('Video bitrate (packets)',bitrate(prop('video-bitrate')))
    row('Audio bitrate (packets)',bitrate(prop('audio-bitrate')))
    -- mpv keeps decoding while a script runs: capture once before checking,
    -- since a property may disappear between requests during reattachment.
    local sync, delay=prop('avsync'),prop('audio-delay')
    row('AV sync difference',number(sync) and string.format('%+.0f ms',sync*1000) or nil)
    row('Audio delay (applied)',number(delay) and string.format('%+.0f ms',delay*1000) or nil)
    row('Buffered on device (demuxer estimate)',measurement(cache['cache-duration'],'%.1f s'))
    row('Observed input rate (mpv estimate)',number(cache['raw-input-rate']) and bitrate(cache['raw-input-rate']*8) or nil)
    row('Demuxer buffered bytes',measurement(cache['fw-bytes'],'%.0f B'))
    return r
end
local function title_choice(name,value)
    request('cinema-title',name..':'..tostring(value))
end
local function rows()
    local r = {}
    if S.menu == 'audio' or S.menu == 'sub' then
        local property = S.menu == 'audio' and 'aid' or 'sid'
        if S.menu == 'sub' then r[#r+1] = {text = 'Off', selected = not cinema().burned and (prop('sid') == false or prop('sid') == 'no'), action = function()
            if busy() then return end
            mp.set_property(property, 'no')
            if cinema().output then title_choice('sub',-1) end
        end} end
        for _, track in ipairs(prop('track-list', {})) do
            if track.type == S.menu then
                local id = track.id
                r[#r+1] = {text = label(track), selected = track.selected,
                    action = function()
                        if busy() then return end
                        mp.set_property_number(property, id)
                        if cinema().output then title_choice(track.type,id) end
                    end}
            end
        end
        if S.menu=='sub' and cinema().burned then
            r[#r+1]={text='Burned into video · Off will restart',selected=true}
        end
        if #r == 0 then r[1] = {text = 'No tracks in this stream'} end
    elseif S.menu == 'quality' then
        local q=cinema().quality
        local choices=type(q)=='table' and q.choices or nil
        for _,choice in ipairs(type(choices)=='table' and choices or {}) do
            if type(choice)=='table' and type(choice.id)=='string' and type(choice.label)=='string' then
                local id=choice.id
                local selected=q.selected==id
                local reason=clean(choice.reason)
                r[#r+1]={text=choice.label..(reason~='' and ' · '..reason or ''),selected=selected,
                    disabled=reason~='', action=reason=='' and function()
                        -- A no-op selection closes the menu without opening a
                        -- request fence that would need a native acknowledgement.
                        if not selected or (id=='auto' and q.forget) then request('cinema-quality',id) end
                    end}
            end
        end
        if #r==0 then r[1]={text='Quality choices are unavailable'} end
        for _,choice in ipairs(cinema().output or {}) do
            local id,reason=choice.id,clean(choice.reason)
            r[#r+1]={text=clean(choice.label)..(reason~='' and ' · '..reason or ''),
                selected=choice.selected,disabled=reason~='',
                action=reason=='' and function()
                    title_choice(choice.choice=='range' and 'range' or 'brightness',id)
                end}
        end
        if cinema().remember==false then
            r[#r+1]={text='Session only · Viewer or route unknown',disabled=true}
        end
    elseif S.menu == 'settings' then
        for _, speed in ipairs({0.5, 0.75, 1, 1.25, 1.5, 2}) do
            local value = speed
            r[#r+1] = {text = string.format('Speed  %g×', value), selected = prop('speed', 1) == value,
                action = function() mp.set_property_number('speed', value) end}
        end
        local function adjustments(name,label,unit)
            for _,delta in ipairs({'-', '+', 'reset'}) do
                local value=delta
                r[#r+1]={text=value=='reset' and ('Reset '..label) or (label..'  '..value..'0.1'..unit),
                    action=function() title_choice(name,value) end}
            end
        end
        adjustments('audio_delay','Audio sync',' s')
        r[#r+1] = {text = 'Autoplay next episode', selected = cinema().autoplay_next == true,
            action = function() request('cinema-autoplay', cinema().autoplay_next == true and 'no' or 'yes') end}
        adjustments('sub_delay','Subtitle sync',' s')
        adjustments('zoom','Zoom','')
        r[#r+1]={text='Reset title choices to automatic',action=function() title_choice('reset','all') end}
        for _,edition in ipairs(cinema().editions or {}) do
            local id=edition
            r[#r+1]={text='Edition '..tostring(id+1),selected=id==cinema().edition,
                action=function() title_choice('edition',id) end}
        end
        local picture = cinema().picture_output or {}
        local function output_row(name, label)
            local current = picture.active == name
            local suffix = (picture.chosen == name and not current) and ' · next time you press Play' or ''
            local disabled = name == 'tv' and picture.reason ~= nil
            r[#r+1] = {text = label .. suffix, selected = picture.chosen == name, disabled = disabled,
                action = not disabled and function() request('cinema-output', name) end or nil}
        end
        output_row('desktop', 'Picture on this desktop')
        output_row('tv', 'Picture on the TV · Dolby Vision' .. (picture.connector and (' (' .. picture.connector .. ')') or ''))
        if picture.fallback then r[#r+1] = {text = 'TV not used: ' .. picture.fallback, disabled = true}
        elseif picture.reason then r[#r+1] = {text = 'TV: ' .. picture.reason, disabled = true} end
    elseif S.menu == 'info' then
        r = playback_info()
    end
    return r
end
play_pause = function()
    if S.preview then
        local target = S.preview
        S.preview=nil; S.dragging=false
        seek(target)
    end
    mp.commandv('cycle','pause')
    activity()
end
local function toggle(menu)
    S.menu = S.menu ~= menu and menu or nil
    S.row = 1
    activity()
end
local function draw_rect(a, x, y, w, h, colour, alpha)
    a:new_event(); a:append(string.format('{\\an7\\pos(0,0)\\bord0\\shad0\\1c&H%s&\\1a&H%02X&}', colour or 'FFFFFF', alpha or 0))
    a:draw_start(); a:rect_cw(x, y, x+w, y+h); a:draw_stop()
end
local function pill_width(value)
    local count=0
    for _ in value:gmatch('[^\128-\191][\128-\191]*') do count=count+1 end
    return math.floor(count*8.4+18)
end
local function pill(a, x, y, value, rgb, off)
    local w, c = pill_width(value), bgr(rgb)
    a:new_event(); a:append(string.format('{\\an7\\pos(0,0)\\bord1\\shad0\\1c&H%s&\\1a&H%02X&\\3c&H%s&\\3a&H50&}', c, off and 255 or 200, c))
    a:draw_start(); a:round_rect_cw(x, y, x+w, y+22, 11); a:draw_stop()
    a:new_event(); a:append(string.format('{\\an5\\pos(%g,%g)\\fnDejaVu Sans\\b1\\fs13\\bord0\\shad0\\1c&H%s&%s}', x+w/2, y+11, c, off and '\\1a&H50&' or ''))
    a:append(escape(value))
    return w
end
local function text(a, x, y, value, size, colour, align)
    a:new_event(); a:append(string.format('{\\an%d\\pos(%g,%g)\\fnDejaVu Sans\\fs%d\\bord0\\shad0\\1c&H%s&}', align or 7, x, y, size or 18, colour or 'FFFFFF'))
    a:append(escape(value))
end
local function button(a, id, x, y, w, title, action, active)
    local hot = S.hover == id or S.focus == id
    if hot or active then draw_rect(a, x, y, w, 36, hot and '3C322E' or '1A1412', 45) end
    if S.focus == id then draw_rect(a, x, y+34, w, 2, accent) end
    text(a, x+w/2, y+18, title, 17, (hot or active) and accent or 'FFFFFF', 5)
    S.buttons[#S.buttons+1] = {id=id, x=x, y=y, w=w, h=36, action=action}
end
local function hit(x, y)
    -- Menus paint last and must also win hit-testing over metadata/next controls.
    for i=#S.buttons,1,-1 do
        local b=S.buttons[i]
        if x >= b.x and x <= b.x+b.w and y >= b.y and y <= b.y+b.h then return b end
    end
end
local function coords()
    local x, y = mp.get_mouse_pos()
    local w, h = mp.get_osd_size()
    if not w or not h or w <= 0 or h <= 0 then return -1, -1 end
    return x*W/w, y*H/h
end
local function bind_mouse(wanted)
    if wanted == S.mouse_bound then return end
    S.mouse_bound = wanted
    -- mpv 0.39 and later take a press that moves as a drag of the window and
    -- cancel the binding, so the timeline could be clicked but never dragged.
    -- Off a control the window still drags; an older mpv has no such option.
    mp.set_property_native('input-builtin-dragging', not wanted)
    if wanted then
        mp.add_forced_key_binding('MBTN_LEFT', 'cinema-click', click, {complex=true})
        mp.add_forced_key_binding('MBTN_LEFT_DBL', 'cinema-double', function() end)
    else
        mp.remove_key_binding('cinema-click'); mp.remove_key_binding('cinema-double')
    end
    -- Renders run from an idle handler, after mpv's own idle flush of key
    -- bindings: flush now, or a click right after the pointer stops would
    -- still reach the binding of the frame before.
    mp.flush_keybindings()
end
-- Local presentation snapshots need to distinguish shown and hidden controls.
-- Publish only transitions, after submitting the overlay. The sequence also
-- detects a hide/show cycle between two reads. Never query the VO here.
local visibility, transition = nil, 0
local function report_visibility(shown)
    if visibility == shown then return end
    visibility, transition = shown, transition + 1
    mp.set_property_native('user-data/cinema-controls', {shown=shown, transition=transition})
end
-- The picture over the timeline while the viewer scrubs. The launcher
-- publishes which tile belongs to a position and the raw sheets it has; one
-- tile is drawn straight out of its sheet's file, in window pixels. A sheet
-- that is not here yet is asked for, and the time is shown meanwhile.
local TILE_OVERLAY = 7
local drawn_tile, asked_sheet
local function remove_tile()
    if drawn_tile then drawn_tile=nil; mp.commandv('overlay-remove',TILE_OVERLAY) end
end
local function ask_for(sheet)
    if asked_sheet~=sheet then
        asked_sheet=sheet; mp.commandv('script-message','cinema-scrub',tostring(sheet))
    end
end
local function hide_tile()
    remove_tile()
    -- Nothing is worth fetching for a viewer who has let go.
    if asked_sheet then asked_sheet=nil; mp.commandv('script-message','cinema-scrub','none') end
end
local function show_tile(target, x, bottom)
    local set=table_of(prop('user-data/cinema-scrub'))
    -- -1 is no sheet, only word that a viewer is scrubbing: the server may
    -- have made more tiles since it was last asked.
    if not number(set.interval_ms) then remove_tile(); return ask_for(-1) end
    local per_sheet=set.columns*set.rows
    local tile=math.min(math.floor(target*1000/set.interval_ms),set.tile_count-1)
    if tile<0 or tile>=set.ready_tiles then remove_tile(); return ask_for(-1) end
    local sheet,cell=math.floor(tile/per_sheet),tile%per_sheet
    ask_for(sheet)
    local file=table_of(set.sheets)[tostring(sheet)]
    if type(file)~='string' then return remove_tile() end
    local ow,oh=mp.get_osd_size(); local scale=oh/H
    local tw,th=set.tile_width,set.tile_height
    local left=math.floor(clamp(x*scale-tw/2,math.min(8,ow-tw),math.max(8,ow-tw-8)))
    local top=math.floor(bottom*scale-th)
    -- A window too small for the picture shows the time alone.
    if left<0 or top<0 then return remove_tile() end
    local stride=tw*set.columns*4
    local offset=math.floor(cell/set.columns)*th*stride+cell%set.columns*tw*4
    local key=table.concat({file,offset,left,top},':')
    if drawn_tile~=key then
        drawn_tile=key
        mp.commandv('overlay-add',TILE_OVERLAY,left,top,file,offset,'bgra',tw,th,stride)
    end
end
render = function()
    local w, h = mp.get_osd_size()
    if not w or not h or w <= 0 or h <= 0 then return end
    -- Fixed logical height, with a minimum width so controls wrap on narrow windows.
    H = 720; W = math.max(560, H*w/h)
    overlay.res_x, overlay.res_y, overlay.z = W, H, 1000
    S.buttons = {}
    if not S.shown then
        overlay:remove()
        hide_tile()
        report_visibility(false)
        bind_mouse(false)
        return
    end
    local a = assdraw.ass_new()
    for n=0,23 do
        draw_rect(a, 0, n*4, W, 4, '000000', math.floor(65+n*190/24))
        draw_rect(a, 0, H-(n+1)*6, W, 6, '000000', math.floor(40+n*215/24))
    end
    local pill_x = 24
    if cinema().tone_mapping == true then
        draw_rect(a, 24, 58, 132, 26, '303030', 25)
        text(a, 90, 71, 'Tone mapping', 15, 'FFFFFF', 5)
        pill_x = 164
    end
    -- What is playing, beside the title, before the header buttons. A narrow
    -- window drops whole priority groups (audio, then resolution, then the
    -- enhancement group) instead of cutting one in the middle.
    local pills = quality_pills(snapshot())
    for rank = 4, 1, -1 do
        local width = pill_x - 6
        for _, q in ipairs(pills) do width = width + pill_width(q.text) + 6 end
        if width <= W-235 then break end
        local kept = {}
        for _, q in ipairs(pills) do if q.rank < rank then kept[#kept+1] = q end end
        pills = kept
    end
    for _, q in ipairs(pills) do
        pill_x = pill_x + pill(a, pill_x, 60, q.text, q.colour, q.off) + 6
    end
    local movie_title = title()
    -- Clip long or hostile file titles to the title region (ASS escapes above).
    a:new_event(); a:append(string.format('{\\an7\\pos(24,22)\\fnDejaVu Sans\\fs20\\bord0\\shad0\\clip(24,0,%g,65)}', W-235)); a:append(escape(movie_title))
    button(a, 'info', W-216, 16, 148, 'Playback info', function() toggle('info') end, S.menu=='info')
    button(a, 'close', W-60, 16, 40, '×', function() mp.commandv('quit') end)
    local d, pos = duration(), S.preview or position()
    local left, right, y = 90, W-90, H-86
    text(a, 24, y, time(pos), 16, nil, 4); text(a, W-24, y, time(d), 16, nil, 6)
    draw_rect(a, left, y-2, right-left, 4, 'FFFFFF', 170)
    local f = film(); local origin = f and f.origin or 0
    local cache = prop('demuxer-cache-state', {})
    if d > 0 then
        for _, range in ipairs(cache['seekable-ranges'] or {}) do
            if number(range.start) and number(range['end']) then
                local x1 = left+(right-left)*clamp((origin+range.start)/d,0,1)
                local x2 = left+(right-left)*clamp((origin+range['end'])/d,0,1)
                draw_rect(a, x1, y-2, math.max(0,x2-x1), 4, 'FFFFFF', 95)
            end
        end
        local px = left+(right-left)*clamp(pos/d,0,1)
        draw_rect(a, left, y-2, px-left, 4, accent)
        draw_rect(a, px-5, y-6, 10, 12, 'FFFFFF')
        S.buttons[#S.buttons+1] = {id='timeline', x=left, y=y-16, w=right-left, h=32}
    end
    local by = H-57
    button(a, 'back30', 20, by, 48, '−30', function() seek(position()-30) end)
    button(a, 'back10', 74, by, 48, '−10', function() seek(position()-10) end)
    button(a, 'play', 128, by, 64, prop('pause',false) and '▶' or 'Ⅱ', play_pause)
    button(a, 'forward10', 198, by, 48, '+10', function() seek(position()+10) end)
    button(a, 'forward30', 252, by, 48, '+30', function() seek(position()+30) end)
    local compact = W < 900
    local tools_y = compact and H-145 or by
    local x = W-542
    button(a, 'audio', x, tools_y, 86, 'Audio', function() toggle('audio') end, S.menu=='audio')
    button(a, 'sub', x+94, tools_y, 46, 'CC', function() toggle('sub') end, prop('sid') ~= false and prop('sid') ~= 'no' and prop('sid') ~= nil)
    button(a, 'quality', x+148, tools_y, 88, 'Quality', function() toggle('quality') end, S.menu=='quality')
    -- The mode is the requested selection; resolution comes only from mpv's
    -- decoded video properties, never from the requested encoding rung.
    local q=cinema().quality
    local selection=type(q)=='table' and q.selected or 'auto'
    local mode=selection=='auto' and 'Auto' or selection=='original' and 'Original' or 'Manual'
    local p=prop('video-params',{})
    local actual=number(p.h) and p.h>0 and (tostring(p.h)..'p') or '—'
    text(a,x+192,tools_y-9,mode..' · '..actual,12,'D4D4D4',2)
    button(a, 'settings', x+244, tools_y, 102, 'Settings', function() toggle('settings') end, S.menu=='settings')
    button(a, 'toolbar-info', x+354, tools_y, 64, 'Info', function() toggle('info') end, S.menu=='info')
    button(a, 'fullscreen', x+426, tools_y, 96, 'Fullscreen', function() mp.commandv('cycle','fullscreen') end)
    local m=metadata()
    local strip_y=compact and H-302 or H-180
    local strip_right=compact and W-24 or math.max(200,W-390)
    a:new_event(); a:append(string.format('{\\an7\\pos(24,%g)\\fnDejaVu Sans\\fs23\\bord0\\shad0\\clip(24,%g,%g,%g)}',strip_y,strip_y,strip_right,strip_y+32)); a:append(escape(title()))
    a:new_event(); a:append(string.format('{\\an7\\pos(24,%g)\\fnDejaVu Sans\\fs15\\bord0\\shad0\\1c&HD4D4D4&\\clip(24,%g,%g,%g)}',strip_y+34,strip_y+34,strip_right,strip_y+60)); a:append(escape(metadata_details(m)))
    local next=next_episode()
    if next then
        local nx,ny,nw=W-344,compact and H-220 or H-180,320
        local hot=S.hover=='next' or S.focus=='next'
        draw_rect(a,nx,ny,nw,58,hot and '3C322E' or '1A1412',35)
        text(a,nx+14,ny+8,busy() and 'Updating playback…' or 'Next episode',14,accent)
        a:new_event(); a:append(string.format('{\\an7\\pos(%g,%g)\\fnDejaVu Sans\\fs16\\bord0\\shad0\\clip(%g,%g,%g,%g)}',nx+14,ny+30,nx+12,ny+28,nx+nw-12,ny+56)); a:append(escape(clean(next.metadata.title)))
        if S.focus=='next' then draw_rect(a,nx,ny+56,nw,2,accent) end
        S.buttons[#S.buttons+1]={id='next',x=nx,y=ny,w=nw,h=58,action=function() request('cinema-next') end}
    end
    local status=clean(cinema().error)
    local retryable=cinema().retryable == true
    if retryable and status=='' then status='Playback ended before the film finished.' end
    if busy() then status='Updating playback…' end
    if status~='' then
        local sw=math.min(660,W-48)
        local lines=wrapped(status,math.floor((sw-24)/9))
        local sh=20+math.min(#lines,3)*24
        draw_rect(a,(W-sw)/2,82,sw,sh,'1A1412',12)
        for i=1,math.min(#lines,3) do text(a,(W-sw)/2+12,90+(i-1)*24,lines[i],16) end
        if retryable then
            button(a,'retry',(W-112)/2,82+sh+8,112,'Retry',function() request('cinema-retry') end,true)
        end
    end
    if S.hover then
        for _, b in ipairs(S.buttons) do
            if b.id == S.hover and b.id ~= 'timeline' then
                local hints = {back30='Back 30 seconds',back10='Back 10 seconds',play='Play / pause',forward10='Forward 10 seconds',forward30='Forward 30 seconds'}
                if hints[b.id] then text(a,b.x+b.w/2,b.y-14,hints[b.id],14,'FFFFFF',2) end
            end
        end
    end
    if S.preview then
        show_tile(S.preview, left+(right-left)*clamp(d>0 and S.preview/d or 0,0,1), H-132)
    else hide_tile() end
    if S.preview then text(a, W/2, H-117, time(S.preview)..'  ·  Enter to seek / Esc to cancel', 16, nil, 2) end
    if S.menu then
        local items = rows()
        S.row = clamp(S.row, 1, math.max(1,#items))
        local visible = math.min(#items, 9)
        local first = clamp(S.row-4,1,math.max(1,#items-visible+1))
        local mw, mh = math.min(S.menu=='info' and 680 or 460,W-48), 62+visible*36
        local mx, my = W-mw-24, math.min(tools_y-16,H-116)-mh
        draw_rect(a,mx,my,mw,mh,'1A1412',12)
        S.buttons[#S.buttons+1]={id='menu-panel',x=mx,y=my,w=mw,h=mh,action=function() end}
        local titles = {audio='Audio tracks',sub='Subtitles',quality='Playback quality',settings='Playback settings',info='Playback info'}
        text(a,mx+16,my+15,titles[S.menu],20)
        for n=first,first+visible-1 do
            local row, ry = items[n], my+54+(n-first)*36
            local id = 'row'..n
            if n == S.row then draw_rect(a,mx+8,ry,mw-16,34,'3C322E',20) end
            -- A row is clipped to its panel so long track names cannot cover controls.
            a:new_event(); a:append(string.format('{\\an7\\pos(%g,%g)\\fnDejaVu Sans\\fs16\\bord0\\shad0\\1c&H%s&\\clip(%g,%g,%g,%g)}',mx+16,ry+7,row.disabled and 'AAAAAA' or row.selected and accent or 'FFFFFF',mx+12,ry,mx+mw-12,ry+34)); a:append(escape((row.selected and '✓  ' or '')..row.text))
            S.buttons[#S.buttons+1] = {id=id,x=mx,y=ry,w=mw,h=34,action=function() if row.action then row.action(); S.menu=nil end; activity() end}
        end
        if #items > visible then text(a,mx+mw-14,my+22,string.format('%d / %d',S.row,#items),13,nil,6) end
    end
    overlay.data = a.text; overlay:update()
    report_visibility(true)
    local mx,my = coords(); bind_mouse(S.dragging or hit(mx,my) ~= nil)
end
activity = function()
    S.shown=true; S.touched=mp.get_time(); invalidate()
end
local function preview_pointer()
    local x = coords()
    if duration() > 0 then S.preview=clamp((x-90)/(W-180),0,1)*duration() end
end
mouse = function()
    local x,y = coords()
    if S.dragging then preview_pointer() end
    S.hover=nil
    activity()
    -- Hit-test what is on screen: the frame drawn after the last drain.
    local b = hit(x,y)
    if b then S.hover=b.id end
end
click = function(event)
    local x,y = coords(); local b = hit(x,y)
    if event.canceled then
        S.dragging=false; S.preview=nil; S.pressed=nil
    elseif event.event == 'press' then
        if b and b.id == 'timeline' then
            preview_pointer(); local target=S.preview; S.preview=nil; seek(target)
        elseif b and b.action then b.action() end
    elseif event.event == 'down' then
        if b and b.id == 'timeline' then S.dragging=true; preview_pointer()
        else S.pressed = b and b.id end
    elseif event.event == 'up' then
        if S.dragging then
            preview_pointer(); local target=S.preview; S.dragging=false; S.preview=nil; seek(target)
        elseif b and b.id == S.pressed and b.action then b.action() end
        S.pressed=nil
    end
    activity()
end
key = function(name)
    if name == 'escape' then
        if S.preview then S.preview=nil; S.dragging=false
        elseif S.menu then S.menu=nil
        elseif prop('fullscreen',false) then mp.commandv('set','fullscreen','no')
        else mp.commandv('quit') end
    elseif name == 'tab' or name == 'backtab' then
        if S.menu then
            local n = #rows()
            if n > 0 then S.row=(S.row+(name=='tab' and 0 or -2))%n+1 end
            activity(); return
        end
        local i = 0
        for n,b in ipairs(S.buttons) do if b.id == S.focus then i=n end end
        local n=#S.buttons
        if n>0 then S.focus=S.buttons[(i+(name=='tab' and 0 or -2))%n+1].id end
    elseif name == 'enter' then
        if S.preview then local target=S.preview; S.preview=nil; seek(target)
        elseif S.menu then local r=rows()[S.row]; if r and r.action then r.action(); S.menu=nil end
        elseif S.focus == 'timeline' then play_pause()
        else for _,b in ipairs(S.buttons) do if b.id==S.focus and b.action then b.action(); break end end end
    elseif name=='up' or name=='down' then
        if S.menu then S.row=clamp(S.row+(name=='up' and -1 or 1),1,#rows())
        end
    elseif name=='left' or name=='right' then
        if S.menu then
            S.row=clamp(S.row+(name=='left' and -1 or 1),1,#rows())
        elseif S.focus == 'timeline' then
            S.preview=clamp((S.preview or position())+(name=='left' and -10 or 10),0,math.max(0,duration()))
        else
            seek(position()+(name=='left' and -10 or 10))
        end
    end
    activity()
end
mp.add_key_binding('MBTN_LEFT','cinema-surface',function()
    if S.menu then S.menu=nil; activity() else play_pause() end
end)
mp.add_forced_key_binding('SPACE','cinema-pause',play_pause)
mp.add_key_binding('mouse_move','cinema-move',mouse)
mp.add_key_binding('mouse_leave','cinema-leave',function() S.hover=nil; if not S.dragging then bind_mouse(false) end end)
for _, pair in ipairs({{'TAB','tab'},{'Shift+TAB','backtab'},{'ENTER','enter'},{'ESC','escape'},{'LEFT','left'},{'RIGHT','right'},{'UP','up'},{'DOWN','down'}}) do
    local name=pair[2]
    mp.add_forced_key_binding(pair[1],'cinema-'..name,function() key(name) end,{repeatable=name=='left' or name=='right' or name=='up' or name=='down'})
end
mp.add_forced_key_binding('WHEEL_UP','cinema-wheel-up',function() if S.menu then key('up') else mp.commandv('add','volume',5); activity() end end)
mp.add_forced_key_binding('WHEEL_DOWN','cinema-wheel-down',function() if S.menu then key('down') else mp.commandv('add','volume',-5); activity() end end)
for _, name in ipairs({'time-pos','duration','pause','track-list','sid','aid','fullscreen','osd-dimensions','user-data/osc/film','force-media-title','demuxer-cache-state','speed','audio-delay','video-params','video-target-params','user-data/cinema-video','user-data/cinema-scrub','audio-params'}) do
    mp.observe_property(name,'native',invalidate)
end
mp.observe_property('native-dovi-target-state','native',function(_,value) S.native=table_of(value); invalidate() end)
mp.observe_property('user-data/cinema','native',function()
    local retryable=cinema().retryable == true
    -- A stale popup must not cover the recovery action, especially in a
    -- narrow window with a multi-line error. Further updates keep normal input.
    if retryable and not S.retryable then S.menu=nil end
    S.retryable=retryable
    S.request_pending=nil
    activity()
end)
mp.observe_property('pause','bool',function() activity() end)
mp.register_event('file-loaded',function() S.preview=nil; S.dragging=false; S.menu=nil; S.focus=nil; activity() end)
mp.add_periodic_timer(0.2,function()
    -- No diagnostic polling while the panel is closed. Read fresh properties
    -- while open even when playback is paused or notifications are throttled.
    if S.menu=='info' then invalidate() end
    if S.shown and not prop('pause',false) and not S.menu and not S.preview and not S.dragging
            and not busy() and mp.get_time()-S.touched >= opts.hide_ms/1000 then
        S.shown=false; S.focus=nil; invalidate()
    end
end)
mp.register_event('shutdown',function() overlay:remove(); hide_tile() end)
mp.register_idle(function()
    if dirty then dirty=false; render() end
end)
activity()
