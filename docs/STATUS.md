# STATUS

_Last updated: 2026-12-12 (D72 Vulkan 3: blending, depth/alpha test, all layouts + CLUT, lines, `GsOp` replay with VRAM transfers; ELF not available)._

## Phase
**Phase 1 (PS2) IN PROGRESS — R5900 integer core DONE; HLE IOP, devices, GS software renderer started:** ELF32 loader (`platform-ps2`, 14 tests); decoder + oracle + lifter (`arch-mips`, 368 instructions: **MMI complete** — part 1 = 32 lane ops + PLZCW (D65), part 2 = 28 permutes/abs/variable shifts, 6 immediate shifts, 17 HI/LO lane multiply/divide/moves, PMFHL.SLW/SH, MULT1/DIV1/MADD1 family, SA register + MFSA/MTSA/MTSAB/MTSAH/QFSRV (D66), 129 integer/move ops, FPU arithmetic D49, VU0 macro mode D51 + D54 (upper ops, MAX/MINI, flags, DIV/SQRT/Q, ITOF/FTOI, moves, CLIP, vi ALU, CFC2/CTC2) incl. unaligned LWL/LWR/SWL/SWR + LDL/LDR/SDL/SDR, PREF/CACHE/EI/DI, LQ/SQ with 128-bit GPRs (D30), MFC0/MTC0 (D31), FPU moves LWC1/SWC1/MFC1/MTC1 (D34), VU0 moves LQC2/SQC2/QMFC2/QMTC2 (D35), HI1/LO1 + PMFHL/PMTHL (D36), 170 tests incl. MMI ×15 + MMI2 ×28): 618 random functions (IR layer) + 160+ functions × 40 states (C layer) + every opcode × 200 states all verified; mutation tests catch delay-slot bugs. ELF/MIPS works end to end in MCP/CLI (`analyze`, `show-function`, `test`, `progress`).

**VU1 interpreter DONE (D59–D61, XGKICK D63):** crate `crates/arch-vu` (oracle): VU0/VU1 state, 64-bit pair decoder,
all 95 upper ops on the shared `ps2vu` module (bit-identical to VU0 macro mode), I/E bits, pair write order; lower
moves, integer ALU, loads/stores, branches with MIPS-style delay slots (pc/npc), FDIV/Q, EFU/P (no ESIN/EATAN/EEXP),
R and flag ops, XTOP/XITOP, XGKICK (GIF packet → `Vu::gif_out`); disassembler. VU memories visible to the EE at 0x1100_0000..0x1101_0000.

**Vulkan presentation DONE (D68, SCHEDULE 9):** crate `gpu-vk` (ash, loader opened at run time) blits the GS software
frame into a winit window (FIFO swapchain, letterbox, NEAREST) — `pc-port run <elf> --window` runs one VSync interval
per chunk through the resumable `runtime-ps2::Session` (chunks ≡ one run, tested). Same commands offscreen with
readback → 13 tests on Mesa lavapipe in CI (Linux, `PCPORT_REQUIRE_VULKAN=1`); skipped on Windows/macOS runners.
Smoke-tested under Xvfb with the validation layer (clean). No real-time pacing yet (SCHEDULE 12).

**Vulkan compute rasterizer DONE (D70, SCHEDULE 10):** `gpu-ps2` records kicked primitives (`Gs::record`, `DrawCall`);
`gpu-vk::hwpack` packs them (or names the `Skip` reason: blending, depth/alpha test, indexed formats, lines),
`hwraster::HwRaster` draws them with `shaders/raster.comp` (int64 edge functions, one dispatch per primitive) into a
4 MiB VRAM mirror. Random scenes match the software renderer word for word (flat, Gouraud, FST textures, all
colour formats, FBMSK, wrap modes, bilinear); STQ within 0.001 %.

