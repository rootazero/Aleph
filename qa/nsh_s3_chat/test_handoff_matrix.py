"""Synthetic data only. No candidate binaries or performance measurements."""

from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import uuid

import handoff_matrix as matrix
from handoff_bench import BASE, compare_runs
from handoff_sampling import CASES, Case, SEED, answer, digest, B


def synthetic_sample(case, elapsed):
    turns, rows, expected = [], [], []
    for i in range(case.depth + (case.switches or 1)):
        index = i - case.depth
        agent = B if index >= 0 and case.switches and index % 2 == 0 else 'main'
        prompt = f'm{SEED}-{i}'
        reply = answer(agent, prompt)
        expected.append(('user', digest(prompt)))
        if index >= 0:
            metrics = dict(send_ns=10, first_delta_ns=20, history_ns=12)
            turn = dict(run_id=str(uuid.uuid4()), metrics=metrics, history_count=len(rows),
                        model_sha256=digest(json.dumps(expected)), stream_sha256=digest(reply))
            if case.switches:
                start = index * 10000
                turn.update(request_id=str(uuid.uuid4()), pid=10,
                            rows_sha256=digest(json.dumps(rows, sort_keys=True)), timestamps=[
                    dict(received_ns=start, committed_ns=start + 4, projection_ns=1, storage_ns=2),
                    dict(received_ns=start + 5, ready_ns=start + elapsed, projection_ns=2, storage_ns=1)])
                metrics.update(elapsed_ns=elapsed, core_ns=elapsed - 1, gap_ns=1, switch_ns=4,
                               prepare_ns=elapsed - 5, projection_ns=3, storage_ns=3, switch_rtt_ns=7)
                if case.race:
                    turn['attempts'] = [dict(request_id=turn['request_id'], expected_revision=0, revision=1),
                                        dict(request_id=str(uuid.uuid4()), expected_revision=0, reason='conflict')]
            turns.append(turn)
        expected.append(('assistant', digest(reply)))
        rows.extend([dict(id=str(2*i), author='user', sha256=digest(prompt)),
                     dict(id=str(2*i+1), author=agent, sha256=digest(reply))])
    totals = {k: sum(t['metrics'][k] for t in turns) for k in metrics}
    totals.update(store_bytes=500, growth_bytes=100, read_calls=4, write_calls=2,
                  read_bytes=0, write_bytes=1000, peak_rss_bytes=100000)
    return dict(metrics=totals, turns=turns, rows=rows, usage_source='procfs',
                max_messages=case.max_messages, gateway_exit=0, provider_exit=0)


