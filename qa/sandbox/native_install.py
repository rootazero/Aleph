#!/usr/bin/env python3
"""Compare artifact evidence from harmless macOS packages without installing them."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET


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


def inspect_product(workspace, package):
    expanded = workspace / f'{package.stem}-full'
    command(workspace, PKGUTIL, '--expand-full', package, expanded)
    document = ET.parse(expanded / 'Distribution')
    product = document.find('product')
    choice = document.find("choice[@id='fixture'][@selected='true']")
    if product is None or choice is None or document.find("choices-outline/line[@choice='fixture']") is None:
        raise ProbeError(f'{package.name} is missing fixture product metadata')
    selected = {ref.attrib['id'] for ref in choice.findall('pkg-ref')}
    components = {}
    for metadata in expanded.glob('*.pkg/PackageInfo'):
        component = ET.parse(metadata).getroot()
        components[component.attrib['identifier']] = component.attrib['version']
    if selected != components.keys():
        raise ProbeError(f'{package.name} has different selected and embedded component IDs')
    fixture = expanded / COMPONENT
    scripts = ET.parse(fixture / 'PackageInfo').findall('scripts/*')
    if [(script.tag, Path(script.attrib['file']).name) for script in scripts] != [
        ('postinstall', 'postinstall')
    ]:
        raise ProbeError(f'{package.name} is missing the expected postinstall disclosure')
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--self-test', required=True, action='store_true',
                        help='build and inspect temporary macOS packages')
    parser.parse_args()
    try:
        print(json.dumps(run_self_test(), indent=2, sort_keys=True))
    except (ProbeError, OSError, KeyError, ET.ParseError, subprocess.SubprocessError) as error:
        parser.exit(1, f'FAIL: {error}\n')


if __name__ == '__main__':
    main()