**Vulkan 3 DONE (D72, SCHEDULE 11):** the shader now does alpha blending, alpha test (AFAIL), depth test + Z write
(Z32/24/16/16S; exact triangle Z via split 16-bit halves instead of i128), every memory layout (frames/Z/textures in
any known format), indexed textures through per-draw CLUT snapshots, and lines. `Gs::record` is a `GsOp` stream
(draws, uploads, local copies, CLUT loads); transfers/CLUT loads live in `gpu-ps2::xfer`, shared by the software
renderer and `HwRaster::draw(vram, clut, ops)`, which applies them between GPU batches. Still not used by
`run --window` (NEXT 2).

**Playable window part 1 DONE (D71, NEXT 1):** keyboard → pad port 0 in `run --window` (arrows, X/Z/S/A, Enter,
Backspace, Q/E, 1/3; focus loss releases all), deterministic `run --pad-script "600:cross,606:none"` (guest VSyncs;
headless too), 59.94 Hz frame deadlines (exact integer ns, re-anchor > 4 frames late) and `--unthrottled`; audsrv
HLE (server 0x0870884e: init/format/play/wait/threshold/volume/available/queued + ADPCM load/play/free; silent, ring
buffer drained per VSync like the IOP play thread). Window loop is build-only here (no Vulkan driver in the session
container). **Speed estimate:** the interpreter runs ~20M guest instructions/s (TyraCraft: 3G in ~2.5 min) vs
4.92M × 59.94 ≈ 295M/s for full speed when the EE is busy → about 1/6–1/15 speed in the window; native ports
(SCHEDULE 18/19) are needed for real time.

**FILEIO save overlay DONE (D69):** dopen/dread/dclose, mkdir, remove/rmdir, write opens + writes; the ELF folder
stays read-only, changes go to `pcport-saves/` next to the ELF (`--save-dir`, `--no-saves`); stat modes are the old
`FIO_SO_*` bits (D42 bug).

**VIF1 DONE (D62, D63) — first VU1 triangle end to end:** `runtime-ps2/src/vif.rs`: DMA channel 1 (normal + chain,
TTE) and FIFO window 0x1000_5000 → VIFcode state machine; MPG, MSCAL/MSCALF/MSCNT run VU1 at once (TOPS/ITOP double
buffering), UNPACK (all formats, USN, CL/WL skip/fill, MASK/ROW/COL, offset/difference, FLG), DIRECT/HL (PATH2) and
XGKICK (PATH1) → GIF, i-bit stall + DMA suspend/resume + INTC cause 5, FBRST/ERR/MARK writes, PATH3 masking
(MSKPATH3, GIF_MODE). VIF0 not modelled. All register/format details UNVERIFIED (from memory).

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

**v0.1.0 published (pre-release, 2026-12-01).**

