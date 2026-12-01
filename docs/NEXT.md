# NEXT — handoff for the next session

Read `docs/STATUS.md` and `docs/LESSONS.md` first.

## Pacing (user request, 2026-12-01 — usage limits)
- At most **1 subagent at a time**; default **Sonnet**, Opus only for tricky CPU semantics / failing difftests / security.
- One small task per session, commit + push after each step, rewrite this file **early** (do not wait for the end).
- Do not poll CI in loops; check once at the end.

## 1. Close Phase 0 (do first)
- Check CI of the latest push: `gh api "repos/engineer948/pc-port/actions/runs?per_page=3" --jq '.workflow_runs[]|[.head_sha[0:7],.status,.conclusion]|@tsv'` (first run e8bd917 was green on all 3 OSes + lint).
- Ask the user whether to open a PR from branch `ccr-53e56fba-4px09l` to `main`.
- Optional hardening (security review leftovers): open-once + fstat in `Workspace::read` (L2); escape runs of >2 combining marks in `crates/scan/src/sanitize.rs` (L3).
- Verify README MCP config paths (Claude Code, Claude Desktop, Cursor) against official docs; fetch into `.quarantine/`, run `pc-port scan-injection` on it first.

## 2. Phase 1 — PS2 EE (MIPS R5900) CPU, in `crates/arch-mips` — spec: `docs/ARCH_MIPS.md` (IN PROGRESS, session 1)
Done: ELF32 loader (`crates/platform-ps2`), R5900 integer oracle (`crates/arch-mips`), MCP wiring.
Next (small commits, difftests per step):
0. **License survey of reusable code (user request, 2026-12-01; do this first, no code copying yet):** read the LICENSE files
   (quarantine + scan-injection) of PCSX2, Play!, XenonRecomp, N64Recomp, Xenia, xemu, Cxbx-Reloaded, shadPS4 and the
   `iced-x86` crate; record per project: license, whether compatible with GPL-3.0-or-later, which parts are worth reusing
   (GS/VU, HLE tables, NV2A, GCN→SPIR-V, x86 decoder) in a DECISIONS entry. RPCS3 is GPL-2.0-only → excluded.
   Also survey recompiler/compiler tooling: XenosRecomp, existing PS2 static-recompiler projects (check they exist),
   Ghidra processor specs + PS2 Emotion Engine plugin (to VERIFY our UNVERIFIED R5900 encodings), Sail ISA models
   (MIPS/x86/PPC — second semantic reference), QEMU user-mode as an external second oracle in CI (no code copying),
   remill, Cranelift, yaxpeax/capstone. Rank by value: (1) independent verification of the oracle, (2) x86 decoder,
   (3) GPU/HLE knowledge. Record the table in DECISIONS and report it in the summary.
   More candidates: PPSSPP (MIPS JIT), Dolphin, Cemu (PowerPC recompiler), FEX-Emu, Box64, Rellume (x86), fpPS4, GPCS4,
   Kyty, RetDec, rev.ng, angr, Dynarmic, SPIRV-Cross, glslang, DobieStation. PS2-specific, high value: Play! (HLE of the
   PS2 OS/BIOS — we cannot use a real BIOS), parallel-GS (GS → Vulkan), PCSX2 (GS/VU/SPU2/IPU), ps2sdk (syscall numbers
   and semantics), public community PS2 hardware docs (check their license). Flag non-reusable licenses (e.g.
   non-commercial/no-derivatives, GPL-2.0-only). Also verify the licenses of the homebrew SDKs named in README/ROADMAP
   (ps2sdk, libxenon, nxdk, PSL1GHT, OpenOrbis): may we use them in CI to build (never distribute) test binaries? Every reuse → CREDITS.md entry + file header (CLAUDE.md rule 7).
   **Owner (2026-12-01): reuse WITHOUT asking is allowed** if ALL hold: license read from the project's own LICENSE /
   file headers is GPL-3.0-compatible (MIT, BSD-2/3, Apache-2.0, ISC, zlib, 0BSD, GPL-3.0(-or-later),
   GPL-2.0-or-later, LGPL-2.1/3.0-or-later); quarantine + scan-injection clean; code read and understood; adapted to our
   design; CREDITS.md entry + file header; our tests pass. Skip (never copy): GPL-2.0-only, non-commercial,
   no-derivatives, unclear or missing license, leaked/proprietary SDK material. Report what was reused in the summary.
