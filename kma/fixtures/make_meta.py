#!/usr/bin/env python3
"""Generate the `.kma.meta` and `.kma.signature` payloads for the demo module.

The layout is the v1 header documented in
`kernel-meta/docs/24-abi-modulos-kavrion.md` (100 bytes, little-endian) and in
`repos/libs/kma/README.md`. This is an M0 development fixture: the signature is a
dummy envelope and no cryptography is performed. KMA-M1 replaces this helper
with the real `kavrion-module` tooling.

Usage:
    python3 make_meta.py OBJECT META_OUT SIGNATURE_OUT [NAME] [VERSION] [DESCRIPTION]
        [--depends NAME:REQUIREMENT ...]

The build id is the SHA-256 of the pre-objcopy object. The final `.kmod` is a
reproducible artifact for a fixed compiler and object hash; the smoke only
depends on the ABI, the vermagic and the module contents.
"""

import hashlib
import struct
import sys
from pathlib import Path

MAGIC = b"KMA\0KMA\0"
META_VERSION = 1
HEADER_LEN = 100
ABI_MAJOR = 1
ABI_MINOR = 0
# Keep in sync with kernel_core::kma::KMA_M0_VERMAGIC.
VERMAGIC = 0x4B4D4130
FLAGS = 0

NAME = b"kma-demo"
VERSION = b"0.1.0"
LICENSE = b"GPL-3.0-or-later"
AUTHOR = b"Kavrion"
DESCRIPTION = b"KMA-M0 demo module"


def put_u16(buffer: bytearray, offset: int, value: int) -> None:
    buffer[offset : offset + 2] = struct.pack("<H", value)


def put_u32(buffer: bytearray, offset: int, value: int) -> None:
    buffer[offset : offset + 4] = struct.pack("<I", value)


def build_meta(
    build_id: bytes,
    name: bytes = NAME,
    version: bytes = VERSION,
    description: bytes = DESCRIPTION,
    dependencies: list[tuple[bytes, bytes]] | None = None,
) -> bytes:
    dependencies = dependencies or []
    dep_base = HEADER_LEN
    strings_base = dep_base + len(dependencies) * 12
    strings = bytearray()
    offsets = {}

    for key, value in (
        ("name", name),
        ("version", version),
        ("license", LICENSE),
        ("author", AUTHOR),
        ("description", description),
    ):
        offsets[key] = (strings_base + len(strings), len(value))
        strings.extend(value)

    buffer = bytearray(strings_base + len(strings))
    for index, (dep_name, dep_range) in enumerate(dependencies):
        entry = dep_base + index * 12
        name_off = strings_base + len(strings)
        strings.extend(dep_name)
        range_off = strings_base + len(strings)
        strings.extend(dep_range)
        buffer[entry : entry + 12] = struct.pack(
            "<IIHH", name_off, range_off, len(dep_name), len(dep_range)
        )

    buffer[0:8] = MAGIC
    put_u16(buffer, 8, META_VERSION)
    put_u16(buffer, 10, HEADER_LEN)
    put_u16(buffer, 12, ABI_MAJOR)
    put_u16(buffer, 14, ABI_MINOR)
    put_u32(buffer, 16, FLAGS)
    put_u32(buffer, 20, offsets["name"][0])
    put_u32(buffer, 24, offsets["version"][0])
    put_u32(buffer, 28, offsets["license"][0])
    put_u32(buffer, 32, offsets["author"][0])
    put_u32(buffer, 36, offsets["description"][0])
    put_u32(buffer, 40, dep_base if dependencies else 0)  # depends_off
    put_u32(buffer, 44, 0)  # params_off
    put_u16(buffer, 48, offsets["name"][1])
    put_u16(buffer, 50, offsets["version"][1])
    put_u16(buffer, 52, offsets["license"][1])
    put_u16(buffer, 54, offsets["author"][1])
    put_u16(buffer, 56, offsets["description"][1])
    put_u16(buffer, 58, len(dependencies))  # depends_len
    put_u16(buffer, 60, 0)  # params_len
    put_u16(buffer, 62, 0)  # reserved
    buffer[64:96] = build_id
    put_u32(buffer, 96, VERMAGIC)
    buffer[strings_base:] = strings
    return bytes(buffer)


def main(argv: list[str]) -> int:
    positional: list[str] = []
    dependencies: list[tuple[bytes, bytes]] = []
    index = 1
    while index < len(argv):
        argument = argv[index]
        if argument == "--depends":
            index += 1
            if index >= len(argv):
                print("--depends needs NAME:REQUIREMENT", file=sys.stderr)
                return 2
            name, separator, requirement = argv[index].partition(":")
            if not separator or not name or not requirement:
                print("--depends needs NAME:REQUIREMENT", file=sys.stderr)
                return 2
            dependencies.append((name.encode(), requirement.encode()))
        else:
            positional.append(argument)
        index += 1

    if not 3 <= len(positional) <= 6:
        print(
            "usage: python3 make_meta.py OBJECT META_OUT SIGNATURE_OUT"
            " [NAME] [VERSION] [DESCRIPTION] [--depends NAME:REQUIREMENT ...]",
            file=sys.stderr,
        )
        return 2

    object_path = Path(positional[0])
    meta_path = Path(positional[1])
    signature_path = Path(positional[2])
    name = positional[3].encode() if len(positional) > 3 else NAME
    version = positional[4].encode() if len(positional) > 4 else VERSION
    description = positional[5].encode() if len(positional) > 5 else DESCRIPTION

    object_bytes = object_path.read_bytes()
    build_id = hashlib.sha256(object_bytes).digest()

    meta_path.write_bytes(
        build_meta(build_id, name, version, description, dependencies)
    )
    # 64-byte placeholder Ed25519 signature + 16-byte key id. KMA-M1 replaces
    # both with `cargo xtask kma-sign` after regenerate.sh builds the fixture.
    signature_path.write_bytes(bytes([0x5A]) * 64 + bytes([0xA5]) * 16)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