## North star: TyraCraft (owner's prebuilt ELF, D28/D29) — each stop became the next task
| step | stop before → fix | decision |
|---|---|---|
| 1 | 8 insns: `SQ` → LQ/SQ + 128-bit GPRs | D30 |
| 2 | 1.4M: `MFC0 $12` → COP0 registers; crt0 syscalls 60/61/62/100 | D31 |
| 3 | 200M-step poll of SifGetReg → SIF registers ("IOP booted") | D32 |
| 4 | RPCINIT wait → HLE IOP: SIF commands, RPC bind/call, nested DMAC handler; semaphore placeholders | D32, D33 |
| 5 | `LWC1` → FPU regs + moves; `LQC2` → VU0 regs + moves | D34, D35 |
| 6 | `PMFHL.LW` → HI1/LO1, PMFHL/PMTHL; IOP reset → HLE reboot, SMFLAG flags | D36, D37 |
| 7 | GIF DMA poll at 0x1000A000 → MMIO bus, DMAC (instant DMA), scratchpad | D38 |
| 8 | assertion text in GIF data → **GS software renderer: first image** (`run --frame`) | D39 |
| 9 | "Failed to load … SBV Patches" ×3 → library HLE stubs (by signature) | D40 |
| 10 | loads IOP modules over RPC → IOP RAM, LOADFILE + IOP heap servers, reply data, RPC_RDATA | D41 |
| — | (ahead of the run) FILEIO read-only host files + CD clock; EE threads + semaphores; INTC + VSync | D42–D44 |
| — | (ahead of the run) GS: all memory layouts, CLUT, indexed/16-bit textures; bilinear, VRAM copies, SIGNAL/FINISH | D45–D48 |
| 11 | 0x00210c94 was a delay loop (5 × 2^24 iterations ≈ 500M insns), not a hang: measure with ≥ 1.5G steps | — |
| 12 | 597M insns: trap RI at 0x00224400 `C.LE.S` → FPU arithmetic (PS2 soft-float, 30 instructions); FILEIO tty log + getstat | D49, D50 |
| 13 | 597M insns, 722 VSyncs: WaitSema "deadlock" at 0x002a49e8 = alarm sleep on Timer 1 → EE timers T0..T3 | D64 |
| 14 | 597M: trap RI `plzcw` at 0x001cf108 → MMI part 1 + PLZCW | D65 |
| 15 | 3G insns: assertion "padPortOpen failed!" → padman HLE (old protocol 0x8000010f), then "not a dual shock controller" → mode table + ext-id | D67 |
| 16 | "Failed to load host:textures/…" → owner's link to the matching ASSETS.7z (v0.86.140, quarantined, extracted next to the ELF) | — |
| 17 | "Creating Save directory…": FILEIO dopen/mkdir/dread unanswered (dread polled 34931×) → dirs + writable save overlay; stat mode bits fixed | D69 |
| 18 | (12-12) language menu ignored Cross: IOP reboot wiped the pad HLE incl. the script → host input kept across reboots; `--pad-script "1600:cross,1800:none"` → **main menu** (Play Game / Options / How to Play / About) at 2341 VSyncs, 5G insns; audsrv answered ("Audio initialized!") | D71 |
| 19 | (12-12) Cross on "Play Game" → world list (Load/Create/Mini); R1 + Cross → "Stopping menu song", **Loading... screen, bar stays empty**: 11G insns but 6.3M VSyncs (idle skips dominate; ~2236 expected if busy), no new file opens, last pc 0x002a9174 is a compute loop → open (NEXT 1a) | — |
| was | 3G insns, 1598 VSyncs, 50061 thread switches, 896866 prims: **first real game screen** (textured language menu, `--frame`), `pcport-saves/saves/` created; waits for a pad button (host input = SCHEDULE 13); audsrv fn 0/8/3/22/23 still unanswered ("AUDSRV returned error") | — |
Measure with `scripts/northstar.sh <elf> 3000000000` (~25 s); `pc-port disasm`, `run --trace-pc`, `run --frame` for debugging.

## What works (verified locally on Linux, clang 18+)
- `cargo build --workspace`, `cargo test --workspace` (651 passed without lavapipe, 2026-12-12; 619 passed with lavapipe on 12-11, ignored: perf + long fuzz), `cargo clippy -D warnings`, `cargo fmt --check`.
- **IR** (`crates/ir`): i1..i64 types, block-local SSA, builder, validator, evaluator with total semantics.
- **C generator** (`crates/codegen-c` + `crates/runtime/c/pcport_rt.h`): UB-free C11; batch test harness.
- **Difftest** (`crates/difftest`): oracle ↔ IR evaluator ↔ compiled C; reports first register/memory diff.
  - codegen fuzz: 3600 random IR cases (all ops × widths × both endians) eval == C.
- **Toy CPU** (`crates/arch-toy`): 15 instructions, interpreter, discovery, lifter, `.toy` format, assembler, fuzz generator.
  - 300 random programs (IR layer) + 160 random functions × 40 states (C layer) + loop program + exits/traps: all verified.
  - Mutation test: a lifter turning `add` into `sub` is caught on both layers.
