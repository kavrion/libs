#!/usr/bin/env bash
# Regenerate the KMA-M0 demo fixture (`demo.kmod`) from `demo.c`.
#
# The fixture is a small ELF64 ET_REL object that passes the `repos/libs/kma` parser
# and is embedded by the kernel for the KMA-M0 QEMU smoke. Run this script when
# `demo.c`, `make_meta.py` or the ABI constants change; commit the regenerated
# binary together with the source.
#
# Requirements: cc, objcopy and python3. The rest of the workspace needs the
# same toolchain; the output is not intended to be byte-reproducible across
# compiler versions, only for a fixed compiler.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$script_dir"

CC="${CC:-cc}"
OBJCOPY="${OBJCOPY:-objcopy}"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

"$CC" -c -O2 \
  -fno-pic -fno-pie -mcmodel=kernel \
  -fno-stack-protector -fno-asynchronous-unwind-tables \
  -fcf-protection=none -fno-common \
  -o "$tmp/demo.o" demo.c

python3 make_meta.py "$tmp/demo.o" "$tmp/meta.bin" "$tmp/signature.bin"

"$OBJCOPY" \
  --remove-section .comment \
  --remove-section .note.GNU-stack \
  --remove-section .note.gnu.property \
  --remove-section .eh_frame \
  --remove-section .eh_frame_hdr \
  --add-section .kma.meta="$tmp/meta.bin" \
  --add-section .kma.signature="$tmp/signature.bin" \
  --set-section-flags .kma.meta=alloc,readonly \
  --set-section-alignment .text=16 \
  --set-section-alignment .rodata=8 \
  --set-section-alignment .data=8 \
  --set-section-alignment .bss=8 \
  "$tmp/demo.o" demo.kmod

echo "regenerate: wrote $script_dir/demo.kmod"
# KMA-M1: replace the dummy envelope with a real Ed25519 signature using the
# development key compiled into the kernel keyring.
workspace_root="$(cd -- "$script_dir/../../.." && pwd)"
if [[ -f "$workspace_root/scripts/env.sh" ]]; then
  # shellcheck disable=SC1091
  source "$workspace_root/scripts/env.sh"
fi
if command -v cargo >/dev/null 2>&1; then
  (cd "$workspace_root" && cargo xtask kma-sign "$script_dir/demo.kmod")
  cp "$script_dir/demo.kmod" "$script_dir/demo-bad.kmod"
  python3 - "$script_dir/demo-bad.kmod" <<'PY'
import sys
path = sys.argv[1]
data = bytearray(open(path, "rb").read())
data[0x40] ^= 0xFF
open(path, "wb").write(data)
PY
else
  echo "regenerate: cargo not found; signature left as the dummy envelope" >&2
fi
