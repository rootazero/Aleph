import unittest
from copy import deepcopy

from glass_picker_trace import assess_click, summarize_matrix


def sample():
    target = ['qa', 'alt']
    layout = {'trigger': [470, 691, 60, 32], 'row': [479, 590, 302, 28],
              'close': [693, 650, 88, 28]}
    events = []
    for stage, ns in [('open', 1), ('request', 2), ('success', 20), ('layout', 21),
                      ('receive', 29), ('down', 30), ('release', 38), ('pick', 40), ('close', 41)]:
        event = dict(run='r1', open=1, request=1, action=2, stage=stage, node=52,
                     clock='monotonic_ns', time=ns * 1_000_000, seq=len(events))
        if stage in ('open', 'pick', 'close'):
            event['request'] = 0
        if stage in ('layout', 'down'):
            event.update(rects=deepcopy(layout), visible=True, enabled=True, model=target, window=1)
        if stage == 'pick':
            event['model'] = target
        events.append(event)
    return dict(run='r1', pid=101, build='joint', scene='direct', trial=1, delay_ms=25,
                start_ns=0, inject_ns=25_000_000, end_ns=39_000_000, expected=target,
                observed=target, reopened=target, still_open=False, action=2, window=1,
                open=1, request=1, confirmed=layout, events=events, dropped=0,
                catalog=dict(state='choices', observed='choices', fixture=True))


def stage(row, name):
    return next(e for e in row['events'] if e['stage'] == name)


