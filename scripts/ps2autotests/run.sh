#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Run every built ps2autotests ELF in `pc-port run` and compare its stdout with the real-PS2 .expected file
# after norm.py (DECISIONS D93). Prints "PASS|FAIL <test> <differing lines>" and a summary.
# usage: scripts/ps2autotests/run.sh <output dir of build.sh> [pc-port binary]
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
out="$1"; bin="${2:-target/release/pc-port}"
mkdir -p "$out/results"
pass=0; fail=0
while IFS= read -r elf; do
  base="${elf%.elf}"; name="${base#"$out"/src/tests/}"; flat="${name//\//_}"
  timeout 300 "$bin" run "$elf" --max-steps 2000000000 >"$out/results/$flat.out" 2>"$out/results/$flat.err"
  python3 -I "$here/norm.py" "$base.expected" >"$out/results/$flat.expected.norm"
  python3 -I "$here/norm.py" "$out/results/$flat.out" >"$out/results/$flat.out.norm"
  if diff -u "$out/results/$flat.expected.norm" "$out/results/$flat.out.norm" >"$out/results/$flat.diff"; then
    echo "PASS $name"; pass=$((pass + 1))
  else
    echo "FAIL $name $(grep -c '^[-+][^-+]' "$out/results/$flat.diff")"; fail=$((fail + 1))
  fi
done < <(find "$out/src/tests" -name '*.elf' | sort)
echo "ps2autotests: $pass passed, $fail failed"
