import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent


class PairedMeasurements(unittest.TestCase):
    def test_first_read_rejects_preload(self):
        from run import check_restore, snapshots
        p = snapshots()['1000']
        h = dict(plan=p, plan_stamp=dict(instance_id='i', revision='1'))
        with self.assertRaisesRegex(ValueError, 'pre-read'):
            check_restore(p, '1', 'i', h, 1, 0)
        check_restore(p, '1', 'i', h, 0, 0)
        wrong = snapshots()['1000']
        wrong['items'][999]['number'] = 999
        for malformed in (dict(h, plan=wrong), dict(h, plan_stamp=dict(instance_id='j', revision='1')),
                          dict(h, plan_stamp=dict(instance_id='i', revision='2')),
                          dict(plan_stamp=h['plan_stamp'])):
            for _ in range(2):
                with self.assertRaises(ValueError):
                    check_restore(p, '1', 'i', malformed, 0, 0)
        with self.assertRaises(ValueError):
            check_restore(None, '1', 'i', dict(plan_stamp=h['plan_stamp']), 0, 0)

    def test_probe_rejects_missing_or_reordered_sessions(self):
        from diagnose import schedule, validate_transactions
        rows = [dict(r, run=str(i), session=str((r['trial'], r['case'])), tool=f'qa{i}')
                for i, r in enumerate(schedule(2))]
        validate_transactions(rows, 2)
        for bad in (rows[:-1], rows[1:] + rows[:1], [*rows[:-1], rows[0]],
                    [*rows[:-1], dict(rows[-1], run='0')]):
            with self.assertRaises(ValueError):
                validate_transactions(bad, 2)

    def test_probe_binds_observations_to_declared_grid(self):
        from diagnose import diagnostic_grid, validate_intent, ORDER
        intent = dict(order=list(ORDER), count=2, schedule=diagnostic_grid(2))
        validate_intent(intent)
        for wrong in (dict(order=list(reversed(ORDER[:2]))), dict(count=4),
                      dict(schedule=intent['schedule'][1:])):
            with self.assertRaises(ValueError):
                validate_intent({**intent, **wrong})
        intent['schedule'][2]['input_sha256'] = 'other'
        with self.assertRaises(ValueError):
            validate_intent(intent)

    def test_probe_rejects_input_drift_and_incomplete_index(self):
        from diagnose import validate_stages, diagnostic_input
        _, _, digest = diagnostic_input('1000', 'first')
        _, _, changed = diagnostic_input('1000', 'changed')
        self.assertNotEqual(digest, changed)
        with self.assertRaisesRegex(ValueError, 'input'):
            validate_stages(dict(case='1000', workload='first', input_sha256=changed), [])
        rows = [dict(stage=s) for s in ['porter', 'trigram', 'chunk_title'] * 201]
        with self.assertRaisesRegex(ValueError, 'SQL'):
            validate_stages(dict(case='1000', workload='first', input_sha256=digest), rows[:-1])

    def test_missing_stage_or_unlinked_commit_fails_diagnostic(self):
        from diagnose import diagnostic_input, validate_stages
        tx = dict(case='4', workload='identical', input_sha256=diagnostic_input('4', 'identical')[2])
        rows = [dict(stage=s) for s in ('commit write_hold history activity read_committed to_value '
                                        'history_json envelope_value history_wire clean budget').split()]
        with self.assertRaises(ValueError):
            validate_stages(tx, rows)
        rows[0]['unlinked'] = 'ambiguous'
        with self.assertRaisesRegex(ValueError, 'commit'):
            validate_stages(tx, rows)

    def test_span_overlap_and_ambiguous_request(self):
        from stages import exclusive_ns, link_spans
        self.assertEqual(exclusive_ns((0, 20), [(2, 9), (5, 12)]), 10)
        spans = [dict(start=3, end=7), dict(start=12, end=14), dict(start=9, end=11)]
        requests = [dict(request=k, start=0, end=e) for k, e in [('a', 10), ('b', 11)]]
        ambiguous, outside, linked = link_spans(spans, requests)
        self.assertEqual(ambiguous['unlinked'], 'ambiguous')
        self.assertEqual(outside['unlinked'], 'outside')
        self.assertEqual(linked['request'], 'b')

    def test_prefix_setup_avoids_whole_seconds_before_sending(self):
        from run import wait_prefix_window
        from unittest.mock import patch
        for phase, expected in [(0, .05), (49, .001), (50, None), (799, None),
                                (800, .25), (999, .051)]:
            with self.subTest(phase=phase), patch('run.time.time_ns', return_value=(2000+phase)*10**6), \
                    patch('run.time.sleep') as sleep:
                wait_prefix_window()
                if expected is None:
                    sleep.assert_not_called()
                else:
                    sleep.assert_called_once_with(expected)

    def test_matched_prefix_checks_identity_and_bytes(self):
        from run import matched_prefix, sample_input
        key = 'agent:main:pre0000'
        stamp = '2026-12-14T05:44:38.024+00:00'
        call = dict(call_id='slash-'+'a'*36, delivery_missing=False, duration_ms=0,
                    name='session_rename', observed_through=24, run_id='slash-'+'b'*36, status='succeeded')
        answer = '会话主题已更新为: QA'
        body = json.dumps(dict(message=answer, session_key=key, topic='QA'), ensure_ascii=False, separators=(',', ':'))
        messages = [dict(role='user', content='/rename QA', timestamp=stamp),
                    dict(role='tool', content='', timestamp=stamp, tool_call=call),
                    dict(role='tool', content=body, timestamp=stamp, tool_call=call),
                    dict(role='assistant', content=answer, timestamp=stamp, run_id=call['run_id'], source_seq=22)]
        self.assertEqual(matched_prefix(messages, key)['bytes'], 970)
        # Chrono omits the fractional part for whole-second timestamps.
        shortened = [m | dict(timestamp=stamp.replace('.024', '')) for m in messages[:2]] + messages[2:]
        with self.assertRaisesRegex(ValueError, 'Prefix size drift: 962'):
            matched_prefix(shortened, key)
        for bad in (messages[:3], messages[::-1], messages[:3]+[messages[3] | dict(source_seq=1)],
                    messages[:3]+[messages[3] | dict(run_id='slash-'+'c'*36)]):
            with self.assertRaises(ValueError):
                matched_prefix(bad, key)
        with self.assertRaises(ValueError):
            matched_prefix(messages, key[:-1]+'2')
        for workload in ('first', 'changed', 'identical'):
            ordinary = sample_input('1000', workload)
            matched = sample_input('1000', 'matched_'+workload)
            self.assertEqual(ordinary[1:3], matched[1:3])
            self.assertNotEqual(ordinary[-1], matched[-1])

    def test_prefix_and_disk_controls(self):
        from payload import check_prefix, expected_spill, markdown_body
        from run import snapshots
        rows = [dict(messages=2, content_bytes=4, bytes=6, bound=True)] * 3
        check_prefix(rows)
        for key in rows[0]:
            with self.assertRaises(ValueError):
                check_prefix([*rows[:2], dict(rows[0], **{key: 0})])
        plan = snapshots()['1000']
        raw = expected_spill(plan, dict(instance_id='a' * 36, revision='1'))
        self.assertEqual(len(raw), 120634)
        self.assertIn(b'snapshot.items.999.number: 1000\n', raw)
        self.assertIn('999,1000]} -->', markdown_body(plan))

    def test_count_actual_history_sends(self):
        from run import history_sends, rpc
        from unittest.mock import Mock
        ws = Mock()
        ws.recv.return_value = '{"id":2,"result":{}}'
        with history_sends() as counts:
            for key in ('a', 'b', 'a'):
                rpc(ws, 'chat.history', dict(session_key=key), 2)
            rpc(ws, 'connect', {}, 2)
            self.assertEqual(counts, {'a': 2, 'b': 1})
            ws.recv.side_effect = TimeoutError
            with self.assertRaises(TimeoutError):
                rpc(ws, 'chat.history', dict(session_key='a'), 2)
            self.assertEqual(counts['a'], 3)

    def test_symmetric_missing_group(self):
        import paired
        self.assertTrue(hasattr(paired, 'validate_batches'))
        expected = [dict(batch=b, group=g) for b in range(2) for g in range(4)]
        paired.validate_batches(expected, expected.copy())
        for bad in ([x for x in expected if x['group'] != 2], expected[:4],
                    expected[::-1], expected + expected[-1:], []):
            with self.assertRaises(ValueError):
                paired.validate_batches(expected, bad)
        with self.assertRaises(ValueError):
            paired.validate_batches([], [])

    def test_warmup_session_must_not_reappear(self):
        from experiment import check_turns
        history = [dict(session='warm', run_id=str(i), tool_id=str(i), spill=True,
                        stamp=dict(instance_id='a'), wire_bytes=1, history_calls=n)
                   for i in (-1, 0) for n in (0, 1)]
        with self.assertRaisesRegex(ValueError, 'reused'):
            check_turns(history, 'first_read')

    def test_warmup_contract(self):
        import experiment
        self.assertTrue(hasattr(experiment, 'expected_cells'))
        cells = experiment.expected_cells(True, None)
        self.assertGreater(len(cells), 10)
        self.assertTrue(all(c['trials'] == 30 for c in cells))
        c, = experiment.expected_cells(True, '1000-first-first_read')
        valid = [dict(c, phase=p, error=None, elapsed_ns=1, trial=-1) for p in c['phases']]
        experiment.validate_warmup(valid, c)
        for key, wrong in [('digest', 'tampered'), ('trial', 0), ('elapsed_ns', 0),
                           ('error', 'timeout'), ('case', '4')]:
            with self.assertRaises(ValueError):
                experiment.validate_warmup([dict(valid[0], **{key: wrong}), *valid[1:]], c)
        with self.assertRaises(ValueError):
            experiment.validate_warmup([], c)

    def test_predeclare_all_launches(self):
        import experiment as ex
        self.assertTrue(hasattr(ex, 'schedule_intent'))
        cell, = ex.expected_cells(True, '1000-first-first_read')
        intent = ex.schedule_intent(cell)
        self.assertEqual((intent['observations'], intent['warmup_observations']), (2400, 16))
        self.assertEqual(len(intent['pairs']), 20)
        self.assertEqual([p['launch'] for p in intent['pairs']], ['base'] * 10 + ['candidate'] * 10)
        self.assertEqual(intent['pairs'][5]['first'], 'candidate')
        self.assertNotEqual(intent['grid_sha256'], ex.schedule_intent(dict(cell, trials=29))['grid_sha256'])

    def test_process_grid_on_disk(self):
        import experiment as ex
        self.assertTrue(hasattr(ex, 'audit_launches'))
        with tempfile.TemporaryDirectory() as root:
            out = Path(root)
            for batch in (0, 1):
                manifest = dict(ex.expected_cells(True, '1000-first-legacy')[0], batch=batch)
                folder = out / str(batch)
                folder.mkdir()
                launches = []
                for group in range(4):
                    pids = dict(base=1 + 2 * group, candidate=2 + 2 * group)
                    launch = dict(order=list(ex.SIDES[::1 if group < 2 else -1]), pids=pids)
                    launches.append(launch)
                    ex.save(folder / f'launch-{group}.json', launch)
                    for side, pid in pids.items():
                        d = folder / f'{group}-{side}'
                        d.mkdir()
                        (d / 'pid').write_text(str(pid))
                        ex.save(d / 'warmup.json', [dict(manifest, phase=p, elapsed_ns=2,
                                error=None, trial=-1) for p in manifest['phases']])
                rows = [dict(r, elapsed_ns=1, error=None,
                             process_trial=r['pair'] % 5 * 30 + r['trial'],
                             pid=launches[r['group']]['pids'][r['side']]) for r in ex.grid(manifest)]
                ex.audit_launches(folder, manifest, rows)
                for bad in ([r for r in rows if r['group'] != 2], rows + rows[-1:],
                            [dict(rows[0], pid=2)] + rows[1:], [dict(rows[0], process_trial=-1)] + rows[1:]):
                    with self.assertRaises(ValueError):
                        ex.audit_launches(folder, manifest, bad)
                launches[0]['order'].reverse()
                (folder / 'launch-0.json').write_text(json.dumps(launches[0]))
                with self.assertRaises(ValueError):
                    ex.audit_launches(folder, manifest, rows)

    def test_driver_hashes_transitive_dependencies(self):
        import provenance
        self.assertTrue(hasattr(provenance, 'driver_hashes'))
        with tempfile.TemporaryDirectory() as root:
            qa = Path(root)
            entry = qa / 'entry.py'
            entry.write_text('from helper import f')
            (qa / 'helper.py').write_text('import nested')
            nested = qa / 'nested.py'
            nested.write_text('v = 1')
            before = provenance.driver_hashes(qa, [entry])
            self.assertEqual(set(before), {'entry.py', 'helper.py', 'nested.py'})
            nested.write_text('v = 2')
            self.assertNotEqual(before, provenance.driver_hashes(qa, [entry]))

    def test_reject_overwritten_trial_index(self):
        import experiment
        self.assertTrue(hasattr(experiment, 'checked_sample'))
        rows = [dict(phase='write_receipt', trial=12, error=None)]
        self.assertEqual(list(experiment.checked_sample(iter(rows), 12)), rows)
        with self.assertRaisesRegex(ValueError, 'trial'):
            list(experiment.checked_sample(iter(rows), 13))

    def test_live_executable_identity(self):
        import provenance
        self.assertTrue(hasattr(provenance, 'live_executable'))
        exe = Path(sys.executable).resolve()
        self.assertEqual(provenance.live_executable(os.getpid(), exe), str(exe))
        with self.assertRaises(ValueError):
            provenance.live_executable(os.getpid(), HERE / 'run.py')

    def test_native_textarea_not_placeholder(self):
        from views import composer_label
        rows = [dict(role='AXStaticText', labels=['发送消息…']),
                dict(role='AXTextField', labels=['搜索对话']),
                dict(role='AXTextArea', labels=['消息'])]
        self.assertEqual(composer_label(rows), '消息')
        for bad in [rows[:2], rows + rows]:
            with self.assertRaises(ValueError):
                composer_label(bad)

    def test_panel_relaunch_records_delay(self):
        from unittest.mock import patch
        import views
        with patch.object(views.time, 'sleep') as wait, patch.object(
                views.time, 'monotonic_ns', side_effect=[10, 61_000_000_011]):
            self.assertEqual(views.relaunch_window(61),
                             {'delay_seconds': 61, 'paused_ns': 61_000_000_001,
                              'start_ns': 61_000_000_011})
            wait.assert_called_once_with(61)

    def test_panel_needs_one_complete_current_row(self):
        from views import panel_hit
        valid = ['2/1000', '进行中 #3 Check 3', '再显示 999 条任务', 'draft']
        self.assertTrue(panel_hit(valid, 1000, 3, 'draft'))
        self.assertTrue(panel_hit(['2/6', '◐ #3 Check 3', '5 more'], 6, 3, None))
        self.assertFalse(panel_hit(valid, 1000, 3, 'draf'))
        self.assertFalse(panel_hit(valid + ['◐ #2 Check 2'], 1000, 3, 'draft'))
        self.assertFalse(panel_hit(valid[1:], 1000, 3, 'draft'))
        self.assertFalse(panel_hit(valid, 100, 3, None))

    def test_visible_interval_includes_capture(self):
        from terminal_latency import bounds, audit_polls
        self.assertEqual(bounds(10, None, 25), (0, 15))
        self.assertEqual(bounds(10, 18, 32), (8, 22))
        polls = [[11, 17, False], [18, 20, False], [25, 32, True]]
        self.assertEqual(audit_polls(10, polls), (8, 22))
        for bad in [[], polls[:-1], polls[::-1], polls + polls, [[9, 18, True]], [[11, 10, True]]]:
            with self.assertRaises(ValueError):
                audit_polls(10, bad)

    def test_replay_visible_frame_and_bounds(self):
        import hashlib
        from terminal_latency import audit_screen
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            key = 'agent:main:main:s5'
            frame = '2/6  ◐ #3 Check 3  5 more\n❯ draft-6-1\n ● model │ agent:main:main:s5 │ test'
            file = folder / '6-1-submit_to_row.txt'
            file.write_text(frame)
            row = dict(case='6', phase='submit_to_row', session=key, draft='draft-6-1', trial=1,
                       start_ns=10, captures=[[12, 14, False], [20, 30, True]], polls=2,
                       lower_ns=2, upper_ns=20, elapsed_ns=20, last_gap_ns=18, screen=file.name,
                       screen_sha256=hashlib.sha256(frame.encode()).hexdigest())
            audit_screen(folder, row)
            for change in [dict(lower_ns=3), dict(upper_ns=19), dict(session='s5'), dict(draft=None),
                           dict(trial=2), dict(screen='../test'), dict(screen_sha256=''), dict(polls=1)]:
                with self.assertRaises(ValueError):
                    audit_screen(folder, row | change)
            file.write_text(frame.replace('draft-6-1', 'draft-6-10'))
            with self.assertRaises(ValueError):
                audit_screen(folder, row)

    def test_wrong_draft_or_stale_row(self):
        from terminal_latency import matches_update
        key = 'agent:main:main:s5'
        text = '2/6  ◐ #3 Check 3  5 more\n❯ draft-6-1\n ● model │ agent:main:main:s5 │ test'
        self.assertTrue(matches_update(text, 6, 'draft-6-1', key))
        self.assertFalse(matches_update(text, 6, 'draft-6-1', key[:-1]))
        for bad in [text+'\n1/6 ◐ #2 Check 2 5 more', text.replace('-1', '-10'), text.replace('❯ ', ''),
                    text.replace('s5', 's50'), text.replace('Check 3', 'Check 30'), text.replace('5 more', '4 more'),
                    text.replace('2/6', '1/6'), text.replace('◐', '✓'), text.replace('#3', '#2')]:
            self.assertFalse(matches_update(bad, 6, 'draft-6-1', key), bad)

    def test_stale_row_is_not_visible(self):
        from terminal_latency import visible
        for text in ('◐ #2 New', '◐ #3 Old', '✓ #3 New', '◐ #3 New1'):
            self.assertFalse(visible(text, 3, 'New'))
        self.assertTrue(visible('1/6  ◐ #3 New  5 more', 3, 'New'))

    def test_frozen_margin(self):
        from paired import calibrate
        self.assertEqual(calibrate([{'write': [-.03, .02]}, {'write': [-.01, .04]}])['write'], .04)
        for batches in ([], [{'x': [0, 1]}], [{'x': [0, 1]}, {'y': [0, 1]}]):
            with self.assertRaises(ValueError):
                calibrate(batches)

    def test_zero_baseline_uses_absolute_delta(self):
        from paired import estimate, schedule_groups
        result = estimate([dict(group=g, launch=a, first=b, base={'bytes': 0}, candidate={'bytes': 3})
                           for g, a, b in schedule_groups()], 'bytes')
        self.assertFalse(result['relative'])
        self.assertEqual(result['interval'], [3, 3])

    def test_reject_duplicate_sessions(self):
        from experiment import check_turns
        row = dict(session='same', run_id='r', tool_id='t', wire_bytes=1, spill=True,
                   phase='write_receipt', history_calls=1)
        history = dict(row, phase='reconnect_history', history_calls=2, stamp={'instance_id': 's'})
        check_turns([row, history], 'legacy')
        for broken in ([row, history] * 2, [row, dict(history, history_calls=1)],
                       [row, dict(history, session='other')]):
            with self.assertRaises(ValueError):
                check_turns(broken, 'legacy')

    @unittest.skipUnless(hasattr(os, 'wait4'), 'requires POSIX wait4')
    def test_peak_per_child(self):
        from run import stop_measured
        with tempfile.TemporaryDirectory() as out, subprocess.Popen([sys.executable, '-c',
                'import time; time.sleep(10)']) as process:
            path = Path(out) / 'peak.json'
            import time
            time.sleep(.1)
            stop_measured(process, path)
            self.assertEqual(json.loads(path.read_text())['pid'], process.pid)
            self.assertGreater(json.loads(path.read_text())['peak_rss_bytes'], 0)

    def test_control_tamper(self):
        from experiment import seal, check_control
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            file = folder / 'observations.jsonl'
            file.write_text('ok')
            seal(folder, {'case': '4'}, {'write': .1})
            self.assertEqual(check_control(folder, {'case': '4'}), {'write': .1})
            file.write_text('changed')
            with self.assertRaises(ValueError):
                check_control(folder, {'case': '4'})

    def test_peak_is_one_pair_per_process_group(self):
        from experiment import peak_estimate
        pairs = [{'base': 100, 'candidate': 90}] * 4
        self.assertEqual(peak_estimate(pairs)['interval'], [-.1, -.1])
        with self.assertRaises(ValueError):
            peak_estimate(pairs * 5)

    def test_screen_input_identity(self):
        from terminal_latency import screen_input
        six, after, digest = screen_input(6)
        self.assertEqual(six['items'][1]['status'], 'in_progress')
        self.assertEqual(after['items'][2]['status'], 'in_progress')
        self.assertNotEqual(digest, screen_input(1000)[2])

    def test_history_control_rejects_paging_or_changed_content(self):
        from history_control import verify_messages, run_id
        rows = [dict(role='user', content='message-1'),
                dict(role='assistant', content='answer-1', run_id=run_id(1))]
        history = dict(messages=rows, count=2, total=2, plan=None, active_run=None)
        verify_messages(history, 2)
        for bad in [dict(history, count=1), dict(history, total=3), dict(history, plan={}),
                    dict(history, messages=rows[::-1]), dict(history, messages=rows[:1])]:
            with self.assertRaises(ValueError):
                verify_messages(bad, 2)

    def test_empty_history_probe(self):
        from contextlib import nullcontext
        from unittest.mock import patch
        from diagnose import exercise

        def response(*args, sizes):
            sizes.append('{}')
            return {'plan': None, 'plan_stamp': {'revision': '1'}}

        def send(*args, meta):
            meta.update(run_id='run', tool_id='id')
            return 'key', [({'success': True}, 42, 2)]

        with patch('diagnose.session', return_value=nullcontext()), patch('diagnose.rpc', response), \
                patch('diagnose.turn', send):
            empty, = exercise(('url', None, []), 2, '0')
        self.assertEqual((empty['case'], empty['workload']), ('0', 'first'))

    def test_generic_bus_spans_without_record_are_not_plan_costs(self):
        from stages import decode_spans
        rows = decode_spans(['preview 1 2 1 10 0', 'publish 0 3 2 20 0',
                             'preview 6 7 1 10 0', 'publish 5 8 1 20 0',
                             'record 4 9 2 40 0', 'write_hold 3 10 2 40 0',
                             'commit 2 11 2 40 0'], {})
        self.assertEqual(rows[0]['unlinked'], 'outside')
        self.assertNotIn('unlinked', rows[2])
        self.assertEqual(rows[2]['parent_index'], 3)

    def test_stage_overlap(self):
        from stages import exclusive_ns
        self.assertEqual(exclusive_ns((0, 100), [(10, 50), (40, 70)]), 40)
        for children in [[(10, 101)], [(30, 20)], [(-1, 1)]]:
            with self.assertRaises(ValueError):
                exclusive_ns((0, 100), children)

    def test_parallel_publish_is_not_attributed(self):
        from stages import decode_spans
        rows = decode_spans(['event_value 20 30 1 2 0', 'publish 10 40 1 2 0',
                             'publish 0 50 2 4 0', 'event_json 51 53 0 0 0'], {})
        self.assertEqual([r['self_ns'] for r in rows], [10, 30, 50, 2])
        self.assertEqual(rows[0]['unlinked'], 'ambiguous')
        self.assertEqual(rows[3]['unlinked'], 'outside')

    def test_offload_can_be_direct_or_via_spill(self):
        from stages import decode_spans
        rows = decode_spans(['offload 2 9 0 0 0', 'budget 1 10 0 0 0',
                             'offload 20 29 0 0 0', 'spill 19 30 0 0 0', 'budget 18 31 0 0 0'], {})
        self.assertEqual([r['parent'] for r in rows], ['budget', None, 'spill', 'budget', None])
        self.assertEqual([r['self_ns'] for r in rows], [7, 2, 9, 2, 2])

    def test_span_identity(self):
        from stages import decode_spans
        rows = decode_spans(['decode_new 10 80 9 91 32', 'latch 30 60 8 80 0',
                             'write_hold 0 100 11 130 0', 'commit 0 101 11 130 0'], {'run': 'r'})
        self.assertEqual(rows[2]['self_ns'], 30)
        self.assertEqual(rows[0]['parent'], 'write_hold')
        self.assertIsNone(rows[1]['parent'])
        self.assertEqual(rows[0]['run'], 'r')
        with self.assertRaises(ValueError):
            decode_spans(['markdown 10 11 2 3 4'], {})

    def test_control_units(self):
        from experiment import freeze, compare, require_control
        good = {'write': dict(interval=[-.01, .02], relative=True, consistent=False)}
        absolute = {'write': dict(good['write'], relative=False)}
        with self.assertRaises(ValueError):
            freeze([good, absolute])
        with self.assertRaises(ValueError):
            compare(freeze([absolute, absolute]), [good, good])
        require_control({'base': 'B', 'candidate': 'B'}, {'base': 'abc', 'candidate': 'abc'})
        with self.assertRaises(ValueError):
            require_control({'base': 'B', 'candidate': 'B'}, {'base': 'abc', 'candidate': 'def'})

    @unittest.skipUnless(os.getenv('SESSION_PLAN_SERVER'), 'requires live server')
    def test_search_trace_does_not_require_output_directory(self):
        from search_live import first_hit, gateway
        import tempfile
        from pathlib import Path
        with tempfile.TemporaryDirectory() as tmp:
            with gateway(Path(os.environ['SESSION_PLAN_SERVER']).resolve(), Path(tmp)) as fixture:
                trace = dict(frames=[])
                hit = first_hit(fixture, dict(position='middle', workload='changed',
                                              marker='qa_trace00000042', trace=trace))
                self.assertEqual(hit['attempts'], 1)
                self.assertGreater(len(trace['frames']), 1)

    def test_search_failure_preserves_stage(self):
        import experiment as ex
        import json, tempfile
        from pathlib import Path
        from unittest.mock import patch
        def fail(fixture, request):
            request['trace']['stage'] = 'prefix'
            request['trace']['frames'].append(b'{"event":"prefix"}')
            raise TimeoutError('deadline')
        with tempfile.TemporaryDirectory() as tmp, patch.object(ex, 'first_hit', fail):
            folder = Path(tmp)
            m = dict(case='1000', workload='search_changed', recovery='middle', phases=ex.SEARCH)
            with self.assertRaises(TimeoutError):
                list(ex.sample(None, None, m, 12, folder, None))
            item = json.loads((folder/'search-failure.json').read_text())
            self.assertEqual((item['stage'], item['trial'], item['frames']), ('prefix', 12, 1))
            self.assertIn('deadline', item['error'])

    def test_failed_batch(self):
        from experiment import attempt
        import json, tempfile
        from pathlib import Path
        def fail(roots, out, manifest):
            out.mkdir()
            (out / 'observations.jsonl').write_text('{"error": "timeout"}\n')
            raise TimeoutError('display')
        with tempfile.TemporaryDirectory() as root:
            out = Path(root) / '0'
            from contextlib import redirect_stderr
            from io import StringIO
            with redirect_stderr(StringIO()) as errors:
                self.assertIsNone(attempt({}, out, dict(trials=30, phases=['a', 'b']), fail))
            self.assertIn('display', errors.getvalue())
            failed = json.loads((out / 'failure.json').read_text())
            self.assertEqual((failed['recorded'], failed['errors'], failed['expected']), (1, 1, 2400))

    def test_no_gain_on_primary_regression(self):
        from experiment import verdict
        both = {k: dict(gain=True, regression=False) for k in ('write_receipt.p95', 'reconnect_history.p95')}
        self.assertTrue(verdict(both, 'both'))
        both['write_receipt.p95'] = dict(gain=False, regression=True)
        self.assertFalse(verdict(both, 'both'))
        self.assertFalse(verdict(both, 'reconnect_history'))

    def test_balanced_orders(self):
        from collections import Counter
        from paired import schedule_groups
        schedule = schedule_groups()
        self.assertEqual(sorted(Counter((launch, first) for _, launch, first in schedule).values()), [5]*4)
        self.assertEqual(Counter(g for g, _, _ in schedule), {g: 5 for g in range(4)})
        for i in range(1, 20):
            if i % 5:
                self.assertNotEqual(schedule[i][2], schedule[i-1][2])

    def test_grid_rejects_symmetric_loss(self):
        from paired import grid, validate
        manifest = dict(batch=1, case='1000', phases=['write_receipt', 'reconnect_history'],
                        workload='first', recovery='legacy', digest='abc', trials=2)
        rows = [dict(r, error=None, elapsed_ns=1) for r in grid(manifest)]
        validate(rows, manifest)
        for invalid in (rows[:-8], rows + rows[-1:], rows[1:] + rows[:1],
                        [r for r in rows if r['phase'] != 'reconnect_history'],
                        [dict(rows[0], launch='candidate')] + rows[1:],
                        [dict(rows[0], error='timeout')] + rows[1:]):
            with self.assertRaises(ValueError):
                validate(invalid, manifest)

    def pairs(self):
        from paired import schedule_groups
        return [dict(group=g, launch=launch, first=first, base={'p95': 100}, candidate={'p95': 90})
                for g, launch, first in schedule_groups()]

    def test_constant_difference(self):
        from paired import estimate
        result = estimate(self.pairs(), 'p95')
        self.assertEqual(result['interval'], [-.1, -.1])
        self.assertEqual(result['wins'], 20)
        self.assertTrue(result['consistent'])

    def test_group_reversal(self):
        from paired import estimate
        pairs = self.pairs()
        for p in pairs[11:]:
            p['candidate']['p95'] = 110
        result = estimate(pairs, 'p95')
        self.assertLess(result['median'], 0)
        self.assertGreater(result['leave_out'][0], 0)
        self.assertFalse(result['consistent'])


