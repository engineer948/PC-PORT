#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Compact progress report for a disc you dumped yourself: runs the boot ELF
# with its disc image and prints frame hashes, prims, unimplemented pieces
# and EE/IOP thread states. Nothing about the disc is stored in this repo.
#
# usage: scripts/disc-report.sh <boot.elf> <disc.iso> <stop-vsync> [pad-script] [--interp]
#   env: PCP (pc-port binary, default target/release/pc-port), WORK (output folder,
#        default ./disc-report-out), FRAMES (comma-separated VSyncs to capture)
set -euo pipefail
ELF=${1:?boot ELF}; ISO=${2:?disc image}; STOP=${3:?stop vsync}; PAD=${4:-}; MODE=${5:-}
PCP=${PCP:-$(cd "$(dirname "$0")/.." && pwd)/target/release/pc-port}
WORK=$(realpath -m "${WORK:-./disc-report-out}"); mkdir -p "$WORK/frames"
ELF=$(realpath "$ELF"); ISO=$(realpath "$ISO")
FRAMES=${FRAMES:-$STOP}
FA=$(echo "$FRAMES" | tr ',' '\n' | sed "s|.*|&:$WORK/frames/f&.png|" | paste -sd, -)
ARGS=(--json run "$ELF" --cd "$ISO" --max-steps 60000000000 --stop-at-vsync "$STOP"
      --save-dir "$WORK/saves" --frame-at "$FA")
[ "$MODE" = "--interp" ] || ARGS+=(--native --cc "${CC:-gcc}" --native-dir "$WORK/native")
[ -n "$PAD" ] && ARGS+=(--pad-script "$PAD")
cd "$(dirname "$ELF")"
"$PCP" "${ARGS[@]}" > "$WORK/run.json" 2> "$WORK/run.err" || true
python3 -I - "$WORK" <<'PY'
import json, sys, hashlib, glob, os
w = sys.argv[1]
d = json.load(open(os.path.join(w, "run.json")))
print("outcome:", d.get("outcome"), "| vsync:", d.get("stopped_at_vsync"))
print("gs:", {k: v for k, v in d["gs"].items() if not isinstance(v, (list, dict))})
for f in sorted(glob.glob(os.path.join(w, "frames", "*.png"))):
    print("frame", os.path.basename(f), hashlib.md5(open(f, "rb").read()).hexdigest())
print("syscalls:", [(u["syscall"], u["count"]) for u in d["unimplemented_syscalls"]])
print("rpc:", [(c["server"], c["function"], c["count"]) for c in d["unimplemented_rpc_calls"]])
print("iop imports:", [(i["library"], i["function"], i["count"]) for i in d["unimplemented_iop_imports"]["imports"]])
print("iop faults:", d.get("iop_faults"))
print("ee threads:", [(t["id"], t["status"], t["wait"], t["wait_sema"]) for t in d["threads"]])
print("iop threads:", [(t["id"], t["prio"], t["state"]) for t in d.get("iop_threads", [])])
print("sio2:", d.get("sio2"))
PY
