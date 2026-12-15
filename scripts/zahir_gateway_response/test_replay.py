import hashlib
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from replay import verify, replay


class ReplayTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        base = Path(tmp.name)
        old = base/'old'
        old.mkdir()
        (old/'frame').write_bytes(b'payload')
        self.expected = self.hashes(old)
        (old/'RUN.sha256').write_text(self.expected['frame']+'  frame\n')
        (base/'lab').mkdir()
        self.new = old.rename(base/'lab/moved')
        self.target = base/'out'

    def hashes(self, folder):
        return {p.name:hashlib.sha256(p.read_bytes()).hexdigest() for p in folder.iterdir()
                if p.name!='RUN.sha256'}

    def test_relocated_replay(self):
        self.assertEqual(verify(self.new/'RUN.sha256'),self.expected)
        self.assertEqual(self.hashes(self.new),self.expected)

    def test_tampered_frame(self):
        (self.new/'frame').write_bytes(b'tampered')
        with self.assertRaisesRegex(ValueError, 'frame'):
            replay(self.new,self.target)
        self.assertFalse(self.target.exists())

    def test_duplicate_and_escape(self):
        path = self.new/'RUN.sha256'
        line = path.read_text()
        (self.new/'alias').symlink_to('frame')
        for extra in [line,line.replace('frame','alias'),line.replace('frame','../moved/frame')]:
            path.write_text(line+extra)
            with self.assertRaises(ValueError):
                verify(path)
