#!/usr/bin/env python3
"""Compare artifact evidence from harmless macOS packages without installing them."""

import hashlib
import json
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET

from native_receipt import ReceiptParser, add_modes, identify_binary, write_receipt


PRODUCT_ID = 'org.aleph.qa.native-install'
COMPONENT_ID = f'{PRODUCT_ID}.fixture'
DEPENDENCY_ID = f'{PRODUCT_ID}.dependency'
VERSION = '1.0'
COMPONENT = 'fixture.pkg'
DEPENDENCY = 'dependency.pkg'
PAYLOAD = Path('var/tmp/aleph-native-install-qa/payload.txt')
ORIGINAL_PAYLOAD = b'Aleph QA fixture A\n'
CHANGED_PAYLOAD = b'Aleph QA fixture B\n'
ORIGINAL_SCRIPT = b'#!/bin/sh\n# Aleph QA fixture A\nexit 0\n'
CHANGED_SCRIPT = b'#!/bin/sh\n# Aleph QA fixture B\nexit 0\n'
PKGBUILD = '/usr/bin/pkgbuild'
PRODUCTBUILD = '/usr/bin/productbuild'
PKGUTIL = '/usr/sbin/pkgutil'


class ProbeError(Exception):
    pass


def command(workspace, *args, expected_status=0):
    result = subprocess.run(
        args, cwd=workspace,
        env={
            'HOME': str(workspace), 'TMPDIR': str(workspace),
            'PATH': '/usr/bin:/bin:/usr/sbin:/sbin', 'LC_ALL': 'C',
        },
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        text=True, timeout=30, check=False,
    )
    if result.returncode != expected_status:
        raise ProbeError(
            f'{Path(args[0]).name} {args[1]} returned {result.returncode}, '
            f'expected {expected_status}: {result.stdout.strip()}'
        )
    return result.stdout


def build_component(workspace, name, payload):
    fixture = workspace / name
    payload_file = fixture / 'root' / PAYLOAD
    payload_file.parent.mkdir(parents=True)
    payload_file.write_bytes(payload)
    scripts = fixture / 'scripts'
    scripts.mkdir()
    script = scripts / 'postinstall'
    script.write_bytes(ORIGINAL_SCRIPT)
    script.chmod(0o755)
    package = fixture / COMPONENT
    command(workspace, PKGBUILD, '--root', fixture / 'root', '--scripts', scripts,
            '--identifier', COMPONENT_ID, '--version', VERSION, '--install-location', '/', package)
    return package


def build_product(workspace, name, components):
    distribution = workspace / f'{name}.xml'
    document = ET.Element('installer-gui-script', minSpecVersion='2')
    ET.SubElement(document, 'title').text = 'Aleph QA fixture'
    ET.SubElement(document, 'product', id=PRODUCT_ID, version=VERSION)
    ET.SubElement(document, 'options', customize='never')
    outline = ET.SubElement(document, 'choices-outline')
    ET.SubElement(outline, 'line', choice='fixture')
    choice = ET.SubElement(document, 'choice', id='fixture', visible='false', selected='true')
    for identifier, filename in components.items():
        ET.SubElement(choice, 'pkg-ref', id=identifier)
        ET.SubElement(document, 'pkg-ref', id=identifier, version=VERSION).text = filename
    ET.ElementTree(document).write(distribution, encoding='utf-8', xml_declaration=True)
    package = workspace / f'{name}.pkg'
    command(workspace, PRODUCTBUILD, '--distribution', distribution, '--package-path',
            workspace / 'original', package)
    return package


def sha256(contents):
    return hashlib.sha256(contents).hexdigest()


def fixed_inventory(target, expected_digest):
    """Check fixture bytes without making a platform trust or execution claim."""
    if not re.fullmatch('[0-9a-f]{64}', expected_digest):
        return 'unknown'
    try:
        target.lstat()
    except FileNotFoundError:
        return 'absent'
    except OSError:
        return 'unknown'
    try:
        if target.is_symlink() or not target.is_file():
            return 'unknown'
        digest = hashlib.sha256()
        with target.open('rb') as stream:
            for chunk in iter(lambda: stream.read(65536), b''):
                digest.update(chunk)
        return 'digest-match' if digest.hexdigest() == expected_digest else 'unknown'
    except OSError:
        return 'unknown'


