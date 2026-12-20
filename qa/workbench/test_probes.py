import unittest
from pathlib import Path


class Probes(unittest.TestCase):
    def test_mac_stamp_after_ownership_checks(self):
        source = Path(__file__).with_name('macos.swift').read_text()
        self.assertRegex(source, r'let stamp = now\(\)\s+event.post\(tap: .cghidEventTap\)\s+return stamp')
        self.assertIn('let start = mouse(.leftMouseDown, 320, source)', source)

    def test_capture_runs_during_press_and_after_correct_landing(self):
        from screen_probe import capture_drag
        from threading import Event
        from metrics import measure
        import time
        captured = Event()
        points = iter([60, 87, 150, 174])
        def screen():
            value = next(points, 174)
            if value == 150:
                captured.set()
            return value
        def drag():
            self.assertTrue(captured.wait(1))
            return time.monotonic_ns()
        result = capture_drag(screen, lambda: None, drag, 60, 150)
        self.assertLessEqual(result['frames'][0][0], result['start'])
        self.assertLess(result['frames'][2][0], result['release'])
        self.assertGreaterEqual(result['frames'][-1][0] - result['release'], 50_000_000)
        self.assertGreaterEqual(measure(result)['wrong'], 2)

    def test_sampler_failure_prevents_press(self):
        from screen_probe import capture_drag
        def fail():
            raise RuntimeError('lost focus')
        with self.assertRaisesRegex(RuntimeError, 'lost focus'):
            capture_drag(fail, self.fail, self.fail, 60, 150)

    def test_sheet_apply_uses_distinct_receipt_reader(self):
        from connected import apply_cell
        writes = []
        def writer(method, payload):
            self.assertEqual(method, 'workbench.apply')
            writes.append(payload['edit'])
            return {'revision': '2'}
        def reader(method, payload):
            self.assertEqual(method, 'workbench.receipt')
            self.assertEqual(payload['request_id'], writes[-1]['request_id'])
            return {'revision': '3'}
        result = apply_cell(writer, reader, {'id':'test'}, 'instance', '1', '中国')
        self.assertFalse(result['verified'])
        self.assertEqual(len(writes), 1)

    def test_live_edit_counts_each_write_and_reads_back_after_typing(self):
        from connected import edits
        from metrics import ime_passes
        ledger = {}
        values = ['ALE']
        key = dict(id='sheet')

        def rpc(method, payload):
            if method == 'workbench.get':
                return dict(revision=str(len(values)), body={'cells': {'r': {'c': values[-1]}}})
            if method == 'workbench.apply':
                edit = payload['edit']
                self.assertEqual(edit['base_revision'], str(len(values)))
                values.append(edit['ops'][0]['text'])
                ledger[edit['request_id']] = dict(revision=str(len(values)))
                return ledger[edit['request_id']]
            self.assertEqual(method, 'workbench.receipt')
            return ledger[payload['request_id']]

        class View:
            def act(self, action):
                if action == 'type':
                    return [dict(kind='compositionstart', value='')]
                if action == 'confirm':
                    return [dict(kind='commit', value='ALE中国')]
                if action == 'edit':
                    return [dict(kind='commit', value='ALE中国1')]
                return []
        result = {'operations': {}}
        edits(View(), rpc, rpc, key, 'instance', result)
        rows = result['operations']
        self.assertEqual(rows['confirm']['typed'], '1')
        self.assertEqual(rows['confirm']['after'], '2')
        self.assertEqual(len(ledger), 3)
        self.assertFalse(ime_passes(rows))
        self.assertTrue(result['cross_read'])

    def test_missing_injection_metadata_rejects_old_replay(self):
        from connected import runner as run
        import tempfile
        (run.ROOT / 'target').mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=run.ROOT / 'target') as tmp:
            path = Path(tmp)
            (path / 'environment.json').write_text('{}')
            (path / 'results.json').write_text('[]')
            with self.assertRaisesRegex(ValueError, 'timing'):
                run.report(path)

    def test_pixel_composition_without_event_data(self):
        import subprocess
        source = Path(__file__).with_name('fixture.html').read_text()
        begin = source.index('function insertedText(')
        helper = source[begin:source.index('\n}', begin) + 2]
        subprocess.run(['node', '-e', helper + '''
            const assert = require('node:assert/strict');
            assert.equal(insertedText('ALE', 'AL中国E'), '中国');
            assert.equal(insertedText('ALE', 'ALE'), '');
            assert.equal(insertedText('ALE', 'ALEzhongguo'), 'zhongguo');
        '''], check=True)

    def test_missing_restart_or_host_evidence_cannot_pass(self):
        from connected import runner
        from metrics import restart_status
        self.assertIsNone(restart_status('native', [], 1))
        row = dict(run='1-chromium', disabled_kib=0, old_rejected=True)
        self.assertTrue(restart_status('chromium', [row], 1))
        self.assertIsNone(restart_status('chromium', [row], 2))
        self.assertIsNone(restart_status('chromium', [dict(row, old_rejected=None)], 1))
        self.assertFalse(restart_status('chromium', [dict(row, old_rejected=False)], 2))
        self.assertTrue(restart_status('native', [dict(run='1-native', disabled_kib=0)], 1))
        self.assertEqual(runner.gate_exit([True, None]), 2)
        self.assertEqual(runner.gate_exit([True, False, None]), 1)
        self.assertEqual(runner.gate_exit([True, True]), 0)
        self.assertEqual(runner.gate_exit([]), 2)

    def test_gate_replay_ignores_legacy_e3_and_requires_restart_file(self):
        from connected import runner
        import json
        import tempfile
        with tempfile.TemporaryDirectory(dir=runner.ROOT / 'target') as tmp:
            out = Path(tmp)
            runner.save(out / 'environment.json', dict(timing='post-after-ownership-checks', rounds=1, drags=1))
            runner.save(out / 'results.json', [dict(variant='chromium', round=1, phase='cold', error=None)])
            folder = out / '1-chromium'
            folder.mkdir()
            (folder / 'resources.jsonl').write_text('{"stage":"disabled","rss_kib":0}\n')
            (out / 'connected').mkdir()
            idle = dict(host=100, children={'100': [10, 'host']}, rss=10, topics=[], requests=0)
            active = dict(idle, topics=['workbench.changed'])
            life = dict(idle=[idle, idle], opened=active, hidden_sample=active, reopened=active,
                        disabled=idle, settled=idle, old_frame_rejected=True, transport_closed=True,
                        stale_instance_rejected=True, displayed_document=True, other=True, hidden=True,
                        shown=True, subscription_recovered=True, after_reconnect=True, recovered_document=True)
            def gates():
                runner.save(out / 'connected/chromium.json', dict(local_connection=True, E3=True, E4=True, life=life))
                runner.report(out)
                return json.loads((out / 'gates.json').read_text())['chromium']
            self.assertIsNone(gates()['E3'])
            self.assertIsNone(gates()['E4'])
            runner.save(folder / 'restart.json', {})
            self.assertIsNone(gates()['E4'])
            runner.save(folder / 'restart.json', dict(old_rejected=True))
            self.assertIsNone(gates()['E4'])
            screen = out / 'connected/chromium/reopened.png'
            screen.parent.mkdir()
            from PIL import Image
            Image.new('RGB', (640, 400), 'white').save(screen)
            self.assertIsNone(gates()['E4'])
            life.update(expected_cell='12345678', observed_cells=['12345678'], engine_value='12345678',
                        screen_values=['12345678'], authorization=dict(old='old', current='new', request_id='request',
                        error="workbench.apply failed: {'code': -32602, 'message': 'invalid workbench request'}"))
            self.assertTrue(gates()['E4'])
            png = screen.read_bytes()
            for bad in (b'evidence', png[:80], png[:-1], png[:60] + b'broken' + png[66:]):
                screen.write_bytes(bad)
                self.assertIsNone(gates()['E4'])
            screen.write_bytes(png)
            life['engine_value'] = 'ALE'
            self.assertFalse(gates()['E4'])
            life['engine_value'] = life['expected_cell']
            del life['stale_instance_rejected']
            self.assertIsNone(gates()['E4'])
            life['displayed_document'] = False
            self.assertFalse(gates()['E4'])

    def test_displayed_cell_must_match_storage_and_engine(self):
        import tempfile
        from connected import displayed_cell, runner
        from types import SimpleNamespace
        with tempfile.TemporaryDirectory(dir=runner.ROOT / 'target') as tmp:
            folder = Path(tmp)
            pixels = SimpleNamespace(instance=None)
            life = dict(expected_cell='12345678', observed_cells=['12345678'])
            self.assertIsNone(displayed_cell(folder, pixels, life))
            life['observed_cells'] = ['ALE']
            from PIL import Image
            Image.new('RGB', (640, 400), 'white').save(folder / 'reopened.png')
            self.assertFalse(displayed_cell(folder, pixels, life))
            life['observed_cells'] = ['12345678']
            self.assertTrue(displayed_cell(folder, pixels, life))
            pixels.instance = object()
            pixels.frame = 'YQ=='
            pixels.call = lambda *args, **kwargs: {'result': {'value': '12345678'}}
            self.assertIsNone(displayed_cell(folder, pixels, life))
            life['screen_values'] = ['87654321']
            self.assertFalse(displayed_cell(folder, pixels, life))
            life['screen_values'] = ['12345678']
            self.assertTrue(displayed_cell(folder, pixels, life))
