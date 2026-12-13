"""Standalone T4 dialogue child and unmodified Git QA probe.

The dialogue uses UTF-8 lines with LF terminators. It accepts yes/no, then
red/blue, then up to 128 bytes per data line until EOF. Prompts and receipts
flush immediately. Exit codes are 0 for EOF, 2 for invalid or truncated input,
and 7 for a scripted exit.
"""

import argparse
from contextlib import contextmanager
from itertools import chain, repeat
import json
import os
from pathlib import Path
from queue import Empty, Queue
import shutil
import subprocess
import sys
import tempfile
from threading import Thread


TIMEOUT = 10
MAX_LINE_BYTES = 128


def dialogue(exit_after):
    def emit(text):
        sys.stdout.buffer.write(text.encode("utf-8"))
        sys.stdout.buffer.flush()

    prompts = chain(
        (("boolean", ("yes", "no")), ("choice", ("red", "blue"))),
        repeat(("line", ())),
    )
    for kind, choices in prompts:
        options = " " + " ".join(choices) if kind == "choice" else ""
        emit(f"prompt {kind}{options}\n")
        if exit_after == "prompt":
            return 7
        frame = sys.stdin.buffer.readline(MAX_LINE_BYTES + 2)
        if not frame:
            emit(f"eof {kind}\n")
            return 0
        if len(frame.rstrip(b"\n")) > MAX_LINE_BYTES:
            emit(f"invalid {kind}\n")
            return 2
        if not frame.endswith(b"\n"):
            emit(f"partial {kind}\n")
            return 2
        try:
            answer = frame[:-1].decode("utf-8")
        except UnicodeDecodeError:
            emit(f"invalid {kind}\n")
            return 2
        if (choices and answer not in choices) or (answer and not answer.isprintable()):
            emit(f"invalid {kind}\n")
            return 2
        if exit_after == "partial-output":
            emit(f"answer {kind} ")
            return 7
        emit(f"answer {kind} {answer}\n")
        if exit_after == kind:
            return 7


@contextmanager
def git_repository(git, object_format="sha1"):
    """Yield a disposable repository, clean Git environment, and full object IDs."""
    git = Path(git)
    if not git.is_absolute():
        raise ValueError("Git executable must have an absolute path")
    with tempfile.TemporaryDirectory(prefix="aleph-interaction-") as directory:
        root = Path(directory)
        repo = root / "repo"
        repo.mkdir()
        home = root / "home"
        home.mkdir()
        env = {
            "HOME": str(home),
            "USERPROFILE": str(home),
            "XDG_CONFIG_HOME": str(home),
            "PATH": str(home),
            "GIT_CONFIG_GLOBAL": str(home / "empty.gitconfig"),
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_NO_LAZY_FETCH": "1",
            "GIT_ALLOW_PROTOCOL": "",
            "GIT_TERMINAL_PROMPT": "0",
            "GIT_AUTHOR_NAME": "Aleph QA",
            "GIT_AUTHOR_EMAIL": "qa@example.invalid",
            "GIT_AUTHOR_DATE": "2000-01-01T00:00:00Z",
            "GIT_COMMITTER_NAME": "Aleph QA",
            "GIT_COMMITTER_EMAIL": "qa@example.invalid",
            "GIT_COMMITTER_DATE": "2000-01-01T00:00:00Z",
            "LC_ALL": "C",
        }
        if os.name == "nt" and "SystemRoot" in os.environ:
            env["SystemRoot"] = os.environ["SystemRoot"]

        def run(*args, data=b""):
            result = subprocess.run(
                [str(git), *args], cwd=repo, env=env, input=data,
                capture_output=True, check=True, timeout=TIMEOUT,
            )
            return result.stdout.decode("ascii").strip()

        run("init", "--quiet", "--template=", f"--object-format={object_format}")
        blob = run("hash-object", "-w", "--stdin", data=b"Aleph T4 QA\n")
        tree = run("mktree", data=f"100644 blob {blob}\tqa.txt\n".encode("ascii"))
        commit = run("commit-tree", tree, data=b"Aleph T4 QA\n")
        tag = run("mktag", data=(
            f"object {commit}\ntype commit\ntag qa\n"
            "tagger Aleph QA <qa@example.invalid> 946684800 +0000\n\nAleph T4 QA\n"
        ).encode("ascii"))
        missing = "0" * len(commit)
        yield repo, env, dict(commit=commit, tree=tree, blob=blob, tag=tag, missing=missing)