def inspect_product(workspace, package):
    expanded = workspace / f'{package.stem}-full'
    command(workspace, PKGUTIL, '--expand-full', package, expanded)
    document = ET.parse(expanded / 'Distribution')
    product = document.find('product')
    choice = document.find("choice[@id='fixture'][@selected='true']")
    if product is None or choice is None or document.find("choices-outline/line[@choice='fixture']") is None:
        raise ProbeError(f'{package.name} is missing fixture product metadata')
    selected = [ref.attrib['id'] for ref in choice.findall('pkg-ref')]
    references = [
        (ref.attrib['id'], ref.attrib.get('version'), ref.text.strip())
        for ref in document.findall('pkg-ref') if ref.text and ref.text.strip()
    ]
    components = {}
    embedded = []
    for metadata in expanded.glob('*.pkg/PackageInfo'):
        component = ET.parse(metadata).getroot()
        identifier, version = component.attrib['identifier'], component.attrib['version']
        if identifier in components:
            raise ProbeError(f'{package.name} has duplicate embedded component IDs')
        components[identifier] = version
        embedded.append((identifier, version, f'#{metadata.parent.name}'))
        if metadata.parent.name == COMPONENT:
            if (component.get('install-location'), component.get('auth')) != ('/', 'root'):
                raise ProbeError(f'{package.name} changed the expected target or privileges')
            scripts = [(script.tag, script.get('file')) for script in component.findall('scripts/*')]
            if scripts != [('postinstall', './postinstall')]:
                raise ProbeError(f'{package.name} is missing the expected postinstall disclosure')
        elif component.find('scripts/*') is not None or (metadata.parent / 'Scripts').exists():
            raise ProbeError(f'{package.name} contains dependency scripts')
    if sorted(selected) != sorted(components) or len(references) != len(embedded) or (
        set(references) != set(embedded)
    ):
        raise ProbeError(f'{package.name} has inconsistent component references')
    fixture = expanded / COMPONENT
    return {
        'product_id': product.attrib['id'],
        'version': product.attrib['version'],
        'component_versions': components,
        'payload_sha256': sha256((fixture / 'Payload' / PAYLOAD).read_bytes()),
        'postinstall_sha256': sha256((fixture / 'Scripts' / 'postinstall').read_bytes()),
        'archive_sha256': sha256(package.read_bytes()),
    }


def run_self_test():
    if sys.platform != 'darwin':
        raise ProbeError('the self-test requires macOS native package tools')
    with tempfile.TemporaryDirectory(prefix='aleph-native-install-', dir='/private/tmp') as tmp:
        workspace = Path(tmp)
        build_component(workspace, 'original', ORIGINAL_PAYLOAD)
        baseline = build_product(workspace, 'baseline', {COMPONENT_ID: COMPONENT})
        signature = command(workspace, PKGUTIL, '--check-signature', baseline, expected_status=1)
        if 'Status: no signature' not in {line.strip() for line in signature.splitlines()}:
            raise ProbeError(f'pkgutil did not report an unsigned package: {signature.strip()}')
        original = inspect_product(workspace, baseline)
        expected = {
            'product_id': PRODUCT_ID,
            'version': VERSION,
            'component_versions': {COMPONENT_ID: VERSION},
            'payload_sha256': sha256(ORIGINAL_PAYLOAD),
            'postinstall_sha256': sha256(ORIGINAL_SCRIPT),
        }
        if any(original[field] != value for field, value in expected.items()):
            raise ProbeError(f'baseline does not contain the expected fixture: {original}')

        # Replace only the native Payload archive, preserving the original package metadata.
        replacement = build_component(workspace, 'replacement', CHANGED_PAYLOAD)
        replacement_expanded = workspace / 'replacement-expanded'
        command(workspace, PKGUTIL, '--expand', replacement, replacement_expanded)
        tampered_tree = workspace / 'tampered-expanded'
        command(workspace, PKGUTIL, '--expand', baseline, tampered_tree)
        shutil.copyfile(replacement_expanded / 'Payload', tampered_tree / COMPONENT / 'Payload')
        tampered = workspace / 'tampered.pkg'
        command(workspace, PKGUTIL, '--flatten', tampered_tree, tampered)

        script_tree = workspace / 'changed-script-expanded'
        command(workspace, PKGUTIL, '--expand', baseline, script_tree)
        (script_tree / COMPONENT / 'Scripts' / 'postinstall').write_bytes(CHANGED_SCRIPT)
        changed_script = workspace / 'changed-script.pkg'
        command(workspace, PKGUTIL, '--flatten', script_tree, changed_script)

        command(workspace, PKGBUILD, '--nopayload', '--identifier', DEPENDENCY_ID,
                '--version', VERSION, workspace / 'original' / DEPENDENCY)
        added_dependency = build_product(workspace, 'added-dependency', {
            COMPONENT_ID: COMPONENT, DEPENDENCY_ID: DEPENDENCY,
        })

        variants = {}
        for package, field, changed_value in (
            (tampered, 'payload_sha256', sha256(CHANGED_PAYLOAD)),
            (changed_script, 'postinstall_sha256', sha256(CHANGED_SCRIPT)),
            (added_dependency, 'component_versions', {COMPONENT_ID: VERSION, DEPENDENCY_ID: VERSION}),
        ):
            evidence = inspect_product(workspace, package)
            if any(evidence[key] != value for key, value in {**expected, field: changed_value}.items()):
                raise ProbeError(f'{package.name} does not isolate the intended change: {evidence}')
            if evidence['archive_sha256'] == original['archive_sha256']:
                raise ProbeError(f'{package.name} unexpectedly matches the original archive SHA-256')
            variants[package.stem] = evidence

        return {
            'scope': 'macOS package evidence only',
            'native_signature': {'exit_code': 1, 'status': 'no signature'},
            'baseline': original,
            'variants': variants,
        }


