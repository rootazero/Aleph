import copy
import unittest

import factorial as f


class FactorialTests(unittest.TestCase):
    def test_only_number_and_stamp_change(self):
        receipt = dict(plan_stamp=dict(instance_id='i', revision='1'),
                       snapshot=dict(items=[dict(text='中', number=1), dict(text='中', number=2)]),
                       nested=dict(number=5, plan_stamp=6))
        grid = f.variants(receipt)
        self.assertEqual(grid['D11'], receipt)
        self.assertEqual(grid['D00'], dict(snapshot=dict(items=[dict(text='中')]*2), nested=receipt['nested']))
        for cell, name, value in [('D10', 'number', None), ('D01', 'text', 'bad'), ('D11', 'number', True)]:
            bad = copy.deepcopy(grid)
            bad[cell]['snapshot']['items'][0][name] = value
            with self.assertRaises(ValueError):
                f.validate(receipt, bad)
        with self.assertRaises(ValueError):
            f.variants(grid['D01'])

    def test_quartet_interaction(self):
        self.assertEqual(f.effects(dict(D00=10, D10=14, D01=11, D11=18)),
                         dict(number_without=4, number_with=7, stamp_without=1,
                              stamp_with=4, joint=8, interaction=3))
        with self.assertRaises(ValueError):
            f.effects(dict(D00=1, D01=2, D11=3))

    def test_contrast_controls(self):
        pairs = f.contrasts(4000)
        self.assertEqual(len(pairs), 12)
        self.assertEqual(f.shape(pairs['json_fields'][0])['bytes'], f.shape(pairs['json_fields'][1])['bytes'])
        self.assertEqual(f.shape(pairs['lines'][0])['body_bytes'], f.shape(pairs['lines'][1])['body_bytes'])
        broken = dict(pairs, lines=['a', 'b'])
        with self.assertRaises(ValueError):
            f.check_contrasts(broken)

    def test_paired_resampling(self):
        values = [dict(D00=i, D10=i+3, D01=i-1, D11=i+5) for i in range(20)]
        self.assertEqual(f.summarize(values)['interaction'], [3, 3, 3])
        with self.assertRaises(ValueError):
            f.summarize(values[:-1])

    def test_wrong_seed_with_matching_row_count(self):
        import tempfile
        with tempfile.TemporaryDirectory() as directory:
            path = f.Path(directory)/'index.db'
            db = f.sqlite3.connect(path)
            for table in ('chunks', 'chunks_tri'):
                db.execute(f'create table {table}_content(c0, c1, c2, c3, c4)')
                db.execute(f'insert into {table}_content values (?,?,?,?,?)',
                           ('a', 'a', 'scratchpad:00000000', 0, 's'))
            db.commit()
            db.close()
            good = dict(session='s', call='abcdefgh', seed=1, text='a', replace=False)
            self.assertEqual(f.inspect_seed(path, good), f.digest(path.read_bytes()))
            from unittest.mock import patch
            import contextlib
            for change in [dict(replace=True), dict(session='else'), dict(text='b'), dict(seed=0)]:
                with contextlib.closing(f.sqlite3.connect(path)) as opened:
                    with patch.object(f.sqlite3, 'connect', return_value=opened), self.assertRaises(ValueError):
                        f.inspect_seed(path, good | change)
                    with self.assertRaises(f.sqlite3.ProgrammingError):
                        opened.execute('select 1')

    def test_evidence_survives_store_cleanup(self):
        import tempfile
        with tempfile.TemporaryDirectory() as directory:
            root = f.Path(directory)
            fake = root/'failed'
            fake.write_text('#!/bin/sh\necho failed >&2\nrmdir "$PLAN_REPLAY_OUT"\nexit 7\n')
            fake.chmod(0o700)
            sample = root/'pilot'
            with self.assertRaisesRegex(ValueError, 'failed'):
                f.invoke(fake, sample, {'receipt': 'test'})
            self.assertFalse((sample/'store').exists())
            self.assertEqual(f.json.loads((sample/'usage.json').read_bytes())['exit'], 7)
            self.assertEqual((sample/'test.log').read_text(), 'failed\n')
            self.assertEqual(f.json.loads((sample/'request.json').read_bytes()), {'receipt': 'test'})

    def test_wrong_pair_identity(self):
        items = f.schedule('empty', '1')
        rows = [dict(seq=i, item=item, process=dict(pid=i+1), request=item['cell'],
                     shape=dict(body=item['cell'], chunks=1, tokens=[1,2], gate_hash=item['cell'],
                                saved=True, sqlite='test')) for i, item in enumerate(items)]
        f.validate_rows(rows, items)
        for patch in [dict(request='wrong'), dict(process=dict(pid=1)), dict(seq=0), dict(error='bad'),
                      dict(shape=rows[0]['shape'] | dict(tokens=[5,7]))]:
            with self.assertRaises(ValueError):
                f.validate_rows([*rows[:-1], rows[-1] | patch], items)

    def test_unlogged_window_is_independent_of_vocab_audit(self):
        seeds = {name: (None, 'seed', 0) for name, _ in f.STATES.values()}
        grid = f.grid(seeds, {})
        for state in f.STATES:
            pairs = [r for r in grid if r['state'] == state]
            self.assertEqual(len(pairs), 160)
            self.assertEqual([r['cell'] for r in pairs[::2]], [r['cell'] for r in f.schedule(state, 'seed')])
            self.assertTrue(all(not f.measured_request(r)['audit'] for r in pairs))
        summary = dict(window_ns=10, window_calls=100, window_bytes=500, audited=False)
        self.assertEqual(f.window(summary, {}, False)['window_ns'], 10)
        for patch in [dict(window_ns=0), dict(window_bytes=-1), dict(audited=True)]:
            with self.assertRaises(ValueError):
                f.window(summary | patch, {}, False)
        with self.assertRaises(ValueError):
            f.window(summary, {'through': 9}, True)

    def test_process_comparison_balanced(self):
        pairs = f.logging_pairs('db')
        self.assertEqual(len(pairs), 160)
        for i in range(0, len(pairs), 2):
            a, b = pairs[i:i+2]
            self.assertEqual(a, b | {'trace': not b['trace']})
        for name in f.CELLS:
            self.assertEqual(sum(p['trace'] for p in pairs[::2] if p['cell'] == name), 10)

    def test_cannot_drop_a_conditional_stage(self):
        import tempfile
        with tempfile.TemporaryDirectory() as directory:
            path = f.Path(directory)/'trace.txt'
            valid = ('flatten 3 6 1 2 0\ningress_tokens 6 7 1 2 0\n'
                     'clean 2 8 1 2 0\nthrough 1 9 1 2 0\n')
            path.write_text(valid)
            f.stages(path, False, 0, False, False, True)
            for bad in [valid.replace('ingress_tokens', 'unknown'), valid+'hint 15 16 1 2 0\n']:
                path.write_text(bad)
                with self.assertRaises(ValueError):
                    f.stages(path, False, 0, False, False, True)

    def test_missing_stage_and_span_union(self):
        import tempfile
        with tempfile.TemporaryDirectory() as directory:
            path = f.Path(directory)/'trace.txt'
            path.write_text('flatten 3 6 1 2 0\ningress_tokens 6 7 1 2 0\nclean 2 8 1 2 0\nthrough 1 9 1 2 0\n')
            metrics, _ = f.stages(path, False, 0, False, False, True)
            self.assertEqual(metrics['through_exclusive'], 2)
            self.assertEqual(metrics['clean_exclusive'], 2)
            with self.assertRaises(ValueError):
                f.stages(path, True, 1, False, False, True)
            path.write_text('flatten 3 6 1 2 0\ningress_tokens 6 7 1 2 0\nclean 2 8 1 2 0\nthrough 10 19 1 2 0\n')
            with self.assertRaises(ValueError):
                f.stages(path, False, 0, False, False, True)

    def test_order_and_state_balance(self):
        grid = f.schedule('empty', 'db')
        self.assertEqual(len(grid), 80)
        f.check_grid(grid, 'empty', 'db')
        for bad in (grid[:-4], grid+grid[:1], grid[4:]+grid[:4],
                    [grid[0] | {'db': 'other'}]+grid[1:], [grid[1], grid[0]]+grid[2:]):
            with self.assertRaises(ValueError):
                f.check_grid(bad, 'empty', 'db')
