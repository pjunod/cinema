"use strict";
// ---- Playback info (press i, or the Info button) ---------------------------
// ---- generated from tests/playback/playback-info-fields.json by
// scripts/player-contract-table --embed; do not edit by hand ----
const PLAYBACK_INFO_FIELDS=[{"id":"method","label":"Method","section":"PLAYBACK","modes":["standard","details","debug"],"format":"text","home":"overview","applies_to":["D","R","T","C","L","O"],"summary":["strip"],"note":"The delivery verdict — the same vocabulary on every client: Direct play · Remux · Transcode · Transcode · cached; the encoder and rung follow as a clause (\"Transcode · nvenc · 1080p\")."},{"id":"playback_mode","label":"Playback mode","section":"PLAYBACK","modes":["debug"],"format":"text","home":"diagnostics","group":"Session","applies_to":["D","R","T","C","L"],"available_on":["web"],"note":"Live HLS / VOD HLS / progressive — the web presentation kind. Native players have one presentation."},{"id":"position","label":"Position","section":"PLAYBACK","modes":["standard","details","debug"],"format":"position","home":"diagnostics","group":"Session","applies_to":["D","R","T","C","L","O"]},{"id":"reason","label":"Reason","section":"PLAYBACK","modes":["standard","details","debug"],"format":"list","home":"overview","applies_to":["D","R","T","C","L","O"],"placement":"notes","note":"Why the server chose this method."},{"id":"build","label":"Build","section":"PLAYBACK","modes":["debug"],"format":"text","home":"diagnostics","group":"Session","applies_to":["D","R","T","C","L","O"]},{"id":"transport","label":"Transport","section":"PLAYBACK","modes":["debug"],"format":"text","home":"diagnostics","group":"Session","applies_to":["D","R","T","C","L","O"],"placement":"notes"},{"id":"file_id","label":"File ID","section":"PLAYBACK","modes":["debug"],"format":"text","home":"diagnostics","group":"Session","applies_to":["D","R","T","C","O"]},{"id":"session","label":"Session","section":"PLAYBACK","modes":["debug"],"format":"text","home":"diagnostics","group":"Session","applies_to":["D","R","T","C","L"],"placement":"notes"},{"id":"switched","label":"Switched","section":"PLAYBACK","modes":["debug"],"format":"list","home":"diagnostics","group":"Session","applies_to":["T","C","L"],"placement":"notes","available_on":["web"],"note":"Auto-quality moves this session."},{"id":"source_video","label":"Original video","section":"SOURCE","modes":["standard","details","debug"],"format":"list","home":"picture","applies_to":["D","R","T","C","L","O"],"summary":["overview"],"placement":"notes","note":"codec · profile · bit depth · HDR format."},{"id":"source_resolution","label":"Source frame","section":"SOURCE","modes":["standard","details","debug"],"format":"resolution","home":"picture","applies_to":["D","R","T","C","L","O"],"summary":["overview"]},{"id":"source_pixel_aspect","label":"Source pixel aspect","section":"SOURCE","modes":["details","debug"],"format":"text","home":"picture","applies_to":["D","R","T","C","L","O"]},{"id":"source_display_aspect","label":"Source display aspect","section":"SOURCE","modes":["details","debug"],"format":"text","home":"picture","applies_to":["D","R","T","C","L","O"]},{"id":"source_bitrate","label":"Source bitrate","section":"SOURCE","modes":["standard","details","debug"],"format":"bitrate","home":"picture","applies_to":["D","R","T","C","L","O"]},{"id":"container","label":"Container","section":"SOURCE","modes":["standard","details","debug"],"format":"text","home":"picture","applies_to":["D","R","T","C","L","O"]},{"id":"source_audio","label":"Source audio track","section":"SOURCE","modes":["standard","details","debug"],"format":"list","home":"audio","applies_to":["D","R","T","C","L","O"],"summary":["overview"],"placement":"notes","note":"codec · channels · language, \"+N tracks\" when more exist."},{"id":"source_file","label":"File","section":"SOURCE","modes":["debug"],"format":"text","home":"diagnostics","group":"Session","applies_to":["D","R","T","C"],"placement":"notes","available_on":["android"],"note":"The library file's name, from the title's file list. Only the Android player has it: no playback response carries a file name, the web reads none, and a playback URL is not a file name. A Live TV channel has no file, and no offline player reads one for a downloaded copy."},{"id":"av_offset","label":"AV offset","section":"SOURCE","modes":["debug"],"format":"millis","home":"diagnostics","group":"Player","applies_to":["D","R","T","C","L","O"],"note":"Applied offset; the container-declared value follows in parentheses when it differs."},{"id":"decode_resolution","label":"Player display size","section":"NOW DECODING","modes":["mini","standard","details","debug"],"format":"resolution","home":"picture","applies_to":["D","R","T","C","L","O"],"summary":["overview","strip"],"note":"Presentation dimensions reported by the attached player; not encoded frame dimensions."},{"id":"stream_frame","label":"Stream frame","section":"NOW DECODING","modes":["mini","standard","details","debug"],"format":"resolution","home":"picture","applies_to":["R","T","C","L"],"summary":["overview"],"note":"Encoded output plan or eligible attached stream sample, with provenance shown beside the value. Never the source's or the player's dimensions in its place."},{"id":"stream_pixel_aspect","label":"Stream pixel aspect","section":"NOW DECODING","modes":["details","debug"],"format":"text","home":"picture","applies_to":["R","T","C","L"]},{"id":"frame_comparison","label":"Frame comparison","section":"NOW DECODING","modes":["details","debug"],"format":"text","home":"picture","applies_to":["R","T","C","L"]},{"id":"aspect_comparison","label":"Aspect comparison","section":"NOW DECODING","modes":["details","debug"],"format":"text","home":"picture","applies_to":["R","T","C","L"]},{"id":"stream_format","label":"Stream format","section":"NOW DECODING","modes":["standard","details","debug"],"format":"text","home":"picture","applies_to":["R","T","C","L"],"summary":["overview"],"note":"Codec, scan and cadence only. Stream frame is the sole active output dimension row."},{"id":"device_audio","label":"Device audio output","section":"NOW DECODING","modes":["standard","details","debug"],"format":"text","home":"audio","applies_to":["D","R","T","C","L","O"],"note":"Speaker or HDMI output only when reported by the platform; never inferred from the audio track."},{"id":"delivered_audio","label":"Delivered audio","section":"NOW DECODING","modes":["standard","details","debug"],"format":"text","home":"audio","applies_to":["D","R","T","C","L"],"summary":["overview","strip"],"placement":"notes","available_on":["web","apple","android"],"note":"The audio delivered for the selected track, best evidence first: the sent audio of the session's sent_stream; else the start response's delivered_audio while it is bound to the same session and track (Copy or Encode, codec and channels, with the server's reason as a note under the same label); else, on the web only, the codec and channels the loaded HLS rendition declares. Otherwise no row: the source track never stands in."},{"id":"dynamic_range","label":"Dynamic range","section":"NOW DECODING","modes":["standard","details","debug"],"format":"text","home":"picture","applies_to":["D","R","T","C","L","O"],"summary":["overview","strip"],"placement":"notes","note":"Mini shows source-to-delivered format (\"DV P7 → HDR10\"); the web ledger separates server delivery, browser HDR capability and unverified display output."},{"id":"enhancement","label":"Enhancement","section":"NOW DECODING","modes":["standard","details","debug"],"format":"list","home":"picture","applies_to":["D","R","T","C"],"placement":"notes","note":"Server-computed Dolby Vision enhancement: FEL / RPU / DYN pills for what is active, one neutral line per enhancement explaining it or why it is unused. Absent for non-DV sources."},{"id":"dv_metadata","label":"Dolby Vision metadata","section":"NOW DECODING","modes":["details","debug"],"format":"list","home":"picture","applies_to":["D","R","T","C"],"placement":"notes","sub_rows":["In the file","Applied by Cinema","Left for the display"],"available_on":["web","apple","android"],"note":"Server-computed, one sub-row each in this order: the display-metadata levels the title carries (Unavailable until recorded, never an empty list), the levels the served picture consumed, the levels the delivered RPU leaves for the display. Clients render each sub-row's text. Absent for non-DV sources; a processed delivery's rows ride its effective_processing report and clear with it."},{"id":"display_target","label":"Display target","section":"NOW DECODING","modes":["details","debug"],"format":"list","home":"picture","applies_to":["T","C"],"placement":"notes","sub_rows":["Reported peak","Mapped for","Title peak"],"available_on":["web","apple","android"],"note":"Server-computed for a processed HDR10 or SDR delivery only, riding its effective_processing report: the peak the client reported and from where, what the stream was mapped for (targeted, already fits, or not targeted with the server's reason in words), and the scanned title peak. What the client reported, not a measurement of the panel."},{"id":"hdr10plus_metadata","label":"HDR10+ metadata","section":"NOW DECODING","modes":["details","debug"],"format":"list","home":"picture","applies_to":["D","R","T","C"],"placement":"notes","sub_rows":["Delivered","For the display"],"available_on":["web","apple","android"],"note":"Server-computed for a title the scan found HDR10+ (SMPTE ST 2094-40), or a Dolby Vision title whose re-encode carries HDR10+ plurx generated from its pictures, one sub-row each in this order: whether the delivered stream carries the dynamic metadata (copied from the file, carried into a re-encode, generated per Dolby Vision shot, or not carried with the reason in words), and what the display does with it (the client's display.hdr10plus capability: it reports HDR10+, it does not, or the player cannot ask; never claimed when nothing was delivered). Absent for every other title, and for a re-encode owned by another node. Clients render each sub-row's text."},{"id":"dv_refit","label":"F+ curves","section":"NOW DECODING","modes":["standard","details","debug"],"format":"text","home":"picture","applies_to":["R","T","C"],"placement":"notes","available_on":["web","apple"],"note":"Mapping curves carried by the served conversion: fitted gain is held-out squared code error against identity. Identity explains why these bytes carry no fitted mapping; a display may ignore mapping."},{"id":"decode_audio","label":"Stream audio track","section":"NOW DECODING","modes":["standard","details","debug"],"format":"list","home":"audio","applies_to":["D","R","T","C","L","O"],"summary":["overview"],"placement":"notes","note":"Selected stream audio track metadata; not a claim about speaker or HDMI output."},{"id":"frames","label":"Frames","section":"NOW DECODING","modes":["standard","details","debug"],"format":"fraction","home":"health","applies_to":["D","R","T","C","L"],"available_on":["web","android"],"note":"dropped / total. AVPlayer reports only the dropped count, in its access log, so Apple draws no row."},{"id":"frame_rate","label":"Frame rate","section":"NOW DECODING","modes":["debug"],"format":"text","home":"picture","applies_to":["D","R","T","C","L"],"available_on":["web"]},{"id":"player_state","label":"Player state","section":"NOW DECODING","modes":["mini","standard","details","debug"],"format":"text","home":"overview","applies_to":["D","R","T","C","L","O"],"note":"One vocabulary: Playing · Paused · Buffering · Ended · Failed."},{"id":"waiting_reason","label":"Waiting reason","section":"NOW DECODING","modes":["debug"],"format":"text","home":"diagnostics","group":"Player","applies_to":["D","R","T","C","L","O"],"placement":"notes","available_on":["apple"]},{"id":"caption_placement","label":"Caption placement","section":"NOW DECODING","modes":["details","debug"],"format":"text","home":"diagnostics","group":"Player","applies_to":["D","R","T","C"],"placement":"notes","available_on":["apple"],"note":"Where generated captions are placed: Detector (the luma bar detector alone), Level 5 confirmed (a Dolby Vision Level 5 active-area timeline the picture has confirmed moves them ahead of the detector) or Level 5 distrusted (the picture contradicted the timeline, dropped for the title), with the reason and the server's count of malformed Level 5 pictures as a note. No row while no generated captions show. docs/clients/DV-LEVEL5-CAPTION-HINT.md §6.5."},{"id":"decoder","label":"Decoder","section":"NOW DECODING","modes":["debug"],"format":"text","home":"diagnostics","group":"Player","applies_to":["D","R","T","C","L","O"],"available_on":["web","android"],"note":"Android reports decoder identity, with Hardware or Software from MediaCodecInfo for that decoder (Android 10 and later; neither word when the platform cannot say); web reports nullable MediaCapabilities predictions with provenance. Browser predictions do not identify active hardware or software decoding."},{"id":"tunnelling","label":"Tunnelling","section":"NOW DECODING","modes":["debug"],"format":"yesno","home":"diagnostics","group":"Player","applies_to":["D","R","T","C","L","O"],"available_on":["android"],"note":"Whether the sound track the player has open now is tunnelled, as the platform's AudioTrack was configured; not the request or a prediction. No row while no sound track is open. Only the Android library player observes it."},{"id":"display_output","label":"Display output","section":"NOW DECODING","modes":["debug"],"format":"text","home":"diagnostics","group":"Player","applies_to":["D","R","T","C","L","O"],"available_on":["android"],"note":"The display's current mode as Android reports it (Display.mode): resolution and refresh rate, read again when the display changes."},{"id":"display_hdr","label":"Display HDR support","section":"NOW DECODING","modes":["debug"],"format":"list","home":"diagnostics","group":"Player","applies_to":["D","R","T","C","L","O"],"available_on":["android"],"note":"The HDR types the display reports now. No row when it reports none or cannot be asked, which this client cannot tell apart."},{"id":"stalls","label":"Buffering interruptions","section":"NOW DECODING","modes":["standard","details","debug"],"format":"text","home":"health","applies_to":["D","R","T","C","L"],"summary":["overview"],"note":"Player-side count of buffering interruptions this session, intentional pauses excluded; the total is the reading. The web adds, as a note, how many were supply, decode or presentation waits (\"1 supply · 1 decode\"); Apple and Android draw the total only. For Live TV only Apple counts them; the web and Android Live TV players list them under Data availability."},{"id":"finding","label":"Playback finding","section":"NOW DECODING","modes":["standard","details","debug"],"format":"text","home":"health","applies_to":["D","R","T","C"],"summary":["overview"],"available_on":["web","apple","android"],"note":"One sentence when frames keep dropping, or on Apple when the picture keeps falling behind, drawn above the first group with its own warning glyph, and a suggestion when a lower quality can be chosen. No sentence means only that nothing was found. Rule and wording: PLAYBACK-INFO-FINDING-AMENDMENT.md."},{"id":"subtitles","label":"Subtitles","section":"NOW DECODING","modes":["standard","details","debug"],"format":"text","home":"audio","applies_to":["D","R","T","C","L","O"],"summary":["overview"],"note":"Track name; the delivery clause (native · burned · overlay) is a note under the same label."},{"id":"server_ready","label":"Ready on server","section":"BUFFERING / DELIVERY","modes":["standard","details","debug"],"format":"seconds","home":"health","applies_to":["R","T","C","L"],"note":"Contiguous complete media beginning at the latest accepted absolute playhead or seek anchor. Missing is 0.0 s; unobservable or evicted coverage is no reading, so no row."},{"id":"ready_state","label":"Ready state","section":"BUFFERING / DELIVERY","modes":["debug"],"format":"text","home":"health","applies_to":["R","T","C","L"],"folds_into":"server_ready","note":"The server's Ready · Missing · Unavailable, read with Ready on server so unknown is never drawn as zero."},{"id":"ready_anchor","label":"Ready anchor","section":"BUFFERING / DELIVERY","modes":["debug"],"format":"millis","home":"diagnostics","group":"Ready window","applies_to":["R","T","C","L"]},{"id":"ready_end","label":"Ready end","section":"BUFFERING / DELIVERY","modes":["debug"],"format":"millis","home":"diagnostics","group":"Ready window","applies_to":["R","T","C","L"]},{"id":"later_ready","label":"Later ready","section":"BUFFERING / DELIVERY","modes":["debug"],"format":"text","home":"diagnostics","group":"Ready window","applies_to":["R","T","C","L"],"placement":"notes","note":"A later contiguous ready island is diagnostic context, never runway at the current playhead."},{"id":"http_wait","label":"HTTP wait","section":"BUFFERING / DELIVERY","modes":["standard","details","debug"],"format":"text","home":"diagnostics","group":"Requests and delivery","applies_to":["R","T","C","L"],"note":"Active server-side media responses waiting for publication. This does not describe client buffering."},{"id":"client_loaded","label":"Buffered on device","section":"BUFFERING / DELIVERY","modes":["mini","standard","details","debug"],"format":"seconds","home":"health","applies_to":["D","R","T","C","L"],"summary":["overview","strip"],"note":"Contiguous native/browser loaded media ahead of the attached current playhead. Prepared successors never contribute."},{"id":"presentation","label":"Presentation","section":"BUFFERING / DELIVERY","modes":["standard","details","debug"],"format":"text","home":"diagnostics","group":"Player","applies_to":["D","R","T","C","L","O"],"folds_into":"player_state","note":"The player's observed presentation state; it does not infer a server or network cause."},{"id":"presentation_age","label":"Last advance","section":"BUFFERING / DELIVERY","modes":["standard","details","debug"],"format":"millis","home":"diagnostics","group":"Player","applies_to":["D","R","T","C","L","O"],"note":"Age of the last observed film-clock or frame advance. No row until an advance has been observed."},{"id":"delivery_rate","label":"Server response rate","section":"BUFFERING / DELIVERY","modes":["standard","details","debug"],"format":"bitrate","home":"diagnostics","group":"Requests and delivery","applies_to":["R","T","C","L"],"note":"Server-reported completed-response rate; \"· idle\" appended when delivery has gone quiet. Completion is not proof of receipt or decode."},{"id":"delivered","label":"Server responses completed","section":"BUFFERING / DELIVERY","modes":["standard","details","debug"],"format":"bytes","home":"diagnostics","group":"Requests and delivery","applies_to":["R","T","C","L"],"note":"Server-reported completed response bytes for this session. Never labelled Transferred."},{"id":"delivery_idle","label":"Delivery idle","section":"BUFFERING / DELIVERY","modes":["debug"],"format":"millis","home":"diagnostics","group":"Requests and delivery","applies_to":["R","T","C","L"]},{"id":"status_age","label":"Status sample age","section":"BUFFERING / DELIVERY","modes":["debug"],"format":"millis","home":"diagnostics","group":"Requests and delivery","applies_to":["R","T","C","L"],"note":"Age since this client received the currently displayed server sample."},{"id":"observed_rate","label":"Observed download rate","section":"NETWORK","modes":["standard","details","debug"],"format":"bitrate","home":"health","applies_to":["D","R","T","C","L"],"summary":["strip"],"note":"The player's own throughput estimate."},{"id":"stream_rate","label":"Stream rate","section":"NETWORK","modes":["standard","details","debug"],"format":"bitrate","home":"health","applies_to":["D","R","T","C","L"],"note":"The declared rate of the rendition being played."},{"id":"transferred","label":"Transferred","section":"NETWORK","modes":["debug"],"format":"bytes","home":"diagnostics","group":"Player","applies_to":["D","R","T","C","L"],"available_on":["apple"],"note":"Client access-log bytes — a different number from Delivered, so a different label."},{"id":"requests","label":"Requests","section":"NETWORK","modes":["debug"],"format":"count","home":"diagnostics","group":"Player","applies_to":["D","R","T","C","L"],"available_on":["apple"]},{"id":"started_in","label":"Started in","section":"NETWORK","modes":["debug"],"format":"seconds","home":"health","applies_to":["D","R","T","C","L"],"note":"Time to first frame."},{"id":"status","label":"Server state","section":"SERVER","modes":["standard","details","debug"],"format":"text","home":"health","applies_to":["R","T","C","L"],"note":"One vocabulary: No server-side session · Active · Holding buffer · Served from cache (+ the VOD states on the web). Debug shows it too."},{"id":"encoder","label":"Encoder","section":"SERVER","modes":["standard","details","debug"],"format":"text","home":"health","applies_to":["T","C","L"]},{"id":"encode_speed","label":"Encode speed","section":"SERVER","modes":["standard","details","debug"],"format":"speed","home":"health","applies_to":["T","C","L"],"note":"\"(avg)\" appended when only the cumulative figure exists. Never abbreviated to Encode."},{"id":"production_actual","label":"Production actual","section":"SERVER","modes":["standard","details","debug"],"format":"seconds","home":"diagnostics","group":"Production","applies_to":["T","L"],"note":"Actor-owned media produced beyond accepted client demand. This is producer control, not a client or server-ready buffer."},{"id":"production_target","label":"Production target","section":"SERVER","modes":["standard","details","debug"],"format":"seconds","home":"diagnostics","group":"Production","applies_to":["T","L"],"note":"Actor-owned pacing target. Advisory policy is never relabelled as measured buffer."},{"id":"producer_state","label":"Producer","section":"SERVER","modes":["standard","details","debug"],"format":"text","home":"diagnostics","group":"Production","applies_to":["T","L"]},{"id":"fetch_reserve","label":"Fetch reserve","section":"SERVER","modes":["debug"],"format":"seconds","home":"diagnostics","group":"Ready window","applies_to":["R","T","C","L"],"note":"Compatibility frontier measured beyond the last fetched segment, not beyond the playhead."},{"id":"ahead_bytes","label":"Fetch reserve bytes","section":"SERVER","modes":["debug"],"format":"bytes","home":"diagnostics","group":"Ready window","applies_to":["R","T","C","L"]},{"id":"produced","label":"Produced","section":"SERVER","modes":["debug"],"format":"clock","home":"diagnostics","group":"Production","applies_to":["T","L"]},{"id":"pacing","label":"Pacing","section":"SERVER","modes":["debug"],"format":"speed","home":"diagnostics","group":"Production","applies_to":["T","L"]},{"id":"held","label":"Held","section":"SERVER","modes":["debug"],"format":"yesno","home":"health","applies_to":["R","T","C","L"],"folds_into":"status"},{"id":"hold_reason","label":"Hold reason","section":"SERVER","modes":["debug"],"format":"text","home":"health","applies_to":["R","T","C","L"],"folds_into":"status"},{"id":"suspend_count","label":"Suspend count","section":"SERVER","modes":["debug"],"format":"count","home":"diagnostics","group":"Production","applies_to":["T","L"]},{"id":"demand_window","label":"Demand window","section":"SERVER","modes":["debug"],"format":"text","home":"diagnostics","group":"Requests and delivery","applies_to":["R","T","C","L"],"available_on":["web"]},{"id":"request_idle","label":"Request idle","section":"SERVER","modes":["debug"],"format":"seconds","home":"diagnostics","group":"Requests and delivery","applies_to":["R","T","C","L"]},{"id":"last_request","label":"Last request","section":"SERVER","modes":["debug"],"format":"text","home":"diagnostics","group":"Requests and delivery","applies_to":["R","T","C","L"],"placement":"notes"},{"id":"playlist","label":"Playlist","section":"SERVER","modes":["debug"],"format":"text","home":"diagnostics","group":"Requests and delivery","applies_to":["R","T","C","L"]},{"id":"published_end","label":"Published end","section":"SERVER","modes":["debug"],"format":"millis","home":"diagnostics","group":"Ready window","applies_to":["R","T","C","L"]},{"id":"fetched_end","label":"Fetched end","section":"SERVER","modes":["debug"],"format":"millis","home":"diagnostics","group":"Ready window","applies_to":["R","T","C","L"]},{"id":"control","label":"Control","section":"SERVER","modes":["standard","details","debug"],"format":"text","home":"diagnostics","group":"Session","applies_to":["D","R","T","C","L"],"note":"Playback-control session owner and state; timing and failure are notes under the same label in Debug."},{"id":"surface_kind","label":"Surface","section":"SURFACE","modes":["standard","details","debug"],"format":"text","home":"diagnostics","group":"Surface","applies_to":["D","R","T","C","L","O"],"note":"What is drawn over the picture right now — none · indicator · banner · blocking."},{"id":"surface_class","label":"Fault","section":"SURFACE","modes":["standard","details","debug"],"format":"text","home":"diagnostics","group":"Surface","applies_to":["D","R","T","C","L","O"],"note":"The fault class the surface is projecting: preparing · buffering · recovering · hold · degraded · refused · exhausted · stopped."},{"id":"surface_source","label":"Source","section":"SURFACE","modes":["debug"],"format":"text","home":"diagnostics","group":"Surface","applies_to":["D","R","T","C","L","O"],"note":"The raw event the fault came from, as named in tests/playback/playback-surface-contract.json."},{"id":"surface_ids","label":"Attached/intent","section":"SURFACE","modes":["debug"],"format":"text","home":"diagnostics","group":"Surface","applies_to":["D","R","T","C","L","O"],"note":"The media generation the fault is about and the viewer request it belongs to, if any."},{"id":"surface_history","label":"History","section":"SURFACE","modes":["debug"],"format":"text","home":"diagnostics","group":"Surface","applies_to":["D","R","T","C","L","O"],"placement":"notes","note":"Last 16 faults: class · source · raised → cleared (by) · player at raise (rate, position, presenting, stopped_by_owner)."},{"id":"switch_frames","label":"Frames at the switch","section":"PREPARED SWITCH","modes":["debug"],"format":"text","home":"diagnostics","group":"Prepared switch","applies_to":["D","R","T","C","L"],"note":"Dropped frames counted over the two seconds either side of a prepared commit, with how much of that window the samples cover. An observation, never a verdict: the bar it is measured against lives in docs/playback-control/QUALITY-SWITCH-CONTINUITY-RESULTS.md."},{"id":"switch_audio","label":"Audio at the switch","section":"PREPARED SWITCH","modes":["debug"],"format":"text","home":"diagnostics","group":"Prepared switch","applies_to":["D","R","T","C","L"],"note":"Audio discontinuity over the same window — Apple access-log stalls, Android audio-sink underruns, and on the web the reason the analyser probe is deliberately not on the audible path."},{"id":"switch_visible_in","label":"Tap to new quality","section":"PREPARED SWITCH","modes":["debug"],"format":"millis","home":"diagnostics","group":"Prepared switch","applies_to":["D","R","T","C","L"],"note":"Wall time from the viewer's tap to the successor's first frame. Reported, never judged."}];
const PLAYBACK_INFO_PAGES=[{"id":"overview","label":"Overview"},{"id":"picture","label":"Picture"},{"id":"audio","label":"Audio and subtitles"},{"id":"health","label":"Playback health"},{"id":"live","label":"Live TV"},{"id":"diagnostics","label":"Diagnostics","groups":["Session","Player","Production","Ready window","Requests and delivery","Surface","Prepared switch","Data availability"]}];
const PLAYBACK_INFO_SESSION_KINDS={"D":"Direct play: the file is sent as stored.","R":"Direct stream (method remux): the server repackages without re-encoding.","T":"Transcode: the server is encoding now.","C":"Cached transcode: a finished encode is served.","L":"Live TV.","O":"Offline: a downloaded copy played from the device."};
const PLAYBACK_INFO_SUMMARY_PLACES={"overview":"The topic rows of the Overview page.","strip":"The pinned one-line stats strip."};
const PLAYBACK_INFO_PLANNED_FIELDS=[{"id":"live_edge","label":"Live edge","format":"seconds","home":"live","applies_to":["L"],"summary":["overview"],"note":"Distance behind the newest media. Broadcast delay is unknown and is not part of it."},{"id":"reception_strength","label":"Signal strength","format":"text","home":"live","applies_to":["L"],"note":"As the tuner reports it. Absent when the tuner reports none."},{"id":"reception_quality","label":"Signal quality","format":"text","home":"live","applies_to":["L"],"summary":["overview"],"note":"As the tuner reports it. Absent when the tuner reports none."},{"id":"reception_symbol_quality","label":"Symbol quality","format":"text","home":"live","applies_to":["L"],"note":"As the tuner reports it. Absent when the tuner reports none."}];
// ---- end playback info fields ----
// The contract's fields by id, the planned Live TV readings included.
const PI_ALL_FIELDS=Object.freeze(/** @type {any[]} */([...PLAYBACK_INFO_FIELDS,...PLAYBACK_INFO_PLANNED_FIELDS]));
const STATS_ROWS=Object.freeze(Object.fromEntries(PI_ALL_FIELDS.map(field=>[field.id,Object.freeze(field)])));
// ---- Playback info: the page model ----------------------------------------
// docs/clients/PLAYBACK-INFO-DESIGN.md. One model, built from the contract's
// pages and each field's home, group, applies_to, summary and folds_into, and
// from one session's readings. The player and the Live TV page both draw it.
//
// A reading is `values[id]`: a string, or {text, glyph, role} for a word that
// carries a status glyph. Absent means no reading: the row is not drawn. Why a
// reading that should exist does not is `unsupported[id]` or `failed[id]`, and
// is listed once under Data availability. `ages[id]` marks a stale sample.
// Glyphs: 24-unit strokes, drawn in currentColor so the colour role is CSS's.
const PI_GLYPH={
  check:'<circle cx="12" cy="12" r="8.5"/><path d="M8.3 12.3l2.6 2.6 4.8-5.4"/>',
  swap:'<path d="M5 9h13l-3.2-3.2M19 15H6l3.2 3.2"/>',
  info:'<circle cx="12" cy="12" r="8.5"/><path d="M12 11.5v5M12 7.6v.4"/>',
  warn:'<path d="M12 4.5l8.5 15h-17z"/><path d="M12 10.5v4M12 17v.4"/>',
  play:'<path d="M8 5.5v13l11-6.5z" fill="currentColor"/>',
  pause:'<path d="M9 6v12M15 6v12"/>',
  clock:'<circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/>',
  fail:'<circle cx="12" cy="12" r="8.5"/><path d="M9.2 9.2l5.6 5.6M14.8 9.2l-5.6 5.6"/>',
  stop:'<rect x="7" y="7" width="10" height="10" rx="1"/>',
  chev:'<path d="M9 5l7 7-7 7"/>',
  back:'<path d="M15 5l-7 7 7 7"/>',
  close:'<path d="M6 6l12 12M18 6L6 18"/>',
  expand:'<path d="M9 5h10v10M19 5L6 18"/>',
  pin:'<rect x="3" y="5" width="18" height="6" rx="1"/><path d="M7 15h10M9 19h6"/>',
  copy:'<rect x="9" y="9" width="11" height="11" rx="1.5"/><path d="M5 15V5.5A1.5 1.5 0 016.5 4H15"/>'
};
function piGlyph(name,role){
  return `<svg class="pi-glyph${role?` pi-${role}`:""}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">${PI_GLYPH[name]||""}</svg>`;
}
// The playback-method badge (design §3.1, reference §4): the same four words,
// glyphs and colour roles as the badge beside the title. A cached transcode is
// Transcode; Offline does not occur on the web.
function playbackInfoMethod(kind){
  return kind==="D"?{word:"Direct Play",glyph:"check",role:"ok"}
    :kind==="R"?{word:"Direct Stream",glyph:"swap",role:"info"}
    :kind==="T"||kind==="C"?{word:"Transcode",glyph:"info",role:"info"}
    :kind==="O"?{word:"Offline",glyph:"check",role:"ok"}:null;
}
// The header state: a glyph and a word, never colour alone (reference §2).
// A wait over a second shows its time (§1.2).
function playbackInfoState(state,startingSeconds){
  switch(state){
    case "starting": return {word:startingSeconds>=1?`Starting · ${Math.floor(startingSeconds)} s`:"Starting",glyph:"clock",role:"warn"};
    case "buffering": return {word:"Buffering",glyph:"warn",role:"warn"};
    case "failed": return {word:"Failed",glyph:"fail",role:"bad"};
    case "paused": return {word:"Paused",glyph:"pause",role:""};
    case "ended": return {word:"Ended",glyph:"stop",role:""};
    default: return {word:"Playing",glyph:"play",role:"ok"};
  }
}
// The suite's job words (reference §5) for the server's state.
const PI_JOB=Object.freeze({
  queued:{word:"Queued",glyph:"clock",role:""},running:{word:"Running",glyph:"play",role:"accent"},
  paused:{word:"Paused",glyph:"pause",role:"strong"},completed:{word:"Completed",glyph:"check",role:"ok"},
  stalled:{word:"Stalled",glyph:"warn",role:"warn"},failed:{word:"Failed",glyph:"fail",role:"bad"}
});
function playbackInfoJob(job,detail){
  const word=PI_JOB[job]; if(!word) return null;
  return {text:detail?`${word.word} · ${detail}`:word.word,glyph:word.glyph,role:word.role};
}
const PI_VIDEO_CODEC={h264:"H.264",avc:"H.264",hevc:"HEVC",h265:"HEVC",av1:"AV1",vp9:"VP9",vp8:"VP8",
  mpeg2video:"MPEG-2",mpeg4:"MPEG-4",vc1:"VC-1"};
