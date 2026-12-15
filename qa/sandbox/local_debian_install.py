#!/usr/bin/env python3
"""Exercise a fixed, data-only Debian transaction in an empty, disposable root."""
import hashlib
import io
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import tarfile
import tempfile
import time

NAME = 'libexo-common'
VERSION = '4.20.0-1'
PACKAGE = f'{NAME}_{VERSION}_all.deb'
DIGEST = 'ef6ded4b71ec85e2f12126c3d2da7579640677f1e0f6b49b7aa1e941721fd592'
INDEX = Path('/var/lib/apt/lists')
MIRROR = '_etc_apt_mirrors_debian.list_dists_trixie_'


def run(*args):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE, timeout=30,
                          env={'PATH': '/usr/sbin:/usr/bin:/sbin:/bin', 'LC_ALL': 'C'}).stdout


def require(ok, what):
    if not ok:
        raise ValueError(what)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def stage(work):
    release = INDEX / (MIRROR + 'InRelease')
    run('/usr/bin/gpgv', '--keyring', '/usr/share/keyrings/debian-archive-keyring.gpg', release)
    listing = (INDEX / (MIRROR + 'main_binary-amd64_Packages')).read_bytes()
    entry = f' {digest(listing)} {len(listing)} main/binary-amd64/Packages'
    require(entry in release.read_text().splitlines(), 'unverified package index')
    record, = [r for r in listing.split(b'\n\n') if r.startswith(f'Package: {NAME}\n'.encode())]
    fields = dict(re.findall(rb'^([A-Za-z0-9-]+): (.*)$', record, re.M))
    require(fields[b'Version'].decode() == VERSION and fields[b'Architecture'] == b'all'
            and fields[b'SHA256'].decode() == DIGEST and not {b'Depends', b'Pre-Depends'} & fields.keys(),
            'package selection changed')
    package = work / PACKAGE
    package.write_bytes((Path('/var/cache/apt/archives') / PACKAGE).read_bytes())
    require(digest(package.read_bytes()) == DIGEST, 'package hash mismatch')
    package.chmod(0o400)
    with tarfile.open(fileobj=io.BytesIO(run('/usr/bin/dpkg-deb', '--ctrl-tarfile', package))) as archive:
        require({item.name for item in archive} == {'.', './control', './md5sums'}, 'control hooks')
    with tarfile.open(fileobj=io.BytesIO(run('/usr/bin/dpkg-deb', '--fsys-tarfile', package))) as archive:
        files = {}
        for item in archive:
            if item.isdir():
                continue
            path = Path(item.name)
            require(item.isfile() and not item.mode & 0o7111 and path.parts[:2] == ('usr', 'share')
                    and '..' not in path.parts and path not in files, 'unexpected payload')
            files[path] = digest(archive.extractfile(item).read())
    require(len(files) == 5, 'inventory count')
    return package, files


def verify(root, files):
    state = run('/usr/bin/dpkg-query', f'--admindir={root}/var/lib/dpkg', '-W',
                '-f=${Status} ${Version}', NAME).decode()
    require(state == f'install ok installed {VERSION}', 'package not installed')
    db = Path('var/lib/dpkg')
    directories = {d for p in files for d in p.parents} | set(db.parents) | {db}
    actual = {}
    pending = [Path('.')]
    while pending:
        for path in (root / pending.pop()).iterdir():
            rel = path.relative_to(root)
            info = path.lstat()
            require(info.st_uid == os.getuid(), 'changed payload')
            if rel in directories:
                require(stat.S_ISDIR(info.st_mode), 'changed payload')
                if rel != db:
                    pending.append(rel)
            else:
                require(rel in files and stat.S_ISREG(info.st_mode) and info.st_nlink == 1
                        and stat.S_IMODE(info.st_mode) == 0o644, 'changed payload')
                actual[rel] = digest(path.read_bytes())
    require(actual == files, 'changed payload')


def main():
    require(os.getuid() == os.geteuid() != 0, 'requires an unprivileged user')
    with tempfile.TemporaryDirectory(prefix='aleph-install-') as temp:
        work = Path(temp)
        package, files = stage(work)
        root = work / 'root'
        db = root / 'var/lib/dpkg'
        db.mkdir(parents=True)
        (db / 'status').touch()
        start = time.monotonic_ns()
        run('/usr/bin/dpkg', f'--root={root}', '--force-not-root', f'--log={work}/install.log', '--install', package)
        installed = time.monotonic_ns()
        verify(root, files)
        checked = time.monotonic_ns()

        def expect_rejected(reason):
            try:
                verify(root, files)
            except ValueError as error:
                require(str(error) == 'changed payload', 'unexpected rejection')
            else:
                raise AssertionError(f'accepted {reason}')

        extra = root / 'usr/share/extra'
        extra.symlink_to('missing')
        expect_rejected('unexpected symlink')
        extra.unlink()
        os.mkfifo(extra)
        expect_rejected('unexpected FIFO')
        extra.unlink()
        (root / 'etc').mkdir()
        expect_rejected('unexpected directory outside usr')
        (root / 'etc').rmdir()
        first = root / next(iter(files))
        first.chmod(0o755)
        expect_rejected('executable payload')
        first.chmod(0o644)
        first.write_bytes(b'negative control')
        expect_rejected('modified payload')
    require(not work.exists(), 'temporary root retained')
    print(json.dumps(dict(package=PACKAGE, sha256=DIGEST, uid=os.getuid(), files=len(files),
                          install_ns=installed-start, verify_ns=checked-installed,
                          mutation_rejected=True, negative_controls=5, cleaned=True)))


if __name__ == '__main__':
    main()
