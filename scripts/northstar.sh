#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# North-star progress test (DECISIONS D28/D29): run a PS2 ELF with the
# reference interpreter and report how far it gets and why it stopped.
# The stop point is the next task. Works with an installed pc-port (rpm/deb/msi/...)
# or, inside the repo, with `cargo run --release`.
#
# Usage: scripts/northstar.sh <file.elf> [MAX_STEPS]   (default 200000000)
set -euo pipefail
ELF="$1"; MAX="${2:-200000000}"
if command -v pc-port >/dev/null 2>&1 && [ -z "${PCPORT_FROM_SOURCE:-}" ]; then PCP=(pc-port)
else PCP=(cargo run -q --release -p pc-port --); fi
OUT=$("${PCP[@]}" --json run "$ELF" --max-steps "$MAX" 2>/dev/null || true)
python3 -I - "$ELF" "$OUT" <<'PY'
import json, struct, sys
elf, out = sys.argv[1], sys.argv[2]
r = json.loads(out)
print(f"instructions executed : {r['steps']:,}")
print(f"outcome               : {r['outcome']}")
print(f"pc at stop            : {r.get('pc', '?')}")
for u in r["unimplemented_syscalls"][:20]:
    print(f"unimplemented syscall : {u['syscall']} (first at {u['first_pc']}, {u['count']}x)")
for c in r.get("unimplemented_rpc_calls", [])[:20]:
    print(f"unimplemented IOP RPC : server {c['server']} function {c['function']} ({c['count']}x)")
mods = r.get("iop_modules", {}).get("modules", [])
if mods:
    print(f"IOP modules (HLE)     : {len(mods)}: " + ", ".join(repr(m['name']) for m in mods[:20]))
print(f"EE thread switches    : {r.get('thread_switches', 0)}; VSyncs: {r.get('vblanks', 0)}")
for f in r.get("file_opens", {}).get("files", [])[:20]:
    print(f"FILEIO open (HLE)     : {f['path']!r} -> {f['result']}")
for d in r.get("dma", []):
    print(f"DMA channel {d['channel']:<12}: {d['transfers']} transfers, {d['qwords']} qwords")
for p in r.get("library_hle", []):
    print(f"library HLE stub      : {p['function']} at {p['entry']}")
g = r.get("gs", {})
print(f"GS primitives drawn   : {g.get('prims_drawn')}; frame: {g.get('frame')}")
for c in r.get("unknown_iop_commands", [])[:20]:
    print(f"unknown IOP command   : {c['cid']} ({c['count']}x)")
# Show the instruction word at the stop pc (ELF32 LE, first PT_LOAD segments).
if "at pc " in r["outcome"]:
    pc = int(r["outcome"].split("at pc ")[1], 16)
    b = open(elf, "rb").read()
    phoff, = struct.unpack_from("<I", b, 28); phnum, = struct.unpack_from("<H", b, 44)
    for i in range(phnum):
        t, off, va, _, fs = struct.unpack_from("<IIIII", b, phoff + 32 * i)
        if t == 1 and va <= pc < va + fs:
            w, = struct.unpack_from("<I", b, off + pc - va)
            print(f"stop instruction      : {w:#010x} (opcode {w >> 26:#04x})")
PY
