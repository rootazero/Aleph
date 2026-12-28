import os
import unittest
from unittest.mock import patch

import numpy as np


class AndroidDevice(unittest.TestCase):
    def setUp(self):
        import tempfile
        from pathlib import Path
        from glass_android import preflight
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name).resolve()
        self.sdk = root / 'sdk'
        self.image = self.sdk / 'system-images/android-36/google_apis/arm64-v8a/system.img'
        self.image.parent.mkdir(parents=True)
        self.image.touch()
        self.avds = root / 'avds'
        (self.avds / 'Test.avd').mkdir(parents=True)
        (self.avds / 'Test.ini').write_text(f"path={self.avds / 'Test.avd'}\n")
        self.env = dict(ANDROID_HOME=str(self.sdk), ANDROID_AVD_HOME=str(self.avds),
                        ANDROID_SERIAL='emulator-5584', ADB_SERVER_SOCKET='tcp:5049',
                        PATH=os.pathsep.join(str(self.sdk / folder) for folder in ('platform-tools', 'emulator')))
        suffix = '.exe' if os.name == 'nt' else ''
        for tool in ['platform-tools/adb', 'emulator/emulator']:
            path = self.sdk / (tool + suffix)
            path.parent.mkdir()
            path.touch(mode=0o700)
        self.adb = self.sdk / ('platform-tools/adb' + suffix)
        runner = patch('glass_android.subprocess.run')
        self.run_adb = runner.start()
        self.addCleanup(runner.stop)
        self.run_adb.return_value.stdout = 'Test\nOK\n'
        self.check = lambda: preflight(self.env, 'Test', 'emulator-5584')

    def test_missing_sdk(self):
        self.env.pop('ANDROID_HOME')
        with self.assertRaisesRegex(ValueError, 'ANDROID_HOME'):
            self.check()

    def test_path(self):
        self.env['PATH'] = '/nonexistent'
        with self.assertRaisesRegex(ValueError, 'PATH'):
            self.check()

    def test_image(self):
        self.image.unlink()
        with self.assertRaisesRegex(ValueError, 'system.img'):
            self.check()

    def test_serial(self):
        self.env['ANDROID_SERIAL'] = 'emulator-5554'
        with self.assertRaisesRegex(ValueError, 'serial'):
            self.check()

    def test_wrong_running_device(self):
        self.run_adb.return_value.stdout = 'Other\nOK\n'
        with self.assertRaisesRegex(ValueError, 'Running AVD'):
            self.check()

    def test_invalid_server_port(self):
        for port in (1, 5037, 65536):
            self.env['ADB_SERVER_SOCKET'] = f'tcp:{port}'
            with self.assertRaisesRegex(ValueError, 'ADB_SERVER_SOCKET'):
                self.check()

    def test_avd(self):
        self.check()
        self.run_adb.assert_called_once_with(
            [self.adb, '-s', 'emulator-5584', 'emu', 'avd', 'name'], env=self.env,
            capture_output=True, text=True, timeout=10, check=True)
        (self.avds / 'Test.ini').write_text('path=/elsewhere\n')
        with self.assertRaisesRegex(ValueError, 'AVD'):
            self.check()


