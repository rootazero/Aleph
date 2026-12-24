import csv
import gzip
import json
from pathlib import Path
import unittest

from sidebar_reverse_linux import diagnose, outcome, screen_point, summarize, verify_observation


class ReverseTests(unittest.TestCase):
    def test_replay_release_and_diagnostic_observations(self):
        folder = Path(__file__).resolve().parents[2] / 'docs/superpowers/runs/assets/2026-12-24-desktop-mac/linux'
        count = 0
        for path in folder.glob('*.trials.jsonl.gz'):
            with gzip.open(path, 'rt', encoding='utf-8') as trials:
                for line in trials:
                    verify_observation(json.loads(line))
                    count += 1
        self.assertEqual(count, 198)

    def test_after_click_frames_must_match_the_recorded_return(self):
        trial = dict(opened=[215], closed=[7], frames=[[1, 2, 140], [4, 5, 80], [6, 7, 215]],
                     threshold=.16, edge=True, sample=[1, 2, 140, 4, 28, 28], click=dict(x=142),
                     end=215, finish=7, minimum=80, observed='reversed')
        verify_observation(trial)
        trial['frames'][1][2] = 7
        with self.assertRaisesRegex(ValueError, 'minimum'):
            verify_observation(trial)
        trial['minimum'] = 7
        with self.assertRaisesRegex(ValueError, 'observed'):
            verify_observation(trial)

    def test_scaled_origin(self):
        self.assertEqual(screen_point(dict(x=40, y=50, scale=2), 215, 20), (470, 90))

    def test_client_border_moves_edge_two_pixels_inside(self):
        window = dict(x=40, y=40, scale=2, origin=(-1, -1))
        self.assertEqual(screen_point(window, 92 + 2, 19), (232, 82))
        window['origin'] = (0, 0)
        self.assertEqual(screen_point(window, 92 + 2, 19), (228, 78))

    def test_dispatch_and_draw_frames_override_sparse_observations(self):
        trial = dict(click=dict(x=88, y=18, down=10), finish=100, end=215, closed=[7], opened=[215])
        events = ['10 ButtonPress 88 18 Some("4")', '11 bounds 4 86 4 28 28 Show sidebar',
                  '12 target Some("4")', '13 ButtonRelease 88 18 Some("4")',
                  '14 bounds 4 86 4 28 28 Show sidebar', '15 onPress 4',
                  '16 frame 4 7 4 28 28 Hide sidebar', '40 frame 4 215 4 28 28 Hide sidebar']
        def verdict(rows):
            return diagnose(trial, [row.split() for row in rows])
        self.assertEqual(verdict(events), 'returned-late')
        self.assertEqual(verdict(events[:6] + ['16 frame 4 12 4 28 28 Hide sidebar'] + events[7:]), 'reversed')
        self.assertEqual(verdict(events[:5]), 'unknown')
        trial['end'] = 7
        self.assertEqual(verdict(events[:5]), 'hit-no-press')
        self.assertEqual(verdict(events[:2] + ['12 target None'] + events[3:5]), 'miss')
        self.assertEqual(verdict(events[:2]), 'unknown')

    def test_two_gtk_dispatches_and_client_border(self):
        trial = dict(start=dict(down=1, x=229, y=19), click=dict(down=20, x=89, y=19),
                     opened=[215, 5], closed=[7, 5], finish=80, end=215)
        rows = '''1 ButtonPress 228 18 Some("11")
2 bounds 16 216 6 28 28 隐藏侧栏
3 target None
4 ButtonPress 228 18 Some("18")
5 bounds 16 216 6 28 28 隐藏侧栏
6 target Some("16")
8 onPress 16
21 ButtonPress 88 18 Some("11")
22 bounds 16 88 6 28 28 显示侧栏
23 target None
24 ButtonPress 88 18 Some("16")
25 bounds 16 88 6 28 28 显示侧栏
26 target Some("16")
27 ButtonRelease 88 18 Some("11")
28 bounds 16 88 6 28 28 显示侧栏
29 ButtonRelease 88 18 Some("16")
30 bounds 16 88 6 28 28 显示侧栏
31 onPress 16
32 frame 16 10 6 28 28 隐藏侧栏
60 frame 16 216 6 28 28 隐藏侧栏'''.splitlines()
        events = [line.split() for line in rows]
        self.assertEqual(diagnose(trial, events), 'returned-late')
        trial.update(threshold=.56, edge=True, observed='reversed')
        stream = [['0', 'target', 'None'], *events, ['81', 'ButtonPress', '88', '18']]
        self.assertEqual(list(summarize([trial], stream))[0]['diagnosis'], 'returned-late')
        with self.assertRaises(ValueError):
            list(summarize([trial], stream[::-1]))
        trial['click']['x'] += 1
        self.assertEqual(diagnose(trial, events), 'unknown')

    def test_replay_all_native_trials(self):
        root = Path(__file__).resolve().parents[2] / 'docs/superpowers/runs/assets/2026-12-23-desktop-p16/linux'
        with (root / 'trials.csv').open(encoding='utf-8') as source:
            expected = {(row['run'], int(row['n'])): row['diagnostic'] for row in csv.DictReader(source)}
        self.assertEqual(len(expected), 408)
        for path in root.glob('*.jsonl.gz'):
            run = path.name.split('.')[0]
            with gzip.open(path, 'rt', encoding='utf-8') as source:
                trials = list(map(json.loads, source))
            trace = root / f'{run}.trace.gz'
            events = []
            if trace.exists():
                with gzip.open(trace, 'rt', encoding='utf-8') as source:
                    events = [line.split()[1:] for line in source]
            for n, row in enumerate(summarize(trials, events), 1):
                self.assertEqual(row['diagnosis'], expected.pop((run, n)), (run, n))
        self.assertFalse(expected)

    def test_prior_dark_trials(self):
        for minimum in (7, 9, 12, 78):
            self.assertEqual(outcome(215, 7, [86, minimum, 215]),
                             'returned-late' if minimum <= 9 else 'reversed')

    def test_nonreturn_does_not_prove_miss(self):
        self.assertEqual(outcome(215, 7, [87, 7]), 'not-returned')
        self.assertEqual(outcome(215, 7, [84, 212]), 'not-returned')
        self.assertEqual(outcome(215, 7, [84, 213]), 'reversed')

    def test_uncaptured_interval_is_not_a_pass(self):
        self.assertEqual(outcome(215, 7, []), 'no-trigger')
