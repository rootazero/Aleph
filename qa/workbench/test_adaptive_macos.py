import contextlib
import io
import json
import unittest
from unittest.mock import patch
from pathlib import Path

import adaptive
from test_adaptive import temporary


class MacCapture(unittest.TestCase):
    def test_darwin_routes_both_hosts_to_pinned_release(self):
        for host in ('macos', 'web'):
            with self.subTest(host=host), temporary() as tmp, patch.object(adaptive.sys, 'platform', 'darwin'), \
                    patch.object(adaptive, 'archive', side_effect=ValueError('archive mismatch')) as archive, \
                    contextlib.redirect_stdout(io.StringIO()):
                out = Path(tmp).resolve()
                self.assertEqual(adaptive.capture('HEAD', host, 1, out), 1)
                archive.assert_called_once()
                run = adaptive.read(out / 'run.json')
                self.assertEqual(run['errors'], ['ValueError archive mismatch'])
                self.assertFalse(run['notification_load_verified'])
                if host == 'macos':
                    self.assertEqual(run['summary']['burst']['measurement'], 'driver_event_to_data')

    def test_macos_drag_uses_native_frame_clock(self):
        row = dict(scenario='drag', frames=[[1000000, 0], [6000000, 1]], start_ms=2, visible_ms=4, release=5000000)
        self.assertEqual(list(adaptive.operation_times(row, 'macos')), [1, 2, 4, 5, 6])

    def test_macos_rejects_reusing_output(self):
        with temporary() as tmp, patch.object(adaptive.sys, 'platform', 'darwin'), self.assertRaises(ValueError):
            out = Path(tmp)
            original = out / 'run.json'
            original.write_text('{}')
            try:
                adaptive.capture('HEAD', 'macos', 1, out)
            finally:
                self.assertEqual(json.loads(original.read_text()), {})

    def test_profile_seeds_native_session_paths_without_personal_settings(self):
        import os
        import sys
        with temporary() as tmp, patch.object(sys, 'path', [str(adaptive.HERE.parent), *sys.path]), \
                patch.object(sys, 'platform', 'darwin'), patch.dict(os.environ, {'ALEPH_TOKEN': 'unused', 'API_KEY': 'unused'}):
            root = Path(tmp).resolve()
            env = adaptive.profile_for_capture(root, 40000, None)
            self.assertEqual(env['ALEPH_HOME'], str(root / 'profile'))
            self.assertNotIn('ALEPH_TOKEN', env)
            self.assertNotIn('API_KEY', env)
            key = adaptive.SHEET['session']
            session = root / 'profile/data/sessions' / (key.replace(':', '_') if os.name == 'nt' else key)
            self.assertEqual(adaptive.read(session / 'metadata.json')['topic'], '工作空间样本')
            self.assertEqual(adaptive.read(session / 'transcript.jsonl')['content'], '固定工作空间内容')

    def test_gpu_requires_hardware_compositing(self):
        for renderer, status in [('ANGLE (SwiftShader)', 'enabled'), ('Metal', 'disabled_software'), ('', 'enabled')]:
            with self.subTest(renderer=renderer), self.assertRaises(ValueError):
                adaptive.mac.gpu_identity({'featureStatus': {'gpu_compositing': status},
                                           'auxAttributes': {'glRenderer': renderer}})
        self.assertEqual(adaptive.mac.gpu_identity({'featureStatus': {'gpu_compositing': 'enabled'},
                                                   'auxAttributes': {'glRenderer': 'ANGLE Metal'}})['renderer'], 'ANGLE Metal')

    def test_web_staged_files_and_archive_must_agree(self):
        with temporary() as tmp:
            source = Path(tmp)
            for name in (adaptive.WEB_DIR, 'target/nsh-web-panel'):
                package = source / name
                package.mkdir(parents=True)
                (package / 'index.html').write_text('release')
            files = adaptive.mac_web_files(source)
            manifest = dict(files=files, revision='revision', command=adaptive.WEB_COMMAND + ['--stage-core'])
            adaptive.validate_web_build(manifest, files, 'revision', staged=True)
            with self.assertRaises(ValueError):
                adaptive.validate_web_build(manifest, files, 'revision')
            (package / 'index.html').write_text('changed')
            with self.assertRaises(ValueError):
                adaptive.mac_web_files(source)

    def test_lost_focus_aborts_before_any_input(self):
        from unittest.mock import Mock
        panel = adaptive.MacPanel.__new__(adaptive.MacPanel)
        panel.size = [640, 480]
        panel.gateway, panel.client = Mock(), Mock()
        panel.gateway.poll.return_value = None
        panel.observer = Mock(side_effect=RuntimeError('lost focus'))
        with self.assertRaisesRegex(RuntimeError, 'lost focus'):
            panel.click([0, 0, 40, 20])
        panel.observer.assert_called_once_with('check')

    def test_macos_native_recheck_rejects_stale_binaries_and_mixed_samples(self):
        import platform
        from test_adaptive import complete_evidence
        with temporary() as tmp, patch.dict(adaptive.LOAD, cold=2, warm=1, drag=1, update=1), \
                patch.object(adaptive.sys, 'platform', 'darwin'), patch.object(adaptive, 'count_scope', return_value={}), \
                patch.object(adaptive, 'recognize_crop', return_value='Conversationfiles'):
            folder = Path(tmp).resolve()
            revision = adaptive.resolve('HEAD')
            source = folder / 'source'
            binary = source / 'target/release'
            binary.mkdir(parents=True)
            (folder / 'archive.commit').write_text(revision + '\n')
            for name in ('aleph-server', 'aleph-nsh-shell'):
                path = binary / name
                path.write_text('binary bundle')
                path.chmod(0o700)
            bundle = source / 'interfaces/panel/out-bundle'
            bundle.mkdir(parents=True)
            for name in ('bundle.js', 'capabilities.json'):
                (bundle / name).write_text('bundle')
            device = platform.node()
            conditions = dict(host='macos', build='release', connection='desktop-ipc-only', stage=1, device=device,
                              platform=platform.platform(), load=adaptive.LOAD, mac_observer=adaptive.mac_observer(),
                              core_options=adaptive.MAC_OPTIONS, metal='Metal', mac_window={'size': [180, 50]})
            run = dict(run='a'*32, revision=revision, conditions=conditions, scope={}, rows=[], workbench_get=dict(reads=0, passed=True))
            for name, n in adaptive.LOAD.items():
                for seq in range(1, n+1):
                    row = dict(scenario=name, seq=seq, run=run['run'], revision=revision, device=device, start_ms=10,
                               visible_ms=40, correct=True)
                    if name == 'drag':
                        row.update(position=30, target=30, source=15)
                    run['rows'].append(row)
            complete_evidence(folder, run)
            conditions.update(drag_capture='macos-window-title-strip')
            drag = next(r for r in run['rows'] if r['scenario'] == 'drag')
            drag['pressed_ns'] = drag.pop('captured_ns')
            run['build'] = adaptive.mac_build(source, revision, False)
            adaptive.save(folder / 'build.json', run['build'])
            evidence = folder / run['run']
            run['windows'] = {}
            for row in run['rows'] + run['preparation']:
                if row['scenario'] in ('cold', 'prepare'):
                    window = evidence / f"window-{row['pid']}.png"
                    window.write_bytes((folder / row['shot']).read_bytes())
                    run['windows'][window.name] = adaptive.digest(window)
            counts = evidence / 'counts'
            adaptive.save(counts / 'run.json', {'workbench_get': run['workbench_get']})
            metrics = counts / 'metrics.log'
            metrics.write_text(''.join(f'middleware::metrics rpc request method=workbench.{name} status=ok\n'
                                       for name in ['list', 'get', 'get'] + ['apply']*100))
            run['metrics_sha256'] = adaptive.digest(metrics)
            samples = evidence / 'samples.jsonl'
            samples.write_text(''.join(json.dumps(r)+'\n' for r in run['rows']))
            adaptive.save(evidence / 'run.json', run)
            adaptive.save(folder / 'run.json', run)
            with patch.object(adaptive, 'archive', return_value=source):
                checked = adaptive.validated(folder)
                self.assertIsNone(adaptive.burst_counts(checked)['notifications'])
                self.assertEqual(adaptive.burst_counts(checked)['driver_notifications'], 100)
                samples.write_text('')
                with self.assertRaisesRegex(ValueError, '原始采样'):
                    adaptive.validated(folder)
                path.write_text('changed bundle')
                with self.assertRaisesRegex(ValueError, '构建'):
                    adaptive.validated(folder)
