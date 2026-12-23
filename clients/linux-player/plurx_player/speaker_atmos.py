"""Select a source-bound speaker render and preserve the original mpv track.

Direct Play pins the source through its byte URL. An HLS session is pinned by
the server at create: its route answers the render rebased to the session's
achieved origin, so mpv's timeline zero is the render's first sample. Either
version stops matching when the source (or the origin) changes; a 404 then
means ordinary audio, never an mpv audio delay.
"""

import re
from urllib.parse import parse_qsl, quote, urlencode, urlsplit, urlunsplit

from .api import ApiError
from .audio_route import ROG_SPEAKER_SINK as SINK
from .mpv import MpvError


# The HLS discovery blocks each session load; it reads only owner-local state.
SESSION_DISCOVERY_TIMEOUT = 0.5


class SpeakerAtmos:
    def __init__(self, mpv, http, file_id, log):
        self.mpv, self.http, self.file_id, self.log = mpv, http, file_id, log
        self.external = self.original = self.restore_device = None
        self.reset()

    def reset(self):
        self.asset = self.pin = self.source_aid = None
        # The codecs the original mpv track may carry: the source's own object
        # codecs in Direct Play; the session's delivered codec in HLS.
        self.codecs, self.auth, self.single_audio = ("truehd", "eac3"), True, False
        self.attempted = self.failed = False

    @staticmethod
    def _source_is_object(decision, source_audio):
        for offset, track in enumerate(decision.get("audio") or []):
            if (isinstance(track, dict) and type(source_audio) is int and source_audio >= 0
                    and track.get("index") == source_audio and track.get("codec") in ("truehd", "eac3")):
                return offset
        return None

    def prepare_session(self, route, decision, source_audio, session):
        """Bind this HLS session's own render; a replacement must call this again.

        The session presents one muxed soundtrack (mpv track 1) whose codec is
        the session's delivered audio, not necessarily the source's. The render
        always comes from the selected source track, which the server proves
        is the session's own before it answers.
        """
        if (route.speaker_atmos_sink != SINK or not isinstance(decision, dict) or not isinstance(session, dict)
                or decision.get("declared_offset_ms") not in (None, 0)
                or self._source_is_object(decision, source_audio) is None):
            return
        delivered = session.get("delivered_audio")
        action = delivered.get("action") if isinstance(delivered, dict) else None
        codec = action.get("codec") if isinstance(action, dict) and action.get("kind") in ("copy", "encode") else None
        sid = session.get("session_id")
        if not isinstance(codec, str) or not codec or not isinstance(sid, str) or not sid:
            return
        try:
            if self.mpv.get("audio-device") not in ("auto", f"pipewire/{SINK}"):
                return
            path = f"/api/v1/hls/{quote(sid, safe='')}/speaker-atmos/{source_audio}"
            # The session id is the credential, as for every per-session route.
            # Every session load (replacements included) waits on this owner-
            # local lookup, so it is bounded tightly; a miss is ordinary audio.
            status, response = self.http.request("GET", path, auth=False, timeout=SESSION_DISCOVERY_TIMEOUT)
        except ApiError:
            return
        version = response.get("version") if isinstance(response, dict) else None
        if status != 200 or not isinstance(version, str) or re.fullmatch(r"[a-f0-9]{64}", version) is None:
            return
        self.source_aid, self.codecs, self.auth, self.single_audio = 1, (codec,), False, True
        self.asset = f"{path}/{version}"

    def prepare_direct(self, url, route, decision, source_audio):
        if (route.speaker_atmos_sink != SINK or not isinstance(decision, dict)
                or decision.get("declared_offset_ms") not in (None, 0)):
            return url
        offset = self._source_is_object(decision, source_audio)
        if offset is None:
            return url
        try:
            if self.mpv.get("audio-device") not in ("auto", f"pipewire/{SINK}"):
                return url
            path = f"/api/v1/files/{self.file_id}/speaker-atmos/{source_audio}"
            status, response = self.http.request("GET", path, timeout=2.0)
        except ApiError:
            return url
        version = response.get("version") if isinstance(response, dict) else None
        if status != 200 or not isinstance(version, str) or re.fullmatch(r"[a-f0-9]{64}", version) is None:
            return url
        parts = urlsplit(url)
        query = parse_qsl(parts.query, keep_blank_values=True)
        if any(key == "speaker_source" for key, _ in query):
            return url
        self.pin, self.source_aid = version, offset + 1
        self.asset = f"{path}/{version}"
        query.append(("speaker_source", version))
        return urlunsplit(parts._replace(query=urlencode(query)))

    def follow(self, route):
        if not self.asset or (self.failed and self.external is None and self.restore_device is None):
            return
        if route.speaker_atmos_sink != SINK:
            if self.detach() and not self.failed:
                self.attempted = False
            return
        try:
            device = self.mpv.get("audio-device")
            target = f"pipewire/{SINK}"
            if self.failed or device not in ("auto", target):
                self.detach()
                if not self.failed:
                    self.attempted = False
                return
            if self.attempted:
                return
            self.attempted = True
            tracks = self.mpv.get("track-list") or []
            internal = [track for track in tracks if track.get("type") == "audio" and not track.get("external")]
            if self.single_audio and len(internal) != 1:
                return
            normal = [track for track in internal if track.get("selected")
                      and track.get("id") == self.source_aid and track.get("codec") in self.codecs]
            if len(normal) != 1:
                return
            self.original = normal[0]["id"]
            known_ids = {track.get("id") for track in tracks if track.get("type") == "audio"}
            url = self.http.url(self.asset)
            self.mpv.command("audio-add", url, "auto", "Atmos on built-in speakers")
            added = [track for track in (self.mpv.get("track-list") or [])
                     if track.get("type") == "audio" and track.get("external")
                     and track.get("id") not in known_ids and track.get("external-filename") == url]
            if len(added) != 1:
                return
            item = added[0]
            self.external = item["id"]
            if (item.get("codec"), item.get("demux-channel-count"), item.get("demux-samplerate")) != ("pcm_f32le", 2, 48000):
                self.fallback()
                return
            if device == "auto" and route.sink != SINK:
                self.restore_device = device
                self.mpv.set("audio-device", target)
            self.mpv.set("aid", self.external)
            self.log("speaker Atmos: selected object-rendered stereo")
        except MpvError:
            self.fallback()

    def seek(self):
        if self.external is None or self.mpv.get("aid") != self.external:
            return
        try:
            status, _ = self.http.request("HEAD", self.asset, auth=self.auth, timeout=2.0)
        except ApiError:
            status = 0
        if status != 200:
            self.fallback()

    def on_media_error(self, prefix, level):
        if (self.external is not None and level in ("fatal", "error")
                and prefix.split("/", 1)[0] in ("ffmpeg", "demux", "ad")
                and self.mpv.get("aid") == self.external):
            self.fallback()

    def fallback(self):
        if not self.failed:
            self.log("speaker Atmos: regular audio fallback")
        self.failed = True
        self.detach()

    def detach(self):
        """Retry interrupted restoration without forgetting either owned property."""
        if self.restore_device is not None:
            try:
                if self.mpv.command("get_property", "audio-device") == f"pipewire/{SINK}":
                    self.mpv.set("audio-device", self.restore_device)
                self.restore_device = None
            except MpvError:
                pass
        if self.external is not None:
            try:
                if self.mpv.command("get_property", "aid") == self.external:
                    self.mpv.set("aid", self.original)
                self.mpv.command("audio-remove", self.external)
                self.external = self.original = None
            except MpvError:
                pass
        return self.restore_device is None and self.external is None
