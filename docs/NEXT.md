# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs), `docs/STATUS.md`, `docs/LESSONS.md` first.
Goal and principles: `docs/DECISIONS.md` D17 (general, automatic PS2 conversion; hybrid engine; no per-game hacks),
D18 (no closed-source components), D19 (license survey of reusable projects). Feature plan: `docs/ROADMAP.md`.
Pacing: docs/AUTOMATION.md §2–3 (2–3 small tasks per PR, ≤ 1 subagent, PR → CI green → merge).

## ORDER (owner, 2026-12-01 — graphics moved earlier, CPU completion later)
1. **Hybrid runtime** — parts 1–3 DONE (`pc-port run`, `pc-port build`, interpreter fallback via `pcport_rt`;
   DECISIONS D23–D25). **Next small tasks, in order:**
   a. DONE: `pcport_rt` ships in every package; `pc-port self-test` runs in each package job (release.yml).
      Leftover: AppImage still not produced (packaging/README.md); rpm has no install smoke test.
   b. DONE: fallback feedback loop (`<port>.fallback.txt` → next `pc-port build`, D26).
   c. **TyraCraft north star (D28, owner):** CI job that builds TyraCraft (+ Tyra, ps2sdk) from source with the ps2dev
      toolchain Docker image (verify each license from its repo first; quarantine + scan), uploads the ELF as artifact,
      and runs `pc-port run --max-steps N` on it; report the first stop (instruction / syscall / hardware access).
      That stop is always the next task. Same job later builds ps2sdk samples and a PS2 Doom port (Freedoom data).
      **First north-star run (2026-12-01, owner's prebuilt ELF, D29):** `pc-port run` stops after 8 instructions at
      0x0010001c on `SQ` → LQ/SQ + 128-bit GPRs DONE (D30) → now **1,400,342 instructions**, stops at 0x002a6ba0 on
      `0x40026000` = `MFC0 v0, $12` (COP0 Status) → MFC0/MTC0 DONE (D31) + HLE for syscalls 60/61/62/100
      DONE → SIF register HLE 121/122 (D32) DONE; numbers verified vs ps2sdk `syscallnr.h` → now polls
      `SIF_SREG_RPCINIT` at 0x002a57a8 after sending SIF_CMD_INIT_CMD via sceSifSetDma (119); 18/22 (DMAC handler)
      → HLE IOP (D32/D33) → FPU/VU0 moves (D34/D35) → PMFHL (D36) → IOP reboot (D37) → now **polls DMAC ch2 (GIF)
      CHCR at 0x1000A000 forever** (hardware registers alias RAM!). **Next, in order:** (a) **MMIO layer** (Opus
      design + D-entry): interp + native memory accesses to 0x1000_0000–0x1FFF_FFFF go to device handlers (DMAC,
      GIF, INTC, timers, GS privileged regs 0x1200_0000); GIF DMA hands packets to a GS command log → later the GS
      software renderer (step 2); (b) more MMI ops as the run demands (accelerator A); (c) thread model
      (CreateThread/StartThread/…: TyraCraft starts threads — design D-entry first; replaces D33 placeholders);
      (c) FPU/VU0 arithmetic per D34 plan when the run reaches it; (d) HLE FILEIO server 0x80000001 (functions 0/1/2,
      verify names) reading files next to the ELF, workspace-confined; (e) SIF_CMD_RPC_RDATA (0x8000000c), AddIntcHandler (16), SetGsCrt (2), GetOsdConfigParam.
      Tools: `pc-port disasm`, `run --json` (stop `pc`, unimplemented IOP RPC calls/commands).
      ELF: owner uploads it per session (sha256 f4f62a54…7b1eb; quarantine per D29, never committed).
      Source build in CI: **blocked (owner question):** Tyra's Dockerfile downloads a prebuilt `vcl` binary (VU
      assembler, believed closed-source) → conflicts with CLAUDE.md rules 4 (open toolchains) and 8 (no closed-source).
      TyraCraft = Apache-2.0 (verified from its LICENSE, commit 7641cbe); Tyra (b4be27a) has no top-level LICENSE —
      stage 1 now searches deeper and prints README*. Options for the owner: (1) find/verify an open-source VCL
      replacement; (2) use the authors' prebuilt ELF (still built with VCL); (3) first 3D target = open ps2sdk/gsKit VU1
      samples (dvp-as only), TyraCraft later.
   d. Accelerator C (generated syscall table from the verified numbers) as the TyraCraft run demands it.