const PI_AUDIO_CODEC={aac:"AAC",ac3:"AC-3",eac3:"E-AC-3",truehd:"TrueHD",dts:"DTS",flac:"FLAC",opus:"Opus",
  mp3:"MP3",mp2:"MP2",vorbis:"Vorbis",alac:"ALAC",pcm_s16le:"PCM",pcm_s24le:"PCM"};
const PI_PROFILE={main:"Main",main10:"Main 10","main 10":"Main 10",high:"High",high10:"High 10","high 10":"High 10",
  baseline:"Baseline","constrained baseline":"Constrained Baseline"};
const PI_RANGE={sdr:"SDR",hdr10:"HDR10",hdr10plus:"HDR10+",hlg:"HLG",dolby_vision:"Dolby Vision"};
const PI_CONTAINER={matroska:"Matroska",mkv:"Matroska","matroska,webm":"Matroska",webm:"WebM",mp4:"MP4",
  "mov,mp4,m4a,3gp,3g2,mj2":"MP4",mov:"QuickTime",mpegts:"MPEG-TS",ts:"MPEG-TS",avi:"AVI",fmp4:"fMP4"};
const PI_PACKAGING={hls:"HLS",progressive:"Progressive",file:"File"};
function piName(table,value){
  if(typeof value!=="string"||!value) return null;
  return table[value.toLowerCase()]||value.toUpperCase();
}
function piProfile(value){
  if(typeof value!=="string"||!value) return null;
  return PI_PROFILE[value.toLowerCase()]||value;
}
// Bitrate in the contract's unit: one decimal below 10 Mb/s, kb/s below 1.
function piBitrate(bps){
  if(!Number.isFinite(bps)||bps<=0) return null;
  return bps>=1e6?`${(bps/1e6).toFixed(bps>=1e7?0:1)} Mb/s`:`${Math.round(bps/1000)} kb/s`;
}
function piChannels(n){
  return !Number.isSafeInteger(n)||n<=0?null:n===8?"7.1":n===7?"6.1":n===6?"5.1":n===2?"2.0":n===1?"Mono":`${n} ch`;
}
// "24000/1001", or {numerator, denominator}, as "23.976 fps".
function piFrameRate(rate){
  let n=null,d=null;
  if(typeof rate==="string"&&/^\d+\/\d+$/.test(rate)) [n,d]=rate.split("/").map(Number);
  else if(rate&&typeof rate==="object") [n,d]=[rate.numerator,rate.denominator];
  if(!Number.isSafeInteger(n)||!Number.isSafeInteger(d)||n<=0||d<=0) return null;
  return `${(n/d).toFixed(3).replace(/0+$/,"").replace(/\.$/,"")} fps`;
}
// The size a viewer names a picture by: resLabel's, from both edges, so a
// cropped 3840×1600 film is 4K here as on its card. Only the 4K/8K words differ.
function piResWord(resolution){
  const [width,height]=String(resolution||"").split("×").map(Number);
  if(!(width>0&&height>0)) return null;
  const label=resLabel(width,height);
  return label!=="2160p"?label:Math.max(width,height)>=6400||Math.min(width,height)>=4320?"8K":"4K";
}
// ---- the server's stream description ----
function piLeaf(leaf,check){
  if(!leaf||typeof leaf!=="object"||Array.isArray(leaf)) return null;
  if(leaf.basis!=="planned"&&leaf.basis!=="sampled") return null;
  return check(leaf.value)?{value:leaf.value,basis:leaf.basis}:null;
}
// docs/API.md §9.7, bound to what this page plays: a description for another
// session, rendition or audio track is discarded whole, so a late answer from
// the previous title is never drawn. An absent key stays absent.
function playbackInfoSentStream(raw,binding){
  if(!raw||typeof raw!=="object"||Array.isArray(raw)||!binding) return null;
  const session=raw.session;
  if(!session||session.kind!==binding.kind||typeof session.id!=="string"||session.id!==binding.id) return null;
  if(binding.rendition!=null&&raw.rendition!=null&&raw.rendition!==binding.rendition) return null;
  // Each column says Sent only when its own readings were sampled.
  const leaves={stream:[],video:[],audio:[]};
  let section="stream";
  const take=(leaf,check)=>{const out=piLeaf(leaf,check);if(out)leaves[section].push(out);return out?out.value:null;};
  const text=v=>typeof v==="string"&&v.length>0&&v.length<=64;
  const positive=v=>Number.isSafeInteger(v)&&v>0;
  const action=v=>v==="copy"||v==="encode";
  const packaging=take(raw.packaging,v=>v==="file"||v==="progressive"||v==="hls");
  if(!packaging) return null;
  const container=take(raw.container,v=>v==="fmp4"||v==="mpegts");
  let video=null,audio=null;
  if(packaging!=="file"&&raw.video&&typeof raw.video==="object"){
    section="video";
    const v=raw.video,act=take(v.action,action);
    if(act) video={action:act,codec:take(v.codec,text),profile:take(v.profile,text),
      width:take(v.width,positive),height:take(v.height,positive),
      range:take(v.dynamic_range,x=>Object.prototype.hasOwnProperty.call(PI_RANGE,x)),
      hdr10plus:take(v.hdr10plus,x=>["copied","carried","generated","not_carried"].includes(x)),
      dvProfile:take(v.dolby_vision_profile,x=>Number.isSafeInteger(x)&&x>0&&x<100),
      bitrate:take(v.bitrate_bps,positive),
      frameRate:take(v.frame_rate,x=>!!x&&positive(x.numerator)&&positive(x.denominator))};
  }
  if(packaging!=="file"&&raw.audio&&typeof raw.audio==="object"){
    section="audio";
    const a=raw.audio,act=take(a.action,action);
    if(act){
      const index=take(a.source_index,x=>Number.isSafeInteger(x)&&x>=0);
      audio={action:act,index,codec:take(a.codec,text),channels:take(a.channels,positive),
        bitrate:take(a.bitrate_bps,positive),language:take(a.language,text),
        objects:take(a.object_audio,text)};
      // The description names the default soundtrack (API §9.7); a player
      // that switched to another one drops `audio` and keeps the rest.
      if(binding.audioIndex!=null&&index!=null&&index!==binding.audioIndex){ audio=null; leaves.audio=[]; }
    }
  }
  const basis=list=>list.length&&list.every(leaf=>leaf.basis==="sampled")?"sampled":"planned";
  return {packaging,container,video,audio,basis:basis(leaves.video.length?leaves.video:leaves.stream),
    audioBasis:basis(leaves.audio)};
}
// ---- Source beside Sent (design §2.2, §2.3) ----
// A copied track draws the source's value for whatever the copy carries no
// value for, and its own where it carries one. Direct play is one column.
// Without a description the Sent column is absent; a player value never
// stands in for it.
function playbackInfoComparison(kind,source,sent,language){
  const src=source||{},video=sent&&sent.video,audio=sent&&sent.audio;
  const single=kind==="D"||kind==="O"||(sent&&sent.packaging==="file");
  const pair=!single&&!!sent;
  const header=pair?(sent.basis==="sampled"?"Sent":"Planned"):null;
  const provenance=pair?(sent.basis==="sampled"?"Sent: reported by the server for this session"
    :"Planned: the server's plan; no sample yet"):null;
  const vcopy=video&&video.action==="copy";
  const sentVideo=!pair?{}:{
    resolution:video&&video.width&&video.height?`${video.width}×${video.height}`:vcopy?src.resolution:null,
    // A copy can still change its signalling (Dolby Vision to its HDR10 base,
    // Profile 7 to 8.1): its planned range and profile are drawn, not the source's.
    // An HDR10 picture names HDR10+ when its description says the dynamic
    // metadata rides on it (`delivered_hdr10plus`); without that answer it
    // stays the grade.
    range:video&&video.range?(video.range==="dolby_vision"&&video.dvProfile?`Dolby Vision ${video.dvProfile}`
      :PI_RANGE[typeof hdr10PlusLabelRange==="function"?hdr10PlusLabelRange(video.range,video.hdr10plus):video.range]):vcopy?src.range:null,
    codec:video&&video.codec?[piName(PI_VIDEO_CODEC,video.codec),piProfile(video.profile)].filter(Boolean).join(" "):vcopy?src.codec:null,
    bitrate:video&&video.bitrate?piBitrate(video.bitrate):vcopy?src.bitrate:null,
    frameRate:video&&video.frameRate?piFrameRate(video.frameRate):vcopy?src.frameRate:null,
    container:[PI_PACKAGING[sent.packaging],sent.container?PI_CONTAINER[sent.container]:null].filter(Boolean).join(" · ")||null
  };
  const rows=(list)=>list.map(([id,label,from,to])=>({id,label,source:from??null,sent:pair?to??null:null,
    changed:pair&&from!=null&&to!=null&&from!==to})).filter(row=>row.source!=null||row.sent!=null);
  const picture={
    columns:single?["File, sent unchanged"]:pair?["Source",header]:["Source"],provenance:single?null:provenance,
    rows:rows([["resolution","Resolution",src.resolution,sentVideo.resolution],["range","Range",src.range,sentVideo.range],
      ["codec","Codec",src.codec,sentVideo.codec],["bitrate","Bitrate",src.bitrate,sentVideo.bitrate],
      ["frame_rate","Frame rate",src.frameRate,sentVideo.frameRate],["container","Container",src.container,sentVideo.container]])
  };
  // A copy is the track sent unchanged, unless it names another codec: the
  // server copies a companion of the same program (the AC-3 an HDMV TrueHD
  // stream interleaves), and that is what is sent.
  const sa=src.audio||{};
  const acopy=!!audio&&audio.action==="copy"&&(!audio.codec||piName(PI_AUDIO_CODEC,audio.codec)===sa.codec);
  const apair=pair&&!!audio&&!acopy;
  const audioRows=[["codec","Codec",sa.codec,apair&&audio.codec?piName(PI_AUDIO_CODEC,audio.codec):null],
    ["channels","Channels",sa.channels,apair?piChannels(audio.channels):null],
    ["bitrate","Bitrate",sa.bitrate,apair?piBitrate(audio.bitrate):null],
    ["language","Language",sa.language,apair&&audio.language?(language?language(audio.language):audio.language):null],
    ["objects","Object audio",sa.objects,apair?objectAudioName(audio.objects)||(sa.objects?"Not carried":null):null]];
  const aheader=apair?(sent.audioBasis==="sampled"?"Sent":"Planned"):null;
  const sound={
    columns:single||acopy?["Track, sent unchanged"]:apair?["Source",aheader]:["Source"],
    provenance:apair?(aheader==="Sent"?"Sent: reported by the server for this session"
      :"Planned: the server's plan; no sample yet"):null,
    rows:audioRows.map(([id,label,from,to])=>({id,label,source:from??null,sent:apair?to??null:null,
      changed:apair&&from!=null&&to!=null&&from!==to})).filter(row=>row.source!=null||row.sent!=null)
  };
  // The Overview's "what changed" lines.
  const cell=(table,id,side)=>(table.rows.find(row=>row.id===id)||{})[side]??null;
  let pictureChange=null;
  const changedPicture=picture.rows.filter(row=>row.changed&&(row.id==="resolution"||row.id==="range"));
  const side=key=>[piResWord(cell(picture,"resolution",key)),cell(picture,"range",key)].filter(Boolean).join(" ");
  // Two sizes with one name are no change worth a line; the rows show them.
  if(changedPicture.length&&side("source")!==side("sent")){
    pictureChange={from:side("source"),to:side("sent")};
  }else if(picture.rows.some(row=>row.changed&&row.id==="codec")){
    pictureChange={from:cell(picture,"codec","source"),to:cell(picture,"codec","sent")};
  }else if(single||(pair&&vcopy&&!picture.rows.some(row=>row.changed&&row.id!=="container"))){
    pictureChange={unchanged:true};
  }
  let audioChange=null;
  if(sound.rows.some(row=>row.changed&&(row.id==="codec"||row.id==="channels"))){
    const side=key=>[cell(sound,"codec",key),cell(sound,"channels",key)].filter(Boolean).join(" ");
    audioChange={from:side("source"),to:side("sent")};
  }
  const sentAudio=single||acopy?[sa.codec,sa.channels].filter(Boolean).join(" ")||null
    :apair?[cell(sound,"codec","sent"),cell(sound,"channels","sent")].filter(Boolean).join(" ")||null:null;
  return {picture,audio:sound,pictureChange,audioChange,sentAudio,
    sentLanguage:apair?cell(sound,"language","sent"):sa.language||null};
}
// ---- the pages ----
function playbackInfoFieldOffered(field,kind){
  return Array.isArray(field.applies_to)&&field.applies_to.includes(kind)
    &&(!field.available_on||field.available_on.includes("web"));
}
// The groups inside the web's reading pages (design §2.2 to §2.5). The
// contract gives each field its page; the group on that page and the row's
// label there are this table's. A field the table does not name is drawn in
// its page's last group, so no reading is dropped.
const PI_TOPIC_GROUPS=Object.freeze({
  picture:[
    {title:"Player",rows:[["decode_resolution","Display size"],["dynamic_range","Dynamic range"],["frame_rate","Measured rate"]]},
    {title:"Dolby Vision",rows:[["dv_metadata"],["enhancement","Enhancement"],["display_target"],["dv_refit","F+ curves"]]},
    {title:"HDR10+",rows:[["hdr10plus_metadata"]]},
    {title:"Shape",shape:true,rows:[["source_pixel_aspect","Source pixel aspect"],["source_display_aspect","Source display aspect"],
      ["stream_pixel_aspect","Sent pixel aspect"],["aspect_comparison","Shape"]]}
  ],
  audio:[
    {title:"Player",rows:[["decode_audio","Selected track"],["device_audio","Output capacity"]]},
    {title:"Subtitles",rows:[["subtitles","Track"]]}
  ],
  health:[
    {title:null,finding:true,rows:[["finding"]]},
    {title:"Player",rows:[["client_loaded","Device buffer"],["stalls","Buffering interruptions"],["frames","Dropped frames"],["started_in","Started in"]]},
    {title:"Network",rows:[["observed_rate","Download rate"],["stream_rate","Stream bitrate"]]},
    {title:"Server",rows:[["status","State"],["server_ready","Ready on server"],["encoder","Encoder"],["encode_speed","Encode speed"]]}
  ],
  live:[
    {title:"Live edge",rows:[["live_edge","Behind the live edge"]]},
    {title:"Reception",rows:[["reception_strength","Strength"],["reception_quality","Quality"],["reception_symbol_quality","Symbol quality"]]}
  ]
});
// Drawn by the comparison, not as rows of their own.
const PI_COMPARED=Object.freeze(["source_video","source_resolution","source_bitrate","container","stream_frame",
  "stream_format","frame_comparison","source_audio","delivered_audio"]);
