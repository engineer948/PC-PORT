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
   (3) GPU/HLE knowledge. Present the table to the owner and wait for approval.
   More candidates: PPSSPP (MIPS JIT), Dolphin, Cemu (PowerPC recompiler), FEX-Emu, Box64, Rellume (x86), fpPS4, GPCS4,
   Kyty, RetDec, rev.ng, angr, Dynarmic, SPIRV-Cross, glslang, DobieStation. Flag non-reusable licenses (e.g.
   non-commercial/no-derivatives, GPL-2.0-only). Also verify the licenses of the homebrew SDKs named in README/ROADMAP
   (ps2sdk, libxenon, nxdk, PSL1GHT, OpenOrbis): may we use them in CI to build (never distribute) test binaries? Every reuse → CREDITS.md entry + file header (CLAUDE.md rule 7).
   Ask the owner ("ONAY GEREKİYOR") before copying any code or adding any crate.
**STRATEGY (user, 2026-12-01): vertical slice first.** Goal = first ps2sdk "Hello World" homebrew running natively ASAP.
Only build what that program needs; MMI/FPU/VU/GS wait until a program needs them. Order:
  a. Runtime crate: load ELF segments into guest RAM (32 MiB), dispatcher loop (pc → lifted fn via a table, fallback
     interpreter for unknown pc), compile all functions of an ELF into one C file + main (`pc-port build <elf>`).
  b. SYSCALL → Rust/C HLE hook; implement only the syscalls the hello-world ELF uses (find them with the interpreter).
  c. Missing instructions found while running it (likely LQ/SQ, some COP0) — each with difftests.
  d. ps2sdk toolchain in CI to build the hello-world from source (ask owner first: download approval).
1. IR improvements found by the MIPS lifter (Opus) — only if they block a–d: `Switch`/indirect-jump terminator (removes one-block-per-insn for `jr`), `TrapIf` (avoid block splits), IR budget = k × oracle steps. Keep codegen fuzz green.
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