def git_batch_command(git):
    return [str(git), "--no-replace-objects", "cat-file", "--batch-check=%(objecttype)"]


def check_git_batch(git, repo, env, frames):
    with subprocess.Popen(
        git_batch_command(git), cwd=repo, env=env,
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    ) as child:
        output = Queue()

        def read_lines():
            for line in child.stdout:
                output.put(line)
            output.put(b"")

        # A reader thread bounds the wait on Windows as well as on Unix.
        reader = Thread(target=read_lines, daemon=True)
        reader.start()

        def expect(expected):
            try:
                actual = output.get(timeout=TIMEOUT)
            except Empty:
                raise RuntimeError(f"timed out awaiting Git response {expected!r}") from None
            if actual != expected:
                raise RuntimeError(f"Git returned {actual!r}, expected {expected!r}")

        try:
            for frame, expected in frames:
                child.stdin.write(frame + b"\n")
                child.stdin.flush()
                expect(expected + b"\n")
            if child.poll() is not None:
                raise RuntimeError("Git exited before EOF")
            child.stdin.close()
            expect(b"")
            status = child.wait(timeout=TIMEOUT)
            stderr = child.stderr.read()
            if status or stderr:
                raise RuntimeError(f"Git exited {status} with stderr {stderr!r}")
            return status
        finally:
            if child.poll() is None:
                child.kill()
            child.wait(timeout=TIMEOUT)
            reader.join(timeout=TIMEOUT)


def verify_git(git, object_format):
    with git_repository(git, object_format) as (repo, env, object_ids):
        width = {"sha1": 40, "sha256": 64}[object_format]
        for object_id in object_ids.values():
            if len(object_id) != width or any(c not in "0123456789abcdef" for c in object_id):
                raise RuntimeError(f"invalid {object_format} object ID {object_id!r}")
        frames = []
        for kind, object_id in object_ids.items():
            frame = object_id.encode("ascii")
            expected = frame + b" missing" if kind == "missing" else kind.encode("ascii")
            frames.append((frame, expected))
        normal_exit = check_git_batch(git, repo, env, frames)

        # A fresh child demonstrates the failure mode of a first-frame BOM.
        commit = frames[0][0]
        with_bom = b"\xef\xbb\xbf" + commit
        bom_exit = check_git_batch(git, repo, env, (
            (with_bom, with_bom + b" missing"), (commit, b"commit"),
        ))
        return {
            "object_format": object_format,
            "object_ids": object_ids,
            "replies_before_eof": list(object_ids),
            "bom_control": ["missing", "commit"],
            "child_count": 1,
            "bom_child_count": 1,
            "exit_codes": [normal_exit, bom_exit],
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    child = commands.add_parser("dialogue", help="run the harmless stdin/stdout child")
    child.add_argument("--exit-after", choices=("prompt", "boolean", "choice", "line", "partial-output"))
    git_probe = commands.add_parser("verify-git", help="verify a local Git with isolated pipes and repository")
    git_probe.add_argument("--git", type=Path, help="absolute path to the Git executable")
    git_probe.add_argument("--object-format", choices=("sha1", "sha256"), default="sha1")
    args = parser.parse_args()
    if args.command == "dialogue":
        return dialogue(args.exit_after)
    git = args.git
    if git is None:
        found = shutil.which("git")
        if not found:
            parser.error("Git was not found in PATH")
        git = Path(found).resolve()
    print(json.dumps(verify_git(git, args.object_format)))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
