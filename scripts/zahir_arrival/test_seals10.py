import unittest
import tempfile
from pathlib import Path
from seals10 import seal, verify, claim
from uuid import uuid4


class Seal(unittest.TestCase):
    def setUp(self):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.root = Path(d.name).resolve()
        (self.root / "frames").write_bytes(b"a")

    def test_resealed_swap(self):
        root, prior, seen, arm = self.root, "1" * 64, {}, self.arm(1)
        h = seal(root, prior, {"frames"})
        verify(root, prior, {"frames"}, h)
        (root / "frames").write_bytes(b"changed")
        with self.assertRaises(ValueError):
            verify(root, prior, {"frames"}, h)
        claim(seen, arm)
        with self.assertRaises(ValueError):
            claim(seen, dict(arm, label="A2"))

    def arm(self, n):
        return dict(
            identity=dict(pid=n, boot="local", start=n, uuid=str(uuid4())),
            digest=str(n) * 64,
        )

    def test_reuse(self):
        for k in ("pid", "start", "uuid", "digest"):
            a, b = self.arm(1), self.arm(2)
            seen = {}
            claim(seen, a)
            if k == "digest":
                b[k] = a[k]
            else:
                b["identity"][k] = a["identity"][k]
            self.assertRaises(ValueError, claim, seen, b)

    def test_contents(self):
        r = self.root
        p = "1" * 64
        e = {"frames"}
        for bad in ({"../frames"}, {"frames", "attempt2"}, set()):
            self.assertRaises(ValueError, seal, r, p, bad)
        link = r / "extra"
        link.symlink_to("frames")
        self.assertRaises(ValueError, seal, r, p, e | {"extra"})
        link.unlink()
        h = seal(r, p, e)
        self.assertRaises(ValueError, seal, r, p, e)
        self.assertRaises(ValueError, verify, r, "2" * 64, e, h)
        self.assertRaises(ValueError, verify, r, p, e, p)
        link.touch()
        self.assertRaises(ValueError, verify, r, p, e, h)
