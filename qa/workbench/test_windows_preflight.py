import json
import unittest
from contextlib import redirect_stdout
from io import StringIO
from unittest.mock import patch

import windows_preflight as probe


DESKTOP = dict(session=1, active=True, visible=True, default=True, input=True)
GPU = dict(name='Intel Iris Xe', vendor=0x8086, device=0x9a49, flags=0)


class WindowsPreflightTest(unittest.TestCase):
    def test_requires_current_interactive_desktop(self):
        self.assertTrue(probe.interactive(DESKTOP))
        for key in DESKTOP:
            with self.subTest(key=key):
                self.assertFalse(probe.interactive({**DESKTOP, key: 0}))
        self.assertFalse(probe.interactive({**DESKTOP, 'session': 0xffffffff}))

    def test_dxgi_software_remote_and_unknown(self):
        self.assertTrue(probe.hardware(GPU))
        for change in [dict(name='Microsoft Basic Display Adapter'),
                       dict(vendor=5140, device=140), dict(name='SwiftShader'),
                       dict(flags=1), dict(flags=2), dict(flags=4), dict(flags=None),
                       dict(vendor=0), dict(vendor=None), dict(device=0), dict(name='')]:
            with self.subTest(change=change):
                self.assertFalse(probe.hardware({**GPU, **change}))

    def run_probe(self, desktop=DESKTOP, adapters=None, chrome=None):
        output = StringIO()
        with patch.object(probe.sys, 'platform', 'win32'), \
                patch.object(probe, 'desktop_info', side_effect=[desktop]), \
                patch.object(probe, 'dxgi_adapters', side_effect=[adapters]), \
                patch.object(probe, 'chrome_info', side_effect=[chrome]), redirect_stdout(output):
            code = probe.main(['--chrome', 'C:\\test\\chrome.exe'] if chrome else [])
        report = json.loads(output.getvalue())
        self.assertFalse(report['performance_verified'])
        self.assertEqual(code == 0, report['ready'])
        return code, report

    def test_headless_status_cannot_decide_readiness(self):
        software = dict(renderer='SwiftShader', gpu_compositing='disabled_software')
        code, report = self.run_probe(adapters=[{**GPU, 'flags': 2}, GPU], chrome=software)
        self.assertEqual(code, 0)
        self.assertEqual(report['headless_diagnostic'], software)
        for desktop, adapters in [(DESKTOP, []), (DESKTOP, [{**GPU, 'flags': 2}]),
                                  ({**DESKTOP, 'session': 0}, [GPU])]:
            code, _ = self.run_probe(desktop, adapters, dict(gpu_compositing='enabled'))
            self.assertNotEqual(code, 0)

    def test_probe_errors_are_independent_and_redacted(self):
        code, report = self.run_probe(ImportError('private'), OSError('private'), ImportError('private'))
        self.assertNotEqual(code, 0)
        self.assertNotIn('private', str(report))
        self.assertEqual(report['errors'], {'desktop': 'ImportError', 'dxgi': 'OSError',
                                            'headless_diagnostic': 'ImportError'})

    def test_optional_missing_dependency_is_diagnostic_only(self):
        code, report = self.run_probe(adapters=[GPU], chrome=ModuleNotFoundError())
        self.assertEqual(code, 0)
        self.assertEqual(report['errors'], {'headless_diagnostic': 'ModuleNotFoundError'})

    def test_unsupported_platform_is_blocked_without_probing(self):
        output = StringIO()
        with patch.object(probe.sys, 'platform', 'darwin'), redirect_stdout(output):
            self.assertEqual(probe.main([]), 1)
        self.assertEqual(json.loads(output.getvalue())['errors'], {'platform': 'Windows required'})

    def test_remote_chrome_paths_rejected_before_access(self):
        for path in [r'\\server\share\chrome.exe', 'https://example.org/chrome.exe', 'chrome.exe']:
            with self.assertRaises(ValueError):
                probe.chrome_info(path)
