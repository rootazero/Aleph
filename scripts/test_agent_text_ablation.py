import csv
import tempfile
import unittest
from pathlib import Path

from agent_text_ablation import blind_patch, exposure_matrix, save


class SerializationTest(unittest.TestCase):
    def test_json_uses_lf_line_endings(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "result.json"
            save(path, {"result": "ok"})
            self.assertNotIn(b"\r", path.read_bytes())


class BlindPatchTest(unittest.TestCase):
    def test_removes_added_comments_without_changing_executable_lines(self):
        raw = b"\n".join((
            b"diff --git a/panel.ts b/panel.ts",
            b"index abcdef1234..1234abcdef 100644",
            b"--- a/panel.ts",
            b"+++ b/panel.ts",
            b"@@ -1 +1,8 @@",
            b" const width = 2",
            b"+  * 4;",
            b"+/**",
            b"+ * Trial prose",
            b"+ *",
            b"+ */",
            b"+// More trial prose",
            b"+/** API comment */ export const height = width;",
        ))
        lines = blind_patch(raw).splitlines()
        self.assertEqual(lines, [
            "diff --git a/panel.ts b/panel.ts",
            "--- a/panel.ts",
            "+++ b/panel.ts",
            "@@ -1 +1,8 @@",
            " const width = 2",
            "+  * 4;",
            "+",
            "+",
            "+",
            "+",
            "+",
            "+export const height = width;",
        ])


class ExposureMatrixTest(unittest.TestCase):
    def test_summary_distinguishes_injection_cataloguing_and_reads(self):
        trials = [{"group": "B", "id": "one"}, {"group": "B", "id": "two"}]
        audited = {
            "one": {
                "injected": ["AGENTS.md"],
                "catalogued": ["skill.md"],
                "listed": [],
                "opened": ["routing.md"],
                "never_opened": ["AGENTS.md", "skill.md", "routing.md", "other.md"],
            },
            "two": {
                "injected": ["AGENTS.md"],
                "catalogued": [],
                "listed": [],
                "opened": [],
                "never_opened": ["AGENTS.md", "skill.md", "routing.md", "other.md"],
            },
        }
        with tempfile.TemporaryDirectory() as directory:
            exposure_matrix(Path(directory), trials, audited)
            with (Path(directory) / "exposure-summary.tsv").open(encoding="utf-8", newline="") as handle:
                rows = {row["path"]: row for row in csv.DictReader(handle, delimiter="\t")}
            self.assertNotIn(b"\r", (Path(directory) / "exposure-matrix.tsv").read_bytes())
            self.assertNotIn(b"\r", (Path(directory) / "exposure-summary.tsv").read_bytes())
        self.assertEqual(rows["AGENTS.md"]["injected_trials"], "one,two")
        self.assertEqual(rows["AGENTS.md"]["opened_trials"], "")
        self.assertEqual(rows["skill.md"]["catalogued_trials"], "one")
        self.assertEqual(rows["routing.md"]["opened_trials"], "one")
        self.assertEqual(rows["routing.md"]["never_opened"], "0")
        self.assertEqual(rows["other.md"]["never_opened"], "1")


if __name__ == "__main__":
    unittest.main()
