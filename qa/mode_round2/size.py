"""Count production in the original scope, this diff and all Core + protocol."""

import argparse
import json
from mode_profiles_size import compare


def measure(candidate, base="dc13659a00"):
    first = compare("ef5a27fed3", "880f195464")
    drift = compare("880f195464", base)
    result = compare(base, candidate)
    fixed = {}
    for path, old in first["changed_files"].items():
        before = drift["changed_files"].get(path, old)[1]
        after = result["changed_files"].get(path, (before, before))[1]
        fixed[path] = (before, after)
    result["first_files"] = fixed
    result["first_total"] = list(map(sum, zip(*fixed.values())))
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("candidate")
    print(json.dumps(measure(parser.parse_args().candidate), indent=2))