- **scan-injection** (`crates/scan`, mirrored in injectguard D57): ~45 rules (AI directives, action/secret requests, hidden Unicode incl. controls, HTML comments, hidden CSS, base64 with recursive decode, whitespace, spaced-out letters D56; decoded rescans, i18n, exfiltration rules D58: 38/40 held-out attacks); `UntrustedText` sanitizer.
- **MCP** (`crates/mcp`): tools `analyze_binary`, `show_function`, `run_tests`, `progress_report`, `scan_injection`; workspace confinement; injection suite (hostile symbols/strings, confinement incl. symlinks, malformed-binary fuzz); real stdio JSON-RPC roundtrip test.
- **Security review (Opus, 2026-12-01):** no injection/confinement/code-injection holes found; DoS findings H1–H3, M1, M2, L1, L4 fixed (DECISIONS D12, D13). L3 fixed (combining-mark runs > 2 escaped); L2 mostly fixed (type/size re-checked on the open handle, bounded read; symlink swap between canonicalize and open remains). Spaced-letter bypass fixed (D56).
- **CLI** `pc-port`: `analyze`, `show-function`, `test`, `progress`, `scan-injection`, `run` (PS2 ELF, interpreter), `build` (PS2 ELF → native executable), `self-test`, `disasm` (any address), `toy-asm`, `mcp`; `--json`.

## What does not work / not done
- FPU arithmetic done (D49: `Inst::Fp`, PS2 soft-float in Rust + C, bit-exact, FCR31 flags not modelled); VU0 macro
  mode done except VU0 data-memory ops (VLQI/VSQI/VLQD/VSQD/VILWR/VISWR), R ops, BC2x (D54); VCALLMS/VCALLMSR and
  CTC2 $vi31 stop with trap 0x102 (no VU microcode yet); flag model UNVERIFIED; VU1 started only by VIF1 MSCAL (VU0 microprograms not run); no indirect-jump IR terminator.
- HLE IOP: servers LOADFILE (fn 0/6), IOP heap (fn 1/2) (D41), FILEIO open/close/read/lseek read-only, CD clock (D42);
  writes only into the save overlay (D69), no memory card, no IOP CPU (IRX code never runs); native ports have no host root. Threads + semaphores real (D43; no suspend/event flags/alarms). INTC + VSync from a deterministic instruction clock
  (D44; idle waits skip to the next VSync); DMA-end interrupts run enabled DMAC handlers (D55); EE timers T0..T3 (D64, no gate modes), EI/DI
  ignored, no interrupts in native code.
- GS renderer: textures + alpha blending (D45), depth + alpha test (D46), every memory layout + CLUT (CSM1) +
  indexed/16-bit textures + 16-bit frame/Z (D47), bilinear filtering (TEX1), local→local copies, SIGNAL/FINISH/LABEL
  → CSR/SIGLBLID + GS interrupt (D48); no CSM2, mipmaps, DATE, dithering, local→host. PATH1/2/3 all feed the GIF
  (D63); packets are atomic only because the model is instant (no real arbitration).
- Native ports ignore MMIO devices (D38) and are not used for the north star. Runtime: guest data embedded in the C
  file; ~55 syscalls (crt0, SIF, DMAC handler, threads + semaphores); COP0 Count advances in the interpreter only (D44); Vulkan presents the software frame (D68); the compute rasterizer (D70, D72) is tested but not wired into runs.
- MCP tools missing vs. plan: HLE skeleton + test-template generator, failing-function listing beyond `run_tests`.

