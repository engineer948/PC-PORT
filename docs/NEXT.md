# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs), `docs/STATUS.md`, `docs/LESSONS.md` first.
Principles: DECISIONS D17 (generic PS2 conversion, hybrid engine, no per-game hacks), D18 (no closed source), D19
(licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Pacing: AUTOMATION §2–3. Before every push:
`cargo fmt --all` + `cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain, LESSONS).

## Where we are (2026-12-03, after D48 + re-measure)
TyraCraft (north star, D28/D29): crt0, SIF/IOP boot + reboot, 3 SBV stubs (D40), 10 IOP modules over RPC (incl.
audsrv), FILEIO, threads, VSync. The old "spin" at 0x00210c94 is a ~500M-instruction delay loop — always measure
with **1.5G steps**: `PCPORT_FROM_SOURCE=1 scripts/northstar.sh <elf> 1500000000` (~10 s release). **Stop now: 597M
insns, trap RI at 0x00224400 = `C.LE.S` (0x46000836)** — the first FPU arithmetic. Picture: `pc-port run <elf>
--max-steps 1500000000 --frame out.png`; debug: `pc-port disasm`, `run --json --trace-pc`. The ELF is uploaded by the
owner per session (sha256 f4f62a54…7b1eb, `.quarantine/`, never committed). The stop point is the next task (D28).

## ORDER (owner 2026-12-01/02: north star first, graphics early; owner 2026-12-02: keep going, ELF upload comes later)
1. **FPU arithmetic (north-star stop, plan D34 → write D49 first, Opus-level semantics).** Static count in the ELF:
   MUL.S 2060, SUB.S 1847, CVT.W.S 1628, ADD.S 1549, BC1T/F(L) ~1800, C.LE.S 1144, MOV.S 634, C.LT.S 584,
   CVT.S.W 511, DIV.S 171, NEG.S 122, C.EQ.S 46, ABS.S 43, CFC1/CTC1, MADDA/MULA/MSUBA/MADD/MSUB (~40), SQRT, RSQRT,
   MAX/MIN rare. Plan: (a) D49 — PS2 float model (no NaN/Inf: exp 255 is a normal number, denormals → 0, results
   clamp to ±max, rounding toward zero; FCR31 C bit 23 + O/U/D/I flags; ACC register), implemented as **integer
   soft-float in Rust (oracle + IR eval) and the same algorithm in `pcport_rt.h`** (no host FP → no contraction /
   double-rounding / platform drift); IR gets ops `fadd.ps2` etc. on i32. (b) slice 1: MOV/ABS/NEG (bit ops),
   C.F/EQ/LT/LE + BC1F/T/FL/TL + CFC1/CTC1 (FCR31), CVT.W.S/CVT.S.W; (c) slice 2: ADD/SUB/MUL/DIV + ACC ops;
   (d) SQRT/RSQRT/MAX/MIN. Every op: decode test, every-opcode difftest, an independent semantics test (known values),
   reserved-word lists in tests moved (LESSONS). Then re-measure.
   Small IOP follow-ups seen in the run: FILEIO function 3 (write, 15×; fd 1/2 = tty → return size, log text as
   untrusted) and 12 (getstat, 1×).
2. **GS + VU path** (next without the ELF): textures, blending, depth/alpha test, layouts, CLUT CSM1 (D45–D47),
   bilinear, local→local copies, SIGNAL/FINISH/LABEL + GS interrupt (D48) done. Next, in order:
   (a) **plan VIF1 → VU1 in DECISIONS (D49) before coding** — Tyra draws 3D through VU1 microcode: VU1 state (32 VF,
   16 VI, ACC, Q/P, flags, 16 KiB code + 16 KiB data), VIF1 packets (UNPACK, MSCAL/MSCNT, MPG, DIRECT/DIRECTHL,
   STCYCL/STMOD/STMASK, ITOP/BASE/OFFSET double buffering), XGKICK → GIF PATH1, upper/lower pair execution with
   1-cycle-ahead semantics; float ops need the PS2 float rules (D34, clamping, no NaN/Inf) shared with FPU/VU0; where
   it lives (`crates/vu`?), how it is difftested (interpreter = oracle; later a lifter); clean-room sources only;
   (b) then the first slice: VIF1 DMA channel 1 decode (UNPACK V4-32 + MPG + MSCAL with a stub VU) + counters in the
   run report; (c) small GS leftovers when a run needs them: mipmaps (MIPTBP1/2, LOD per pixel), CSM2 CLUT (TEXCLUT),
   DATE/DATM, dithering, fog, local→host (TRXDIR 1, the EE reads FIFO 0x10005000).
   Vulkan layer after VU1, tested against the software renderer (ROADMAP Phase 1 item 8).
3. **CPU as the run demands**: FPU/VU0 arithmetic (plan in D34: PS2 float ops on i32 patterns, Rust + C reference),
   more MMI, MFSA/MTSA, MULT1/DIV1; verify encodings with the Ghidra EE spec (accelerator A).
4. Other syscalls seen (unimplemented, return 0): SetGsCrt 2, RemoveDmacHandler 19, _DisableDmac 23,
   Set/GetOsdConfigParam 74/75, GetOsdConfigParam2 111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116.
5. **Native ports + devices**: lifted loads/stores must use the same device bus as the interpreter (D38).
6. Then ROADMAP: settings overlay (F1) + resolution scaling + FSR 1; audio, pad, CDVD; packaging of user ports.

## PS2 accelerators (owner 2026-12-01) — weave in where they fit
- A. Ghidra EE spec (Apache-2.0): verify UNVERIFIED R5900 encodings, generate MMI/FPU tables.
- B. `pc-port diverge <elf>` + MCP `diverge`: interpreter vs native, first diverging function (basis of D20).
- C. Generated syscall name table from ps2sdk `syscallnr.h` facts (numbers verified 2026-12-01).
- D. Incremental rebuild cache (hash lifted IR per function).
- E. ps2sdk samples + GS command-stream tests in CI (AFL-2.0: build only, never copy); "N of M samples work".
- G. `missing_report` (CLI + MCP): counts of missing syscalls / RPC calls / GS features per run, no game data.
- H. MCP fix workflow (D20): diverge → missing_report → fix → run_tests → rebuild.

## Smaller open items
- IR: `Switch`/indirect-jump terminator, `TrapIf`. MCP: `disasm`, `run` (with frame), `list_failing`, `missing_hle`.
- Security leftovers: spaced-letter detector bypass; L2 rest (O_NOFOLLOW/openat).
- GS tables (D47, D39, D46) and filtering/IMR bits (D48) are from memory: when a hardware capture or a second open implementation (license
  check first) is available, compare `mem::locate` for all 13 formats (LESSONS).
- Licenses to re-check before use: parallel-GS, nxdk, libxenon, FidelityFX-SDK. Verify README MCP config paths.
- Packaging: AppImage not produced; rpm has no install smoke test. Release notes for the next version: PS2 core,
  HLE IOP, GS renderer (first image) — prepare when the owner wants a release (AUTOMATION §5).
- TyraCraft source build in CI stays blocked (Tyra's Dockerfile downloads a closed `vcl` binary; D29, owner's
  options: open VCL replacement / prebuilt ELF (current) / ps2sdk-gsKit VU1 samples first).

## Commands
```
cargo build --workspace && cargo test --workspace
cargo fmt --all && cargo +stable clippy --workspace --all-targets -- -D warnings
PCPORT_FROM_SOURCE=1 scripts/northstar.sh <file.elf>          # progress report (stop pc, syscalls, RPC, DMA, GS)
cargo run --release -p pc-port -- run <elf> --frame out.png    # render the displayed frame
cargo run -p pc-port -- disasm <elf> <addr> --count 32
```

## Open questions for the owner
- None open. Decided this session: SBV patches → library HLE stubs (D40), GS software renderer before IOP work.
