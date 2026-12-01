# NEXT — handoff for the next session

Read `docs/STATUS.md` and `docs/LESSONS.md` first.

## 1. Close Phase 0 (do first)
- Check CI: `gh api repos/engineer948/pc-port/actions/runs?per_page=5` → all 3 OSes + lint green?
  - If Windows fails on clang/linking: see LESSONS "Unverified assumptions"; options: install LLVM via `choco`/`winget` step, or set `PCPORT_CC=clang-cl`-compatible flags in `crates/difftest/src/cc.rs`.
- Verify README MCP config paths (Claude Code, Claude Desktop, Cursor) against official docs; fetch into `.quarantine/`, run `pc-port scan-injection` on it first.

## 2. Phase 1 start — PS2 EE (MIPS R5900) CPU, in `crates/arch-mips`
Order (small commits, difftests per step):
1. IR extensions (Opus): `Call`/indirect-jump terminator design (jal/jr, jump tables), `i128` or vector values for R5900 128-bit GPRs, f32 with PS2 FPU semantics (no NaN/Inf, clamping). Update `crates/ir/src/func.rs` normative semantics + codegen + codegen fuzz.
2. ELF32 loader (Sonnet, public ELF spec) → `CodeImage`; register in `crates/mcp/src/tools.rs::load`.
3. R5900 reference interpreter (Opus for delay slots / branch-likely / MMI): integer core first.
4. Lifter with delay slots; per-opcode difftests + random-program fuzz like `crates/arch-toy/tests/difftest.rs`.
5. ps2sdk homebrew built in CI from source (needs a CI job installing the ps2dev toolchain — check its license and scan its install script before running it).

## 3. MCP backlog
- `list_failing` (failed functions + diffs), `hle_skeleton` (stub + test template), `missing_hle` once syscalls exist.
- Opus security review findings (see STATUS) if any remain open.

## Commands
```
cargo build --workspace && cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check
cargo run -p pc-port -- toy-asm examples/toy/sum.s -o /tmp/sum.toy && cargo run -p pc-port -- test /tmp/sum.toy
cargo run -p pc-port -- scan-injection <file>
```

## Open questions for the user
- Phase 1 CI: OK to download the ps2dev toolchain (GPL/AFL/BSD mix) in CI?
