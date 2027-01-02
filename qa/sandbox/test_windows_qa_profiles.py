"""Check disposable Windows profiles without starting a server."""
import asyncio
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import gateway_execution
import release_lifecycle


@unittest.skipUnless(sys.platform == 'win32', 'Windows profile layout')
class WindowsProfileTests(unittest.TestCase):
    def check_profile(self, root, env):
        profile = Path(env['USERPROFILE'])
        self.assertTrue(profile.is_relative_to(root))
        self.assertEqual(Path(env['HOME']), profile)
        self.assertTrue(Path(env['ALEPH_HOME']).is_relative_to(profile))
        for key, leaf in [('APPDATA', 'Roaming'), ('LOCALAPPDATA', 'Local')]:
            self.assertEqual(Path(env[key]), profile / 'AppData' / leaf)
            self.assertTrue(Path(env[key]).is_dir())
        return profile

    def test_gateway_execution_profile(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(asyncio, 'start_server') as start, \
                patch.object(gateway_execution, 'socket_port', return_value=1234), \
                patch.object(asyncio, 'create_subprocess_exec', side_effect=InterruptedError) as launch:
            start.return_value.__aenter__.return_value.sockets[0].getsockname.return_value = ('localhost', 1235)
            with self.assertRaises(InterruptedError):
                asyncio.run(gateway_execution.probe('server', Path(tmp), None, None, None))
            self.check_profile(Path(tmp), launch.call_args.kwargs['env'])

    def test_release_lifecycle_profile_outside_workspace(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(release_lifecycle, 'processes', return_value={}), \
                patch('subprocess.Popen', side_effect=InterruptedError) as launch:
            for case in ('summary', 'native'):
                with self.assertRaises(InterruptedError):
                    release_lifecycle.run_case('server', Path(tmp), case, True, [])
                args = launch.call_args.kwargs
                profile = self.check_profile(Path(tmp), args['env'])
                self.assertTrue(args['cwd'].is_dir())
                self.assertEqual(args['cwd'].parent, Path(tmp))
                self.assertFalse(profile.is_relative_to(args['cwd']))
                self.assertFalse(args['cwd'].is_relative_to(profile))
