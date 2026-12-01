# STATUS

_Last updated: 2026-12-01 (session 1, Phase 0)._

## Phase
**Phase 0 — architecture-independent core: functionally complete; awaiting first CI run on all 3 OSes.**
No real console architecture exists yet.

## What works (verified locally on Linux, clang 18+)
- `cargo build --workspace`, `cargo test --workspace` (61 passed, 1 ignored perf test), `cargo clippy -D warnings`, `cargo fmt --check`.
- **IR** (`crates/ir`): i1..i64 types, block-local SSA, builder, validator, evaluator with total semantics.
- **C generator** (`crates/codegen-c` + `crates/runtime/c/pcport_rt.h`): UB-free C11; batch test harness.
- **Difftest** (`crates/difftest`): oracle ↔ IR evaluator ↔ compiled C; reports first register/memory diff.
  - codegen fuzz: 3600 random IR cases (all ops × widths × both endians) eval == C.
- **Toy CPU** (`crates/arch-toy`): 15 instructions, interpreter, discovery, lifter, `.toy` format, assembler, fuzz generator.
  - 300 random programs (IR layer) + 160 random functions × 40 states (C layer) + loop program + exits/traps: all verified.
  - Mutation test: a lifter turning `add` into `sub` is caught on both layers.
- **scan-injection** (`crates/scan`): ~45 rules (AI directives, action/secret requests, hidden Unicode incl. controls, HTML comments, hidden CSS, base64 with recursive decode, whitespace); `UntrustedText` sanitizer.
- **MCP** (`crates/mcp`): tools `analyze_binary`, `show_function`, `run_tests`, `progress_report`, `scan_injection`; workspace confinement; injection suite (hostile symbols/strings, confinement incl. symlinks, malformed-binary fuzz); real stdio JSON-RPC roundtrip test.
- **CLI** `pc-port`: `analyze`, `show-function`, `test`, `progress`, `scan-injection`, `toy-asm`, `mcp`; `--json`.

## What does not work / not done
- CI not yet observed green on Windows/macOS (workflow written, unverified).
- No float/vector IR types; no calls/indirect jumps in IR (needed for MIPS).
- No HLE, no runtime memory map, no GPU.
- MCP tools missing vs. plan: HLE skeleton + test-template generator, failing-function listing beyond `run_tests`.

## Test counts
| crate | tests |
|---|---|
| scan | 33 (+1 ignored perf) |
| arch-toy | 11 (6 unit + 5 difftest) |
| mcp | 6 (injection suite) |
| ir | 5 · core | 3 · codegen-c | 2 · difftest | 1 (codegen fuzz) · cli | 1 (stdio MCP) |

## Last 5 sessions
1. 2026-12-01 — Phase 0 built: workspace, IR, C codegen, difftest, toy CPU, scan-injection, MCP server, docs, CI.