const PI_TAB_LABELS=Object.freeze({overview:"Overview",picture:"Picture",audio:"Audio",health:"Health",live:"Live",diagnostics:"Diagnostics"});
function piValueText(value){
  return value!=null&&typeof value==="object"?value.text:value;
}
// "label: text" sub-rows (Dolby Vision metadata, Mapped for) as their own rows.
// A subtitle's name may hold a line break too, and is still one reading.
function piSubRows(id,value,note){
  const text=piValueText(value);
  if(id==="subtitles"||typeof text!=="string"||!text.includes("\n")) return null;
  return text.split("\n").map((line,index)=>{
    const at=line.indexOf(": ");
    const label=at>0?line.slice(0,at):STATS_ROWS[id].label;
    return {id:`${id}.${index}`,label:label==="Display target"?"Mapped for":label,value:at>0?line.slice(at+2):line,note:index===0?note:null};
  });
}
function playbackInfoModel(r){
  const kind=r.kind,values=r.values||{},notes=r.notes||{},ages=r.ages||{};
  const unsupported=r.unsupported||{},failed=r.failed||{};
  const fields=PI_ALL_FIELDS.filter(field=>playbackInfoFieldOffered(field,kind));
  const offered=new Set(fields.map(field=>field.id));
  const has=id=>offered.has(id)&&!STATS_ROWS[id].folds_into&&values[id]!=null&&piValueText(values[id])!=="";
  const row=(id,label)=>{
    const value=values[id],text=piValueText(value);
    const glyph=value&&typeof value==="object"?value:null;
    return {id,label:label||STATS_ROWS[id].label,value:text,glyph:glyph?glyph.glyph:null,role:glyph?glyph.role:"",
      note:notes[id]||null,age:ages[id]||null};
  };
  const comparison=playbackInfoComparison(kind,r.source,r.sent,r.language);
  const pages=[];
  const placed=new Set(PI_COMPARED);
  for(const page of PLAYBACK_INFO_PAGES){
    if(page.id==="overview"||page.id==="diagnostics") continue;
    const groups=[];
    if((page.id==="picture"||page.id==="audio")){
      const table=page.id==="picture"?comparison.picture:comparison.audio;
      const drawn=page.id==="picture"?["source_resolution","source_video","source_bitrate","container"]
        :["source_audio","delivered_audio"];
      if(table.rows.length&&drawn.some(id=>offered.has(id))) groups.push({key:"comparison",title:null,comparison:table,rows:[]});
    }
    for(const spec of PI_TOPIC_GROUPS[page.id]||[]){
      const rows=[];
      for(const [id,label] of spec.rows){
        placed.add(id);
        if(!has(id)||STATS_ROWS[id].home!==page.id) continue;
        rows.push(...(piSubRows(id,values[id],notes[id])||[row(id,label)]));
      }
      // Shape is drawn only when the pixels are not square (§2.2).
      if(spec.shape&&!rows.some(item=>/^stream_pixel_aspect|^source_pixel_aspect/.test(item.id)&&item.value!=="1:1")) continue;
      if(rows.length) groups.push(spec.finding?{key:"finding",title:null,finding:true,rows}:{key:spec.title,title:spec.title,rows});
    }
    const stray=fields.filter(field=>field.home===page.id&&!placed.has(field.id)&&has(field.id)).map(field=>row(field.id));
    if(stray.length){
      const last=groups.filter(group=>!group.comparison).pop();
      if(last) last.rows.push(...stray); else groups.push({key:"more",title:null,rows:stray});
    }
    if(page.id==="health"&&groups.length&&kind==="D")
      groups.push({key:"note",title:null,rows:[],note:"The file is sent as stored. No server conversion is running, so there is no Server group."});
    if(groups.length) pages.push({id:page.id,label:page.label,groups});
  }
  // Data availability: each reading this session should have and does not.
  const availability=[];
  const listed=new Set();
  for(const page of Object.keys(PI_TOPIC_GROUPS)) for(const spec of PI_TOPIC_GROUPS[page]){
    const ids=spec.rows.map(([id])=>id).filter(id=>offered.has(id));
    const reasons=ids.map(id=>has(id)?null:unsupported[id]||null);
    if(ids.length>1&&reasons.every(reason=>reason&&reason===reasons[0])){
      availability.push({label:spec.title,reason:reasons[0]}); ids.forEach(id=>listed.add(id));
    }
  }
  for(const field of fields){
    if(listed.has(field.id)||field.folds_into) continue;
    if(failed[field.id]) availability.push({label:field.label,reason:failed[field.id]});
    else if(!has(field.id)&&unsupported[field.id]) availability.push({label:field.label,reason:unsupported[field.id]});
  }
  for(const notice of r.notices||[]) availability.push(notice);
  // Diagnostics: the contract's groups, then Data availability.
  const diagnosticGroups=[];
  const diagnostics=PLAYBACK_INFO_PAGES.find(page=>page.id==="diagnostics");
  for(const title of diagnostics.groups){
    if(title==="Data availability"){
      if(availability.length) diagnosticGroups.push({key:title,title,compact:true,
        rows:availability.map((item,index)=>({id:`availability.${index}`,label:item.label,value:item.reason}))});
      continue;
    }
    const rows=fields.filter(field=>field.home==="diagnostics"&&field.group===title&&has(field.id)).map(field=>row(field.id));
    if(rows.length) diagnosticGroups.push({key:title,title,compact:true,rows});
  }
  pages.push({id:"diagnostics",label:diagnostics.label,groups:diagnosticGroups});
  const pageIds=pages.map(page=>page.id);
  // Overview: the topic rows (§2.1). Each opens its page; nothing links to an
  // empty page. Player picture stays through startup and reads Not reported.
  const topics=[];
  const join=list=>list.filter(Boolean).join(" · ");
  const line=(id,suffix)=>has(id)?`${piValueText(values[id])}${suffix||""}`:null;
  const pictureLine=join([line("decode_resolution"),has("decode_resolution")?line("dynamic_range"):null]);
  if(pictureLine||r.state==="starting"){
    const change=comparison.pictureChange;
    topics.push({id:"picture",title:"Player picture",page:pageIds.includes("picture")?"picture":null,
      line:pictureLine||"Not reported",change:pictureLine?change:null});
  }else if(pageIds.includes("picture")){
    topics.push({id:"picture",title:"Player picture",page:"picture",line:null,change:comparison.pictureChange});
  }
  if(pageIds.includes("audio")){
    const language=comparison.sentLanguage;
    // The readings' delivered audio carries the fallbacks a description
    // lacks (the start response, the loaded rendition); never the source.
    const audioLine=join([language,has("delivered_audio")?piValueText(values.delivered_audio):comparison.sentAudio]);
    topics.push({id:"audio",title:"Audio",page:"audio",line:audioLine||null,change:comparison.audioChange});
  }
  if(has("subtitles")) topics.push({id:"subtitles",title:"Subtitles",page:pageIds.includes("audio")?"audio":null,
    group:"Subtitles",line:piValueText(values.subtitles)});
  if(pageIds.includes("health")){
    const stalls=has("stalls")?Number.parseInt(piValueText(values.stalls),10):null;
    topics.push({id:"health",title:"Playback health",page:"health",warn:r.state==="buffering",
      finding:has("finding")?String(piValueText(values.finding)).replace(/\.$/,""):null,
      line:join([line("client_loaded"," buffered"),stalls==null||!Number.isFinite(stalls)?null:`${stalls} ${stalls===1?"interruption":"interruptions"}`])||null});
  }
  if(pageIds.includes("live")) topics.push({id:"live",title:"Live edge and reception",page:"live",
    line:join([line("live_edge"," behind live edge"),line("reception_quality"," quality")])||null});
  topics.push({id:"diagnostics",title:"Diagnostics",page:"diagnostics",line:null,plain:true});
  // The pinned strip draws only the fields whose summary includes it.
  const strip=[];
  const inStrip=id=>has(id)&&(STATS_ROWS[id].summary||[]).includes("strip");
  const method=playbackInfoMethod(r.methodKind||kind);
  if(method&&offered.has("method")) strip.push({id:"method",strong:method.word,glyph:method.glyph,role:method.role});
  if(inStrip("decode_resolution")) strip.push({id:"picture",text:line("decode_resolution"),range:inStrip("dynamic_range")?line("dynamic_range"):null});
  if(inStrip("client_loaded")) strip.push({id:"buffer",label:"Buffer",strong:piValueText(values.client_loaded)});
  if(inStrip("delivered_audio")) strip.push({id:"audio",text:piValueText(values.delivered_audio),optional:true});
  if(inStrip("observed_rate")) strip.push({id:"rate",text:piValueText(values.observed_rate),optional:true});
  return {kind,title:r.title||"",state:playbackInfoState(r.state,r.startingSeconds),method,reason:r.reason||null,
    pages:[{id:"overview",label:"Overview",groups:[]}].concat(pages),topics,availability,strip,
    tabs:["overview"].concat(pageIds)};
}
// The server titles a downloaded subtitle "OpenSubtitles · <release name>", and
// a release name says which film it is. The panel shows it; a report must not.
function playbackInfoReportSubtitle(value){
  return String(value).replace(/OpenSubtitles · [\s\S]*$/,"OpenSubtitles");
}
// Every reading as text, for Copy report: each page in order, the ones whose
// home is another page included. It never names what is playing: a report is
// pasted where the viewer's titles are nobody's business.
function playbackInfoReport(model){
  const lines=["Playback info",`State: ${model.state.word}`];
  if(model.method) lines.push(`Method: ${model.method.word}${model.reason?` — ${model.reason}`:""}`);
  for(const page of model.pages){
    if(page.id==="overview") continue;
    lines.push("",page.label.toUpperCase());
    for(const group of page.groups){
      if(group.title) lines.push(`${group.title}:`);
      if(group.comparison){
        const c=group.comparison;
        for(const item of c.rows) lines.push(`  ${item.label}: ${c.columns.length===2
          ?`${item.source??"—"} → ${item.sent??"—"}${item.changed?" (changed)":""}`:item.source}`);
        if(c.provenance) lines.push(`  ${c.provenance}`);
      }
      for(const item of group.rows) lines.push(`  ${item.label}: ${item.id==="subtitles"?playbackInfoReportSubtitle(item.value):item.value}${item.age?` · ${item.age}`:""}${item.note?` (${item.note})`:""}`);
      if(group.note) lines.push(`  ${group.note}`);
    }
  }
  return lines.join("\n");
}
// ---- Playback info: drawing the model -------------------------------------
// Flat sections and hairline rules, three type levels and two weights, the
// 4-pt spacing scale, colours by role from the theme's variables (§3.1).
function piSpoken(text){
  return String(text??"").replace(/(\d)×(\d)/g,"$1 by $2").replace(/(\d) s\b/g,"$1 seconds").replace(/ · /g,", ");
}
function piRowHtml(row,compact){
  const value=`${row.glyph?piGlyph(row.glyph,row.role):""}${esc(row.value)}${row.age?`<span class="pi-age"> · ${esc(row.age)}</span>`:""}`;
  return `<div class="${compact?"pi-dr":"pi-kv"}" data-pi-key="row:${esc(row.id)}"><span class="pi-k">${esc(row.label)}</span>`+
    `<span class="pi-v">${value}${row.note?`<small>${esc(row.note)}</small>`:""}</span></div>`;
}
function piComparisonHtml(table){
  const two=table.columns.length===2;
  const head=`<thead><tr><th scope="col"><span class="pi-sr">Reading</span></th>${table.columns.map(name=>`<th scope="col">${esc(name)}</th>`).join("")}</tr></thead>`;
  const body=table.rows.map(row=>`<tr data-pi-key="cmp:${row.id}"><th scope="row">${esc(row.label)}</th><td>${esc(row.source??"")}</td>`+
    (two?`<td class="${row.changed?"pi-chg":"pi-same"}">${row.sent==null?"":`${row.changed?'<span aria-hidden="true">→ </span>':""}${esc(row.sent)}${row.changed?'<span class="pi-sr">, changed</span>':""}`}</td>`:"")+
    `</tr>`).join("");
  return `<table class="pi-cmp${two?"":" pi-one"}">${head}<tbody>${body}</tbody></table>`+
    (table.provenance?`<p class="pi-note">${esc(table.provenance)}</p>`:"");
}
// The finding is a sentence, not a label and a value: the warning glyph and the
// words, then what the viewer could try.
function piFindingHtml(row){
  return `<div class="pi-finding" data-pi-key="row:${esc(row.id)}">${row.glyph?piGlyph(row.glyph,row.role):""}`+
    `<p><strong><span class="pi-sr">Warning: </span>${esc(row.value)}</strong>${row.note?`<span>${esc(row.note)}</span>`:""}</p></div>`;
}
function piGroupsHtml(groups){
  return groups.map(group=>`<section class="pi-grp" data-pi-key="grp:${esc(group.key)}" data-pi-group="${esc(group.key)}"${group.title?` aria-label="${esc(group.title)}"`:""}>`+
    (group.title?`<h3 class="pi-eyebrow">${esc(group.title)}</h3>`:"")+
    (group.comparison?piComparisonHtml(group.comparison):"")+
    group.rows.map(row=>group.finding?piFindingHtml(row):piRowHtml(row,group.compact)).join("")+
    (group.note?`<p class="pi-note">${esc(group.note)}</p>`:"")+`</section>`).join("");
}
function piTopicHtml(topic){
  const change=topic.change&&topic.change.unchanged?"Original quality"
    :topic.change?`${topic.change.from} → ${topic.change.to}`:null;
  const spoken=[topic.title,topic.warn?"warning, buffering":null,topic.line?piSpoken(topic.line):null,
    topic.finding?`warning, ${topic.finding.charAt(0).toLowerCase()}${topic.finding.slice(1)}`:null,
    topic.change&&topic.change.unchanged?"original quality":topic.change?`changed from ${piSpoken(topic.change.from)}`:null]
    .filter(Boolean).join(", ");
  const inner=`<span class="pi-tt"><b>${esc(topic.title)}</b>`+
    (topic.line?`<span class="${topic.warn?"pi-line pi-warn":"pi-line"}">${topic.warn?piGlyph("warn","warn"):""}${esc(topic.line)}</span>`:"")+
    (topic.finding?`<span class="pi-line pi-warn">${piGlyph("warn","warn")}${esc(topic.finding)}</span>`:"")+
    (change?`<span class="pi-was">${esc(change)}</span>`:"")+`</span>`;
  const key=`topic:${topic.id}`;
  return topic.page
    ?`<button type="button" class="pi-trow${topic.plain?" pi-plain":""}" data-pi-key="${key}" data-pi-open="${topic.page}"${topic.group?` data-pi-group-target="${esc(topic.group)}"`:""} aria-label="${esc(spoken)}">${inner}${piGlyph("chev","chev")}</button>`
    :`<div class="pi-trow pi-static" data-pi-key="${key}">${inner}</div>`;
}
function piStateHtml(model,withTitle){
  return `<div class="pi-state${model.state.role?` pi-${model.state.role}`:""}" data-pi-key="state">${piGlyph(model.state.glyph,model.state.role)}<span>${esc(model.state.word)}</span>`+
    (withTitle&&model.title?`<span class="pi-state-title">· ${esc(model.title)}</span>`:"")+`</div>`;
}
function piOverviewHtml(model,form){
  const m=model.method;
  return `<div class="pi-verdict-wrap" data-pi-key="verdict">${form==="dock"?"":piStateHtml(model,true)}`+
    (m?`<h2 class="pi-verdict">${piGlyph(m.glyph,m.role)}<span>${esc(m.word)}</span></h2>`:"")+
    (model.reason?`<p class="pi-reason">${esc(model.reason)}</p>`:"")+`</div>`+
    `<div class="pi-topics" data-pi-key="topics">${model.topics.map(piTopicHtml).join("")}</div>`;
}
function piIconButton(action,glyph,label,extra){
  return `<button type="button" class="pi-ibtn" data-pi-action="${action}" data-pi-key="act:${action}" aria-label="${esc(label)}" title="${esc(label)}"${extra||""}>${piGlyph(glyph)}</button>`;
}
// The panel for one page in one form: `dock` (tab row) or `side`/`bottom`
// (a sheet: Overview rows open a topic, the chevron returns to Overview).
function playbackInfoPanelHtml(model,page,form,options={}){
  const current=model.pages.find(item=>item.id===page)||model.pages[0];
  const pin=options.pin===false?"":piIconButton("pin","pin","Keep a stats strip on screen");
  const close=piIconButton("close","close","Close playback info");
  let head;
  if(form==="dock"){
    head=`<div class="pi-hd" data-pi-key="hd"><div class="pi-hd-text"><div class="pi-eyebrow">Playback info</div>`+
      `<div class="pi-name">${esc(model.title)}</div>${piStateHtml(model,false)}</div><div class="pi-acts">${pin}${close}</div></div>`+
      `<div class="pi-tabs" role="tablist" aria-label="Playback info pages" data-pi-key="tabs">${model.tabs.map(id=>
        `<button type="button" role="tab" class="pi-tab" id="${options.idPrefix||"pi"}-tab-${id}" data-pi-key="tab:${id}" data-pi-tab="${id}" aria-selected="${id===current.id}" aria-controls="${options.idPrefix||"pi"}-body" tabindex="${id===current.id?0:-1}">${esc(PI_TAB_LABELS[id]||id)}</button>`).join("")}</div>`;
  }else if(current.id==="overview"){
    head=`<div class="pi-hd pi-hd-sheet" data-pi-key="hd"><h2 class="pi-sheet-title">Playback info</h2><div class="pi-acts">${pin}${close}</div></div>`;
  }else{
    head=`<div class="pi-hd pi-hd-sheet" data-pi-key="hd:${current.id}"><div class="pi-sheet-title">${piIconButton("back","back","Overview")}<h2>${esc(current.label)}</h2></div><div class="pi-acts">${close}</div></div>`;
  }
  let body;
  if(current.id==="overview") body=piOverviewHtml(model,form);
  else{
    body=piGroupsHtml(current.groups);
    if(current.id==="diagnostics"&&options.copy!==false)
      body=`<div class="pi-copy-row" data-pi-key="copy"><button type="button" class="pi-tbtn" data-pi-action="copy" data-pi-key="act:copy">${piGlyph("copy")}<span>${esc(options.copyLabel||"Copy report")}</span></button></div>`+body;
  }
  return `${head}<div class="pi-body" id="${options.idPrefix||"pi"}-body" data-pi-key="body:${current.id}"${form==="dock"?` role="tabpanel" aria-labelledby="${options.idPrefix||"pi"}-tab-${current.id}"`:""} tabindex="-1">${body}</div>`;
}
function playbackInfoStripHtml(model){
  const parts=model.strip.map(item=>`<span class="pi-strip-item${item.optional?" pi-optional":""}" data-pi-key="strip:${item.id}">`+
    (item.glyph?piGlyph(item.glyph,item.role):"")+(item.label?`<span class="pi-strip-label">${esc(item.label)}</span> `:"")+
    (item.strong?`<b>${esc(item.strong)}</b>`:"")+(item.text?esc(item.text):"")+
    (item.range?`<span class="pi-strip-range">· ${esc(item.range)}</span>`:"")+`</span>`).join("");
  return `<div class="pi-strip-items">${parts}</div>`+
    `<button type="button" class="pi-sbtn" data-pi-action="expand" data-pi-key="act:expand" aria-label="Open playback info" title="Open playback info">${piGlyph("expand")}</button>`+
    `<button type="button" class="pi-sbtn" data-pi-action="unpin" data-pi-key="act:unpin" aria-label="Hide stats strip" title="Hide stats strip">${piGlyph("close")}</button>`;
}
// Patch the live tree towards new markup, keeping every node that stays: a
// value that changes while its row has focus updates in place and focus stays.
function piMorphChildren(target,next){
  const have=Array.from(target.childNodes),want=Array.from(next.childNodes);
  want.forEach((node,index)=>{
    const old=have[index];
    if(!old){ target.appendChild(node); return; }
    const same=old.nodeType===node.nodeType&&old.nodeName===node.nodeName&&
      (old.nodeType!==1||old.getAttribute("data-pi-key")===node.getAttribute("data-pi-key"));
    if(!same){ target.replaceChild(node,old); return; }
    if(old.nodeType!==1){ if(old.nodeValue!==node.nodeValue) old.nodeValue=node.nodeValue; return; }
    for(const attr of Array.from(old.attributes)) if(!node.hasAttribute(attr.name)) old.removeAttribute(attr.name);
    for(const attr of Array.from(node.attributes)) if(old.getAttribute(attr.name)!==attr.value) old.setAttribute(attr.name,attr.value);
    piMorphChildren(old,node);
  });
  for(let index=have.length-1;index>=want.length;index--) target.removeChild(have[index]);
}
function piFocusables(root){
  return Array.from(root.querySelectorAll("button:not([disabled]),[tabindex='0']")).filter(node=>!node.closest("[hidden]"));
}
// Tab walks only the tab stops: the tab row is one stop (roving tabindex), so
// the cycle is close, pin, the selected tab, then the page's own controls.
function piTabbables(root){
  return piFocusables(root).filter(node=>node.tabIndex>=0);
}
// Tab and Shift+Tab cycle inside an open panel and never walk out of it.
// A sheet covers the player's controls and is modal, so Tab cycles inside it;
// the docked panel sits beside the picture and Tab walks out of it.
function piCycleTab(root,event){
  if(root.getAttribute("aria-modal")!=="true") return;
  const items=piTabbables(root);
  if(!items.length) return;
  const at=items.indexOf(document.activeElement),step=event.shiftKey?-1:1;
  event.preventDefault();
  items[at<0?(step>0?0:items.length-1):(at+step+items.length)%items.length].focus();
}
// The page is the panel's one scroller, and the header (tabs, back, pin, close)
// sits beside it, not in it. The browser scrolls whatever contains the focused
// control, so from the header it would scroll the page behind the player; the
// panel therefore moves its own page, wherever inside it focus is.
const PI_LINE_STEP=64;
function piScrollRoom(body,down){
  return down?body.scrollHeight-body.clientHeight-body.scrollTop>1:body.scrollTop>0;
}
// Page Up, Page Down, Home and End. False when the key is none of them.
function piPageKey(root,key){
  const body=root.querySelector(".pi-body");
  // A screenful less one line, so the last line read stays in view.
  const screen=body?Math.max(PI_LINE_STEP,body.clientHeight-PI_LINE_STEP):0;
  switch(key){
    case "PageDown": if(body) body.scrollTop+=screen; return true;
    case "PageUp": if(body) body.scrollTop-=screen; return true;
    case "Home": if(body) body.scrollTop=0; return true;
    case "End": if(body) body.scrollTop=body.scrollHeight; return true;
    default: return false;
  }
}
// An arrow inside the panel. Left and Right step through every control, the
// tabs included. Up and Down treat the tab row as one stop, then read the
// page: they take the next control once it is at most a line away, and scroll
// while there is page left before it.
function piMoveFocus(root,direction){
  const active=document.activeElement,forward=direction==="down"||direction==="right",step=forward?1:-1;
  if(direction==="left"||direction==="right"){
    const items=piFocusables(root);
    if(!items.length) return false;
    const at=items.indexOf(active);
    items[at<0?(forward?0:items.length-1):(at+step+items.length)%items.length].focus();
    return true;
  }
  const stops=piTabbables(root),body=root.querySelector(".pi-body");
  if(!stops.length) return false;
  const inPage=node=>!!body&&body.contains(node);
  const lastHeader=stops.reduce((last,node,index)=>inPage(node)?last:index,0);
  let at=stops.indexOf(active);
  // An unselected tab stands for its row; anything else reads from the page.
  if(at<0) at=active&&active.getAttribute("role")==="tab"?stops.findIndex(node=>node.getAttribute("role")==="tab"):lastHeader;
  const view=body?body.getBoundingClientRect():null;
  // How far past the panel's edge a control still is; one the
  // reading has started to pass is not a destination, or focusing it would
  // scroll the page back.
  const beyond=node=>{ const box=node.getBoundingClientRect(); return forward?box.bottom-view.bottom:view.top-box.top; };
  const passed=node=>{ const box=node.getBoundingClientRect(); return forward?box.top<view.top-1:box.bottom>view.bottom+1; };
  let next=at;
  do{ next=(next+step+stops.length)%stops.length; }while(next!==at&&inPage(stops[next])&&passed(stops[next]));
  const target=stops[next];
  const reading=inPage(active)||at===lastHeader||inPage(target);
  if(body&&reading&&piScrollRoom(body,forward)&&!(inPage(target)&&beyond(target)<=PI_LINE_STEP)){
    body.scrollTop+=step*PI_LINE_STEP;
    return true;
  }
  target.focus();
  return true;
}
function playbackInfoMorph(root,html){
  const active=document.activeElement;
  const inside=!!active&&root.contains(active);
  const before=inside?piFocusables(root):[];
  const at=inside?before.indexOf(active):-1,key=inside&&active.getAttribute?active.getAttribute("data-pi-key"):null;
  const next=document.createElement(root.tagName);
  next.innerHTML=html;
  piMorphChildren(root,next);
  // A focused row that disappears hands focus to the nearest remaining one.
  if(inside&&!active.isConnected){
    const after=piFocusables(root);
    const same=key?after.find(node=>node.getAttribute("data-pi-key")===key):null;
    const target=same||after[Math.min(Math.max(at,0),after.length-1)];
    if(target) target.focus({preventScroll:true});
  }
}
// ---- Playback info: the controller ----------------------------------------
// One per surface. The stored setting (design §3 "Stored setting") keeps the
// four values of PLAYER-INPUT-CONTRACT.md §7: Compact pins the strip, Overview
// opens Overview, Details the last topic visited, Diagnostics Diagnostics.
const PI_MODES=Object.freeze(["mini","standard","details","debug"]);
const PI_TOPICS=Object.freeze(["picture","audio","health","live"]);
const PI_DOCK_WIDTH=456,PI_DOCK_MIN_PLAYER=900;
function playbackInfoStoredMode(){
  try{ const value=localStorage.getItem("plurx_stats_mode"); return PI_MODES.includes(value)?value:"standard"; }
  catch(e){ return "standard"; }
}
function playbackInfoStoredTopic(){
  try{ const value=localStorage.getItem("plurx_stats_topic"); return PI_TOPICS.includes(value)?value:null; }
  catch(e){ return null; }
}
function playbackInfoOpeningPage(mode,topic,tabs){
  if(mode==="debug") return "diagnostics";
  if(mode==="details"&&topic&&tabs.includes(topic)) return topic;
  return "overview";
}
function playbackInfoModeFor(page){
  return page==="overview"?"standard":page==="diagnostics"?"debug":"details";
}
function playbackInfoRemember(mode,topic){
  try{
    if(mode) localStorage.setItem("plurx_stats_mode",mode);
    if(topic) localStorage.setItem("plurx_stats_topic",topic);
  }catch(e){}
}
// The dock rule is a measurement of the player, not of the viewport: at least
// 900 px of player must remain beside the 456 px panel (design §3).
function playbackInfoForm(containerWidth,boxWidth,boxHeight){
  if(containerWidth-PI_DOCK_WIDTH>=PI_DOCK_MIN_PLAYER) return "dock";
  return boxWidth>boxHeight?"side":"bottom";
}
function createPlaybackInfoView(options){
  const view={open:false,pinned:false,page:"overview",form:"dock",model:null,timer:null,copied:false,
    copyTimer:null,returnFocus:null,...options};
  return view;
}
function playbackInfoRefresh(view){
  const readings=view.readings();
  if(!readings){
    if(view.open||view.pinned) playbackInfoClose(view,{restore:view.open,unpin:true});
    const strip=view.strip&&view.strip(); if(strip) strip.hidden=true;
    return;
  }
  const model=playbackInfoModel(readings);
  view.model=model;
  if(view.open){
    if(!model.tabs.includes(view.page)) view.page="overview";
    const panel=view.panel();
    if(panel){
      playbackInfoLayout(view);
      playbackInfoMorph(panel,playbackInfoPanelHtml(model,view.page,view.form,
        {idPrefix:view.idPrefix,pin:view.strip!=null,
          copyLabel:view.copied==="failed"?"Couldn't copy: the browser refused":view.copied?"Copied":"Copy report"}));
    }
  }
  const strip=view.strip&&view.strip();
  if(strip){
    strip.hidden=!view.pinned||view.open;
    if(view.pinned&&!view.open) playbackInfoMorph(strip,playbackInfoStripHtml(model));
  }
}
function playbackInfoLayout(view){
  const panel=view.panel(),container=view.container();
  if(!panel) return;
  // The sheets sit inside the same box, so its shape picks side or bottom.
  const rect=container?container.getBoundingClientRect():null;
  const width=rect?rect.width:window.innerWidth,height=rect?rect.height:window.innerHeight;
  const form=view.dockable&&!view.dockable()?(window.innerWidth>window.innerHeight?"side":"bottom"):playbackInfoForm(width,width,height);
  if(form!==view.form||!panel.classList.contains(`pi-${form}`)){
    view.form=form;
    panel.classList.remove("pi-dock","pi-side","pi-bottom");
    panel.classList.add(`pi-${form}`);
  }
  panel.setAttribute("aria-modal",form==="dock"?"false":"true");
  // Docking refits the picture's box and nothing else: the player element,
  // its measured size and the stream stay as they are.
  if(container) container.classList.toggle("pi-docked",view.open&&form==="dock");
}
// Geometry moved (a scroll, a resize): refit the form and rebuild only when
// the form itself changed, since the tab row belongs to the docked form.
function playbackInfoReposition(view){
  if(!view.open) return;
  const before=view.form;
  playbackInfoLayout(view);
  if(view.form!==before) playbackInfoRefresh(view);
}
function playbackInfoTick(view){
  clearInterval(view.timer); view.timer=null;
  if(view.open||view.pinned) view.timer=setInterval(()=>playbackInfoRefresh(view),1000);
}
function playbackInfoOpen(view,page){
  const panel=view.panel(); if(!panel) return;
  view.returnFocus=view.opener();
  view.open=true;
  const readings=view.readings();
  view.model=readings?playbackInfoModel(readings):null;
  const tabs=view.model?view.model.tabs:["overview"];
  view.page=page&&tabs.includes(page)?page:view.persist
    ?playbackInfoOpeningPage(playbackInfoStoredMode(),playbackInfoStoredTopic(),tabs):"overview";
  panel.classList.add("on");
  panel.setAttribute("aria-hidden","false");
  view.onOpenChange&&view.onOpenChange(true);
  playbackInfoRefresh(view);
  playbackInfoTick(view);
  playbackInfoFocusPage(view,true);
}
function playbackInfoClose(view,{restore=true,unpin=false}={}){
  const panel=view.panel();
  const wasOpen=view.open;
  view.open=false;
  if(unpin) view.pinned=false;
  if(panel){ panel.classList.remove("on"); panel.setAttribute("aria-hidden","true"); }
  const container=view.container(); if(container) container.classList.remove("pi-docked");
  if(wasOpen) view.onOpenChange&&view.onOpenChange(false);
  playbackInfoRefresh(view);
  playbackInfoTick(view);
  // Back, Escape and Close return focus to the Info control (design §3).
  if(wasOpen&&restore){
    const target=view.opener()||view.returnFocus;
    if(target&&target.isConnected&&target.focus) target.focus({preventScroll:true});
  }
  view.returnFocus=null;
}
function playbackInfoGo(view,page,group){
  if(!view.model||!view.model.tabs.includes(page)) return;
  view.page=page;
  // While the strip is pinned the stored mode stays "mini": browsing the
  // panel remembers the topic, not a mode the pin contradicts.
  if(view.persist) playbackInfoRemember(view.pinned?null:playbackInfoModeFor(page),PI_TOPICS.includes(page)?page:null);
  playbackInfoRefresh(view);
  const panel=view.panel(),body=panel&&panel.querySelector(".pi-body");
  if(body) body.scrollTop=0;
  if(group&&body){
    const section=body.querySelector(`[data-pi-group="${CSS.escape(group)}"]`);
    if(section) section.scrollIntoView({block:"start"});
  }
  playbackInfoFocusPage(view,false);
}
// Focus lands on the selected tab when docked, on the first control of the
// page in a sheet; a topic left by its chevron hands focus back to its row.
function playbackInfoFocusPage(view,opening,fromTopic){
  const panel=view.panel(); if(!panel) return;
  let target=null;
  if(view.form==="dock") target=panel.querySelector(`[data-pi-tab="${view.page}"]`);
  else if(fromTopic) target=panel.querySelector(`[data-pi-open="${fromTopic}"]`);
  else target=panel.querySelector(view.page==="overview"?".pi-trow[data-pi-open]":"[data-pi-action='back']");
  if(!target&&opening) target=panel.querySelector("[data-pi-action='close']");
  if(target) target.focus({preventScroll:true});
}
function playbackInfoPin(view){
  view.pinned=true;
  if(view.persist) playbackInfoRemember("mini");
  playbackInfoClose(view,{restore:true});
  playbackInfoRefresh(view);
  playbackInfoTick(view);
}
function playbackInfoUnpin(view){
  view.pinned=false;
  if(view.persist) playbackInfoRemember("standard");
  playbackInfoRefresh(view);
  playbackInfoTick(view);
  const opener=view.opener(); if(opener&&opener.focus) opener.focus({preventScroll:true});
}
function playbackInfoExpand(view){
  view.pinned=false;
  playbackInfoOpen(view,"overview");
  if(view.persist) playbackInfoRemember("standard");
}
async function playbackInfoCopy(view){
  if(!view.model) return;
  // The clipboard exists only on a secure origin; a refusal is said, not hidden.
  try{
    if(!navigator.clipboard||typeof navigator.clipboard.writeText!=="function") throw new Error("no clipboard");
    await navigator.clipboard.writeText(playbackInfoReport(view.model)); view.copied=true;
  }
  catch(e){ view.copied="failed"; }
  playbackInfoRefresh(view);
  clearTimeout(view.copyTimer);
  view.copyTimer=setTimeout(()=>{ view.copied=false; playbackInfoRefresh(view); },view.copied==="failed"?4000:2000);
}
// One delegated listener per element: tabs, topic rows and header actions.
function playbackInfoWire(view,panel,strip){
  panel.addEventListener("click",event=>{
    const target=event.target instanceof Element?event.target.closest("[data-pi-tab],[data-pi-open],[data-pi-action]"):null;
    if(!target||!panel.contains(target)) return;
    event.stopPropagation();
    if(target.dataset.piTab) playbackInfoGo(view,target.dataset.piTab);
    else if(target.dataset.piOpen) playbackInfoGo(view,target.dataset.piOpen,target.dataset.piGroupTarget||null);
    else switch(target.dataset.piAction){
      case "close": playbackInfoClose(view); break;
      case "pin": playbackInfoPin(view); break;
      case "back": { const from=view.page; playbackInfoGo(view,"overview"); playbackInfoFocusPage(view,false,from); break; }
      case "copy": void playbackInfoCopy(view); break;
    }
  });
  if(strip) strip.addEventListener("click",event=>{
    const target=event.target instanceof Element?event.target.closest("[data-pi-action]"):null;
    if(!target) return;
    event.stopPropagation();
    if(target.dataset.piAction==="expand") playbackInfoExpand(view);
    else if(target.dataset.piAction==="unpin") playbackInfoUnpin(view);
  });
}
// Status already passes the owner's publication fence. Bind it again to the
// attached client session so a prepared or retired sample cannot fill this UI.
function statsStreamFormat(p){
  const h=p&&p.health,f=h&&h.stream_format;
  if(!p||!p.sessionId||h?.id!==p.sessionId||!f||typeof f!=="object"||Array.isArray(f))return null;
  const text=value=>typeof value==="string"&&value.length>0&&value.length<=256?value:null;
  const action=f.video_action==="copy"||f.video_action==="encode"?f.video_action:null;
  const basis=f.dimensions_basis;
  const dimensions=!!action&&(basis==="recipe"||basis==="sample"||(basis==="source_copy"&&action==="copy"));
  const dimension=value=>Number.isSafeInteger(value)&&value>0&&value<=65535?value:null;
  const width=dimensions?dimension(f.width):null,height=dimensions?dimension(f.height):null;
  const provenance=basis==="recipe"?(text(f.rendition_id)?"Frozen rendition plan":"Planned output"):
    basis==="sample"?"Attached stream sample":basis==="source_copy"?"Unchanged video selection":null;
  const rawCodec=text(f.video_codec);
  const codec=rawCodec&&(/^(h264|hevc|av1|vp9|vp8|mpeg2video|mpeg4)$/i.test(rawCodec)||
    /^(avc[13]|hvc1|hev1|dvh1|dvhe|av01|vp09)\.[a-z0-9.]{1,64}$/i.test(rawCodec))?rawCodec.toUpperCase():null;
  const ratio=f.sample_aspect_ratio;
  const sar=ratio&&Number.isSafeInteger(ratio.numerator)&&ratio.numerator>0&&
    Number.isSafeInteger(ratio.denominator)&&ratio.denominator>0?`${ratio.numerator}:${ratio.denominator}`:null;
  const dynamicRange=["sdr","hdr10","hdr10plus","hlg","dolby_vision"].includes(f.dynamic_range)?f.dynamic_range:null;
  return {action,width,height,codec,encoder:text(f.encoder),pipeline_label:text(f.pipeline_label),
    dynamic_range:dynamicRange,provenance,
    sar:dimensions?sar:null};
}
function statsToneMapPeak(health){
  if(!health||!Number.isFinite(Number(health.tone_map_peak_nits))||!health.tone_map_peak_source)return null;
  const nits=Math.round(Number(health.tone_map_peak_nits));
  if(nits<=0)return null;
  const source=String(health.tone_map_peak_source).toLowerCase();
  const provenance=source==="cll"?"source MaxCLL":source==="mdcv"?"source mastering metadata":source==="default"?"policy default":null;
  return provenance?`Tone-map peak ${nits.toLocaleString("en-US")} nits · ${provenance}`:null;
}
function clockFromSec(s){ s=Math.max(0,Math.round(s)); const h=Math.floor(s/3600),m=Math.floor(s%3600/60),ss=s%60;
  return (h?h+":":"")+String(m).padStart(h?2:1,"0")+":"+String(ss).padStart(2,"0"); }
