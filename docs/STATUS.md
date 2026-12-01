# STATUS

_Last updated: 2026-12-01 (scheduled run: MFC0/MTC0 + crt0 kernel syscalls 60/61/62/100)._

## Phase
**Phase 1 (PS2) IN PROGRESS — R5900 integer core DONE:** ELF32 loader (`platform-ps2`, 14 tests); decoder + oracle + lifter (`arch-mips`, 129 ops incl. unaligned LWL/LWR/SWL/SWR + LDL/LDR/SDL/SDR, PREF/CACHE/EI/DI, LQ/SQ with 128-bit GPRs (D30), MFC0/MTC0 (D31), FPU moves LWC1/SWC1/MFC1/MTC1 (D34), VU0 moves LQC2/SQC2/QMFC2/QMTC2 (D35), HI1/LO1 + PMFHL/PMTHL (D36), 75 tests): 618 random functions (IR layer) + 160+ functions × 40 states (C layer) + every opcode × 200 states all verified; mutation tests catch delay-slot bugs. ELF/MIPS works end to end in MCP/CLI (`analyze`, `show-function`, `test`, `progress`).

**Fallback feedback loop DONE (D26):** ports log fallback pcs to `<port>.fallback.txt`; the next `pc-port build` lifts
them (verified end to end: second build no longer falls back).

**Hybrid runtime part 3 (interpreter fallback) DONE:** ports link the Rust runtime library `pcport_rt`
(`crates/port-rt`, staticlib) → still one exe; unknown pc → interpreter until a lifted entry; one shared HLE + loop.
Shipped in every release package (tar.gz, deb, rpm, Flatpak, zip, msi, macOS universal); each package job runs
`pc-port self-test` (builds + runs a tiny native port with the packaged library).

**Hybrid runtime part 2 (native build) DONE:** `pc-port build <elf>` lifts every function (+ resume points: call
targets/returns, after SYSCALL) into one C file with a dispatcher `main` and the same syscall HLE, compiles it with clang;
native output + exit status == interpreter on 4 hand-built ELFs; unlifted pc → interpreter fallback (part 3).

**Hybrid runtime skeleton, part 1 (interpreter-only) DONE:** `crates/runtime-ps2` loads a PS2 ELF into 32 MiB guest RAM,
runs it with the reference interpreter under a step budget, SYSCALL → HLE hook (`Exit`, PC-PORT debug print,
"unimplemented syscall N" log); `pc-port run <elf>` (exit code, escaped guest output, `--json`). Next: lifted code + dispatcher.

**Phase 0 — architecture-independent core: complete.** CI green on ubuntu, windows, macos, fedora (distro rust+clang container) + lint (run for 7d0fc2c).

