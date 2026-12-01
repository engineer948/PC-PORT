# NEXT — handoff for the next session

Read `docs/STATUS.md` and `docs/LESSONS.md` first.

## 1. Close Phase 0 (do first)
- Check CI of the latest push: `gh api "repos/engineer948/pc-port/actions/runs?per_page=3" --jq '.workflow_runs[]|[.head_sha[0:7],.status,.conclusion]|@tsv'` (first run e8bd917 was green on all 3 OSes + lint).
- Ask the user whether to open a PR from branch `ccr-53e56fba-4px09l` to `main`.
- Optional hardening (security review leftovers): open-once + fstat in `Workspace::read` (L2); escape runs of >2 combining marks in `crates/scan/src/sanitize.rs` (L3).
- Verify README MCP config paths (Claude Code, Claude Desktop, Cursor) against official docs; fetch into `.quarantine/`, run `pc-port scan-injection` on it first.

## 2. Phase 1 — PS2 EE (MIPS R5900) CPU, in `crates/arch-mips` — spec: `docs/ARCH_MIPS.md` (IN PROGRESS, session 1)
Order (small commits, difftests per step):
1. IR extensions (Opus): `Call`/indirect-jump terminator design (jal/jr, jump tables), `i128` or vector values for R5900 128-bit GPRs, f32 with PS2 FPU semantics (no NaN/Inf, clamping). Update `crates/ir/src/func.rs` normative semantics + codegen + codegen fuzz.
2. ELF32 loader (Sonnet, public ELF spec) → `CodeImage`; register in `crates/mcp/src/tools.rs::load`.
3. R5900 reference interpreter (Opus for delay slots / branch-likely / MMI): integer core first.
4. Lifter with delay slots; per-opcode difftests + random-program fuzz like `crates/arch-toy/tests/difftest.rs`.
5. ps2sdk homebrew built in CI from source (needs a CI job installing the ps2dev toolchain — check its license and scan its install script before running it).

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
