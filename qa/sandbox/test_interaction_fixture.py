import json
import os
from pathlib import Path
from queue import Queue
import shutil
import subprocess
import sys
from threading import Thread
import unittest
from unittest.mock import patch


FIXTURE = Path(__file__).with_name("interaction_fixture.py")


def fixture(*args, input_bytes=b""):
    return subprocess.run(
        [sys.executable, str(FIXTURE), *args],
        input=input_bytes,
        capture_output=True,
        timeout=15,
        check=False,
    )


class DialogueFixtureTests(unittest.TestCase):
    def test_boolean_choice_and_repeated_lines_then_eof(self):
        result = fixture("dialogue", input_bytes="yes\nblue\nfirst\n雪\n".encode())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            result.stdout,
            ("prompt boolean\nanswer boolean yes\nprompt choice red blue\n"
             "answer choice blue\nprompt line\nanswer line first\nprompt line\n"
             "answer line 雪\nprompt line\neof line\n").encode(),
        )

    def test_eof_and_unterminated_inputs_have_distinct_tails(self):
        for prefix, kind, partial in (
            (b"", "boolean", b"ye"),
            (b"no\n", "choice", b"bl"),
            (b"no\nred\n", "line", b"data"),
        ):
            with self.subTest(kind=kind):
                clean = fixture("dialogue", input_bytes=prefix)
                self.assertEqual(clean.returncode, 0, clean.stderr)
                self.assertTrue(clean.stdout.endswith(f"eof {kind}\n".encode()))
                truncated = fixture("dialogue", input_bytes=prefix + partial)
                self.assertEqual(truncated.returncode, 2, truncated.stderr)
                self.assertTrue(truncated.stdout.endswith(f"partial {kind}\n".encode()))
                self.assertNotIn(b"answer " + kind.encode(), truncated.stdout)

    def test_prompts_and_split_line_are_incremental(self):
        with subprocess.Popen(
            [sys.executable, str(FIXTURE), "dialogue"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        ) as child:
            output = Queue()

            def read_lines():
                for line in child.stdout:
                    output.put(line)

            reader = Thread(target=read_lines, daemon=True)
            reader.start()
            try:
                for payload, expected in (
                    (b"", b"prompt boolean\n"),
                    (b"yes\n", b"answer boolean yes\n"),
                    (b"", b"prompt choice red blue\n"),
                    (b"blue\n", b"answer choice blue\n"),
                    (b"", b"prompt line\n"),
                    (b"spl", None),
                    (b"it\n", b"answer line split\n"),
                    (b"", b"prompt line\n"),
                ):
                    if payload:
                        child.stdin.write(payload)
                        child.stdin.flush()
                    if expected is not None:
                        self.assertEqual(output.get(timeout=5), expected)
                self.assertIsNone(child.poll())
                child.stdin.close()
                self.assertEqual(output.get(timeout=5), b"eof line\n")
                self.assertEqual(child.wait(timeout=5), 0, child.stderr.read())
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait(timeout=5)
                reader.join(timeout=5)

    def test_cancel_with_an_unfinished_answer_reaps_the_child_without_a_receipt(self):
        with subprocess.Popen(
            [sys.executable, str(FIXTURE), "dialogue"], stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        ) as child:
            output = Queue()
            reader = Thread(target=lambda: output.put(child.stdout.readline()), daemon=True)
            reader.start()
            try:
                self.assertEqual(output.get(timeout=5), b"prompt boolean\n")
                child.stdin.write(b"ye")
                child.stdin.flush()
                child.terminate()
                self.assertNotEqual(child.wait(timeout=5), 0)
                self.assertEqual(child.stdout.read(), b"")
                self.assertEqual(child.stderr.read(), b"")
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait(timeout=5)
                reader.join(timeout=5)

    def test_invalid_answers_stop_without_echo_or_consuming_next_frame(self):
        for prefix, kind, invalid in (
            (b"", "boolean", b"maybe"),
            (b"yes\n", "choice", b"green"),
            (b"yes\nred\n", "line", b"\x1b[31m"),
            (b"yes\nred\n", "line", b"\xff"),
            (b"yes\nred\n", "line", b"x" * 129),
        ):
            with self.subTest(kind=kind, invalid=invalid):
                result = fixture("dialogue", input_bytes=prefix + invalid + b"\nextra\n")
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertTrue(result.stdout.endswith(f"invalid {kind}\n".encode()))
                self.assertNotIn(invalid, result.stdout)
                self.assertNotIn(b"extra", result.stdout)

    def test_scripted_exit_and_partial_stdout(self):
        for stage, tail in (
            ("prompt", b"prompt boolean\n"),
            ("boolean", b"answer boolean yes\n"),
            ("choice", b"answer choice red\n"),
            ("line", b"answer line payload\n"),
            ("partial-output", b"answer boolean "),
        ):
            with self.subTest(stage=stage):
                result = fixture(
                    "dialogue", "--exit-after", stage, input_bytes=b"yes\nred\npayload\n"
                )
                self.assertEqual(result.returncode, 7, result.stderr)
                self.assertTrue(result.stdout.endswith(tail), result.stdout)


@unittest.skipUnless(shutil.which("git"), "unmodified Git is required")
class GitFixtureTests(unittest.TestCase):
    def test_reads_exact_object_ids_incrementally_before_eof(self):
        for object_format, width in (("sha1", 40), ("sha256", 64)):
            with self.subTest(object_format=object_format):
                with patch.dict(os.environ, {
                    "GIT_DIR": str(FIXTURE / "foreign"),
                    "GIT_CONFIG_COUNT": "2",
                    "GIT_CONFIG_KEY_0": "protocol.file.allow",
                    "GIT_CONFIG_VALUE_0": "always",
                    "GIT_CONFIG_KEY_1": "init.defaultObjectFormat",
                    "GIT_CONFIG_VALUE_1": "invalid",
                    "GIT_OBJECT_DIRECTORY": str(FIXTURE / "unusable-objects"),
                    "GIT_TRACE": "1",
                    "GH_TOKEN": "synthetic-uninherited-token",
                }):
                    result = fixture("verify-git", "--object-format", object_format)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stderr, b"")
                report = json.loads(result.stdout)
                self.assertEqual(report["object_format"], object_format)
                self.assertEqual(report["replies_before_eof"], ["commit", "tree", "blob", "tag", "missing"])
                self.assertEqual(report["bom_control"], ["missing", "commit"])
                self.assertEqual(report["child_count"], 1)
                self.assertEqual(report["bom_child_count"], 1)
                self.assertEqual(report["exit_codes"], [0, 0])
                self.assertEqual(set(report["object_ids"]), {"commit", "tree", "blob", "tag", "missing"})
                for object_id in report["object_ids"].values():
                    self.assertRegex(object_id, rf"^[0-9a-f]{{{width}}}$")

    def test_git_environment_has_no_inherited_credentials_or_transports(self):
        from interaction_fixture import git_repository

        git = Path(shutil.which("git")).resolve()
        with patch.dict(os.environ, {
            "GIT_CONFIG_GLOBAL": str(FIXTURE),
            "GIT_PROTOCOL_FROM_USER": "1",
            "GIT_ASKPASS": "fake-askpass",
            "GIT_SSH_COMMAND": "fake-ssh",
            "GH_TOKEN": "synthetic-uninherited-token",
            "SSH_AUTH_SOCK": "fake-agent",
        }):
            with git_repository(git) as (repo, env, object_ids):
                self.assertTrue((repo / ".git").is_dir())
                self.assertEqual(len(object_ids), 5)
                self.assertTrue({
                    "GIT_PROTOCOL_FROM_USER", "GIT_ASKPASS", "GIT_SSH_COMMAND", "GH_TOKEN", "SSH_AUTH_SOCK",
                }.isdisjoint(env))
                self.assertFalse(Path(env["GIT_CONFIG_GLOBAL"]).exists())
                self.assertEqual(env["GIT_CONFIG_NOSYSTEM"], "1")
                self.assertEqual(env["GIT_NO_LAZY_FETCH"], "1")
                self.assertEqual(env["GIT_TERMINAL_PROMPT"], "0")
                self.assertEqual(env["GIT_ALLOW_PROTOCOL"], "")
            self.assertFalse(repo.exists())


if __name__ == "__main__":
    unittest.main()
