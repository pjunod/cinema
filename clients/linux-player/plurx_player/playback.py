"""One handed-off playback: decision, session, mpv, heartbeats, teardown.

docs/clients/LINUX-PLAYER-PLAN.md section 4.2, steps 2 to 7. Positions sent
to the server are always mpv's playback time plus the session's
``media_origin_ms``: mpv's timeline starts at the session origin, and this
is the one place the origin is added.
"""

import json
import re
import subprocess
import urllib.parse
import uuid
from dataclasses import dataclass
from concurrent.futures import Future
from threading import Thread

from .caps import MUXED_AUDIO_ENTRIES, control_capabilities
from .audio_route import NO_ROUTE
from .api import ApiError, error_text
from .mpv import CLOSED, MpvClosed, MpvError, audio_driver_for
from .speaker_atmos import SpeakerAtmos
from .badges import HDR_DISPLAY_TARGETS, NATIVE_MAPPER, video_facts
from .output_chain import output_chain
from .captions import CaptionFiles
from .scrub import ScrubPreviews
from .cinema import context as cinema_context, display_title, quality_choices
from .title_controls import OUTPUT_SETTLE_S, TitleControls
from .title_choices import embedded_ids

PROTOCOL = "plurx-playback-control-v1"
# The create "not yet" ladder every plurx client shares
# (docs/clients/PLAYBACK-SURFACE-CONTRACT.md §3.3, `create_503_not_yet`;
# the web's CREATE_RETRY, Apple's and Android's CreateRetry). A 503 with one
# of these codes means "this server cannot start it yet", such as a rolling
# copy waiting for the previous producer's capacity to come back: re-post
# the same request after each step, never past the deadline from the first
# attempt. tests/test_launcher.py checks these against the contract fixture.
CREATE_RETRY_BACKOFF_MS = (1_000, 2_000, 4_000)
CREATE_RETRY_DEADLINE_MS = 60_000
# What is left of the viewer's start, sent on every opening create so the
# server can bound its own hold (crates/plurxd-http/src/http/hls/create.rs,
# startup_allowance); a hold is at most 10 s, so the socket waits longer.
STARTUP_REMAINING_HEADER = "X-Plurx-Startup-Remaining-Ms"
CREATE_TIMEOUT_S = 15
CREATE_NOT_YET_CODES = frozenset({
    "startup_timeout",
    "media_owner_transition",
    "vod_index_pending",
    "vod_engine_unattested",
    "transcode_capacity_pending",
    "media_session_overloaded",
    "quality_catalog_unavailable",
})
# A caption track still on its way after this long is mentioned to the viewer.
CAPTION_NOTICE_S = 3


class CreateLadder:
    """One start's ladder: every create of that start shares its deadline and rungs.

    Like the other clients' createRetryStep, the deadline is absolute from the
    first attempt and checked twice: for time already spent, and for a retry
    that could only begin past it.
    """

    def __init__(self, now):
        self.first = now
        self.retries = 0
        self.reason = None

    def remaining_ms(self, now):
        return max(0, round(CREATE_RETRY_DEADLINE_MS - max(0.0, now - self.first) * 1000))

    def next_delay_ms(self, now):
        spent = max(0.0, now - self.first) * 1000
        if spent >= CREATE_RETRY_DEADLINE_MS:
            self.reason = "deadline"
            return None
        if self.retries >= len(CREATE_RETRY_BACKOFF_MS):
            self.reason = "ladder_spent"
            return None
        delay = CREATE_RETRY_BACKOFF_MS[self.retries]
        if spent + delay >= CREATE_RETRY_DEADLINE_MS:
            self.reason = "deadline"
            return None
        self.retries += 1
        return delay
# How close to the end of what a growing session has produced a seek may land
# before mpv would stall waiting for the encoder.
SEEK_MARGIN_MS = 2000
# The mapper is whatever libplacebo reports. M5's build is expected to log
# "plurx mapper: <name>"; a bare "CM vX" from libplacebo is also accepted.
EXPLICIT_MAPPER = re.compile(r"plurx mapper:\s*(.+?)\s*$")
BARE_MAPPER = re.compile(r"\b((?:closed-form )?CM v\d+(?:\.\d+)*)\b")

# The shared renderer emits this only after a valid mapped texture. The VO's
# public target property describes its signal encoding, not this physical fit.
_DV_NUMBER = r"[-+]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][-+]?\d+)?"
NATIVE_TARGET = re.compile(
    rf"automatic DV physical target {_DV_NUMBER}\.\.(?P<peak>{_DV_NUMBER}) nits; "
    rf"encoding {_DV_NUMBER}\.\.{_DV_NUMBER}; reference {_DV_NUMBER}; "
    rf"PQ transport gain {_DV_NUMBER} -> signal {_DV_NUMBER}\.\.{_DV_NUMBER}; "
    r"generation (?P<generation>\d{1,20})")
NATIVE_TARGET_STATE = "native-dovi-target-state"
# A labelled mpv video filter that reads a Dolby Vision file as its
# HDR10-compatible base, keeping the base's own HDR10+ side data.
HDR_BASE_FILTER = "@plurx-hdr-base:format:dolbyvision=no"
HLS_ATTRIBUTE = re.compile(r'(?:^|,)([A-Z0-9-]+)=("[^"]*"|[^,]+)')
SPLIT_CHILD = re.compile(r'([a-z]+)/[0-9a-f]{64}/index\.m3u8')
# How long the PipeWire route must hold still before its claim is compared:
# a receiver handshake or a default-sink switch arrives as a burst of updates.
ROUTE_SETTLE_S = 1.0
ROUTE_REOPEN_FAILED = "The new audio output needs a new stream, which could not start; kept the current one"


def claim_key(caps):
    """A canonical spelling of a caps document, for equality and refusal memory."""
    return json.dumps(caps, sort_keys=True, separators=(",", ":"))


def route_reopen_action(*, installed_caps, route_caps, session_id, mode, ready, in_flight, refused):
    """The refusal key of a session replacement a settled route calls for, else None.

    Only a route-dependent claim is ever offered (``route_caps`` is None
    otherwise). A replacement is due when the route's caps differ from those
    the playing session was created with, playback is steady (``ready``), no
    replacement is in flight, the session is a server session (direct play
    has nothing to renegotiate), and the server has not already refused this
    claim for this session.
    """
    if route_caps is None or not ready or in_flight or mode == "direct" or not session_id:
        return None
    current = claim_key(route_caps)
    if current == claim_key(installed_caps):
        return None
    key = f"{session_id}|{current}"
    return None if key == refused else key


@dataclass(frozen=True)
class SplitAudioGroup:
    names: dict[str, int]
    default: int


def split_audio_group(master):
    """Associate only unique, referenced rendition names with source IDs."""
    audio = {}
    defaults = []
    variants = []
    for line in master.splitlines():
        if line.startswith("#EXT-X-MEDIA:"):
            attrs = {key: value.strip('"') for key, value in HLS_ATTRIBUTE.findall(line.partition(":")[2])}
            if attrs.get("TYPE") != "AUDIO":
                continue
            uri = SPLIT_CHILD.fullmatch(attrs.get("URI", ""))
            stable = re.fullmatch(r"a(0|[1-9][0-9]{0,3})", attrs.get("STABLE-RENDITION-ID", ""))
            name, group = attrs.get("NAME"), attrs.get("GROUP-ID")
            if not uri or uri[1] != "audio" or not stable or not name or not group or name in audio:
                return None
            index = int(stable[1])
            audio[name] = (index, group)
            if attrs.get("DEFAULT") == "YES":
                defaults.append(index)
        elif line.startswith("#EXT-X-STREAM-INF:"):
            attrs = {key: value.strip('"') for key, value in HLS_ATTRIBUTE.findall(line.partition(":")[2])}
            variants.append(attrs.get("AUDIO"))
        elif line and not line.startswith("#") and variants:
            uri = SPLIT_CHILD.fullmatch(line)
            if not uri or uri[1] != "video":
                return None
    groups = {group for _, group in audio.values()}
    if len(groups) != 1 or set(variants) != groups or len({idx for idx, _ in audio.values()}) != len(audio):
        return None
    if len(defaults) != 1:
        return None
    return SplitAudioGroup({name: idx for name, (idx, _) in audio.items()}, defaults[0])



@dataclass
class Timing:
    control_s: float = 5.0
    progress_s: float = 10.0
    tick_s: float = 0.25
    stop_osd_s: float = 3.0


class ServerStop(Exception):
    """The server ended this playback (control 404/410) or revoked access (401)."""


class PlaybackError(Exception):
    """This playback cannot continue; the message is for the viewer."""


class RouteSuperseded(PlaybackError):
    """The output changed during preparation. The server did not refuse it."""


class NoVideoWindow(PlaybackError):
    """mpv has no window to show the message in, so the launcher's dialog says it."""


def _track(value):
    return value if isinstance(value, int) and not isinstance(value, bool) else None


def _number(value):
    return value if isinstance(value, (int, float)) and not isinstance(value, bool) else None


def _float(text):
    try:
        value = float(text)
    except (TypeError, ValueError):
        return None
    return value if value == value and abs(value) != float("inf") else None


