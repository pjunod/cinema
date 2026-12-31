"""Apply title choices only against a live mpv presentation."""
from .mpv import MpvError
from .title_choices import (TitleChoices, output_menu, preferred_variant, quality_menu, range_menu, resolve_track,
                            source_index, title_key, track_ref)
from .cinema import quality_choices


LOCAL = {"zoom": "video-zoom", "audio_delay": "audio-delay", "sub_delay": "sub-delay",
         "brightness": "options/dv-brightness"}


# A port can lose its EDID, or the desktop move the window to another display,
# for a moment while a receiver switches or a TV wakes. Act on a change only
# once it has been reported this long.
OUTPUT_POLL_S = 1.0
OUTPUT_SETTLE_S = 3.0
# Equipment that is slow to identify itself at the start still gets the saved
# tracks; after this long, the ones playing are what the viewer is watching.
LATE_TRACKS_S = 15.0


class TitleControls:
    def __init__(self, player, handoff):
        self.player = player
        self.user = handoff.get("user")
        self.handoff_audio = player.audio
        self.handoff_sub = player.subtitle
        self.displays = None
        self.sink = None
        # What is connected behind those displays, and an output change that
        # has not settled yet.
        self.chain = None
        self.output_change = None
        self.output_polled_at = None
        self.attached_at = None
        # Whether saved tracks were restored for an identified scope, which
        # kinds the viewer picked before that, and a restore to repeat.
        self.scoped = False
        self.picked = set()
        self.redo = False
        self.edition = None
        self.editions = []
        self.first_edition = None
        self.original_edition_option = None
        self.attachments = {}
        self.edition_change = False
        self.edition_records = {}
        self.refresh = True
        self.choices = TitleChoices(None, None)
        # Capture configured values once for the mpv process, before any
        # per-file adjustments. The same process can advance to another episode.
        if player.preferences and player.preferences.defaults is None:
            player.preferences.defaults = {k: player.mpv.get(prop, None if k == "brightness" else 0)
                                           for k, prop in LOCAL.items()}
        self.output = []
        self.unmapped = set()

    def current_sink(self):
        routes = self.player.routes
        return routes.current.sink if routes else None

    def current(self):
        p = self.player
        return (not self.edition_change and self.edition is not None
                and self.read_scope() == self.scope()
                and (not self.editions or self.edition == self.read_edition()))

    def read_edition(self):
        # "edition" is the requested option, often "auto" even while
        # playing a specific cut. Only the demuxer knows the active index.
        edition = self.player.mpv.get("current-edition")
        return edition if type(edition) is int and edition in self.editions else None

    def prepare_next(self):
        """Undo this title's option before reusing the process for another file."""
        if self.original_edition_option is not None:
            # Writing edition while a file is active would reopen the old cut.
            self.player.mpv.command("stop")
            self.player.mpv.set("edition", self.original_edition_option)
        # The next title starts from Dolby Vision until its own choice restores.
        self.player.hdr_base = False
        self.player.apply_hdr_base()

    def key(self):
        p = self.player
        return title_key(p.http.origin, self.user, p.item_id, p.file_id, self.edition,
                         self.displays, self.sink, self.chain)

    def scope(self):
        return self.sink, self.displays, self.chain

    def read_scope(self):
        """The audio sink, the displays and what is connected to them, now."""
        displays = self.read_displays()
        return self.current_sink(), displays, self.player.output_chain(displays)

    def read_displays(self):
        """The displays: mpv's, or the television's connector on its own route.

        mpv names no display when it renders on the television's DRM lease.
        Otherwise they come from its change notifications once one is known.

        mpv answers this property on its video thread while it holds the core
        that also feeds the sound. When the desktop stalls and keeps the video
        buffers, a reading waits for it and the sound runs dry, so never poll.
        A reading that failed is no value: it is repeated and replaces nothing.
        """
        p = self.player
        if p.picture["active"] == "tv":
            return [p.picture["connector"]]
        if not p.displays_observed:
            return p.mpv.get("display-names")
        if not p.displays_known:
            displays = p.mpv.get("display-names")
            if displays is not None:
                p.displays_seen, p.displays_known = displays, True
        return p.displays_seen

    def settled_output(self, fresh=False):
        """The output to scope by: the adopted one until another has lasted.

        Sound, picture and equipment move at different moments in one switch,
        so they settle together. Only a fresh reading can settle a change.
        """
        now = self.player.clock()
        if (not self.refresh and not fresh and self.output_polled_at is not None
                and now - self.output_polled_at < OUTPUT_POLL_S):
            return self.scope()
        self.output_polled_at = now
        seen = self.read_scope()
        if seen == self.scope() or self.first_edition is None:
            self.output_change = None
            return seen
        if self.output_change is None or self.output_change[0] != seen:
            self.output_change = (seen, now)
        return seen if now - self.output_change[1] >= OUTPUT_SETTLE_S else self.scope()

    def settling(self):
        """Whether the output is changing and has not lasted yet."""
        return (self.player.preferences is not None and self.settled_output(fresh=True) == self.scope()
                and self.output_change is not None)

    def moved(self):
        """Whether other identified equipment is already on the adopted displays."""
        chain = self.player.output_chain(self.displays)
        return chain is not None and chain != self.chain

    def superseded(self, tracks):
        """The replacement that carried a restore was withdrawn; restore again."""
        self.redo = True
        if tracks:
            # The retry is the same restore, however long the route took.
            self.scoped, self.attached_at = False, self.player.clock()

    def save(self, **changes):
        try:
            self.choices.save(**changes)
        except OSError:
            self.player.chrome_error = "Playing with this change, but could not save it"

    def quality(self, available):
        return quality_menu(self.player.decision or {}, available, self.choices.values.get("quality"),
                            bool(self.editions))

    def can_select(self, quality):
        available = quality_choices(self.player.decision or {})
        return any(c["id"] == quality and not c.get("reason") for c in self.quality(available))

    def publish(self, data):
        """Add title controls to the presentation without exposing the storage key."""
        quality = data["quality"]
        quality["choices"] = self.quality(quality["choices"])
        quality["forget"] = quality["selected"] == "auto" and bool(self.choices.values.get("quality"))
        data.update(output=self.output, remember=self.choices.path is not None,
                    burned=self.player.burn is not None, editions=self.editions, edition=self.edition)
        self.player.mpv.set("user-data/cinema", data)

    def read_output(self):
        p = self.player
        self.output = output_menu(p.caps.get("display", {}).get("dolby_vision"),
                                  p.mpv.get("track-list", []), p.preferences.defaults["brightness"],
                                  self.choices.values.get("brightness", "auto"))
        if p.hdr_base_filter:
            # The picture is the HDR10 base: Dolby Vision mapping does not apply.
            for row in self.output[1:3]:
                row["reason"] = "Showing HDR10+ (authored)"
        self.output += self.range_rows()

    def range_rows(self):
        """Rendering the menu never probes mpv; a renderer not yet asked is
        offered, and asked when the viewer chooses."""
        p = self.player
        return range_menu(p.decision, p.known_drops_dolby_vision() is not False, p.mode)

    def hdr10plus_reason(self, renderer=True):
        """Why this title cannot be asked for its own HDR10+, judged by the
        server's fact alone: the reopen's own decision chooses the mode."""
        p = self.player
        rows = range_menu(p.decision, renderer, "remux")
        row = next((r for r in rows if r["id"] == "hdr10plus"), None)
        if row is None:
            return "No Dolby Vision HDR10+ choice"
        if row.get("reason"):
            return row["reason"]
        if not renderer:
            return "Needs Cinema’s DV renderer"
        return None

    def saved_hdr_base(self):
        """The saved HDR10+ choice when the title can honour it. A choice it
        cannot honour now plays Dolby Vision and stays saved for a later check."""
        if self.choices.values.get("range") != "hdr10plus":
            return False
        reason = self.hdr10plus_reason()
        if reason is None and self.player.mode == "direct":
            # Asked before the reopen that applies it, never during playback.
            reason = self.hdr10plus_reason(self.player.can_drop_dolby_vision())
        if reason:
            self.player.chrome_error = reason + " · Using Dolby Vision"
            return False
        return True

    def set_local(self, name, value):
        p = self.player
        if value is None:
            value = p.preferences.defaults[name]
        if value is None:
            return
        if name == "sub_delay" and p.sidecar:
            value -= p.origin_ms / 1000
        if p.mpv.get(LOCAL[name]) != value:
            p.mpv.set(LOCAL[name], value)

    def apply_local(self):
        p = self.player
        self.read_output()
        for name in LOCAL:
            value = self.choices.values.get(name)
            if name == "brightness" and value and self.output[1]["reason"]:
                p.chrome_error = self.output[1]["reason"] + " · Using automatic mapping"
                value = None
            try:
                self.set_local(name, value)
            except MpvError:
                p.chrome_error = "Could not apply " + name.replace("_", " ")

    def restore(self, route_key=None):
        """First attach identifies the actual screen and edition. Never guess from a URL."""
        p = self.player
        if not p.preferences or not p.started or p.loading or p.changing or p.next_handoff:
            return
        output = self.settled_output(fresh=bool(route_key))
        moving = output != self.scope()
        if not (self.refresh or moving or self.redo):
            return
        # The existing PipeWire settle interval owns claim changes. Combine
        # any saved quality with that replacement instead of opening twice.
        if (self.edition is not None and (moving or self.redo)
                and p.routes and p.caps_for and p._route_caps is None):
            return
        self.refresh = False
        first = self.first_edition is None
        old_key = self.key()
        self.sink, self.displays, self.chain = output
        if moving:
            self.output_change = None
        if first:
            self.attached_at = p.clock()
        editions = p.mpv.get("edition-list", []) if p.mode == "direct" else []
        if len(editions) > 1:
            self.editions = list(range(len(editions)))
            self.edition = self.read_edition()
        elif p.mode == "direct" and self.editions:
            # This player owns one file. Losing its known catalogue during
            # reattachment cannot turn an alternate cut into the default.
            self.edition = None
        else:
            self.editions = []
            self.edition = 0
        if moving:
            self.edition_records.clear()
        if self.edition is None:
            self.choices = TitleChoices(None, None)
            p.chrome_error = "Waiting for the active edition"
            p.publish_chrome()
            return
        if self.first_edition is None:
            self.first_edition = self.edition
        if p.chrome_error == "Waiting for the active edition":
            p.chrome_error = None
        edition_change, self.edition_change = self.edition_change, False
        if not first and not edition_change and (moving or self.redo) and self.key() is None:
            # Nothing identifies this output: stop saving, but keep playing and
            # keep the current choices for the session.
            values, self.choices = self.choices.values, TitleChoices(None, None)
            self.choices.values = dict(values)
            self.edition_records[self.edition] = self.choices
            self.redo = False
            p.publish_chrome()
            return
        changed = first or moving or self.redo or old_key != self.key()
        self.redo = False
        if changed or edition_change or self.choices is not self.edition_records.get(self.edition):
            if self.edition not in self.edition_records:
                self.edition_records[self.edition] = TitleChoices(p.preferences.path.parent, self.key())
            self.choices = self.edition_records[self.edition]
        self.apply_local()
        p.publish_chrome()
        if not changed and not edition_change:
            return

        saved = self.choices.values
        quality = saved.get("quality", "auto")
        if not self.can_select(quality):
            p.chrome_error = "Saved quality unavailable · Using Auto"
            p.publish_chrome()
            quality = "auto"
        # Preserve the current languages on hotplug. A handoff selection (including
        # Off) always wins on initial open. Never carry an mpv-local ID across loads.
        tracks = {}
        initial = first or edition_change
        late = (not initial and not self.scoped and self.key() is not None
                and p.clock() - self.attached_at < LATE_TRACKS_S)
        self.scoped = self.scoped or self.key() is not None
        if initial or late:
            for kind, explicit, rows in (("audio", self.handoff_audio, "audio"),
                                         ("subtitle", self.handoff_sub, "subtitles")):
                if explicit is not None or late and (kind in self.picked or kind not in saved):
                    continue
                sources = p.decision.get(rows) or []
                if kind in saved:
                    selected = resolve_track(saved[kind], sources)
                    if selected is None:
                        p.chrome_error = "Saved " + kind + " track unavailable · Using default"
                        p.publish_chrome()
                else:
                    prop = "options/alang" if kind == "audio" else "options/slang"
                    selected = preferred_variant(p.mpv.get(prop), sources)
                if selected is not None:
                    tracks[kind] = selected
        hdr_base = self.saved_hdr_base()
        if self.editions:
            resume = None
            if edition_change and saved.get("resume"):
                # The transport seek margin protects growing streams. A known
                # direct cut can resume exactly, including its last two seconds.
                duration = p.duration_ms()
                if duration is not None and saved["resume"] < duration:
                    resume = saved["resume"]
            if hdr_base != p.hdr_base:
                # One reopen carries this cut's tracks and resume point too.
                p.replace_session(hdr_base=hdr_base, tracks=tracks, at_ms=resume)
                return
            if resume is not None:
                p.mpv.command("seek", resume / 1000, "absolute+exact")
            if tracks:
                p.audio = tracks.get("audio", p.audio)
                p.subtitle = tracks.get("subtitle", p.subtitle)
                p.plan_subtitle()
                p.select_tracks()
                self.apply_local()
        elif route_key:
            p.replace_session(quality=quality, tracks=tracks,
                              caps=p._route_caps, route_key=route_key, hdr_base=hdr_base)
            return True
        elif (quality != p.quality or hdr_base != p.hdr_base
              or any(getattr(p, k) != v for k, v in tracks.items())):
            p.replace_session(quality=quality, tracks=tracks, hdr_base=hdr_base)

    def track(self, kind, value):
        p = self.player
        tracks = p.mpv.get("track-list", [])
        if kind == "audio" and p.mode != "direct" and not p.split_audio_group:
            # A muxed HLS playlist can expose only its current programme.
            # Reselecting it neither changes the audio nor identifies a source index.
            audio = [t for t in tracks if t.get("type") == "audio"]
            if (len(audio) == 1 and audio[0].get("id") == int(value)
                    and audio[0].get("selected") and not audio[0].get("external")):
                return
        selected = source_index(kind, int(value), tracks, p.decision,
                                p.mode == "direct", p.split_audio_group, self.attachments)
        rows = p.decision.get("audio" if kind == "audio" else "subtitles") or []
        track = next((t for t in rows if t.get("index") == selected), None)
        if selected is None or (selected != -1 and not track):
            self.unmapped.add(kind)
            p.chrome_error = "Local track only · No matching library track"
            return
        self.unmapped.discard(kind)
        self.picked.add("subtitle" if kind == "sub" else kind)
        if selected == -1 and p.burn is not None:
            p.replace_session(tracks={"subtitle": -1}, updates={"subtitle": -1})
            return
        if kind == "audio":
            p.audio = p.requested_audio = selected
            self.save(audio=track_ref(track))
        else:
            p.subtitle = selected
            p.captions_settled.add(selected)  # mpv is showing the picked track already
            p.plan_subtitle()
            self.save(subtitle=-1 if selected == -1 else track_ref(track))

    def action(self, name, value):
        p = self.player
        if not p.started or p.loading or p.changing or self.edition_change:
            p.chrome_error = "Wait for playback to start"
            return
        p.chrome_error = None
        if not self.current():
            self.refresh = True
            p.chrome_error = "Output changed · Select again on the new output"
            return
        if name in ("audio", "sub") and (value == "-1" or value.isascii() and value.isdigit() and len(value) <= 9):
            self.track(name, value)
        elif name == "edition" and value in map(str, self.editions) and int(value) != self.edition:
            p.progress("seek")
            if self.original_edition_option is None:
                self.original_edition_option = p.mpv.get("edition", "auto")
            # mpv reopens the file with its current --start. A shorter cut
            # could otherwise reach EOF before we can seek to its own resume.
            p.mpv.set("start", "0")
            p.mpv.set("edition", int(value))
            # The position just saved belongs only to the previous cut.
            p.last_position_ms = None
            self.edition_change = True
            p.awaiting_file = True
            p.loading = True
            self.unmapped.clear()
            p.audio = p.requested_audio = self.handoff_audio
            p.subtitle = self.handoff_sub
            p.apply_policy_defaults()
            p.plan_subtitle()
        elif name == "reset" and value == "all":
            clear = {k: None for k in self.choices.values if k != "resume"}
            if self.editions:
                p.audio = p.requested_audio = self.handoff_audio
                p.subtitle = self.handoff_sub
                p.apply_policy_defaults()
                p.plan_subtitle()
                if p.subtitle is None:
                    p.mpv.set("sid", "auto")
                if p.audio is None:
                    p.mpv.set("aid", "auto")
                p.select_tracks()
                if not p.chrome_error:
                    self.unmapped.clear()
            elif (self.unmapped or p.quality != "auto" or p.hdr_base
                  or "audio" in clear or "subtitle" in clear):
                p.replace_session(quality="auto", tracks={"audio": self.handoff_audio,
                                  "subtitle": self.handoff_sub}, updates=clear, reset_tracks=True,
                                  hdr_base=False)
                return
            if p.hdr_base:
                p.replace_session(hdr_base=False, updates=clear, reset_tracks=True)
                return
            self.save(**clear)
            self.apply_local()
        elif name == "brightness":
            self.read_output()
            row = next((c for c in self.output if c.get("id") == value), None)
            if not row or row.get("reason"):
                p.chrome_error = row["reason"] if row else "Unknown output"
                return
            self.set_local(name, None if value == "auto" else value)
            self.save(brightness=value)
            self.read_output()
        elif name == "range":
            row = next((c for c in self.range_rows() if c.get("id") == value), None)
            if not row or row.get("reason"):
                p.chrome_error = row["reason"] if row else "Unknown output"
                return
            hdr_base = value == "hdr10plus"
            if hdr_base and p.mode == "direct" and not p.can_drop_dolby_vision():
                p.chrome_error = "Needs Cinema’s DV renderer"
                return
            if hdr_base == p.hdr_base:
                self.save(range=value if hdr_base else None)
                return
            p.replace_session(hdr_base=hdr_base, updates={"range": value if hdr_base else None})
        elif name in ("zoom", "audio_delay", "sub_delay") and value in ("reset", "+", "-"):
            target = None
            if value != "reset":
                default = p.preferences.defaults[name] or 0
                current = self.choices.values.get(name, default)
                limit = 2 if name == "zoom" else 60
                target = max(-limit, min(limit, round(current + (0.1 if value == "+" else -0.1), 3)))
            self.set_local(name, target)
            self.save(**{name: target})
