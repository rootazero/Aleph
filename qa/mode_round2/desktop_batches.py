"""Convert the four alternating Desktop IPC batches to paired process records."""

import argparse
import json
from pathlib import Path

from mode_round2.pairs import pair_runs


def collect(root):
    samples = []
    fixture = None
    for batch in range(1, 5):
        for position, arm in enumerate(
            ("base", "new") if batch % 2 else ("new", "base")
        ):
            folder = root / f"{batch}-{arm}"
            meta = json.loads((folder / "summary.json").read_bytes())
            if meta["transport"] != "desktop-ipc":
                raise ValueError(f"Unexpected transport in {folder}")
            if fixture is None:
                fixture = meta["fixture_sha256"]
            if not fixture or fixture != meta["fixture_sha256"]:
                raise ValueError(f"Fixture changed in {folder}")
            for i in range(6):
                name = f"run-{i:02}" if i else "warmup"
                record = json.loads((folder / name / "run.json").read_bytes())
                if record["index"] != i or record["warmup"] != (i == 0):
                    raise ValueError(f"Wrong run identity in {folder}/{name}")
                rows = []
                for turn, data in enumerate(record["turns"], 1):
                    data.pop("text", None)
                    data.pop("route", None)
                    rows.append(dict(data, session=0, turn=turn))
                if not record["error"] and len(rows) != 8:
                    raise ValueError(f"Incomplete run in {folder}/{name}")
                samples.append(
                    dict(
                        group=(batch - 1) * 5 + i if i else 0,
                        batch=batch,
                        position=position,
                        transport=meta["transport"],
                        side="control" if arm == "base" else "candidate",
                        fixture=fixture,
                        exe=meta["server_sha256"],
                        error=record["error"],
                        rows=rows,
                    )
                )
    pair_runs(samples)
    return samples


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    for sample in collect(parser.parse_args().root):
        print(json.dumps(sample, separators=(",", ":")))
