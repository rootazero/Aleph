"""Observable counts, timing evidence and error accounting for Auto mode."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import auto_mode_gateway as gateway
import mode_profiles_bench as bench


class ReplayTests(unittest.TestCase):
    def test_replay_counts(self):
        calls, chunks = [], {}
        turns = iter(enumerate(gateway.TURNS))
        history = {}

        def rpc(method, params):
            if method == 'chat.history':
                return history
            self.assertEqual(method, 'chat.send')
            index, (text, _, _, mode, _) = next(turns)
            run = f'test-{index}'
            chunks[run] = gateway.time.monotonic()
            state = dict(default_mode='auto', last_run={'run_id': run})
            if index in (5, 6):
                state['mode'] = 'work'
            else:
                previous = gateway.TURNS[index - 1] if index in (1, 2, 3) else None
                context = dict(current=text, previous_user=previous and previous[0],
                               previous_answer=previous and 'fixture answer', previous_mode=previous and previous[3])
                prompt = 'Available modes: []\nContext JSON: ' + json.dumps(context, ensure_ascii=False)
                calls.append((True, dict(messages=[{'content': prompt}], model='test', max_tokens=128,
                                         tool_choice={'type': 'none'})))
                state['mode_route'] = dict(mode=mode, reason='invalid_output' if index == 4 else 'model', run_id=run)
                state['mode'] = params.get('mode')
            calls.append((False, dict(system=f'Usage mode: {mode}', model='test', messages=[{'content': text}],
                                      tools=[{'name': '示例'}])))
            history.update(session=state, active_run=False, messages=[dict(role='assistant', run_id=run)])
            return dict(session_key='test', run_id=run)

        rows = list(gateway.replay(rpc, chunks, calls, False))
        with tempfile.TemporaryDirectory() as tmp:
            logs = Path(tmp) / 'logs'
            logs.mkdir()
            for day, indices in enumerate(([0, 1], [2, 3, 4, 7])):
                (logs / f'aleph-server.log.{day}').write_text(''.join(
                    f'INFO turn_mode: mode route, run_id=test-{i}, mode=chat, reason=model, elapsed_ms={i}\n'
                    for i in indices), encoding='utf-8')
            gateway.attach_route_timings(Path(tmp), rows)
        summary = bench.summarize([dict(warmup=False, error=None, turns=rows)])
        self.assertEqual(summary['eligible_turns'], 6)
        self.assertEqual(summary['automatic_calls'], summary['eligible_turns'])
        self.assertEqual(summary['manual_calls'], 0)
        self.assertEqual(summary['manual_turns'], 2)
        self.assertEqual(summary['fallbacks'], 1)
        self.assertEqual(summary['fallback_rate'], 1 / 6)
        self.assertEqual(summary['routing_ms']['median'], 2.5)
        self.assertEqual(summary['routing_ms']['p95'], 7)
        self.assertEqual(summary['first_ms']['count'], 8)
        self.assertEqual(summary['auto_first_ms']['count'], 6)
        self.assertEqual(rows[1]['tool_bytes'], len('[{"name":"示例"}]'.encode()))
        self.assertGreater(rows[1]['prompt_bytes'], 0)
        self.assertGreater(rows[1]['routing_prompt_bytes'], 0)
        self.assertEqual(rows[5]['routing_prompt_bytes'], 0)
        self.assertIsNone(rows[5]['routing_ms'])

    def test_missing_route_time_fails(self):
        with tempfile.TemporaryDirectory() as tmp, self.assertRaises(ValueError):
            gateway.attach_route_timings(Path(tmp), [dict(run_id='missing', eligible=True)])

    def test_retain_errors_and_exclude_warmup_and_forced_timeout(self):
        def row(ms, reason='model'):
            return dict(first_ms=ms, routing_ms=ms, tool_bytes=13, prompt_bytes=10, routing_prompt_bytes=4,
                        reason=reason, eligible=True, calls=1)

        result = bench.summarize([
            dict(warmup=True, error=None, turns=[row(200)]),
            dict(warmup=False, error='TimeoutError', turns=[row(100)]),
            dict(warmup=False, error=None, turns=[row(i) for i in range(1, 21)] + [row(5000, 'timeout')]),
        ])
        self.assertEqual(result['failed_runs'], 1)
        self.assertEqual(result['measured_runs'], 1)
        self.assertEqual(result['first_ms']['count'], 20)
        self.assertEqual(result['first_ms']['median'], 10.5)
        self.assertEqual(result['first_ms']['p95'], 19)
        self.assertEqual(result['routing_ms']['p95'], 19)
        self.assertEqual(result['tool_bytes']['total'], 260)
        self.assertEqual(result['fallbacks'], 1)
        self.assertEqual(result['automatic_calls'], 21)

    def test_cli_retains_failed_runs_without_error_payloads(self):
        with tempfile.TemporaryDirectory(prefix='mode qa ') as tmp:
            output = Path(tmp) / 'results'
            # Python rejects the server flags. The driver must still write every trial.
            failed = subprocess.run([sys.executable, bench.__file__, sys.executable, output],
                                    cwd=tmp, capture_output=True, timeout=45)
            self.assertEqual(failed.returncode, 1)
            summary = json.loads((output / 'summary.json').read_bytes())
            self.assertEqual(summary['failed_runs'], 6)
            self.assertEqual(summary['measured_runs'], 0)
            for index in range(6):
                name = f'run-{index:02}' if index else 'warmup'
                raw = (output / name / 'run.json').read_bytes()
                run = json.loads(raw)
                self.assertEqual(run['index'], index)
                self.assertEqual(run['warmup'], index == 0)
                self.assertTrue(run['error'])
                self.assertRegex(run['failure_site'], r'^[\w.]+\.py:\d+$')
                self.assertNotIn(sys.executable.encode(), raw)

    def test_all_failed_keeps_empty_distributions(self):
        summary = bench.summarize([dict(warmup=False, error='TimeoutError', turns=[])])
        self.assertEqual(summary['failed_runs'], 1)
        self.assertEqual(summary['first_ms']['count'], 0)
        self.assertIsNone(summary['first_ms']['p95'])
        self.assertIsNone(summary['fallback_rate'])
