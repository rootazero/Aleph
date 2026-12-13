"""Shared CLI and receipt output for the read-only native acceptance probes."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import stat


class ReceiptParser(argparse.ArgumentParser):
    def error(self, message):
        self.exit(2, 'ERROR: invalid probe arguments; see --help\n')


def add_modes(parser, self_test_help):
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--self-test', action='store_true', help=self_test_help)
    mode.add_argument('--native', action='store_true', help='record local read-only QA evidence')
    parser.add_argument('--binary', type=Path, help='local executable to identify without running it')
    parser.add_argument('--out', type=Path, help='new directory for the redacted JSON receipt')


def executable_format(executable):
    header = executable.read(64)
    magic = header[:4]
    mach_endianness = {
        b'\xce\xfa\xed\xfe': 'little', b'\xcf\xfa\xed\xfe': 'little',
        b'\xfe\xed\xfa\xce': 'big', b'\xfe\xed\xfa\xcf': 'big',
    }
    if magic in mach_endianness and len(header) >= 32:
        if int.from_bytes(header[12:16], mach_endianness[magic]) == 2:  # MH_EXECUTE
            return 'mach-o'
    if magic in (b'\xca\xfe\xba\xbe', b'\xca\xfe\xba\xbf') and len(header) >= 32:
        # Check a universal binary slice rather than relying on the shared Java magic.
        slice_width = 8 if magic[-1] == 0xbf else 4
        count = int.from_bytes(header[4:8], 'big')
        offset = int.from_bytes(header[16:16 + slice_width], 'big')
        if 1 <= count <= 32 and offset >= 8 + count * (32 if slice_width == 8 else 20):
            executable.seek(offset)
            member = executable.read(32)
            endianness = mach_endianness.get(member[:4])
            if endianness and len(member) == 32 and int.from_bytes(member[12:16], endianness) == 2:
                return 'mach-o'
    if magic == b'\x7fELF' and len(header) >= 52 and header[4] in (1, 2) and header[5] in (1, 2):
        if int.from_bytes(header[16:18], 'little' if header[5] == 1 else 'big') in (2, 3):
            return 'elf'
    if header[:2] == b'MZ' and len(header) == 64:
        offset = int.from_bytes(header[60:64], 'little')
        if offset >= 64:
            executable.seek(offset)
            pe = executable.read(26)
            if len(pe) == 26 and pe[:4] == b'PE\0\0':
                characteristics = int.from_bytes(pe[22:24], 'little')
                if characteristics & 0x0002 and not characteristics & 0x2000:  # Executable, non-DLL.
                    if pe[24:26] in (b'\x0b\x01', b'\x0b\x02'):
                        return 'pe'
    return None


def identify_binary(path):
    evidence = {'status': 'unavailable', 'executed': False}
    try:
        if not path.is_file():
            return evidence
        flags = os.O_RDONLY | getattr(os, 'O_BINARY', 0) | getattr(os, 'O_NONBLOCK', 0)
        with os.fdopen(os.open(path, flags), 'rb') as executable:
            before = os.fstat(executable.fileno())
            if not stat.S_ISREG(before.st_mode):
                return evidence
            kind = executable_format(executable)
            if kind is None or (os.name != 'nt' and not before.st_mode & 0o111):
                return {**evidence, 'status': 'unrecognized_executable'}
            executable.seek(0)
            digest = hashlib.sha256()
            for chunk in iter(lambda: executable.read(1024 * 1024), b''):
                digest.update(chunk)
            after = os.fstat(executable.fileno())
            if (before.st_size, before.st_mtime_ns, before.st_ctime_ns) != (
                after.st_size, after.st_mtime_ns, after.st_ctime_ns,
            ):
                return {**evidence, 'status': 'changed_during_read'}
            return {**evidence, 'status': 'identified', 'format': kind, 'sha256': digest.hexdigest()}
    except (OSError, ValueError, OverflowError):
        return evidence


def write_receipt(parser, out, filename, receipt):
    try:
        out.mkdir(mode=0o700)
        with (out / filename).open('x', encoding='utf-8') as target:
            json.dump(receipt, target, indent=2, sort_keys=True)
            target.write('\n')
    except OSError:
        parser.exit(1, 'ERROR: could not write a receipt to a new output directory\n')
    print(json.dumps(receipt, sort_keys=True))
    return 2