class Playback:
    def __init__(self, http, mpv, handoff, caps, clock, sleep, timing=None, log=None, preferences=None,
                 routes=None, caps_for=None, pipewire_output=False, audio_driver="",
                 output_chain=output_chain, picture=None):
        self.http = http
        # Picture output for Cinema's settings: {"active": "desktop"|"tv",
        # "connector": str|None, "reason": why the television route is not
        # available (None when it is), "fallback": why a chosen television
        # route was not used this time}. See tv_route.py.
        self.picture = dict(picture or {"active": "desktop", "connector": None,
                                        "reason": "Not checked", "fallback": None})
        self.mpv = mpv
        self.caps = caps
        self.routes = routes
        self.output_chain = output_chain
        # The launcher supplies the current renderer’s route-to-caps function.
        self.caps_for = caps_for
        self._route_seen = None
        self._route_seen_at = None
        self._route_caps = None
        self.route_refused = None
        self.audio_spdif = None
        # mpv's ao as last applied (None after a failed set) and whether this
        # mpv has PipeWire output; see mpv.audio_driver_for.
        self.pipewire_output = pipewire_output
        self.audio_driver = audio_driver
        self.clock = clock
        self.sleep = sleep
        self.timing = timing or Timing()
        self.log = log or (lambda message: None)
        self.file_id = handoff["file_id"]
        self.speaker_atmos = SpeakerAtmos(mpv, http, self.file_id, self.log)
        self.speaker_atmos_unpinned = False
        self.item_id = _track(handoff.get("item_id"))
        self.start_ms = max(0, _track(handoff.get("start_ms")) or 0)
        self.audio = _track(handoff.get("audio"))
        # What the viewer asked for. self.audio becomes the effective track
        # (the server's default when this is None); only an explicit pick is
        # sent back to the server, so an untouched picker changes no plan.
        self.requested_audio = self.audio
        self.subtitle = _track(handoff.get("subtitle"))
        # One playback_id for the whole run: a re-created session supersedes
        # its own predecessor and nobody else's (API.md section 9.1).
        self.playback_id = f"plurx-player:{uuid.uuid4()}"
        self.client_instance_id = str(uuid.uuid4())
        self.sequence = 0
        self.control_binding = None
        self.decision = None
        self.delivery = None
        self.mode = None
        self.method = None
        self.session = None
        self.origin_ms = 0
        self.sidecar = None
        self.burn = None
        self.notice = None
        self.started = False
        self.loading = False
        self.awaiting_start = False
        self.entry_id = None
        self.ended = False
        self.paused = False
        self.seeking = False
        self.last_position_ms = None
        self.opening_target_ms = None
        self.mapper = None
        self._video_published = None
        self.physical_target_nits = None
        self.physical_target_generation = None
        self.tone_mapping_session = None
        self.tone_mapping_status_session = None
        self._tone_mapping_probe = None
        self.mapper_logged = False
        # mpv's fatal "Error opening/initializing the ... (--vo) device" line.
        self.vo_failed = False
        self.facts = None
        self.failure = None
        self.stopped_by_server = None
        self.recreations = 0
        self._auth_header = False
        self.preferences = preferences
        self.autoplay_next = preferences.autoplay_next if preferences else True
        self.context = None
        self.next_handoff = None
        self.quality = "auto"
        # The viewer's "HDR10+ (authored)" choice, asked of the server as
        # overrides.compatible_hdr_base; the decision says what plays.
        self.hdr_base = False
        self.hdr_base_filter = False
        # mpv's last display-names notification, once mpv accepts observing it.
        self.displays_observed = self.displays_known = False
        self.displays_seen = None
        self.title = TitleControls(self, handoff)
        self.scrub = ScrubPreviews(http, mpv, self.file_id, clock, self.log)
        # Tracks this stream has already been given, was refused, or shows itself.
        self.captions_settled = set()
        self.captions_asked_at = None
        self.captions = CaptionFiles(http, mpv, clock, self.log)
        self.awaiting_file = False
        self.changing = False
        self.chrome_error = None
        self.chrome_revision = 0
        self.eof_handled = False
        self.stream_error = None
        self.pending_quality = None
        self.split_audio_probe = None
        self.split_audio_group = None
        self.split_audio_pin_requested = False
        self.observed_split_audio = None
        self.deferred_film_seek = None
        self._seed_context = handoff.get("cinema_context")

    # -- the server ---------------------------------------------------------

    def _call(self, method, path, body=None, auth=True, timeout=None, headers=None):
        status, payload = self.http.request(method, path, body, auth=auth, timeout=timeout, headers=headers)
        if status == 401 and auth:
            raise ServerStop("Signed out of plurx: playback stopped")
        return status, payload

    def _create(self, url, body, ladder=None):
        """POST a session create; while opening, take the shared "not yet" ladder."""
        if ladder is None:
            # Seeks and quality or audio changes keep their own handling, as
            # on the other clients: the ladder belongs to the start.
            return self._call("POST", url, body)
        while True:
            # The server holds a create at most 10 s, and less when the viewer
            # has less of its start left; it answers startup_timeout so the
            # re-post joins the same owner. The socket waits past that hold.
            status, created = self._call(
                "POST", url, body, timeout=CREATE_TIMEOUT_S,
                headers={STARTUP_REMAINING_HEADER: str(ladder.remaining_ms(self.clock()))})
            code = created.get("code") if isinstance(created, dict) else None
            if status != 503 or code not in CREATE_NOT_YET_CODES:
                return status, created
            delay_ms = ladder.next_delay_ms(self.clock())
            if delay_ms is None:
                self.log(f"the server was not ready to start the stream ({code}); "
                         f"create retries exhausted ({ladder.reason})")
                raise PlaybackError("plurx could not start the stream: the server was not ready "
                                    f"within {CREATE_RETRY_DEADLINE_MS // 1000} s. Try again shortly.")
            self.log(f"the server cannot start the stream yet ({code}); retrying in {delay_ms // 1000} s")
            self.sleep(delay_ms / 1000)
            if self.mpv.closed:
                # The viewer left while the start waited: admit nothing more.
                raise PlaybackError("plurx Player closed while the stream was starting")

    def apply_audio_route(self, route):
        """Set mpv's driver and local codec policy, remembering each after acknowledgment."""
        driver = audio_driver_for(route, self.pipewire_output)
        if driver != self.audio_driver:
            # Before audio-spdif, so the codec policy reopens on this driver.
            try:
                self.mpv.set("ao", driver)
            except MpvError as error:
                if self.audio_driver is not None:
                    self.log(f"ao: {error}")  # Once; each follow retries.
                self.audio_driver = None
            else:
                self.audio_driver = driver
        codecs = route.mpv_audio_spdif
        try:
            self.mpv.set("audio-spdif", codecs)
        except MpvError as error:
            # A timed-out IPC command may still have reached mpv.
            self.audio_spdif = None
            self.log(f"audio-spdif: {error}")
        else:
            self.audio_spdif = codecs

    def follow_audio_route(self):
        """Follow the current route while retaining the playing track."""
        if self.routes is None or not self.started or self.loading:
            return
        current = self.routes.current
        if current.speaker_atmos_sink is None:
            self.speaker_atmos.follow(current)
        if (current.mpv_audio_spdif != self.audio_spdif
                or audio_driver_for(current, self.pipewire_output) != self.audio_driver):
            # mpv updates its decoder from this option. Reselecting the track
            # would flush audio and can trigger an HLS refresh seek.
            self.apply_audio_route(current)
        if current.speaker_atmos_sink is not None:
            self.speaker_atmos.follow(current)

    def follow_route_claim(self):
        """Replace the session once a settled route changes this player's claim."""
        if self.caps_for is None or self.routes is None:
            return
        route, now = self.routes.current, self.clock()
        if route != self._route_seen:
            self._route_seen, self._route_seen_at, self._route_caps = route, now, None
            return
        if now - self._route_seen_at < ROUTE_SETTLE_S:
            return
        if self._route_caps is None:
            self._route_caps = self.caps_for(route)
        if self.mode == "direct" and not self.changing and self.pending_quality is None:
            # mpv already follows the output locally. A later quality
            # change must negotiate with the settled route on its first try.
            self.caps = self._route_caps
            return
        key = route_reopen_action(
            installed_caps=self.caps, route_caps=self._route_caps,
            session_id=(self.session or {}).get("session_id"), mode=self.mode,
            ready=self.started and not self.loading and self.next_handoff is None,
            in_flight=self.changing or self.pending_quality is not None, refused=self.route_refused)
        if key is not None:
            # The picture and its equipment can still be moving with the sound.
            # One replacement, once they settle; never wait for them forever.
            if (now - self._route_seen_at < ROUTE_SETTLE_S + 2 * OUTPUT_SETTLE_S
                    and self.title.settling()):
                return
            self.log("the audio output route changed this player's claim; replacing the session")
            if not self.title.restore(route_key=key):
                self.replace_session(caps=self._route_caps, route_key=key)

    def decide(self):
        force = self.quality if self.quality in ("auto", "original") else "transcode"
        query = [f"force={force}", "transport=mpv"]
        if self.audio is not None:
            query.append(f"audio={self.audio}")
        if self.subtitle is not None:
            query.append(f"subtitle={self.subtitle}")
        try:
            request = {"caps": self.caps}
            if self.hdr_base:
                request["overrides"] = {"compatible_hdr_base": True}
            status, body = self._call("POST", f"/api/v1/files/{self.file_id}/decision?{'&'.join(query)}",
                                      request)
        except ApiError as error:
            raise PlaybackError(f"Could not reach plurx: {error}") from None
        if status != 200 or not isinstance(body, dict) or not isinstance(body.get("delivery"), dict):
            raise PlaybackError(f"plurx could not plan this playback: {error_text(body, f'HTTP {status}')}")
        mode = body["delivery"].get("mode")
        if mode not in ("direct", "remux", "transcode"):
            raise PlaybackError(f"plurx planned a delivery this player does not know: {mode!r}")
        self.decision, self.delivery, self.mode = body, body["delivery"], mode
        self.method = body.get("method") if isinstance(body.get("method"), str) else None
        self.apply_policy_defaults()

    def apply_policy_defaults(self):
        """A picker left on Default (null in the handoff) takes the server's choice.

        The decision names it as the browser reads it: `selection` (present
        when audio= or subtitle= was sent) carries the effective
        audio_index/subtitle_index, otherwise the `default: true` track in
        audio[]/subtitles[] (crates/plurxd/src/http/stream.rs). Only a text
        default subtitle is taken: it becomes a sidecar. A bitmap default
        would need a burn the decision did not plan, so it is left off.
        """
        selection = self.decision.get("selection") if isinstance(self.decision.get("selection"), dict) else None

        def default_of(tracks):
            for track in tracks if isinstance(tracks, list) else []:
                if isinstance(track, dict) and track.get("default") is True:
                    return _track(track.get("index"))
            return None

        if self.audio is None:
            self.audio = _track(selection.get("audio_index")) if selection is not None \
                else default_of(self.decision.get("audio"))
        if self.subtitle is None:
            chosen = _track(selection.get("subtitle_index")) if selection is not None \
                else default_of(self.decision.get("subtitles"))
            tracks = self.decision.get("subtitles") or []
            track = next((t for t in tracks if isinstance(t, dict) and t.get("index") == chosen), None)
            if chosen is not None and chosen >= 0 and track is not None and track.get("text"):
                self.subtitle = chosen

    def plan_subtitle(self):
        self.sidecar = self.burn = self.notice = None
        if self.subtitle is None or self.subtitle < 0:
            return
        tracks = self.decision.get("subtitles") or []
        track = next((t for t in tracks if isinstance(t, dict) and t.get("index") == self.subtitle), None)
        if track is None:
            self.notice = "The chosen subtitle is not available"
        elif track.get("text"):
            # Cues are on the absolute source timeline; mpv's starts at the
            # session origin, so the track is shifted by -origin (on_file_loaded).
            self.sidecar = f"/api/v1/files/{self.file_id}/subs/{self.subtitle}"
        elif self.mode != "direct":
            self.burn = self.subtitle

    def muxed_source_audio_codec(self):
        # Split playback preserves the in-player soundtrack picker. Native FEL
        # conversion also owns its transport selection.
        if (self.mode != "remux" or self.burn is not None
                or self.audio is None or self.audio < 0
                or self.decision.get("convert_dolby_vision") is not False):
            return None
        tracks = self.decision.get("audio")
        if not isinstance(tracks, list) or len(tracks) != 1:
            return None
        track = tracks[0]
        if not isinstance(track, dict) or track.get("index") != self.audio:
            return None
        codec = track.get("codec")
        entry = MUXED_AUDIO_ENTRIES.get(codec) if isinstance(codec, str) else None
        if entry and entry in self.caps.get("hls_audio_sample_entries", ()):
            return codec
        return None

    def create_session(self, start_ms, *, opening=False):
        # Every session opened by this controller is consumed by the selected mpv.
        body = {"playback_id": self.playback_id, "request_id": str(uuid.uuid4()), "caps": self.caps,
                "start": round(max(0, start_ms) / 1000, 3), "presentation": "vod",
                "transport": "mpv"}
        if self.requested_audio is not None:
            body["audio"] = self.requested_audio
        if self.mode == "remux":
            body.update(copy=True, aac=bool(self.delivery.get("aac")),
                        preserve_dolby_vision=bool(self.delivery.get("preserve_dolby_vision")))
        else:
            body["quality_auto"] = self.quality == "auto"
            if self.quality.isdigit():
                body["height"] = int(self.quality)
        if self.burn is not None:
            body["subtitle_burn"] = self.burn
        ladder = CreateLadder(self.clock()) if opening else None
        try:
            url = self.delivery.get("sessions_url")
            muxed_codec = self.muxed_source_audio_codec()
            if muxed_codec:
                status, created = self._create(url, {**body, "audio": self.audio, "split_audio": False}, ladder)
                if status in (200, 201) and isinstance(created, dict) and created.get("session_id"):
                    delivery = created.get("delivered_audio")
                    action = delivery.get("action") if isinstance(delivery, dict) else None
                    if (isinstance(action, dict) and action.get("kind") == "copy" and action.get("codec") == muxed_codec
                            and created.get("playlist_url")):
                        # The track `delivered_audio` was answered for (badges.audio_facts).
                        created["opened_audio"] = self.audio
                        return created
                    # Older servers can accept the transport but encode the
                    # soundtrack. Reuse their ordinary split selection.
                    self.delete_session(created)
                elif status not in (400, 422):
                    raise PlaybackError(f"plurx could not start the stream: {error_text(created, f'HTTP {status}')}")
                body["request_id"] = str(uuid.uuid4())
            status, created = self._create(url, body, ladder)
            if status == 422 and self.burn is not None and not self.changing:
                self.burn = None
                body.pop("subtitle_burn")
                body["request_id"] = str(uuid.uuid4())
                self.notice = "This image subtitle cannot be burned into HDR; playing without it"
                status, created = self._create(url, body, ladder)
        except ApiError as error:
            raise PlaybackError(f"Could not start the stream: {error}") from None
        if status not in (200, 201) or not isinstance(created, dict) \
                or not created.get("session_id") or not created.get("playlist_url"):
            raise PlaybackError(f"plurx could not start the stream: {error_text(created, f'HTTP {status}')}")
        # The track `delivered_audio` was answered for (badges.audio_facts).
        created["opened_audio"] = self.audio
        return created

    def delete_session(self, session):
        if not session:
            return
        sid = urllib.parse.quote(str(session.get("session_id")), safe="")
        try:
            self.http.request("DELETE", f"/api/v1/hls/{sid}", auth=False, timeout=5)
        except ApiError as error:
            self.log(f"session release failed: {error}")

    # -- mpv ----------------------------------------------------------------

    def reset_renderer_facts(self):
        self.mapper = self.physical_target_nits = self.facts = None
        self.physical_target_generation = None
        self.publish_video()

    def publish_video(self):
        """Cinema's quality pills: whitelisted source, enhancement and renderer facts (badges.py).

        A separate property from user-data/cinema, whose every update releases
        the overlay's request fence: a renderer line arriving mid-request must
        not. Unchanged facts are not re-sent.
        """
        value = video_facts(self.decision, self.session, self.mapper, self.physical_target_nits, self.audio)
        if value == self._video_published:
            return
        try:
            self.mpv.set("user-data/cinema-video", value)
        except MpvError:
            return
        self._video_published = value

    def read_native_target_state(self):
        state = self.mpv.get(NATIVE_TARGET_STATE)
        if not isinstance(state, dict) or type(state.get("active")) is not bool \
                or type(state.get("generation")) is not int \
                or not 0 <= state["generation"] < 2**63:
            return None
        return state["active"], state["generation"]

    def invalidate_native_target(self, state):
        if self.physical_target_generation is not None \
                and state != (True, self.physical_target_generation):
            self.reset_renderer_facts()

    def load(self, url, start_local_s):
        if not self.speaker_atmos.detach():
            if self.mpv.closed:
                raise MpvClosed("mpv closed")
            raise MpvError("Could not restore the original audio route")
        self.speaker_atmos.reset()
        self.reset_renderer_facts()
        self.split_audio_probe = None
        self.split_audio_group = None
        self.split_audio_pin_requested = False
        self.observed_split_audio = None
        self.mpv.set("user-data/cinema-audio-rendition", "")
        if self.session is not None:
            sid = self.session["session_id"]
            path = self.http.path_of(url)
            if urllib.parse.urlsplit(path).path == f"/api/v1/hls/{sid}/master.m3u8":
                self.start_split_audio_probe(url, sid, path)
        if self.mode == "direct" and not self._auth_header:
            # Over the private IPC socket, never argv: `ps` shows argv to everyone.
            self.mpv.set("http-header-fields", [f"Authorization: Bearer {self.http.token}"])
            self._auth_header = True
        self.loading = True
        self.ended = False
        route = self.routes.current if self.routes is not None else NO_ROUTE
        self.apply_audio_route(route)
        if self.mode == "direct" and not self.speaker_atmos_unpinned:
            url = self.speaker_atmos.prepare_direct(url, route, self.decision, self.audio)
        elif self.session is not None:
            # Every session load (start, re-create, replacement or rollback)
            # binds that session's own render: its origin may differ.
            self.speaker_atmos.prepare_session(route, self.decision, self.audio, self.session)
        self.apply_hdr_base()
        self.awaiting_file = True
        if self.mode == "direct" and self.title.edition_change:
            # Retry and speaker fallback can reopen before a cut is confirmed.
            # Only restore() can validate its saved point against the new cut.
            start_local_s = 0
        self.mpv.set("start", f"{max(0.0, start_local_s):.3f}")
        self.mpv.command("loadfile", url, "replace")
        # loadfile replaces the single playlist entry. IPC can already have
        # queued events for its predecessor, including an aborted open.
        self.awaiting_start = True
        self.entry_id = self.mpv.get("playlist/0/id")

    def known_drops_dolby_vision(self):
        """This mpv process's answer to [`can_drop_dolby_vision`], or None
        before anything has needed to ask."""
        known = getattr(self.mpv, "plurx_drops_dolby_vision", None)
        return known if isinstance(known, bool) else None

    def can_drop_dolby_vision(self):
        """Whether this mpv can read a Dolby Vision file as its HDR10 base.

        Asked once per mpv process, and only when the choice is wanted (a
        reopen follows): the filter's option parser refuses a suboption the
        build does not know.
        """
        known = self.known_drops_dolby_vision()
        if known is None:
            try:
                self.mpv.command("vf", "add", HDR_BASE_FILTER)
                self.mpv.command("vf", "remove", "@plurx-hdr-base")
                known = True
            except MpvError:
                known = False
            self.mpv.plurx_drops_dolby_vision = known
        return known

    def decision_honours_hdr_base(self):
        """A Dolby Vision copy or direct play asked for its HDR10 base must be
        answered with it; anything else (an older server) is refused rather
        than played as something the menu does not say."""
        source = (self.decision or {}).get("source")
        if not (self.hdr_base and self.mode != "transcode" and isinstance(source, dict)
                and source.get("hdr") == "dolby_vision"):
            return True
        if self.decision.get("delivered_dynamic_range") == "dolby_vision":
            return False
        # A direct play of the base needs a renderer that drops Dolby Vision.
        return self.mode != "direct" or self.known_drops_dolby_vision() is not False

    def apply_hdr_base(self):
        """Render what the decision says: a direct play the server answered as
        the HDR10 base of a Dolby Vision file is read without its Dolby Vision."""
        source = (self.decision or {}).get("source")
        wanted = (self.mode == "direct" and self.hdr_base
                  and isinstance(source, dict) and source.get("hdr") == "dolby_vision"
                  and self.decision.get("delivered_dynamic_range") == "hdr10")
        if wanted == self.hdr_base_filter:
            return
        try:
            if wanted:
                self.mpv.command("vf", "add", HDR_BASE_FILTER)
            else:
                self.mpv.command("vf", "remove", "@plurx-hdr-base")
        except MpvError as error:
            # Already probed for this process, so not expected; never let it
            # end playback. The menu then says Dolby Vision plays.
            self.log(f"could not change the HDR10 base filter: {error}")
            self.mpv.plurx_drops_dolby_vision = False
            return
        self.hdr_base_filter = wanted

    def start(self):
        self.decide()
        self.plan_subtitle()
        self.load_context()
        self.mpv.command("observe_property", 1, "pause")
        self.mpv.command("observe_property", 2, "eof-reached")
        self.mpv.command("request_log_messages", "info")
        for identifier, name in ((4, "display-names"), (5, "current-edition"), (6, "edition-list")):
            try:
                self.mpv.command("observe_property", identifier, name)
            except MpvError:
                continue  # Optional observations on older renderers.
            if name == "display-names":
                self.displays_observed = True
        try:
            self.mpv.command("observe_property", 3, NATIVE_TARGET_STATE)
        except MpvError:
            pass  # Older/custom renderers retain their existing diagnostic fallback.
        if self.mode == "direct":
            self.origin_ms = 0
            url, start_local = self.http.url(self.delivery.get("url")), self.start_ms / 1000
        else:
            self.session = self.create_session(self.start_ms, opening=True)
            self.origin_ms = max(0, _track(self.session.get("media_origin_ms")) or 0)
            url = self.http.url(self.session["playlist_url"])
            start_local = (self.start_ms - self.origin_ms) / 1000
        self.load(url, start_local)
        self.show_film_timeline()
        if self.notice:
            self.mpv.osd(self.notice, 4000)

    def show_film_timeline(self):
        """Tell Cinema the whole film's timeline when the stream holds only part of it.

        A live session (the server's fallback while a title's VOD index is
        not ready) starts at the session origin and grows, so mpv's own
        duration is only what has been produced. Cinema's Lua overlay reads
        user-data/osc/film and hands a seek outside the stream back as an
        "osc-film-seek" script message (on_event), using standard mpv APIs.
        """
        duration = self.duration_ms()
        live = self.session is not None and not self.session.get("vod")
        try:
            if live and duration:
                self.mpv.set("user-data/osc/film", {"origin": self.origin_ms / 1000,
                                                    "duration": duration / 1000})
            else:
                self.mpv.command("del", "user-data/osc/film")
        except MpvError as error:
            self.log(f"film timeline: {error}")

    def on_film_seek(self, args):
        """A seek on the OSC's film timeline outside what the live stream holds."""
        if len(args) < 2:
            return
        target = _number(_float(args[1]))
        if target is None:
            return
        if self.loading and (self.pending_quality is not None or self.session is None or self.session.get("vod")):
            # Cinema may have sent this from the incumbent while quality
            # admission blocked the event loop. Let the replacement or
            # rollback finish before seeking on the resulting media.
            self.deferred_film_seek = target
            return
        # A rolling stream needs a new session for this seek. There is no
        # reason to await playback-restart from an obsolete, possibly stalled
        # open. Stop it before the release and admission network round trips.
        if self.loading:
            self.mpv.command("stop")
            self.deferred_film_seek = None
        self.seek_film(target, preserve_pause=self.loading)

    def seek_film(self, target, *, preserve_pause=False):
        duration = self.duration_ms()
        target_ms = max(0, round(target * 1000))
        if duration:
            target_ms = min(target_ms, max(0, duration - SEEK_MARGIN_MS))
        local_ms = target_ms - self.origin_ms
        if self.session is None or (self.session.get("vod") and local_ms >= 0):
            self.mpv.command("seek", local_ms / 1000, "absolute+exact")
        else:
            if preserve_pause:
                self.paused = bool(self.mpv.get("pause", self.paused))
            if self.started and not self.loading and not self.seeking:
                # This is a film-timeline intent. Unlike mpv's seek event,
                # time-pos still belongs to the playing incumbent.
                self.position_ms()
            self.recreate(target_ms, paused=preserve_pause and self.paused)

    def on_file_loaded(self):
        if self.pending_quality is not None:
            self.pending_quality["loaded"] = True
        self.title.refresh = True
        self.awaiting_file = False
        self.title.attachments.clear()
        # A new stream is a new chance for a track that failed on the last one.
        self.captions_settled.clear()
        self.captions.new_stream()
        self.captions_asked_at = None
        self.select_tracks()

    def select_embedded(self, kind, index):
        mapping = embedded_ids(kind, self.mpv.get("track-list", []), self.decision)
        local = next((key for key, source in mapping.items() if source == index), None)
        if local is None:
            raise MpvError("Ambiguous embedded track catalogue")
        self.mpv.set("aid" if kind == "audio" else "sid", local)

    def select_tracks(self):
        try:
            if self.sidecar:
                # Off changes selection, not attachment. Preserve the source of
                # each sidecar until the next file load, even across local picks.
                attached = self.title.attachments
                local = next((key for key, source in attached.items() if source == self.subtitle), None)
                if local is None and self.mode == "direct" and self.subtitle in embedded_ids(
                        "sub", self.mpv.get("track-list", []), self.decision).values():
                    # The original file has the track itself; nothing to wait for.
                    self.select_embedded("sub", self.subtitle)
                    self.captions_settled.add(self.subtitle)
                elif local is None:
                    self.attach_caption()
                else:
                    self.mpv.set("sid", local)
                self.mpv.set("sub-delay", -self.origin_ms / 1000)
            elif self.subtitle == -1:
                self.mpv.set("sid", "no")
            elif self.mode == "direct" and self.subtitle is not None:
                self.select_embedded("sub", self.subtitle)
            if self.mode == "direct" and self.audio is not None:
                self.select_embedded("audio", self.audio)
            if self.routes is not None:
                self.speaker_atmos.follow(self.routes.current)
            self.observe_split_audio()
        except MpvError as error:
            if self.pending_quality:
                self.settle_quality("Could not keep the selected tracks · Restored previous playback")
                return
            self.chrome_error = "Could not match the selected track in this stream"
            self.log(f"track selection failed: {error}")

    def attach_caption(self):
        """Give mpv the chosen text track once its file is here; until then the film plays on."""
        if not self.sidecar or self.awaiting_file \
                or "sub" in self.title.unmapped \
                or self.subtitle in self.title.attachments.values() or self.subtitle in self.captions_settled:
            return
        local = self.captions.get(self.subtitle, self.sidecar)
        if self.pending_quality is not None:
            return  # A replacement stream is settled on its picture; captions never decide it.
        if local is not None:
            self.captions_settled.add(self.subtitle)
            self.mpv.command("sub-add", local, "select", "plurx")
            track = self.mpv.get("sid")
            if type(track) is int:
                self.title.attachments[track] = self.subtitle
        elif self.subtitle in self.captions.refused:
            self.captions_settled.add(self.subtitle)
            self.chrome_error = "The chosen captions could not be loaded"
            self.publish_chrome()
        elif self.captions_asked_at is None:
            self.captions_asked_at = self.clock()
        elif 0 <= self.captions_asked_at <= self.clock() - CAPTION_NOTICE_S:
            self.captions_asked_at = float("inf")  # told once for this stream
            self.mpv.osd("The server is preparing the captions", int(self.timing.stop_osd_s * 1000))

    def follow_caption(self):
        try:
            self.attach_caption()
        except MpvError as error:
            if self.mpv.closed:
                return
            self.captions_settled.add(self.subtitle)
            self.log(f"captions: {error}")
            self.chrome_error = "The chosen captions could not be loaded"
            self.publish_chrome()

    def start_split_audio_probe(self, url, sid, path, retries=1):
        result = Future()
        self.split_audio_probe = (url, sid, path, retries, result)
        Thread(target=self._probe_split_audio, args=(path, result), daemon=True).start()

    def _probe_split_audio(self, path, result):
        result.set_result(self.http.read_hls_master(path))

    def observe_split_audio(self):
        if self.split_audio_probe is None or self.session is None:
            return
        url, sid, path, retries, result = self.split_audio_probe
        if not result.done() or self.session["session_id"] != sid or self.mpv.get("path") != url:
            return
        if self.split_audio_group is None:
            master = result.result()
            if master is None and retries > 0:
                self.start_split_audio_probe(url, sid, path, retries - 1)
                return
            self.split_audio_group = split_audio_group(master or "")
            if self.split_audio_group is None:
                self.split_audio_probe = None
                return
        group = self.split_audio_group
        tracks = [track for track in (self.mpv.get("track-list") or []) if track.get("type") == "audio"]
        if self.observed_split_audio is None:
            requested = self.requested_audio
            wanted = requested if requested in group.names.values() else group.default
            choices = [track for track in tracks if group.names.get(track.get("title")) == wanted]
            if len(choices) != 1:
                return
            choice = choices[0]
            if not choice.get("selected"):
                if not self.split_audio_pin_requested and isinstance(choice.get("id"), int):
                    self.mpv.set("aid", choice["id"])
                    self.split_audio_pin_requested = True
                return
        selected = [track.get("title") for track in tracks if track.get("selected")]
        if len(selected) != 1 or sum(track.get("title") == selected[0] for track in tracks) != 1:
            return
        source = group.names.get(selected[0])
        if source is None or source == self.observed_split_audio:
            return
        if self.observed_split_audio is not None:
            self.requested_audio = source
        self.audio = source
        self.observed_split_audio = source
        self.mpv.set("user-data/cinema-audio-rendition", f"a{source}")
        self.publish_video()

    def position_ms(self):
        """mpv time plus the session origin; the last known value when mpv has none."""
        # Until replacement playback restarts, time-pos can belong to media
        # whose origin differs from the one we are about to report.
        if not self.mpv.closed and not (self.started and self.loading):
            seconds = _number(self.mpv.get("time-pos"))
            if seconds is not None and seconds >= 0:
                self.last_position_ms = self.origin_ms + round(seconds * 1000)
        return self.last_position_ms

    def duration_ms(self):
        if self.title.editions:
            # The source runtime can be longer than the active ordered cut.
            duration = None if self.mpv.closed else _number(self.mpv.get("duration"))
            return round(duration * 1000) if duration and 0 < duration < float("inf") else None
        for source in ((self.decision or {}).get("source") or {}, self.session or {}):
            value = _track(source.get("duration_ms")) if isinstance(source, dict) else None
            if value:
                return value
        return None

    # -- seeking --------------------------------------------------------------

    def session_status(self, session, timeout=3):
        sid = urllib.parse.quote(str(session.get("session_id")), safe="")
        try:
            status, body = self.http.request("GET", f"/api/v1/hls/{sid}/status", auth=False, timeout=timeout)
        except ApiError:
            return None
        return body if status == 200 and isinstance(body, dict) else None

    def published_end_local_ms(self, session, timeout=3):
        status = self.session_status(session, timeout)
        return _track(status.get("published_end_ms")) if status else None

    def available_range(self):
        """The session's seekable end, and whether it has stopped growing."""
        status = self.session_status(self.session)
        published = _track(status.get("published_end_ms")) if status else None
        duration = _number(self.mpv.get("duration"))
        ends = [end for end in (published, round(duration * 1000) if duration is not None else None)
                if end is not None]
        # A finished producer is not enough: a native-split session can still
        # be publishing its tail, so what it produced must all be published.
        produced = _track(status.get("produced_end_ms")) if status else None
        final = (status is not None and status.get("producer_state") == "complete"
                 and published is not None and produced is not None and published >= produced)
        return (max(ends) if ends else None), final

    def on_seek(self):
        self.speaker_atmos.seek()
        if self.session is None or self.session.get("vod") or not self.started or self.loading:
            return
        seconds = _number(self.mpv.get("time-pos"))
        if seconds is None:
            return
        target_local = round(seconds * 1000)
        # Everything the session has produced, from its segment 0, is
        # seekable. While it grows, the last stretch would make mpv wait on
        # the encoder; once the producer has finished there is no encoder to
        # wait on, so a session shorter than the startup window (all of it
        # produced at once) keeps every seek up to its end, mpv's own
        # end-of-file included, instead of re-creating at the last frame.
        end, complete = self.available_range()
        margin = 0 if complete else SEEK_MARGIN_MS
        if end is None or 0 <= target_local <= max(0, end - margin):
            return  # inside the session: mpv seeks within the playlist
        self.recreate(self.origin_ms + target_local)

    def recreate(self, target_ms, *, paused=False):
        """Outside the available range: a fresh session that starts at the target."""
        self.log(f"seek to {target_ms} ms is outside the session; re-creating it")
        try:
            self.mpv.set("pause", True)
        except MpvError:
            pass
        old, self.session = self.session, None
        self.delete_session(old)
        self.session = self.create_session(target_ms)
        self.origin_ms = max(0, _track(self.session.get("media_origin_ms")) or 0)
        # Control and retries need the requested point. Exit still owes
        # progress for the last picture of the incumbent until restart.
        self.opening_target_ms = target_ms
        self.load(self.http.url(self.session["playlist_url"]), (target_ms - self.origin_ms) / 1000)
        self.show_film_timeline()
        self.mpv.set("pause", paused)
        self.recreations += 1

    # -- Cinema controls ------------------------------------------------------

    def load_context(self):
        try:
            if self._seed_context is not None:
                data = self._seed_context
                self._seed_context = None
            else:
                status, data = self._call("GET", "/api/v1/playback-handoffs/self/context")
                if status != 200:
                    raise ValueError("Update Cinema's server for library information and next episode")
            self.context = cinema_context(data, self.file_id)
        except (ApiError, ValueError) as error:
            self.chrome_error = str(error)
        self.publish_chrome()

    def publish_chrome(self):
        self.publish_video()
        self.chrome_revision += 1
        data = self.context or {}
        info = data.get("metadata") or {}
        self.mpv.set("force-media-title", display_title(info))
        self.title.publish({
            "metadata": info, "next": data.get("next"),
            # Presentation facts only: never forward the decision/session maps,
            # whose URLs and owner credentials do not belong on screen.
            "playback": {"mode": self.mode if self.mode in ("direct", "remux", "transcode") else None,
                         "transport": "progressive" if self.mode == "direct" else
                                      "hls" if self.mode in ("remux", "transcode") else None,
                         "session": "vod" if self.session and self.session.get("vod") else
                                    "live" if self.session else "none" if self.mode == "direct" else None},
            "tone_mapping": bool(self.session and self.session.get("session_id") == self.tone_mapping_session),
            "quality": {"selected": self.quality, "choices": quality_choices(self.decision or {})},
            "autoplay_next": self.autoplay_next, "picture_output": self.picture_chrome(), "busy": self.changing, "error": self.stream_error or self.chrome_error,
            "retryable": self.stream_error is not None, "revision": self.chrome_revision})

    def picture_chrome(self):
        chosen = self.preferences.picture_output if self.preferences else "desktop"
        return {"chosen": chosen, "active": self.picture.get("active", "desktop"),
                "connector": self.picture.get("connector"), "reason": self.picture.get("reason"),
                "fallback": self.picture.get("fallback")}

    def change_quality(self, choice):
        if self.changing:
            return
        if self.preferences and not self.title.current():
            self.title.refresh = True
            self.chrome_error = "Output or edition changed · Select again"
            self.publish_chrome()
            return
        if choice == self.quality:
            if choice == "auto":
                self.chrome_error = None
                self.title.save(quality=None)
            self.publish_chrome()  # Acknowledge a no-op; Lua must release its request fence.
            return
        if self.loading or not self.started:
            self.chrome_error = "Wait for playback to start before changing quality"
            self.publish_chrome()
            return
        if not self.title.can_select(choice):
            self.chrome_error = "That quality is not available for this title"
            self.publish_chrome()
            return
        self.replace_session(quality=choice, updates={"quality": choice})

    def route_superseded(self, route_key):
        if not route_key or self.routes is None or self.caps_for is None:
            return False
        route = self.routes.current
        if claim_key(self.caps_for(route)) == claim_key(self.caps):
            return False
        self._route_seen, self._route_seen_at, self._route_caps = route, self.clock(), None
        return True

    def adopt_shown_caption(self):
        """Keep a text track mpv chose by itself from the original file.

        A replacement stream's tracks are not matched to the file's, so what
        the viewer is reading is lost unless it is named before the change.
        """
        if self.subtitle is not None or self.mode != "direct":
            return
        shown = self.mpv.get("sid")
        source = embedded_ids("sub", self.mpv.get("track-list", []), self.decision).get(shown) \
            if type(shown) is int else None
        if any(t.get("index") == source and t.get("text") for t in self.decision.get("subtitles") or []):
            self.subtitle = source

    def replace_session(self, *, quality=None, caps=None, route_key=None, tracks=None, updates=None,
                        reset_tracks=False, hdr_base=None, at_ms=None):
        """Admit a replacement at the current position while mpv keeps the incumbent.

        A quality change passes ``quality``; a route change passes the new
        ``caps`` and its refusal key. A refusal restores the incumbent.
        """
        if self.title.unmapped and not route_key and not reset_tracks:
            self.chrome_error = "Choose a library track or reset title choices before changing quality"
            self.publish_chrome()
            return
        self.adopt_shown_caption()
        requested_position = at_ms if at_ms is not None else (self.position_ms() or 0)
        saved = {key: getattr(self, key) for key in (
            "quality", "caps", "decision", "delivery", "mode", "method", "sidecar", "burn", "notice",
            "audio", "requested_audio", "subtitle", "playback_id", "session", "origin_ms", "control_binding", "sequence")}
        saved["hdr_base"] = self.hdr_base
        self.changing, self.chrome_error = True, None
        self.publish_chrome()
        self.progress("seek")
        if quality is not None:
            self.quality = quality
        if tracks:
            if "audio" in tracks:
                self.audio = self.requested_audio = tracks["audio"]
            self.subtitle = tracks.get("subtitle", self.subtitle)
        if caps is not None:
            self.caps = caps
        if hdr_base is not None:
            self.hdr_base = hdr_base
        replacement = None
        frozen = False
        # Provisional creation must never supersede the incumbent on admission
        # failure. That is also why a route replacement sends no
        # previous_session_id/reopen_reason: the server binds a typed reopen
        # to its predecessor's playback_id and refuses one under another.
        self.playback_id = f"plurx-player:{uuid.uuid4()}"
        try:
            # Policy and session admission happen before the old media is detached.
            self.decide()
            if self.route_superseded(route_key):
                raise RouteSuperseded()
            if not self.decision_honours_hdr_base():
                raise PlaybackError("This server cannot play the title's own HDR10+")
            self.plan_subtitle()
            if self.notice:
                raise PlaybackError(self.notice)
            if self.requested_audio is not None and not any(
                    t.get("index") == self.requested_audio for t in self.decision.get("audio") or []):
                raise PlaybackError("The selected audio is unavailable in this stream")
            if quality is not None and not self.title.can_select(quality):
                raise PlaybackError("Quality no longer available")
            replacement = None if self.mode == "direct" else self.create_session(requested_position)
            if self.route_superseded(route_key):
                raise RouteSuperseded()
            origin = max(0, _track((replacement or {}).get("media_origin_ms")) or 0)
            rolling = replacement is not None and not replacement.get("vod")
            # Admission takes time while mpv continues playing the incumbent.
            # Its origin still applies to this reading, taken once it is frozen.
            paused = bool(self.mpv.get("pause", self.paused))
            if not paused:
                self.mpv.set("pause", True)
                frozen = True
            position = at_ms if at_ms is not None else self.position_ms()
            self.paused = paused
            if rolling and position is not None and position > origin:
                published_end = self.published_end_local_ms(replacement)
                if published_end is None or position - origin >= published_end:
                    # The incumbent outran what the candidate has published. As
                    # for any seek outside a rolling session, admit one that
                    # starts at the target: the frozen commit position.
                    stale, replacement = replacement, None
                    self.delete_session(stale)
                    replacement = self.create_session(position)
                    origin = max(0, _track(replacement.get("media_origin_ms")) or 0)
            if self.route_superseded(route_key):
                raise RouteSuperseded()
            duration = self.duration_ms()
            if position is None or position < origin or (duration and position >= duration):
                raise PlaybackError("The new quality cannot start at the current position")
        except (ApiError, PlaybackError, MpvError) as error:
            stale = isinstance(error, RouteSuperseded) or self.route_superseded(route_key)
            if stale:
                self.title.superseded(tracks)
            for key, value in saved.items():
                setattr(self, key, value)
            self.chrome_error = None if stale else (ROUTE_REOPEN_FAILED if route_key else str(error))
            if route_key and not stale:
                self.route_refused = route_key
                self.log(f"route replacement refused: {error}")
            try:
                if frozen:
                    self.mpv.set("pause", False)
            finally:
                self.delete_session(replacement)
            if isinstance(error, MpvError):
                raise
        else:
            # Own both sessions before the first fallible mpv operation.
            self.pending_quality = {"saved": saved, "position": position, "paused": paused,
                                    "deadline": self.clock() + 25, "candidate": replacement, "loaded": False,
                                    "route_key": route_key, "updates": updates, "tracks": tracks,
                                    "scope": self.title.key() if self.preferences else None}
            self.session = replacement
            self.origin_ms = origin
            self.last_position_ms = position
            # The incumbent stays alive until the new picture restarts.
            # A prior text sidecar must not remain selected after replacement.
            # With none chosen, mpv picks for the new stream as it does at a start.
            self.mpv.set("sid", "auto" if self.subtitle is None else "no")
            url = self.delivery.get("url") if replacement is None else replacement["playlist_url"]
            self.load(self.http.url(url), (position - self.origin_ms) / 1000)
            self.show_film_timeline()
            self.mpv.set("pause", paused)
        finally:
            if self.pending_quality is None:
                self.changing = False
            self.publish_chrome()

    def settle_quality(self, error=None):
        pending = self.pending_quality
        if pending is None:
            return
        self.pending_quality = None
        stale = self.route_superseded(pending.get("route_key"))
        if stale or error:
            if stale:
                error = None
                self.title.superseded(pending["tracks"])
            elif pending.get("route_key"):
                self.route_refused, error = pending["route_key"], ROUTE_REOPEN_FAILED
            self.delete_session(pending["candidate"])
            for key, value in pending["saved"].items():
                setattr(self, key, value)
            self.last_position_ms = pending["position"]
            self.paused = pending["paused"]
            url = self.delivery.get("url") if self.session is None else self.session["playlist_url"]
            self.load(self.http.url(url), (pending["position"] - self.origin_ms) / 1000)
            self.show_film_timeline()
            self.mpv.set("pause", self.paused)
            self.chrome_error = error
        else:
            self.delete_session(pending["saved"]["session"])
            # A committed replacement has detached the old local tracks.
            # A refusal must keep protecting those selections on the incumbent.
            self.title.unmapped.clear()
            self.stream_error = None
            self.chrome_error = None
            if self.preferences and pending.get("updates"):
                if self.title.current() and pending["scope"] == self.title.key():
                    self.title.save(**pending["updates"])
                else:
                    self.chrome_error = "Output changed · Choice was not saved"
        self.changing = False
        self.publish_chrome()
        return stale

    def retry_playback(self):
        if self.stream_error is None or self.changing:
            return
        self.changing = True
        self.publish_chrome()
        try:
            target = self.opening_target_ms
            if target is None:
                target = self.last_position_ms if self.last_position_ms is not None else self.origin_ms
            if self.session is not None:
                self.recreate(target)
            else:
                self.load(self.http.url(self.delivery.get("url")), target / 1000)
                self.mpv.set("pause", False)
        finally:
            self.changing = False
            self.publish_chrome()

    def next_episode(self):
        nxt = (self.context or {}).get("next")
        if self.changing or self.next_handoff is not None or not nxt:
            return
        self.changing, self.chrome_error = True, None
        self.publish_chrome()
        # Progress belongs to the predecessor and must precede the scope change.
        self.progress("exit")
        self.log_mapper()
        try:
            try:
                status, data = self._call("POST", "/api/v1/playback-handoffs/self/next",
                                          {"expected_file_id": self.file_id})
            except ApiError:
                # Lost response: recover the one expected successor without advancing twice.
                status, data = self._call("GET", "/api/v1/playback-handoffs/self/context")
            if status == 409:
                status, data = self._call("GET", "/api/v1/playback-handoffs/self/context")
            if status != 200:
                raise ValueError(error_text(data, "The next episode could not be opened"))
            resolved = cinema_context(data)
            if resolved["file_id"] == self.file_id:
                raise ValueError("Next did not advance. The current episode is still playing; try again")
            if resolved["item_id"] != nxt["item_id"]:
                raise ServerStop("The library changed while opening Next. Reopen the title in Cinema")
            self.next_handoff = dict(resolved, cinema_context=resolved, user=self.title.user)
        except (ApiError, ValueError) as error:
            self.chrome_error = str(error)
            self.changing = False
            self.publish_chrome()

    def cinema_action(self, args):
        if not args:
            return
        if args[0] == "cinema-quality" and len(args) == 2:
            self.change_quality(args[1])
        elif args[0] == "cinema-title" and len(args) == 2 and isinstance(args[1], str):
            try:
                name, _, value = args[1].partition(":")
                self.title.action(name, value)
            except MpvError:
                self.chrome_error = "This setting is unavailable during playback"
            self.publish_chrome()
        elif args[0] == "cinema-next" and len(args) == 1:
            self.next_episode()
        elif args[0] == "cinema-retry" and len(args) == 1:
            self.retry_playback()
        elif args[0] == "cinema-output" and len(args) == 2 and args[1] in ("desktop", "tv"):
            if args[1] == "tv" and self.picture.get("reason"):
                self.chrome_error = self.picture["reason"]
            else:
                try:
                    if self.preferences:
                        self.preferences.set_picture_output(args[1], self.picture.get("connector"))
                    self.chrome_error = None
                except OSError:
                    self.chrome_error = "Could not save the picture output"
            self.publish_chrome()
        elif args[0] == "cinema-autoplay" and len(args) == 2 and args[1] in ("yes", "no"):
            try:
                if self.preferences:
                    self.preferences.set_autoplay(args[1] == "yes")
                self.autoplay_next = args[1] == "yes"
                self.chrome_error = None
            except OSError:
                self.chrome_error = "Could not save the autoplay preference"
            self.publish_chrome()

    def reached_end(self):
        if self.loading or self.eof_handled:
            return
        self.eof_handled = True
        position, duration = self.position_ms(), self.duration_ms()
        # A growing playlist can end independently of the title. Allow
        # rounding at the last frame, never more than the catalog's final 5%.
        at_end = duration is not None and position is not None and (
            position >= duration - min(1000, duration // 20))
        if at_end and self.session is not None and not self.session.get("vod"):
            status = self.session_status(self.session)
            at_end = status is not None and status.get("producer_state") == "complete"
        if not at_end:
            self.stream_error = "The stream stopped before the end of the title. Retry to continue."
            self.publish_chrome()
            return
        self.ended = True
        self.progress("exit")
        if self.autoplay_next:
            self.next_episode()

    # -- reporting ------------------------------------------------------------

    def control_body(self):
        position = self.opening_target_ms if self.opening_target_ms is not None else self.position_ms()
        position = max(0, position if position is not None else self.origin_ms)
        cached = _number(self.mpv.get("demuxer-cache-duration")) or 0
        seeking = self.seeking or bool(self.mpv.get("seeking", False))
        demand = "hold" if self.paused else "active"
        speed = _number(self.mpv.get("speed")) or 1.0
        rate = min(4.0, max(0.25, speed)) if demand == "active" else min(4.0, max(0.0, speed))
        if not self.started or self.loading:
            render = "starting"
        elif seeking:
            render = "seeking"
        elif self.mpv.get("paused-for-cache", False):
            render = "waiting"
        else:
            render = "rendering"
        control = self.session["control"]
        binding = (self.session["session_id"], control.get("generation"), control.get("control_epoch"))
        if binding != self.control_binding:
            # Each advertised incarnation/owner starts at sequence 1. A seek
            # replaces the session while retaining this Playback/controller.
            self.control_binding, self.sequence = binding, 0
        self.sequence += 1
        subtitle = {"mode": "burn", "track": self.burn} if self.burn is not None else {"mode": "off"}
        # Passive: no supported_actions, so the server only ever answers `none`.
        return {
            "protocol": PROTOCOL, "generation": control.get("generation"),
            "control_epoch": control.get("control_epoch"),
            "client_instance_id": self.client_instance_id, "sequence": self.sequence,
            "demand": demand, "position_ms": position, "buffered_from_ms": None,
            "buffered_through_ms": position + max(0, round(cached * 1000)),
            "playback_rate": rate, "render_state": render,
            "seek_target_ms": position if render == "seeking" else None,
            "observed_download_bps": None,
            "selection": {"quality": ({"mode": "manual", "height": int(self.quality)}
                                      if self.quality.isdigit() else {"mode": "original"}
                                      if self.mode == "remux" or self.quality == "original"
                                      else {"mode": "auto"}),
                          "audio_track": self.audio, "subtitle": subtitle, "audio_offset_ms": 0,
                          "codec": "auto", "dynamic_range": "auto"},
            "capabilities": control_capabilities(
                native_dovi=self.caps.get("display", {}).get("dolby_vision") is True),
            "observation": None, "acknowledgement": None,
        }

    def effective_tone_mapping(self):
        session = self.session or {}
        report = session.get("effective_processing")
        generation = (session.get("control") or {}).get("generation")
        if not isinstance(report, dict) or not isinstance(generation, str):
            return False
        if re.fullmatch(r"[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}", generation) is None:
            return False
        delivered = session.get("delivered_dynamic_range")
        sdr = delivered == "sdr" and report.get("sdr_processed") is True and report.get("hdr10_enhanced") is False
        hdr = delivered == "hdr10" and report.get("hdr10_enhanced") is True and report.get("sdr_processed", False) is False
        operations = report.get("applied_operations")
        if not (sdr or hdr) or report.get("generation") != generation or type(report.get("fel_contributed")) is not bool \
                or not isinstance(operations, list) or not 0 < len(operations) <= 16:
            return False
        targets = (100,) if sdr else HDR_DISPLAY_TARGETS
        for op in operations:
            if isinstance(op, str) and 0 < len(op) <= 64:
                continue
            if not isinstance(op, dict) or set(op) != {"DisplayTargetMapping"}:
                return False
            target = op["DisplayTargetMapping"]
            if not isinstance(target, dict) or set(target) != {"nits"} or type(target["nits"]) is not int or target["nits"] not in targets:
                return False
        mapped = any(isinstance(op, dict) for op in operations)
        if sdr and (not mapped or "Bt709Gamma24Conversion" not in operations):
            return False
        return mapped or "TargetMapping" in operations

    def _probe_tone_mapping(self, sid, result):
        active = False
        try:
            status, body = self.http.request(
                "GET", f"/api/v1/hls/{urllib.parse.quote(str(sid), safe='')}/status",
                auth=False, timeout=3)
            if status == 200 and isinstance(body, dict) and body.get("id") == sid:
                mapped = body.get("tone_mapped")
                if isinstance(mapped, bool):
                    active = mapped
                else:
                    peak = _number(body.get("tone_map_peak_nits"))
                    active = peak is not None and 0 < peak < float("inf") and body.get("tone_map_peak_source") in (
                        "cll", "mdcv", "default")
        except ApiError:
            pass
        result.set_result(active)

    def refresh_tone_mapping(self, start_probe=True):
        """Collect optional telemetry without blocking the mpv input loop."""
        sid = (self.session or {}).get("session_id")
        probe = self._tone_mapping_probe
        if probe is not None and probe[1].done():
            if probe[0] == sid:
                self.tone_mapping_status_session = sid if probe[1].result() else None
            self._tone_mapping_probe = None
        effective = bool(sid and self.effective_tone_mapping())
        if start_probe and sid and not effective and self._tone_mapping_probe is None:
            result = Future()
            self._tone_mapping_probe = (sid, result)
            Thread(target=self._probe_tone_mapping, args=(sid, result), daemon=True).start()
        active = sid if sid and (effective or self.tone_mapping_status_session == sid) else None
        if active != self.tone_mapping_session:
            self.tone_mapping_session = active
            self.publish_chrome()

    def heartbeat(self):
        control = (self.session or {}).get("control")
        if not isinstance(control, dict) or not control.get("url"):
            self.refresh_tone_mapping()
            return
        # An answered exchange states the current report (or that there is
        # none); a failed one says nothing, so the last report for this
        # generation stands until it is superseded rather than flickering off.
        previous = {key: self.session.pop(key, None)
                    for key in ("effective_processing", "processing_skip", "enhancement_status")}
        try:
            status, body = self.http.request("POST", control["url"], self.control_body(),
                                             auth=False, timeout=4.5)
        except ApiError as error:
            self.log(f"control exchange failed: {error}")
            status, body = None, None
        if status in (404, 410):
            raise ServerStop(error_text(body, "Playback was stopped on the server"))
        if status == 200 and isinstance(body, dict) and body.get("protocol") == PROTOCOL \
                and body.get("generation") == control.get("generation"):
            self.session["effective_processing"] = body.get("effective_processing")
            self.session["processing_skip"] = body.get("processing_skip")
            self.session["enhancement_status"] = body.get("enhancement_status")
        elif status is None or status != 200:
            if status is not None:
                self.log(f"control exchange answered {status}: {error_text(body, '')}")
            self.session.update({key: value for key, value in previous.items() if value is not None})
        self.publish_video()
        self.refresh_tone_mapping()

    def progress(self, reason):
        # During a reopen the target drives control and retry, but it is
        # still only a request. Posting it can mark an unseen title watched.
        if self.item_id is None or (self.loading and reason != "exit"):
            return
        if reason == "exit":
            position = (self.duration_ms() or self.last_position_ms) if self.ended else self.last_position_ms
        else:
            position = self.position_ms()
        if position is None:
            return
        if self.title.editions:
            if self.title.edition_change or self.title.edition is None:
                return
            if not self.title.moved():
                self.title.save(resume=0 if self.ended else position)
            if self.title.edition != self.title.first_edition:
                return  # The server progress API has no alternate-edition identity.
        body = {"position_ms": position, "method": self.method}
        duration = self.duration_ms()
        if duration:
            body["duration_ms"] = duration
        try:
            if reason == "exit":
                self.http.request("POST", f"/api/v1/items/{self.item_id}/progress", body, timeout=5)
            else:
                self._call("POST", f"/api/v1/items/{self.item_id}/progress", body)
        except ApiError as error:
            self.log(f"progress failed: {error}")

    def on_log(self, event):
        text = event.get("text") or ""
        if not isinstance(text, str):
            return
        prefix = str(event.get("prefix") or "")
        self.speaker_atmos.on_media_error(prefix, event.get("level"))
        if prefix == "vo/gpu-next" and event.get("level") == "info" and len(text) <= 512:
            native = NATIVE_TARGET.fullmatch(text.rstrip("\r\n"))
            peak = _float(native["peak"]) if native else None
            if peak is not None and 0 < peak <= 10000:
                generation = int(native["generation"])
                state = self.read_native_target_state()
                self.invalidate_native_target(state)
                if state == (True, generation):
                    self.mapper, self.physical_target_nits = NATIVE_MAPPER, peak
                    self.physical_target_generation = generation
                    self.publish_video()
                return
        if prefix == "cplayer" and event.get("level") in ("fatal", "error") \
                and text.startswith("Error opening/initializing the"):
            self.vo_failed = True
        # Only the VO's info lines describe the mapping; its warnings (a
        # screenshot it could not map) and other components' text do not.
        if event.get("level") != "info" or not prefix.startswith("vo"):
            return
        match = EXPLICIT_MAPPER.search(text)
        if match is None and "placebo" in prefix:
            match = BARE_MAPPER.search(text)
        if match:
            self.mapper = match.group(1)[:80]
            # The native renderer's physical peak does not describe this mapping.
            self.physical_target_nits = self.physical_target_generation = None
            self.publish_video()

    def capture_facts(self):
        if self.mpv.closed:
            return
        target = self.mpv.get("video-target-params") or {}
        tracks = self.mpv.get("track-list") or []
        video = next((t for t in tracks if isinstance(t, dict) and t.get("type") == "video"
                      and t.get("selected")), {})
        profile = _track(video.get("dolby-vision-profile"))
        nits = self.physical_target_nits
        if nits is None:
            nits = _number(target.get("max-luma")) if isinstance(target, dict) else None
        self.facts = {"dv_profile": profile, "mapper": self.mapper or "unknown",
                      "target_nits": round(nits) if nits else None,
                      "target_gamma": target.get("gamma") if isinstance(target, dict) else None,
                      "target_primaries": target.get("primaries") if isinstance(target, dict) else None}

    def require_video_output(self):
        """A title with video that mpv could not open a window for is a failure, not audio only.

        mpv answers a video output it cannot open by deselecting the video
        track ("Video: no video") and playing the audio, so the question is
        whether the title *has* video (cover art aside), not whether a video
        track is still selected.
        """
        tracks = self.mpv.get("track-list") or []
        video = any(isinstance(t, dict) and t.get("type") == "video" and not t.get("albumart")
                    for t in tracks)
        if video and (self.vo_failed or self.mpv.get("vo-configured") is False):
            raise NoVideoWindow("mpv could not open a video window: is a graphical session running?")

    def log_mapper(self):
        """One /client-log line per playback: the DV profile, the mapper and the target."""
        if self.mapper_logged:
            return
        self.mapper_logged = True
        self.capture_facts()
        facts = self.facts or {"dv_profile": None, "mapper": self.mapper or "unknown", "target_nits": None}
        profile = facts["dv_profile"]
        nits = facts["target_nits"]
        message = (f"plurx Player (Linux): DV profile {profile if profile is not None else 'none'}, "
                   f"mapper {facts['mapper']}, target {f'{nits} nits' if nits else 'unknown'}")
        if not self.mpv.closed:
            self.mpv.osd(message.split(": ", 1)[1], 4000)
        # ClientLog distinguishes only "error" from everything else, which it
        # logs at WARN (crates/plurxd/src/http/system.rs); "info" is not a
        # level it has. "warn" says what the line will be logged as.
        body = {"level": "warn", "event": "native_mapper", "message": message, "method": self.method,
                "file_id": self.file_id, "session_id": (self.session or {}).get("session_id"),
                "ua": self.caps.get("client", {}).get("ua"), "detail": json.dumps(facts, sort_keys=True)}
        try:
            self.http.request("POST", "/api/v1/client-log", body, timeout=5)
        except ApiError as error:
            self.log(f"client-log failed: {error}")

    # -- the loop -------------------------------------------------------------

    def on_event(self, event):
        name = event.get("event")
        if name == CLOSED:
            return False
        if name in ("start-file", "end-file"):
            entry_id = event.get("playlist_entry_id")
            if self.entry_id is not None and entry_id is not None and entry_id != self.entry_id:
                return True
            if name == "start-file":
                self.awaiting_start = False
                self.entry_id = entry_id
        if self.awaiting_start and name in ("file-loaded", "playback-restart", "seek", "end-file"):
            return True
        if name == "playback-restart" and self.pending_quality is not None and not self.pending_quality["loaded"]:
            return True  # An already queued incumbent seek cannot commit its successor.
        if name == "start-file":
            self.reset_renderer_facts()
        elif name == "property-change" and event.get("name") == NATIVE_TARGET_STATE:
            # A queued notification can predate a newer successful frame. Read
            # current authoritative state once, instead of trusting its old data.
            self.invalidate_native_target(self.read_native_target_state())
        elif name == "property-change" and event.get("name") in ("display-names", "current-edition", "edition-list"):
            if event["name"] == "display-names":
                self.displays_seen = event.get("data")  # Absent without a window.
                self.displays_known |= self.displays_seen is not None
            self.title.refresh = True
        elif name == "file-loaded":
            self.on_file_loaded()
        elif name == "playback-restart":
            # mpv can deliver a queued seek restart from the previous cut
            # or episode before file-loaded binds the new tracks.
            if self.awaiting_file:
                return True
            self.eof_handled, self.ended = False, False
            self.opening_target_ms = None
            if self.loading and self.stream_error is not None:
                self.stream_error = None
                self.publish_chrome()
            if self.pending_quality is not None and self.pending_quality["loaded"]:
                if self.settle_quality():
                    return True  # The rollback load owns the next restart.
            first = not self.started
            self.started, self.loading, self.seeking = True, False, False
            if first:
                self.require_video_output()
                self.capture_facts()
                self.scrub.open()
            else:
                self.progress("seek")
            if self.deferred_film_seek is not None:
                target, self.deferred_film_seek = self.deferred_film_seek, None
                self.seek_film(target, preserve_pause=True)
        elif name == "seek":
            self.ended = False
            self.seeking = True
            self.on_seek()
        elif name == "property-change" and event.get("name") == "pause":
            paused = bool(event.get("data"))
            changed, self.paused = paused != self.paused, paused
            if paused and changed and self.started:
                self.progress("pause")
        elif name == "property-change" and event.get("name") == "eof-reached":
            if event.get("data") is True:
                self.reached_end()
        elif name == "end-file":
            reason = event.get("reason")
            if reason == "eof" and self.loading:
                # The current entry ended without ever reaching playback.
                # Use the normal failed-open path, including quality rollback.
                reason = "error"
            if reason == "eof":
                self.reached_end()
            elif reason == "error" and self.mode == "direct" and self.speaker_atmos.pin and not self.speaker_atmos_unpinned:
                self.speaker_atmos_unpinned = True
                position = self.position_ms() if self.started else self.start_ms
                self.load(self.http.url(self.delivery["url"]), (position or 0) / 1000)
            elif reason == "error" and self.pending_quality is not None:
                self.settle_quality("The new quality could not play; restored the previous quality")
            elif reason == "error":
                message = f"mpv could not play the stream ({event.get('file_error') or 'error'})"
                if not self.started:
                    raise PlaybackError(message)
                self.eof_handled = True
                self.stream_error = message + ". Retry to continue."
                self.publish_chrome()
        elif name == "log-message":
            self.on_log(event)
        elif name == "client-message":
            args = event.get("args") or []
            if args and args[0] == "osc-film-seek":
                self.on_film_seek(args)
            elif len(args) == 2 and args[0] == "cinema-scrub":
                self.scrub.want(args[1])
            else:
                self.cinema_action(args)
        return True

    def loop(self):
        timing = self.timing
        now = self.clock()
        next_control, next_progress = now, now + timing.progress_s
        while True:
            for event in self.mpv.events():
                if not self.on_event(event) or self.next_handoff is not None:
                    return
            if self.mpv.closed:
                return
            self.follow_audio_route()
            self.follow_route_claim()
            self.title.restore()
            self.refresh_tone_mapping(start_probe=False)
            self.observe_split_audio()
            self.follow_caption()
            self.scrub.observe()
            now = self.clock()
            if self.pending_quality is not None and now >= self.pending_quality["deadline"]:
                self.settle_quality("The quality change timed out; restored the previous quality")
            if self.session is not None and now >= next_control:
                self.heartbeat()
                next_control = _advance(next_control, timing.control_s, now)
            if now >= next_progress:
                if self.started and not self.paused:
                    self.progress("tick")
                    self.log_mapper()
                next_progress = _advance(next_progress, timing.progress_s, now)
            self.position_ms()
            self.sleep(timing.tick_s)

    def run(self):
        """Play until mpv closes. 0 on a normal end or a server stop, 5 on failure."""
        try:
            self.start()
            self.loop()
            if self.next_handoff is not None:
                return 0
        except ServerStop as stop:
            self.stopped_by_server = str(stop)
            self.log(f"stopped by the server: {stop}")
            self.mpv.osd(str(stop), int(self.timing.stop_osd_s * 1000))
            self.sleep(self.timing.stop_osd_s)
            self.mpv.quit()
            return 0
        except NoVideoWindow as error:
            self.failure = str(error)
            raise
        except PlaybackError as error:
            self.failure = str(error)
            self.log(str(error))
            if not self.mpv.closed:
                self.mpv.osd(str(error), int(self.timing.stop_osd_s * 1000))
                self.sleep(self.timing.stop_osd_s)
                self.mpv.quit()
            return 5
        try:
            status = self.mpv.proc.wait(timeout=5) if self.mpv.proc is not None else 0
        except subprocess.TimeoutExpired:
            status = None
        if status not in (0, None) and not self.ended and self.failure is None:
            self.failure = f"mpv exited with status {status}"
        return 5 if self.failure else 0

    def finish(self):
        """Teardown, each step independent: final progress, the mapper line, the release."""
        for step in (self.scrub.close, self._final_progress, self._final_mapper, self._report_failure):
            try:
                step()
            except (ApiError, MpvError, ServerStop, OSError) as error:
                self.log(f"teardown: {error}")
        pending, self.pending_quality = self.pending_quality, None
        if pending:
            self.delete_session(pending["saved"]["session"])
        session, self.session = self.session, None
        self.delete_session(session)

    def _final_progress(self):
        if self.started and self.next_handoff is None:
            self.progress("exit")

    def _final_mapper(self):
        if self.started and not self.mapper_logged and self.next_handoff is None:
            self.log_mapper()

    def _report_failure(self):
        if self.failure:
            body = {"level": "error", "event": "playback_failed", "message": self.failure[:200],
                    "method": self.method, "file_id": self.file_id,
                    "ua": self.caps.get("client", {}).get("ua")}
            self.http.request("POST", "/api/v1/client-log", body, timeout=5)


def _advance(scheduled, interval, now):
    following = scheduled + interval
    return following if following > now else now + interval
