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

    def test_selection_accessible_name(self):
        from tempfile import TemporaryDirectory

        from generation import BROWSER, EXAMPLE, EXAMPLES, TOOLS, browser, score

        if not (TOOLS / "node_modules/playwright-core").exists():
            self.skipTest("requires isolated Playwright")
        (TOOLS / "browser.cjs").write_text(BROWSER)
        task = dict(EXAMPLE, options=["Atlas", "Story"], layout=["text", "design_selection", "button"])
        with TemporaryDirectory(dir=TOOLS) as folder:
            rows = []
            for i, name in enumerate(["", "Wrong", "Book"]):
                control = f'<select name="Book" aria-label="{name}"><option>Atlas</option><option>Story</option></select>'
                html = EXAMPLES["html"].replace(
                    '<input name="Book" aria-label="Book" value="Atlas">', control
                )
                rows.append(dict(case=task, format="html", output=html, shot=str(Path(folder) / f"{i}.png")))
            data = browser(rows)
            self.assertEqual([r["labels"] for r in data], [[""], ["Wrong"], ["Book"]])
            self.assertEqual(
                [score(task, r, Path(row["shot"]))["success"] for r, row in zip(data, rows)],
                [False, False, True],
            )

    def test_catalog_callbacks_and_reopen(self):
        import json
        from unittest.mock import Mock, patch

        from generation import EXAMPLE, EXAMPLES, catalog, score

        task = dict(EXAMPLE, group="restore")
        row = dict(case=task, output=EXAMPLES["aleph"], shot="test.png")
        read = dict(document=dict(body=json.loads(row["output"])), sources=[])
        good = dict(
            before=[],
            after=["go"],
            texts=[
                "表单",
                "title",
                "上移",
                "下移",
                "Library",
                "Book",
                "上移",
                "下移",
                "Book",
                "go",
                "上移",
                "下移",
                "核对 · Review",
            ],
            fields=task["fields"],
            labels=["Book"],
        )
        preview = dict(action="send_to_chat", fields=task["fields"])
        for failure in [
            dict(before=["go"]),
            dict(after=[]),
            dict(after=["go", "go"]),
            dict(after=["wrong"]),
            dict(fields={"Book": "other"}),
            dict(texts=[]),
        ]:
            for index in (0, 1):
                traces = [good, good]
                traces[index] = dict(good, **failure)
                call = Mock(
                    side_effect=lambda method, params: (
                        dict(preview=preview) if method == "workbench.review" else read
                    )
                )
                with (
                    self.subTest(failure=failure, index=index),
                    patch("generation.catalog_view", side_effect=traces),
                ):
                    result = catalog(call, "s", "i", row)
                    with patch("generation.image_visible", return_value=True):
                        self.assertFalse(score(task, result, Path(row["shot"]))["success"])
                    if "before" in failure or "after" in failure:
                        self.assertFalse(any(c.args[0] == "workbench.review" for c in call.call_args_list))
                        self.assertEqual(result["events"], [])
                    else:
                        self.assertFalse(result["visible"])

    def test_cli_missing_snapshot_and_reference_counter(self):
        import json
        import sys
        from tempfile import TemporaryDirectory
        from unittest.mock import patch

        import generation as g

        cases = Path(__file__).with_name("generation.jsonl")

        def generate(out, tasks, formats, retry):
            out.mkdir(exist_ok=True, parents=True)
            for i, (task, fmt) in enumerate(matrix(tasks, formats)):
                row = dict(
                    index=i,
                    case=task,
                    format=fmt,
                    prompt=(g.correction if retry else g.prompt)(task, fmt),
                    output="test",
                    model="unit",
                    os="unit",
                    build="unit",
                    sampling="greedy",
                    maximumResponseTokens=1,
                    timeout=1,
                )
                (out / f"{task['id']}-{fmt}.json").write_text(json.dumps(row))

        def observe(rows, *args):
            # Only the independent demonstration is valid. The matrix still exercises failed scoring.
            return [
                dict(
                    visible=True,
                    heading="Library",
                    layout=g.EXAMPLE["layout"],
                    fields=g.EXAMPLE["fields"],
                    labels=["Book"],
                    options=[],
                    rows=[],
                    buttons=["Review"],
                    events=[dict(action="send_to_chat", fields=["Book"], values=["Atlas"])],
                )
                for row in rows
            ]

        with (
            TemporaryDirectory(dir="target") as folder,
            patch.object(g, "TOOLS", Path(folder).resolve()),
            patch.object(g, "generate", generate),
            patch.object(
                sys,
                "argv",
                ["generation", "--out", folder, "--cases", str(cases), "--formats", ",".join(FORMATS)],
            ),
            patch("generation.subprocess.run", side_effect=FileNotFoundError("missing git/npm")),
            patch("generation.subprocess.check_output", side_effect=FileNotFoundError("missing node")),
            patch("generation.core", side_effect=observe),
            patch("generation.browser", side_effect=observe),
            patch("generation.image_visible", return_value=True),
            patch("tempfile.tempdir"),
            patch("builtins.print"),
        ):
            for name in ("playwright-core", "tiktoken", "esbuild", "zod"):
                (Path(folder) / "node_modules" / name).mkdir(parents=True)
            g.main()
            for root in (Path(folder), Path(folder) / "retry"):
                rows = list(map(json.loads, (root / "observations.jsonl").read_text().splitlines()))
                self.assertEqual(len(rows), 60)
                for row in rows:
                    self.assertEqual(row["verified"], row["format"] != "openui")
                    if not row["verified"]:
                        self.assertIn("missing git/npm", row["rejection"])
                    self.assertIn("missing node", row["reference_error"])

    def test_component_setup_failures_are_local(self):
        from tempfile import TemporaryDirectory
        from unittest.mock import patch

        import generation as g

        with (
            TemporaryDirectory(dir="target") as folder,
            patch.object(g, "TOOLS", Path(folder)),
            patch.object(g, "snapshot", return_value=Path(folder)),
            patch.object(g, "dependencies") as packages,
            patch.object(g, "build_language") as language,
            patch.object(g, "reference_samples") as samples,
            patch("builtins.print"),
        ):
            language.side_effect = OSError("bad bundle")
            self.assertEqual(g.setup(), {"openui": "unverified OpenUI build: bad bundle"})
            samples.assert_called_once()
            language.side_effect = None
            samples.side_effect = OSError("bad counter")
            self.assertEqual(g.setup(), {})
            packages.side_effect = FileNotFoundError("missing npm")
            self.assertEqual(set(g.setup()), {"html", "openui"})


