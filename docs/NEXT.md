# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs), `docs/STATUS.md`, `docs/LESSONS.md` first.
Goal and principles: `docs/DECISIONS.md` D17 (general, automatic PS2 conversion; hybrid engine; no per-game hacks),
D18 (no closed-source components), D19 (license survey of reusable projects). Feature plan: `docs/ROADMAP.md`.

## Pacing
- One small task per run, at most 1 subagent (Sonnet by default, Opus for CPU semantics / failing difftests / security).
- Batch commits; push once or twice per run; PR → CI green → merge (docs/AUTOMATION.md §2).

## ORDER (owner, 2026-12-01 — graphics moved earlier, CPU completion later)
1. **Hybrid runtime skeleton** — part 1 DONE (`crates/runtime-ps2`: ELF → 32 MiB RAM, `Machine::run_interp`,
   SYSCALL HLE hook with `Exit`(4) + private debug print `0x50435054` + unimplemented log; `pc-port run <elf>`).
   **Next small task (part 2): native build.**
   - `pc-port build <elf> -o <exe>`: discover + lift every function (`arch-mips` `discover`/`lift`), emit ONE C file
     (`codegen-c::emit_module`) + a generated `main` with a dispatch table `entry pc → pcp_fn_*`; compile with clang
     (`difftest::cc` finds it). Unlifted pc / lift error → the native program exits with a "needs interpreter at pc X"
     status for now (embedding the interpreter in the C program, or calling back into Rust, is part 3 — decide in
     DECISIONS: C-side interpreter vs. Rust runtime library linked into the port).
   - SYSCALL in native code: lifted code returns `PCP_STATUS_TRAP` with trap code 8 → C `main` handles Exit/print the
     same way as `runtime-ps2/src/hle.rs` (keep both in sync; one shared test list).
   - Test: the hand-built ELFs in `crates/runtime-ps2/tests/run.rs` give identical stdout/exit status native vs
     `run_interp` (needs clang, which every CI OS has — like the existing C-layer difftests).
   - Part 3 later: interpreter fallback inside the native program + fallback pc log; run real ps2sdk ELFs.
2. **GS layer — software rasterizer FIRST** (owner 2026-12-01: first image weeks earlier): simple, accurate, slow
   CPU renderer of GS primitives, tested with synthetic GIF/GS packets; then the **GS → Vulkan layer**, which is tested
   against the software renderer (two renderers cross-check each other): `crates/gpu-ps2` (new),
   `ash` for Vulkan (add to DECISIONS when introduced); reuse GS knowledge from PCSX2 (GPL-3.0) / Play! (BSD) per
   docs/AUTOMATION.md §4 with per-file license check + CREDITS entry.
3. **In-game settings overlay** (hotkey, e.g. F1; settings file next to the port) + internal resolution scaling + FSR 1.
4. Then back to: rest of EE CPU (docs/ARCH_MIPS.md steps 2–5: LWL/LWR…, LQ/SQ + 128-bit GPRs, MMI, FPU via an IR f32
   design, COP0), EE kernel HLE + **hybrid IOP** (DECISIONS D21), VU, audio, pad, CDVD; whole-disc pre-scan.
5. Later: motion-vector generation for FSR 2/3 + frame generation (ROADMAP), MCP fix workflow (DECISIONS D20), compatibility harness.

## PS2 accelerators (owner, 2026-12-01) — weave into the ORDER above where they fit
- A. **Ghidra Emotion Engine specs (Apache-2.0)**: verify our UNVERIFIED R5900 encodings (LESSONS) and generate the
     MMI/FPU decoder + disassembler tables from the spec instead of hand-writing them (do before ORDER step 4 CPU work).
- B. **Automatic divergence finder**: run a program interpreter-only and recompiled side by side, report the first
     diverging function/instruction (`pc-port diverge <elf>` + MCP tool `diverge`); basis of the MCP fix workflow (D20).
- C. **PS2 syscall table**: syscall numbers/names (facts) → generated table + "unimplemented" stubs; behaviour adapted
     from Play! (BSD) with CREDITS; report missing syscalls per program (with the hybrid runtime's HLE hook).
- D. **Incremental rebuild cache**: hash each lifted function's IR; only re-emit/re-compile changed ones.
- E. **ps2sdk sample corpus in CI**: build ps2sdk's samples from source (AFL-2.0: CI only, never copy code), run them
     daily, publish "N of M samples work" in STATUS and on the website.
- F. **GS tests from homebrew command streams** (never commercial games) in addition to synthetic packets.
- G. **Frequency-based priorities**: `missing_report` (CLI + MCP) counts missing syscalls / GS features / instructions
     per program (from the user's own local runs; reports contain no game data); work on the most frequent first.
- H. **MCP fix workflow** (D20): MCP prompt that drives diverge → missing_report → fix → run_tests → rebuild.

## Smaller open items (pick when a run has spare budget)
- IR: `Switch`/indirect-jump terminator, `TrapIf`, IR eval budget = k × oracle steps (from the MIPS lifter report).
- Security leftovers: open-once + fstat in `Workspace::read` (L2); escape runs of >2 combining marks (L3).
- Verify README MCP config paths (Claude Code / Desktop / Cursor) against official docs (quarantine + scan first).
- Re-check licenses not found in the survey: parallel-GS, nxdk, libxenon, FidelityFX-SDK.
- v0.0.1 release notes say "toy CPU only" — next release notes must mention the PS2 integer core.
- MCP backlog: `list_failing`, `hle_skeleton`, `missing_hle`.

## Commands
```
cargo build --workspace && cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check
cargo run -p pc-port -- analyze <file.elf>     # ELF32 MIPS (PS2) or .toy
cargo run -p pc-port -- test <file> --cases 100
cargo run -p pc-port -- scan-injection <file>
cargo run -p pc-port -- run <file.elf> [--max-steps N]   # interpreter-only PS2 run
```

## Open questions for the owner
- None right now. ps2sdk is approved for CI use (AFL-2.0: never copy its code — DECISIONS D19).
