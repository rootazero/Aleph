import copy
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from mounts import compare_mount, prove, SERVICE


class AssemblyTests(unittest.TestCase):
    def setUp(self):
        self.fixture = dict(sources=['search'], bindings=['tree/1'], rows=['a', 'b'],
                            audience=['Operator'], status='ready', vector=[1, 1],
                            cursor=0, events=['issue', 'expire'], withdrawals=1)
        self.actual = copy.deepcopy(self.fixture)

    def test_historical_fixture_sources_reject_a_channel_mount(self):
        from mounts import checked_absence, FIXTURE_FILES
        checkout = Path(__file__).resolve().parents[2]
        for fixture, path in FIXTURE_FILES.items():
            text = (checkout/path).read_text()
            self.assertFalse(checked_absence(fixture, text))
            with self.assertRaisesRegex(ValueError, 'reassess'):
                checked_absence(fixture, text + '\nhost.mount_channels(registry).await?;')
            with self.assertRaises(ValueError):
                checked_absence(fixture, '')

    def test_filter_cannot_establish_identity(self):
        self.assertEqual(compare_mount(self.fixture, self.actual), [])
        self.actual['sources'].append(SERVICE)
        self.assertEqual(compare_mount(self.fixture, self.actual), ['sources'])

    def test_order_lifetime_and_missing_evidence(self):
        self.actual['rows'].reverse()
        self.actual['withdrawals'] += 1
        del self.actual['events']
        self.assertEqual(compare_mount(self.fixture, self.actual), ['events', 'rows', 'withdrawals'])

    def test_one_mismatch_vetoes(self):
        for field, value in dict(bindings=['tree/2'], rows=['a','a'], status='disabled',
                                 audience=['Member'], cursor=False, vector=[1,0]).items():
            self.assertEqual(compare_mount(self.fixture, dict(self.actual, **{field:value})), [field])

    @patch('mounts.source_binding', return_value=False)
    def test_negative_controls_never_admit(self, source):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / 'execution'
            for toggle in '01':
                d = root.parent / 'baseline' / ('sm1-' + toggle)
                d.mkdir(parents=True)
                (d / 'identity.json').write_text(json.dumps(dict(diagnostics=toggle, binary='a'*64)))
                row = dict(descriptor=dict(id=SERVICE))
                (d / '0.json').write_text(json.dumps(dict(result=dict(cursor=9, capabilities=[row]))))
            self.assertFalse(prove(root, 'default'))
            source.assert_called_once_with(root, 'default')
            evidence = json.loads((root / 'mounts/default/proof.json').read_text())
            self.assertEqual(len(evidence['counterexamples']), 2)
            (d / '0.json').write_text('{}')
            with self.assertRaises((KeyError, ValueError)):
                prove(root, 'extra')