class ProvenanceTests(unittest.TestCase):
    def test_replay_rejects_modified_output_and_uniform_model_changes(self):
        import tempfile
        from generation import record_sources, verify_sources
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            samples = [out / f'E5-01-{name}.json' for name in FORMATS]
            for row in samples:
                row.write_text('{"output":"ok","model":"m"}')
            record_sources(out, 'commit', 'reference')
            verify_sources(out, 'reference')
            with self.assertRaises(ValueError):
                verify_sources(out, 'different')
            samples[0].write_text('{"output":"new","model":"m"}')
            with self.assertRaises(ValueError):
                verify_sources(out, 'reference')
            for row in samples:
                row.write_text('{"output":"ok","model":"replaced"}')
            with self.assertRaises(ValueError):
                verify_sources(out, 'reference')
            with self.assertRaises(FileExistsError):
                record_sources(out, 'commit', 'reference')

    def test_existing_reference_must_match_archive_contents(self):
        import tempfile
        from generation import check_reference
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / 'source'
            copy = Path(directory) / 'ref'
            for path in (source, copy):
                path.mkdir()
                (path / 'demo').write_text('example')
            check_reference(source, copy)
            (copy / 'demo').write_text('changed')
            with self.assertRaises(ValueError):
                check_reference(source, copy)