function hdrLabel(h){ return ({hdr10:"HDR10",hlg:"HLG",dolby_vision:"Dolby Vision"})[h]||(h?h.toUpperCase():""); }
function playbackModeDetail(player){
  if(player&&player.vod) return "VOD HLS · fixed, seekable timeline";
  if(player&&player.sessionId) return "Live HLS · growing recovery timeline";
  return "Progressive file · byte-range delivery";
}
function statsCount(value){
  return String(Math.max(0,Math.trunc(Number(value)||0))).replace(/\B(?=(\d{3})+(?!\d))/g," ");
}
function statsResourceService(service,healthAgeMs){
  if(!service||typeof service!=="object") return "Work unavailable · speed unavailable";
  const phase=({preparing:"preparing",producing:"producing",input_paced:"input paced",
    buffer_paced:"buffer paced",client_backpressured:"client backpressured",
    source_backpressured:"source backpressured",paused:"paused",retrying:"retrying",retiring:"retiring"})[service.phase]||"unavailable";
  const metric=service.units_per_second;
  // A speed is shown only from a report the panel still calls current: the
  // same 5 s age as PLAYBACK_WAIT_HEALTH_MAX_AGE_MS, kept here because the
  // stats harness loads this function on its own.
  const fresh=Number.isSafeInteger(service.interval_ms)&&service.interval_ms>0&&service.interval_ms<=15000&&
    Number.isFinite(healthAgeMs)&&healthAgeMs>=0&&healthAgeMs<=5000;
  let speed="unavailable";
  if(service.phase==="producing"&&service.unit==="media_milliseconds"&&metric&&metric.state==="known"&&
      Number.isSafeInteger(metric.value)&&metric.value>=0&&fresh){
    speed=`${(metric.value/1000).toFixed(2)}×`;
  }else if(metric&&metric.state==="unknown"&&typeof metric.value==="string"&&/^[a-z_]+$/.test(metric.value)){
    speed=`unavailable (${metric.value})`;
  }else if(!fresh){
    speed="unavailable (stale)";
  }
  return `Work ${phase} · speed ${speed}`;
}
function statsServerReady(health){
  if(!health||health.server_ready_state==null) return null;
  const state=String(health.server_ready_state).toLowerCase();
  if(state==="missing") return "0.0 s";
  if(state==="ready"&&Number.isFinite(Number(health.server_ready_seconds)))
    return `${Math.max(0,Number(health.server_ready_seconds)).toFixed(1)} s`;
  return null;
}
function statsHttpWait(health){
  if(!health||health.http_wait_count==null) return null;
  const count=Math.max(0,Math.trunc(Number(health.http_wait_count)||0));
  const note=count>0?[
    health.http_wait_oldest_ms==null?null:`oldest ${Math.max(0,Math.round(health.http_wait_oldest_ms))} ms`,
    health.http_wait_segment==null?null:`segment ${health.http_wait_segment}`
  ].filter(Boolean).join(" · ")||null:null;
  return {value:`${count} active`,note};
}
function playbackWaitCopy(runwaySeconds,httpWaitCount){
  const runway=Number.isFinite(Number(runwaySeconds))?Math.max(0,Number(runwaySeconds)):0;
  const waits=httpWaitCount==null?null:Math.max(0,Math.trunc(Number(httpWaitCount)||0));
  const waitText=waits==null?"server wait state unavailable":waits===0?"no server HTTP waits":
    `${waits} server HTTP ${waits===1?"wait":"waits"}`;
  return {title:"Buffering…",detail:`${runway.toFixed(1)} s client loaded · ${waitText}`};
}
// The wait sentence as it is NOW. The raise can only say what was true the
// instant the wait began — which is always "0.0 s client loaded", and on a
// cold open "server wait state unavailable" too — so the sampling tick hands
// the render a fresh one twice a second. Null when this player does not own
// the attached element: a predecessor's runway is not this wait's runway.
//
// The server count is only a reading while it is fresh: health is polled every
// two seconds while the Playback info panel is open or a media wait is live,
// and a sample older than PLAYBACK_WAIT_HEALTH_MAX_AGE_MS says "unavailable"
// rather than repeating a count from before the wait began.
const PLAYBACK_WAIT_HEALTH_MAX_AGE_MS=5000;
function playbackWaitLiveDetail(v,p,now){
  if(!v||!p||PLAYER!==p||!playbackOwnsAttachedMedia(p)) return null;
  let runway=0;
  try{ runway=bufferRunway(v); }catch(e){}
  const at=now==null?performance.now():now;
  const fresh=p.health&&p.healthObservedAt!=null&&at-p.healthObservedAt<=PLAYBACK_WAIT_HEALTH_MAX_AGE_MS;
  return playbackWaitCopy(runway,fresh?p.health.http_wait_count:null).detail;
}
// Is a media wait on screen? The health poll runs for it as well as for the
// panel, so the wait's server count is a current one.
function playbackWaitSurfaceLive(){
  const surface=PLAYBACK_SURFACE.surface;
  return !!(surface&&surface.source==="media_waiting");
}
// The half-second sampling tick: resample the wait sentence, then run the
// presenter step that paints it.
function playbackSamplingTick(v,p){
  if(typeof sampleFrameDropRecorder==="function")sampleFrameDropRecorder(v,p);
  if(typeof sampleFrameDropFinding==="function")sampleFrameDropFinding(v,p);
  renderPlaybackSurface.waitDetail=playbackWaitLiveDetail(v,p);
  playbackProgressTick(v,p);
  updatePlaybackQualityChrome(v,p);
  updatePlayerMediaSession(v,p);
}
// The browser exposes a maximum, not the format playing at the receiver.
function statsDeviceAudio(){
  const channels=typeof browserOutputChannelsCached==="function"?Math.floor(Number(browserOutputChannelsCached())):NaN;
  return Number.isFinite(channels)&&channels>0?`Up to ${channels} ${channels===1?"channel":"channels"}`:null;
}
function statsRefitCurves(player){
  const report=player?.sessionId&&player.health?.id===player.sessionId?player.health.dolby_vision_refit:null;
  if(!report||typeof report!=="object"||Array.isArray(report)) return null;
  if(report.state==="fitted"){
    const gain=report.gain;
    return typeof gain==="number"&&Number.isFinite(gain)&&gain>=0&&gain<=1
      ?`fitted, −${Math.round(gain*1000)/10}%`:"fitted";
  }
  return report.state==="identity"?`identity (${report.reason||"no fitted mapping in this generation"})`:null;
}
function playbackStatsTelemetry(){
  const p=/** @type {Player} */(PLAYER||{}),v=playbackOwnsAttachedMedia(PLAYER)?document.getElementById("video"):null,s=p.source||{},h=p.health||null;
  const audio=p.audio&&p.audio[p.curAudio];
  const stream=statsStreamFormat(p);
  const encoder=stream?.encoder||(h&&h.encoder)||p.encoder||null;
  const total=pbTotalSec(),position=pbShownSec();
  const range=playerRangeBadge(s);
  const enhancement=typeof playerEnhancementRow==="function"?playerEnhancementRow(p):null;
  const dvRows=typeof playerDvRows==="function"?playerDvRows(p):{metadata:null,target:null};
  const hdr10plusRow=typeof playerHdr10PlusRow==="function"?playerHdr10PlusRow(p):null;
  const switchLedger=preparedSwitchLedger(PLAYER);
  const sourceVideo=[s.video_codec&&String(s.video_codec).toUpperCase(),s.video_profile,
    s.bit_depth?`${s.bit_depth}-bit`:null,s.hdr_format||(s.hdr?hdrLabel(s.hdr):null)].filter(Boolean).join(" · ")||null;
  const sourceAudio=audio?[audio.codec&&String(audio.codec).toUpperCase(),
    audio.channels?fmtChannels(audio.channels):null,
    audio.language?(langName(audio.language)||audio.language):null,objectAudioName(audio.object_audio),
    p.audio&&p.audio.length>1?`+${p.audio.length-1} tracks`:null].filter(Boolean).join(" · "):null;
  let clientLoadedSeconds=null;
  if(v) try{ clientLoadedSeconds=bufferRunway(v); }catch(e){}
  let frames=null,frameRate=p._fpsVal==null?null:p._fpsVal;
  try{
    const quality=v&&v.getVideoPlaybackQuality&&v.getVideoPlaybackQuality();
    if(quality){
      frames=`${statsCount(quality.droppedVideoFrames)} / ${statsCount(quality.totalVideoFrames)} frames`;
      const now=performance.now(),previous=p._statsFrames;
      if(v&&!v.paused&&!v.seeking&&previous&&now-previous.at>=950){
        const measured=(quality.totalVideoFrames-previous.total)/((now-previous.at)/1000);
        p._fpsVal=frameRate=frameRate==null?measured:frameRate*0.5+measured*0.5;
      }
      if(!previous||now-previous.at>=950) p._statsFrames={total:quality.totalVideoFrames,at:now};
    }
  }catch(e){}
  const subtitle=p.curSub>=0
    ?subLabelFor((p.subs||[]).find(track=>track.index===p.curSub),p.curSub):"Off";
  const subtitleDelivery=p.burnedSub!=null?"Burned into the picture by the server":p.curSub>=0?"Drawn by this browser":null;
  const stalls=p.stalls||0,stallKinds=p.stallsByKind||{};
  const stallParts=[stallKinds.supply?`${stallKinds.supply} supply`:null,
    stallKinds.decode?`${stallKinds.decode} decode`:null,
    stallKinds.presentation?`${stallKinds.presentation} presentation`:null].filter(Boolean);
  // Read off the presenter, not off a DOM class: the class is the projection,
  // and the model is what it is a projection OF.
  const surface=PLAYBACK_SURFACE.surface;
  const surfaceHistory=playbackSurfaceHistoryText();
  const playbackState=!v?null:PlaybackPolicy.surfaceEntersFailedRouting(surface)?"Failed":
    v.ended?"Ended":v.paused?"Paused":v.readyState<3?"Buffering":"Playing";
  const stale=h&&!h.final&&(h.delivered_idle_ms||0)>8000;
  const speed=h&&h.recent_speed!=null?h.recent_speed:h&&h.speed!=null?h.speed:null;
  // An ordinary transcode's status has no ffmpeg speed. It has media produced
  // over wall time across one uninterrupted run of completed fragments (its
  // newest 15 s at most, 2 s at least), in thousandths: 1000 is 1.00×. The
  // server withholds a sample older than 15 s; a sample this page is still
  // holding ages out on the same bound. A completed producer keeps its last
  // sample, labelled final, for the rest of the session (design §2.7).
  const activeSpeed=h&&h.active_encode_milli_realtime!=null&&
    (h.active_encode_age_ms||0)+(p.healthObservedAt==null?0:performance.now()-p.healthObservedAt)<=15000
    ?h.active_encode_milli_realtime/1000:null;
  let encodeSpeed=activeSpeed!=null?`${activeSpeed.toFixed(2)}×`:
    speed==null?null:`${speed.toFixed(2)}×${h.recent_speed==null?" (avg)":""}`;
  if(encodeSpeed) p._lastEncodeSpeed={value:encodeSpeed,session:p.sessionId,stream:p.streamId,attachment:p.mediaAttachment};
  const lastSpeed=p._lastEncodeSpeed;
  if(h&&(h.final||h.producer_state==="complete"||h.producer_state==="vod")&&lastSpeed&&lastSpeed.session===p.sessionId
    &&lastSpeed.stream===p.streamId&&lastSpeed.attachment===p.mediaAttachment) encodeSpeed=`${lastSpeed.value} · final`;
  let serverAheadNote=null;
  if(h&&h.suspended){
    const release=h.hold_reason==="time"&&h.resume_below_seconds!=null?`time release ≤${h.resume_below_seconds} s`:
      (h.resume_below_bytes!=null?`${h.hold_reason||"buffer"} release ≤${fmtBytes(h.resume_below_bytes)}`:null);
    serverAheadNote=[release,h.suspend_count?`${h.suspend_count} suspends`:null].filter(Boolean).join(" · ")||null;
  }
  const level=p.hls&&p.hls.levels&&p.hls.levels[p.hls.currentLevel];
  const controlStatus=p.controlReporter&&p.controlReporter.status&&p.controlReporter.status();
  const controlHealth=h||{};
  const leaseMode=PlaybackPolicy.controlLeaseMode(controlHealth.lease_mode,p.vod,controlStatus&&controlStatus.accepted_sequence);
  const lease=PlaybackPolicy.controlLeasePresentation(leaseMode);
  const control=controlStatus?(controlStatus.accepted_sequence
    ?`${lease.ownership} · accepted #${controlStatus.accepted_sequence}`:`${lease.ownership} · connecting`):null;
  const controlNote=controlStatus?
    `${(controlStatus.next_exchange_ms/1000).toFixed(1)} s cadence · ${Math.round(controlStatus.lease_timeout_ms/1000)} s ${lease.label} lease`+
      (p.controlLastError?` · ${p.controlLastError.message}`:""):null;
  const httpWait=statsHttpWait(h);
  const presentationAge=p.presentationAdvancedAt==null?null:
    Math.max(0,Math.round(performance.now()-p.presentationAdvancedAt));
  // The stream track the player chose: the HLS rendition's own name, or the
  // decision's selected track for a single-file stream.
  const rendition=p.selectedAudioRendition&&p.hls&&Array.isArray(p.hls.audioTracks)
    ?p.hls.audioTracks.find(track=>track&&track.attrs&&track.attrs["STABLE-RENDITION-ID"]===p.selectedAudioRendition):null;
  const selectedTrack=rendition&&rendition.name?String(rendition.name):audio?audioLabelMenu(audio,p.curAudio):null;
  return {
    playback_mode:playbackModeDetail(p),position:`${clockFromSec(position)} / ${total>0?clockFromSec(total):"—"}`+
      (v&&v.playbackRate&&v.playbackRate!==1?` · ${v.playbackRate}×`:""),
    reason:p.reasons&&p.reasons.length?p.reasons.join(" · "):null,
    build:buildLabel(),transport:p.hls?(p.method==="transcode"?"Segmented MPEG-TS · MediaSource":"Segmented fMP4 · MediaSource"):
      (p.copyHls||p.sessionId)?"Segmented HLS":"Progressive file · range requests",
    file_id:p.fileId==null?null:String(p.fileId),session:p.sessionId||p.streamId||null,
    switched:p.rescuedNote||((p.abr&&p.abr.switches)||[]).map(item=>`${item.from} → ${item.to} · ${item.reason}`).join(" · ")||null,
    source_video:sourceVideo,source_resolution:s.width&&s.height?`${s.width}×${s.height}`:null,
    source_bitrate:s.bitrate?fmtMbps(s.bitrate):null,container:s.container?String(s.container).toUpperCase():null,
    source_audio:sourceAudio,
    av_offset:`${p.aoffset||0} ms`,av_offset_note:p.declared&&p.declared!==(p.aoffset||0)?`container ${p.declared>0?"+":""}${p.declared} ms`:null,
    decode_resolution:v&&v.videoWidth>0&&v.videoHeight>0?`${v.videoWidth}×${v.videoHeight}`:null,
    stream_pixel_aspect:stream?.sar||null,stream_pixel_aspect_note:stream?.sar?stream.provenance:null,
    dynamic_range:range?range.panel:null,
    dynamic_range_note:statsToneMapPeak(h?.id===p.sessionId?h:null),
    enhancement:enhancement?enhancement.value:null,enhancement_note:enhancement?enhancement.note:null,
    dv_metadata:dvRows.metadata?.value??null,dv_metadata_note:dvRows.metadata?.note??null,
    display_target:dvRows.target?.value??null,display_target_note:dvRows.target?.note??null,
    hdr10plus_metadata:hdr10plusRow?.value??null,hdr10plus_metadata_note:hdr10plusRow?.note??null,
    dv_refit:statsRefitCurves(p),
    device_audio:statsDeviceAudio(),device_audio_note:"The browser does not report the route",
    decode_audio:selectedTrack,
    frames,frame_rate:frameRate==null?null:`${frameRate.toFixed(2)} fps`,player_state:playbackState,
    // No prediction is no reading (Data availability), not an Unknown row.
    decoder:currentDecodePrediction(p)?decodePredictionLabel(p):null,
    stalls:v?String(stalls):null,stalls_note:stallParts.length?stallParts.join(" · "):null,
    subtitles:subtitle,subtitles_note:subtitleDelivery,
    server_ready:statsServerReady(h),
    ready_anchor:h&&h.server_ready_anchor_ms!=null?`${Math.round(h.server_ready_anchor_ms)} ms`:null,
    ready_end:h&&h.server_ready_end_ms!=null?`${Math.round(h.server_ready_end_ms)} ms`:null,
    later_ready:h&&h.server_next_ready_start_ms!=null&&h.server_next_ready_end_ms!=null?
      `${Math.round(h.server_next_ready_start_ms)}–${Math.round(h.server_next_ready_end_ms)} ms`:null,
    http_wait:httpWait&&httpWait.value,http_wait_note:httpWait&&httpWait.note,
    client_loaded:clientLoadedSeconds==null?null:`${Math.max(0,clientLoadedSeconds).toFixed(1)} s`,
    client_loaded_note:"Media ahead of the playhead",
    presentation_age:presentationAge==null?null:`${presentationAge} ms`,
    delivery_rate:h&&h.delivered_bps!=null?`${fmtMbps(h.delivered_bps)||"0 kb/s"}${stale?" · idle":""}`:null,
    observed_rate:p.hls&&p.hls.bandwidthEstimate?fmtMbps(p.hls.bandwidthEstimate):null,observed_rate_note:"Player estimate",
    stream_rate:level&&level.bitrate?fmtMbps(level.bitrate):null,
    delivered:h&&h.delivered_bytes!=null?(fmtBytes(h.delivered_bytes)||"0 B"):null,
    delivery_idle:h&&h.delivered_idle_ms!=null?`${Math.round(h.delivered_idle_ms)} ms`:null,
    status_age:h&&p.healthObservedAt!=null?`${Math.max(0,Math.round(performance.now()-p.healthObservedAt))} ms`:null,
    started_in:p.ttffMs!=null?`${(p.ttffMs/1000).toFixed(1)} s`:null,
    encoder,encoder_note:stream?.pipeline_label?`Renderer: ${stream.pipeline_label} · ${stream.provenance||"Attached recipe"}`:null,
    encode_speed:encodeSpeed,encode_speed_note:encodeSpeed?"Recent, times real time":null,
    production_actual:h&&h.production_ahead_seconds!=null?`${Math.max(0,h.production_ahead_seconds).toFixed(1)} s`:null,
    production_target:h&&h.production_target_seconds!=null?`${Math.max(0,h.production_target_seconds).toFixed(1)} s`:null,
    producer_state:h&&Object.prototype.hasOwnProperty.call(h,"resource_service")?
      [h.producer_state?String(h.producer_state):null,
        statsResourceService(h.resource_service,p.healthObservedAt==null?null:Math.max(0,Math.round(performance.now()-p.healthObservedAt)))].filter(Boolean).join(" · "):
      h&&h.producer_state?String(h.producer_state):null,
    fetch_reserve:h&&h.ahead_seconds!=null?`${Math.max(0,h.ahead_seconds).toFixed(1)} s`:null,
    fetch_reserve_note:serverAheadNote,ahead_bytes:h&&h.ahead_bytes!=null?(fmtBytes(h.ahead_bytes)||"0 B"):null,
    produced:h&&h.out_time_ms!=null?clockFromSec(h.out_time_ms/1000):null,
    pacing:h&&h.readrate!=null?`${Number(h.readrate).toFixed(2)}×`:null,
    suspend_count:h&&h.suspend_count!=null?String(h.suspend_count):null,
    demand_window:h&&h.production_policy==="explicit_demand"?
      `${h.production_ahead_seconds==null?"waiting for publication":`${h.production_ahead_seconds} s produced ahead`}`+
        (h.production_target_seconds==null?"":` · target ${h.production_target_seconds} s`):null,
    request_idle:h&&h.idle_seconds!=null?`${Number(h.idle_seconds).toFixed(1)} s`:null,
    last_request:h&&h.last_request||null,playlist:h&&h.playlist_shape||null,
    published_end:h&&h.published_end_ms!=null?`${Math.round(h.published_end_ms)} ms`:null,
    fetched_end:h&&h.fetched_end_ms!=null?`${Math.round(h.fetched_end_ms)} ms`:null,
    control,control_note:controlNote,
    // SURFACE (contract §5): what is drawn over the picture, why, about which
    // generation, and the last sixteen — so "what was that overlay" has an
    // answer from inside the product rather than from a log file on a headless
    // box. The group appears only after a surface event (design §2.6).
    surface_kind:surface&&surface.kind&&surface.kind!=="none"?surface.kind:surfaceHistory?"none":null,
    surface_class:(surface&&surface.class)||null,
    surface_source:(surface&&surface.source)||null,
    surface_ids:surface&&surface.class
      ?`${surface.attached==null?"—":surface.attached} / ${surface.intent==null?"no intent":surface.intent}`:null,
    surface_history:surfaceHistory,
    // PREPARED SWITCH (M3): what the last prepared commit in this player
    // measured. Observations, never verdicts.
    switch_frames:switchLedger.frames,
    switch_audio:switchLedger.audio,
    switch_visible_in:switchLedger.visible
  };
}
// ---- the player's readings ----
// A server sample older than three polls is stale and drawn with its age.
const PI_STALE_MS=6000;
const PI_SERVER_FIELDS=Object.freeze(["status","server_ready","encode_speed","producer_state","production_actual",
  "production_target","fetch_reserve","ahead_bytes","produced","pacing","suspend_count","demand_window","request_idle",
  "last_request","playlist","published_end","fetched_end","ready_anchor","ready_end","later_ready","http_wait",
  "delivery_rate","delivered","delivery_idle"]);