class FailureEvidenceTests(unittest.TestCase):
    def test_timeout_records_stage_and_call_site_without_rpc_data_or_retry(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path = root / 'sample.jsonl'
            for stage in ('snapshot', 'sample'):
                def fail(*args):
                    raise TimeoutError('private request body')

                with patch.object(matrix, 'build_snapshot', side_effect=fail if stage == 'snapshot' else None) as build, \
                     patch.object(matrix, 'sample', side_effect=fail) as sample:
                    error = matrix.collect_round(None, 'A', path, {}, root)
                    self.assertEqual(error, 'TimeoutError')
                    build.assert_called_once()
                    self.assertEqual(sample.call_count, int(stage == 'sample'))
                record = json.loads(path.read_text())
                self.assertEqual(record['stage'], stage)
                self.assertEqual(record['failure'], error)
                self.assertIn('test_handoff_matrix.py:fail:', record['stack'][-1])
                self.assertNotIn('private request body', path.read_text())
                path.unlink()


class StorageWindowTests(unittest.TestCase):
    def test_only_large_cases_raise_the_storage_limit(self):
        self.assertEqual({name: case.max_messages for name, case in CASES.items()},
                         dict(ordinary=100, short=100, ten=100, race=100, long=1002, frequent=1002))


class SyntheticMatrixTests(unittest.TestCase):
    def setUp(self):
        stack = ExitStack()
        self.addCleanup(stack.close)
        self.root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        stack.enter_context(patch.dict(CASES, long=Case(3), frequent=Case(2, 2)))
        stack.enter_context(patch.multiple(matrix, WARMUPS=1, SAMPLES=2))
        self.build = stack.enter_context(patch.object(matrix, 'build_snapshot',
            side_effect=lambda server, backend, case, path: (case, backend)))
        self.failures = set()
        self.delay = {v: [100 + i * 20] * 10 for i, v in enumerate(matrix.VARIANTS)}
        self.calls = {}

        def fake(server, snapshot, cache):
            case, backend = snapshot
            v = server.name
            if v in self.failures:
                raise RuntimeError('secret prompt should not be logged')
            key = (v, case, backend, cache)
            j = self.calls.get(key, 0)
            self.calls[key] = j + 1
            delay = self.delay[v][j // 3] if v != 'base' else 20
            return synthetic_sample(case, 5000 if j % 3 == 0 else delay + (backend == 'sqlite'))

        stack.enter_context(patch.object(matrix, 'sample', side_effect=fake))
        self.builds = {}
        for i, v in enumerate(('base', *matrix.VARIANTS)):
            server = self.root / v
            server.write_text(v)
            commit = BASE if not i else str(i) * 40
            ref = dict(server=str(server), commit=commit)
            if i:
                counts = self.root / f'{v}-counts.json'
                counts.write_text(json.dumps(dict(base=BASE, head=commit, method='handoff-core-v2',
                                                  before=dict(production=24557), net=dict(production=200-i),
                                                  after=dict(production=24757-i, frontend=1000*i),
                                                  whole_repo=dict(net=500))))
                checks = self.root / f'{v}-checks.json'
                checks.write_text(json.dumps(dict(server_sha256=digest(v), commit=commit,
                                                  passed={key: True for key in matrix.CHECKS})))
                ref.update(counts=str(counts), checks=str(checks))
            self.builds[v] = ref
        self.out = self.root / 'results'

    def run_synthetic(self):
        return matrix.run_matrix(self.builds, self.out, ['synthetic'], synthetic=True)

    def test_matrix_excludes_incompatible_count_methods_and_denominators(self):
        for variant in ('A', 'B', 'C'):
            path = Path(self.builds[variant]['counts'])
            counts = json.loads(path.read_text())
            if variant == 'A':
                del counts['method']
            elif variant == 'B':
                counts['method'] = 'different-method'
            else:
                counts['before']['production'] += 1
                counts['after']['production'] += 1
            path.write_text(json.dumps(counts))
        result = self.run_synthetic()
        self.assertEqual(result['eligible'], ['D', 'E'])

    def test_replay_rejects_wrong_storage_limits(self):
        record = synthetic_sample(CASES['ten'], 100)
        record['max_messages'] = 1002
        with self.assertRaises(ValueError):
            matrix.verify_sample(record, CASES['ten'], set(), set())

    def test_race_requires_two_distinct_requests_and_one_revision_change(self):
        ordinary = synthetic_sample(CASES['ten'], 100)
        with self.assertRaises(ValueError):
            matrix.verify_sample(ordinary, CASES['race'], set(), set())
        for change in [lambda a: a.pop(), lambda a: a[1].update(request_id=a[0]['request_id']),
                       lambda a: a[1].update(expected_revision=1), lambda a: a[0].update(revision=2),
                       lambda a: a[0].update(request_id='another'), lambda a: a[1].update(reason='busy'),
                       lambda a: a[1].update(revision=1)]:
            record = synthetic_sample(CASES['race'], 100)
            change(record['turns'][0]['attempts'])
            with self.assertRaises(ValueError):
                matrix.verify_sample(record, CASES['race'], set(), set())

    def test_race_revision_belongs_to_the_snapshot(self):
        self.assertIn('A', self.run_synthetic()['eligible'])
        manifest = json.loads((self.out / 'matrix.json').read_text())
        changes = {
            'A': lambda rnd, cache, i: rnd == 1 and cache == 'warm' and i == matrix.WARMUPS,
            'B': lambda rnd, cache, i: i < matrix.WARMUPS,
            'C': lambda rnd, cache, i: cache == 'cold',
            'D': lambda rnd, cache, i: rnd > 1,
            'E': lambda rnd, cache, i: True,
        }
        for entry in manifest['schedule']:
            if entry['variant'] == 'base':
                continue
            path = self.out / entry['file']
            lines = path.read_text().splitlines()
            for index, line in enumerate(lines):
                record = json.loads(line)
                backend, case, cache, i = record['slot']
                if (backend, case) != ('file', 'race') or not changes[entry['variant']](entry['round'], cache, i):
                    continue
                winner, loser = record['turns'][0]['attempts']
                winner.update(expected_revision=7, revision=8)
                loser.update(expected_revision=7)
                lines[index] = json.dumps(record)
            path.write_text('\n'.join(lines) + '\n')
            entry['sha256'] = matrix.checksum(path)
        (self.out / 'matrix.json').write_text(json.dumps(manifest))
        self.assertEqual(compare_runs(self.out)['eligible'], ['E'])

    def test_replay_checks_declared_limits(self):
        self.run_synthetic()
        manifest = json.loads((self.out / 'matrix.json').read_text())
        manifest['max_messages']['ordinary'] = 1002
        (self.out / 'matrix.json').write_text(json.dumps(manifest))
        with self.assertRaises(ValueError):
            compare_runs(self.out)

    def test_worst_store_rotation_and_replay(self):
        result = self.run_synthetic()
        self.assertEqual(result['source'], 'synthetic')
        self.assertEqual(result['winner'], 'A')
        self.assertEqual(result['variants']['A']['score_ns'], 101)
        self.assertEqual(result['variants']['A']['cells']['file/ten/warm']['elapsed_ns']['count'], 10)
        self.assertEqual(self.build.call_count, 62)
        manifest = json.loads((self.out / 'matrix.json').read_text())
        self.assertEqual([r['variant'] for r in manifest['schedule'][:12]],
                         ['A', 'B', 'C', 'D', 'E', 'base', 'B', 'C', 'D', 'E', 'A', 'base'])
        self.assertEqual(compare_runs(self.out), result)
        file = self.out / 'A/round-1.jsonl'
        lines = file.read_bytes().splitlines(keepends=True)
        file.write_bytes(b''.join(lines[1:]))
        self.assertNotIn('A', compare_runs(self.out)['eligible'])
        for invalid in [lines[1:], lines[::-1], [lines[0], *lines[:-1]]]:
            file.write_bytes(b''.join(invalid))
            manifest['schedule'][0]['sha256'] = hashlib.sha256(file.read_bytes()).hexdigest()
            (self.out / 'matrix.json').write_text(json.dumps(manifest))
            self.assertNotIn('A', compare_runs(self.out)['eligible'])

    def test_alternating_slow_backend_disagrees_with_pooled_p95(self):
        self.failures.update('CDE')
        original_slots, original_sample = matrix.slots, matrix.sample.side_effect

        def slots(v):
            for slot in original_slots(v):
                backend, name, cache, i = slot
                if name == 'ten' and cache == 'warm':
                    if i == 0:
                        for index in range(31):
                            yield backend, name, cache, index
                else:
                    yield slot

        def alternating(server, snapshot, cache):
            case, backend = snapshot
            if case != CASES['ten'] or cache != 'warm':
                return original_sample(server, snapshot, cache)
            key = (server.name, case, backend, cache)
            j = self.calls.get(key, 0)
            self.calls[key] = j + 1
            if server.name == 'B':
                return synthetic_sample(case, 200)
            slow = matrix.BACKENDS[(j // 31) % 2] == backend and j % 31 in (1, 2)
            return synthetic_sample(case, 300 if slow else 100)

        matrix.sample.side_effect = alternating
        with patch.object(matrix, 'slots', slots):
            result = self.run_synthetic()
            self.assertEqual(result, compare_runs(self.out))
        self.assertIsNone(result['winner'])
        self.assertEqual(result['verdict'], 'inconclusive')
        self.assertEqual(result['rounds'], 10)
        a = result['variants']['A']
        self.assertEqual(a['pooled_p95_ns'], 100)
        self.assertEqual(a['round_max_p95_ns'], [300] * 10)
        self.assertEqual(a['score_ns'], 300)
        self.assertEqual(a['range_ns'], [300, 300])
        self.assertEqual(result['eligible'], ['B', 'A'])

    def test_inconclusive_is_not_a_win(self):
        self.delay['B'] = [101, 102, 99, 100, 101] * 2
        result = self.run_synthetic()
        self.assertEqual(result['rounds'], 10)
        self.assertEqual(result['verdict'], 'inconclusive')
        self.assertIsNone(result['winner'])
        self.assertEqual(result['preferred'], 'B')
        self.assertEqual(self.build.call_count, 62)

    def test_retest_can_resolve_noise(self):
        self.delay['A'] = [90, 90, 90, 90, 130] + [70] * 5
        result = self.run_synthetic()
        self.assertEqual(result['rounds'], 10)
        self.assertEqual(result['winner'], 'A')

    def test_fast_failure_and_missing_correctness_cannot_win(self):
        self.failures.update('ABCD')
        del self.builds['E']['checks']
        result = self.run_synthetic()
        self.assertEqual(result['verdict'], 'no_eligible')
        self.assertFalse(result['eligible'])
        self.assertIsNone(result['winner'])
        self.assertNotIn('secret prompt', (self.out / 'A/round-1.jsonl').read_text())

    def test_exclusive(self):
        with matrix.exclusive(), self.assertRaises(BlockingIOError):
            self.run_synthetic()

    def test_repeatable_regression_excludes_fastest(self):
        original = matrix.sample.side_effect

        def slower(server, snapshot, cache):
            data = original(server, snapshot, cache)
            if server.name == 'A' and not snapshot[0].switches:
                data['metrics']['history_ns'] = data['turns'][0]['metrics']['history_ns'] = 50
            return data

        matrix.sample.side_effect = slower
        result = self.run_synthetic()
        self.assertEqual(result['winner'], 'B')
        self.assertNotIn('A', result['eligible'])
        self.assertEqual(result['a_ratio'], 101 / 121)
        self.assertEqual(result['ordinary_ratios']['sqlite/ordinary/warm/history_ns'], 1)

    def test_replay_rejects_changed_work_or_overlapping_rounds(self):
        self.run_synthetic()
        manifest = json.loads((self.out / 'matrix.json').read_text())
        path = self.out / 'A/round-1.jsonl'
        lines = path.read_text().splitlines()
        for mutate in [lambda r: r['rows'][0].update(id='replaced'),
                       lambda r: r['turns'][0].update(model_sha256='bad'),
                       lambda r: r['turns'][0].update(stream_sha256='bad'),
                       lambda r: r['turns'][0].update(rows_sha256='bad'),
                       lambda r: r['metrics'].update(elapsed_ns=1),
                       lambda r: r.update(gateway_exit=1)]:
            record = json.loads(lines[1])
            mutate(record)
            path.write_text('\n'.join([lines[0], json.dumps(record), *lines[2:]]) + '\n')
            manifest['schedule'][0]['sha256'] = matrix.checksum(path)
            (self.out / 'matrix.json').write_text(json.dumps(manifest))
            self.assertNotIn('A', compare_runs(self.out)['eligible'])
        manifest['schedule'][1]['start_ns'] = manifest['schedule'][0]['start_ns']
        (self.out / 'matrix.json').write_text(json.dumps(manifest))
        with self.assertRaises(ValueError):
            compare_runs(self.out)

    def test_standalone_is_not_a_comparison(self):
        result = matrix.run_matrix({'A': self.builds['A']}, self.out, ['synthetic'], synthetic=True)
        self.assertEqual(result['verdict'], 'standalone')
        self.assertFalse(result['eligible'])
        self.assertIsNone(result['winner'])
