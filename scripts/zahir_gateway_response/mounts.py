"""Replay a necessary-condition failure. This cannot certify a replacement mount."""

import argparse
import hashlib
import json
from pathlib import Path

SERVICE = 'aleph/gateway/channels'
FIXTURES = ('default', 'extra')


def compare_mount(expected: dict, observed: dict) -> list[str]:
    def exact(value):
        return json.dumps(value, allow_nan=False, sort_keys=True)

    return sorted(key for key in expected.keys() | observed.keys()
                  if key not in expected or key not in observed
                  or exact(expected[key]) != exact(observed[key]))


def prove(root: Path, mount: str, output: Path | None = None) -> bool:
    # Neither round-seven fixture calls mount_channels. Check the mandatory
    # service binding before considering any process-local identity mapping.
    if mount not in FIXTURES:
        raise ValueError(mount)
    controls = []
    for toggle in '01':
        source = root.parent / 'baseline' / ('sm1-' + toggle)
        identity = json.loads((source / 'identity.json').read_bytes())
        frame = (source / '0.json').read_bytes()
        result = json.loads(frame)['result']
        ids = [row['descriptor']['id'] for row in result['capabilities']]
        if identity['diagnostics'] != toggle or len(set(ids)) != len(ids):
            raise ValueError('invalid production control')
        mismatch = compare_mount({SERVICE: False}, {SERVICE: SERVICE in ids})
        if not mismatch:
            raise ValueError('service counterexample unavailable, reassess assembly')
        controls.append(dict(identity=identity, frame=hashlib.sha256(frame).hexdigest(),
                             rows=len(ids), cursor=result['cursor'], field=mismatch[0],
                             index=ids.index(SERVICE)))
    if controls[0]['identity']['binary'] != controls[1]['identity']['binary']:
        raise ValueError('different control binaries')
    out = (output or root) / 'mounts' / mount
    out.mkdir(parents=True)
    evidence = dict(fixture=mount, counterexamples=controls, qualified=False,
                    reason='Channel acknowledgement requires an additional service binding')
    (out / 'proof.json').write_text(json.dumps(evidence, indent=2) + chr(10))
    return evidence['qualified']


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root', type=Path, required=True)
    parser.add_argument('--both', action='store_true', required=True)
    args = parser.parse_args()
    results = {name: prove(args.root, name) for name in FIXTURES}
    print(json.dumps(results))
    raise SystemExit(0 if all(results.values()) else 2)
