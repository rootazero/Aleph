"""Check native key prerequisites without creating, listing or using keys."""
import ctypes
import os
from pathlib import Path
import stat
import subprocess
import sys

from native_receipt import ReceiptParser, identify_binary, write_receipt


MAC_CHECK = '''
import CryptoKit
import LocalAuthentication
let context = LAContext()
let available = context.canEvaluatePolicy(.deviceOwnerAuthentication, error: nil)
print(SecureEnclave.isAvailable ? 1 : 0, available ? 1 : 0)
'''


def platform_hardware(api):
    # This is the same provider and hardware bit required by Windows enrollment.
    provider = ctypes.c_void_p()
    if api.NCryptOpenStorageProvider(ctypes.byref(provider), 'Microsoft Platform Crypto Provider', 0) or not provider.value:
        return None
    try:
        flags, written = ctypes.c_uint32(), ctypes.c_uint32()
        size = ctypes.sizeof(flags)
        status = api.NCryptGetProperty(provider, 'Impl Type', ctypes.byref(flags), size, ctypes.byref(written), 0)
        if status or written.value != size:
            return None
        return bool(flags.value & 1)
    finally:
        api.NCryptFreeObject(provider)


def present(path, expected):
    try:
        return expected(Path(path).lstat().st_mode)
    except FileNotFoundError:
        return False
    except OSError:
        return None


def observe(platform):
    if platform == 'linux':
        return {
            'tpm_device': present('/dev/tpmrm0', stat.S_ISCHR),
            'broker_image': present('/opt/Aleph/aleph-shell-identity', stat.S_ISREG),
            'broker_unit': present('/usr/lib/systemd/system/aleph-shell-identity.service', stat.S_ISREG),
        }
    if platform == 'win32':
        try:
            hardware = platform_hardware(ctypes.WinDLL('ncrypt.dll', winmode=0x800))
        except (OSError, AttributeError):
            hardware = None
        return {'platform_crypto_provider_hardware': hardware}
    if platform == 'darwin':
        enclave = authentication = None
        try:
            result = subprocess.run(
                ['/usr/bin/swift', '-e', MAC_CHECK], stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=60,
                env={**os.environ, 'PATH': '/usr/bin:/bin'},
            )
            if result.returncode == 0 and result.stdout.strip() in (b'0 0', b'0 1', b'1 0', b'1 1'):
                enclave, authentication = (item == b'1' for item in result.stdout.split())
        except (OSError, subprocess.TimeoutExpired):
            pass
        return {'secure_enclave': enclave, 'owner_auth_available': authentication}
    return {}


def main(argv=None):
    parser = ReceiptParser(description=__doc__)
    parser.add_argument('--native', action='store_true', required=True)
    parser.add_argument('--binary', required=True, type=Path, help='identify a local executable without running it')
    parser.add_argument('--out', required=True, type=Path, help='new directory for the receipt')
    args = parser.parse_args(argv)
    return write_receipt(parser, args.out, 'native-key.json', {
        'platform': sys.platform,
        'acceptance': 'unverifiable',
        'binary': identify_binary(args.binary),
        'observation': observe(sys.platform),
        'missing_evidence': [
            'verified_official_release_and_live_peers',
            'bound_operator_and_purpose_specific_consent',
            'independent_protected_consumer_readback',
            'revocation_rotation_and_no_plaintext_fallback',
        ],
    })


if __name__ == '__main__':
    sys.exit(main())
