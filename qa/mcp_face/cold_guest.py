#!/usr/bin/env python3
"""Generate the cold_wasm stage's minimal Extism guest without a compiler."""
import argparse
from pathlib import Path


def leb128(value, *, signed=False):
    encoded = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if not value and (not signed or byte < 0x40):
            encoded.append(byte)
            return bytes(encoded)
        encoded.append(byte | 0x80)


def wasm_name(name):
    data = name.encode("ascii")
    return leb128(len(data)) + data


def section(section_id, data):
    return bytes([section_id]) + leb128(len(data)) + data


def guest_module():
    payload = b'{"success":true,"result":"cold-probe-ok","error":null}'
    types = (
        b"\x04"                      # Four function types.
        b"\x60\x01\x7e\x01\x7e"     # alloc(i64) -> i64
        b"\x60\x02\x7e\x7f\x00"     # store_u8(i64, i32)
        b"\x60\x02\x7e\x7e\x00"     # output_set(i64, i64)
        b"\x60\x00\x01\x7f"         # handler() -> i32
    )
    imports = bytearray(b"\x03")
    for type_index, name in enumerate(("alloc", "store_u8", "output_set")):
        imports.extend(wasm_name("extism:host/env") + wasm_name(name))
        imports.extend(bytes([0, type_index]))  # Function import and type index.

    # Use one i64 local for the host-allocated pointer, then write the payload.
    body = bytearray(b"\x01\x01\x7e\x42")  # One i64 local; i64.const
    size = leb128(len(payload), signed=True)
    body.extend(size + b"\x10\x00\x21\x00")  # call alloc; local.set 0
    for offset, byte in enumerate(payload):
        body.extend(b"\x20\x00\x42" + leb128(offset, signed=True))  # local.get 0; i64.const offset
        body.extend(b"\x7c\x41" + leb128(byte, signed=True))  # i64.add; i32.const byte
        body.extend(b"\x10\x01")  # call store_u8
    body.extend(b"\x20\x00\x42" + size)  # local.get 0; i64.const size
    body.extend(b"\x10\x02\x41\x00\x0b")  # call output_set; i32.const 0; end

    return (
        b"\0asm\x01\0\0\0"
        + section(1, types)
        + section(2, imports)
        + section(3, b"\x01\x03")  # One local function of type 3.
        + section(7, b"\x01" + wasm_name("handler") + b"\x00\x03")  # Export function 3.
        + section(10, b"\x01" + leb128(len(body)) + body)
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.parse_args().output.write_bytes(guest_module())
