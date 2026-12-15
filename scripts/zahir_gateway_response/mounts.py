"""Replay a necessary-condition failure, never a positive mount certificate.

proof.json contains the same two production controls for each fixture name.
Fixture absence is a pinned source assertion, not a measurement of a fixture PID.
"""

import argparse
import hashlib
import json
from pathlib import Path

SERVICE = 'aleph/gateway/channels'
FIXTURE_FILES = {
    'default': 'scripts/zahir_staggered/plain.patch',
    'extra': 'src/gateway/handlers/capabilities/resource_probe/discovery/mounted.rs',
}
FIXTURES = tuple(FIXTURE_FILES)


def checked_absence(mount: str, source: str) -> bool:
    marker = {'default': 'unwrap_or_else(||ProjectionHost::mount(Default::default()',
              'extra': 'ProjectionHost::mount_with_runtime_sources('}[mount]
    if marker not in source or any(word in source for word in
            ('mount_channels', 'mount_instances', 'publish_instances', 'channel_service_id', SERVICE)):
        raise ValueError('reassess fixture: ' + mount)
    return False


def source_binding(root: Path, mount: str) -> bool:
    # Replay authenticates the original inventory before calling this check.
    inventory = (root.parent/'history/reading.tsv').read_text().splitlines()
    hashes = {name: sha for name, _, sha in (line.split('\t') for line in inventory)}
    markers = {
        FIXTURE_FILES[mount]: '',
        'src/bin/aleph-server/commands/start/mod.rs': '.mount_channels(channel_registry.clone())',
        'src/capability/projection_host.rs': 'next.insert(channel_capability::channel_service_id(), None)',
        'src/config/patcher.rs': 'channel_registry::confirmed_write(',
        'src/gateway/channel_registry/publication.rs': 'Receipt::Boot => Ok(None)',
    }
    sources = {}
    for name, marker in markers.items():
        path = root/'delivery/source'/name
        raw = path.read_bytes()
        if path.resolve() != path.absolute() or hashlib.sha256(raw).hexdigest() != hashes[name]:
            raise ValueError('source identity: ' + name)
        sources[name] = raw.decode()
        if marker not in sources[name]:
            raise ValueError('reassess source: ' + name)
    return checked_absence(mount, sources[FIXTURE_FILES[mount]])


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
    expected = source_binding(root, mount)
    controls = []
    for toggle in '01':
        source = root.parent / 'baseline' / ('sm1-' + toggle)
        identity = json.loads((source / 'identity.json').read_bytes())
        frame = (source / '0.json').read_bytes()
        result = json.loads(frame)['result']
        ids = [row['descriptor']['id'] for row in result['capabilities']]
        if identity['diagnostics'] != toggle or len(set(ids)) != len(ids):
            raise ValueError('invalid production control')
        mismatch = compare_mount({SERVICE: expected}, {SERVICE: SERVICE in ids})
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