class DesktopInput(unittest.TestCase):
    def test_reject_host_with_stale_panel_despite_matching_filename(self):
        import tempfile
        from pathlib import Path
        from glass_desktop import verify_embedded_panel
        with tempfile.TemporaryDirectory() as tmp:
            exe, bundle = Path(tmp) / 'shell', Path(tmp) / 'bundle.js'
            exe.write_bytes(b'host\x00previous\x00tail')
            bundle.write_bytes(b'current')
            with self.assertRaises(ValueError):
                verify_embedded_panel(exe, bundle)
            bundle.write_bytes(b'previous')
            self.assertTrue(verify_embedded_panel(exe, bundle))
            bundle.write_bytes(b'')
            with self.assertRaises(ValueError):
                verify_embedded_panel(exe, bundle)

    def test_load_probe_uses_only_process_samples_inside_each_interval(self):
        from glass_load import interval
        samples = [(0, 0, 500), (100, 10, 35), (150, 15, 40), (200, 30, 30), (300, 50, 200)]
        self.assertEqual(interval(samples, 100, 200), dict(cpu_pct=20.0, peak_mib=40))
        with self.assertRaises(ValueError):
            interval(samples, 90, 105)

    def test_desktop_material_fixture_preserves_legacy_default(self):
        from desktop_light_fixture import appearance_record
        self.assertNotIn('translucency', appearance_record({}, 'light', None))
        for material in ('frosted', 'solid', 'clear'):
            self.assertEqual(appearance_record({}, 'dark', material)['translucency'], material)

    def test_catalog_mismatch(self):
        from glass_desktop import verify_catalog
        for state in ('choices', 'error', 'empty'):
            verify_catalog(state, state, False)
        verify_catalog('choices', 'choices', True)
        for args in [('choices', 'error', True), ('error', 'error', True), ('error', 'choices', False),
                     ('empty', 'empty', True), ('loading', 'loading', False), (None, None, False)]:
            with self.subTest(args=args), self.assertRaises(ValueError):
                verify_catalog(*args)

    def test_windows_fixture_checks_catalog_after_measurement(self):
        import sys
        import tempfile
        from pathlib import Path
        from unittest.mock import Mock, patch
        import glass_desktop as desktop
        import desktop_light_windows as host
        with tempfile.TemporaryDirectory() as tmp, patch.object(host, 'capture_raw') as capture, \
             patch.dict(sys.modules, win32api=Mock(), win32con=Mock(), win32gui=Mock()):
            folder = Path(tmp)
            desktop.windows(None, None, folder, {}, 'light', 'clear', None, False, model_fixture=True)
            opts = capture.call_args.kwargs
            self.assertTrue(opts['model_fixture'])
            desktop.save(folder / 'response.json', {'popup_outcome': 'choices'})
            call = Mock(return_value={'items': [{'model': 'qa-s3-alt'}]})
            opts['check_catalog'](call)
            call.assert_called_once_with('chat.models.list', {})
            self.assertTrue((folder / 'catalog.json').exists())
            with self.assertRaises(ValueError):
                opts['check_catalog'](Mock(return_value={'items': []}))
            desktop.windows(None, None, folder, {}, 'light', 'clear', None, True, model_fixture=True)
            self.assertIsNone(capture.call_args.kwargs['check_catalog'])

    def test_windows_provider_is_ready_before_launch_and_checked_after_sample(self):
        import ctypes
        import json
        import sys
        import tempfile
        import tomllib
        from contextlib import contextmanager
        from pathlib import Path
        from unittest.mock import Mock, patch
        import desktop_light_windows as host

        events = []
        gateway = Mock(returncode=0)
        server, shell = Path('server'), Path('shell')
        digests = {'server': 'server-digest', 'shell': 'shell-digest'}

        def launch(argv, **options):
            if argv[0] == server:
                profile = Path(options['env']['ALEPH_HOME'])
                config = tomllib.loads((profile / 'config.toml').read_text(encoding='utf-8'))
                provider = config['providers']['qa-s3']
                self.assertTrue(provider['base_url'].startswith('http://127.0.0.1:'))
                self.assertEqual(provider['models'], ['qa-s3-model', 'qa-s3-alt'])
                self.assertTrue(provider['verified'])
                events.append('gateway')
                return gateway
            return Mock()

        @contextmanager
        def rpc(pipe, **kwargs):
            self.assertIs(kwargs['child'], gateway)
            self.assertEqual(kwargs['expected'], digests['server'])
            events.append('rpc')
            yield events.append

        scene = json.loads(Path(host.__file__).with_name('desktop_light_scene.json').read_text(encoding='utf-8'))
        with tempfile.TemporaryDirectory() as tmp, patch.dict(sys.modules, win32api=Mock(), nsh_desktop_ipc_windows=Mock()), \
             patch.object(host.subprocess, 'Popen', side_effect=launch), patch.object(host.subprocess, 'CREATE_NO_WINDOW', 0, create=True), \
             patch.object(ctypes, 'WinDLL', create=True), patch.object(host, 'wait_for'), patch.object(host.s2, 'stop'), \
             patch.object(host.s2, 'desktop_rpc', rpc), patch.object(host, 'sample', side_effect=lambda *_: events.append('sample')):
            from contextlib import nullcontext
            sys.modules['nsh_desktop_ipc_windows'].established_peer.return_value = nullcontext()
            host.run_isolated(server, shell, scene, 'light', Path(tmp), digests, model_fixture=True,
                              check_catalog=lambda call: call('checked'))
            self.assertFalse(list(Path(tmp).glob('winqa-*')))
        self.assertEqual(events, ['gateway', 'sample', 'rpc', 'checked'])

    def test_windows_capture_forwards_the_requested_material(self):
        import ctypes
        import sys
        from pathlib import Path
        from unittest.mock import Mock, patch
        import desktop_light_windows as host

        session, windows = Mock(), Mock()
        windows.user32.SetThreadDpiAwarenessContext.return_value = 1
        session.ProcessIdToSessionId.return_value = session.WTSGetActiveConsoleSessionId.return_value = 1
        with patch.dict(sys.modules, win32ts=session), patch.object(ctypes, 'windll', windows, create=True), \
             patch.object(host.s2, 'sha256'), patch.object(host, 'save'), patch.object(host, 'run_isolated') as run, \
             patch.object(sys, 'platform', 'win32'):
            host.capture_raw(Path('aleph-server.exe'), Path('aleph-nsh-shell.exe'), Path('out'), {},
                             'light', translucency='clear', model_fixture=True, check_catalog=windows)
        self.assertEqual(run.call_args.kwargs.get('translucency'), 'clear')
        self.assertTrue(run.call_args.kwargs['model_fixture'])
        self.assertIs(run.call_args.kwargs['check_catalog'], windows)

    def test_editor_disambiguation_and_bounds(self):
        from glass_desktop import editor_rect
        rows = [dict(role="text", name="消息", extents=[12, 615, 240, 24])]
        self.assertEqual(editor_rect(rows, 880, 660), (12, 615, 240, 24))
        for invalid in ([], rows * 2, [dict(rows[0], extents=[5, 651, 200, 24])]):
            with self.assertRaises(ValueError):
                editor_rect(invalid, 880, 660)

    def test_host_must_really_switch_to_one_shared_action(self):
        from glass_desktop import floating_action
        voice = dict(role="button", name="语音对话", extents=[1056, 742, 36, 36])
        send = dict(voice, role="Button", name="发送")
        self.assertTrue(floating_action([voice], [send]))
        self.assertFalse(floating_action([voice, send], [send]))
        self.assertFalse(floating_action([voice], [voice, send]))
        self.assertFalse(floating_action([voice], [dict(send, extents=[1050, 742, 36, 36])]))

    def test_model_probe_reports_only_catalog_failures(self):
        from unittest.mock import Mock
        from glass_desktop import model_catalog
        self.assertEqual(model_catalog(Mock(return_value={'items': []})), 'empty')
        self.assertEqual(model_catalog(Mock(return_value={'items': [{'model': 'qa-s3-alt'}]})), 'choices')
        self.assertEqual(model_catalog(Mock(side_effect=RuntimeError('Selectable model publication is unavailable'))), 'error')
        with self.assertRaisesRegex(RuntimeError, 'timeout'):
            model_catalog(Mock(side_effect=RuntimeError('timeout')))

    def test_missing_model_trigger_rejects_session_action(self):
        from glass_desktop import model_trigger
        button = dict(name='选择对话模型', role='Button', extents=[1, 2, 3, 4])
        self.assertEqual(model_trigger([button]), button)
        for rows in ([dict(button, name='会话操作')], [button, button], [dict(button, role='text')],
                     [dict(button, extents=[1, 2, 0, 1])], [dict(button, extents=[-1, 2, 3, 4])]):
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                model_trigger(rows)

    def test_close_requires_a_unique_visible_button_even_above_the_options(self):
        from glass_desktop import picker_button
        close = dict(role='Button', name='关闭模型选择', extents=[693, 650, 88, 28])
        option = dict(role='Button', name='选择qa-s3 qa-s3-alt', extents=[479, 210, 302, 60])
        label = dict(close, role='text')
        self.assertEqual(picker_button([label, close, option], close['name'], (1200, 815)), close)
        for rows in ([option, label], [close, close], [dict(close, extents=[693, 890, 88, 28])]):
            with self.assertRaises(ValueError):
                picker_button(rows, close['name'], (1200, 815))

    def test_incomplete_lens_is_a_capture_error(self):
        from glass_platform import profile_bounds
        for depth in (None, '96', True):
            rect = dict(x=24, y=176, width=360)
            if depth is not None:
                rect['height'] = depth
            with self.assertRaises(ValueError):
                profile_bounds(rect, 411, (2280, 1080, 3))

    def test_popup_outcomes_stay_separate(self):
        from glass_desktop import summarize
        run = dict(typed=True, draft=True, resources=[dict(stage='idle', rss_mib=10)],
                   key_ms=[15] * 20, scroll_ms=[40] * 6, popup_ms=[120] * 3)
        with self.assertRaisesRegex(ValueError, 'outcome'):
            summarize([dict(run, popup_outcome='error'), dict(run, popup_outcome='choices')])

    def test_summary_rejects_partial_or_mislabeled_picker_trials(self):
        from glass_desktop import require_complete_run
        trigger = dict(role='Button', name='选择对话模型', extents=[7, 2, 3, 4])
        run = dict(typed=True, draft=True, key_ms=[15]*20, scroll_ms=[40]*6, popup_ms=[120]*3,
                   popup_states=['error']*3, popup_outcome='error', trigger=trigger, initial_size=[10, 10])
        require_complete_run(run)
        for mismatch in (dict(popup_states=[]), dict(popup_states=['error', 'loading', 'error']),
                         dict(popup_outcome=None), dict(initial_size=[9, 10]), dict(trigger=None)):
            with self.subTest(mismatch=mismatch), self.assertRaises(ValueError):
                require_complete_run({**run, **mismatch})

    def test_windows_cli_reads_utf8_response_with_legacy_code_page(self):
        import tempfile
        from pathlib import Path
        import glass_desktop as cli

        read = Path.read_text
        def legacy_read(path, encoding=None):
            return read(path, encoding=encoding or 'cp1252')

        run = dict(trigger={'name': '选择对话模型'}, floating_action=True)
        with tempfile.TemporaryDirectory() as tmp, patch.object(Path, 'read_text', legacy_read):
            out = Path(tmp) / 'capture'
            path = out / 'response.json'
            argv = ['glass_desktop', '--server', 'server', '--shell', 'shell', '--out', str(out),
                    '--model-fixture', '--expect-floating']
            with self.subTest(flag='--expect-floating'), patch('sys.argv', argv), patch('sys.platform', 'win32'), \
                    patch.object(cli, 'windows', side_effect=lambda *a, **kw: cli.save(path, run)):
                cli.main()
            with self.subTest(flag='--summary'), patch('sys.argv', ['glass_desktop', '--summary', str(path)]), \
                    patch.object(cli, 'summarize', return_value={}) as summary, patch('builtins.print'):
                cli.main()
                summary.assert_called_once_with([run])

    def test_offline_summary_rechecks_catalog_after_collection(self):
        import json
        import tempfile
        from pathlib import Path
        from glass_desktop import check_catalog, save, summarize
        run = dict(typed=True, draft=True, key_ms=[15]*20, scroll_ms=[40]*6, popup_ms=[120]*3,
                   popup_states=['error']*3, popup_outcome='error', initial_size=[10, 10],
                   trigger=dict(role='Button', name='选择对话模型', extents=[7, 2, 3, 4]),
                   resources=[dict(stage='open', rss_mib=12)], catalog_required=True)
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            path = out / 'response.json'
            save(path, run)
            def replay():
                return summarize([json.loads(path.read_text(encoding='utf-8'))])
            with self.assertRaises(ValueError):
                replay()
            def unavailable(*args):
                raise RuntimeError('Selectable model publication is unavailable')
            check_catalog(out, False, unavailable)
            self.assertEqual(replay()['popup_outcome'], 'error')
            verified = json.loads(path.read_text(encoding='utf-8'))
            with self.assertRaises(ValueError):
                check_catalog(out, False, lambda *_: {'items': [1]})
            with self.assertRaises(ValueError):
                replay()
            for change in (dict(state='choices'), dict(fixture=True), dict(observed='empty')):
                broken = {**verified['catalog'], **change}
                with self.subTest(change=change), self.assertRaises(ValueError):
                    summarize([{**verified, 'catalog': broken}])

    def test_loading_is_only_a_diagnostic_sample(self):
        from glass_desktop import summarize
        run = dict(typed=True, draft=True, key_ms=[15]*20, scroll_ms=[40]*6, popup_ms=[120]*3,
                   resources=[dict(stage='idle', rss_mib=10)], initial_size=[10, 10],
                   trigger=dict(role='Button', name='选择对话模型', extents=[7, 2, 3, 4]),
                   popup_states=['loading']*3, popup_outcome='loading')
        with self.assertRaisesRegex(ValueError, 'diagnostic'):
            summarize([run])
        self.assertEqual(summarize([run], diagnostic=True)['popup_outcome'], 'loading')

    def test_popup_requires_exactly_one_observed_state(self):
        from glass_desktop import popup_outcome
        def tree(*names):
            return [dict(name=name, role='button') for name in ('关闭模型选择', *names)]
        for label, state in [('模型暂不可用。', 'error'), ('没有可用模型。', 'empty'),
                             ('正在读取模型…', 'loading'), ('选择qa-s3 qa-s3-alt', 'choices')]:
            self.assertEqual(popup_outcome(tree(label)), state)
        for rows in ([], tree('使用代理模型'), tree('没有可用模型。', '模型暂不可用。')):
            with self.assertRaises(ValueError):
                popup_outcome(rows)

    def test_summary_splits_each_launch_before_pooling(self):
        from glass_desktop import summarize
        run = dict(typed=True, draft=True, resources=[dict(stage='open', rss_mib=12)],
                   key_ms=[60, 50] + [15] * 18, scroll_ms=[40] * 6, popup_ms=[470, 130, 120])
        report = summarize([run, dict(run, popup_ms=[410, 110, 100])])
        self.assertEqual(report['popup_ms']['first'], [[470], [410]])
        self.assertEqual(report['popup_ms']['repeat']['p50'], 115)
        self.assertEqual(report['key_ms']['first'], [[60, 50]] * 2)
        self.assertEqual(report['key_ms']['repeat']['count'], 36)
        self.assertEqual(report['key_ms']['count'], 40)

    def test_acceptance_rejects_missing_trigger_timeouts_and_truncated_runs(self):
        from glass_desktop import summarize
        valid = dict(typed=True, draft=True, resources=[dict(stage='open', rss_mib=12)],
                     key_ms=[15] * 20, scroll_ms=[40] * 6, popup_ms=[120] * 3)
        self.assertEqual(summarize([valid] * 3)['popup_ms']['count'], 9)
        for key, samples in [('popup_ms', []), ('key_ms', [20] * 19 + [None]),
                             ('scroll_ms', [30] * 5), ('popup_ms', [100, float('nan'), 80]),
                             ('key_ms', [-1] * 20), ('scroll_ms', [False] * 6),
                             ('typed', False), ('draft', False)]:
            with self.subTest(key=key, samples=samples), self.assertRaisesRegex(ValueError, key):
                summarize([valid, dict(valid, **{key: samples}), valid])

    def test_idle_cpu_uses_elapsed_wall_time_and_preserves_missed_inputs(self):
        from glass_desktop import summarize
        stages = [dict(stage=f'idle-{s}', ms=t, cpu_ms=c, rss_mib=m)
                  for s, t, c, m in [('start', 20, 90, 50), ('end', 5020, 590, 40)]]
        data = summarize([dict(resources=stages, key_ms=[2, None, 22], scroll_ms=[], popup_ms=[])], diagnostic=True)
        self.assertEqual(data['idle_pct'], [10])
        self.assertEqual(data['peak_mib'], [50])
        self.assertEqual(data['key_ms'], dict(p50=12, p95=21, count=2, missing=1))
        self.assertIsNone(data['scroll_ms']['p95'])

    def test_toolbar_edge_on_uniform_background_excludes_icon_and_text(self):
        from glass_desktop import edge_delta
        control = np.full((40, 60), 254, dtype=float)
        control[12:28, 9:44] = 0
        self.assertEqual(edge_delta(control, (0, 4, 60, 32)), 0)
        control[[5, 34], :] = 223
        self.assertEqual(edge_delta(control, (0, 4, 60, 32)), 31)
        control[34, :] = 254
        self.assertEqual(edge_delta(control, (0, 4, 60, 32)), 0)

    def test_response_excludes_small_caret_changes(self):
        from PIL import Image
        from glass_desktop import changed_pixels
        blank = Image.new("RGB", (100, 60), "white")
        cursor = blank.copy()
        cursor.paste("black", (6, 12, 7, 36))
        self.assertEqual(changed_pixels(blank, cursor), 24)
        cursor.paste("black", (9, 13, 15, 28))
        self.assertEqual(changed_pixels(blank, cursor), 114)


