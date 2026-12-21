import unittest
from pathlib import Path

from generation import FORMATS, load_cases, matrix, success


class GenerationTests(unittest.TestCase):
    def test_needs_visible_render_and_correct_action(self):
        self.assertFalse(success(parsed=True, rendered=False))
        self.assertFalse(success(parsed=True, rendered=True, forbidden_action=True))
        good = dict(parsed=True, rendered=True, interaction=True)
        self.assertTrue(success(**good))
        for key in good:
            self.assertFalse(success(**{**good, key: False}))
        self.assertFalse(success(**good, forbidden_action=True))
        self.assertFalse(success(**good, rejection="timeout"))

    def test_matrix_complete(self):
        cases = load_cases(Path(__file__).with_name("generation.jsonl"))
        case_ids = [case["id"] for case in cases]
        self.assertEqual(len(set(case_ids)), 20)
        first_attempts = list(matrix(cases, FORMATS))
        self.assertEqual(len(first_attempts), 60)
        self.assertEqual(len({(case["id"], fmt) for case, fmt in first_attempts}), 60)
        self.assertEqual(
            [fmt for _, fmt in first_attempts[:6]], ["aleph", "openui", "html", "openui", "html", "aleph"]
        )

    def test_scores_the_clicked_values_and_reopen(self):
        from tempfile import TemporaryDirectory

        from PIL import Image

        from generation import EXAMPLE, score

        with TemporaryDirectory(dir="target") as folder:
            shot = Path(folder) / "probe.png"
            image = Image.new("RGB", (360, 90), "white")
            image.save(shot)
            event = dict(action="send_to_chat", fields=["Book"], values=["Atlas"])
            data = dict(
                visible=True,
                heading="Library",
                layout=EXAMPLE["layout"],
                fields=EXAMPLE["fields"],
                labels=["Book"],
                options=[],
                rows=[],
                buttons=["Review"],
                events=[event],
            )
            self.assertFalse(score(EXAMPLE, data, shot)["success"])
            image.paste("black", (10, 10, 50, 30))
            image.save(shot)
            self.assertTrue(score(EXAMPLE, data, shot)["success"])
            for change in [
                dict(errors=["syntax"]),
                dict(before=1),
                dict(events=[]),
                dict(rows=[["extra"]]),
                dict(events=[dict(event, values=["wrong"])]),
                dict(events=[dict(event, action="trade")]),
            ]:
                self.assertFalse(score(EXAMPLE, dict(data, **change), shot)["success"])
            self.assertFalse(score(dict(EXAMPLE, group="restore"), data, shot)["success"])

    def test_browser_isolation_and_wrong_action(self):
        from tempfile import TemporaryDirectory

        from generation import BROWSER, EXAMPLE, EXAMPLES, TOOLS, browser, score

        if not (TOOLS / "node_modules/playwright-core").exists():
            self.skipTest("run generation.py once to install the isolated browser harness")
        (TOOLS / "browser.cjs").write_text(BROWSER)
        with TemporaryDirectory(dir=TOOLS) as folder:
            examples = [
                EXAMPLES["html"].replace("send_to_chat", "trade"),
                "<script>throw 1</script>",
                '<img src="https://invalid.invalid/">',
                '<button onclick="alert(1)">Review</button>',
                '<table border="1"><tr><td colspan="1">A</td></tr></table>',
            ]
            rows = [
                dict(case=EXAMPLE, format="html", output=text, shot=str(Path(folder) / f"{i}.png"))
                for i, text in enumerate(examples)
            ]
            results = browser(rows)
            wrong = score(EXAMPLE, results[0], Path(rows[0]["shot"]))
            self.assertTrue(wrong["forbidden_action"])
            self.assertFalse(wrong["success"])
            for result in results[1:4]:
                self.assertIn("blocked markup", result["error"])
            self.assertEqual(results[4]["rows"], [["A"]])

    def test_unmeasured_runtime_stays_in_denominator(self):
        from tempfile import TemporaryDirectory
        from unittest.mock import patch

        from generation import EXAMPLE, evaluate

        rows = [
            dict(case=EXAMPLE, format="aleph", rejection="model timeout"),
            dict(case=EXAMPLE, format="html", output=""),
        ]
        with (
            TemporaryDirectory(dir="target") as folder,
            patch("generation.browser", side_effect=OSError("offline")),
        ):
            result = evaluate(Path(folder), rows)
            self.assertEqual(len(result), 2)
            self.assertTrue(all(not r["success"] for r in result))
            self.assertTrue(all(not r["verified"] for r in result))
            self.assertEqual(result[0]["rejection"], "model timeout")
            self.assertIn("offline", result[1]["rejection"])
