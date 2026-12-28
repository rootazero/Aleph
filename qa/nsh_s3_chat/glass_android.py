"""Check an already running isolated API 36 ARM64 emulator before capture."""
import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess


def preflight(env, avd, serial):
    sdk = Path(env.get('ANDROID_HOME', ''))
    if not sdk.is_absolute() or not sdk.is_dir():
        raise ValueError('Missing ANDROID_HOME')
    suffix = '.exe' if os.name == 'nt' else ''
    for name in ('platform-tools/adb' + suffix, 'emulator/emulator' + suffix):
        found = shutil.which(Path(name).name, path=env.get('PATH', ''))
        if not found or Path(found).resolve() != (sdk / name).resolve():
            raise ValueError(f'PATH must select {sdk / name}')
    image = sdk / 'system-images/android-36/google_apis/arm64-v8a/system.img'
    if not image.is_file():
        raise ValueError(f'Missing {image}')
    if not re.fullmatch(r'emulator-\d+', serial) or env.get('ANDROID_SERIAL') != serial:
        raise ValueError('Unexpected Android serial')
    server = env.get('ADB_SERVER_SOCKET', '')
    if (not re.fullmatch(r'tcp:[1-9]\d{0,4}', server) or server == 'tcp:5037'
            or not 1024 <= int(server[4:]) <= 65535):
        raise ValueError('Set a dedicated ADB_SERVER_SOCKET')
    root = Path(env.get('ANDROID_AVD_HOME', ''))
    if not root.is_absolute() or not re.fullmatch(r'[\w.-]+', avd):
        raise ValueError('Invalid AVD directory or name')
    ini, folder = root / f'{avd}.ini', root / f'{avd}.avd'
    if (not ini.is_file() or not folder.is_dir() or folder.is_symlink()
            or f'path={folder}' not in ini.read_text().splitlines()):
        raise ValueError('AVD path mismatch')
    result = subprocess.run([sdk / ('platform-tools/adb' + suffix), '-s', serial, 'emu', 'avd', 'name'],
                            env=env, capture_output=True, text=True, timeout=10, check=True)
    if result.stdout.splitlines() != [avd, 'OK']:
        raise ValueError('Running AVD mismatch')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--avd', required=True)
    parser.add_argument('--serial', required=True)
    args = parser.parse_args()
    preflight(os.environ, args.avd, args.serial)
    print(f'Checked {args.serial} ({args.avd})')