class Refraction(unittest.TestCase):
    def setUp(self):
        self.raw = np.random.default_rng(8).integers(0, 255, (5, 96, 3)).astype(float)
        self.tint = self.raw * 0.32 + 155
        self.shifted = self.tint.copy()
        self.shifted[:, :10] = self.tint[:, 7:17]
        self.shifted[:, -10:] = self.tint[:, -17:-7]

    def check_profile(self, frames):
        import glass_platform
        return glass_platform.compare(self.raw, frames, 1)["refracted"]

    def test_single_frame_shift(self):
        from glass_platform import check_silhouettes, silhouette
        bare = np.zeros((140, 300, 3), dtype=np.uint8)
        expected = (24, 20, 276, 116)
        boxes = []
        for i in range(16):
            frame = bare.copy()
            offset = int(i == 14)
            frame[20 + offset:116 + offset, 24:276] = 8
            boxes.append(silhouette(frame, bare, expected, 10))
        self.assertEqual(boxes[14], (24, 21, 276, 117))
        with self.assertRaisesRegex(ValueError, '14'):
            check_silhouettes(boxes, expected)
        boxes[14] = expected
        check_silhouettes(boxes, expected)
        for bad in (boxes[:-1], boxes + [expected], [None] * 16):
            with self.assertRaises(ValueError):
                check_silhouettes(bad, expected)

    def test_empty_silhouette(self):
        from glass_platform import silhouette
        frame = np.zeros((140, 300, 3), dtype=np.uint8)
        with self.assertRaisesRegex(ValueError, 'Missing'):
            silhouette(frame, frame, (24, 20, 276, 116), 10)
        with self.assertRaisesRegex(ValueError, 'clipped'):
            silhouette(frame, frame, (24, 20, 276, 136), 10)
        with self.assertRaises(ValueError):
            silhouette(frame, frame[:-1], (24, 20, 276, 116), 10)

    def test_profile_bounds_at_fractional_scale(self):
        from glass_platform import profile_bounds
        rect = dict(x=24, y=176, width=1080 / 2.625 - 48, height=96)
        rows, cols = profile_bounds(rect, 1080 / 2.625, (2280, 1080, 3))
        self.assertEqual((rows.start, rows.stop, cols.start, cols.stop), (462, 714, 693, 751))

    def test_reject_clipped_profile(self):
        from glass_platform import profile_bounds
        rect = dict(x=24, y=176, width=1080 / 2.625 - 48, height=96)
        for change, height in [({}, 713), ({'clipped': True}, 2280), ({'hidden': True}, 2280),
                               ({'x': -1}, 2280), ({'width': 50}, 2280), ({'height': 80}, 2280),
                               ({'y': float('nan')}, 2280), ({'x': 60}, 2280)]:
            with self.subTest(change=change, height=height), self.assertRaises(ValueError):
                profile_bounds(dict(rect, **change), 1080 / 2.625, (height, 1080, 3))

    def test_reject_incomplete_or_nonfinite_profiles(self):
        from glass_platform import compare
        for frames in (self.shifted[:, :-1], self.shifted * np.nan):
            with self.assertRaises(ValueError):
                compare(self.raw[:, :frames.shape[1]], frames, 1)

    def test_one_edge_or_outward_is_not_refraction(self):
        one = self.shifted.copy()
        one[:, -10:] = self.tint[:, -10:]
        self.assertFalse(self.check_profile(one))
        outward = self.tint.copy()
        outward[:, :10] = self.tint[:, np.maximum(0, np.arange(10) - 4)]
        outward[:, -10:] = self.tint[:, np.minimum(95, np.arange(86, 96) + 4)]
        self.assertFalse(self.check_profile(outward))

    def test_both_edges_need_gain_even_when_shifts_pass(self):
        from glass_platform import compare
        # A near-linear texture also matches the unshifted strip very closely.
        raw = self.raw.copy()
        raw[:, :24] = (np.arange(24)[None, :, None] + np.arange(5)[:, None, None] * 30
                       + raw[:, :24] * .001)
        lens = raw.copy()
        lens[:, :10] = raw[:, 5:15]
        lens[:, -10:] = raw[:, -13:-3]
        result = compare(raw, lens, 1)
        self.assertEqual((result['top']['shift'], result['bottom']['shift']), (5, 3))
        self.assertLessEqual(result['top']['gain'], .05)
        self.assertGreater(result['bottom']['gain'], .05)
        self.assertFalse(result['refracted'])

    def test_desktop_frames_cannot_be_reported_as_android(self):
        import json
        import tempfile
        from pathlib import Path
        from glass_platform import measure
        with tempfile.TemporaryDirectory() as tmp:
            report = [{"lens": {}, "gallery": {"width": 760}},
                      {"interactions": True, "route": ["windows  ·  shader requested"]}]
            folder = Path(tmp)
            (folder / "capture.log").write_text("\n".join("GLASS " + json.dumps(r) for r in report), encoding="utf8")
            with self.assertRaisesRegex(ValueError, "android"):
                measure(folder, "android")

    def test_touch_fixture_uses_the_mobile_entry(self):
        from contextlib import redirect_stdout
        from io import StringIO
        from glass_platform import steps
        for platform, entry in [("android", "Mobile"), ("windows", "App")]:
            with redirect_stdout(StringIO()) as source:
                steps(platform)
            self.assertIn(f'open("./{entry}.tsx")', source.getvalue())

    def test_motion_uses_population_deviation_across_sixteen_frames(self):
        from glass_platform import compare
        profiles = np.zeros((16, 96, 3))
        profiles[-1] = 10
        # Mean absolute successive change is only 0.667, below the motion gate.
        self.assertEqual(compare(profiles, profiles, 1)["motion"], 2.421)

    def test_static_or_tint_only_is_not_glass(self):
        self.assertFalse(self.check_profile(self.tint))
        self.assertFalse(self.check_profile(np.repeat(self.shifted[:1], 5, axis=0)))
        self.assertFalse(self.check_profile(self.tint[::-1]))
        self.assertFalse(self.check_profile(np.roll(self.tint, 6, axis=1)))

    def test_symmetric_blur_is_not_refraction(self):
        padded = np.pad(self.tint, ((0, 0), (4, 4), (0, 0)), mode="edge")
        blur = np.lib.stride_tricks.sliding_window_view(padded, 9, axis=1).mean(axis=-1)
        self.assertFalse(self.check_profile(blur))

    def test_edges_move_inward_but_center_tracks_the_background(self):
        self.assertTrue(self.check_profile(self.shifted))
