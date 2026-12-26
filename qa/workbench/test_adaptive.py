import json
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
        self.assertFalse(summarize_run([drag], 1)['passed'])
        self.assertTrue(summarize_run([drag | {'visible_ms': 100}], 1)['passed'])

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
        from adaptive import LOAD, digest, save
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
                save(folder / 'run.json', run)
            self.assertEqual(compare(before, after, out), 0)
            receipt = json.loads((out / 'comparison.json').read_text(encoding='utf-8'))
            self.assertEqual(receipt['latency']['warm']['p95_ms'], {'ratio': 2, 'gap_100x': 98})
            self.assertEqual(receipt['lines'], {'legacy': -40, 'new': 5, 'total': -35, 'gap_half_lines': 10})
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