def query_package(*args):
    result = subprocess.run(
        args, env={'LC_ALL': 'C'}, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=10, check=False,
    )
    if result.returncode:
        raise ProbeError('package query failed')
    return result.stdout


def windows_msi_versions(product):
    import winreg

    key_path = r'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall' + '\\' + product
    versions = []
    for view in (winreg.KEY_WOW64_32KEY, winreg.KEY_WOW64_64KEY):
        try:
            key = winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, key_path, 0, winreg.KEY_READ | view)
        except FileNotFoundError:
            continue
        with key:
            marker = winreg.QueryValueEx(key, 'WindowsInstaller')
            version, kind = winreg.QueryValueEx(key, 'DisplayVersion')
            if marker != (1, winreg.REG_DWORD) or kind != winreg.REG_SZ:
                raise ValueError('invalid MSI registry values')
            versions.append(version)
    return versions


PACKAGE_ID = {
    'darwin': r'[A-Za-z0-9][A-Za-z0-9.-]{0,254}',
    'linux': r'[a-z0-9][a-z0-9+.-]{1,119}(?::[a-z0-9][a-z0-9-]{0,31})?',
    'win32': r'\{[0-9A-Fa-f]{8}(?:-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}\}',
}
VERSION_TEXT = r'[A-Za-z0-9][A-Za-z0-9.:+~_-]{0,127}'
DPKG_FORMAT = '--showformat=${Status}\t${Package}\t${Architecture}\t${Version}\n'


def observe_version(platform, package, version):
    if platform not in PACKAGE_ID:
        return 'unsupported_platform'
    if not re.fullmatch(PACKAGE_ID[platform], package) or not re.fullmatch(VERSION_TEXT, version):
        return 'invalid_target'
    try:
        if platform == 'win32':
            versions = windows_msi_versions(package.upper())
            if not versions:
                return 'package_not_installed'
            if len(versions) != 1:
                return 'ambiguous_package_record'
            actual = versions[0]
        elif platform == 'darwin':
            data = query_package(PKGUTIL, '--volume', '/', '--pkg-info-plist', package)
            if len(data) > 16384:
                return 'invalid_package_record'
            record = plistlib.loads(data)
            if not isinstance(record, dict) or not isinstance(record.get('pkgid'), str):
                return 'invalid_package_record'
            volume = record.get('volume')
            if not isinstance(volume, str) or not volume:
                return 'invalid_package_record'
            if volume != '/':
                return 'volume_mismatch'
            if record['pkgid'] != package:
                return 'package_mismatch'
            actual = record.get('pkg-version')
        else:
            data = query_package('/usr/bin/dpkg-query', '--admindir=/var/lib/dpkg',
                                 '--show', DPKG_FORMAT, '--', package)
            if len(data) > 16384 or data.count(b'\n') != 1 or not data.endswith(b'\n'):
                return 'invalid_package_record'
            state, name, arch, actual = data[:-1].decode('ascii').split('\t')
            status = state.split()
            if len(status) != 3 or not re.fullmatch(r'[a-z0-9][a-z0-9-]{0,31}', arch):
                return 'invalid_package_record'
            observed_package = f'{name}:{arch}' if ':' in package else name
            if observed_package != package:
                return 'package_mismatch'
            if status[1:] != ['ok', 'installed']:
                return 'package_not_installed'
    except (OSError, ProbeError, subprocess.SubprocessError):
        return 'query_failed'
    except (ValueError, plistlib.InvalidFileException, ET.ParseError, RecursionError):
        return 'invalid_package_record'
    if not isinstance(actual, str) or not re.fullmatch(VERSION_TEXT, actual):
        return 'invalid_package_record'
    return 'version_matches' if actual == version else 'version_mismatch'


def main(argv=None):
    parser = ReceiptParser(description=__doc__)
    add_modes(parser, 'build and inspect temporary macOS packages')
    parser.add_argument('--package', help='pkg receipt ID, Debian package name, or MSI product GUID')
    parser.add_argument('--version', help='exact expected installed version')
    args = parser.parse_args(argv)
    native_args = (args.binary, args.out, args.package, args.version)
    if args.native:
        if args.binary is None or args.out is None or (args.package is None) != (args.version is None):
            parser.error('invalid native arguments')
        return write_receipt(parser, args.out, 'native-install.json', {
            'platform': sys.platform,
            'acceptance': 'unverifiable',
            'binary': identify_binary(args.binary),
            'observation': 'target_not_supplied' if args.package is None else observe_version(
                sys.platform, args.package, args.version,
            ),
            'missing_evidence': [
                'verified_official_release_and_live_peers',
                'approved_immutable_transaction_and_os_consent',
                'bound_one_use_commit_refusal_revocation_and_no_duplicate_install',
            ],
        })
    if any(arg is not None for arg in native_args):
        parser.error('unexpected self-test arguments')
    try:
        print(json.dumps(run_self_test(), indent=2, sort_keys=True))
    except (ProbeError, OSError, KeyError, ET.ParseError, subprocess.SubprocessError) as error:
        parser.exit(1, f'FAIL: {error}\n')
    return 0


if __name__ == '__main__':
    sys.exit(main())
