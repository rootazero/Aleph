#!/usr/bin/env python3
"""Collect offline desktop signature evidence without attempting local consent."""

import argparse
from contextlib import ExitStack
import ctypes as ct
from dataclasses import dataclass
import json
import os
from pathlib import Path
import sys


# Security.framework headers: CSCommon.h, SecStaticCode.h, and SecCode.h.
SEC_CS_UNSIGNED = -67062
SEC_CS_SIGNATURE_FAILED = -67061
SEC_CS_NO_NETWORK_ACCESS = 1 << 29
SEC_CS_CHECK_ALL_ARCHITECTURES = 1 << 0
SEC_CS_CHECK_NESTED_CODE = 1 << 3
SEC_CS_STRICT_VALIDATE = 1 << 4
SEC_CS_SIGNING_INFORMATION = 1 << 1
CS_ADHOC = 0x2
CF_NUMBER_SINT32_TYPE = 3


@dataclass(frozen=True)
class MacSignature:
    status: int
    flags: int | None = None
    has_certificates: bool = False


def _bind(library, name, result_type, *argument_types):
    call = getattr(library, name)
    call.restype = result_type
    call.argtypes = argument_types
    return call


def _read_macos_signature(installation: Path) -> MacSignature:
    path = installation.resolve(strict=True)
    if path.suffix.lower() != '.app' or not path.is_dir():
        raise ValueError('a macOS application bundle is required')

    core = ct.CDLL('/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation')
    security = ct.CDLL('/System/Library/Frameworks/Security.framework/Security')
    ref = ct.c_void_p
    ref_out = ct.POINTER(ref)
    create_url = _bind(core, 'CFURLCreateFromFileSystemRepresentation',
                       ref, ref, ct.c_char_p, ct.c_long, ct.c_ubyte)
    release = _bind(core, 'CFRelease', None, ref)
    get_value = _bind(core, 'CFDictionaryGetValue', ref, ref, ref)
    get_number = _bind(core, 'CFNumberGetValue', ct.c_ubyte, ref, ct.c_long, ref)
    array_count = _bind(core, 'CFArrayGetCount', ct.c_long, ref)
    create_code = _bind(security, 'SecStaticCodeCreateWithPath', ct.c_int32,
                        ref, ct.c_uint32, ref_out)
    check_validity = _bind(security, 'SecStaticCodeCheckValidity', ct.c_int32,
                           ref, ct.c_uint32, ref)
    copy_signing_info = _bind(security, 'SecCodeCopySigningInformation', ct.c_int32,
                              ref, ct.c_uint32, ref_out)

    with ExitStack() as refs:
        encoded_path = os.fsencode(path)
        url = create_url(None, encoded_path, len(encoded_path), True)
        if not url:
            raise ValueError('could not create a file URL')
        refs.callback(release, url)
        code = ref()
        if create_code(url, 0, ct.byref(code)) != 0 or not code:
            raise ValueError('could not open static code')
        refs.callback(release, code)

        validation_flags = (SEC_CS_NO_NETWORK_ACCESS | SEC_CS_CHECK_ALL_ARCHITECTURES
                            | SEC_CS_CHECK_NESTED_CODE | SEC_CS_STRICT_VALIDATE)
        status = check_validity(code, validation_flags, None)
        if status != 0:
            return MacSignature(status)

        # The flags and certificate presence describe a bundle already validated by the OS.
        info = ref()
        if copy_signing_info(code, SEC_CS_SIGNING_INFORMATION, ct.byref(info)) != 0 or not info:
            return MacSignature(status)
        refs.callback(release, info)
        flags_ref = get_value(info, ref.in_dll(security, 'kSecCodeInfoFlags'))
        flags = ct.c_int32()
        if not flags_ref or not get_number(flags_ref, CF_NUMBER_SINT32_TYPE, ct.byref(flags)):
            return MacSignature(status)
        certificates = get_value(info, ref.in_dll(security, 'kSecCodeInfoCertificates'))
        return MacSignature(status, flags.value, bool(certificates and array_count(certificates) > 0))


def probe(installation: str | Path):
    """Return a negative or unknown release verdict from local evidence alone."""
    signature = 'unknown'
    integrity = None
    eligible = None
    status = None
    if sys.platform == 'darwin':
        try:
            observed = _read_macos_signature(Path(installation))
        except (OSError, ValueError, AttributeError, RuntimeError):
            # Keep filesystem and framework diagnostics out of the receipt.
            pass
        else:
            status = observed.status
            if status in (SEC_CS_UNSIGNED, SEC_CS_SIGNATURE_FAILED):
                signature = 'unsigned' if status == SEC_CS_UNSIGNED else 'invalid'
                integrity = eligible = False
            elif status == 0:
                integrity = True
                if observed.flags is not None:
                    ad_hoc = bool(observed.flags & CS_ADHOC)
                    if ad_hoc and not observed.has_certificates:
                        signature = 'ad_hoc'
                        eligible = False
                    elif not ad_hoc and observed.has_certificates:
                        signature = 'certificate_backed'

    return {
        'platform': sys.platform,
        'native_signature': signature,
        'bundle_integrity_verified': integrity,
        'os_status': status,
        'publication_evidence': 'absent',
        'release_eligible': eligible,
        'probe_prompt_attempts': 0,
    }


def main():
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog='Signed publication evidence is outside this offline probe. '
               'A null release verdict means eligibility is unknown.',
    )
    parser.add_argument('installation', type=Path, help='path of the desktop installation to inspect')
    args = parser.parse_args()
    print(json.dumps(probe(args.installation), indent=2))


if __name__ == '__main__':
    main()
