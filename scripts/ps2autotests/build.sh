#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Build the ps2autotests EE tests FROM SOURCE with the open ps2dev toolchain in Docker (DECISIONS D93).
# usage: scripts/ps2autotests/build.sh <ps2autotests checkout> <output dir>
# The checkout is copied to <output dir>/src, patched there (port.py) and built offline (--network none).
# The prebuilt .elf files of the upstream repository are deleted from the copy and never run (CLAUDE.md rule 4).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
src="$1"; out="$2"
# ps2dev/ps2dev:v1.1 = gcc 3.2.3 + ps2sdk of 2020; pinned by digest.
IMAGE="${PS2DEV_IMAGE:-ps2dev/ps2dev@sha256:5145529beab551bed561442094711211d467299c88054470e3d2d1c05b90a442}"
mkdir -p "$out"
rm -rf "$out/src"
cp -r "$src" "$out/src"
rm -rf "$out/src/.git"
find "$out/src" -name '*.elf' -delete
find "$out/src" -name '*.irx' -delete
python3 -I "$here/port.py" "$out/src"
VU="../assemble/block.cpp ../assemble/ops.cpp ../test_runner.cpp"
# dir | targets | extra sources | extra libs  (from each directory's Makefile)
SUITES=(
  "cpu/ee|alu branch branchdelay lsu lsudelay muldiv||"
  "cpu/ee_fpu|arithmetic branch branchdelay compare convert fcr muldiv sqrt transfer||"
  "cpu/ee_simd|arithmetic compare funnel logic muldiv shuffle||"
  "cpu/vu0_macro|transfer integer|shared.cpp|"
  "cpu/ee_cop0|performance||"
  "vu/upper|clip|$VU|-lg"
  "vu/lower|branch efu fdivdelay integer random|$VU|-lg"
  "kernel/ee/interrupt|dmac_order intc_order||"
  "kernel/ee/thread|delete exit resume sleep stat suspend terminate wakeup||"
  "memory/ee|default||-lg"
  "dma/dmac|cpcond tagintr|../dmatags.cpp ../dmasend.cpp|-lg -ldma"
  "dma/spr|chain interleave normal|../dmatags.cpp ../dmasend.cpp|-lg -ldma"
  "dma/vif|basic intstall mskpath3 stcycl stmod unpack|emit_vifcode.cpp ../dmatags.cpp ../dmasend.cpp|-lg -ldma"
)
status=0
for s in "${SUITES[@]}"; do
  IFS='|' read -r dir targets extra libs <<<"$s"
  docker run --rm --network none -v "$(cd "$out/src" && pwd)":/src -v "$here/inner-build.sh":/inner-build.sh:ro \
    "$IMAGE" sh /inner-build.sh "$dir" "$targets" "$extra" "$libs" 2>&1 | grep -E '^(built|FAILED)' || status=1
done
exit $status
