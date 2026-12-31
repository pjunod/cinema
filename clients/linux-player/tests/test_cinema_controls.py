"""Library context and viewer intents through the real launcher and private IPC."""
import json
import tempfile
import time
from concurrent.futures import Future
from threading import Event
import unittest
from pathlib import Path
from unittest import mock

import support
from support import FILE_ID, ITEM_ID, TOKEN, LauncherCase
from plurx_player.captions import CaptionFiles
from plurx_player.cinema import Preferences, context, display_title, quality_choices
from plurx_player.playback import Playback
from plurx_player.title_choices import TitleChoices, title_key, track_ref
from plurx_player.audio_route import Route
from plurx_player.mpv import MpvError
from plurx_player.api import Http, ApiError


class CinemaModel(unittest.TestCase):
    def test_authoritative_empty_candidates_never_invent_encode_rungs(self):
        self.assertEqual([c['id'] for c in quality_choices({'quality_candidates': [], 'ladder': [{'height': 1080}]})], ['auto', 'original'])
        choices = quality_choices({'quality_candidates': [
            {'route': 'encode', 'decoder_compatible': True, 'target_height': 1080},
            {'route': 'encode', 'decoder_compatible': False, 'target_height': 2160},
            {'route': 'copy', 'decoder_compatible': True, 'target_height': 720}]})
        self.assertEqual([c['id'] for c in choices], ['auto', 'original', '1080'])

    def test_context_is_file_bound_and_contains_only_presentation_data(self):
        value = {'file_id': FILE_ID, 'item_id': ITEM_ID, 'metadata': {'title': 'Movie', 'token': TOKEN}, 'secret': TOKEN}
        self.assertNotIn(TOKEN, json.dumps(context(value, FILE_ID)))
        with self.assertRaises(ValueError):
            context(value, FILE_ID + 1)
        self.assertEqual(display_title({'title': 'Arrival', 'series_title': 'Example', 'season_number': 2, 'episode_number': 3}), 'Example · S02E03 · Arrival')

    def test_playback_info_publishes_only_whitelisted_delivery_facts(self):
        mpv = mock.Mock()
        player = Playback(mock.Mock(), mpv, {'file_id': FILE_ID}, {}, lambda: 0, lambda _: None)
        player.decision = {'source': {'filename': '/private/movie.mkv'}, 'token': TOKEN}
        for mode, session, expected in (
                ('direct', None, ('progressive', 'none')),
                ('remux', {'session_id': TOKEN, 'playlist_url': 'https://media1/secret'}, ('hls', 'live')),
                ('transcode', {'vod': True, 'session_id': TOKEN}, ('hls', 'vod'))):
            player.mode, player.session = mode, session
            player.publish_chrome()
            value = mpv.set.call_args.args[1]
            self.assertEqual(value['playback'], {'mode': mode, 'transport': expected[0],
                                               'session': expected[1]})
            for secret in (TOKEN, '/private/', 'https://'):
                self.assertNotIn(secret, json.dumps(value))
        player.mode, player.session = TOKEN, None
        player.publish_chrome()
        self.assertEqual(mpv.set.call_args.args[1]['playback'],
                         {'mode': None, 'transport': None, 'session': None})

    def test_tone_mapping_requires_current_server_processing_evidence(self):
        http, mpv = mock.Mock(), mock.Mock()
        player = Playback(http, mpv, {'file_id': FILE_ID}, {}, lambda: 0, lambda _: None)
        player.session = {'session_id': 'current'}
        def refresh():
            player.refresh_tone_mapping()
            probe = player._tone_mapping_probe
            if probe is not None:
                probe[1].result(timeout=2)
                player.refresh_tone_mapping(start_probe=False)
        for source in ('cll', 'mdcv', 'default'):
            http.request.return_value = (200, {'id': 'current', 'tone_map_peak_nits': 1000,
                                               'tone_map_peak_source': source})
            refresh()
            player.publish_chrome()
            self.assertTrue(mpv.set.call_args.args[1]['tone_mapping'])
        http.request.return_value = 200, {'id': 'current', 'tone_mapped': True}
        refresh()
        self.assertTrue(mpv.set.call_args.args[1]['tone_mapping'])
        http.request.return_value = 200, {'id': 'current', 'tone_mapped': False,
                                          'tone_map_peak_nits': 1000, 'tone_map_peak_source': 'cll'}
        refresh()
        self.assertFalse(mpv.set.call_args.args[1]['tone_mapping'])
        player.session = {'session_id': 'replacement'}
        player.publish_chrome()
        self.assertFalse(mpv.set.call_args.args[1]['tone_mapping'])
        for status, body in ((200, {'id': 'current', 'tone_map_peak_nits': 1000, 'tone_map_peak_source': 'cll'}),
                             (200, {'id': 'replacement', 'tone_map_peak_nits': True, 'tone_map_peak_source': 'cll'}),
                             (200, {'id': 'replacement', 'tone_map_peak_nits': 1000, 'tone_map_peak_source': 'unknown'}),
                             (503, {})):
            http.request.return_value = status, body
            refresh()
            player.publish_chrome()
            self.assertFalse(mpv.set.call_args.args[1]['tone_mapping'])
        generation = '47b48458-a01e-4df2-9476-4d46892400b0'
        report = {'generation': generation, 'sdr_processed': True, 'hdr10_enhanced': False,
                  'fel_contributed': False, 'applied_operations': [{'DisplayTargetMapping': {'nits': 100}}, 'Bt709Gamma24Conversion']}
        player.session.update(control={'generation': generation}, effective_processing=report,
                              delivered_dynamic_range='sdr')
        refresh()
        self.assertTrue(mpv.set.call_args.args[1]['tone_mapping'])
        report['generation'] = 'stale'
        refresh()
        self.assertFalse(mpv.set.call_args.args[1]['tone_mapping'])
        report['generation'] = generation
        player.session['control']['url'] = '/api/v1/hls/replacement/control'
        player.control_body = mock.Mock(return_value={})
        http.request.return_value = 200, {'protocol': 'plurx-playback-control-v1',
                                         'generation': generation, 'effective_processing': report}
        player.heartbeat()
        refresh()
        self.assertTrue(mpv.set.call_args.args[1]['tone_mapping'])
        http.request.return_value = 200, {'protocol': 'plurx-playback-control-v1', 'generation': generation}
        player.heartbeat()
        refresh()
        self.assertFalse(mpv.set.call_args.args[1]['tone_mapping'])

    def test_slow_tone_mapping_telemetry_keeps_input_loop_responsive(self):
        entered, release = Event(), Event()
        http, mpv = mock.Mock(), mock.Mock()
        def request(*args, **kwargs):
            entered.set()
            release.wait(timeout=2)
            return 200, {'id': 'retired', 'tone_map_peak_nits': 1000, 'tone_map_peak_source': 'cll'}
        http.request.side_effect = request
        player = Playback(http, mpv, {'file_id': FILE_ID}, {}, lambda: 0, lambda _: None)
        player.session = {'session_id': 'retired'}
        try:
            player.refresh_tone_mapping()
            self.assertTrue(entered.wait(timeout=1))
            self.assertFalse(player._tone_mapping_probe[1].done())
            player.session = {'session_id': 'successor'}
            player.on_event = mock.Mock(return_value=False)
            mpv.events.return_value = [{'event': 'client-message', 'args': ['close']}]
            player.loop()
            player.on_event.assert_called_once()
            self.assertFalse(player._tone_mapping_probe[1].done(), 'close handled while telemetry is blocked')
        finally:
            release.set()
            player._tone_mapping_probe[1].result(timeout=2)
        player.refresh_tone_mapping(start_probe=False)
        self.assertIsNone(player.tone_mapping_session, 'retired response cannot light successor pill')

    def test_hdr_tone_mapping_accepts_omitted_false_sdr_flag(self):
        player = Playback(mock.Mock(), mock.Mock(), {'file_id': FILE_ID}, {}, lambda: 0, lambda _: None)
        generation = '47b48458-a01e-4df2-9476-4d46892400b0'
        report = {'generation': generation, 'hdr10_enhanced': True, 'fel_contributed': False,
                  'applied_operations': [{'DisplayTargetMapping': {'nits': 600}}]}
        player.session = {'session_id': 'current', 'control': {'generation': generation},
                          'delivered_dynamic_range': 'hdr10', 'effective_processing': report}
        self.assertTrue(player.effective_tone_mapping(), 'server omits sdr_processed when false')
        for value in (None, 0, 'false', True):
            report['sdr_processed'] = value
            self.assertFalse(player.effective_tone_mapping())
        report['sdr_processed'] = False
        self.assertTrue(player.effective_tone_mapping())

    def edition_player(self, resume):
        # Session-only choices, with no output identity and no preference files.
        props = {"edition-list": [{}, {}], "edition": "auto", "current-edition": 0,
                 "duration": 10.0, "time-pos": 9.0}
        mpv, http = mock.Mock(closed=False), mock.Mock()
        mpv.get.side_effect = props.get
        http.url.side_effect = lambda url: url
        http.request.return_value = (200, {})
        player = Playback(http, mpv, {"file_id": FILE_ID, "item_id": ITEM_ID}, {}, lambda: 0,
                          lambda _: None, preferences=mock.Mock(defaults=None, path=Path("playback.json")))
        player.mode, player.started = "direct", True
        player.delivery = {"url": "/clip"}
        player.decision = {"source": {"duration_ms": 10_000}}
        player.title.restore()
        alternate = TitleChoices(None, None)
        alternate.save(resume=resume)
        player.title.edition_records[1] = alternate
        return player, props

    def test_title_edition_error_retry_and_pinned_fallback_reopen_at_zero(self):
        for pinned in (False, True):
            with self.subTest(pinned=pinned):
                player, props = self.edition_player(4_000)
                if pinned:
                    player.speaker_atmos.pin = "a" * 64
                player.cinema_action(["cinema-title", "edition:1"])
                self.assertEqual(player.title.edition_records[0].values["resume"], 9_000)
                player.on_event({"event": "end-file", "reason": "error"})
                if not pinned:
                    player.mpv.command.assert_not_called()
                    player.cinema_action(["cinema-retry"])
                self.assertEqual(player.speaker_atmos_unpinned, pinned)
                player.mpv.command.assert_called_once_with("loadfile", "/clip", "replace")
                starts = [c.args[1] for c in player.mpv.set.call_args_list if c.args[0] == "start"]
                self.assertEqual([float(value) for value in starts], [0, 0])
                self.assertIsNone(player.position_ms())
                props.update({"current-edition": 1, "duration": 8.0, "time-pos": 0.0})
                player.on_event({"event": "start-file"})
                player.on_event({"event": "file-loaded"})
                player.title.restore()
                self.assertEqual(player.mpv.command.call_count, 1)
                player.on_event({"event": "playback-restart"})
                player.title.restore()
                player.mpv.command.assert_called_with("seek", 4.0, "absolute+exact")
                # The next failure belongs to the confirmed cut and keeps its position.
                props["time-pos"] = 5.0
                player.progress("tick")
                player.on_event({"event": "end-file", "reason": "error"})
                player.cinema_action(["cinema-retry"])
                self.assertIn(mock.call("start", "5.000"), player.mpv.set.call_args_list)
                self.assertEqual([c.args[2]["position_ms"] for c in player.http.request.call_args_list],
                                 [9_000])

    def test_title_edition_retry_ignores_position_until_active_cut_is_known(self):
        player, props = self.edition_player(4_000)
        player.cinema_action(["cinema-title", "edition:1"])
        # A restart may expose the previous timestamp before the cut is known.
        props["current-edition"] = None
        player.on_event({"event": "file-loaded"})
        player.on_event({"event": "playback-restart"})
        player.title.restore()
        self.assertIsNone(player.title.edition)
        player.on_event({"event": "end-file", "reason": "error"})
        player.cinema_action(["cinema-retry"])
        self.assertIn(mock.call("start", "0.000"), player.mpv.set.call_args_list)
        player.mpv.command.assert_called_once_with("loadfile", "/clip", "replace")

    def test_title_edition_resume_requires_known_cut_duration_and_position_before_end(self):
        for duration in (8.0, None):
            with self.subTest(duration=duration):
                player, props = self.edition_player(8_000)
                player.cinema_action(["cinema-title", "edition:1"])
                props.update({"current-edition": 1, "duration": duration, "time-pos": 0.0})
                player.on_event({"event": "file-loaded"})
                player.on_event({"event": "playback-restart"})
                player.title.restore()
                self.assertEqual(player.title.edition, 1)
                player.mpv.command.assert_not_called()

    def test_queued_restart_before_next_file_cannot_restore_previous_cut(self):
        player = Playback(mock.Mock(), mock.Mock(), {'file_id': FILE_ID}, {}, lambda: 0, lambda _: None)
        player.mode = "direct"
        player.load("next.mkv", 0)
        player.on_event({"event": "playback-restart"})
        self.assertTrue(player.loading)
        self.assertFalse(player.started)
        player.on_event({"event": "start-file"})
        player.on_event({"event": "file-loaded"})
        self.assertFalse(player.awaiting_file)

    def test_queued_incumbent_restart_cannot_commit_unloaded_quality(self):
        player = Playback(mock.Mock(), mock.Mock(), {'file_id': FILE_ID}, {}, lambda: 0, lambda _: None)
        player.started, player.loading = True, True
        player.pending_quality = {'loaded': False}
        player.settle_quality = mock.Mock()
        player.progress = mock.Mock()
        player.on_event({'event': 'playback-restart'})
        player.settle_quality.assert_not_called()
        self.assertTrue(player.loading)
        player.on_event({'event': 'file-loaded'})
        player.on_event({'event': 'playback-restart'})
        player.settle_quality.assert_called_once_with()

    def test_window_close_after_admission_still_owns_both_sessions_for_cleanup(self):
        mpv = mock.Mock()
        mpv.get.return_value = False
        player = Playback(mock.Mock(), mpv, {'file_id': FILE_ID}, {}, lambda: 0, lambda _: None)
        player.started = True
        player.mode = 'transcode'
        player.session = {'session_id': 'incumbent'}
        player.decision = {'quality_candidates': [{'route': 'encode', 'decoder_compatible': True, 'target_height': 1080}]}
        candidate = {'session_id': 'candidate', 'vod': True}
        for name in ('publish_chrome', 'progress', 'decide', 'plan_subtitle', '_final_progress', '_final_mapper', '_report_failure'):
            setattr(player, name, mock.Mock())
        player.create_session = mock.Mock(return_value=candidate)
        player.position_ms = mock.Mock(return_value=65000)
        player.delete_session = mock.Mock()
        mpv.set.side_effect = MpvError('window closed')
        with self.assertRaises(MpvError):
            player.change_quality('1080')
        player.finish()
        self.assertEqual(player.delete_session.call_args_list,
                         [mock.call(candidate), mock.call({'session_id': 'incumbent'})])

    def test_advertised_generation_or_owner_epoch_restarts_same_session_sequence(self):
        for field, replacement in (('generation', 'new-generation'), ('control_epoch', 2)):
            with self.subTest(field=field):
                mpv, http = mock.Mock(), mock.Mock()
                mpv.get.side_effect = lambda _name, default=None: default
                http.request.return_value = (200, {})
                player = Playback(http, mpv, {'file_id': FILE_ID}, {}, lambda: 0, lambda _: None)
                player.position_ms = mock.Mock(return_value=65000)
                player.session = {'session_id': 'same-session',
                                  'control': {'url': '/same/control', 'generation': 'initial-generation',
                                              'control_epoch': 1}}
                player.heartbeat()
                player.heartbeat()
                player.session['control'][field] = replacement
                player.heartbeat()
                player.heartbeat()
                exchanges = [call for call in http.request.call_args_list if call.args[0] == 'POST']
                controls = [call.args[2] for call in exchanges]
                self.assertEqual([body['sequence'] for body in controls], [1, 2, 1, 2])
                initial = 'initial-generation' if field == 'generation' else 1
                self.assertEqual([body[field] for body in controls], [initial, initial, replacement, replacement])
                self.assertEqual([call.args[1] for call in exchanges], ['/same/control'] * 4)
                self.assertEqual({body['client_instance_id'] for body in controls}, {player.client_instance_id})

    def test_quality_rollback_resumes_incumbent_sequence_after_candidate_controls(self):
        mpv, http = mock.Mock(), mock.Mock()
        mpv.get.side_effect = lambda _name, default=None: default
        http.request.return_value = (200, {})
        http.url.side_effect = lambda url: url
        player = Playback(http, mpv, {'file_id': FILE_ID}, {}, lambda: 0, lambda _: None)
        incumbent = {'session_id': 'incumbent', 'playlist_url': '/old.m3u8',
                     'control': {'url': '/old/control', 'generation': 'old', 'control_epoch': 1}}
        candidate = {'session_id': 'candidate', 'playlist_url': '/new.m3u8', 'vod': True,
                     'control': {'url': '/new/control', 'generation': 'new', 'control_epoch': 1}}
        player.started, player.mode, player.session = True, 'transcode', incumbent
        player.decision = {'quality_candidates': [
            {'route': 'encode', 'decoder_compatible': True, 'target_height': 1080}]}
        for name in ('publish_chrome', 'progress', 'decide', 'plan_subtitle', 'load', 'show_film_timeline'):
            setattr(player, name, mock.Mock())
        player.position_ms = mock.Mock(return_value=65000)
        player.create_session = mock.Mock(return_value=candidate)
        player.delete_session = mock.Mock()
        player.heartbeat()
        player.heartbeat()
        player.change_quality('1080')
        player.heartbeat()
        player.heartbeat()
        player.settle_quality('Candidate failed after its control exchanges')
        player.heartbeat()
        controls = [(call.args[1], call.args[2]) for call in http.request.call_args_list
                    if call.args[0] == 'POST']
        self.assertEqual([(url, body['sequence']) for url, body in controls],
                         [('/old/control', 1), ('/old/control', 2),
                          ('/new/control', 1), ('/new/control', 2), ('/old/control', 3)])
        self.assertEqual([body['generation'] for _, body in controls], ['old', 'old', 'new', 'new', 'old'])
        self.assertEqual({body['client_instance_id'] for _, body in controls}, {player.client_instance_id})
        player.delete_session.assert_called_once_with(candidate)

    def test_authored_hdr10plus_choice_is_asked_of_the_server_and_rendered_as_decided(self):
        mpv, http = mock.Mock(), mock.Mock()
        mpv.get.side_effect = lambda _name, default=None: default
        http.url.side_effect = lambda url: url
        player = Playback(http, mpv, {'file_id': FILE_ID}, {}, lambda: 0, lambda _: None)
        base = {'source': {'hdr': 'dolby_vision', 'dv_profile': 8, 'hdr10plus_authored': True},
                'delivered_dynamic_range': 'hdr10', 'delivered_hdr10plus': 'copied',
                'delivery': {'mode': 'direct', 'url': '/direct'}}
        http.request.return_value = (200, base)
        player.decide()
        self.assertNotIn('overrides', http.request.call_args.args[2], 'Dolby Vision unless asked')
        player.hdr_base = True
        player.decide()
        self.assertEqual(http.request.call_args.args[2]['overrides'], {'compatible_hdr_base': True})
        self.assertEqual(http.request.call_args.args[2]['caps'], {}, 'capabilities are not lowered')

        # A direct play reads the file without its Dolby Vision only when the
        # decision answered the HDR10 base.
        player.apply_hdr_base()
        mpv.command.assert_called_once_with('vf', 'add', '@plurx-hdr-base:format:dolbyvision=no')
        player.apply_hdr_base()
        self.assertEqual(mpv.command.call_count, 1, 'applied once')
        player.decision = {**base, 'delivered_dynamic_range': 'dolby_vision'}
        player.apply_hdr_base()
        mpv.command.assert_called_with('vf', 'remove', '@plurx-hdr-base')
        player.decision = base
        player.apply_hdr_base()
        player.title.prepare_next()
        mpv.command.assert_called_with('vf', 'remove', '@plurx-hdr-base')
        self.assertFalse(player.hdr_base, 'the next title starts from Dolby Vision')

        # A remux echoes the decision's plan; the decision already declined
        # Dolby Vision, so create needs no override of its own.
        player.hdr_base, player.mode = True, 'remux'
        player.delivery = {'preserve_dolby_vision': False, 'sessions_url': '/sessions'}
        player._call = mock.Mock(return_value=(201, {'session_id': 's', 'playlist_url': '/p.m3u8'}))
        player.create_session(0)
        created = player._call.call_args.args[2]
        self.assertNotIn('overrides', created)
        self.assertFalse(created['preserve_dolby_vision'])

    def test_authored_hdr10plus_reopen_refused_by_an_older_server_rolls_back(self):
        mpv, http = mock.Mock(), mock.Mock()
        mpv.get.side_effect = lambda _name, default=None: default
        http.url.side_effect = lambda url: url
        player = Playback(http, mpv, {'file_id': FILE_ID}, {}, lambda: 0, lambda _: None)
        incumbent = {'source': {'hdr': 'dolby_vision', 'dv_profile': 8, 'hdr10plus_authored': True},
                     'delivered_dynamic_range': 'dolby_vision', 'delivery': {'mode': 'direct', 'url': '/direct'}}
        player.started, player.mode, player.decision = True, 'direct', incumbent
        player.delivery = incumbent['delivery']
        player.mpv.plurx_drops_dolby_vision = True
        for name in ('publish_chrome', 'progress', 'load', 'show_film_timeline'):
            setattr(player, name, mock.Mock())
        player.position_ms = mock.Mock(return_value=65000)
        # An older server ignores the unknown override and answers Dolby Vision.
        http.request.return_value = (200, incumbent)
        player.replace_session(hdr_base=True, updates={'range': 'hdr10plus'})
        self.assertFalse(player.hdr_base, 'the incumbent state is restored')
        self.assertEqual(player.chrome_error, "This server cannot play the title's own HDR10+")
        player.load.assert_not_called()
        self.assertEqual(http.request.call_args.args[2]['overrides'], {'compatible_hdr_base': True})

    def test_saved_authored_hdr10plus_is_asked_for_even_when_auto_transcodes(self):
        mpv, http = mock.Mock(), mock.Mock()
        mpv.get.side_effect = lambda _name, default=None: default
        player = Playback(http, mpv, {'file_id': FILE_ID}, {}, lambda: 0, lambda _: None)
        player.mode = 'transcode'
        player.decision = {'source': {'hdr': 'dolby_vision', 'dv_profile': 7, 'hdr10plus_authored': True}}
        title = player.title
        title.choices.values = {'range': 'hdr10plus', 'quality': 'original'}
        self.assertTrue(title.saved_hdr_base(), 'the reopen at Original quality decides the mode')
        mpv.command.assert_not_called()
        player.decision['source']['hdr10plus_authored'] = False
        self.assertFalse(title.saved_hdr_base())
        self.assertEqual(player.chrome_error, 'No HDR10+ of its own · Using Dolby Vision')

    def test_authored_hdr10plus_choice_reopens_through_the_decision_or_explains(self):
        mpv, http = mock.Mock(), mock.Mock()
        mpv.get.side_effect = lambda name, default=None: ['tv'] if name == 'display-names' else default
        player = Playback(http, mpv, {'file_id': FILE_ID}, {}, lambda: 0, lambda _: None)
        player.started, player.mode = True, 'remux'
        player.replace_session = mock.Mock()
        title = player.title
        title.edition, title.displays, title.sink = 0, ['tv'], None
        for authored, reason in ((None, 'Not checked yet'), (False, 'No HDR10+ of its own')):
            player.decision = {'source': {'hdr': 'dolby_vision', 'dv_profile': 7, 'hdr10plus_authored': authored}}
            title.action('range', 'hdr10plus')
            self.assertEqual(player.chrome_error, reason)
        player.replace_session.assert_not_called()
        player.decision = {'source': {'hdr': 'dolby_vision', 'dv_profile': 7, 'hdr10plus_authored': True}}
        title.action('range', 'hdr10plus')
        player.replace_session.assert_called_once_with(hdr_base=True, updates={'range': 'hdr10plus'})
        player.hdr_base = True
        title.action('range', 'auto')
        player.replace_session.assert_called_with(hdr_base=False, updates={'range': None})

    def test_autoplay_saves_atomically_and_failed_save_preserves_effective_choice(self):
        with tempfile.TemporaryDirectory() as root:
            prefs = Preferences(root)
            prefs.set_autoplay(False)
            self.assertFalse(Preferences(root).autoplay_next)
            with mock.patch('plurx_player.cinema.os.replace', side_effect=OSError('read only')):
                with self.assertRaises(OSError):
                    prefs.set_autoplay(True)
            self.assertFalse(prefs.autoplay_next)
            self.assertEqual([p.name for p in Path(root).iterdir()], ['playback.json'])