class ClickTrace(unittest.TestCase):
    def test_matrix_completeness(self):
        full = []
        for scene in ('direct', 'typed', 'hot'):
            for delay in (25, 50, 100, 250, 450, 600):
                for trial in range(1, 4):
                    for build in ('baseline', 'joint'):
                        n = len(full)
                        row = dict(sample(), run=f'r{n}', pid=101+n, scene=scene,
                                   delay_ms=delay, trial=trial, build=build,
                                   hashes=dict(server='a'*64, shell=('b' if build=='baseline' else 'c')*64,
                                               bundle=('d' if build=='baseline' else 'e')*64),
                                   events=[], inject_ns=delay*10**6+n, end_ns=(delay+2)*10**6)
                        full.append(row)
        full[0].update(observed=['qa', 'wrong'], reopened=['qa', 'wrong'])
        result = summarize_matrix(full)
        self.assertTrue(result['complete'])
        self.assertEqual(len(result['pairs']), 54)
        self.assertEqual(result['groups']['baseline/direct/25']['outcomes']['wrong_model'], 1)
        self.assertAlmostEqual(result['groups']['baseline/direct/25']['injection_ms']['p95'], 25.0000038)
        self.assertEqual(result['pairs'][0]['delta_ns'], 1)
        for changes in (dict(pid=0), dict(run=''), dict(pid=102), dict(run='r1'), dict(inject_ns=26_000_000),
                        dict(hashes=full[1]['hashes']), dict(trial=2)):
            rows = [dict(full[0], **changes), *full[1:]]
            self.assertFalse(summarize_matrix(rows)['complete'], changes)
        for rows in (full[1:], full+[full[0]], []):
            self.assertFalse(summarize_matrix(rows)['complete'])
        more = [dict(full[i], trial=4, pid=401+i, run=f'extra{i}') for i in range(2)]
        fixed = summarize_matrix([dict(full[0], inject_ns=26_000_000), *full[1:], *more])
        self.assertTrue(fixed['complete'])
        self.assertEqual(len(fixed['rejected']), 2)
        self.assertEqual(len(summarize_matrix(full+more)['extra']), 2)
        dropped = [full[0], dict(full[1], dropped=1), *full[2:]]
        self.assertFalse(summarize_matrix(dropped)['complete'])
        replaced = summarize_matrix(dropped + more)
        self.assertTrue(replaced['complete'])
        self.assertEqual(replaced['rejected'], [dict(run=f'r{i}', reason='dropped') for i in (0, 1)])
        self.assertEqual(replaced['pairs'][2]['trial'], 4)

    def test_click_result_and_attribution(self):
        self.assertEqual(assess_click(sample())['attribution'], 'matched')
        queued = sample()
        stage(queued, 'success')['time'] = 26_000_000
        stage(queued, 'layout')['time'] = 27_000_000
        self.assertEqual(assess_click(queued)['attribution'], 'queued')
        retargeted = sample()
        stage(retargeted, 'down')['model'] = None
        self.assertEqual(assess_click(retargeted)['attribution'], 'retargeted')
        closed = dict(sample(), observed=None, reopened=None, events=[], build='baseline')
        self.assertEqual(assess_click(closed)['outcome'], 'closed_without_target')
        self.assertEqual(assess_click(dict(closed, still_open=True))['outcome'], 'open')
        wrong = dict(sample(), observed=['other', 'alt'], reopened=['other', 'alt'])
        self.assertEqual(assess_click(wrong)['outcome'], 'wrong_model')
        cleanup = sample()
        stage(cleanup, 'down')['action'] = 3
        self.assertEqual(assess_click(cleanup)['attribution'], 'unknown')
        self.assertFalse(assess_click(dict(sample(), inject_ns=26_000_000))['on_time'])
        self.assertTrue(assess_click(dict(sample(), inject_ns=25_999_999))['on_time'])

    def test_retargeting_after_press_before_catalog(self):
        for old_node, old_model in [(17, None), (None, None), (23, ['other', 'alt']),
                                    (31, ['qa', 'alt'])]:
            with self.subTest(node=old_node):
                row = sample()
                stage(row, 'success')['time'] = 32_000_000
                stage(row, 'layout')['time'] = 34_000_000
                down = stage(row, 'down')
                down.update(node=old_node, model=old_model, blank=old_node is None)
                down.pop('rects')
                row['events'].sort(key=lambda e: e['time'])
                for i, event in enumerate(row['events']):
                    event['seq'] = i
                self.assertEqual(assess_click(row)['attribution'], 'retargeted')
                stage(row, 'release')['action'] = 3
                self.assertEqual(assess_click(row)['attribution'], 'unknown')

    def test_same_node_new_incarnation_during_press(self):
        row = sample()
        stage(row, 'down')['generation'] = 1
        for name in ('release', 'pick'):
            stage(row, name)['generation'] = 2
        self.assertEqual(assess_click(row)['attribution'], 'retargeted')
        stage(row, 'release')['generation'] = 1
        self.assertEqual(assess_click(row)['attribution'], 'unknown')

    def test_panel_receipt_is_an_upper_bound(self):
        row = sample()
        event = stage(row, 'success')
        event.update(clock='panel_ms', time=20, received_ns=26_000_000)
        for i, name in enumerate(('open', 'request', 'pick', 'close')):
            item = stage(row, name)
            item.update(clock='panel_ms', time=[1, 2, 35, 36][i], received_ns=item['time'])
        stage(row, 'layout')['time'] = 27_000_000
        self.assertEqual(assess_click(row)['attribution'], 'unknown')
        event['received_ns'] = 24_000_000
        self.assertEqual(assess_click(row)['attribution'], 'matched')
        stage(row, 'pick')['time'] = 0.5
        with self.assertRaises(ValueError):
            assess_click(row)

    def test_reopen_discards_same_model_from_other_provider(self):
        row = sample()
        row['open'] = 2
        for event in row['events']:
            event['open'] = 2
        leading = [dict(stage(row, 'open'), stage=name, open=1, request=request, time=0)
                   for name, request in [('open', 0), ('request', 1), ('failure', 1),
                                         ('request', 2), ('close', 0)]]
        late = dict(stage(row, 'success'), open=1, request=2, stage='discard', time=10_000_000,
                    model=['other', 'alt'])
        row['events'][2:2] = [late]
        row['events'][:0] = leading
        for i, event in enumerate(row['events']):
            event['seq'] = i
        self.assertEqual(assess_click(row)['attribution'], 'matched')
        stage(row, 'pick')['model'] = late['model']
        self.assertEqual(assess_click(row)['attribution'], 'unknown')
        stage(row, 'pick')['model'] = row['expected']
        late.update(open=2, request=1)
        stage(row, 'success').update(open=1, request=2)
        with self.assertRaises(ValueError):
            assess_click(row)

    def test_geometry_and_generation(self):
        for key in ('trigger', 'row', 'close'):
            for phase in ('layout', 'down'):
                row = sample()
                stage(row, phase)['rects'][key][0] += 1
                result = assess_click(row)
                self.assertEqual(result['attribution'], 'unknown')
                self.assertIn(key, result['reasons'])
        for key, value in [('node', 42), ('window', 2), ('visible', False), ('open', 2),
                           ('clock', 'js_ms'), ('request', 2)]:
            row = sample()
            stage(row, 'down')[key] = value
            self.assertEqual(assess_click(row)['attribution'], 'unknown', key)
        self.assertEqual(assess_click(dict(sample(), dropped=1))['attribution'], 'unknown')
        for name, key, value in [('success', 'request', 2), ('release', 'time', 10),
                                 ('pick', 'open', 2), ('open', 'time', -1)]:
            row = sample()
            stage(row, name)[key] = value
            with self.assertRaises(ValueError):
                assess_click(row)
        with self.assertRaises(ValueError):
            assess_click(dict(sample(), catalog=dict(state='choices', observed='empty', fixture=True)))

    def test_unrelated_or_reordered_input(self):
        for name, key, value, reason in [
            ('down', 'node', None, 'node'), ('layout', 'visible', False, 'visibility'),
            ('release', 'action', 3, 'release'), ('down', 'window', 99, 'window'),
            ('receive', 'request', 3, 'generation'), ('down', 'seq', 22, 'sequence'),
            ('down', 'clock', 'panel', 'clock'), ('down', 'enabled', False, 'disabled'),
        ]:
            with self.subTest(name=name, key=key):
                row = sample()
                stage(row, name)[key] = value
                result = assess_click(row)
                self.assertEqual(result['attribution'], 'unknown')
                self.assertIn(reason, result['reasons'])
        for name, index in [('layout', 5), ('pick', 6)]:
            row = sample()
            events = row['events']
            event = events.pop(events.index(stage(row, name)))
            events.insert(index, event)
            event['time'] = events[index - 1]['time']
            for seq, item in enumerate(events):
                item['seq'] = seq
            self.assertEqual(assess_click(row)['attribution'], 'unknown', name)
        missing = sample()
        missing['events'].remove(stage(missing, 'request'))
        self.assertEqual(assess_click(missing)['attribution'], 'unknown')
        stale = sample()
        stage(stale, 'pick')['time'] = 39_000_000
        stage(stale, 'release')['time'] = 40_000_000
        with self.assertRaises(ValueError):
            assess_click(stale)

    def test_unconfirmed_and_inconsistent_evidence(self):
        for missing in ('down', 'receive', 'release', 'layout', 'pick', 'close'):
            row = sample()
            row['events'].remove(stage(row, missing))
            result = assess_click(row)
            self.assertEqual((result['outcome'], result['attribution']), ('selected', 'unknown'))
        self.assertEqual(assess_click(dict(sample(), reopened=None))['outcome'], 'not_retained')
        for change in [dict(inject_ns=-1), dict(end_ns=0), dict(expected=None), dict(still_open=1)]:
            with self.assertRaises(ValueError):
                assess_click(dict(sample(), **change))
