# STATUS

_Last updated: 2026-12-01 (session 1, Phase 0)._

## Phase
**Phase 1 (PS2) IN PROGRESS — R5900 integer core DONE:** ELF32 loader (`platform-ps2`, 14 tests); decoder + oracle + lifter (`arch-mips`, 97 ops, 64 tests): 618 random functions (IR layer) + 160+ functions × 40 states (C layer) + every opcode × 200 states all verified; mutation tests catch delay-slot bugs. ELF/MIPS works end to end in MCP/CLI (`analyze`, `show-function`, `test`, `progress`).

**Phase 0 — architecture-independent core: complete.** CI green on ubuntu, windows, macos, fedora (distro rust+clang container) + lint (run for 7d0fc2c).
No real console architecture exists yet.

## What works (verified locally on Linux, clang 18+)
- `cargo build --workspace`, `cargo test --workspace` (126 passed, 1 ignored perf test; rustc 1.100.1), `cargo clippy -D warnings`, `cargo fmt --check`.
- **IR** (`crates/ir`): i1..i64 types, block-local SSA, builder, validator, evaluator with total semantics.
- **C generator** (`crates/codegen-c` + `crates/runtime/c/pcport_rt.h`): UB-free C11; batch test harness.
- **Difftest** (`crates/difftest`): oracle ↔ IR evaluator ↔ compiled C; reports first register/memory diff.
  - codegen fuzz: 3600 random IR cases (all ops × widths × both endians) eval == C.
- **Toy CPU** (`crates/arch-toy`): 15 instructions, interpreter, discovery, lifter, `.toy` format, assembler, fuzz generator.
  - 300 random programs (IR layer) + 160 random functions × 40 states (C layer) + loop program + exits/traps: all verified.
  - Mutation test: a lifter turning `add` into `sub` is caught on both layers.
- **scan-injection** (`crates/scan`): ~45 rules (AI directives, action/secret requests, hidden Unicode incl. controls, HTML comments, hidden CSS, base64 with recursive decode, whitespace); `UntrustedText` sanitizer.
- **MCP** (`crates/mcp`): tools `analyze_binary`, `show_function`, `run_tests`, `progress_report`, `scan_injection`; workspace confinement; injection suite (hostile symbols/strings, confinement incl. symlinks, malformed-binary fuzz); real stdio JSON-RPC roundtrip test.
- **Security review (Opus, 2026-12-01):** no injection/confinement/code-injection holes found; DoS findings H1–H3, M1, M2, L1, L4 fixed (DECISIONS D12, D13). Open: L2 TOCTOU between canonicalize and read (local attacker only), L3 combining-mark stacking not escaped, spaced-letter detector bypass.
- **CLI** `pc-port`: `analyze`, `show-function`, `test`, `progress`, `scan-injection`, `toy-asm`, `mcp`; `--json`.

## What does not work / not done
- No float/vector IR types; no calls/indirect jumps in IR (needed for MIPS).
- No HLE, no runtime memory map, no GPU.
- MCP tools missing vs. plan: HLE skeleton + test-template generator, failing-function listing beyond `run_tests`.

## Test counts
| crate | tests |
|---|---|
| scan | 34 (+1 ignored perf) |
| arch-toy | 11 (6 unit + 5 difftest) |
| mcp | 9 (6 injection suite + 3 resource limits) |
| ir | 5 · core | 3 · codegen-c | 2 · difftest | 1 (codegen fuzz) · cli | 1 (stdio MCP) |

## Last 5 sessions
1. 2026-12-01 — Phase 0 built (+ Phase 1 start: ELF loader, R5900 oracle; release workflow; v0.0.1 awaiting a maintainer to publish the tag in the GitHub UI) — workspace, IR, C codegen, difftest, toy CPU, scan-injection, MCP server, security review + DoS hardening, docs, CI (4 OS incl. Fedora), package plan (incl. Flatpak).