2. **GS layer — software rasterizer FIRST** (owner 2026-12-01: first image weeks earlier): simple, accurate, slow
   CPU renderer of GS primitives, tested with synthetic GIF/GS packets; then the **GS → Vulkan layer**, which is tested
   against the software renderer (two renderers cross-check each other): `crates/gpu-ps2` (new),
   `ash` for Vulkan (add to DECISIONS when introduced); reuse GS knowledge from PCSX2 (GPL-3.0) / Play! (BSD) per
   docs/AUTOMATION.md §4 with per-file license check + CREDITS entry.
3. **In-game settings overlay** (hotkey, e.g. F1; settings file next to the port) + internal resolution scaling + FSR 1.
4. Rest of EE CPU as the north star demands (done: integer core, LQ/SQ D30, MFC0/MTC0 D31; next FPU, MFSA/MTSA, MMI),
   EE kernel HLE + **hybrid IOP** (D21, D32), threads, VU, audio, pad, CDVD; whole-disc pre-scan.
5. Later: motion-vector generation for FSR 2/3 + frame generation (ROADMAP), MCP fix workflow (DECISIONS D20), compatibility harness.

## PS2 accelerators (owner, 2026-12-01) — weave into the ORDER above where they fit
- A. **Ghidra Emotion Engine specs (Apache-2.0)**: verify our UNVERIFIED R5900 encodings (LESSONS) and generate the
     MMI/FPU decoder + disassembler tables from the spec instead of hand-writing them (do before ORDER step 4 CPU work).
- B. **Automatic divergence finder**: run a program interpreter-only and recompiled side by side, report the first
     diverging function/instruction (`pc-port diverge <elf>` + MCP tool `diverge`); basis of the MCP fix workflow (D20).
- C. **PS2 syscall table**: generate names from ps2sdk `syscallnr.h` facts (numbers verified 2026-12-01) + stubs.
- D. **Incremental rebuild cache**: hash each lifted function's IR; only re-emit/re-compile changed ones.
- E. **ps2sdk sample corpus in CI**: build ps2sdk's samples from source (AFL-2.0: CI only, never copy code), run them
     daily, publish "N of M samples work" in STATUS and on the website.
- F. **GS tests from homebrew command streams** (never commercial games) in addition to synthetic packets.
- G. **Frequency-based priorities**: `missing_report` (CLI + MCP) counts missing syscalls / GS features / instructions
     per program (from the user's own local runs; reports contain no game data); work on the most frequent first.
- H. **MCP fix workflow** (D20): MCP prompt that drives diverge → missing_report → fix → run_tests → rebuild.

## Smaller open items (pick when a run has spare budget)
- IR: `Switch`/indirect-jump terminator, `TrapIf` (from the MIPS lifter report).
- Security leftovers: spaced-letter detector bypass; L2 rest (O_NOFOLLOW/openat). Licenses to re-check: parallel-GS,
  nxdk, libxenon, FidelityFX-SDK.
- Verify README MCP config paths (Claude Code / Desktop / Cursor) against official docs (quarantine + scan first).
- MCP backlog: `list_failing`, `hle_skeleton`, `missing_hle`, `disasm` as an MCP tool. Next release notes: PS2 core + HLE.

## Commands
```
cargo build --workspace && cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check
cargo run -p pc-port -- analyze <file.elf>     # ELF32 MIPS (PS2) or .toy
cargo run -p pc-port -- scan-injection <file>
cargo run -p pc-port -- run <file.elf> [--max-steps N]   # interpreter-only PS2 run
```

## Open questions for the owner
- None. (ps2sdk: CI use + facts only, D19.)