// The session kind (design §2): the method as the server is carrying it out
// now, which a burn-in or a forced rung can change after the decision.
function playbackInfoPlayerKind(p,sent,stream){
  if(!p.sessionId&&!p.streamId&&p.method==="direct_play") return "D";
  const action=sent&&sent.video?sent.video.action:stream?stream.action:null;
  if(action==="copy") return "R";
  if(!action&&p.method==="remux") return "R";
  // Decided once per session from its first sample: a transcode that
  // finishes while it plays stays a transcode (design §2.7).
  if(p.vod&&p.sessionId&&p.cachedTranscodeSessions?.get(p.sessionId)) return "C";
  return "T";
}
// The server's job state in the suite's words, the hold folded in (§5).
function playbackInfoServerJob(p,h){
  if(!h) return null;
  // The rolling producer reports completion and failure too. A finished
  // job can keep serving the remaining movie while the player is running.
  switch(h.producer_state){
    case "failed": return playbackInfoJob("failed");
    case "complete": case "vod": return playbackInfoJob("completed");
    case "waiting": return playbackInfoJob("queued");
  }
  if(h.final) return playbackInfoJob("completed");
  if(h.suspended||h.producer_state==="held"){
    const reason=({ahead:"holding ahead of playback",working_set:"working set full",
      no_room:"no room on the server"})[h.producer_hold];
    return playbackInfoJob("paused",reason||(h.hold_reason==="time"?"holding a time window":h.hold_reason?`holding · ${h.hold_reason}`:null));
  }
  if(h.producer_state!=="running"&&h.producer_state!=="producing") return null;
  if(!p.vod&&h.delivered_idle_ms!=null&&h.delivered_idle_ms>20000) return playbackInfoJob("stalled");
  return playbackInfoJob("running");
}
function playbackInfoPlayerReason(p,kind,state,elapsed,h){
  if(state==="starting"){
    // After ten seconds the wait names what it is waiting for, when known.
    if(elapsed>=10&&h){
      if(String(h.server_ready_state||"").toLowerCase()==="missing") return "Waiting for the server's first segment.";
      if(h.http_wait_count>0) return "Waiting for the server to answer a media request.";
    }
    return "Waiting for the first video frame.";
  }
  const reasons=(p.reasons||[]).map(reason=>String(reason).trim().replace(/\.$/,"")).filter(Boolean);
  if(kind==="D") return "This browser plays the file as stored.";
  if(kind==="R") return reasons.length?`Repackaged on the server: ${reasons.join("; ")}.`
    :"Repackaged on the server for this browser; the picture is not re-encoded.";
  if(kind==="C") return reasons.length?`Playing a conversion the server finished earlier: ${reasons.join("; ")}.`
    :"Playing a conversion the server finished earlier.";
  return reasons.length?`Converted on the server: ${reasons.join("; ")}.`:"Converted on the server for this browser.";
}
// A failed poll says nothing about whether the producer has finished.
// Keep the previous sample and age it immediately, even within one poll.
function playbackInfoHealthAges(p,values,notices){
  const failed=p.healthPollFailed?.();
  if(failed) notices.push({label:"Server status",reason:"The last request failed"});
  const ages={},h=p.health;
  if(!h||h.final||h.producer_state==="complete"||h.producer_state==="vod"||p.healthObservedAt==null) return ages;
  const age=Math.max(0,performance.now()-p.healthObservedAt);
  if(failed||age>PI_STALE_MS) for(const id of PI_SERVER_FIELDS) if(values[id]!=null) ages[id]=`${Math.round(age/1000)} s ago`;
  return ages;
}
// Started is a fact about the attached picture, not about the start-time
// metric: a seek before the first frame leaves ttffMs unset for good. A
// decoded frame (HAVE_CURRENT_DATA) is the picture on screen, so it has
// started even when paused at 0 with nothing played, as after an autoplay
// refusal; Live TV uses the same rule.
function playbackInfoPlayerStarted(p,v){
  if(!v) return false;
  return p.ttffMs!=null||p.presentationAdvancedAt!=null||v.readyState>=2;
}
// The family rendition the player is on, from its media playlist URL
// (/hls/{session}/video/{rendition}/index.m3u8, API §9.6). A single-rendition
// session's playlist and a browser's own HLS name none, so there is nothing
// to compare and the session key alone binds the description.
function playbackInfoPlayingRendition(p){
  const level=p.hls&&p.hls.levels&&p.hls.levels[p.hls.currentLevel];
  const raw=level&&(level.uri||level.url);
  const url=Array.isArray(raw)?raw[0]:raw;
  const match=typeof url==="string"?url.match(/\/hls\/[^/?#]+\/video\/([0-9a-f]{64})\/index\.m3u8/):null;
  return match?match[1]:null;
}
// The audio codec an HLS playlist declares (RFC 6381), by family.
function piRenditionCodec(codecs){
  if(typeof codecs!=="string") return null;
  const code=codecs.split(",").map(c=>c.trim().toLowerCase()).find(c=>/^(mp4a|ac-3|ec-3|opus|flac|alac)/.test(c));
  return !code?null:code==="mp4a.40.34"?"MP3":code.startsWith("mp4a")?"AAC":code==="ac-3"?"AC-3":code==="ec-3"?"E-AC-3"
    :piName(PI_AUDIO_CODEC,code);
}
// Whether the server said it renders this session's soundtrack to 7.1.4.
function playbackHeightRender(p){
  const action=p.deliveredAudio&&p.deliveredAudio.action,bound=p.deliveredAudioFor;
  const track=p.audio&&p.audio[p.curAudio];
  return !!(action&&action.kind==="encode"&&action.codec==="pcm_s24le"&&action.layout==="7.1.4"
    &&bound&&p.sessionId&&bound.session===p.sessionId&&track&&bound.track===track.index);
}
// The audio this session delivers, best evidence first:
// 1. the server's description of what it sends (the source track only where
//    the source is what is sent: direct play, or a copy);
// 2. the start response's delivery, while this session plays the track it
//    was started for (a split session's soundtrack switch leaves it behind);
// 3. the rendition the player loaded, as its playlist declares it.
// Without any of them there is no reading: the source track never stands in.
function playbackInfoDeliveredAudio(p,sentAudio){
  // Channels rendered from the objects, so never named after the object format.
  if(playbackHeightRender(p)) return "7.1.4 PCM (object render)";
  if(sentAudio) return sentAudio;
  const action=p.deliveredAudio&&p.deliveredAudio.action,bound=p.deliveredAudioFor;
  const track=p.audio&&p.audio[p.curAudio];
  if(action&&(action.kind==="copy"||action.kind==="encode")&&bound&&p.sessionId&&bound.session===p.sessionId
    &&track&&bound.track===track.index){
    const text=[piName(PI_AUDIO_CODEC,action.codec),piChannels(action.channels)].filter(Boolean).join(" ");
    if(text) return text;
  }
  const hls=p.hls;
  if(!hls) return null;
  const tracks=Array.isArray(hls.audioTracks)?hls.audioTracks:[];
  const rendition=tracks.length?(p.selectedAudioRendition
    ?tracks.find(t=>t&&t.attrs&&t.attrs["STABLE-RENDITION-ID"]===p.selectedAudioRendition):tracks[hls.audioTrack]):null;
  if(rendition){
    const declared=rendition.attrs&&rendition.attrs.CHANNELS;
    // "16/JOC" counts objects, not channels.
    const channels=typeof declared==="string"&&/^\d+$/.test(declared)?piChannels(Number(declared)):null;
    return [piRenditionCodec(rendition.audioCodec||(rendition.attrs&&rendition.attrs.CODECS)),channels].filter(Boolean).join(" ")||null;
  }
  const levels=Array.isArray(hls.levels)?hls.levels:[];
  const level=levels[hls.currentLevel>=0?hls.currentLevel:hls.loadLevel];
  return level?piRenditionCodec(level.audioCodec):null;
}
function playbackInfoPlayerReadings(){
  const p=/** @type {Player} */(PLAYER);
  if(!p) return null;
  const v=playbackOwnsAttachedMedia(p)?/** @type {HTMLVideoElement} */(document.getElementById("video")):null;
  const h=p.health||null,s=p.source||{};
  const track=p.audio&&p.audio[p.curAudio];
  const binding=p.sessionId?{kind:"hls",id:p.sessionId}:p.streamId?{kind:"progressive",id:p.streamId}
    :p.method==="direct_play"&&p.fileId!=null?{kind:"direct_file",id:String(p.fileId)}:null;
  if(binding&&track&&Number.isSafeInteger(track.index)) binding.audioIndex=track.index;
  if(binding&&binding.kind==="hls"){ const rendition=playbackInfoPlayingRendition(p); if(rendition) binding.rendition=rendition; }
  const sent=playbackInfoSentStream(binding&&binding.kind==="direct_file"?p.decisionSentStream:h&&h.sent_stream,binding);
  const kind=playbackInfoPlayerKind(p,sent,statsStreamFormat(p));
  const values=playbackStatsTelemetry();
  const surface=PLAYBACK_SURFACE.surface;
  const elapsed=Math.max(0,(performance.now()-(p.playStartedAt||performance.now()))/1000);
  const state=PlaybackPolicy.surfaceEntersFailedRouting(surface)?"failed":!playbackInfoPlayerStarted(p,v)?"starting"
    :v.ended?"ended":v.paused?"paused":v.readyState<3?"buffering":"playing";
  const source={
    resolution:s.width&&s.height?`${s.width}×${s.height}`:null,
    range:s.hdr_format||(s.hdr?hdrLabel(s.hdr):s.video_codec?"SDR":null),
    codec:s.video_codec?[piName(PI_VIDEO_CODEC,s.video_codec),piProfile(s.video_profile)].filter(Boolean).join(" "):null,
    bitrate:piBitrate(Number(s.bitrate)),frameRate:piFrameRate(s.frame_rate),container:piName(PI_CONTAINER,s.container),
    audio:track?{codec:piName(PI_AUDIO_CODEC,track.codec),channels:piChannels(track.channels),
      bitrate:piBitrate(Number(track.bitrate)),language:track.language?langName(track.language):null,
      objects:objectAudioName(track.object_audio)}:null
  };
  const comparison=playbackInfoComparison(kind,source,sent,langName);
  values.method=playbackInfoMethod(kind).word;
  values.delivered_audio=playbackInfoDeliveredAudio(p,comparison.sentAudio);
  values.status=playbackInfoServerJob(p,h);
  const notes={};
  for(const id of Object.keys(values)) if(id.endsWith("_note")){ if(values[id]) notes[id.slice(0,-5)]=values[id]; delete values[id]; }
  const finding=typeof frameDropFindingReading==="function"?frameDropFindingReading(v,p):null;
  if(finding){ values.finding=finding.value; if(finding.note) notes.finding=finding.note; }
  const unsupported={};
  if(values.frames==null&&!(v&&typeof v.getVideoPlaybackQuality==="function")) unsupported.frames="Not exposed by this browser";
  if(values.device_audio==null) unsupported.device_audio="Not reported by this browser";
  if(values.decoder==null) unsupported.decoder="This browser has made no prediction for this stream";
  // reportTtff clears playStartedAt when it takes the time or when a seek
  // makes it meaningless; while it is still set the time is owed (pending).
  if(values.started_in==null&&state!=="failed"&&p.playStartedAt==null&&playbackInfoPlayerStarted(p,v)) unsupported.started_in="A seek came before the first frame, so no start time was measured";
  if(values.observed_rate==null) unsupported.observed_rate=p.hls?"The player has no estimate yet":"This browser measures no download rate for a single-file stream";
  if(values.stream_rate==null) unsupported.stream_rate=p.hls?"The playing rendition declares no rate":"A single-file stream declares no rate";
  const notices=[{label:"Audio route",reason:"Not reported by the browser"}];
  if(kind!=="D"&&h&&!sent) notices.push({label:"Sent",reason:"The server has not described this session"});
  const ages=playbackInfoHealthAges(p,values,notices);
  return {kind,methodKind:kind,title:p.title||"",state,startingSeconds:elapsed,
    reason:playbackInfoPlayerReason(p,kind,state,elapsed,h),values,notes,ages,unsupported,notices,
    source,sent,language:langName};
}
// ---- the player's panel and strip ----
const PI_PLAYER=createPlaybackInfoView({
  idPrefix:"pi",persist:true,
  panel:()=>document.getElementById("statsov"),
  strip:()=>document.getElementById("pistrip"),
  container:()=>document.getElementById("player"),
  opener:()=>document.getElementById("statsbtn"),
  readings:()=>PLAYER&&document.getElementById("modal")?.classList.contains("open")?playbackInfoPlayerReadings():null,
  onOpenChange:on=>{
    const sb=document.getElementById("statsbtn");
    if(sb){ sb.classList.toggle("on",on); sb.setAttribute("aria-expanded",on?"true":"false"); }
    const pl=document.getElementById("player"); if(pl) pl.classList.toggle("statson",on);
    // On a phone the menu and the panel each need most of the screen, so
    // they take turns; a mouse keeps both (see toggleMenu).
    const m=document.getElementById("pmenu");
    if(on&&coarsePointer()&&m&&m.classList.contains("on")) closeMenu(false);
    if(m&&m.classList.contains("on")) positionMenu(m.dataset.kind,m.classList.contains("low"));
    if(on) pollSessionHealth(true).catch(()=>{});
    playerActivity();
  }
});
function toggleStats(){
  if(PI_PLAYER.open) playbackInfoClose(PI_PLAYER); else playbackInfoOpen(PI_PLAYER);
}
function updateStats(){
  if(PI_PLAYER.open||PI_PLAYER.pinned) playbackInfoRefresh(PI_PLAYER);
}
// Compact pins the strip again on the next playback (design §3).
function playbackInfoPlayerAttached(){
  if(PI_PLAYER.open||PI_PLAYER.pinned||playbackInfoStoredMode()!=="mini") return;
  PI_PLAYER.pinned=true;
  playbackInfoRefresh(PI_PLAYER);
  playbackInfoTick(PI_PLAYER);
}
function playbackInfoStripOn(){ return PI_PLAYER.pinned; }
document.getElementById("statsov")&&playbackInfoWire(PI_PLAYER,document.getElementById("statsov"),document.getElementById("pistrip"));
window.addEventListener("resize",()=>{ if(PI_PLAYER.open) playbackInfoRefresh(PI_PLAYER); },{passive:true});
// Poll the session's server-side health while the stats overlay is open, and
// only then: this is a diagnostic readout, not telemetry the server needs, and
// a poll that ran regardless would keep an abandoned session's numbers moving
// for no one. The endpoint deliberately does not count as activity, so this
// can't keep a session alive past the idle reaper either.
function observeDiagnosticPlayback(p){
  try{const video=/** @type {HTMLVideoElement} */(document.getElementById("video"));if(!video||!TOKEN||!ME||!window.CinemaDiagnostics?.owns(p.mediaAttachment,AUTH_GENERATION))return;
    void window.CinemaDiagnostics.correlate(p.mediaAttachment,AUTH_GENERATION,p.sessionId);
    const facts={correlation:window.CinemaDiagnostics.correlation(p.mediaAttachment,AUTH_GENERATION),mode:p.method||"unknown",state:video.paused?"paused":video.readyState>=3?"playing":"waiting",playhead_ms:Math.max(0,Math.round((video.currentTime||0)*1000)),width:video.videoWidth,height:video.videoHeight,source_codec:p.source?.video_codec||"unknown",delivered_codec:"unknown",render_range:"unknown"};
    const quality=video.getVideoPlaybackQuality?.();if(quality&&Number.isSafeInteger(quality.totalVideoFrames)&&Number.isSafeInteger(quality.droppedVideoFrames))Object.assign(facts,{frame_count:String(quality.totalVideoFrames),dropped_frames:String(quality.droppedVideoFrames)});
    for(let i=0;i<Math.min(32,video.buffered.length);i++)if(video.buffered.start(i)<=video.currentTime&&video.buffered.end(i)>=video.currentTime){Object.assign(facts,{headroom_ms:Math.max(0,Math.round((video.buffered.end(i)-video.currentTime)*1000))});break;}
    window.CinemaDiagnostics.record("playback","sample",facts);
  }catch(_){}
}
async function pollSessionHealth(force){
  const p=PLAYER;
  if(!playbackOwnsAttachedMedia(p)) return;
  observeDiagnosticPlayback(p);
  if(p.directedChange?.autoMove?.retainIncumbent) void pollPreparedQualityHealth(p);
  const session=p.sessionId, stream=p.streamId, attachment=p.mediaAttachment;
  const current=()=>playbackOwnsAttachedMedia(p)&&p.sessionId===session&&p.streamId===stream
    &&p.mediaAttachment===attachment;
  // Read each attached session once even with the panel closed so its
  // processing pill can appear in the ordinary playback controls; the pinned
  // strip reads the same samples as the panel.
  const needsSessionFacts=p.sessionId&&p.health?.id!==p.sessionId;
  if(!force&&!needsSessionFacts&&!PI_PLAYER.open&&!playbackInfoStripOn()&&!playbackWaitSurfaceLive()) return;
  // Two shapes of stream, one question. An HLS session answers from the
  // transcode manager; a progressive remux answers from its own registry (see
  // progressive.rs) — that path is Chrome's whole remux experience, and until
  // it could answer, the overlay's Server section simply wasn't there. Direct
  // play has neither, because there is no server-side process to report on:
  // a file is being read, and the browser is the only one who knows how fast.
  const url = p.sessionId? `/hls/${p.sessionId}/status`
            : p.streamId? `/stream/${p.streamId}/status` : null;
  if(!url){
    if(p.health||p.healthObservedAt!=null||p.healthPollFailed){ delete p.healthPollFailed; p.health=null; p.healthObservedAt=null; updateStats(); }
    return;
  }
  try{
    const h=await api(url);
    if(current()) {
      // A shared session answers in the Shared grammar: its metrics are nested
      // and bound to this session, so read them through the file context.
      const fileContext=playbackFileContextForPlayer(p);
      const previousRange=statsStreamFormat(p)?.dynamic_range;
      const previousToneMapping=playerToneMapping(p);
      p.health=fileContext.source_ref.kind==="local"? h : sharedPlaybackStatusMetrics(fileContext,h);
      if((previousRange!==statsStreamFormat(p)?.dynamic_range||previousToneMapping!==playerToneMapping(p))
        &&typeof renderPlayerInfo==="function")renderPlayerInfo();
      delete p.healthPollFailed;
      p.healthObservedAt=performance.now();
      if(p.health?.producer_state==="failed"&&p.deliveredAudio) replaceFailedHeightRender(p).catch(()=>{});
      // A cached transcode is one whose first sample is already complete.
      if(p.sessionId){
        const decided=p.cachedTranscodeSessions||(p.cachedTranscodeSessions=new Map());
        if(!decided.has(p.sessionId)) decided.set(p.sessionId,!!(p.vod&&p.health&&p.health.producer_state==="complete"&&p.health.admitted));
      }
      // No surface is raised or restated here: a fault is raised by the event
      // that caused it. A live media wait reads this sample through the
      // sampling tick (playbackWaitLiveDetail), which is why the poll also
      // runs while one is on screen.
      updateStats();
    }
  }catch(e){
    if(!current()) return;
    // Log once per outage. Never change the playback surface or infer
    // completion from a network error, even if the session disappeared.
    if(!p.healthPollFailed?.()){
      p.healthPollFailed=current;
      raisePlaybackSurface("log_only",{attached:playbackSurfaceGeneration(p)});
      updateStats();
    }
  }
}
setInterval(()=>{ pollSessionHealth().catch(()=>{}); }, 2000);
// How long a paused player may stay silent before it beats anyway, even with
// nothing to report. Chosen from the shortest deadline any reader of this route
// holds: Trakt removes a session whose last beat is older than `IDLE_PAUSE`
// (150 s, `crates/plurxd-base/src/trakt.rs`) and its sweep runs once a minute, so a
// floor of 60 s cannot let a session fall out of that map.
const PAUSED_BEAT_FLOOR_MS=60000;
async function reportProgress(fileId, ended, attachedOwner){
  const p=attachedOwner||PLAYER;
  if(!p||p.fileId!==fileId||(!attachedOwner&&!playbackOwnsAttachedMedia(p)))return;
  if(p.libraryChannel)return;
  const fileContext=playbackFileContextForPlayer(p),shared=fileContext.source_ref.kind!=="local";
  if(shared&&!fileContext.session_id)return;
  const video=document.getElementById("video");
  const posMs=(p.bookOffset||0)+(p.mediaAttachment?.naturalEndMs
    ??Math.round(((p.offset||0)+(video.currentTime||0))*1000));
  // A zero beat needs a witness; a beat with a position in it does not.
  //
  // When a session never publishes a playlist the element sits at readyState 0
  // with currentTime 0 — and on a VOD or direct timeline `offset` is 0 as well,
  // so the whole reported position is 0. The server takes it, and the resume
  // point the viewer earned is gone: every later open starts at the beginning,
  // for good. Measured on a production node on 2026-09-22, one unplayable
  // 26-second startup fires five or six of these. The offset routes escaped it
  // only by accident, because their `offset` carries the position — so the
  // condition is about the number being reported, not about the route, and a
  // predecessor's real playhead still reaches the server at close.
  //
  // The witness is the CURRENT attachment having reached a timeline, not the
  // player having played at some point. A stall retry and a quality reopen both
  // reuse the player object while putting the element back to zero, and both
  // reset `offset` to 0 on the way, so evidence carried across an attachment
  // would wave exactly those through — the same bug, one button press later.
  const attachment=p.mediaAttachment||null;
  if(attachment&&video&&video.readyState>=1) p.timelineAttachment=attachment;
  if(posMs<=0&&(!attachment||p.timelineAttachment!==attachment)) return;
  // The file's probed duration is the truth. Only direct play's own
  // video.duration is the whole file: a progressive remux's grows as ffmpeg
  // writes, and an offset HLS stream's covers the tail alone. Reporting either
  // as the runtime marked films watched minutes in. With nothing trustworthy,
  // send none — the server then keeps the duration it probed at scan time, and
  // declines to auto-mark if it has none either.
  const durMs = p.bookDuration || p.knownDur
    || ((p.method==='direct_play' && video.duration && isFinite(video.duration))
        ? Math.round(video.duration*1000) : null);
  if(!shared&&!ITEM_FOR_FILE[playbackFileKey(fileContext)]) return;
  // F-web-12. A paused player beats every five seconds for as long as it is
  // left open, repeating one position nobody has moved. What is dropped here is
  // the REPEAT, not the beat, because three readers of this route care about
  // when a beat arrives and not only about the number in it:
  //
  //   `crates/plurxd-base/src/delivery.rs` — a direct play has no session of its own
  //     anywhere on the server, and `DirectPlays` prunes at `IDLE_TIMEOUT`
  //     (30 s). A viewer who paused with the film already buffered issues no
  //     further range requests, so this beat is the only thing keeping them on
  //     the Activity page. Direct play is exempt and keeps every beat.
  //   `crates/plurxd-base/src/trakt.rs` — `sweep_loop` REMOVES a session whose last
  //     beat is older than `IDLE_PAUSE` (150 s) and scrobbles a pause; a
  //     removed session never scrobbles its stop, so the watched flip would be
  //     lost for anyone who paused for three minutes. `PAUSED_BEAT_FLOOR_MS`
  //     keeps one beat a minute going out so that never happens.
  //   `crates/plurxd-base/src/progress.rs` — the ten-second commit coalescer. It
  //     bounds the STORE write, not the request, and is indifferent to cadence.
  //
  // The plan (§3.6 item 3) asked for an unconditional skip on an unchanged
  // paused position. The Trakt sweep is why this one has a floor instead.
  const beatAt=performance.now();
  if(!ended && video && video.paused && p.method!=='direct_play'
     && p.lastBeatMs===posMs && p.lastBeatAttachment===attachment
     && p.lastBeatAt!=null && beatAt-p.lastBeatAt<PAUSED_BEAT_FLOOR_MS) return;
  // Recorded before the await so two beats in one window do not both post, and
  // UNrecorded if the post failed — a beat the server never received must not
  // suppress the next one, or a close that follows a failed beat would take the
  // resume point down with it.
  p.lastBeatMs=posMs; p.lastBeatAt=beatAt; p.lastBeatAttachment=attachment;
  // `method` labels the server's watched-seconds denominator (C-08 M5); the
  // server takes only the playback vocabulary and stores none of it.
  if(shared){
    try{if(!await SHARED_DECISION.progress(fileContext,ended?(durMs||posMs):posMs,durMs,!!ended)){p.lastBeatMs=null;p.lastBeatAt=null;}}
    catch(e){p.lastBeatMs=null;p.lastBeatAt=null;}return;
  }
  try{ await api(`/items/${ITEM_FOR_FILE[playbackFileKey(playbackFileContextForPlayer(p))]}/progress`,{method:"POST",body:{position_ms:ended?(durMs||posMs):posMs,duration_ms:durMs,method:p.method}}); }
  catch(e){ p.lastBeatMs=null; p.lastBeatAt=null; }
}
function closePlayer(options={}){
  if(typeof closeUpNext==="function")closeUpNext(false);
  if(typeof sharedCaptionRetire==="function")sharedCaptionRetire("player closed");
  if(typeof textTranslationRetire==="function")textTranslationRetire(SUBTITLE_TEXT_TRANSLATION);
  if(typeof aiCaptionRetirePlayback==="function")aiCaptionRetirePlayback(options.pageHide===true);
  if(typeof translationRetire==="function")translationRetire("player closed");
  if(typeof scrubRelease==="function")scrubRelease();
  if(WATCH_CLOSE_PROMISE)return WATCH_CLOSE_PROMISE;
  // Cancellation and first-frame rollback can change the authoritative
  // handle. Capture every bounded owner before any teardown clears it.
  const closingSessions=new Set();
  const queueRelease=id=>{if(id)closingSessions.add(id);};
  for(const owner of [PLAYER,PLAYER?.mediaPredecessor]){
    if(!owner) continue;
    queueRelease(owner.sessionId);queueRelease(owner.sharedDirect?.session_id);
    // A Shared visible commit may still await acknowledgement or a recovery
    // Start. Its validated accepted context continues to own that session.
    if(owner.fileContext?.source_ref?.kind==="shared")queueRelease(owner.fileContext.session_id);
    for(const state of [owner.prepared,owner.preparedCommitting,
      owner.preparedRetiring,owner.preparedControlPending]){
      queueRelease(state?.sessionId);queueRelease(state?.predecessor?.sessionId);
      queueRelease(state?.predecessorSessionId);
    }
  }
  const closingWatch=watchDetach();
  // The channels page stage outlives a re-tune (programme boundary, another
  // channel, Watch from start) so the page does not jump; any other close
  // gives the page its space back.
  if(closingWatch?.channelStage&&!options.keepChannelStage)closingWatch.channelStage.remove();
  const sharedMoved=closingWatch?.sharedBrowser?watchUnmountShared(closingWatch,options.routeLeave):false;
  const sharedAuth=sharedMoved?AUTH_GENERATION:null;
  const closingGeneration=WATCH_GENERATION;
  const closingRoute=location.hash;
  let settleClose;
  const closingPromise=new Promise(resolve=>{settleClose=resolve;});
  WATCH_CLOSE_PROMISE=closingPromise;
  // Fence a full play() still awaiting its decision/session. PLAYER identity
  // alone cannot do that because close intentionally keeps the object around.
  PLAY_OPEN_GATE.invalidate();
  const progressPlayer=play.pendingIntent?play.pendingIntent.predecessor:
    play.failedPreparation?play.failedPreparation.predecessor:(PLAYER?.mediaPredecessor||PLAYER);
  const finalProgress=progressPlayer?.fileId?reportProgress(progressPlayer.fileId,false,progressPlayer):Promise.resolve();
  // A shared session takes positions only until it is released, so the one these
  // beats name is released once they are answered: this beat, or the one it
  // found already on its way. A page going away cannot wait for an answer.
  const beatContext=progressPlayer?.fileContext;
  const beatSession=options.pageHide!==true&&beatContext?.source_ref?.kind==="shared"?beatContext.session_id:null;
  const beatToken=beatSession?TOKEN:null;
  const beatSettled=beatSession?Promise.allSettled([finalProgress,SHARED_DECISION.progressSettled(beatContext)]):null;
  if(PLAYER&&PLAYER.libraryChannel&&!PLAYER.libraryChannelReplacing){
    LIBRARY_CHANNEL_RETURN={channelId:PLAYER.libraryChannel.channel_id};
    LIBRARY_CHANNEL_TUNE.stop();
  }
  beginPlaybackPreparation.active?.cancel();
  beginPlaybackPreparation.active?.finish();
  play.failedPreparation=null;
  play.pendingIntent=null;
  retirePlaybackPredecessor(PLAYER,queueRelease);
  let video=document.getElementById("video");
  const player=document.getElementById("player");
  const opener=PLAYER&&PLAYER._opener;
  const openerClick=PLAYER&&PLAYER._openerClick;
  const closingFileId=PLAYER&&PLAYER.fileId;
  if(player){ player.classList.remove("audio","lc-following"); player.style.backgroundImage=""; }
  // First, before anything is torn down: give the screen back. Hiding `#modal`
  // sets `display:none` on an ancestor, which draws nothing but does not end
  // the browser's fullscreen — `#player` stays the fullscreen element, so the
  // page keeps the whole display with an empty box on it. A desktop has Esc and
  // the habit of pressing it; an iPad has neither, only Safari's own ✕ in the
  // corner, and it reads as the app having hung. Every exit runs through here,
  // including the automatic one when a film ends with nothing queued after it.
  exitPresentationModes();
  // The lock screen and the media keys belong to a player that is open. Left
  // installed they would keep offering a transport for a film that is gone.
  clearPlayerMediaSession();
  supersedePlaybackControlIntent(PLAYER);
  // Bump the generation so a seek or audio switch still awaiting its
  // hls/start finds itself superseded and doesn't attach a stream to a player
  // the user has already closed. Closing doesn't replace PLAYER, so the
  // identity check alone would have let it through.
  if(PLAYER) PLAYER._seekToken=(PLAYER._seekToken||0)+1;
  // Destroy before releasing. Rollback here may restore another session and
  // media element; both handles already belong to the drain captured above.
  if(PLAYER&&PLAYER.hls) teardownHls();
  if(PLAYER) PLAYER.sessionId=null;
  if(PLAYER) PLAYER.sharedDirect=null;
  // Disarm the pending seek as well as clearing it: a skip's self-commit is a
  // timer, and PLAYER survives the close, so an armed one would have fired
  // seekTo on a player the viewer had already left.
  if(PLAYER){ finishPlaybackSeekTelemetry(PLAYER,PLAYER.controlSeek,"seek_abandoned");
    PLAYER.aoffset=0; PLAYER._seekDragging=false; PLAYER.controlSeek=null;
    PLAYER.wantsPlayback=false; PLAYER.pendingOpenAttempt=null; PLAYER.pendingMediaChange=null;
    PLAYER.inFlightChangeKey=null;
    cancelPendingSeek(); }
  // Same reason, same scope: the track choice was this playback's, and this
  // playback is over. PLAYER survives the close, so leaving `preplay` set would
  // make playbackSelection() keep matching on the next cold start of the same
  // file — replaying it would reuse these tracks while the detail screen's
  // pickers, which loadItem() has just reset, say Default, and a viewer who
  // changed a picker would be overruled by a choice they had moved on from.
  if(PLAYER) PLAYER.preplay=null;
  stopPlayerTimers();
  if(PLAYER&&PLAYER.controlFrameCancel) PLAYER.controlFrameCancel();
  playbackInfoClose(PI_PLAYER,{restore:false,unpin:true}); teardownHls();
  // Native pipelines have no hls.js instance, so timer/control teardown may
  // perform the first rollback and restore a handle after the early clear.
  if(PLAYER){
    PLAYER.sessionId=null;
    PLAYER.sharedDirect=null;
    // The next Play or Resume is a fresh start even though Close keeps PLAYER.
    // Sending the old reporter's ordering floor makes it look like an in-play restart.
    PLAYER.controlSequenceFloor=0;
  }
  // First-frame rollback can have replaced #video since Close began. Clear
  // the restored authoritative source, rather than its disposed successor.
  video=document.getElementById("video")||video;
  resetMediaSource(video);
  for(const id of closingSessions){
    if(id===beatSession)releaseSessionAfter(id,beatSettled,beatToken);
    else releaseSession(id);
  }
  // The attempt is over, so every fault about it is about nothing. §3.6: the
  // model resets with the player.
  resetPlaybackSurface();
  const pm=document.getElementById("pmenu"); if(pm) pm.classList.remove("on","low");
  if(PLAYER&&PLAYER._menuOpener&&PLAYER._menuOpener.setAttribute) PLAYER._menuOpener.setAttribute("aria-expanded","false");
  const sk=document.getElementById("pskip"); if(sk){ sk.innerHTML=""; sk.dataset.k=""; }
  const pl=document.getElementById("player"); if(pl) pl.classList.remove("idle","statson");
  [...video.querySelectorAll("track")].forEach(t=>t.remove());
  document.getElementById("modal").classList.remove("open");
  const app=document.getElementById("app"); if(app) app.inert=false;
  const restoreFocus=()=>{
    const buttons=document.querySelectorAll?Array.from(document.querySelectorAll("button")):[];
    const target=buttons.find(button=>openerClick&&button.getAttribute("onclick")===openerClick)||
      buttons.find(button=>closingFileId!=null&&(button.getAttribute("onclick")||"").includes(`play(${closingFileId},`))||
      (opener&&opener.isConnected?opener:null)||document.getElementById("main");
    if(target&&target.focus) target.focus({preventScroll:true});
  };
  const current=()=>WATCH_CLOSE_PROMISE===closingPromise&&WATCH_GENERATION===closingGeneration&&!WATCH&&location.hash===closingRoute;
  Promise.resolve(finalProgress).then(async()=>{
    if(options.routeLeave||!current())return;
    if(closingWatch?.shared){if(sharedMoved){if(sharedAuth!==AUTH_GENERATION)return;await viewSharedCatalogue();}if(current())restoreFocus();return;}
    const id=closingWatch?(closingWatch.accepted||(closingWatch.page?exactWireId(closingWatch.page.item):null)):
      (location.hash.startsWith("#/item/")?location.hash.split("/")[2]:null);
    if(id){await viewItem(id,current);if(current())restoreFocus();}
    else if(current())restoreFocus();
  }).catch(()=>{}).finally(settleClose);
  return closingPromise;
}
// Keyboard while the player is open: 'i' toggles stats, Esc closes (unless the
// native fullscreen is up — then Esc belongs to the browser's exit-fullscreen).
// The lightbox owns the keyboard while it's up (the player modal can't be open
// at the same time — a photo never opens the player).
window.addEventListener("keydown",e=>{
  if(!lightboxOpen()) return;
  if(e.key==="Escape"){ e.preventDefault(); closeLightbox(); }
  else if(e.key==="ArrowLeft"){ e.preventDefault(); lbStep(-1); }
  else if(e.key==="ArrowRight"){ e.preventDefault(); lbStep(1); }
});
// player-input-adapter:begin — the only place in the player that reads e.key
function playerContractInput(e,state){
  if(e.key==="Escape") return "back";
  // Back, as a television sends it. Escape is a keyboard's answer and no TV
  // remote produces it: Tizen reports 10009, webOS 461, and the Chromium-based
  // TV browsers (Fire TV Silk, Android TV) name the key `GoBack`, with
  // `BrowserBack` on desktop Chromium's own back key. Without these the page
  // navigated away from the player instead of closing it, which on a TV means
  // leaving the app. The two numeric codes have no `key` name of their own,
  // which is why both spellings are read.
  if(e.key==="GoBack"||e.key==="BrowserBack") return "back";
  if(e.keyCode===10009||e.keyCode===461) return "back";
  if(e.key==="ArrowLeft") return "left";
  if(e.key==="ArrowRight") return "right";
  if(e.key==="ArrowUp") return "up";
  if(e.key==="ArrowDown") return "down";
  if(e.key==="Enter") return "select";
  if(e.key===" ") return state==="timeline"||state==="scrub"?"select":"play_pause";
  if(e.key==="k"||e.key==="K") return "play_pause";
  if(e.key==="j"||e.key==="J") return "skip_back";
  if(e.key==="l"||e.key==="L") return "skip_forward";
  return null;
}
function playerHotkey(e,state){
  const onButton=(e.target&&e.target.tagName||"")==="BUTTON";
  // `role="slider"` promises Home/End (WAI-ARIA APG). The contract has no row
  // for either, so they behave as the pattern requires and no more: jump the
  // pending position to an end, and commit it the way Select would.
  if((state==="timeline"||state==="scrub")&&(e.key==="Home"||e.key==="End")){
    const total=pbTotalSec(); if(!(total>0)) return true;
    if(PLAYER) PLAYER._seekPending=e.key==="Home"?0:total;
    commitPendingSeek(); playerActivity(); e.preventDefault(); return true;
  }
  // Inside Playback info the page keys read its page (contract §7).
  if(state==="info"&&piPageKey(document.getElementById("statsov"),e.key)){ playerActivity(); e.preventDefault(); return true; }
  if((e.key==="i"||e.key==="I")&&!e.repeat){ toggleStats(); playerActivity(); e.preventDefault(); return true; }
  if(!onButton&&(e.key==="f"||e.key==="F")&&!e.repeat){ toggleFullscreen(); playerActivity(); e.preventDefault(); return true; }
  if(!onButton&&(e.key==="c"||e.key==="C")&&!e.repeat){ cycleSub(); playerActivity(); e.preventDefault(); return true; }
  // Tab is the browser's, but a focus ring the viewer cannot see is worse than
  // no focus ring: reveal the chrome and let the move happen.
  if(e.key==="Tab"){ playerActivity(); return false; }
  return false;
}
function applyPlayerOutcome(outcome,ctx={}){
  const direction=ctx.direction;
  switch(outcome){
    case "reveal": {
      playerActivity();
      const last=document.getElementById((PLAYER&&PLAYER._lastFocusedControl)||"pbplay")||document.getElementById("pbplay");
      if(last) last.focus({preventScroll:true});
      return true;
    }
    case "focus_transport": {
      const last=document.getElementById((PLAYER&&PLAYER._lastFocusedControl)||"pbplay")||document.getElementById("pbplay");
      if(last) last.focus({preventScroll:true});
      return true;
    }
    case "focus_marker_or_ignore": {
      const marker=document.querySelector("#pskip button"); if(marker) marker.focus({preventScroll:true});
      return !!marker;
    }
    case "skip":
      if(ctx.key==="ArrowLeft"||ctx.key==="ArrowRight")
        nudgeKeyboard(direction==="left"?-10:10,ctx.key);
      else nudge(direction==="left"||direction==="skip_back"?-10:10);
      return true;
    case "preview": {
      const total=pbTotalSec(); if(!(total>0)) return true;
      const step=PlaybackPolicy.previewStepSeconds(ctx.repeatCount||0);
      const sign=direction==="left"?-1:1;
      const base=PLAYER._seekPending!=null?PLAYER._seekPending:pbPosSec();
      // A preview waits for Select. If the pending position arrived from a
      // skip it is still carrying that skip's self-commit — drop it.
      clearPendingSeekTimer();
      PLAYER._seekPending=Math.max(0,Math.min(total,base+sign*step));
      pbTick(); playerActivity(); return true;
    }
    case "commit":
      commitPendingSeek(); return true;
    case "cancel":
      cancelPendingSeek(); playerActivity(); return true;
    case "cancel_then_focus_transport":
      cancelPendingSeek(); return applyPlayerOutcome("focus_transport",ctx);
    case "cancel_then_focus_marker_or_ignore":
      cancelPendingSeek(); return applyPlayerOutcome("focus_marker_or_ignore",ctx);
    case "commit_then_toggle_play": {
      commitPendingSeek(); togglePlay(ctx.origin||"viewer_keyboard"); return true;
    }
    case "toggle_play": togglePlay(ctx.origin||"viewer_keyboard"); return true;
    case "close_menu": closeMenu(); return true;
    case "close_info": toggleStats(); return true;
    case "hide": {
      const player=document.getElementById("player"); if(player) player.classList.add("idle");
      // `focusin` has already recorded which control this was, so `reveal`
      // can put it back. Blur, or the browser keeps focus on a control the
      // viewer can no longer see (and `hidden` would be a lie).
      const active=document.activeElement;
      if(active&&active!==document.body&&player&&player.contains(active)&&active.blur) active.blur();
      return true;
    }
    case "return_browser": watchReturnBrowser(); return true;
    case "exit": closePlayer(); return true;
    case "toggle_chrome": {
      const player=document.getElementById("player");
      if(player&&player.classList.contains("idle")) playerActivity(); else if(player) player.classList.add("idle");
      return true;
    }
    case "menu_focus": {
      const menu=document.getElementById("pmenu");
      const open=menu&&menu.classList.contains("on")?menu:document.getElementById("statsov");
      if(!open||!open.classList.contains("on")) return false;
      if(open!==menu) return piMoveFocus(open,direction);
      const items=/** @type {any[]} */(Array.from(new Set(Array.from(
        open.querySelectorAll('button:not([disabled]),summary')))));
      if(!items.length) return false;
      const at=items.indexOf(document.activeElement);
      const forward=direction==="down"||direction==="right";
      const next=at<0?(forward?0:items.length-1):(at+(forward?1:-1)+items.length)%items.length;
      items[next].focus();
      return true;
    }
    case "focus_row":
    case "activate":
    case "ignore":
      return false;
    default: throw new Error(`unknown player outcome ${outcome}`);
  }
}
let PLAYER_REPEAT_KEY=null;
let PLAYER_REPEAT_COUNT=0;
function handlePlayerKeydown(e){
  if(!document.getElementById("modal").classList.contains("open")) return;
  if(e.key==="Escape"&&isFullscreenAnywhere()) return;
  if(WATCH&&WATCH.mode!=="full"&&!document.getElementById("player").contains(e.target))return;
  if(e.ctrlKey||e.metaKey||e.altKey) return;
  if(/^(INPUT|TEXTAREA|SELECT)$/.test((e.target&&e.target.tagName)||"")) return;
  // The Up next card's buttons take their own Enter and Space; Back takes the
  // card down and returns focus to the transport.
  const upNext=document.getElementById("upnext");
  if(upNext&&upNext.id==="upnext"&&e.target&&upNext.contains(e.target)){
    if(playerContractInput(e,"transport")!=="back") return;
    closeUpNext(true); e.preventDefault(); return true;
  }
  const state=playerInputState();
  const input=playerContractInput(e,state);
  if(input==null){ playerHotkey(e,state); return; }
  if(PLAYER_REPEAT_KEY!==e.key){ PLAYER_REPEAT_KEY=e.key; PLAYER_REPEAT_COUNT=0; }
  else if(e.repeat) PLAYER_REPEAT_COUNT+=1;
  const outcome=watchRouteInput(state,input);
  const consumed=applyPlayerOutcome(outcome,{repeat:e.repeat,repeatCount:PLAYER_REPEAT_COUNT,
    direction:input,key:e.key});
  if(consumed) e.preventDefault();
  return consumed;
}
window.addEventListener("keydown",handlePlayerKeydown);
// Only the key that owns the ladder resets it: releasing Shift mid-hold used
// to drop the acceleration back to the first rung.
window.addEventListener("keyup",e=>{
  PLAYER_SEEK_GESTURE.release(e.key,PLAYER);
  if(e.key===PLAYER_REPEAT_KEY){ PLAYER_REPEAT_KEY=null; PLAYER_REPEAT_COUNT=0; }
});
// Blur commits the target already shown on the scrubber. Close and attachment
// replacement call cancelPendingSeek(), which cancel instead because ownership
// has ended.
window.addEventListener("blur",()=>{ PLAYER_SEEK_GESTURE.blur(PLAYER); });
// Both panels are dialogs while they are open, so Tab cycles inside them
// rather than walking out into chrome the viewer cannot see. Arrow movement
// inside them belongs to `menu_focus` above — one answer, one place.
["pmenu","statsov"].forEach(id=>document.getElementById(id).addEventListener("keydown",e=>{
  if(e.key!=="Tab"||!e.currentTarget.classList.contains("on")) return;
  if(id==="statsov"){ piCycleTab(e.currentTarget,e); return; }
  const items=Array.from(e.currentTarget.querySelectorAll('button:not([disabled]),summary'));
  if(!items.length) return;
  const first=items[0],last=items[items.length-1];
  if(e.shiftKey&&document.activeElement===first){ e.preventDefault(); last.focus(); }
  else if(!e.shiftKey&&document.activeElement===last){ e.preventDefault(); first.focus(); }
}));
document.getElementById("player").addEventListener("pointerdown",e=>{
  const menu=document.getElementById("pmenu"),opener=PLAYER&&PLAYER._menuOpener;
  if(!menu.classList.contains("on")||menu.contains(e.target)||(opener&&(opener===e.target||opener.contains(e.target)))) return;
  if(e.target===document.getElementById("video")&&PLAYER) PLAYER._menuDismissedByPointer=true;
  closeMenu();
});
// In the watch slot the menu hangs over the page beside the picture; a tap on
// that page closes it the way a tap on the picture does (the player's own
// listener above decides for taps inside the picture).
document.addEventListener("pointerdown",e=>{
  const menu=document.getElementById("pmenu");
  if(!menu||!menu.classList.contains("on")) return;
  if(document.getElementById("player").contains(e.target)) return;
  closeMenu();
});
document.getElementById("player").addEventListener("focusin",e=>{
  const target=e.target;
  if(!PLAYER||!target||!target.id||!target.closest("#pbar,#ptimeline,#ptransport,#pskip")) return;
  PLAYER._lastFocusedControl=target.id;
});
// The other transport a viewer reaches for: the OS media keys, a headset
// button, the lock screen, the notification shade. A browser delivers none of
// those as keys — they arrive as MediaSession actions — so they are decoded
// here beside the keyboard rather than in a second adapter.
//
// Feature-detected twice over: once for `mediaSession` itself, and once per
// action, because setting a handler a browser does not implement throws
// `NotSupportedError` and one unknown action would otherwise cost every
// action after it.
function setPlayerMediaAction(action,handler){
  try{ navigator.mediaSession.setActionHandler(action,handler); }catch(e){}
}
// A MediaSession command is one more producer of a contract input, so it asks
// the same table the keys ask (§5): a blocking prompt (`failed`) ignores a
// headset press, a pending seek (`scrub`) is committed before the play state
// changes, and an open menu or panel keeps ignoring skips. Calling
// `togglePlay` or `nudge` directly, whatever state the player was in, is what
// the table used to be bypassed by.
//
// What the OS transport adds is idempotence. `play` and `pause` are separate
// handlers, and each only toggles when the viewer's INTENT differs from what
// was asked — `playerWantsPlayback`, never the element's `paused`. A pending
// open and every reattach leave the element paused while the viewer still
// wants the film playing; judged on `paused`, a `play` pressed in that window
// flipped the intent to pause and the stream attached paused.
function playerMediaPlayPause(wanted){
  const outcome=watchRouteInput(playerInputState(),"play_pause");
  if(outcome!=="toggle_play"&&outcome!=="commit_then_toggle_play") return false;
  if(outcome==="commit_then_toggle_play") commitPendingSeek();
  if(playerWantsPlayback(document.getElementById("video"))!==wanted) togglePlay("media_session");
  return true;
}
function playerMediaSkip(input,seconds){
  if(watchRouteInput(playerInputState(),input)!=="skip") return false;
  nudge(input==="skip_back"?-seconds:seconds);
  return true;
}
// Next is the next EPISODE, and the handler exists only while there can be one
// the viewer asked for: autoplay-next on, and not a title already known to be
// something other than an episode. A browser draws a Next control for any
// action that has a handler, so a handler that does nothing is a button that
// does nothing. `setAutoNext` re-syncs it when the setting changes mid-film.
function playerNextTrackOffered(){
  const kind=PLAYER&&PLAYER.meta&&PLAYER.meta.kind;
  return autoNextOn()&&(!kind||kind==="episode");
}
function syncPlayerNextTrack(){
  if(!installPlayerMediaSession.installed||!("mediaSession" in navigator)) return;
  setPlayerMediaAction("nexttrack",playerNextTrackOffered()
    ?()=>{ if(playerNextTrackOffered()) playNextEpisode(); }:null);
}
function installPlayerMediaSession(){
  if(!("mediaSession" in navigator)) return false;
  setPlayerMediaAction("play",()=>{ playerMediaPlayPause(true); });
  setPlayerMediaAction("pause",()=>{ playerMediaPlayPause(false); });
  setPlayerMediaAction("seekbackward",d=>{ playerMediaSkip("skip_back",Math.abs((d&&d.seekOffset)||10)); });
  setPlayerMediaAction("seekforward",d=>{ playerMediaSkip("skip_forward",Math.abs((d&&d.seekOffset)||10)); });
  installPlayerMediaSession.installed=true;
  syncPlayerNextTrack();
  return true;
}
function clearPlayerMediaSession(){
  installPlayerMediaSession.installed=false;
  if(!("mediaSession" in navigator)) return;
  for(const action of ["play","pause","seekbackward","seekforward","nexttrack"])
    setPlayerMediaAction(action,null);
  if(navigator.mediaSession.playbackState!==undefined) navigator.mediaSession.playbackState="none";
}
// Position, from the sampling tick the player already runs (500 ms). No new
// timer: a second clock for the lock screen is a second thing to keep in step
// with the first. Everything here is guarded because `setPositionState` throws
// on a non-finite duration or a position past it, which a stream whose
// duration is still growing produces routinely.
function updatePlayerMediaSession(v,p){
  if(!v||!p||!("mediaSession" in navigator)) return;
  // The intent, not `v.paused`: during a reattach the element is paused and the
  // viewer is not, and the OS would otherwise show Play and send `play` for a
  // press the viewer meant as pause.
  if(navigator.mediaSession.playbackState!==undefined)
    navigator.mediaSession.playbackState=playerWantsPlayback(v)?"playing":"paused";
  if(!navigator.mediaSession.setPositionState) return;
  const duration=pbTotalSec(),position=pbShownSec();
  if(!(duration>0)||!isFinite(duration)||!(position>=0)||position>duration) return;
  try{ navigator.mediaSession.setPositionState({duration,position,playbackRate:v.playbackRate||1}); }catch(e){}
}
// player-input-adapter:end
// map fileId → itemId, filled by viewItem so progress posts to the right item
const ITEM_FOR_FILE={};
