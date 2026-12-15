"""Require the expected test build and arm-specific witnesses before timing."""

from pathlib import Path
import re
import sys
from replay import check


def compiled(text, source):
    builds = re.findall(r"(?m)^\s*Compiling alephcore v[^ ]+ \((.+)\)$", text)
    check(
        len(builds) == 1 and Path(builds[0]).name == source,
        "stale or wrong test binary",
    )
    check("test result: ok." in text and " 0 failed;" in text, "test failed")
    for name in ["r7_wire_identity"] + (["r7_spelling"] if source == "C-test" else []):
        check(
            text.count("test gateway::handlers::capabilities::" + name + " ... ok")
            == 1,
            "missing witness " + name,
        )


def verify_bytes(original, candidate):
    check(original and candidate == original, "response byte mismatch")


def verify(root):
    reference = (root / "original-A-wire.jsonl").read_bytes()
    check(len(reference.splitlines()) == 8, "missing fixture")
    for arm in "BC":
        verify_bytes(reference, (root / f"{arm}-{arm}-wire.jsonl").read_bytes())
    for label, source in [("B2", "B2-test"), ("C2", "C-test")]:
        compiled((root / f"test-{label}.log").read_text(), source)
        check((root / f"test-{label}.rc").read_text().strip() == "0", "exit code")

    def consumer(label):
        text = (root / f"{label}.log").read_text()
        check(
            "projected_config_conflict_keeps_the_previous_routes_and_catalogue ... "
            in text,
            "missing consumer",
        )
        return text

    for name in ["pinned-D", "consumer-restored"]:
        check("1 passed; 0 failed;" in consumer(name), "consumer positive")
    mutant = consumer("consumer-mutant")
    check(
        "0 passed; 1 failed;" in mutant and "r7-mutation" in mutant, "missing mutation"
    )
    check((root / "consumer-mutant.rc").read_text().strip() == "101", "mutation exit")


if __name__ == "__main__":
    verify(Path(sys.argv[1]))