**GOAL (owner, 2026-12-01): a tool that converts PS2 games generally and automatically — no per-game coding except
rare cases.** Strategy: layer by layer (L1 full EE CPU → L2 runtime + EE kernel/IOP HLE → L3 GS→Vulkan + VU → L4 audio,
pad, CDVD, IPU), following the principles in DECISIONS D17: hybrid engine (interpreter fallback + record unseen code
→ recompile), accurate generic hardware/OS behaviour (no game hacks in core; per-game config file only as last resort),
self-improving `pc-port auto` loop (fixes go into the generic tool), compatibility harness (homebrew corpus in CI;
local user-game reports without game data). Finish PS2, then decide PS3 vs PS4.
**ORDER: run 1 = license survey (item 0 below, already promised to the owner); run 2 onward = hybrid runtime.**
**Hybrid runtime from the start (owner, 2026-12-01)** — before finishing the remaining CPU steps, build the minimal
runtime that runs ANY PS2 ELF: load segments into 32 MiB guest RAM, dispatcher (pc → lifted fn table; anything not
lifted — missing instructions, unknown pc — runs in the reference interpreter), SYSCALL → HLE hook with an "unimplemented
syscall" log. Even the most primitive version must run a program end to end; every later layer moves work from the
interpreter fallback to native code. Then continue the layers.
  **ps2sdk: approved by the owner on condition it is safe** — verify its license from its own files (must allow use in
  CI to build test binaries we never distribute), read every install/build script BEFORE running it, quarantine +
  scan-injection everything. All clean → add a CI job that builds homebrew test ELFs from source (pin versions/commits,
  record in DECISIONS + CREDITS). Anything suspicious → do not add; ask the owner under "ONAY GEREKİYOR".
1. IR improvements found by the MIPS lifter (Opus): `Switch`/indirect-jump terminator (removes one-block-per-insn for `jr`), `TrapIf` (avoid block splits), IR budget = k × oracle steps. Keep codegen fuzz green.
2. ARCH_MIPS step 2: LWL/LWR/LDL/LDR/SWL/SWR/SDL/SDR, LQ/SQ + upper 64-bit GPR halves (adds 32 regs to the RegFile).
3. Step 3: MMI + MULT1/DIV1 (hi1/lo1). Step 4: IR f32 design (PS2 FPU: no NaN/Inf, clamping) then COP1.
4. Runtime: dispatcher (pc → lifted fn), memory map (32 MiB RAM), syscall → HLE hook; first "hello" homebrew.
5. ps2sdk homebrew built in CI from source (ps2dev toolchain — check license, scan install script first).

## 3. Packaging (end of Phase 1, see ROADMAP "Distribution")
- Release workflow on `v*` tags: msi/zip, rpm, deb, tar.gz, AppImage, Flatpak, macOS universal tar.gz.

## 4. MCP backlog
- `list_failing` (failed functions + diffs), `hle_skeleton` (stub + test template), `missing_hle` once syscalls exist.

## Commands
```
cargo build --workspace && cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check
cargo run -p pc-port -- toy-asm examples/toy/sum.s -o /tmp/sum.toy && cargo run -p pc-port -- test /tmp/sum.toy
cargo run -p pc-port -- scan-injection <file>
```

## Open questions for the user
- Phase 1 CI: OK to download the ps2dev toolchain (GPL/AFL/BSD mix) in CI?