## Test counts
| crate | tests |
|---|---|
| scan | 48 (+2 ignored: perf, long fuzz) |
| arch-toy | 11 (6 unit + 5 difftest) |
| mcp | 9 (6 injection suite + 3 resource limits) |
| arch-vu | 82 (XGKICK 11, core 7, decode cross-check 7, semantics/differential vs EE 14, lower ops 8, branches 5, D61 decode 10, micro-mode 17, disasm 4) |
| gpu-vk | 33 (hwpack ×3, hwraster smoke ×7 incl. SPIR-V freshness, random differential ×3 (flat/Gouraud, FST bit-exact, STQ tolerance); fit_rect known values + property, format pick, frame checks; offscreen: identity, k×k scale, letterbox/pillarbox, size changes, bad input, GS frame) |
| runtime-ps2 | 193 (audsrv ×16 incl. RPC path, pad script/buttons ×5 (D71); FILEIO D69 ×18: save overlay, copy on write, dirs, limits, symlinks, RPC; Session chunks ≡ one run ×4, timers ×41 (known values, per-tick reference property tests, MMIO, guest end-to-end), UNPACK ×25, VIF1 D63 ×11 (FIFO, FBRST/ERR/MARK, chain stall/resume, PATH3 mask), VU1 triangle ×2, i-bit stall, INTC device causes, VIF1 ×13: DMA normal/chain + TTE, split packets, MPG wrap/256, DIRECT/HL vs GIF DMA, double buffering, stops; VU memory windows ×5, LQ/SQ through VU1 data, DMA-end handler ×2, GS FINISH interrupt, GS events + SIGLBLID, INTC GS IMR, threads ×6, INTC/VSync ×4, FILEIO ×5, IOP RPC servers ×5, interpreter, crt0, SIF, HLE IOP + DMAC handler, IOP reboot, devices: GIF DMA → GS frame, scratchpad, libhle ×2) · gpu-ps2 | 33 (filtering ×4, local copies ×3, layouts ×6, CLUT/16-bit ×5, depth ×2, alpha test, textures ×3, alpha, sprite, PACKED, fill rule ×2, IMAGE + snapshot, REGLIST, PNG) · port-rt | 5 (native vs interpreter: loop/print, calls/returns, delay-slot syscall, 2× fallback, trap) |
| ir | 17 (incl. ps2vu ×7) · core | 3 · codegen-c | 2 · difftest | 1 (codegen fuzz) · cli | 19 (stdio MCP, `run`, `build`, `disasm` + stop pc, `--window` clean errors ×2, `--pad-script` headless; keys ×3, pacing ×5, flag checks ×2, …) |

## Last 5 sessions
21. 2026-12-12 (scheduled run; owner goal NEXT 1 before SCHEDULE 11; ELF not available) — D71 (Opus: design, pad
    script + button model, audsrv facts from ps2sdk; Sonnet A: audsrv HLE + 16 tests; Sonnet B: keyboard, pacing,
    `--pad-script`/`--unthrottled` + 11 tests). Orchestrator re-ran all tests, mutation-checked pad script + audsrv.
20. 2026-12-11 (scheduled run, ELF uploaded → north star first, then SCHEDULE 10) — D69 (Opus: FILEIO dirs + save
    overlay, stat-mode bug; Sonnet A: 18 tests, 2 findings fixed); TyraCraft reaches its textured language menu. D70
    (Opus: design, shader, packer, recording, random differential test; Sonnet B: HwRaster plumbing + smoke tests +
    CI glslang). Orchestrator mutation-checked both; random tests found a reference panic (region clamp).
19. 2026-12-11 (scheduled run, SCHEDULE 9 Vulkan 1; ELF not available) — D68 (Opus: dependency/license check, design,
    `gpu-vk` core: instance/device, upload, letterbox blit, swapchain, offscreen readback; `Session`); Sonnet A: 9
    offscreen tests + CI lavapipe; Sonnet B: `run --window` (winit) + Session tests. Orchestrator mutation-checked A,
    found the winit xkbcommon panic with an Xvfb smoke test.
18. 2026-12-10 (scheduled run, ELF uploaded → north star first, then SCHEDULE 7) — D64 (Opus: found the WaitSema
    sleep, timer model + run-loop wiring); Sonnet A: 41 timer tests. D65 (Opus: Ghidra EE spec fact check, design,
    `mmi.rs` oracle + lifter incl. PLZCW); Sonnet B: fuzz kinds, counts 271 → 304, raw words, i128 property test.
    Both mutation-checked by the orchestrator. TyraCraft: deadlock gone → pad assertion screen.
17. 2026-12-08 (scheduled run, SCHEDULE 5 rest + 6) — D63 (Opus: design, `vif.rs` UNPACK/i-bit/reset, devices FIFO/
    register writes/DMA suspend/PATH3 mask, INTC device causes, VU1 triangle test); Sonnet A: XGKICK in `arch-vu`
    (11 tests); Sonnet B: UNPACK ×25 + D63 ×11 tests. Orchestrator mutation-checked both. ELF not available.