class Measurements(unittest.TestCase):
    def test_control(self):
        from run import parse_control
        first = {'items': [{'text': 'A', 'status': 'pending'}]}
        last = {'items': [{'text': 'A', 'status': 'completed'}]}
        with tempfile.TemporaryDirectory() as tmp:
            plan = Path(tmp) / 'scratchpad.md'
            plan.write_text('## Plan\n- [x] A\n')
            previous = plan.read_bytes()
            with self.assertRaises(OSError):
                Path(tmp).replace(plan)
            reversed_receipts = [('trace', 2, last), ('tool', 1, first)]
            result = parse_control(reversed_receipts, last, previous, plan.read_bytes(), 'failed', [last, last])
            self.assertEqual(result['final_done'], 1)
            self.assertEqual(result['stale_overwrites'], 0)
            self.assertTrue(result['retained_after_failed_clear'])
            broken = parse_control(reversed_receipts, last, previous, previous, 'failed', [last, first])
            self.assertEqual((broken['stale_overwrites'], broken['final_done']), (1, 0))
            self.assertIsNone(parse_control(reversed_receipts, last, previous, previous, 'failed')
                              ['stale_overwrites'])
            self.assertFalse(parse_control(reversed_receipts, None, previous, previous, 'failed')
                             ['retained_after_failed_clear'])
            self.assertIsNone(parse_control(reversed_receipts, last, previous, previous, 'unsupported')
                              ['retained_after_failed_clear'])

    @unittest.skipUnless(os.getenv('SESSION_PLAN_SERVER'), 'opt in to run the scripted Gateway')
    def test_gateway(self):
        from run import control
        with tempfile.TemporaryDirectory() as tmp:
            result = control(Path(os.environ['SESSION_PLAN_SERVER']).resolve(), Path(tmp))
            self.assertEqual(result['final_done'], 1)
            self.assertEqual(result['clear_injection'], 'failed')
            self.assertIs(result['retained_after_failed_clear'], True)
            self.assertTrue((Path(tmp) / 'frames.jsonl').stat().st_size)

    @unittest.skipUnless(os.getenv('SESSION_PLAN_SERVER'), 'opt in to run the scripted Gateway')
    def test_gateway_samples(self):
        from run import gateway, write_samples
        with tempfile.TemporaryDirectory() as tmp:
            with gateway(Path(os.environ['SESSION_PLAN_SERVER']).resolve(), Path(tmp)) as fixture:
                samples = list(write_samples(fixture, 1, restore=True))
        self.assertEqual(len(samples), 16)
        for row in samples:
            self.assertIsNone(row['error'], row)
            self.assertGreater(row['elapsed_ns'], 0)
            self.assertGreater(row['wire_bytes'], 0)
            self.assertIn(row['phase'], ('write_receipt', 'reconnect_history'))
            if row['phase'] == 'reconnect_history':
                self.assertEqual(row['history_calls'], 1 + int(row['spill']))

    @unittest.skipUnless(os.getenv('SESSION_PLAN_RELEASE_TEST'), 'opt in to compile the TUI release test')
    def test_probe_runs_real_widget(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = subprocess.run([sys.executable, str(HERE / 'measure.py'), '--base', '.',
                                     '--candidate', '.', '--out', tmp, '--probe-only',
                                     '--pairs', '1', '--trials', '2'], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            fixed = json.loads((Path(tmp) / 'snapshots.json').read_text())
            self.assertEqual(fixed['1000']['items'][-1]['number'], 1000)
            rows = [json.loads(line) for line in (Path(tmp) / 'base.jsonl').read_text().splitlines()]
            self.assertEqual(set(rows[0]), {'revision', 'case', 'phase', 'trial', 'elapsed_ns', 'wire_bytes', 'error'})
            selected = [r for r in rows if r['phase'] == 'collapsed_selection']
            self.assertEqual({r['case'] for r in selected},
                             {'0', '1', '4', '5', '100', '1000', 'all_done', 'objective_only'})
            self.assertEqual(len(selected), 16)
            self.assertTrue(all(r['elapsed_ns'] > 0 and not r['error'] for r in selected))

    def test_paired_runs(self):
        from measure import schedule, compare
        self.assertEqual(list(schedule(2)), [(0, 'base'), (0, 'candidate'), (1, 'candidate'), (1, 'base')])
        rows = [dict(case='1', phase='write_receipt', elapsed_ns=ns, trial=i, wire_bytes=10, error=None)
                for i, ns in enumerate([5, 6, 2, 3])]
        result = compare({'base': rows, 'candidate': [dict(r, elapsed_ns=4) for r in rows]}, 2)
        self.assertEqual(result['1']['write_receipt']['candidate_p95_wins'], 1)
        self.assertEqual(result['1']['write_receipt']['candidate_p95_by_order'], {
            'base_first': {'wins': 1, 'valid_pairs': 1},
            'candidate_first': {'wins': 0, 'valid_pairs': 1}})
        failed = [dict(r, error='failed') if r['trial'] == 2 else r for r in rows]
        summary = compare({'base': rows, 'candidate': failed[::-1]}, 2)['1']['write_receipt']
        self.assertEqual(summary['valid_pairs'], 1)
        self.assertEqual(summary['candidate_p95_by_order']['candidate_first']['valid_pairs'], 0)
        self.assertEqual(summary['candidate_p95_wins'], 0)
        self.assertEqual(summary['candidate']['errors'], 1)
        self.assertEqual(compare({'base': rows, 'candidate': rows[::-1]}, 2)['1']['write_receipt']
                         ['candidate_p95_wins'], 0)
        with self.assertRaises(ValueError):
            compare({'base': rows, 'candidate': rows[:-1]}, 2)
        with self.assertRaises(ValueError):
            compare({'base': rows, 'candidate': []}, 2)
        builds = [dict(row, phase='build_rows') for row in rows]
        self.assertNotIn('valid_pairs', compare({'base': rows, 'candidate': rows + builds}, 2)['1']['build_rows'])

    def test_spill_rejects_same_wrong_history(self):
        from run import snapshots, verify_plan
        plan = snapshots()['1000']
        wrong = dict(plan, items=[dict(i, number=1) for i in plan['items']])
        for _ in range(2):
            with self.assertRaises(ValueError):
                verify_plan(plan, wrong)
        with self.assertRaises(ValueError):
            verify_plan(None, dict(complete=False, items=[]))

    def test_candidate_identity(self):
        from experiment import distinct
        base = dict(revision='B', hashes={'aleph-server': '1'})
        other = dict(revision='C', hashes={'aleph-server': '2'})
        a, b = Path('a'), Path('b')
        for root, build in ((a, other), (b, base), (b, dict(base, revision='C'))):
            with self.assertRaisesRegex(ValueError, 'distinct'):
                distinct(a, root, base, build)
        distinct(a, b, base, other)

    def test_direct_candidate_rejects_control_as_candidate(self):
        import experiment
        from unittest.mock import patch
        args = ['experiment.py', '--mode', 'candidate', '--base', 'same', '--candidate',
                'same', '--out', 'unused', '--control', 'unused']
        same = dict(revision='B', hashes={'aleph-server': '1'}, rust='r', cargo='c',
                    lock='locked', flags=[], options={})
        with tempfile.TemporaryDirectory() as root, patch('sys.argv', args), \
                patch.object(experiment, 'verify_build', return_value=same):
            args[args.index('--out') + 1] = str(Path(root) / 'trial')
            with self.assertRaisesRegex(ValueError, 'distinct'):
                experiment.main()

    def test_provenance(self):
        from provenance import verify_artifacts, verify_processes
        with tempfile.TemporaryDirectory() as out:
            artifact = Path(out) / 'aleph-server'
            artifact.write_bytes(b'new')
            with self.assertRaises(ValueError):
                verify_artifacts(artifact.parent, {'aleph-server': 'old'})
        with self.assertRaises(ValueError):
            verify_processes([42, 42])

    def test_profile_isolation(self):
        from run import profile
        with self.assertRaises(RuntimeError):
            with profile() as (a, x), profile() as (b, y):
                self.assertNotEqual(a, b)
                self.assertNotEqual(x, y)
                for path in (a, b, x, y):
                    if hasattr(os, 'getuid'):
                        self.assertEqual(path.stat().st_uid, os.getuid())
                        self.assertFalse(path.stat().st_mode & 0o077)
                raise RuntimeError('boot failed')
        self.assertFalse(any(p.exists() for p in (a, b, x, y)))

    @unittest.skipUnless(os.getenv('SESSION_PLAN_SERVER'), 'requires live fixture dependencies')
    def test_profile_after_failed_boot(self):
        from run import gateway
        from unittest.mock import patch
        with tempfile.TemporaryDirectory() as out, patch('gateway_network_access.boot',
                                                         side_effect=OSError('boot failed')) as boot:
            with self.assertRaisesRegex(OSError, 'boot failed'):
                with gateway(Path('missing'), Path(out)):
                    self.fail('boot unexpectedly succeeded')
            self.assertFalse(boot.call_args.args[1].exists())
            self.assertFalse(boot.call_args.kwargs['tmpdir'].exists())

    @unittest.skipUnless(os.getenv('SESSION_PLAN_SERVER'), 'requires live server')
    def test_same_session_changes(self):
        from run import gateway, write_samples
        with tempfile.TemporaryDirectory() as out:
            with gateway(Path(os.environ['SESSION_PLAN_SERVER']).resolve(), Path(out)) as fixture:
                for workload, rev in [('first', 1), ('identical', 1), ('changed', 2), ('clear', 2)]:
                    rows = list(write_samples(fixture, 1, only='1000', restore=True,
                                              workload=workload, recovery='first_read'))
                    self.assertEqual(len(rows), 2)
                    for row in rows:
                        self.assertIsNone(row['error'], row)
                    self.assertEqual(int(rows[-1]['stamp']['revision']), rev)
                    self.assertEqual(rows[-1]['history_calls'], 1)
                    self.assertGreater(rows[-1]['wire_bytes'], 0)
                    self.assertEqual(rows[0]['spill'], workload != 'clear')

    def test_fixed_snapshots(self):
        from run import snapshots
        plans = snapshots()
        self.assertEqual(plans['0']['items'], [])
        self.assertIsNone(plans['0']['objective'])
        self.assertTrue(plans['objective_only']['objective'])
        self.assertEqual(plans['objective_only']['items'], [])
        self.assertEqual(len(plans['1000']['items']), 1000)
        self.assertEqual(plans['1000']['items'][-1]['status'], 'in_progress')
        self.assertTrue(all(i['status'] == 'completed' for i in plans['all_done']['items']))

    def test_percentiles_and_failures(self):
        from measure import p95, summarize
        self.assertEqual(p95(range(1, 101)), 95)
        self.assertEqual(p95([9, 2, 1]), 9)
        rows = [dict(elapsed_ns=ns, wire_bytes=20, error=error)
                for ns, error in [(5, None), (1000, 'timeout'), (1, None), (2, None)]]
        stats = summarize(rows)
        self.assertEqual((stats['p50_ns'], stats['p95_ns']), (2, 5))
        self.assertEqual((stats['errors'], stats['attempts'], stats['error_rate']), (1, 4, .25))
        self.assertEqual(stats['wire_bytes'], 80)
        self.assertIsNone(summarize([rows[1]])['p95_ns'])
        with self.assertRaises(ValueError):
            summarize([])