**v0.1.0 published (pre-release, 2026-12-01).** North star: TyraCraft (owner's prebuilt ELF) now runs
**1,400,342 instructions** (was 8) and stops on `MFC0 v0, $12` (COP0 Status); kernel syscalls 60/61/62/100 are
called but unimplemented → **both fixed this run** (MFC0/MTC0, D31; HLE SetupThread/SetupHeap/EndOfHeap/FlushCache).
**Re-measured (same ELF, sha256 verified):** now runs into the **200,000,000-step limit**; syscall 122 is called
22,066,393× from 0x002a7544 (a polling loop), 18/22/120 once each → SIF register HLE (D32) passes that loop; now it
polls `SIF_SREG_RPCINIT` → **HLE IOP step 1 built (D32)**: SIF command channel, RPC bind/call, nested DMAC handler
calls; semaphores placeholder (D33). Now: **1,475,616 instructions, stops on `LWC1` (FPU, opcode 0x31) at
0x002bce74** → FPU moves (D34) + VU0 moves (D35) → PMFHL + HI1/LO1 (D36) → IOP reboot (D37) → **runs into the 200M
step limit polling DMAC channel 2 (GIF)** → MMIO bus + DMAC/GIF (D38) → **TyraCraft draws its own assertion screen
via GIF (5.7M qwords): "Failed to load Applying SBV Patches sbv_patch_enable_lmb"** — the ps2sdk SBV patch needs IOP
RAM + IOP kernel structures (D38 options). `run --trace-pc <addr>` records a0..a3 at an address.
**FIRST IMAGE (D39):** GS software renderer (`crates/gpu-ps2`) fed by GIF DMA; `pc-port run <elf> --frame out.png`
renders TyraCraft's assertion screen (640×448, text readable). → Library-function HLE (D40) stubs the 3 ps2sdk SBV
BIOS patches → assertion gone; TyraCraft now **loads its IOP modules** (LOADFILE RPC 0x80000006 fn 6 ×9, server
0x80000003 fn 1/2, 0x80000593 fn 1 — no HLE servers yet) and spins at 0x00210c94. Also called: CreateThread/StartThread/GetThreadId/ChangeThreadPriority (thread
model needed), AddIntcHandler (16), GetEntryAddress (91), Get/SetOsdConfigParam (74/75/111); IOP RPC server
0x80000001 functions 0/1/2 without an HLE server.
Run `scripts/northstar.sh <elf>` (reports the stop pc); `pc-port disasm <elf> <addr>` shows code at any address.

## What works (verified locally on Linux, clang 18+)
- `cargo build --workspace`, `cargo test --workspace` (193 passed, 1 ignored perf test), `cargo clippy -D warnings`, `cargo fmt --check`.
- **IR** (`crates/ir`): i1..i64 types, block-local SSA, builder, validator, evaluator with total semantics.
- **C generator** (`crates/codegen-c` + `crates/runtime/c/pcport_rt.h`): UB-free C11; batch test harness.
- **Difftest** (`crates/difftest`): oracle ↔ IR evaluator ↔ compiled C; reports first register/memory diff.
  - codegen fuzz: 3600 random IR cases (all ops × widths × both endians) eval == C.
- **Toy CPU** (`crates/arch-toy`): 15 instructions, interpreter, discovery, lifter, `.toy` format, assembler, fuzz generator.
  - 300 random programs (IR layer) + 160 random functions × 40 states (C layer) + loop program + exits/traps: all verified.
  - Mutation test: a lifter turning `add` into `sub` is caught on both layers.
- **scan-injection** (`crates/scan`): ~45 rules (AI directives, action/secret requests, hidden Unicode incl. controls, HTML comments, hidden CSS, base64 with recursive decode, whitespace); `UntrustedText` sanitizer.
- **MCP** (`crates/mcp`): tools `analyze_binary`, `show_function`, `run_tests`, `progress_report`, `scan_injection`; workspace confinement; injection suite (hostile symbols/strings, confinement incl. symlinks, malformed-binary fuzz); real stdio JSON-RPC roundtrip test.
- **Security review (Opus, 2026-12-01):** no injection/confinement/code-injection holes found; DoS findings H1–H3, M1, M2, L1, L4 fixed (DECISIONS D12, D13). L3 fixed (combining-mark runs > 2 escaped); L2 mostly fixed (type/size re-checked on the open handle, bounded read; symlink swap between canonicalize and open remains). Open: spaced-letter detector bypass.
- **CLI** `pc-port`: `analyze`, `show-function`, `test`, `progress`, `scan-injection`, `run` (PS2 ELF, interpreter), `build` (PS2 ELF → native executable), `self-test`, `disasm` (any address), `toy-asm`, `mcp`; `--json`.

## What does not work / not done
- No float/vector IR types; no calls/indirect jumps in IR (needed for MIPS).
- GS renderer: no textures/alpha/depth yet; no VIF/VU1 path (Tyra draws 3D through VU1).
- Native ports ignore MMIO devices (D38). Runtime: guest data embedded in the C file; ~20 syscalls (crt0, SIF, DMAC handler, semaphores placeholder); HLE IOP = SIF commands + RPC bind/call, no RPC servers, no IOP CPU; COP0 Count does not advance; 32 MiB masked RAM + device bus (D38); GS software renderer only (D39).
- MCP tools missing vs. plan: HLE skeleton + test-template generator, failing-function listing beyond `run_tests`.

## Test counts
| crate | tests |
|---|---|
| scan | 34 (+1 ignored perf) |
| arch-toy | 11 (6 unit + 5 difftest) |
| mcp | 9 (6 injection suite + 3 resource limits) |
| runtime-ps2 | 18 (interpreter, crt0, SIF, HLE IOP + DMAC handler, IOP reboot, devices: GIF DMA → GS frame, scratchpad, libhle ×2) · gpu-ps2 | 8 (sprite, PACKED, fill rule ×2, IMAGE + snapshot, REGLIST, PNG) · port-rt | 5 (native vs interpreter: loop/print, calls/returns, delay-slot syscall, 2× fallback, trap) |
| ir | 5 · core | 3 · codegen-c | 2 · difftest | 1 (codegen fuzz) · cli | 6 (stdio MCP, `run`, `build`, `disasm` + stop pc, …) |

## Last 5 sessions
7. 2026-12-01 (scheduled) — MFC0/MTC0 + COP0 register file (D31, mutation-checked); HLE syscalls 60/61/62/100; owner: TyraCraft → SIF registers (D32), syscall numbers verified, `pc-port disasm`; HLE IOP step 1 (D32, D33); FPU + VU0 register moves (D34, D35); PMFHL (D36); IOP reboot (D37); MMIO + DMAC/GIF (D38); GS software renderer → first image (D39); SBV patches stubbed (D40).
6. 2026-12-01 (owner: batch 2–3 small tasks per PR) — fallback feedback loop (D26), security L3 + L2, IR difftest budget, re-measured estimate, LWL/LWR/SWL/SWR, LDL/LDR/SDL/SDR, PREF/CACHE/EI/DI (D27).
5. 2026-12-01 (owner: "package it") — `pcport_rt` in all release packages + `pc-port self-test` smoke tests.
4. 2026-12-01 (owner chose option b) — interpreter fallback via `pcport_rt` staticlib; shared HLE; mutation-checked.
3. 2026-12-01 (owner: "next") — `pc-port build`: native ports with dispatcher + resume points; mutation-checked.