class CinemaControls(LauncherCase):
    def intent_at(self, when, *args):
        self.clock.at(when, lambda: self.mpv.emit({'event': 'client-message', 'args': list(args)}))

    def chrome(self):
        return [c[2] for c in self.mpv.commands() if c[:2] == ['set_property', 'user-data/cinema']]

    def saved_choices(self):
        key = title_key(self.server.origin, {"id": 42}, ITEM_ID, FILE_ID, 0, ["panel"], "speakers", "tv")
        return TitleChoices(Path(self.config), key)

    def saved_quality(self):
        return self.saved_choices().values.get("quality", "auto")

    def advertise_quality(self):
        self.server.redeem_body["user"] = {"id": 42}
        self.routes = support.FakeRoutes(Route(sink="speakers"))
        self.mpv.props(display_names=["panel"])
        self.server.decision['quality_candidates'] = [
            {'route': 'encode', 'decoder_compatible': True, 'target_height': 1080}]

    def test_title_restores_quality_audio_and_shifted_captions_then_auto(self):
        self.advertise_quality()
        self.server.redeem_body.update(audio=None, subtitle=None)
        self.server.origins = [60_000, 62_000, 63_000]
        self.server.decision['audio'][1]['language'] = 'pt-BR'
        self.server.decision['subtitles'][0]['language'] = 'zh-Hant'
        self.saved_choices().save(quality="1080", audio=track_ref({"index": 0, "language": "pt-BR"}),
                                  subtitle=track_ref({"index": 2, "language": "zh-Hant"}),
                                  zoom=0.2, audio_delay=0.1, sub_delay=-0.3)
        self.intent_at(7, "cinema-quality", "auto")
        self.close_at(14)
        self.assertEqual(self.run_launcher(), 0)
        creates = [r["body"] for r in self.server.calls("POST", pattern=r"/hls/sessions$")]
        self.assertEqual(len(creates), 3)
        self.assertEqual(creates[1]["height"], 1080)
        self.assertTrue(creates[2]["quality_auto"])
        for request in creates[1:]:
            self.assertEqual((request["start"], request["audio"]), (65, 1))
        self.assertEqual(self.playback_commands("set_property", "sub-delay")[-1][2], -63.3)
        self.assertEqual(self.playback_commands("set_property", "audio-delay")[-1][2], 0.1)
        self.assertEqual(self.playback_commands("set_property", "video-zoom")[-1][2], 0.2)
        self.assertEqual(self.saved_quality(), "auto")
        self.assertNotIn("quality", self.saved_choices().values)

    def test_title_explicit_handoff_and_caption_off_override_saved_tracks(self):
        self.advertise_quality()
        self.server.redeem_body.update(audio=1, subtitle=-1)
        self.saved_choices().save(audio=track_ref({"index": 0}), subtitle=track_ref({"index": 2}))
        self.intent_at(5, "cinema-quality", "1080")
        self.close_at(11)
        self.assertEqual(self.run_launcher(), 0)
        self.assertFalse(self.playback_commands("sub-add"))
        for request in self.server.calls("POST", pattern=r"/decision$"):
            self.assertEqual(request["query"]["audio"], ["1"])
            self.assertEqual(request["query"]["subtitle"], ["-1"])

    def test_title_changed_sink_restores_mapping_and_zoom_without_reopening(self):
        self.advertise_quality()
        self.mpv.props(track_list=[{"type": "video", "selected": True, "dolby-vision-profile": 7}])
        self.mpv.props(**{"options/dv-brightness": "relative"})
        self.intent_at(4, "cinema-title", "brightness:absolute")
        self.intent_at(5, "cinema-title", "zoom:+")
        self.clock.at(7, lambda: setattr(self.routes, "current", Route("headphones")))
        self.close_at(12)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(len(self.playback_commands("loadfile")), 1)
        self.assertEqual(self.saved_choices().values, {"brightness": "absolute", "zoom": 0.1})
        self.assertEqual(self.playback_commands("set_property", "video-zoom")[-1][2], 0)
        self.assertTrue(self.chrome()[-1]["output"][0]["selected"])

    def chain_choices(self, chain):
        key = title_key(self.server.origin, {"id": 42}, ITEM_ID, FILE_ID, 0, ["panel"], "speakers", chain)
        return TitleChoices(Path(self.config), key)

    def test_title_receiver_on_the_same_port_and_sink_has_its_own_choices(self):
        self.advertise_quality()
        self.server.redeem_body.update(audio=1, subtitle=2)
        self.saved_choices().save(zoom=0.2)
        self.chain_choices("avr").save(quality="1080", zoom=0.5)
        self.clock.at(3, lambda: self.mpv.props(time_pos=20))
        self.clock.at(4, lambda: setattr(self, "chain", "avr"))
        # Before the change settles, a pick must not be saved for the TV.
        self.intent_at(4.5, "cinema-title", "zoom:+")
        self.clock.at(16, lambda: setattr(self, "chain", "tv"))
        self.close_at(30)
        self.assertEqual(self.run_launcher(), 0)
        self.assertTrue(any("Output changed" in (c["error"] or "") for c in self.chrome()))
        creates = [r["body"] for r in self.server.calls("POST", pattern=r"/hls/sessions$")]
        self.assertEqual([c.get("height") for c in creates], [None, 1080, None])
        self.assertEqual({c.get("audio") for c in creates}, {creates[0].get("audio")})
        self.assertEqual(creates[1]["start"], 80.0, "60 s origin + 20 s into the session")
        zooms = [c[2] for c in self.playback_commands("set_property", "video-zoom")]
        self.assertEqual([z for i, z in enumerate(zooms) if i == 0 or z != zooms[i - 1]], [0.2, 0.5, 0.2])
        self.assertEqual(self.saved_choices().values, {"zoom": 0.2})
        self.assertEqual(self.chain_choices("avr").values, {"quality": "1080", "zoom": 0.5})

    def test_title_brief_loss_of_display_identity_changes_nothing(self):
        self.advertise_quality()
        self.saved_choices().save(quality="1080", zoom=0.2)
        self.clock.at(8, lambda: setattr(self, "chain", None))
        self.clock.at(10, lambda: setattr(self, "chain", "tv"))
        self.close_at(20)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(len(self.server.calls("POST", pattern=r"/hls/sessions$")), 2)
        self.assertTrue(self.chrome()[-1]["remember"])

    def test_title_unidentified_equipment_is_not_remembered(self):
        self.advertise_quality()
        self.chain = None
        self.intent_at(4, "cinema-title", "zoom:+")
        self.close_at(9)
        self.assertEqual(self.run_launcher(), 0)
        self.assertFalse(self.chrome()[-1]["remember"])
        self.assertFalse((Path(self.config) / "titles").exists())

    def heights(self):
        return [r["body"].get("height") for r in self.server.calls("POST", pattern=r"/hls/sessions$")]

    def zooms(self):
        values = [c[2] for c in self.playback_commands("set_property", "video-zoom")]
        return [z for i, z in enumerate(values) if i == 0 or z != values[i - 1]]

    def test_title_new_sink_never_borrows_the_old_equipments_choices(self):
        self.advertise_quality()
        self.saved_choices().save(zoom=0.2)
        for chain, choices in (("tv", {"zoom": 0.7}), ("avr", {"quality": "1080", "zoom": 0.5})):
            key = title_key(self.server.origin, {"id": 42}, ITEM_ID, FILE_ID, 0, ["panel"], "receiver", chain)
            TitleChoices(Path(self.config), key).save(**choices)

        def switch():
            self.routes.current, self.chain = Route("receiver"), None
        self.clock.at(4, switch)
        self.clock.at(6, lambda: setattr(self, "chain", "avr"))
        self.close_at(18)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(self.zooms(), [0.2, 0.5])
        self.assertEqual(self.heights(), [None, 1080])

    def test_title_superseded_route_still_restores_the_receivers_quality(self):
        self.advertise_quality()
        self.chain_choices("avr").save(quality="1080")

        def switch():
            self.routes.current, self.chain = Route("speakers", 8), "avr"
        self.clock.at(4, switch)
        request, moved = Http.request, []

        def move_again(client, method, path, body=None, **kwargs):
            if "/decision" in path and self.clock() > 4 and not moved:
                moved.append(self.clock())
                self.routes.current = Route("speakers", 6)
            return request(client, method, path, body, **kwargs)
        self.close_at(18)
        with (mock.patch.object(Http, "request", move_again),
              mock.patch("plurx_player.launcher.scoped_cinema", return_value=True)):
            self.assertEqual(self.run_launcher(), 0)
        self.assertTrue(moved)
        self.assertEqual(self.heights(), [None, 1080])

    def test_title_late_identity_restores_saved_tracks_unless_picked(self):
        for pick, audio in ((None, 0), ("audio:7", 1)):
            with self.subTest(pick=pick):
                self.tearDown()
                self.setUp()
                self.advertise_quality()
                self.server.redeem_body.update(audio=None, subtitle=None)
                self.server.decision["audio"][1]["language"] = "pt-BR"
                first = self.server.decision["audio"][0]
                self.saved_choices().save(quality="1080", audio=track_ref(first))
                self.chain = None
                self.clock.at(5, lambda: setattr(self, "chain", "tv"))
                if pick:
                    self.mpv.props(track_list=[{"type": "audio", "id": 7, "selected": False}])
                    with mock.patch("plurx_player.title_controls.source_index", return_value=1):
                        self.intent_at(3, "cinema-title", pick)
                        self.close_at(16)
                        self.assertEqual(self.run_launcher(), 0)
                else:
                    self.close_at(16)
                    self.assertEqual(self.run_launcher(), 0)
                create = self.server.calls("POST", pattern=r"/hls/sessions$")[-1]["body"]
                self.assertEqual((create["height"], create["audio"]), (1080, audio))

    def test_title_equipment_off_for_a_while_keeps_the_stream(self):
        self.advertise_quality()
        self.saved_choices().save(quality="1080", zoom=0.2)

        def off():
            self.chain = None
            self.mpv.props(display_names=[])
        self.clock.at(6, off)
        # Unidentified by now: a pick works, but only for the session.
        self.intent_at(12, "cinema-title", "zoom:+")

        def on():
            self.chain = "tv"
            self.mpv.props(display_names=["panel"])
        self.clock.at(15, on)
        self.close_at(24)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(self.heights(), [None, 1080])
        self.assertTrue(any(not c["remember"] for c in self.chrome()))
        self.assertTrue(self.chrome()[-1]["remember"])
        self.assertEqual(self.zooms(), [0.2, 0.3, 0.2])
        self.assertEqual(self.saved_choices().values, {"quality": "1080", "zoom": 0.2})

    def test_title_window_moved_by_a_short_hotplug_does_not_reopen(self):
        self.advertise_quality()
        self.saved_choices().save(quality="1080")
        for when, display in ((6, "laptop"), (8.8, "panel")):
            self.clock.at(when, lambda display=display: self.mpv.props(display_names=[display]))
        self.close_at(16)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(self.heights(), [None, 1080])

    def test_title_displays_are_read_once_then_followed_by_notification(self):
        # A reading waits for mpv's video thread, which a stalled desktop can
        # hold for seconds while the sound runs out.
        self.advertise_quality()
        key = title_key(self.server.origin, {"id": 42}, ITEM_ID, FILE_ID, 0, ["laptop"], "speakers", "tv")
        TitleChoices(Path(self.config), key).save(zoom=0.5)
        self.clock.at(20, lambda: self.mpv.props(display_names=["laptop"]))
        self.close_at(40)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(self.zooms()[-1], 0.5)
        self.assertLessEqual(len(self.playback_commands("get_property", "display-names")), 1)

    def test_title_failed_display_reading_keeps_or_awaits_the_value(self):
        # mpv answers nothing within the time limit while the desktop stalls.
        answers = {}
        mpv = mock.Mock()
        mpv.get.side_effect = lambda name, default=None: answers.get(name, default)
        player = Playback(mock.Mock(), mpv, {'file_id': FILE_ID}, {}, lambda: 0, lambda _: None)
        player.displays_observed = True
        read = player.title.read_displays
        self.assertIsNone(read())
        answers["display-names"] = ["tv"]
        self.assertEqual(read(), ["tv"], "a failed reading is repeated")
        answers.clear()
        for data in ({"data": ["laptop"]}, {}):  # Moved, then no window.
            player.on_event({"event": "property-change", "name": "display-names", **data})
            self.assertEqual(read(), data.get("data"))
        self.assertEqual(mpv.get.call_args_list.count(mock.call("display-names")), 2)

    def test_title_refused_picks_do_not_postpone_the_new_equipment(self):
        self.advertise_quality()
        self.chain_choices("avr").save(zoom=0.5)
        self.clock.at(4, lambda: setattr(self, "chain", "avr"))
        # Each refused pick asks for a refresh, also after the change is due.
        for when in range(5, 14):
            self.intent_at(when, "cinema-title", "sub_delay:+")
        adopted = []
        self.clock.at(10, lambda: adopted.extend(self.zooms()))
        self.close_at(17)
        self.assertEqual(self.run_launcher(), 0)
        self.assertIn(0.5, adopted)

    def test_title_edition_resume_is_not_saved_for_other_equipment(self):
        self.advertise_quality()
        self.server.decision.update(method="direct_play", delivery={
            "mode": "direct", "url": f"/api/v1/files/{FILE_ID}/direct"})
        self.mpv.props(edition_list=[{}, {}], edition="auto", current_edition=0)
        self.saved_choices().save(resume=31_000)
        self.clock.at(9, lambda: setattr(self, "chain", "avr"))
        self.close_at(11)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(self.saved_choices().values, {"resume": 31_000})

    def receiver_choices(self, **choices):
        key = title_key(self.server.origin, {"id": 42}, ITEM_ID, FILE_ID, 0, ["panel"], "receiver", "avr")
        TitleChoices(Path(self.config), key).save(**choices)

    def with_route_claims(self):
        with mock.patch("plurx_player.launcher.scoped_cinema", return_value=True):
            self.assertEqual(self.run_launcher(), 0)

    def test_title_receiver_with_new_formats_reopens_once_when_identified(self):
        self.advertise_quality()
        self.receiver_choices(quality="1080")

        def switch():
            self.routes.current, self.chain = Route("receiver", 8), None
        self.clock.at(4, switch)
        self.clock.at(6, lambda: setattr(self, "chain", "avr"))
        self.close_at(18)
        self.with_route_claims()
        self.assertEqual(self.heights(), [None, 1080])

    def test_title_route_claim_does_not_wait_forever_for_equipment(self):
        self.advertise_quality()
        self.clock.at(4, lambda: setattr(self.routes, "current", Route("receiver", 8)))
        for when in range(4, 30):
            self.clock.at(when, lambda when=when: setattr(self, "chain", f"flapping {when}"))
        seen = []
        self.clock.at(16, lambda: seen.extend(self.heights()))
        self.close_at(31)
        self.with_route_claims()
        self.assertEqual(len(seen), 2)

    def test_title_route_superseded_while_loading_keeps_the_restored_quality(self):
        self.advertise_quality()
        self.chain_choices("avr").save(quality="1080")

        def switch():
            self.routes.current, self.chain = Route("speakers", 8), "avr"
        self.clock.at(4, switch)
        settle, moved = Playback.settle_quality, []

        def move_again(player, error=None):
            if player.pending_quality["route_key"] and not moved:
                moved.append(True)
                self.routes.current = Route("speakers", 6)
            return settle(player, error)
        self.close_at(24)
        with mock.patch.object(Playback, "settle_quality", move_again):
            self.with_route_claims()
        self.assertTrue(moved)
        self.assertEqual(self.heights()[-1], 1080)
        self.assertEqual(self.chrome()[-1]["quality"]["selected"], "1080")

    def test_title_superseded_route_keeps_session_choices_on_unidentified_output(self):
        self.advertise_quality()
        self.saved_choices().save(quality="1080", zoom=0.2)
        self.clock.at(6, lambda: setattr(self, "chain", None))
        self.clock.at(12, lambda: setattr(self.routes, "current", Route("speakers", 8)))
        request, moved = Http.request, []

        def move_again(client, method, path, body=None, **kwargs):
            if "/decision" in path and self.clock() > 12 and not moved:
                moved.append(True)
                self.routes.current = Route("speakers", 6)
            return request(client, method, path, body, **kwargs)
        self.close_at(26)
        with mock.patch.object(Http, "request", move_again):
            self.with_route_claims()
        self.assertTrue(moved)
        self.assertEqual(set(self.heights()[1:]), {1080})
        self.assertEqual(self.zooms(), [0.2])

    def test_title_short_hotplug_moving_sound_and_picture_does_not_reopen(self):
        self.advertise_quality()
        self.saved_choices().save(quality="1080")

        def move(sink, display, chain):
            self.routes.current, self.chain = sink, chain
            self.mpv.props(display_names=[display])
        self.clock.at(8, lambda: move(Route("builtin", 2), "laptop", "panel"))
        self.clock.at(10, lambda: move(Route("speakers"), "panel", "tv"))
        self.close_at(20)
        self.with_route_claims()
        self.assertEqual(self.heights(), [None, 1080])

    def test_title_identity_long_after_the_start_keeps_the_playing_tracks(self):
        self.advertise_quality()
        self.server.redeem_body.update(audio=None, subtitle=None)
        self.server.decision["audio"][1]["language"] = "pt-BR"
        self.saved_choices().save(zoom=0.2, audio=track_ref(self.server.decision["audio"][0]))
        self.chain = None
        self.clock.at(20, lambda: setattr(self, "chain", "tv"))
        self.close_at(30)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(self.heights(), [None])
        self.assertEqual(self.zooms()[-1], 0.2)

    def test_title_superseded_late_track_restore_is_retried_past_the_limit(self):
        self.advertise_quality()
        self.server.redeem_body.update(audio=None, subtitle=None)
        self.server.decision["audio"][1]["language"] = "pt-BR"
        self.saved_choices().save(audio=track_ref(self.server.decision["audio"][0]))
        self.chain = None

        def identify():
            self.routes.current, self.chain = Route("speakers", 8), "tv"
        self.clock.at(10.6, identify)
        request, moved = Http.request, []

        def move_again(client, method, path, body=None, **kwargs):
            if "/decision" in path and self.clock() > 11 and not moved:
                moved.append(True)
                self.clock.sleep(3)
                self.routes.current = Route("speakers", 6)
            return request(client, method, path, body, **kwargs)
        self.close_at(28)
        with mock.patch.object(Http, "request", move_again):
            self.with_route_claims()
        self.assertTrue(moved)
        create = self.server.calls("POST", pattern=r"/hls/sessions$")[-1]
        self.assertGreater(create["at"], 15)
        self.assertEqual(create["body"]["audio"], 0)

    def test_title_session_choices_survive_a_gap_in_the_active_edition(self):
        self.advertise_quality()
        self.server.decision.update(method="direct_play", delivery={
            "mode": "direct", "url": f"/api/v1/files/{FILE_ID}/direct"})
        self.mpv.props(edition_list=[{}, {}], edition="auto", current_edition=0)
        self.chain = None
        self.intent_at(4, "cinema-title", "zoom:+")
        for when, edition in ((6, None), (8, 0)):
            self.clock.at(when, lambda edition=edition: self.mpv.props(current_edition=edition))
            self.clock.at(when, lambda: self.mpv.emit({"event": "property-change", "name": "current-edition"}))
        self.close_at(12)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(self.zooms()[-1], 0.1)

    def test_title_unavailable_quality_can_be_forgotten_without_a_restart(self):
        self.advertise_quality()
        self.saved_choices().save(quality="720")
        self.intent_at(4, "cinema-quality", "auto")
        self.close_at(9)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(len(self.playback_commands("loadfile")), 1)
        self.assertTrue(any(c["quality"]["forget"] for c in self.chrome()))
        self.assertEqual(self.saved_choices().values, {})

    def test_title_editions_use_local_resume_without_overwriting_main_cut(self):
        self.advertise_quality()
        self.server.decision.update(method="direct_play", delivery={
            "mode": "direct", "url": f"/api/v1/files/{FILE_ID}/direct"})
        self.mpv.props(edition_list=[{}, {}], for_load=1,
                       track_list=[{"type": "audio", "id": 3}, {"type": "audio", "id": 7}])
        self.mpv.props(edition="auto", current_edition=0, duration=148.0)
        self.clock.at(5, lambda: self.mpv.props(current_edition=1))
        key = title_key(self.server.origin, {"id": 42}, ITEM_ID, FILE_ID, 1, ["panel"], "speakers", "tv")
        TitleChoices(Path(self.config), key).save(resume=147_000, zoom=0.3)
        self.intent_at(4, "cinema-title", "edition:1")
        # A previous seek may finish before the new cut loads.
        for when, event in ((4.5, "playback-restart"), (5, "file-loaded"), (6, "playback-restart")):
            self.clock.at(when, lambda event=event: self.mpv.emit({"event": event}))
        self.close_at(14)
        self.assertEqual(self.run_launcher(), 0)
        commands = self.mpv.commands()
        self.assertLess(commands.index(["set_property", "start", "0"]),
                        commands.index(["set_property", "edition", 1]))
        self.assertIn(["seek", 147.0, "absolute+exact"], commands)
        self.assertEqual(self.saved_choices().values["resume"], 65_000)
        self.assertEqual(self.chrome()[-1]["edition"], 1)
        self.assertEqual(self.playback_commands("set_property", "video-zoom")[-1][2], 0.3)
        self.assertTrue(all(r["body"]["position_ms"] == 65_000
                            for r in self.server.calls("POST", pattern=r"/progress$")))

    def test_title_auto_edition_uses_active_cut_and_resets_before_next(self):
        self.advertise_quality()
        self.advertise_next()
        self.server.decision.update(method="direct_play", delivery={
            "mode": "direct", "url": f"/api/v1/files/{FILE_ID}/direct"})
        self.mpv.props(edition="auto", edition_list=[{}, {}], current_edition=1,
                       track_list=[{"type": "audio", "id": 3}, {"type": "audio", "id": 7}])
        self.intent_at(4, "cinema-title", "edition:0")
        self.clock.at(5, lambda: self.mpv.props(current_edition=0))
        for when, event in ((5, "file-loaded"), (6, "playback-restart")):
            self.clock.at(when, lambda event=event: self.mpv.emit({"event": event}))
        self.intent_at(9, "cinema-next")
        self.close_at(14)
        self.assertEqual(self.run_launcher(), 0)
        self.assertTrue(any(c["edition"] == 1 for c in self.chrome()))
        commands = self.mpv.commands()
        restore = commands.index(["set_property", "edition", "auto"])
        self.assertLess(commands.index(["stop"]), restore)
        self.assertLess(restore, commands.index(self.playback_commands("loadfile")[-1]))

    def play_original_with_captions(self):
        self.advertise_quality()
        self.server.redeem_body.update(audio=None, subtitle=None)
        self.server.decision.update(method="direct_play", delivery={
            "mode": "direct", "url": f"/api/v1/files/{FILE_ID}/direct"})
        self.mpv.props(sid=5, track_list=[{"type": "audio", "id": 3}, {"type": "audio", "id": 7},
                                          {"type": "sub", "id": 5, "selected": True}, {"type": "sub", "id": 6}])
        self.clock.at(6, lambda: self.server.decision.update(support.transcode_decision()))

    def test_quality_change_plays_on_while_the_server_prepares_captions(self):
        # Observed on a real film: the first request for a caption track took
        # over a minute, and mpv answered nothing until it was done.
        self.inline_captions.stop()
        self.play_original_with_captions()
        self.intent_at(5, "cinema-title", "sub:5")
        self.server.caption_gate.clear()
        self.addCleanup(self.server.caption_gate.set)
        self.intent_at(7, "cinema-quality", "1080")
        early = []
        self.clock.at(40, lambda: early.extend(self.playback_commands("sub-add")))

        def finish():
            self.server.caption_gate.set()
            limit = time.monotonic() + 15
            while not list(Path(self.runtime).glob("*/captions-*.vtt")) and time.monotonic() < limit:
                time.sleep(0.01)
        self.clock.at(41, finish)
        self.close_at(70)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(early, [])
        told = [c for c in self.playback_commands("show-text") if c[1] == "The server is preparing the captions"]
        self.assertEqual(len(told), 1)
        self.assertEqual(self.saved_quality(), "1080")
        self.assertEqual(len(self.playback_commands("loadfile")), 2, "the new stream was kept")
        self.assertEqual(len(self.playback_commands("sub-add")), 1)
        self.assertEqual(len(self.server.calls("GET", pattern=r"/subs/2$")), 1)

    def test_captions_are_asked_for_again_when_the_server_says_not_yet(self):
        self.play_original_with_captions()
        self.server.caption_status = [503, 503]
        self.intent_at(5, "cinema-title", "sub:5")
        self.intent_at(7, "cinema-quality", "1080")
        self.close_at(25)
        self.assertEqual(self.run_launcher(), 0)
        asked = self.server.calls("GET", pattern=r"/subs/2$")
        self.assertEqual(len(asked), 3)
        self.assertGreaterEqual(asked[1]["at"] - asked[0]["at"], 5)
        self.assertEqual(len(self.playback_commands("sub-add")), 1)

    def test_refused_captions_are_explained_and_the_film_plays_on(self):
        self.play_original_with_captions()
        self.server.caption_status = [500] * 9
        self.intent_at(5, "cinema-title", "sub:5")
        self.intent_at(7, "cinema-quality", "1080")
        self.close_at(25)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(len(self.server.calls("GET", pattern=r"/subs/2$")), 1)
        self.assertEqual(self.chrome()[-1]["error"], "The chosen captions could not be loaded")
        self.assertEqual(self.saved_quality(), "1080")
        self.assertFalse(self.playback_commands("sub-add"))

    def test_original_file_uses_its_own_captions_without_asking_the_server(self):
        self.play_original_with_captions()
        self.server.redeem_body.update(subtitle=2)
        self.close_at(5)
        self.assertEqual(self.run_launcher(), 0)
        self.assertIn(["set_property", "sid", 5], self.mpv.commands())
        self.assertFalse(self.server.calls("GET", pattern=r"/subs/2$"))
        self.assertFalse(self.playback_commands("sub-add"))

    def test_a_refusal_for_the_last_stream_does_not_refuse_the_next(self):
        files = CaptionFiles(mock.Mock(), mock.Mock(), lambda: 0, mock.Mock())
        held = Future()
        files.job = (2, held, files.stream)
        files.new_stream()
        held.set_result(None)
        files._collect()
        self.assertEqual(files.refused, set())

    def test_captions_turned_off_while_they_are_prepared_stay_off(self):
        self.play_original_with_captions()
        self.server.caption_status = [503]
        self.intent_at(5, "cinema-title", "sub:5")
        self.intent_at(7, "cinema-quality", "1080")
        self.intent_at(10, "cinema-title", "sub:-1")
        self.close_at(25)
        self.assertEqual(self.run_launcher(), 0)
        self.assertFalse(self.playback_commands("sub-add"))

    def test_quality_change_keeps_captions_mpv_chose_itself(self):
        self.play_original_with_captions()
        self.intent_at(7, "cinema-quality", "1080")
        self.close_at(13)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(self.server.calls("POST", pattern=r"/decision$")[-1]["query"]["subtitle"], ["2"])
        self.assertEqual(len(self.playback_commands("sub-add")), 1)
        self.assertNotIn("subtitle", self.saved_choices().values, "showing is not choosing")

    def test_title_picked_tracks_survive_direct_to_hls_quality_change(self):
        self.advertise_quality()
        self.server.decision.update(method="direct_play", delivery={
            "mode": "direct", "url": f"/api/v1/files/{FILE_ID}/direct"})
        self.mpv.props(track_list=[{"type": "audio", "id": 3}, {"type": "audio", "id": 7},
                                   {"type": "sub", "id": 5}, {"type": "sub", "id": 6}])
        self.intent_at(4, "cinema-title", "audio:3")
        self.intent_at(5, "cinema-title", "sub:5")
        self.clock.at(6, lambda: self.server.decision.update(support.transcode_decision()))
        self.intent_at(7, "cinema-quality", "1080")
        self.close_at(13)
        self.assertEqual(self.run_launcher(), 0)
        request = self.server.calls("POST", pattern=r"/decision$")[-1]["query"]
        self.assertEqual((request["audio"], request["subtitle"]), (["0"], ["2"]))
        self.assertEqual(self.server.calls("POST", pattern=r"/hls/sessions$")[-1]["body"]["audio"], 0)
        self.assertEqual(len(self.playback_commands("sub-add")), 1)
        self.assertEqual(self.saved_choices().values["subtitle"]["index"], 2)

    def test_title_saved_quality_joins_settled_route_replacement(self):
        self.advertise_quality()
        key = title_key(self.server.origin, {"id": 42}, ITEM_ID, FILE_ID, 0, ["panel"], "receiver", "tv")
        TitleChoices(Path(self.config), key).save(quality="1080")
        self.clock.at(4, lambda: setattr(self.routes, "current", Route("receiver", 8)))
        self.close_at(14)
        with mock.patch("plurx_player.launcher.scoped_cinema", return_value=True):
            self.assertEqual(self.run_launcher(), 0)
        creates = self.server.calls("POST", pattern=r"/hls/sessions$")
        self.assertEqual(len(creates), 2)
        self.assertEqual(creates[-1]["body"]["height"], 1080)
        self.assertEqual(self.saved_choices().values, {})

    def test_title_sole_muxed_audio_pick_preserves_quality_control(self):
        self.advertise_quality()
        self.mpv.props(track_list=[{"type": "audio", "id": 7, "selected": True}])
        self.intent_at(4, "cinema-title", "audio:7")
        self.intent_at(5, "cinema-quality", "1080")
        self.close_at(11)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(self.saved_choices().values, {"quality": "1080"})
        self.assertEqual(len(self.playback_commands("loadfile")), 2)

    def test_title_reset_discards_unmapped_track_only_when_replacement_succeeds(self):
        self.advertise_quality()
        self.mpv.props(track_list=[{"type": "audio", "id": 7, "selected": True, "external": True}])
        self.server.create_status = [200, 422, 200, 200]
        self.intent_at(4, "cinema-title", "audio:7")
        self.intent_at(5, "cinema-title", "reset:all")
        self.intent_at(7, "cinema-quality", "1080")
        self.clock.at(9, lambda: self.assertIn("library track", self.chrome()[-1]["error"]))
        self.intent_at(10, "cinema-title", "reset:all")
        self.intent_at(15, "cinema-quality", "1080")
        self.close_at(21)
        self.assertEqual(self.run_launcher(), 0)
        creates = self.server.calls("POST", pattern=r"/hls/sessions$")
        self.assertEqual([r["body"].get("height") for r in creates], [None, None, None, 1080])
        self.assertEqual(self.saved_choices().values, {"quality": "1080"})

    def test_title_burned_off_and_reset_commit_only_after_restart(self):
        self.advertise_quality()
        self.server.redeem_body.update(subtitle=3)
        self.saved_choices().save(zoom=0.4)
        self.intent_at(4, "cinema-title", "sub:-1")
        self.clock.at(8, lambda: self.assertEqual(self.saved_choices().values["subtitle"], -1))
        self.intent_at(9, "cinema-title", "reset:all")
        self.close_at(15)
        self.assertEqual(self.run_launcher(), 0)
        creates = self.server.calls("POST", pattern=r"/hls/sessions$")
        self.assertEqual([r["body"].get("subtitle_burn") for r in creates], [3, None, 3])
        self.assertEqual(self.saved_choices().values, {})
        self.assertEqual(self.playback_commands("set_property", "video-zoom")[-1][2], 0)

    def test_title_refused_burn_keeps_captioned_incumbent(self):
        self.advertise_quality()
        self.server.redeem_body.update(subtitle=3)
        self.server.create_status = [200, 422]
        self.intent_at(4, "cinema-quality", "1080")
        self.close_at(9)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(len(self.playback_commands("loadfile")), 1)
        self.assertTrue(self.chrome()[-1]["burned"])
        self.assertEqual(self.saved_choices().values, {})

    def test_title_mpv_language_variants_defer_to_explicit_picks(self):
        self.advertise_quality()
        self.server.redeem_body.update(audio=None, subtitle=None)
        self.server.decision["audio"] = [{"index": 0, "language": "pt-PT", "default": True},
                                         {"index": 1, "language": "pt-BR"}]
        self.server.decision["subtitles"] = [{"index": 2, "language": "zh-Hant", "text": True},
                                             {"index": 3, "language": "zh-Hans", "text": True}]
        self.mpv.props(**{"options/alang": ["pt_BR"], "options/slang": ["zh-Hans"]})
        self.saved_choices().save(subtitle=track_ref({"index": 2, "language": "zh-Hant"}))
        self.close_at(10)
        self.assertEqual(self.run_launcher(), 0)
        query = self.server.calls("POST", pattern=r"/decision$")[-1]["query"]
        self.assertEqual((query["audio"], query["subtitle"]), (["1"], ["2"]))

    def test_title_off_reselect_sidecar_then_quality_and_reset(self):
        self.advertise_quality()
        self.server.redeem_body.update(subtitle=2)
        self.mpv.props(sid=14, track_list=[{"type": "sub", "id": 14, "title": "plurx", "external": True}])
        self.intent_at(4, "cinema-title", "sub:-1")
        self.clock.at(5, lambda: self.assertEqual(self.saved_choices().values["subtitle"], -1))
        self.intent_at(6, "cinema-title", "sub:14")
        self.clock.at(7, lambda: self.assertEqual(self.saved_choices().values["subtitle"]["index"], 2))
        self.intent_at(8, "cinema-quality", "1080")
        self.intent_at(13, "cinema-title", "reset:all")
        self.close_at(19)
        self.assertEqual(self.run_launcher(), 0)
        decisions = self.server.calls("POST", pattern=r"/decision$")
        self.assertEqual([d["query"]["subtitle"] for d in decisions], [["2"], ["2"], ["2"]])
        self.assertEqual(len(self.playback_commands("sub-add")), 3)
        self.assertEqual(self.saved_choices().values, {})

    def test_title_direct_restores_real_audio_and_bitmap_ids(self):
        self.advertise_quality()
        self.server.redeem_body.update(audio=1, subtitle=3)
        self.server.decision.update(method="direct_play", delivery={
            "mode": "direct", "url": f"/api/v1/files/{FILE_ID}/direct"})
        self.mpv.props(track_list=[{"type": "audio", "id": 3}, {"type": "audio", "id": 7},
                                   {"type": "sub", "id": 5}, {"type": "sub", "id": 6}])
        self.close_at(6)
        self.assertEqual(self.run_launcher(), 0)
        self.assertIn(["set_property", "aid", 7], self.mpv.commands())
        self.assertIn(["set_property", "sid", 6], self.mpv.commands())

    def test_title_unknown_edition_never_uses_zero_or_reports_progress(self):
        self.advertise_quality()
        self.server.decision.update(method="direct_play", delivery={
            "mode": "direct", "url": f"/api/v1/files/{FILE_ID}/direct"})
        self.mpv.props(edition_list=[{}, {}],
                       track_list=[{"type": "audio", "id": 3}, {"type": "audio", "id": 7}])
        self.saved_choices().save(zoom=0.5, resume=31_000)
        self.close_at(14)
        self.assertEqual(self.run_launcher(), 0)
        self.assertIsNone(self.chrome()[-1]["edition"])
        self.assertFalse(self.chrome()[-1]["remember"])
        self.assertFalse(self.playback_commands("set_property", "video-zoom"))
        self.assertFalse(self.server.calls("POST", pattern=r"/progress$"))
        self.assertEqual(self.saved_choices().values["resume"], 31_000)

    def test_title_missing_edition_list_cannot_alias_cut_zero_during_refresh(self):
        self.advertise_quality()
        self.server.decision.update(method="direct_play", delivery={
            "mode": "direct", "url": f"/api/v1/files/{FILE_ID}/direct"})
        self.mpv.props(edition_list=[{}, {}], edition="auto", current_edition=1,
                       track_list=[{"type": "audio", "id": 3}, {"type": "audio", "id": 7}])
        self.saved_choices().save(zoom=0.5, resume=31_000)
        self.clock.at(4, lambda: self.mpv.props(edition_list=None, current_edition=0))
        self.clock.at(5, lambda: self.mpv.emit({"event": "property-change", "name": "edition-list"}))
        self.close_at(14)
        self.assertEqual(self.run_launcher(), 0)
        self.assertTrue(any(c["edition"] == 1 for c in self.chrome()))
        self.assertEqual(self.chrome()[-1]["editions"], [0, 1])
        self.assertIsNone(self.chrome()[-1]["edition"])
        self.assertFalse(self.chrome()[-1]["remember"])
        self.assertFalse(any(c[2] == 0.5 for c in self.playback_commands("set_property", "video-zoom")))
        self.assertFalse(self.server.calls("POST", pattern=r"/progress$"))
        self.assertEqual(self.saved_choices().values, {"resume": 31_000, "zoom": 0.5})

    def test_title_stale_auto_intent_cannot_erase_previous_display(self):
        self.advertise_quality()
        self.saved_choices().save(quality="720")
        self.clock.at(4, lambda: self.mpv.props(display_names=["projector"]))
        self.intent_at(5, "cinema-quality", "auto")
        self.close_at(10)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(self.saved_quality(), "720")
        self.assertFalse(self.chrome()[-1]["quality"]["forget"])

    def delay_quality_admission(self, **incumbent_props):
        request = Http.request

        def delay(client, method, path, body=None, **kwargs):
            if method == 'POST' and path.endswith('/hls/sessions') and body.get('height') == 1080:
                self.clock.sleep(5)
                self.mpv.props(for_load=1, **incumbent_props)
            return request(client, method, path, body, **kwargs)

        return mock.patch.object(Http, 'request', delay)

    def playback_commands(self, name, prop=None):
        return [c for c in self.mpv.commands() if c[0] == name and (prop is None or c[1] == prop)]

    def released_sessions(self):
        return [r['path'].rsplit('/', 1)[-1] for r in self.server.calls('DELETE', pattern=r'/hls/[^/]+$')]

    def advertise_next(self):
        nxt = {'file_id': FILE_ID+1, 'item_id': ITEM_ID+1,
               'metadata': {'title': 'Second episode', 'series_title': 'Example', 'kind': 'episode',
                            'season_number': 1, 'episode_number': 2}, 'next': None}
        self.server.next_context = nxt
        self.server.context_data['next'] = {k: nxt[k] for k in ('file_id', 'item_id', 'metadata')}

    def test_library_metadata_reaches_overlay_without_credentials(self):
        self.close_at(4); self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(self.chrome()[-1]['metadata']['overview'], 'A library synopsis.')
        self.assertNotIn(TOKEN, json.dumps(self.chrome()))
        self.assertIn(['set_property', 'force-media-title', 'Fixture'], self.mpv.commands())

    def test_quality_preserves_absolute_position_pause_and_heartbeat_selection(self):
        self.advertise_quality(); self.server.origins = [60_000, 62_000]
        self.clock.at(5, lambda: self.mpv.props(for_load=1, pause=True))
        self.intent_at(6, 'cinema-quality', '1080'); self.close_at(17)
        with self.delay_quality_admission():
            self.assertEqual(self.run_launcher(), 0)
        creates = self.server.calls('POST', pattern=r'/hls/sessions$')
        self.assertEqual(len(creates), 2)
        self.assertEqual([r['body']['transport'] for r in creates], ['mpv', 'mpv'])
        self.assertEqual(creates[1]['body']['start'], 65)
        self.assertEqual(creates[1]['body']['height'], 1080)
        self.assertFalse(creates[1]['body']['quality_auto'])
        self.assertEqual(self.playback_commands('set_property', 'start')[-1][2], '3.000')
        self.assertIs(self.playback_commands('set_property', 'pause')[-1][2], True)
        controls = self.server.calls('POST', pattern=r'/control$')
        self.assertEqual(controls[-1]['body']['selection']['quality'], {'mode': 'manual', 'height': 1080})
        self.assertEqual(controls[-1]['body']['position_ms'], 65_000)
        self.assertEqual(controls[-1]['body']['demand'], 'hold')
        decisions = self.server.calls('POST', pattern=r'/decision$')
        self.assertEqual(decisions[-1]['query']['force'], ['transcode'])
        self.assertEqual(self.saved_quality(), '1080')

    def test_quality_uses_clock_and_pause_at_commit_after_delayed_admission(self):
        self.advertise_quality(); self.server.origins = [60_000, 64_000]
        self.intent_at(6, 'cinema-quality', '1080'); self.close_at(17)
        with self.delay_quality_admission(time_pos=10, pause=True):
            self.assertEqual(self.run_launcher(), 0)
        self.assertEqual([c[2] for c in self.playback_commands('set_property', 'start')], ['5.000', '6.000'])
        self.assertIs(self.playback_commands('set_property', 'pause')[-1][2], True)
        incumbent, candidate = self.server.sessions
        self.assertEqual(self.released_sessions(), [incumbent['session_id'], candidate['session_id']])
        progress = [r['body']['position_ms'] for r in self.server.calls('POST', pattern=r'/progress$')]
        self.assertIn(65_000, progress)
        self.assertEqual(progress[-2:], [70_000, 70_000])
        self.assertEqual(progress, sorted(progress))
        self.assertEqual(self.saved_quality(), '1080')

    def test_quality_refuses_candidate_after_seek_before_its_origin(self):
        self.advertise_quality(); self.server.origins = [60_000, 64_000]
        self.intent_at(6, 'cinema-quality', '1080'); self.close_at(17)
        with self.delay_quality_admission(time_pos=2):
            self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(len(self.playback_commands('loadfile')), 1)
        self.assertEqual([c[2] for c in self.playback_commands('set_property', 'pause')], [True, False])
        incumbent, candidate = self.server.sessions
        self.assertEqual(self.released_sessions(), [candidate['session_id'], incumbent['session_id']])
        self.assertFalse(self.server.calls('POST', prefix=candidate['control']['url']))
        self.assertEqual(self.chrome()[-1]['quality']['selected'], 'auto')
        self.assertIn('current position', self.chrome()[-1]['error'])
        self.assertEqual(self.saved_quality(), 'auto')
        self.assertEqual(self.server.calls('POST', pattern=r'/progress$')[-1]['body']['position_ms'], 62_000)

    def test_quality_readmits_rolling_candidate_at_commit_position_beyond_its_end(self):
        self.advertise_quality(); self.server.origins = [60_000, 64_000, 70_000]
        self.server.published_end_ms = 5_000
        self.intent_at(6, 'cinema-quality', '1080'); self.close_at(17)
        with self.delay_quality_admission(time_pos=10):
            self.assertEqual(self.run_launcher(), 0)
        incumbent, outrun, candidate = self.server.sessions
        creates = self.server.calls('POST', pattern=r'/hls/sessions$')
        self.assertEqual(creates[-1]['body']['start'], 70.0)
        # One status reading at commit; the switch never polls for runway.
        status = [c for c in self.server.calls('GET', pattern=r'/status$')
                  if outrun['session_id'] in c['path']]
        self.assertEqual(len(status), 1)
        pauses = [c for c in self.mpv.commands() if c[:2] == ['set_property', 'pause']]
        self.assertIs(pauses[0][2], True)
        self.assertEqual([c[2] for c in self.playback_commands('set_property', 'start')], ['5.000', '0.000'])
        self.assertEqual(self.released_sessions(),
                         [outrun['session_id'], incumbent['session_id'], candidate['session_id']])
        progress = [r['body']['position_ms'] for r in self.server.calls('POST', pattern=r'/progress$')]
        self.assertIn(70_000, progress)
        self.assertEqual(progress, sorted(progress))
        self.assertEqual(self.saved_quality(), '1080')

    def test_vod_quality_switch_keeps_playing_at_commit_position(self):
        self.advertise_quality(); self.server.origins = [60_000, 64_000]
        self.server.vod = True
        self.server.published_end_ms = 5_000
        self.intent_at(6, 'cinema-quality', '1080'); self.close_at(17)
        with self.delay_quality_admission(time_pos=10, time_pos_when_paused=12):
            self.assertEqual(self.run_launcher(), 0)
        self.assertEqual([c[2] for c in self.playback_commands('set_property', 'start')], ['5.000', '8.000'])
        self.assertIs(self.playback_commands('set_property', 'pause')[-1][2], False)
        self.assertEqual(self.saved_quality(), '1080')

    def test_quality_admission_preserves_queued_film_seek_on_vod_success(self):
        self.advertise_quality(); self.server.origins = [60_000, 64_000]
        self.clock.at(8, lambda: setattr(self.server, 'vod', True))
        self.intent_at(6, 'cinema-quality', '1080')
        self.intent_at(8, 'osc-film-seek', '3000.5')
        self.close_at(20)
        with self.delay_quality_admission(time_pos=10):
            self.assertEqual(self.run_launcher(), 0)
        incumbent, candidate = self.server.sessions
        self.assertEqual(self.released_sessions(), [incumbent['session_id'], candidate['session_id']])
        self.assertEqual(self.playback_commands('seek'), [['seek', 2936.5, 'absolute+exact']])
        self.assertEqual(self.server.calls('POST', pattern=r'/progress$')[-1]['body']['position_ms'], 3_000_500)
        self.assertEqual(self.saved_quality(), '1080')

    def test_quality_admission_preserves_paused_film_seek_on_rolling_success(self):
        self.advertise_quality(); self.server.origins = [60_000, 64_000, 3_000_000]
        self.mpv.props(skip_restart_on=2)
        self.intent_at(6, 'cinema-quality', '1080')
        self.intent_at(8, 'osc-film-seek', '3000.5')
        self.clock.at(14, lambda: self.mpv.emit({'event': 'playback-restart'}))
        self.close_at(20)
        with self.delay_quality_admission(time_pos=10, pause=True):
            self.assertEqual(self.run_launcher(), 0)
        incumbent, candidate, replacement = self.server.sessions
        self.assertEqual(self.released_sessions(),
                         [incumbent['session_id'], candidate['session_id'], replacement['session_id']])
        self.assertEqual([c[2] for c in self.playback_commands('set_property', 'start')],
                         ['5.000', '6.000', '0.500'])
        self.assertIs(self.playback_commands('set_property', 'pause')[-1][2], True)
        self.assertEqual(self.server.calls('POST', pattern=r'/progress$')[-1]['body']['position_ms'], 3_000_500)
        self.assertEqual(self.saved_quality(), '1080')

    def test_quality_admission_preserves_queued_film_seek_after_rolling_rollback(self):
        self.advertise_quality(); self.server.origins = [60_000, 64_000, 3_000_000]
        self.mpv.props(skip_restart_on=2)
        self.intent_at(6, 'cinema-quality', '1080')
        self.intent_at(8, 'osc-film-seek', '3000.5')
        self.clock.at(14, lambda: self.mpv.emit({'event': 'end-file', 'reason': 'error',
                                               'file_error': 'fixture decode failure'}))
        self.close_at(20)
        with self.delay_quality_admission(time_pos=10, pause=True):
            self.assertEqual(self.run_launcher(), 0)
        incumbent, candidate, replacement = self.server.sessions
        self.assertEqual(self.released_sessions(),
                         [candidate['session_id'], incumbent['session_id'], replacement['session_id']])
        creates = self.server.calls('POST', pattern=r'/hls/sessions$')
        deletes = self.server.calls('DELETE', pattern=r'/hls/[^/]+$')
        self.assertEqual(creates[-1]['body']['start'], 3000.5)
        self.assertEqual(creates[-1]['body']['playback_id'], creates[0]['body']['playback_id'])
        self.assertGreaterEqual(creates[-1]['at'], deletes[0]['at'])
        self.assertEqual([c[2] for c in self.playback_commands('set_property', 'start')],
                         ['5.000', '6.000', '10.000', '0.500'])
        self.assertIs(self.playback_commands('set_property', 'pause')[-1][2], True)
        self.assertEqual(self.server.calls('POST', pattern=r'/progress$')[-1]['body']['position_ms'], 3_000_500)
        self.assertEqual(self.saved_quality(), 'auto')

    def test_refused_or_unadvertised_quality_keeps_existing_media(self):
        self.advertise_quality(); self.server.create_status = [200, 503]
        self.intent_at(4, 'cinema-quality', '4320')
        self.intent_at(6, 'cinema-quality', '1080'); self.close_at(12)
        self.assertEqual(self.run_launcher(), 0)
        loads = [c for c in self.mpv.commands() if c[0] == 'loadfile']
        self.assertEqual(len(loads), 1)
        self.assertEqual(self.chrome()[-1]['quality']['selected'], 'auto')
        self.assertTrue(self.chrome()[-1]['error'])

    def test_explicit_next_finishes_predecessor_then_opens_resolved_successor(self):
        self.advertise_next(); self.intent_at(6, 'cinema-next'); self.close_at(12)
        self.assertEqual(self.run_launcher(), 0)
        nexts = self.server.calls('POST', pattern=r'/self/next$')
        self.assertEqual(len(nexts), 1)
        self.assertEqual(nexts[0]['body'], {'expected_file_id': FILE_ID})
        decisions = self.server.calls('POST', pattern=r'/decision$')
        self.assertTrue(decisions[-1]['path'].endswith(f'/files/{FILE_ID+1}/decision'))
        self.assertEqual(self.chrome()[-1]['metadata']['title'], 'Second episode')
        self.assertEqual(len(self.server.calls('DELETE', pattern=r'/hls/[^/]+$')), 2)
        self.assertTrue(self.server.revoked)
        advance_at = self.server.index('POST', r'/self/next$')
        old_progress = self.server.index('POST', rf'/items/{ITEM_ID}/progress$')
        self.assertLess(old_progress, advance_at)
        for session in self.server.sessions:
            controls = self.server.calls('POST', prefix=session['control']['url'])
            self.assertTrue(controls)
            self.assertEqual([r['body']['sequence'] for r in controls], list(range(1, len(controls) + 1)))

    def test_autoplay_advances_once_at_eof_and_saved_off_stays_on_predecessor(self):
        self.advertise_next()
        self.server.producer_state = 'complete'
        self.clock.at(5, lambda: self.mpv.props(time_pos=7139.8))
        eof = {'event': 'property-change', 'name': 'eof-reached', 'data': True}
        self.clock.at(6, lambda: self.mpv.emit(eof)); self.close_at(12)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(len(self.server.calls('POST', pattern=r'/self/next$')), 1)

    def test_autoplay_off_is_saved_and_eof_does_not_advance(self):
        self.advertise_next(); self.intent_at(4, 'cinema-autoplay', 'no')
        self.server.producer_state = 'complete'
        self.clock.at(5, lambda: self.mpv.props(time_pos=7139.8))
        self.clock.at(6, lambda: self.mpv.emit({'event': 'property-change', 'name': 'eof-reached', 'data': True}))
        self.close_at(12); self.assertEqual(self.run_launcher(), 0)
        self.assertFalse(self.server.calls('POST', pattern=r'/self/next$'))
        self.assertFalse(Preferences(self.config).autoplay_next)

    def test_interrupted_short_clip_does_not_become_watched(self):
        self.advertise_next()
        self.server.origins = [0]
        self.server.redeem_body['start_ms'] = 0
        self.server.decision['source']['duration_ms'] = 12_000
        self.mpv.props(time_pos=2)
        self.clock.at(6, lambda: self.mpv.emit({'event': 'end-file', 'reason': 'eof'}))
        self.close_at(12)
        self.assertEqual(self.run_launcher(), 0)
        self.assertFalse(self.server.calls('POST', pattern=r'/self/next$'))
        self.assertTrue(self.chrome()[-1]['retryable'])
        self.assertEqual(self.server.calls('POST', pattern=r'/progress$')[-1]['body']['position_ms'], 2000)

    def test_failed_producer_near_end_does_not_advance(self):
        self.advertise_next()
        self.server.producer_state = 'failed'
        self.mpv.props(time_pos=7139.8)
        self.clock.at(6, lambda: self.mpv.emit({'event': 'property-change', 'name': 'eof-reached', 'data': True}))
        self.close_at(12)
        self.assertEqual(self.run_launcher(), 0)
        self.assertFalse(self.server.calls('POST', pattern=r'/self/next$'))
        self.assertTrue(self.chrome()[-1]['retryable'])
        self.assertEqual(self.server.calls('POST', pattern=r'/progress$')[-1]['body']['position_ms'], 7_199_800)

    def test_second_seek_replaces_stalled_open_and_ignores_late_failure(self):
        self.server.origins = [60_000, 200_000, 440_000]
        self.mpv.props(skip_restart_on=2)
        self.intent_at(5, 'osc-film-seek', '201')
        self.intent_at(8, 'osc-film-seek', '442')
        self.clock.at(12, lambda: self.mpv.emit({'event': 'end-file', 'playlist_entry_id': 2,
                                                'reason': 'error', 'file_error': 'aborted'}))
        self.close_at(16)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual([r['body']['start'] for r in self.server.calls('POST', pattern=r'/hls/sessions$')],
                         [65, 201, 442])
        self.assertEqual(self.released_sessions(), [s['session_id'] for s in self.server.sessions])
        self.assertFalse(self.chrome()[-1]['retryable'])
        self.assertEqual(self.server.calls('POST', pattern=r'/progress$')[-1]['body']['position_ms'], 442_000)

    def test_eof_before_reopen_plays_never_reports_the_requested_position(self):
        self.advertise_next()
        self.server.origins = [60_000, 7_190_000]
        self.mpv.props(skip_restart_on=2)
        self.clock.at(4, lambda: self.mpv.props(for_load=1, time_pos=12))
        self.intent_at(5, 'osc-film-seek', '7197')
        self.clock.at(8, lambda: self.mpv.emit({'event': 'end-file', 'playlist_entry_id': 2, 'reason': 'eof'}))
        self.close_at(14)
        self.assertEqual(self.run_launcher(), 0)
        self.assertFalse(self.server.calls('POST', pattern=r'/self/next$'))
        self.assertTrue(self.chrome()[-1]['retryable'])
        progress = self.server.calls('POST', pattern=r'/progress$')
        self.assertEqual([r['body']['position_ms'] for r in progress], [72_000])

    def test_successful_third_open_retires_failed_seek_error_only_at_restart(self):
        self.server.origins = [60_000, 200_000, 440_000]
        self.mpv.props(skip_restart_on=2)
        self.intent_at(5, 'osc-film-seek', '201')
        self.clock.at(8, lambda: self.mpv.emit({'event': 'end-file', 'playlist_entry_id': 2, 'reason': 'eof'}))
        self.clock.at(10, lambda: self.mpv.props(skip_restart_on=3))
        self.intent_at(11, 'osc-film-seek', '442')
        def restart():
            self.assertTrue(self.chrome()[-1]['retryable'])
            self.assertIn('Retry', self.chrome()[-1]['error'])
            self.mpv.emit({'event': 'playback-restart'})
        self.clock.at(14, restart)
        self.close_at(18)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(len(self.server.sessions), 3)
        self.assertFalse(self.chrome()[-1]['retryable'])
        self.assertIsNone(self.chrome()[-1]['error'])
        self.assertEqual(self.server.calls('POST', pattern=r'/progress$')[-1]['body']['position_ms'], 442_000)

    def test_successful_reopen_preserves_library_notice(self):
        self.server.context_status = 503
        self.mpv.props(skip_restart_on=2)
        self.intent_at(5, 'osc-film-seek', '201')
        self.clock.at(8, lambda: self.mpv.emit({'event': 'end-file', 'playlist_entry_id': 2, 'reason': 'eof'}))
        self.intent_at(11, 'osc-film-seek', '442')
        self.close_at(16)
        self.assertEqual(self.run_launcher(), 0)
        self.assertFalse(self.chrome()[-1]['retryable'])
        self.assertIn('library information', self.chrome()[-1]['error'])

    def test_early_live_eof_neither_marks_complete_nor_skips_episode(self):
        self.advertise_next()
        self.clock.at(6, lambda: self.mpv.emit({'event': 'property-change', 'name': 'eof-reached', 'data': True}))
        self.close_at(12); self.assertEqual(self.run_launcher(), 0)
        self.assertFalse(self.server.calls('POST', pattern=r'/self/next$'))
        progress = self.server.calls('POST', pattern=r'/progress$')
        self.assertTrue(all(r['body']['position_ms'] < 7_185_000 for r in progress))
        self.assertTrue(self.chrome()[-1]['retryable'])

    def test_new_quality_attachment_error_restores_incumbent_and_releases_candidate(self):
        self.advertise_quality(); self.server.origins = [60_000, 64_000]
        self.mpv.props(skip_restart_on=2)
        self.mpv.props(for_load=2, time_pos=1)
        self.intent_at(6, 'cinema-quality', '1080')
        self.clock.at(13, lambda: self.assertEqual(self.saved_quality(), 'auto'))
        self.clock.at(14, lambda: self.mpv.emit({'event': 'end-file', 'reason': 'error',
                                               'file_error': 'fixture decode failure'}))
        self.close_at(20)
        with self.delay_quality_admission(time_pos=10, pause=True):
            self.assertEqual(self.run_launcher(), 0)
        creates = self.server.calls('POST', pattern=r'/hls/sessions$')
        self.assertNotEqual(creates[0]['body']['playback_id'], creates[1]['body']['playback_id'])
        self.assertEqual(len(self.playback_commands('loadfile')), 3)
        self.assertEqual([c[2] for c in self.playback_commands('set_property', 'start')],
                         ['5.000', '6.000', '10.000'])
        self.assertIs(self.playback_commands('set_property', 'pause')[-1][2], True)
        incumbent, candidate = self.server.sessions
        self.assertEqual(self.released_sessions(), [candidate['session_id'], incumbent['session_id']])
        candidate_controls = self.server.calls('POST', prefix=candidate['control']['url'])
        self.assertTrue(candidate_controls)
        self.assertEqual({r['body']['position_ms'] for r in candidate_controls}, {70_000})
        incumbent_controls = self.server.calls('POST', prefix=incumbent['control']['url'])
        self.assertGreaterEqual(len(incumbent_controls), 3)
        self.assertEqual([r['body']['sequence'] for r in incumbent_controls],
                         list(range(1, len(incumbent_controls) + 1)))
        self.assertEqual(incumbent_controls[-1]['body']['position_ms'], 70_000)
        progress = [r['body']['position_ms'] for r in self.server.calls('POST', pattern=r'/progress$')]
        self.assertEqual(progress[-2:], [70_000, 70_000])
        self.assertEqual(progress, sorted(progress))
        self.assertEqual(self.chrome()[-1]['quality']['selected'], 'auto')
        self.assertIn('restored', self.chrome()[-1]['error'])
        self.assertEqual(self.saved_quality(), 'auto')

    def test_next_accepts_another_copy_of_the_resolved_successor(self):
        self.advertise_next(); self.server.next_context['file_id'] = FILE_ID+2
        self.intent_at(6, 'cinema-next'); self.close_at(12)
        self.assertEqual(self.run_launcher(), 0)
        decisions = self.server.calls('POST', pattern=r'/decision$')
        self.assertTrue(decisions[-1]['path'].endswith(f'/files/{FILE_ID+2}/decision'))

    def test_current_stream_error_is_retryable_in_the_kept_open_window(self):
        self.clock.at(6, lambda: self.mpv.emit({'event': 'end-file', 'reason': 'error', 'file_error': 'read failed'}))
        self.close_at(12); self.assertEqual(self.run_launcher(), 0)
        self.assertTrue(self.chrome()[-1]['retryable'])
        self.assertIn('read failed', self.chrome()[-1]['error'])

    def test_retry_recreation_starts_new_control_sequence(self):
        self.clock.at(6, lambda: self.mpv.emit({'event': 'end-file', 'reason': 'error', 'file_error': 'read failed'}))
        self.intent_at(8, 'cinema-retry')
        self.close_at(16)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(len(self.server.sessions), 2)
        incumbent, replacement = self.server.sessions
        before = self.server.calls('POST', prefix=incumbent['control']['url'])
        after = self.server.calls('POST', prefix=replacement['control']['url'])
        self.assertGreaterEqual(len(before), 2)
        self.assertTrue(after)
        self.assertEqual([r['body']['sequence'] for r in after], list(range(1, len(after) + 1)))
        self.assertTrue(all(r['body']['generation'] == replacement['control']['generation'] for r in after))

    def test_next_request_lost_before_advance_retains_current_playback(self):
        self.advertise_next(); self.intent_at(6, 'cinema-next'); self.close_at(12)
        request = Http.request
        def fail_next(client, method, path, *args, **kwargs):
            if method == 'POST' and path.endswith('/self/next'):
                raise ApiError('connection failed before admission')
            return request(client, method, path, *args, **kwargs)
        with mock.patch.object(Http, 'request', fail_next):
            self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(len([c for c in self.mpv.commands() if c[0] == 'loadfile']), 1)
        self.assertIn('still playing', self.chrome()[-1]['error'])

    def test_replay_after_true_eof_keeps_the_new_resume_position_on_exit(self):
        self.intent_at(4, 'cinema-autoplay', 'no')
        self.server.producer_state = 'complete'
        self.clock.at(5, lambda: self.mpv.props(time_pos=7139.8))
        self.clock.at(6, lambda: self.mpv.emit({'event': 'property-change', 'name': 'eof-reached', 'data': True}))
        def replay():
            self.mpv.props(time_pos=30)
            self.mpv.emit({'event': 'seek'})
            self.mpv.emit({'event': 'playback-restart'})
        self.clock.at(8, replay); self.close_at(12)
        self.assertEqual(self.run_launcher(), 0)
        progress = self.server.calls('POST', pattern=r'/progress$')
        self.assertEqual(progress[-1]['body']['position_ms'], 90_000)

    def test_next_refusal_keeps_predecessor_and_shows_error(self):
        self.advertise_next(); self.server.next_status = 503
        self.intent_at(6, 'cinema-next'); self.close_at(12)
        self.assertEqual(self.run_launcher(), 0)
        self.assertEqual(len([c for c in self.mpv.commands() if c[0] == 'loadfile']), 1)
        self.assertIn('next refused', self.chrome()[-1]['error'])


if __name__ == '__main__':
    unittest.main()
