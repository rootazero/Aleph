#!/usr/bin/env python3
"""Exercise a fixed, data-only Debian transaction in an empty, disposable root."""
import hashlib
import io
import json
import os
from pathlib import Path
import re
import select
import signal
import stat
import sys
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


def check_parent():
    # Embedded workers get a liveness pipe, never command or credential input.
    if sys.argv[0] == '-c' and select.select([0], [], [], 0)[0]:
        raise InterruptedError('owner retired')


def run(*args):
    check_parent()
    until = time.monotonic() + 30
    with subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          start_new_session=True,
                          env={'PATH': '/usr/sbin:/usr/bin:/sbin:/bin', 'LC_ALL': 'C'}) as child:
        try:
            while True:
                check_parent()
                try:
                    data, _ = child.communicate(timeout=0.05)
                    break
                except subprocess.TimeoutExpired:
                    if time.monotonic() >= until:
                        raise
        finally:
            if child.returncode is None:
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                child.wait()
        if child.returncode:
            raise subprocess.CalledProcessError(child.returncode, args)
        return data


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
    return package, payload(package)


def payload(package):
    require(digest(package.read_bytes()) == DIGEST, 'package hash mismatch')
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
    return files


def verify(root, files):
    db = Path('var/lib/dpkg')
    # Fixed Debian 13 inventory for this exact data package in a fresh root.
    expected = {**files,
                db / 'status': '84bbba014122b5aa6ed32ad194ed1afc5c86d14f4658faaf328e159451bc0ad9',
                db / 'info/format': digest(b'1\n'),
                db / f'info/{NAME}.list': '6d58efe23bfd77071e598aad88e14bd3b917094bc31e7946dc6f18add211cd19',
                db / f'info/{NAME}.md5sums': '2d653dce2707d05ab0e4f4e04fcfc992a5465ce3a7845e5e4634ab23716b0161'}
    for name in ('lock', 'lock-frontend', 'status-old', 'triggers/Lock', 'triggers/Unincorp'):
        expected[db / name] = digest(b'')
    modes = {db / 'lock': 0o640, db / 'lock-frontend': 0o640, db / 'triggers/Lock': 0o600}
    directories = {d for p in expected for d in p.parents} | {db / 'updates'}
    actual = {}
    pending = [Path('.')]
    while pending:
        for path in (root / pending.pop()).iterdir():
            rel = path.relative_to(root)
            info = path.lstat()
            require(info.st_uid == os.getuid(), 'changed payload')
            if rel in directories:
                require(stat.S_ISDIR(info.st_mode) and stat.S_IMODE(info.st_mode) == 0o755,
                        'changed payload')
                pending.append(rel)
            else:
                require(rel in expected and stat.S_ISREG(info.st_mode) and info.st_nlink == 1
                        and stat.S_IMODE(info.st_mode) == modes.get(rel, 0o644), 'changed payload')
                actual[rel] = digest(path.read_bytes())
    require(actual == expected and (root / db / 'updates').is_dir(), 'changed payload')
    state = run('/usr/bin/dpkg-query', f'--admindir={root / db}', '-W',
                '-f=${Status} ${Version}', NAME).decode()
    require(state == f'install ok installed {VERSION}', 'package not installed')


def install(package, root):
    import fcntl
    data = package.read_bytes()
    require(digest(data) == DIGEST, 'package hash mismatch')
    fd = os.memfd_create(PACKAGE, os.MFD_CLOEXEC | os.MFD_ALLOW_SEALING)
    with os.fdopen(fd, 'wb') as sealed:
        sealed.write(data)
        sealed.flush()
        fcntl.fcntl(fd, fcntl.F_ADD_SEALS, fcntl.F_SEAL_WRITE | fcntl.F_SEAL_GROW
                    | fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_SEAL)
        root.mkdir()
        db = root / 'var/lib/dpkg'
        db.mkdir(parents=True)
        (db / 'status').touch()
        run('/usr/bin/dpkg', f'--root={root}', '--force-not-root',
            f'--log={root.parent}/install.log', '--install', f'/proc/{os.getpid()}/fd/{fd}')


def transaction(action):
    check_parent()
    require(os.getuid() == os.geteuid() != 0, 'requires an unprivileged user')
    os.umask(0o022)
    work = Path.cwd()
    require(work.stat().st_uid == os.getuid() and stat.S_IMODE(work.stat().st_mode) == 0o700,
            'private directory required')
    if action == 'stage':
        stage(work)
    elif action == 'install':
        install(work / PACKAGE, work / 'root')
    elif action == 'observe':
        files = payload(work / PACKAGE)
        verify(work / 'root', files)
    else:
        raise ValueError('unknown operation')


def main():
    require(os.getuid() == os.geteuid() != 0, 'requires an unprivileged user')
    os.umask(0o022)
    with tempfile.TemporaryDirectory(prefix='aleph-install-') as temp:
        work = Path(temp)
        package, files = stage(work)
        root = work / 'root'
        db = root / 'var/lib/dpkg'
        start = time.monotonic_ns()
        install(package, root)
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

        stray = db / 'unexpected'
        stray.write_text('unexpected')
        stray.chmod(0o755)
        expect_rejected('unexpected executable in dpkg database')
        stray.unlink()
        listing = db / f'info/{NAME}.list'
        original = listing.read_bytes()
        listing.write_bytes(b'')
        expect_rejected('modified dpkg inventory')
        listing.write_bytes(original)
        verify(root, files)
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
                          mutation_rejected=True, negative_controls=7, cleaned=True)))


if __name__ == '__main__':
    if len(sys.argv) == 1:
        main()
    elif sys.argv[0] == '-c' and len(sys.argv) == 2:
        transaction(sys.argv[1])
    else:
        raise SystemExit(2)
