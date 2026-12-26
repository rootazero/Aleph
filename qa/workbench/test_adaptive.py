import json
import sys
import tempfile
import unittest
from pathlib import Path

from adaptive import ROOT, compare, count_scope, summarize_run


def temporary():
    root = ROOT / 'target/qa'
    root.mkdir(parents=True, exist_ok=True)
    return tempfile.TemporaryDirectory(dir=root)


class AdaptiveTests(unittest.TestCase):
    def test_missing_or_wrong_frame_fails(self):
        rows = [{'seq': i, 'start_ms': 0, 'visible_ms': i, 'correct': True} for i in range(1, 101)]
        result = summarize_run(rows, 100)
        self.assertEqual((result['p50_ms'], result['p95_ms']), (50, 95))
        self.assertTrue(result['passed'])
        self.assertFalse(summarize_run(rows[:-1], 100)['passed'])
        for change in [{'correct': False}, {'seq': 2}, {'device': 'other'},
                       {'visible_ms': -1}, {'visible_ms': float('nan')},
                       {'position': 10, 'target': 20}, {'dropped': 1}]:
            with self.subTest(change=change):
                self.assertFalse(summarize_run([rows[0] | change, *rows[1:]], 100)['passed'])
        rows[0] = {'seq': 1, 'start_ms': 0, 'rpc_ms': 1, 'correct': True}
        self.assertFalse(summarize_run(rows, 100)['passed'])

    def test_only_drag_requires_under_100_ms(self):
        row = {'seq': 1, 'start_ms': 1, 'visible_ms': 101, 'correct': True}
        self.assertTrue(summarize_run([row], 1)['passed'])
        drag = row | {'scenario': 'drag', 'source': 12, 'position': 22, 'target': 22}
        self.assertFalse(summarize_run([drag | {'frames': [[101_000_000, 22]]}], 1)['passed'])
        self.assertTrue(summarize_run([drag | {'visible_ms': 100, 'frames': [[100_000_000, 22]]}], 1)['passed'])

    def test_scope_excludes_tests_and_counts_overlapping_moves_once(self):
        with temporary() as tmp:
            root = Path(tmp)
            (root / 'a.rs').write_text('// header\nfn a() {}\n\nfn b() {}\n#[cfg(test)]\nmod tests {}')
            scope = {'legacy': [['a.rs'], ['a.rs', 'fn a', 'fn b']], 'new': []}
            self.assertEqual(count_scope(root, scope)['legacy'], 2)
            scope['legacy'][1][1] = 'missing'
            with self.assertRaises(ValueError):
                count_scope(root, scope)

    def test_compare_refuses_empty_capture_even_with_success_flag(self):
        with temporary() as tmp:
            root = Path(tmp)
            (root / 'run.json').write_text(json.dumps({'passed': True, 'rows': []}))
            self.assertNotEqual(compare(root, root, root / 'comparison'), 0)

    def test_drag_cannot_substitute_latency_for_first_matching_frame(self):
        row = {'seq': 1, 'start_ms': 1, 'visible_ms': 10, 'correct': True, 'scenario': 'drag',
                   'source': 12, 'position': 22, 'target': 22, 'frames': [[30_000_000, 22]]}
        self.assertFalse(summarize_run([row], 1)['passed'])

    def test_off_host_capture_cannot_pass_or_report_desktop_drag_for_mobile(self):
        from adaptive import capture
        with temporary() as tmp:
            folder = Path(tmp) / 'mobile evidence'
            self.assertNotEqual(capture('HEAD', 'mobile', 3, folder), 0)
            run = json.loads((folder / 'run.json').read_text(encoding='utf-8'))
            self.assertFalse(run['passed'])
            self.assertNotIn('drag', run['summary'])

    def test_partial_release_digest_cannot_be_reused(self):
        from adaptive import digest, release
        with temporary() as tmp:
            root = Path(tmp)
            directory = root / 'source/target/release'
            directory.mkdir(parents=True)
            server, host = (directory / name for name in ('aleph-server.exe', 'aleph-nsh-shell.exe'))
            server.write_bytes(b'server')
            host.write_bytes(b'host')
            (root / 'build.json').write_text(json.dumps({'revision': 'commit', 'server_sha256': digest(server),
                                                            'host_sha256': digest(host)}))
            host.write_bytes(b'different')
            with self.assertRaises(ValueError):
                release(root / 'source', root, 'commit', False)

    def test_reject_unbound_non_finite_positions_and_zero_samples(self):
        row = {'seq': 1, 'start_ms': 1, 'visible_ms': 90, 'correct': True, 'target': 12, 'position': float('nan')}
        self.assertFalse(summarize_run([row], 1)['passed'])
        self.assertFalse(summarize_run([], 0)['passed'])

    def test_reject_duplicate_shot_and_mixed_devices_in_complete_comparison(self):
        from adaptive import CORE_OPTIONS, LOAD, digest, save
        from PIL import Image
        with temporary() as tmp:
            root = Path(tmp)
            before, after, out = root / 'old', root / 'new', root / 'result'
            for index, folder in enumerate((before, after)):
                path = folder / folder.name
                path.mkdir(parents=True)
                rows = []
                conditions = {'host': 'windows', 'build': 'release', 'device': 'A', 'load': LOAD, 'window': [1, 1],
                                  'stage': 1, 'connection': 'desktop-ipc-only', 'observer': 'same', 'platform': 'win', 'scope': 's'}
                for name, count in LOAD.items():
                    for seq in range(1, count + 1):
                        png = path / f'{name}-{seq}.png'
                        Image.new('RGB', (2, 2), (seq, 1, 2)).save(png)
                        row = {'run': folder.name, 'revision': folder.name, 'scenario': name, 'device': 'A',
                                   'seq': seq, 'start_ms': 10, 'visible_ms': 50 if index == 0 else 30, 'correct': True,
                                   'bounds': [0, 0, 1, 1], 'shot': str(png.relative_to(folder)), 'sha256': digest(png)}
                        if name == 'drag':
                            row.update(source=15, target=30, position=30, frames=[[row['visible_ms'] * 1000000, 30]])
                        rows.append(row)
                run = {'conditions': conditions, 'revision': folder.name, 'run': folder.name, 'rows': rows, 'passed': True,
                           'scope': {'legacy': 100 - index * 40, 'new': index * 5, 'total': 100 - index * 35}}
                run['workbench_get'] = {'passed': True, 'reads': 4}
                run['build'] = {}
                conditions['core_options'] = CORE_OPTIONS.copy()
                run['core_build'] = {'revision': folder.name, 'exit': 0, 'command': ['cargo', *CORE_OPTIONS]}
                save(folder / 'run.json', run)
            self.assertEqual(compare(before, after, out), 0)
            receipt = json.loads((out / 'comparison.json').read_text(encoding='utf-8'))
            self.assertEqual(receipt['latency']['warm']['p95_ms'], {'ratio': 2, 'gap_100x': 98})
            self.assertEqual(receipt['lines'], {'legacy': -40, 'new': 5, 'total': -35, 'gap_half_lines': 10})
            runtime = {'variant': 'nsh-0.11.0-rdp', 'original_sha256': 'a'*64, 'presence_sha256': 'b'*64}
            run['build']['runtime'] = runtime
            save(after / 'run.json', run)
            self.assertNotEqual(compare(before, after, out), 0)
            run['conditions']['runtime'] = runtime
            save(after / 'run.json', run)
            self.assertNotEqual(compare(before, after, out), 0)
            del run['build']['runtime'], run['conditions']['runtime']
            run.update(passed=False, timing_passed=True)
            for counts in (None, {'passed': False}, {'passed': True, 'reads': None}):
                run['workbench_get'] = counts
                save(after / 'run.json', run)
                self.assertNotEqual(compare(before, after, out), 0)
            run['workbench_get'] = {'passed': True, 'reads': 4}
            run['timing_passed'] = False
            for row in rows:
                if row['scenario'] == 'drag':
                    row.update(visible_ms=210, frames=[[210000000, 30]])
            save(after / 'run.json', run)
            self.assertEqual(compare(before, after, out), 0)
            receipt = json.loads((out / 'comparison.json').read_text(encoding='utf-8'))
            self.assertEqual(receipt['latency']['drag']['p95_ms']['ratio'], .2)
            self.assertEqual(receipt['drag_passed'], [True, False])
            self.assertFalse(receipt['passed'])
            run['core_build']['command'][7] = 'profile.release.package.alephcore.opt-level=3'
            save(after / 'run.json', run)
            self.assertNotEqual(compare(before, after, out), 0)
            run['core_build']['command'] = ['cargo', *CORE_OPTIONS]
            run['conditions']['device'] = 'B'
            save(after / 'run.json', run)
            self.assertNotEqual(compare(before, after, out), 0)
            run['conditions']['device'] = 'A'
            rows[0]['shot'] = rows[1]['shot']
            rows[0]['sha256'] = rows[1]['sha256']
            save(after / 'run.json', run)
            self.assertNotEqual(compare(before, after, out), 0)

    def test_web_counts_reads_separately_from_notifications_and_utf8_bytes(self):
        from adaptive import WebTraffic
        traffic = WebTraffic()
        traffic.sent('{"id":1,"method":"workbench.get"}')
        traffic.sent('{"id":2,"method":"workbench.get"}')
        traffic.received('{"method":"workbench.changed"}')
        traffic.received('{"id":2,"result":"表"}')
        traffic.received('{"id":1,"result":"图"}')
        self.assertEqual(traffic.stats(), {'reads': 2, 'pending': 0, 'peak': 2, 'sent_bytes': 66, 'received_bytes': 76})

    def test_v1_binary_frames_bind_data_to_real_change(self):
        from adaptive import WebTraffic
        traffic = WebTraffic()
        traffic.sent(b'\x00\x00\x00\x21{"id":1,"method":"workbench.get"}')
        frame = b'{"method":"event","params":{"topic":"workbench.changed","data":{"revision":"7"}}}'
        traffic.received(len(frame).to_bytes(4, 'big') + frame)
        self.assertEqual(traffic.stats()['sent_bytes'], 37)
        self.assertEqual(traffic.events[0][1], {'revision': '7'})
        with self.assertRaises(ValueError):
            traffic.received(b'\x00\x00\x00\x03{}')

    def test_ocr_mismatch_beats_success_flag(self):
        row = {'seq': 1, 'start_ms': 0, 'visible_ms': 22, 'correct': True, 'expected': '3202', 'observed': '3203'}
        self.assertFalse(summarize_run([row], 1)['passed'])

    def test_changed_load_is_not_comparable(self):
        from adaptive import save, validated
        with temporary() as tmp:
            root = Path(tmp)
            save(root / 'run.json', {'conditions': {'load': {'cold': 1}, 'build': 'release'},
                                         'rows': [{}], 'passed': True})
            with self.assertRaises(ValueError):
                validated(root)

    def test_native_rpc_count_requires_calibration_and_excludes_driver(self):
        from adaptive import native_reads
        ok = 'DEBUG alephcore::gateway::middleware::metrics: rpc request method={} elapsed_ms=2 status="ok"\n'
        for log in ('', ok.format('workbench.get')):
            with self.assertRaises(ValueError):
                native_reads(log, 1, 1)
        payload = ok.format('workbench.list') + ok.format('workbench.apply') + 3 * ok.format('workbench.get')
        self.assertEqual(native_reads(payload, 1, 1), 2)
        with self.assertRaises(ValueError):
            native_reads(payload.replace('status="ok"', 'status="error"'), 1, 1)

    def test_redirected_server_uses_profile_log_and_ignores_other_components(self):
        from adaptive import native_log, native_reads
        with temporary() as tmp:
            profile = Path(tmp)
            logs = profile / 'logs'
            logs.mkdir()
            (logs / 'aleph-cli.log.2026-12-26').write_text('not server')
            with self.assertRaises(ValueError):
                native_log(profile)
            server = logs / 'aleph-server.log.2026-12-26'
            line = 'DEBUG alephcore::gateway::middleware::metrics: rpc request, method=workbench.list, elapsed_ms=1, status=ok\n'
            server.write_text(line + line.replace('workbench.list', 'workbench.get'))
            self.assertEqual(native_reads(native_log(profile).read_text(), 0, 1), 0)

    def test_web_only_checks_its_same_revision_server_without_waiting_for_shell(self):
        from adaptive import digest, release_server, save
        with temporary() as tmp:
            folder = Path(tmp)
            server = folder / 'source/target/release/aleph-server.exe'
            server.parent.mkdir(parents=True)
            server.write_bytes(b'isolated')
            save(folder / 'server.json', {'revision': 'correct', 'server_sha256': digest(server)})
            with self.assertRaises(ValueError):
                release_server(folder, 'wrong')
            self.assertEqual(release_server(folder, 'correct')[0], server)

    def test_core_build_requires_successful_matching_release_and_exact_options(self):
        from adaptive import core_options
        cmd = ['cargo.exe', 'build', '--locked', '--jobs', '1', '--release', '--config',
               'profile.release.package.alephcore.opt-level=0', '--config',
               'profile.release.package.alephcore.codegen-units=512', '-p', 'alephcore', '--bin', 'aleph-server']
        record = {'revision': 'old', 'exit': 0, 'command': cmd}
        self.assertEqual(core_options(record, 'old'), cmd[1:])
        for change in [{'revision': 'new'}, {'exit': 1}, {'command': cmd[:6] + cmd[10:]},
                       {'command': cmd + ['--features', 'test']}, {'command': cmd[:9] + ['extra'] + cmd[10:]}]:
            with self.assertRaises(ValueError):
                core_options(record | change, 'old')

    def test_web_sessions_then_canvas_switches_to_files_and_waits_for_closing_animation(self):
        import os
        import sys
        from unittest.mock import Mock

        from adaptive import WebPanel
        chrome = os.getenv('ALEPH_BROWSER_LIVE_CHROME_PATH', 'C:/Program Files/Google/Chrome/Application/chrome.exe')
        if sys.platform != 'win32' or not Path(chrome).is_file():
            self.skipTest('requires Windows Chrome and OCR')
        try:
            from playwright.sync_api import sync_playwright
            from winrt.windows.media.ocr import OcrEngine
        except ImportError:
            self.skipTest('requires Playwright and Windows OCR')
        if not OcrEngine.try_create_from_user_profile_languages():
            self.skipTest('no installed Windows OCR language')
        with temporary() as tmp, sync_playwright() as driver:
            browser = driver.chromium.launch(executable_path=chrome)
            try:
                page = browser.new_page()
                page.set_default_timeout(3000)
                page.set_content('''<style>body{font:14px Arial}section{width:400px;height:200px;padding:12px}</style>
                    <button aria-label="Open sessions" onclick="chat.hidden=false">Sessions</button>
                    <button id="chat" hidden aria-label="Open chat 工作空间样本" onclick="openButton.hidden=false">Sample</button>
                    <span>固定工作空间内容</span><button id="openButton" hidden aria-label="Open workspace" onclick="pane.hidden=false">Open</button>
                    <section hidden id="pane" data-testid="panel-workspace-pane">
                    <div id="title">Canvas library</div><br>
                    <button aria-label="Files" onclick="document.getElementById('title').textContent='Conversation files';
                      closer.setAttribute('aria-label','Close conversation files')">Files</button>
                    <button id="closer" aria-label="Close Canvas library" onclick="setTimeout(()=>pane.hidden=true,250)">Close</button>
                    </section>''')
                gateway = Mock()
                gateway.poll.return_value = None
                run = {'run': 'probe', 'revision': 'sample', 'conditions': {'device': 'test'}, 'rows': []}
                panel = WebPanel(gateway, browser, page, Path(tmp), run)
                panel.expand('cold', 1)
                panel.collapse()
                self.assertFalse(page.locator('#pane').is_visible())
                self.assertIn('Conversationfiles', run['rows'][0]['observed'])
            finally:
                browser.close()

    def test_web_burst_count_needs_a_calibrated_idle_observer(self):
        from adaptive import web_reads
        start = {'reads': 3, 'pending': 0, 'sent_bytes': 200, 'received_bytes': 500}
        end = {'reads': 103, 'pending': 0, 'peak': 2, 'sent_bytes': 700, 'received_bytes': 3000}
        self.assertEqual(web_reads(start, end)['reads'], 100)
        self.assertEqual(web_reads(start, end | {'reads': 3})['reads'], 0)
        for first, last in [(start | {'reads': 0}, end), (start, end | {'pending': 1}),
                            (start, end | {'reads': 1}), (start, end | {'received_bytes': 500})]:
            with self.assertRaises(ValueError):
                web_reads(first, last)

    @unittest.skipUnless(sys.platform == 'win32', 'Windows UIA')
    def test_windows_stale_rectangle_retries_only_snapshot_and_stops_on_focus_loss(self):
        from _ctypes import COMError
        from unittest.mock import Mock

        from adaptive import Panel
        panel = Panel.__new__(Panel)
        panel.window = Mock()
        panel.check = Mock()
        panel.click = Mock()
        node = Mock()
        stale = COMError(-2147220991, 'stale rectangle', (None, None, None, 0, None))
        node.rectangle.side_effect = stale
        panel.window.descendants.side_effect = [[node], []]
        self.assertEqual(panel.tree(), [])
        panel.click.assert_not_called()
        panel.window.descendants.side_effect = [[node], []]
        panel.check.side_effect = [None, RuntimeError('focus lost')]
        with self.assertRaisesRegex(RuntimeError, 'focus lost'):
            panel.tree()
        panel.click.assert_not_called()
        panel.check.side_effect = None
        panel.window.descendants.side_effect = COMError(-1, 'other', (None, None, None, 0, None))
        with self.assertRaises(COMError):
            panel.tree()

    def test_web_cold_clients_use_distinct_pid_and_fresh_pairing(self):
        from adaptive import validate_cold_clients
        rows = [{'scenario': 'cold', 'pid': 10}, {'scenario': 'cold', 'pid': 20}, {'scenario': 'warm', 'pid': 20}]
        launches = [{'pid': pid, 'ready': True, 'paired': True, 'http': [204]} for pid in (10, 20)]
        validate_cold_clients(rows, launches)
        for issue in ({'pid': 10}, {'paired': False}, {'http': [429]}, {'ready': False}):
            with self.assertRaises(ValueError):
                validate_cold_clients(rows, [launches[0], launches[1] | issue])

    def test_windows_runtime_manifest_missing_is_stock_but_explicit_values_must_be_complete(self):
        from adaptive import windows_runtime
        self.assertIsNone(windows_runtime({}))
        valid = {'variant': 'nsh-0.11.0-rdp', 'original_sha256': 'a'*64, 'presence_sha256': 'b'*64}
        self.assertEqual(windows_runtime({'runtime': valid}), valid)
        for value in [None, {}, 'stock', valid | {'variant': 'test'}, valid | {'presence_sha256': '0'},
                      valid | {'original_sha256': 'a'*63}, valid | {'presence_sha256': 'a'*64}]:
            with self.assertRaises(ValueError):
                windows_runtime({'runtime': value})

    def test_screencast_uses_compositor_time_and_rejects_drift_or_stale_frames(self):
        from adaptive import compositor_stamp
        before = [1_000_000_000, 6_000_000_000, 1_000_002_000]
        after = [1_300_000_000, 6_300_000_000, 1_300_002_000]
        self.assertEqual(compositor_stamp(before, after, 6.080, 1_190_000_000), 1_080_001_000)
        self.assertIsNone(compositor_stamp(before, after, 5.990, 1_090_000_000))
        for bad in (None, float('nan'), 6.25):
            with self.assertRaises(ValueError):
                compositor_stamp(before, after, bad, 1_190_000_000)
        with self.assertRaises(ValueError):
            compositor_stamp(before, [1_300_000_000, 6_305_000_000, 1_300_002_000], 6.08, 1_190_000_000)

    def test_drag_threshold_requires_observation_on_right_side_of_deadline(self):
        from adaptive import drag_resolution
        for lower, upper, verdict in [(70, 135, 'indeterminate'), (0, 195, 'indeterminate'),
                                     (115, 180, 'failed'), (12, 79, 'passed')]:
            rows = [{'scenario': 'drag', 'start_ms': 0, 'visible_ms': upper, 'source': 10,
                     'frames': [[lower*1000000, 10], [upper*1000000, 90]]}]
            self.assertEqual(drag_resolution(rows)['product_threshold'], verdict)

    def test_screencast_summary_cannot_accept_unbound_or_altered_timestamp(self):
        row = {'seq': 1, 'scenario': 'drag', 'correct': True, 'source': 10, 'target': 20,
               'start_ms': 1000, 'visible_ms': 1080, 'position': 20, 'frames': [[1080000000, 20]],
               'clock_pairs': [[10**9, 6*10**9, 10**9], [2*10**9, 7*10**9, 2*10**9]],
               'compositor_timestamp': 6.08, 'received_ns': 1190000000}
        self.assertTrue(summarize_run([row], 1)['passed'])
        for replacement in ({'compositor_timestamp': 6.09}, {'received_ns': 1050000000}, {'clock_pairs': []}):
            self.assertFalse(summarize_run([row | replacement], 1)['passed'])

    def test_native_drag_moves_only_after_capture_and_releases_on_visible_target(self):
        from unittest.mock import Mock, call

        from adaptive import Panel
        from PIL import Image
        panel = Panel.__new__(Panel)
        panel.title = [100, 0, 220, 20]
        panel.hit = Mock()
        panel.locate = Mock(return_value=[99, 10, 2, 10])
        panel.tree = Mock(return_value=[{'name': 'Resize workspace', 'bounds': [51, 10, 2, 10]}])
        image = Image.new('RGB', (400, 20), 'white')
        image.putpixel((125, 5), (0, 0, 0))
        panel.screen = Mock(return_value=image)
        panel.has_capture = Mock(side_effect=[False, True] + [True] * 500)
        panel.mouse = Mock()
        panel.record = Mock()

        def strip(x, y, width, height):
            moved = call(0x200, 52, 15, True) in panel.mouse.call_args_list
            return image.crop((x + 48 * moved, y, x + width + 48 * moved, y + height))

        panel.strip = strip
        panel.drag(1, 100, 52, 15, 100)
        self.assertEqual(panel.mouse.call_args_list, [call(0x200, 100, 15), call(0x201, 100, 15, True),
                                                      call(0x200, 52, 15, True), call(0x202, 52, 15)])
        fields = panel.record.call_args.kwargs
        self.assertLessEqual(fields['captured_ns'], fields['move_ns'])
        self.assertEqual(fields['final_bounds'], [51, 10, 2, 10])
        self.assertEqual(fields['frames'][0][1], 100)
        self.assertEqual(fields['frames'][-1][1], 52)
        self.assertNotIn('start', fields)

    def test_drag_35_of_100_counts_65_missing_once(self):
        rows = [{'seq': i, 'scenario': 'drag', 'source': 12, 'target': 22, 'position': 22, 'start_ms': 1,
                     'visible_ms': 80, 'correct': True, 'frames': [[80_000_000, 22]]} for i in range(1, 36)]
        summary = summarize_run(rows, 100)
        self.assertEqual(summary['missing'], 65)
        self.assertEqual(summary['wrong'], 0)
        self.assertFalse(summary['passed'])

    def test_drag_without_observed_frames_cannot_infer_target_from_end(self):
        row = {'seq': 1, 'scenario': 'drag', 'source': 12, 'target': 22, 'position': 22, 'start_ms': 1,
                   'visible_ms': 80, 'correct': True}
        for fields in ({}, {'frames': []}, {'frames': None}):
            summary = summarize_run([row | fields], 1)
            self.assertFalse(summary['passed'])
            self.assertEqual(summary['missing'], 1)
            self.assertIsNone(summary['p95_ms'])

    def test_workspace_invoke_is_single_guarded_action_without_mouse_fallback(self):
        from unittest.mock import Mock

        from adaptive import Panel
        panel = Panel.__new__(Panel)
        panel.origin = (100, 200)
        panel.child = Mock(pid=81)
        panel.hit = Mock()
        panel.click = Mock()
        panel.window = Mock()
        node = Mock()
        node.element_info.name = '展开工作区'
        node.element_info.control_type = 'Button'
        node.element_info.process_id = 81
        node.rectangle.return_value = Mock(left=110, top=220, width=lambda: 30, height=lambda: 40)
        panel.window.descendants.return_value = [node]
        panel.activate([10, 20, 30, 40], ('展开工作区',))
        node.iface_invoke.Invoke.assert_called_once()
        node.element_info.process_id = 101
        with self.assertRaises(RuntimeError):
            panel.activate([10, 20, 30, 40], ('展开工作区',))
        node.iface_invoke.Invoke.assert_called_once()
        panel.click.assert_not_called()

    def test_drag_failure_keeps_sequence_and_requires_known_handle(self):
        from unittest.mock import Mock, patch

        from adaptive import LOAD, Panel
        panel = Panel.__new__(Panel)
        panel.run = {'conditions': {'window': {'dpi': 96}}, 'errors': []}
        panel.locate = Mock(return_value=[99, 10, 2, 10])
        panel.drag = Mock(side_effect=[100, 52, None])
        with patch.dict(LOAD, drag=5):
            panel.drags()
        self.assertEqual([c.args[:3] for c in panel.drag.call_args_list],
                         [(1, 100, 52), (2, 100, 52), (3, 52, 100)])

    def test_native_drag_failure_preserves_frames_and_releases_once(self):
        from unittest.mock import Mock, call, patch

        from adaptive import Panel
        from PIL import Image
        image = Image.new('RGB', (400, 20), 'white')
        image.putpixel((125, 5), (0, 0, 0))
        for reason, states, clock in [('capture_timeout', [False], [1, 1600]),
                                      ('target_timeout', [True], [1, 1600]),
                                      ('capture_lost', [True, False], [1, 10])]:
            with self.subTest(reason=reason), temporary() as tmp:
                panel = Panel.__new__(Panel)
                panel.folder = Path(tmp)
                panel.pid, panel.title = 5, [100, 0, 220, 20]
                panel.run = {'run': 'x', 'revision': 'y', 'errors': []}
                panel.hit, panel.mouse = Mock(), Mock()
                panel.locate = Mock(return_value=[99, 10, 2, 10])
                panel.tree = Mock(return_value=[{'name': 'Resize workspace', 'bounds': [99, 10, 2, 10]}])
                panel.has_capture = Mock(side_effect=states)
                panel.screen = Mock(return_value=image)
                panel.strip = Mock(return_value=image.crop((60, 0, 328, 20)))
                with patch('adaptive.now', side_effect=clock):
                    self.assertEqual(panel.drag(4, 100, 52, 15, 100), 100)
                receipt = json.loads((panel.folder / 'drag-failed-4.json').read_text(encoding='utf-8'))
                self.assertEqual(receipt['failure'], reason)
                self.assertTrue(receipt['frames'])
                self.assertTrue((panel.folder / 'drag-failed-4.png').exists())
                self.assertEqual(panel.run['errors'], [f'drag 4: {reason}'])
                released = [c for c in panel.mouse.call_args_list if c.args[0] == 0x202]
                self.assertEqual(released, [call(0x202, 100 if reason == 'capture_timeout' else 52, 15)])
