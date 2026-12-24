"""Run inside the temporary build root to inventory the binaries and their embedded assets."""
from hashlib import sha256
import json
from pathlib import Path
import subprocess


def digest(p):
    return sha256(p.read_bytes()).hexdigest()


assets = {name: (Path('src/interfaces/panel/out-bundle') / name).read_bytes()
          for name in ('bundle.js', 'capabilities.json')}
record = dict(debian=Path('/etc/debian_version').read_text().strip(),
              kernel=subprocess.check_output(['uname', '-srmo'], text=True).strip(),
              versions=[subprocess.check_output(cmd.split(), text=True).strip() for cmd in
                        ['rustc -V', 'cargo -V', 'python3 -V', 'pkg-config --modversion gtk4']],
              bundle={name: sha256(data).hexdigest() for name, data in assets.items()},
              qa={p.name: digest(p) for p in sorted(Path('current/qa/nsh_s3_chat').glob('*.py'))
                  if p.name in ('desktop_light_linux.py', 'desktop_light_fixture.py',
                                'sidebar_reverse_linux.py', 'test_desktop_light_linux.py')},
              binaries={})
for binary in sorted([*Path('release').glob('aleph-*'), *Path('diagnostic').glob('aleph-*')]):
    data = binary.read_bytes()
    entry = dict(sha256=sha256(data).hexdigest(), size=len(data))
    if binary.name == 'aleph-nsh-shell':
        entry['offsets'] = {name: data.index(value) for name, value in assets.items()}
        entry['trace_string'] = b'REV ' in data
    record['binaries'][str(binary)] = entry
print(json.dumps(record, indent=2))
