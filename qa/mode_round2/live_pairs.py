"""Alternate two Pi bridges on a single pinned Core and the three synthetic live cases."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--live", action="store_true", required=True)
    parser.add_argument("base", type=Path)
    parser.add_argument("server", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("cli", type=Path)
    parser.add_argument("model")
    parser.add_argument("--pairs", type=int, choices=range(1, 17), default=1)
    args = parser.parse_args()
    root = args.output.resolve()
    root.mkdir(mode=0o700)
    qa = dict(A=args.base.resolve() / "qa", B=Path(__file__).resolve().parents[1])
    server = args.server.resolve(strict=True)
    cli = args.cli.resolve(strict=True)
    pinned = {
        path: sha(path)
        for path in [server, cli, *(p / "mode_round2/live.py" for p in qa.values())]
    }
    failed = False
    for pair in range(args.pairs):
        for side in "AB" if pair % 2 == 0 else "BA":
            if not all(sha(p) == value for p, value in pinned.items()):
                raise RuntimeError("changed live asset")
            key = f"{pair:02}-{side}"
            with (
                (root / (key + ".out")).open("xb") as log,
                (root / (key + ".err")).open("xb") as errors,
            ):
                result = subprocess.run(
                    [
                        sys.executable,
                        "-B",
                        "-m",
                        "mode_round2.live",
                        "--live",
                        server,
                        root / key,
                        cli,
                        args.model,
                    ],
                    cwd=qa[side],
                    stdout=log,
                    stderr=errors,
                )
            failed |= result.returncode != 0
            row = dict(
                pair=pair,
                side=side,
                exit=result.returncode,
                server=pinned[server],
                cli=pinned[cli],
                bridge=pinned[qa[side] / "mode_round2/live.py"],
                stdout=sha(root / (key + ".out")),
                stderr=sha(root / (key + ".err")),
            )
            with (root / "index.jsonl").open("a") as index:
                print(json.dumps(row), file=index)
            print(key, result.returncode, flush=True)
            if result.returncode and not (root / (key + ".out")).stat().st_size:
                return 1
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
