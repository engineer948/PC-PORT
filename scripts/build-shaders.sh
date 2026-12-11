#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Rebuild the committed SPIR-V of crates/gpu-vk/shaders (DECISIONS D70) and
# record each source's SHA-256 (checked by a gpu-vk test so a stale .spv fails).
# Needs glslangValidator (Debian/Ubuntu: glslang-tools). Usage: scripts/build-shaders.sh [--check]
# --check: only compile to a temporary file (CI), do not touch the tree.
set -euo pipefail
cd "$(dirname "$0")/../crates/gpu-vk/shaders"
for src in *.comp; do
  if [ "${1:-}" = "--check" ]; then
    glslangValidator -V --target-env vulkan1.0 "$src" -o "$(mktemp)" >/dev/null
  else
    glslangValidator -V --target-env vulkan1.0 "$src" -o "$src.spv" >/dev/null
    sha256sum "$src" | cut -d' ' -f1 > "$src.sha256"
  fi
  echo "ok: $src"
done
