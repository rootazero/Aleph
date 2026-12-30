import json
import unittest
from contextlib import redirect_stdout
from io import StringIO
from unittest.mock import MagicMock, call, patch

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


class DesktopQueryTest(unittest.TestCase):
    def setUp(self):
        self.wts = MagicMock(WTS_CURRENT_SERVER_HANDLE=0, WTSConnectState=8, WTSActive=0)
        self.wts.WTSQuerySessionInformation.return_value = 0
        self.enterContext(patch.dict(probe.sys.modules, win32ts=self.wts))
        dll = self.enterContext(patch.object(probe.C, 'windll', create=True))
        self.enterContext(patch.object(probe.C, 'WinError', OSError, create=True))
        self.session = self.receives_input = 1

        def session_id(pid, out):
            out._obj.value = self.session
            return True

        def query(handle, index, out, size, needed):
            if (handle.value, index) == (10, 1):
                out._obj[2] = 1
            elif (handle.value, index) == (20, 2):
                out._obj.value = 'Default'
            elif (handle.value, index) == (20, 6):
                out._obj.value = self.receives_input
            else:
                self.fail('Unexpected user object query')
            return True

        dll.kernel32.ProcessIdToSessionId.side_effect = session_id
        self.user = dll.user32
        self.user.GetProcessWindowStation.return_value = 10
        self.user.GetThreadDesktop.return_value = 20
        self.user.GetUserObjectInformationW.side_effect = query

    def test_active_locked_and_disconnected(self):
        self.assertEqual(probe.desktop_info(), DESKTOP)
        self.wts.WTSQuerySessionInformation.assert_called_once_with(0, 1, 8)
        self.receives_input = 0
        self.assertEqual(probe.desktop_info(), {**DESKTOP, 'input': False})
        self.receives_input = 1
        self.wts.WTSQuerySessionInformation.return_value = 4
        self.assertEqual(probe.desktop_info(), {**DESKTOP, 'active': False})

    def test_query_failures_propagate(self):
        self.user.GetUserObjectInformationW.side_effect = [False]
        with self.assertRaises(OSError):
            probe.desktop_info()
        self.wts.WTSQuerySessionInformation.side_effect = OSError
        with self.assertRaises(OSError):
            probe.desktop_info()

    def test_session_zero_stops_before_queries(self):
        self.session = 0
        self.assertEqual(probe.desktop_info(), {'session': 0})
        self.wts.WTSQuerySessionInformation.assert_not_called()
        self.user.GetProcessWindowStation.assert_not_called()


class ChromePathTest(unittest.TestCase):
    path = r'C:\test\chrome.exe'

    def setUp(self):
        self.is_file = self.enterContext(patch('pathlib.Path.is_file', return_value=True))
        dll = self.enterContext(patch.object(probe.C, 'windll', create=True))
        self.drive = dll.kernel32.GetDriveTypeW
        self.drive.return_value = 3
        self.attrs = dll.kernel32.GetFileAttributesW
        self.attrs.side_effect = [16, 16, 32]
        self.fields = {'Translation': ((1033, 1200),), 'ProductName': 'Google Chrome for Testing',
                       'OriginalFilename': 'chrome.exe', 'CompanyName': 'Google LLC',
                       'ProductVersion': '145.0.7632.6'}
        api, sync = MagicMock(), MagicMock()
        self.enterContext(patch.dict(probe.sys.modules, {'win32api': api, 'playwright.sync_api': sync}))
        self.version = api.GetFileVersionInfo
        self.version.side_effect = lambda path, key: self.fields[key.split('\\')[-1]]
        self.launch = sync.sync_playwright.return_value.__enter__.return_value.chromium.launch

    def test_local_testing_chrome(self):
        probe.chrome_info(self.path)
        self.assertEqual(self.attrs.call_args_list, [call('C:\\'), call(r'C:\test'), call(self.path)])
        self.version.assert_any_call(self.path, r'\StringFileInfo\040904b0\ProductName')
        self.assertTrue(self.launch.call_args.kwargs['headless'])
        self.assertEqual(self.launch.call_args.kwargs['executable_path'], self.path)

    def test_non_chrome_and_ambiguous_paths(self):
        for path in [r'C:\Windows\notepad.exe', r'1:\chrome.exe', r'C:\test\..\chrome.exe',
                     r'C:\NUL\chrome.exe', r'C:\link.\chrome.exe', r'\\?\C:\chrome.exe', r'C:\file:stream\chrome.exe']:
            with self.subTest(path=path), self.assertRaises(ValueError):
                probe.chrome_info(path)
        self.drive.assert_not_called()
        self.launch.assert_not_called()

    def test_nonfixed_drive(self):
        self.drive.return_value = 4
        with self.assertRaises(ValueError):
            probe.chrome_info(self.path)
        self.attrs.assert_not_called()
        self.launch.assert_not_called()

    def test_stop_at_first_reparse_unknown_or_wrong_type(self):
        for values in [[0x410], [16, 0x410], [16, 16, 0x420], [16, 0xffffffff],
                       [16, 32], [16, 16, 0], [16, 16, 16], [16, 16, 0x40]]:
            self.attrs.reset_mock()
            self.attrs.side_effect = values
            with self.subTest(values=values), self.assertRaises(ValueError):
                probe.chrome_info(self.path)
            self.assertEqual(self.attrs.call_count, len(values))
        self.is_file.assert_not_called()
        self.version.assert_not_called()
        self.launch.assert_not_called()

    def test_unconfirmed_product(self):
        for key, value in [('Translation', ()), ('ProductName', 'Other'), ('CompanyName', 'Other'),
                           ('OriginalFilename', 'other.exe'), ('ProductVersion', '')]:
            self.attrs.side_effect = [16, 16, 32]
            with self.subTest(key=key), patch.dict(self.fields, {key: value}), self.assertRaises(ValueError):
                probe.chrome_info(self.path)
        self.launch.assert_not_called()
