import json
import unittest

if __package__:
    from . import first_ai_startup as startup
else:
    import first_ai_startup as startup


class PanelStartupTests(unittest.TestCase):
    def samples(self):
        return [dict(variant=variant, mode='warm', browser='Edge', url=variant,
                     first_contentful_paint_ms=100, composer_ready_ms=200)
                for _ in range(20) for variant in startup.VARIANTS]

    def test_gateway_requires_successful_framed_hello(self):
        data = json.dumps({'id': 1, 'result': {'limits': {}}}).encode()
        frame = len(data).to_bytes(4, 'big') + data
        self.assertTrue(startup.hello_response(frame))
        self.assertFalse(startup.hello_response(frame[:-1]))
        self.assertFalse(startup.hello_response(frame.replace(b'limits', b'errors')))

    def test_first_ai_startup_detects_regression(self):
        rows = self.samples()
        self.assertEqual(startup.summarize(rows, 'warm', 20)['failures'], [])
        rows[-1]['composer_ready_ms'] = rows[-3]['composer_ready_ms'] = 250
        report = startup.summarize(rows, 'warm', 20)
        self.assertEqual(report['failures'], ['composer_ready_ms:p95'])
        self.assertEqual(report['metrics']['composer_ready_ms']['candidate']['outliers'], [250, 250])
        for row in rows[1::2]:
            row['first_contentful_paint_ms'] = 111
        self.assertIn('first_contentful_paint_ms:median', startup.summarize(rows, 'warm', 20)['failures'])

    def test_reject_partial_or_mixed_samples(self):
        rows = self.samples()
        with self.assertRaises(ValueError):
            startup.summarize(rows[:-1], 'warm', 20)
        rows[0]['mode'] = 'cold'
        with self.assertRaises(ValueError):
            startup.summarize(rows, 'warm', 20)
