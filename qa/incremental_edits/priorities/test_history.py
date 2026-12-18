import os
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .history import rank, scan
else:
    from history import rank, scan


def git(*args):
    return subprocess.check_output(["git", *args]).strip().decode()


class History(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.addCleanup(os.chdir, os.getcwd())
        os.chdir(tmp.name)
        git("init", "-q", "-b", "main")
        git("config", "user.name", "Fixture")
        git("config", "user.email", "fixture@example.org")
        git("config", "commit.gpgsign", "false")
        self.commit(
            {
                "Cargo.toml": '[package]\nname="core"',
                "b/Cargo.toml": '[package]\nname="other"',
                "src/a.rs": "fn a() {}\n",
                "src/z.rs": "fn z() {}\n",
            }
        )

    def commit(self, changes):
        for name, text in changes.items():
            p = Path(name)
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(text)
        git("add", "-A")
        git("commit", "-qm", "fixture")
        return git("rev-parse", "HEAD")

    def test_window(self):
        git("switch", "-qc", "side")
        side = self.commit({"src/s.rs": "fn s() {}"})
        git("switch", "-q", "main")
        main = self.commit({"src/m.rs": "fn m() {}"})
        git("merge", "--no-ff", "-qm", "merge", "side")
        self.assertEqual({r["id"] for r in scan("HEAD", 2)}, {side, main})
        self.assertEqual(len(scan("HEAD")), 3)

    def test_rename(self):
        old = "src/\todd\nfile.rs"
        self.commit({old: "fn a() {}\n" * 10})
        Path("b/src").mkdir()
        Path(old).rename("b/src/new.rs")
        self.commit({"b/src/new.rs": "fn a() {}\n" * 9 + "fn b() {}\n"})
        rows = scan("HEAD", 2)
        self.assertEqual(rows[0]["files"][0]["old"], old)
        self.assertEqual(len(rows[0]["files"]), 1)
        self.assertEqual(rank(rows)[0]["cross"], 1)
        self.assertEqual(rank(rows)[0]["total"], 2)

    def test_counts(self):
        self.commit({"src/a.rs": "fn b() {}", "src/z.rs": "fn y() {}"})
        self.commit({"src/a.rs": "fn c() {}", "b/src/lib.rs": "fn l() {}"})
        self.commit({"src/a.rs": "fn d() {}", "Cargo.lock": "v"})
        r = rank(scan("HEAD", 3))[0]
        self.assertEqual((r["single"], r["package"], r["cross"]), (0, 1, 1))

    def test_exclusions(self):
        Path("src/z.rs").unlink()
        self.commit({"src/a.rs": "fn a() {}\n#[cfg(test)]\nmod tests {}\n"})
        self.commit({"src/a.rs": "fn a() { }\n#[cfg(test)]\nmod tests {}\n"})
        self.assertEqual(rank(scan("HEAD", 2)), [])

    def test_test_function(self):
        self.commit({"src/a.rs": "fn a() {}\n#[test]\nfn example() {}\n"})
        self.assertEqual(rank(scan("HEAD", 1)), [])

    def test_vendor(self):
        self.commit(
            {
                "vendor/lib/Cargo.toml": '[package]\nname="lib"',
                "vendor/lib/src/lib.rs": "fn lib() {}",
            }
        )
        self.assertEqual(rank(scan("HEAD", 1))[0]["package"], 1)

    def test_support_paths(self):
        self.commit(
            {
                "src/adapter_tests/a.rs": "fn helper() {}",
                "src/test_support.rs": "fn sample() {}",
            }
        )
        self.assertEqual(rank(scan("HEAD", 1)), [])

    def test_mixed_requires_review(self):
        self.commit({"src/a.rs": "fn changed() {}\n#[test]\nfn example() {}\n"})
        row = scan("HEAD", 1)[0]
        self.assertTrue(row["files"][0]["review"])
        self.assertEqual(rank([row])[0]["single"], 1)

    def test_empty(self):
        self.assertEqual(rank([]), [])
        self.assertEqual(
            [r["path"] for r in rank(scan("HEAD"))], ["src/a.rs", "src/z.rs"]
        )
