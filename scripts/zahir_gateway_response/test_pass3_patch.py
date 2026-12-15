import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest


class Pass3PatchTest(unittest.TestCase):
    def test_every_provider_fixture_caller_accepts_instrumented_vault(self):
        repo = Path(__file__).resolve().parents[2]
        source = Path('src/gateway/handlers/capabilities/resource_probe/provider_delta.rs')
        patch = repo/'scripts/resource_discovery_trace_pass3.patch'
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            target = root/source
            target.parent.mkdir(parents=True)
            shutil.copyfile(repo/source, target)
            env = dict(os.environ, GIT_CEILING_DIRECTORIES=str(root.parent))
            subprocess.run(['git', 'apply', '--include='+str(source), patch],
                           cwd=root, env=env, check=True)
            text = target.read_text()
            self.assertIn('handle, vault) = fixture(size)', text)
            calls = re.findall(r'let \(([^()]+)\) = fixture\(', text)
            self.assertGreaterEqual(len(calls), 4)
            self.assertEqual([len(args.split(',')) for args in calls], [6]*len(calls))
