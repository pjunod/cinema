"""Select a source-bound speaker render and preserve the original mpv track."""

import re

from .api import ApiError
from .mpv import MpvError

from .audio_route import ROG_SPEAKER_SINK as SINK


class SpeakerAtmos:
    def __init__(self, mpv, http, file_id, log):
        self.mpv = mpv
        self.http = http
        self.file_id = file_id
        self.log = log
        self.reset()

    def reset(self):
        self.attempted = False
        self.original = None
        self.external = None
        self.restore_device = None

    def follow(self, route, decision, source_audio):
        audio = decision.get("audio") if isinstance(decision, dict) else None
        for offset, track in enumerate(audio or []):
            if (isinstance(track, dict) and type(source_audio) is int and source_audio >= 0
                    and track.get("index") == source_audio and track.get("codec") in ("truehd", "eac3")):
                source_aid = offset + 1
                break
        else:
            return
        if decision.get("declared_offset_ms") not in (None, 0):
            return
        try:
            device = self.mpv.get("audio-device")
            target = f"pipewire/{SINK}"
            if route.speaker_atmos_sink != SINK or device not in ("auto", target):
                self.detach()
                return
            if self.attempted:
                return
            self.attempted = True
            path = f"/api/v1/files/{self.file_id}/speaker-atmos/{source_audio}"
            tracks = self.mpv.get("track-list") or []
            normal = [track for track in tracks if track.get("type") == "audio" and track.get("selected")
                      and not track.get("external") and track.get("id") == source_aid
                      and track.get("codec") in ("truehd", "eac3")]
            if len(normal) != 1:
                return
            self.original = normal[0]["id"]
            known_ids = {track.get("id") for track in tracks if track.get("type") == "audio"}
            status, asset = self.http.request("GET", path, timeout=2.0)
            version = asset.get("version") if isinstance(asset, dict) else None
            if status != 200 or not isinstance(version, str) or re.fullmatch(r"[a-f0-9]{64}", version) is None:
                return
            url = self.http.url(f"{path}/{version}")
            self.mpv.command("audio-add", url, "auto", "Atmos on built-in speakers")
            added = [track for track in (self.mpv.get("track-list") or [])
                     if track.get("type") == "audio" and track.get("external")
                     and track.get("id") not in known_ids and track.get("external-filename") == url]
            if len(added) != 1:
                return
            item = added[0]
            self.external = item["id"]
            if (item.get("codec"), item.get("demux-channel-count"), item.get("demux-samplerate")) != ("pcm_f32le", 2, 48000):
                self.detach()
                self.attempted = True
                return
            if device == "auto" and route.sink != SINK:
                self.restore_device = device
                self.mpv.set("audio-device", target)
            self.mpv.set("aid", self.external)
            self.log("speaker Atmos: selected object-rendered stereo")
        except (ApiError, MpvError):
            try:
                self.detach()
                self.attempted = True
            except MpvError:
                pass
            self.log("speaker Atmos: regular audio fallback")

    def detach(self):
        if self.external is not None:
            if self.mpv.get("aid") == self.external:
                self.mpv.set("aid", self.original)
            self.mpv.command("audio-remove", self.external)
        if self.restore_device is not None and self.mpv.get("audio-device") == f"pipewire/{SINK}":
            self.mpv.set("audio-device", self.restore_device)
        self.reset()
