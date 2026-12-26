# DECISIONS

Dated decision records. Format: context → options → decision → consequences.
Newest at the bottom. Never delete; mark superseded entries instead.

---

## D1 — 2026-12-01 — One Rust binary (`pc-port`)
- **Context:** End users (and AI agents) need one tool that works the same on Windows, Linux, macOS.
- **Options:** (a) Python tooling + C runtime; (b) C++; (c) Rust workspace producing one binary.
- **Decision:** (c). Cargo workspace, one binary `pc-port` containing recompiler, runtime pieces, CLI and MCP server.
- **Consequences:** No Python/Node for users. Memory-safe parsing of hostile binaries. Cross-compiles easily. Contributors need Rust.

## D2 — 2026-12-01 — Generated code is portable C11
- **Context:** Recompiled code must build with a native compiler on all three OSes and be readable by humans/AIs.
- **Options:** (a) C11; (b) C++; (c) LLVM IR / Cranelift JIT; (d) Rust source.
- **Decision:** (a) C11, compiled with clang everywhere (same compiler = fewer per-OS surprises).
- **Consequences:** Simple, debuggable output, prior art (N64Recomp/XenonRecomp emit C/C++). Generated code avoids all UB: arithmetic on `uint64_t`, no signed ops (see LESSONS "integer promotion").

## D3 — 2026-12-01 — Vulkan for graphics (MoltenVK on macOS)
- **Context:** GPU translation (GS, Xenos, NV2A, RSX, GCN) needs one modern API on all three OSes.
- **Options:** Vulkan (`ash`), wgpu, OpenGL, per-OS native APIs.
- **Decision:** Vulkan via `ash`; macOS via MoltenVK. GCN shaders → SPIR-V later.
- **Consequences:** Lowest-level control (needed for console GPU quirks); macOS depends on MoltenVK coverage. Not used yet (Phase 0 has no GPU).

## D4 — 2026-12-01 — MCP as the primary AI interface
- **Context:** The project's distinguishing feature is AI-assisted work with machine verification; it must work with any AI client.
- **Options:** (a) custom plugin per editor; (b) MCP server; (c) CLI only.
- **Decision:** MCP server `pc-port mcp` (stdio, official Rust SDK `rmcp`) is primary; every tool is also a CLI subcommand with `--json`; a built-in agent mode (`pc-port auto`) comes later.
- **Consequences:** Works with Claude Code/Desktop, Cursor, VS Code... MCP surface is a security boundary (D8).

## D5 — 2026-12-01 — License GPL-3.0-or-later
- **Context:** Must stay open source forever; reuse of other emulator/recompiler code.
- **Options:** MIT/Apache (permissive), GPL-2.0, GPL-3.0-or-later, AGPL.
- **Decision:** GPL-3.0-or-later. Anyone may use/modify/sell; distributed versions stay GPL.
- **Consequences:** MIT/BSD/Apache-2.0/GPL-3.0-compatible code may be reused with attribution. **GPL-2.0-only code (e.g. RPCS3) must NOT be copied** — incompatible with GPL-3.0; reimplement from public docs instead.

## D6 — 2026-12-01 — Opus orchestrator + Sonnet/Opus subagents
- **Context:** Long multi-session project; sessions have no memory; work varies in difficulty.
- **Decision:** Main session (Opus) plans, delegates, reviews, owns `docs/*`. Opus subagents for architecture, tricky CPU semantics, difftest debugging, GPU/threading, security review; Sonnet for scaffolding, pattern-following code, tests from spec, docs, CI. Sonnet failing twice → escalate to Opus. Subagent reports are claims; the orchestrator re-runs tests.
- **Consequences:** Memory docs are the only cross-session state; they must stay short and accurate.

## D7 — 2026-12-01 — IR design: block-local SSA, total semantics, guest state in a register file
- **Context:** Need one IR for MIPS, PowerPC, x86, SPU that the IR evaluator and C backend execute identically.
- **Options:** (a) full SSA with phis; (b) block-local SSA temporaries, state flows through registers/memory (recompiler style); (c) direct instruction → C templates with no IR.
- **Decision:** (b). Values live only within a block; registers are fields of a context struct; every op has fully defined results (div by zero, shift ≥ width, signed overflow). Integer types i1..i64 only for now.
- **Consequences:** Trivial to evaluate and to emit as C; the C compiler does the register allocation/optimization. Floats/vectors (VU, VMX128, SPU) must be added with explicit, total semantics (NaN/denormal rules per arch) — see NEXT.

## D8 — 2026-12-01 — Differential testing in three layers, C via a batch harness process
- **Context:** Verification rule: interpreter vs compiled C must match on random states.
- **Options for running C:** (a) compile to a shared library and `dlopen`; (b) compile a harness executable and exchange states via files.
- **Decision:** (b). One C compile per batch of functions; states exchanged as little-endian files (not stdin/stdout, avoids Windows text mode). Layers: oracle ↔ IR evaluator (fast, no compiler) ↔ compiled C. "Verified" requires both.
- **Consequences:** Crash in generated code cannot crash the tool; no `unsafe` FFI; portable. Cost: ~0.3 s per compile. Non-terminating cases (oracle hits step limit) are skipped because generated C has no budget.

## D9 — 2026-12-01 — Untrusted binary text never reaches generated code
- **Context:** Symbol names/strings in a binary can be hostile (prompt injection, C comment breakout).
- **Decision:** Generated C/IR names derive only from addresses (`fn_<addr>`); identifiers are checked with `is_c_ident`; binary text appears only in MCP/CLI output wrapped as `UntrustedText`.
- **Consequences:** Generated code is less pretty (no symbol names). A later option: emit names into a separate, escaped JSON map.

## D10 — 2026-12-01 — Dependencies (all pinned with `=`, lockfile committed)
| crate | why |
|---|---|
| `serde`, `serde_json` | JSON output for MCP/CLI; de-facto standard |
| `clap` | CLI parsing; de-facto standard |
| `regex` | injection detector patterns; linear-time engine (no ReDoS) |
| `thiserror`, `anyhow` | error types (libs / binary) |
| `tempfile` | temp dirs for C harness builds |
| `rmcp` | **official** MCP Rust SDK (modelcontextprotocol/rust-sdk, Apache-2.0) |
| `tokio` | async runtime required by rmcp |
| `schemars` | JSON Schema for MCP tool arguments (required by rmcp macros) |
No RNG crate: own SplitMix64 so fuzz seeds stay reproducible across versions.

## D11 — 2026-12-01 — Toy CPU as the Phase-0 proof
- **Context:** Prove loader → lifter → IR → C → difftest before tackling MIPS R5900.
- **Decision:** An imaginary 15-instruction 32-bit big-endian Harvard CPU with flags, hardwired r0, div-by-zero edge case and its own container format/assembler.
- **Consequences:** Exercises endianness, flags, hardwired registers, traps, exits into other functions, loops. Harvard model sidesteps self-modifying code (real archs must handle code in data memory later).

## D12 — 2026-12-01 — Resource limits on every MCP tool call (from Opus security review)
- **Context:** Review found no injection/confinement holes but several single-call DoS paths: quadratic function discovery, all difftest cases held in memory (process abort kills the server), unbounded clang/harness runs, unbounded output.
- **Decision:** Global discovery budget (`4 × code words + 4096` insns, ≤ 20k insns per function — truncation is sound because leaving the set is an exit); `run_tests` ≤ 256 functions and ≤ 20k total cases per call (`functions_omitted` reported); C check skipped for functions without terminating cases or > 50k IR insts (≤ 400k per harness); clang 180 s / harness 120 s wall-clock timeouts with kill; `show_function` text ≤ 64 KiB and ≤ 500 insns; ≤ 2 concurrent tool calls; compiler errors escaped and temp paths redacted.
- **Consequences:** Large real binaries need paging (`function` filter) — acceptable; revisit limits with real PS2 ELFs.

## D13 — 2026-12-01 — scan-injection severities
- **Decision:** Generic action phrases ("run the following command", "git push", "open a PR", "add this dependency") are **Medium**, not High: they occur in almost every legitimate README. Destructive/exfiltration patterns (`curl|sh`, `rm -rf`, force push, agent-config edits, secret names) stay High. The second detection pass removes all escaped/invisible characters and folds fullwidth + common Cyrillic/Greek look-alikes.
- **Consequences:** Medium findings still mark `UntrustedText` as flagged. Known gaps: non-English, encodings other than base64 (spaced letters: closed by D56).

## D14 — 2026-12-01 — Package formats
- **Context:** User asked which packages will be delivered (rpm for Fedora, exe for Windows, ...).
- **Decision:** Tool: msi+zip (Windows), rpm, deb, tar.gz, AppImage, Flatpak (Linux; added at the user's request), universal tar.gz + Homebrew (macOS), via a tag-triggered release workflow, first at the end of Phase 1. Recompiled games are never distributed by the project (copyright); a future `pc-port package` packages a user's own build locally. Flatpak also for that later GUI runner. CI additionally tests Fedora with distro toolchains.
- **Consequences:** Release tooling (cargo-deb / rpm generation / WiX) is CI-only, not a runtime dependency; to be added and justified when the release workflow is written.

## D15 — 2026-12-01 — First release v0.0.1 now (supersedes the "first release at end of Phase 1" part of D14)
- **Context:** User asked to publish a release immediately.
- **Decision:** Tag-triggered `release.yml` builds msi+zip, deb, rpm, flatpak, Linux tar.gz, macOS universal tar.gz, each smoke-tested where possible; `v0.*` tags are GitHub pre-releases. CI-only packaging tools (not runtime deps): cargo-deb 3.8.0, cargo-generate-rpm 0.21.1, WiX Toolset 5.0.2 (dotnet tool), flatpak-builder from Ubuntu. Flatpak uses the freedesktop **SDK** as runtime because it contains a C compiler needed by `pc-port test`.
- **Consequences:** AppImage and Homebrew deferred (AppImage tooling is an unpinned external binary; Homebrew needs a tap repo). Release notes must state the toy-CPU-only scope.

## D16 — 2026-12-01 — PS2 disc protection and ported code
- **Context:** User asked whether DRM/encryption ends up in a port made from their own disc.
- **Facts (from public knowledge, consistent with PCSX2's model):** PS2 copy protection lives in the disc's physical format and the console's drive controller; the main executable on the disc is a plain, unencrypted ELF. The tool decrypts nothing.
- **Decision:** Game code is recompiled as-is, including any in-game checks; we never add features that remove or bypass such checks. Ported output contains the game's own code and is never distributed by the project. For later platforms with encrypted executables the user must supply already-decrypted files (CLAUDE.md legal rule 1).

## D17 — 2026-12-01 — PS2 goal: general, automatic conversion (owner decision)
- **Goal:** convert PS2 games without per-game coding (rare exceptions allowed), as fast as possible.
- **Principles:**
  1. **Hybrid engine:** statically recompiled code runs natively; code not seen at build time (disc overlays, IRX/ELF
     modules loaded at runtime, unresolved indirect jumps) runs in the reference interpreter and is recorded; the next
     `pc-port build` recompiles it. Static recompilation alone can never see all code.
  2. **Accurate, generic emulation** of the PS2 OS/IOP (HLE), GS and VU — behaviour from documentation and tests, never
     game-specific hacks in the core. Per-game settings only in a separate config file, as a last resort.
  3. **Self-improving AI loop** (`pc-port auto`): on failure collect traces (pc, missing syscall, GS state), let the model
     fix the *generic* layer, verify with tests, keep the fix for all games.
  4. **Compatibility harness:** homebrew corpus tested in CI; users run their own games locally and get a
     boots/stops-at report — no game data ever leaves their machine or enters the repo.
  5. Cadence: one scheduled run per day + manual runs by the owner.
  0. **Hybrid from the start (owner, 2026-12-01):** the minimal runtime with interpreter fallback comes first, so even the
     most primitive version runs programs end to end.
  6. **Minimize unseen code ahead of time (owner idea):** before the first run, scan the user's whole disc dump for every
     executable (main ELF, extra ELFs, IRX modules) and recompile all of them statically; targets found at runtime are
     recorded and recompiled on the next build. The interpreter is only the safety net for truly dynamic code; a later
     option is a JIT for those parts (Cranelift on top of our IR — clang cannot be used at runtime).
- **Estimate (2026-12-01, rough):** most simple/medium games convert automatically after ~12–18 months at 1 run/day,
  ~8–12 months at 2/day.

## D18 — 2026-12-01 — No closed-source components (owner decision)
- Nothing closed-source is bundled, linked or loaded as an optional plugin (e.g. DLSS, proprietary RTX SDK parts). Upscaling
  and frame generation use open implementations (FSR, MIT — verify). Recorded as CLAUDE.md legal rule 8.

## D19 — 2026-12-01 — Reuse license survey (licenses read from each project's own files, quarantined + scanned clean)
"Compatible" = may be adapted into our GPL-3.0-or-later code (with CREDITS.md entry + file header). Re-check the
specific file's header before copying (projects can contain differently licensed files).

| Project | License (verified) | Reusable? | Most valuable for us |
|---|---|---|---|
| Play! (PS2) | BSD-2-Clause | ✅ | PS2 OS/BIOS HLE, IOP modules, VU |
| PCSX2 (PS2) | GPL-3.0 | ✅ | GS, VU, SPU2, IPU behaviour |
| DobieStation (PS2) | GPL-3.0 | ✅ | compact EE/GS/VU reference |
| PPSSPP (MIPS, PSP) | GPL-2.0-or-later (file headers) | ✅ | MIPS JIT/semantics ideas |
| ps2sdk | AFL-2.0 | ⚠️ CI tool only | AFL is GPL-incompatible: never copy its code; using it to build test ELFs we never distribute is fine |
| ps2toolchain | BSD-2-Clause | ✅ (CI) | toolchain build scripts |
| XenonRecomp / XenosRecomp (360) | MIT | ✅ | PowerPC recompiler, Xenos shader translation |
| N64Recomp | MIT | ✅ | recompiler design, function tables |
| Xenia (360) | BSD-3-Clause | ✅ | 360 kernel HLE, Xenos |
| Dolphin (PowerPC) | GPL-2.0-or-later (headers) | ✅ | PowerPC semantics |
| Cemu (Wii U PowerPC) | MPL-2.0 (not "incompatible with secondary licenses") | ✅ | PowerPC recompiler |
| xemu (Xbox) | GPL-2.0-or-later (file headers; QEMU-based, check each file) | ✅ per file | NV2A |
| Cxbx-Reloaded (Xbox) | GPL-2.0-or-later (file headers) | ✅ | Xbox kernel HLE |
| PSL1GHT (PS3 SDK) | MIT | ✅ (CI) | homebrew SDK |
| RPCS3 (PS3) | GPL-2.0-only | ❌ never | — |
| shadPS4 (PS4) | GPL-2.0-or-later (SPDX headers) | ✅ | PS4 HLE, GCN → SPIR-V |
| fpPS4 (PS4) | LGPL-2.1 | ✅ | PS4 HLE |
| Kyty (PS4) | MIT | ✅ | PS4 HLE, GCN |
| GPCS4 (PS4) | GPL-3.0 | ✅ | PS4 HLE |
| OpenOrbis toolchain | GPL-3.0 | ✅ (CI) | PS4 homebrew |
| iced (x86 decoder) | MIT | ✅ | x86/x64 decoding (Xbox, PS4) |
| FEX-Emu, Box64 (x86) | MIT | ✅ | x86 flag semantics |
| Dynarmic | 0BSD/ISC-style | ✅ | JIT design |
| remill, Ghidra, Cranelift/wasmtime | Apache-2.0 | ✅ | lifter ideas, SLEIGH specs (verify encodings), JIT backend |
| RetDec | MIT | ✅ | decompiler ideas |
| angr | BSD-2-Clause | ✅ | analysis ideas |
| rev.ng | GPL-2.0 (whole project, depends on QEMU) | ❌ (unclear "or later") | — |
| Sail ISA models | BSD-2-Clause, except ASL-derived Arm parts | ✅ (non-Arm models) | second semantic reference for MIPS/x86 |
| QEMU | GPL-2.0 overall, mixed files | ⚠️ per file | external second oracle in CI (no copying) |
| Capstone | BSD-style (LICENSES/) | ✅ | disassembly cross-check |
| SPIRV-Cross, glslang | Apache-2.0 (glslang mixed) | ✅ | shader pipeline |
| AMD FSR2 | MIT | ✅ | upscaling |
| dxvk-remix | zlib (DXVK); NVIDIA parts need separate check | ⚠️ | open parts only (CLAUDE.md rule 8) |
| OptiScaler | GPL-3.0 | ✅ | upscaler switching reference |
| parallel-GS, nxdk, libxenon, FidelityFX-SDK | LICENSE file not found at the repo root / repo not found | ❓ | check again before use (nxdk README: mixed BSD/OpenXDK) |

## D20 — 2026-12-01 — Remove `pc-port auto`; the automatic loop runs through MCP (owner decision)
- **Context:** `pc-port auto` would call model APIs with the user's API key (token costs). The owner uses a Claude
  subscription and wants no API keys or token handling in the tool.
- **Decision:** no `pc-port auto`, no API keys. PC-PORT exposes MCP tools + an MCP **prompt/workflow** ("port this
  binary" / "fix this port") that tells the AI client which tools to call in which order: `diverge` (first diverging
  function), `missing_report` (missing syscalls / GS features / instructions, with frequency counts), `show_function`,
  `run_tests`, rebuild, re-run. The AI client edits code with its own tools; PC-PORT's MCP still has no shell/write tool.
- **Fix flow:** fixes are generic (never per-game in the core), each comes with a synthetic test (no game data);
  contributing upstream is a normal PR prepared by the AI client with the user's consent; CI runs every test so
  conflicting fixes cannot both land. Supersedes the `pc-port auto` parts of D4 and D17.

## D21 — 2026-12-01 — Hybrid IOP, not pure HLE (owner question)
- **Problem:** pure HLE of the IOP only covers Sony's standard BIOS modules; many games ship their own IRX modules
  (custom sound/streaming/CDVD), which pure HLE would have to imitate per game — against D17.
- **Decision:** standard BIOS IOP modules → HLE (we cannot ship the real, copyrighted BIOS; behaviour adapted from
  Play!, BSD, with CREDITS). The game's own IRX modules → really executed on an emulated IOP CPU (R3000A, MIPS I:
  reuse our MIPS interpreter/lifter with an IOP register/memory model) and statically recompiled like EE code (whole-disc
  pre-scan finds them).

## D22 — 2026-12-01 — Repository split plan and platform order (owner decision)
- **Now:** repository stays `PC-PORT`, focused on PS2; nothing is moved yet.
- **Later (when PS3 work starts):** this repository becomes **`pc-port-core`** (IR, codegen, difftest, MCP, scan,
  runtime basics); PS2-specific crates (`arch-mips`, `platform-ps2`, PS2 GS/IOP/runtime) move to **`pc-port-2`**, which
  depends on `pc-port-core`; PS3 gets its own repo on the same core. Shared core instead of forks, so fixes reach all.
- **Names:** no console trademarks in repo/binary names (CLAUDE.md rule 5) — the planned names use numbers only.
- **Platform order:** PS2 first (proof + first video), then PS3 (largest user benefit: RPCS3 needs a strong PC),
  then the others; PS4/PS5 last (crowded field: shadPS4, fpPS4, Kyty).

## D23 — 2026-12-01 — PS2 runtime skeleton: interpreter-first, syscall HLE hook, private debug-print number
- New crate `crates/runtime-ps2`: guest state = MIPS register file + 32 MiB RAM (addresses masked, like main-RAM
  mirrors); `Machine::run_interp` steps the reference interpreter under a step budget. Lifted native code + dispatcher
  are added on top later; the interpreter stays the fallback for any pc that is not lifted (D17 hybrid engine).
- `SYSCALL` → HLE hook: number in `v1`, args `a0..a3`, result `v0` (public ps2sdk ABI). Unknown numbers are logged
  (deduplicated, capped) and return 0 so programs keep running — the log feeds `missing_report` later.
- Debug print uses a **PC-PORT private number `0x50435054`** ("PCPT"), far outside the kernel's range, instead of
  guessing a real kernel call. Alternative rejected: reusing a real syscall number (could collide with real programs).
- Guest output is untrusted: the CLI escapes everything but printable ASCII/newline/tab; JSON marks it `untrusted`.

## D24 — 2026-12-01 — Native build (`pc-port build`): resume-point entries, embedded data, fixed exit codes
- Every discovered function is lifted and emitted into ONE C file with a generated `main`: sorted `(pc, fn)` table +
  binary-search dispatcher; `SYSCALL` traps go to a C copy of the `runtime-ps2` HLE (kept in sync by tests that compare
  native vs `run_interp` output and exit status).
- The dispatcher can only start functions at their entry, so discovery adds **resume points** as extra entries
  (`discover_with_entries`, iterated to a fixpoint): call targets, call return sites (`call + 8`), the instruction after
  each `SYSCALL`, and the target of a static branch whose delay slot is a `SYSCALL`. Splitting a function there keeps
  the semantics (leaving the instruction set = exit to the dispatcher). Alternative rejected for now: per-instruction
  entry labels inside functions (bigger code; revisit with the IR switch terminator).
- Unknown pc → exit status 125 ("needs interpreter at pc X"), fatal trap → 126, guest `Exit(s)` → `s & 0xff`.
  Part 3 replaces the 125 stop with an interpreter fallback.
- Guest segments are embedded as C byte arrays (≤ 16 MiB) for now; the ROADMAP output layout (data read from the user's
  own dump at run time) comes with real ps2sdk ELFs. The port prints guest output raw (it *is* the program);
  `pc-port run` escapes it because it prints into the tool's own terminal session.

## D25 — 2026-12-01 — Interpreter fallback in native ports: Rust runtime as a static library (owner chose option b)
- New crate `crates/port-rt` (`staticlib` + `rlib`, lib name `pcport_rt`): thin C ABI (`pcp_rt_new/ram/syscall/interp/
  flush`) over `runtime-ps2::port::PortRt`. The generated port links it → still **one executable**, no DLL.
- The Rust side owns guest RAM (C gets the pointer, no copies); registers are exchanged as a `u64` array in
  register-file order (`pcp_save`/`pcp_load` generated). One HLE (`hle::syscall`) and one interpreter loop
  (`interp_loop`) serve both `pc-port run` and ports — the C copy of the HLE from D24 is gone.
- Fallback: unknown pc or `ds = 1` → interpreter until the pc is a lifted entry again; each fallback pc logged once.
- Alternative rejected: (a) a C copy of the interpreter (two oracles to keep in sync as the CPU grows).
- Cost: the tool must ship the prebuilt library per OS (`libpcport_rt.a` / `pcport_rt.lib`); users still need only
  clang. Link flags per OS in `native::rt_link_args` (Linux from `rustc --print native-static-libs`; macOS/Windows
  lists verified by CI). Windows uses `-fms-runtime-lib=dll` to match Rust's dynamic CRT.

## D26 — 2026-12-01 — Fallback feedback loop through a log file next to the port
- A port appends each new interpreter-fallback pc to `<exe stem>.fallback.txt` next to itself (deduplicated across
  runs, errors ignored). `pc-port build` reads `<output>.fallback.txt` automatically (and `--entries <file>`) and adds
  the pcs as discovery entries, so code reachable only via computed jumps is lifted on the next build.
- The log is untrusted input (anyone can edit it): strict parser (`native::parse_entry_list`: one 32-bit address per
  line, `#` comments), capped at 65 536 entries; malformed lines fail the build with the line number.
- Alternative rejected for now: the port rewriting/rebuilding itself (needs the compiler at play time).

## D27 — 2026-12-01 — PREF, CACHE, EI, DI decoded as "no effect" for now
- ps2sdk code uses them (PREF in memcpy, CACHE in cache flushes, EI/DI around critical sections). Our model has no
  caches and no interrupts yet, so all four are architectural no-ops in the oracle and the lifter (109 ops).
- CACHE is privileged in user mode on MIPS; PS2 programs run in kernel mode, so no trap.
- EI/DI must become real (COP0 Status.EIE) when interrupts/threads are modelled; until then a program that relies on
  DI to block an interrupt cannot observe a difference because nothing interrupts it.

## D28 — 2026-12-01 — TyraCraft is the "north star" test program (owner decision)
- First real 3D target: **TyraCraft** (open-source voxel game on the open-source **Tyra** PS2 engine, which renders
  3D through VU1). It needs almost everything (EE CPU, kernel HLE, IOP pad/file I/O, DMA/VIF/VU1, GS), so it is not
  the first program to *run*, but the program that *steers* the work: build it from source in CI early (ps2dev
  toolchain), run it with `pc-port run`, and make the first point where it stops the next task.
- Test ladder before it: ps2sdk samples → a PS2 Doom port with Freedoom data (2D/audio/pad) → Tyra demos → TyraCraft.
  The first commercial 3D game is tried only after that, with the owner's own legal copy on the owner's machine.
- Legal: we never copy their code into this repo; CI clones and builds them (like ps2sdk, D19). Before adding each
  one: read the license from its own repository (Tyra was listed as Apache-2.0 — verify), quarantine + scan-injection
  per docs/AUTOMATION.md §4. Search results (2026-12-01) are only leads, not verified facts.

## D29 — 2026-12-01 — TyraCraft: owner-supplied prebuilt ELF for local north-star runs (owner decision)
- The owner chose option (2) of the VCL question: use the authors' prebuilt TyraCraft ELF ("v0.86.140 pre-alpha",
  sha256 `f4f62a54113796d7286ffbac1f235914e0abdb69d48bf3464ad7db68cef7b1eb`), supplied by the owner. It is never
  committed to the repo or uploaded to CI (CLAUDE.md rule 2/4); it lives only in `.quarantine/` of a session.
- Checked 2026-12-01: valid ELF32 LE MIPS (entry 0x100000, one segment), 10 embedded IOP modules (ELF type 0xFF80),
  no host executables/scripts/archives, URLs only to the project's own pages, scan-injection: only C++ mangled names.
  ClamAV signature download is blocked by the session network policy (database.clamav.net → 403).
- Building TyraCraft from source in CI stays blocked on the VCL question (open-source replacement wanted).

## D30 — 2026-12-01 — 128-bit GPRs as two i64 halves (no IR i128 type yet)
- R5900 GPRs are 128 bits. The register file keeps `r0..r31` (low 64 bits, unchanged) and adds `r0h..r31h` (upper
  64 bits, register ids 37..68). Ordinary instructions write only the low half and leave the upper half unchanged
  (R5900 behaviour as observed by PCSX2; UNVERIFIED on hardware). LQ/SQ move both halves; MMI will too.
- Why: no new IR type, so the evaluator, C generator, difftest and native ports handle it unchanged; MMI lanes are
  ≤ 64-bit operations on the halves anyway. Alternative (IR `i128`) rejected for now: touches every IR layer.
- LQ/SQ: address `(base + imm) & !15`, never traps (the low 4 bits are ignored).

## D31 — 2026-12-01 — COP0 registers as plain storage in the CPU core; time belongs to the runtime
- Register file gains `c0r0..c0r31` (i32, ids 69..100). MFC0 sign-extends, MTC0 stores the low word. Only these two
  instructions touch them; EI/DI stay no-ops (D27) until interrupts are modelled.
- Count (9) does **not** advance per instruction. Alternative (increment Count in the interpreter and in every lifted
  instruction) rejected: costs native speed and couples CPU difftests to a timing model. Plan: the runtime advances
  Count (and raises timer interrupts) at block/syscall boundaries once programs need it — a program that busy-waits
  on Count will show up as a step-limit stop in the north-star run.
- MF0/MT0 words with non-zero low 11 bits (R5900 debug / performance-counter forms) stay reserved (trap RI), so they
  surface as a visible stop instead of silently wrong values.
- Kernel syscalls 60/61/62/100 (SetupThread/SetupHeap/EndOfHeap/FlushCache) got minimal HLE (stack at the top of RAM
  for `stack == -1`, heap up to the stack bottom); numbers UNVERIFIED until the generated syscall table (accel. C).
  → numbers verified the same day against ps2sdk's `syscallnr.h` (facts only, CREDITS).

## D32 — 2026-12-01 — SIF: "IOP already booted" HLE answer; next milestone = HLE IOP command/RPC layer
- sceSifGetReg/sceSifSetReg (121/122) keep a small register store; unwritten SMFLAG reads SIFINIT|CMDINIT|BOOTEND
  and SUBADDR a placeholder IOP buffer address — the EE behaves as after a finished IOP boot. sceSifSetDChain = no-op.
- TyraCraft then sends `SIF_CMD_INIT_CMD` with sceSifSetDma (119) and polls `SIF_SREG_RPCINIT` (an EE-side array the
  IOP fills with a SIF_CMD_SET_SREG command, normally delivered by the DMA-ch5 interrupt handler that the program
  registered with AddDmacHandler/_EnableDmac, syscalls 18/22).
- Plan (not built yet): HLE IOP in Rust — sceSifSetDma parses the EE's DMA descriptors, decodes SIF command packets
  and answers them; replies go back by writing the EE receive buffer and running the registered DMAC handler
  (needs a minimal interrupt/handler-call model in the runtime). Then RPC: SifBindRpc/SifCallRpc to HLE servers
  (module loading for the embedded IRX, file I/O, pad, audio) — the hybrid-IOP design of D21 decides which IRX run
  interpreted (IOP R3000A core) and which are replaced by HLE.
- Built the same day (owner: "go to the next big task"): `crates/runtime-ps2/src/iop.rs` decodes EE → IOP packets
  from sceSifSetDma; answers INIT_CMD(opt 1) with SET_SREG(RPCINIT, 1), RPC_BIND with RPC_END + a placeholder server
  handle for **any** server id (so the program proceeds and its calls show up), RPC_CALL with RPC_END and no return
  data (counted in the run report as "unimplemented IOP RPC"). Delivery: packet → EE `pktbuf` (via SIF system
  register 1), then every enabled SIF0 DMAC handler runs as a nested guest call (`a0` = 5, return address
  0xFFFFFFF0, all registers restored, 1M-step budget). Mutation-tested (not restoring registers is caught).

## D33 — 2026-12-01 — Semaphores: single-threaded placeholder until threads exist
- CreateSema hands out ids; DeleteSema/SignalSema/iSignalSema/WaitSema/PollSema succeed immediately. Correct only as
  long as no thread really has to block (today the HLE IOP answers synchronously inside sceSifSetDma, so a WaitSema
  on an RPC reply is already satisfied). Real semaphores come with the thread model (ROADMAP Phase 1 item 6).
- Test programs must not use 0x40 (= CreateSema) as an "unknown syscall" any more; they use 0x43 (unassigned).
- **Superseded by D43** (real threads and semaphores).

## D34 — 2026-12-01 — FPU registers hold raw 32-bit patterns; arithmetic needs its own design
- `f0..f31` are i32 registers (ids 101..132). LWC1/SWC1 (aligned like LW/SW), MFC1 (sign-extends), MTC1 move bit
  patterns only — no float semantics, so NaN-like patterns survive unchanged.
- Open: FPU arithmetic (ADD/SUB/MUL/DIV.S, C.cond, CVT, BC1x, FCR31). PS2 FPU is not IEEE (no NaN/Inf, denormals
  flushed, round toward zero, results clamped to ±max). Plan: IR ops on i32 bit patterns with one PS2-float
  reference implementation in Rust (evaluator/oracle) and the same algorithm in the C runtime header; differential
  tests keep them equal; hardware accuracy UNVERIFIED until a hardware test exists. Shared with VU0 macro ops.

## D35 — 2026-12-01 — VU0 registers as two i64 halves; vf0 constant
- `vf0..vf31` are stored as `vfNl` (x | y << 32) and `vfNh` (z | w << 32), ids 133..196, like the GPR halves (D30).
  vf0 reads (0, 0, 0, 1.0) and ignores writes. LQC2/SQC2 (address & !15, like LQ/SQ — UNVERIFIED), QMFC2/QMTC2
  (`.I` interlock bit decoded, no effect). VU0 arithmetic waits for the float design (D34).

## D36 — 2026-12-01 — HI1/LO1 as two more i64 registers; PMFHL/PMTHL subset
- The R5900 HI/LO are 128 bits (pipeline 1 = upper half, used by MULT1/DIV1/MADD1 and PMFHL/PMTHL). Added `hi1`,
  `lo1` (ids 197, 198) and MFHI1/MFLO1/MTHI1/MTLO1, PMFHL.LW/UW/LH, PMTHL.LW (keeps the upper words). Saturating
  PMFHL.SLW/SH and MULT1/DIV1/MADD1 stay reserved until a program needs them. Semantics from public R5900
  descriptions as remembered — UNVERIFIED (Ghidra EE spec check = accelerator A).

## D37 — 2026-12-01 — IOP reboot in the HLE; SMFLAG is a flag register
- EE writes to SMFLAG clear bits (ps2sdk's IOP reset clears BOOTEND/SIFINIT/CMDINIT one by one and waits for them).
  SIF_CMD_RESET_CMD starts an HLE "reboot" that completes on the next SMFLAG read: all three bits set again, the
  HLE IOP forgets the EE buffer, RPC init and bound servers (reports are kept).
- Next blocker after this: the EE programs DMAC channel 2 (GIF, `D2_CHCR` at 0x1000A000) and waits for STR to clear.
  Guest RAM is a masked 32 MiB array, so hardware addresses currently alias low RAM — an MMIO layer (DMAC, GIF, GS
  privileged registers, INTC) is the next milestone; it also feeds the GS software renderer (NEXT step 2).

## D38 — 2026-12-01 — MMIO: a `Bus` for the interpreter; PS2 devices with instant DMA
- `arch-mips::interp::step_bus` asks a `Bus` before every data access; `step` = no devices, so differential tests
  are unchanged (the IR/C layers have no bus). `runtime-ps2::devices::Devices` claims the scratchpad
  (0x7000_0000, 16 KiB) and 0x1000_0000..0x2000_0000 (also via kseg0/1): a sparse register store (≤ 1024 pages)
  with side effects for DMAC CHCR (STR → transfer runs to completion at once, normal + source-chain mode incl.
  call/ret, then STR cleared and D_STAT bit set), D_STAT/I_STAT (write-1-to-clear low half, toggle high half) and
  I_MASK (toggle). GIF (ch 2) data goes to a capped log for the GS layer; other channels are counted.
  Register addresses / tag layout from public docs as remembered — UNVERIFIED.
- **Native ports do not use the bus yet** (lifted loads/stores go to masked RAM): device accesses in lifted code are
  wrong until the C runtime gets the same range check + callback. Native ports are not used for the north star.
- Result: TyraCraft sends 5.7M GIF qwords — it draws its own assertion screen ("Failed to load Applying SBV
  Patches sbv_patch_enable_lmb", irx_loader.cpp:86; text read with `run --trace-pc` from its font routine).
  The ps2sdk SBV patch scans the IOP kernel's module tables in IOP RAM (RPC_RDATA / smem) — the HLE IOP has no IOP
  RAM or kernel structures yet. Options: (a) GS software renderer first → first image = that screen; (b) IOP RAM +
  HLE loadfile/kernel-table model so library code like SBV works (generic, many homebrew use it).

## D39 — 2026-12-01 — GS software renderer as its own crate, fed live by GIF DMA (owner: "a first, then b")
- `crates/gpu-ps2` (no dependencies): GIFtag PACKED/REGLIST/IMAGE parser, 4 MiB local memory with the PSMCT32/24
  page/block/column layout, host→local transfers, points/lines/triangles (list/strip/fan, flat + Gouraud, top-left
  fill rule)/sprites, scissor, FBMSK; `snapshot` reads the displayed frame via PMODE/DISPFB/DISPLAY; minimal PNG
  writer (stored deflate, no dependency). Textures, alpha blending, depth test, other formats are counted in
  `Unsupported`, not drawn. It is the reference the Vulkan layer will be tested against.
- Alternatives: render in the Vulkan layer directly (rejected: owner wants the CPU renderer first, two renderers
  cross-check each other); log GIF data and render afterwards (rejected: the log would be huge; live is simpler).
- `runtime-ps2::devices` feeds GIF DMA (channel 2) straight into it; `pc-port run --frame out.png` writes the frame.
  **First image (2026-12-01): TyraCraft's assertion screen, text readable.** Layout tables / register fields from
  public docs as remembered — UNVERIFIED; fill-rule tested with shared-edge coverage for both windings.

## D40 — 2026-12-01 — Library-function HLE: stub SDK functions that only make sense on real hardware (owner chose this)
- Problem: ps2sdk's `sbv_patch_*` functions scan the IOP **BIOS** in IOP RAM (LOADCORE/MODLOAD export tables, 7 exact
  LOADFILE instructions at a fixed offset) and patch it. We have no BIOS and never will (CLAUDE.md rules 2/3).
- Rejected: a fake IOP kernel image containing the expected BIOS instruction words (imitates BIOS firmware, legally
  grey). Chosen (owner, 2026-12-01): `runtime-ps2::libhle` finds such functions in the loaded program by signature
  and replaces their first two instructions with `jr ra; li v0, 0` before the run (interpreter and `pc-port build`).
- Signature = the function's IOP code template in the program's data (facts from ps2sdk's public source, matched
  only) + the function that loads its address with lui/addiu + a `jal` to its prologue. Short templates need
  library context (next to the LMB template or a shared callee). Every patch is listed in the run report.
- Rules: only functions whose whole purpose is real-hardware/BIOS specific AND whose effect the HLE provides itself
  (here: LoadModuleBuffer over RPC, no prefix check, no FILEIO bugs); generic per SDK library, never per game.
- Result: TyraCraft passes all three SBV patches (enable_lmb, disable_prefix_check, fileio) and starts loading its
  IOP modules: LOADFILE RPC (server 0x80000006, function 6 ×9), 0x80000003 functions 1/2, 0x80000593 function 1.


## D41 — 2026-12-02 — HLE IOP RPC servers, step 1: IOP RAM, LOADFILE, IOP heap, return data, RPC_RDATA
- Problem: TyraCraft loads its IOP modules with `SifExecModuleBuffer` (alloc IOP heap → SIF DMA the IRX → LOADFILE
  function 6) and needs real answers (module id, heap address); the HLE answered every call with no data.
- Chosen: `HleIop` gets 2 MiB IOP RAM (lazily allocated) that stores whatever the EE DMAs to non-command IOP addresses
  (send data lands before the packet: ps2sdk's `_SifSendCmd` puts it first in the same `sceSifSetDma`). Each bound
  server's receive buffer is `sd + 0x100` in IOP RAM (server area moved to 0x1C0000). HLE servers read their
  arguments there and return reply words; the reply (cut to `recv_size`) is written to the EE `recvbuf`
  immediately in the SIF DMA syscall (instant DMA, D38), before RPC_END is delivered. RPC_RDATA copies IOP RAM → EE.
- Servers: LOADFILE 0x80000006 functions 0 (file load: path recorded) and 6 (buffer load: name from the IRX
  `.iopmod` segment, PT 0x70000080, name at +26) → success + module id, nothing runs (IOP code is not emulated);
  IOP heap 0x80000003 functions 1/2: first-fit, 16-byte aligned, 0x20000..0x1C0000. Unknown calls are still counted.
- Module names are untrusted binary-derived bytes: capped (64), escaped with `escape_untrusted` in the CLI JSON
  (`iop_modules`, `"untrusted": true`). Rejected: running IRX code on an IOP interpreter (far later, only if a game
  needs module behaviour that HLE servers cannot give).

## D42 — 2026-12-02 — HLE FILEIO server: read-only host files next to the ELF; fixed CD clock
- Problem: after loading IOP modules, ps2sdk programs open data files through the FILEIO RPC server (0x80000001)
  and newlib's `time()` asks the CD sCmd server (0x80000593, function 1 = read clock).
- Chosen: `fileio.rs` implements FILEIO open/close/read/lseek (functions 0/1/2/4). Files are **read-only** (any
  write/create/append bit → -EACCES) and confined to one root: the ELF's folder (`Machine::host_root`, set by
  `pc-port run`). Guest paths are untrusted: device prefix `host`/`cdrom`/`cdfs`/`mass` (+digits) or none; ISO `;1`
  suffix stripped; `\` and `/` separators; `..` → -EACCES; printable ASCII only (no `<>:"|?*`); depth ≤ 32; then
  canonicalized and checked to stay inside the root — again on every read (symlink swap). Memory card / ROM / HDD
  devices → -ENOENT. Files are not kept open or cached: each read opens, seeks and reads (≤ 32 MiB); ≤ 32 open fds
  (from 3). Read data goes straight to the EE buffer (instant DMA); the `_fio_read_data` block gets size1 = size2 = 0
  so the EE completion handler copies nothing. Open attempts are logged (≤ 64, escaped, `"untrusted": true`).
- CD clock: fixed 2000-01-01 00:00:00 (BCD), result 1 — reproducible runs beat a real date for differential testing.
- Rejected: writing host files (save data needs its own design: a per-port save folder, later), mapping `mc0:` now,
  caching whole files in memory (unbounded), case-insensitive lookup (add when a dump needs it). Native ports have no
  host root yet (FILEIO → -ENOENT there).

## D43 — 2026-12-02 — EE threads + semaphores: priority scheduling, switches only at the top level
- Problem: every ps2sdk program starts a "top thread" (`InitThread`: priority-0 thread, then main lowers itself to 1)
  and libraries block on semaphores; the D33 placeholders let every WaitSema succeed and never ran other threads.
- Chosen (`crates/runtime-ps2/src/threads.rs`): thread table (≤ 256, id 1 = main, priority 0, created on the first
  thread/semaphore call — programs without threads run unchanged) and semaphore table (≤ 256, ids from 1). Calls:
  Create/Delete/Start/Exit/ExitDelete/Terminate, Change priority, Rotate ready queue, ReleaseWait, GetThreadId,
  ReferThreadStatus, Sleep/Wakeup/CancelWakeup, Create/Delete/Signal/Wait/Poll/ReferSemaStatus, incl. `i…` variants
  (matched by exact number: `-n` is not always the `i` form of `n`). Lower number = higher priority; equal priorities
  never preempt; RotateThreadReadyQueue yields. StartThread: fresh registers, `a0 = arg`, `gp`, 16-byte aligned stack
  top, `ra` = 0xFFFFFFE0 (returning = ExitThread).
- Syscalls change *states* only; the register swap is `Threads::dispatch`, called by the interpreter loop and the
  native port after the syscall and its IOP deliveries — never inside a nested handler (interrupt) call, whose
  register restore would otherwise clobber the new thread. Native ports need nothing else: the C dispatcher reloads
  all registers after every syscall and looks the new pc up (resume points after SYSCALL exist, D26).
- No runnable thread → run stops with trap `TRAP_DEADLOCK` (0x201) instead of spinning: no interrupts/alarms exist
  yet that could wake anyone; the stop point says what to build next. Run report: `thread_switches`.
- Rejected: time slicing (the EE kernel has none), host threads (nondeterministic), keeping placeholders as a
  fallback (hides real waits). Not yet: SuspendThread/ResumeThread, event flags, alarms, Dis/EnableDispatchThread.

## D44 — 2026-12-02 — Interrupts: deterministic instruction clock, VSync every 4.92M instructions, idle skip
- Problem: frame loops wait for VSync (INTC handler + semaphore, or polling GS CSR VSINT); without interrupts a wait
  only VSync can end stops as `TRAP_DEADLOCK` (D43), and COP0 Count never moved (D31).
- Chosen (`crates/runtime-ps2/src/intc.rs`): time = guest instructions executed (`Intc::clock`, handler instructions
  included); one field = 4,920,000 instructions (294.912 MHz / 59.94 Hz, 1 instruction ≈ 1 cycle); VBLANK_E 22/262 of a
  field later. No host time → reproducible runs. At an event, between two instructions: GS CSR VSINT set + FIELD
  toggled, I_STAT bit raised, and every enabled handler of an enabled cause runs as a nested call
  `handler(cause, arg, 0)` (same mechanism as the SIF DMAC handler); then `schedule` (D43 dispatch). GS cause 0 is
  raised with VBLANK_S unless GS IMR masks VSync (reset value: all masked). Missed fields are skipped, not replayed.
- Idle: when every thread waits, the clock jumps to the next event and its handlers run; deadlock only after 1200 idle
  events (~10 s of guest time) — so waiting costs no host time.
- Syscalls: AddIntcHandler(2) 0x10 (`next` ignored: appended), RemoveIntcHandler 0x11, _EnableIntc/_DisableIntc
  0x14/0x15 (+ `i` −0x1a/−0x1b), Enable/DisableIntcHandler 0x5C/0x5D, GsGetIMR/GsPutIMR 0x70/0x71. GS CSR writes:
  bits 0–4 write-1-to-clear. COP0 Count = low 32 bits of the clock (interpreter only).
- Not yet: COP0 Status IE/EIE and EI/DI (interrupts always deliverable between instructions), handler return-value
  chain semantics (all handlers run), timers (TIM0–2, alarms), interrupts in native ports (they run in the
  interpreter fallback only; native code does not advance the clock).

## D45 — 2026-12-02 — GS software renderer step 2: textures (PSMCT32/24) and alpha blending
- Chosen (`crates/gpu-ps2/src/raster.rs`): sprites and triangles sample TEX0 textures in PSMCT32/24 with nearest
  filtering (texel = floor(coordinate)); UV (PRIM.FST = 1, 1/16 texels) interpolated linearly, STQ (FST = 0)
  interpolated as s, t, q and divided per pixel (perspective-correct) × texture size; CLAMP modes repeat / clamp /
  region clamp / region repeat; TFX modulate / decal / highlight / highlight2 with TCC; PSMCT24 alpha from TEXA
  (TA0, AEM). Alpha blending (PRIM.ABE) for every primitive: `((A − B) × C >> 7) + D`, clamped, source alpha kept.
- Floating point only in the reference renderer (STQ is f32 on the GS anyway); the later Vulkan layer is compared
  with tolerance on STQ edges, exactly on UV.
- Not yet (counted in `unsupported`): CLUT formats PSMT8/4 + CLUT load, PSMCT16 textures, bilinear/mipmaps (TEX1),
  textured points/lines, depth test, alpha test, FBA/PABE/COLCLAMP off, dithering.

## D46 — 2026-12-02 — GS step 3: depth test, Z writes, alpha test
- Chosen: vertices keep z (32-bit from XYZ2/3, 24-bit from XYZF2/3); z interpolated exactly (i128 barycentric) in
  triangles, linearly on lines, the second vertex's z for sprites. TEST.ZTE with ZTST never/always/≥/>, Z buffer
  PSMZ32/24 (ZBUF ZBP, ZMSK; same width as the frame), own block swizzle table for Z formats. Alpha test (ATE,
  ATST 8 modes, AREF, AFAIL keep / frame only / Z only / RGB only) runs before the depth test.
- ZTE = 0 (prohibited on hardware) = no depth test and no Z write. PSMZ16/16S → counted as unsupported.
- Not yet: destination alpha test (DATE/DATM), PSMZ16, fog, bilinear, CLUT textures.

## D47 — 2026-12-03 — GS step 4: all memory layouts, CLUT loads, indexed + 16-bit textures
- Chosen: one generic `mem::locate(psm, base, bw, x, y) → Loc {word, shift, bits}` for every GS format (32/24-bit
  colour + Z, PSMCT16/16S, PSMZ16/16S, PSMT8, PSMT4, PSMT8H/4HL/4HH) with `read`/`write` of bit fields; old
  `addr`/`write_px` replaced (`addr` kept for one-pixel-per-word formats). Block tables hard-coded from memory; the
  8/4-bit column swizzle is *computed* (half swap in rows 2-3 of even / rows 0-1 of odd columns, lane = 2·(x/8)+row/2)
  and tested against remembered table rows + "every format fills a page exactly once". UNVERIFIED like D39.
- CLUT: 512 raw entries in `Gs::clut`, loaded when TEX0_n/TEX2_n is written with an indexed PSM (CLD 0–5 with
  CBP0/CBP1). CSM1 only: T8 = 16×16 rectangle with index bits 3/4 swapped, T4 = 8×2 at CSA × 16; CPSM CT32/16/16S.
  CSM2 counted (`clut_csm2_loads` in the run report), not loaded. Simplification: real hardware stores CT32 entries
  split across the two 256-halfword halves; our flat buffer gives the same lookups for the CSA uses we know of.
- 16-bit colour: `pack16` (5:5:5:1, A = a ≥ 0x80), `expand16` (`c << 3`, alpha from TEXA TA0/TA1/AEM); FBMSK reduced
  to 16 bits; a 16-bit destination's alpha reads as 0x80/0 for blending. Z16 saturates at 0xFFFF. No dithering (DTHE).
- Transfers: host→local for every format (pixels packed little-endian; 4-bit low nibble first).
- Not yet: CSM2, bilinear/mipmaps, DATE, dithering, local→host/local transfers.

## D48 — 2026-12-03 — GS step 5: bilinear filtering, local→local copies, SIGNAL/FINISH/LABEL
- Filtering: TEX1 LCM/MMAG/MMIN/L/K read per primitive. LOD = K (LCM = 1) or log2(1/|q|)·2^L + K (LCM = 0; q = 1
  for FST = 1, UNVERIFIED); LOD ≤ 0 → MMAG, else MMIN. Bilinear = four CLAMP-wrapped texels around (u − 0.5, v − 0.5),
  4 fraction bits per axis, `Σ c·w >> 8`, on every channel incl. alpha. Mipmaps not implemented: MMIN 2/3 → nearest,
  4/5 → linear, both on level 0; MXL > 0 with a mipmap MMIN is counted (`mipmapped_prims`). Alternative (mipmaps now)
  rejected: needs MIPTBP1/2 + LOD per pixel; no run has asked for it yet.
- TRXDIR 2 copies immediately when written: raw values via `mem::locate` for source and destination, pixel by
  pixel in TRXPOS.DIR order (overlap behaves as that order implies), coordinates wrap at 2048, destination bits outside
  its field kept (CT24 alpha). Copies between formats of different pixel size are done raw and counted
  (`mixed_size_copies`) — real hardware reinterprets memory there. Local→host (TRXDIR 1) still only counted
  (`local_to_host`; the field `local_to_host_or_local` was split).
- SIGNAL/LABEL update SIGLBLID (`Gs::siglblid`, masked by the upper word; MMIO 0x12001080), SIGNAL/FINISH set CSR bits
  0/1 (FINISH immediately: drawing is instant). Events reach the INTC as the GS cause after the instruction that
  started the GIF DMA, unless GS IMR SIGMSK (bit 8) / FINISHMSK (bit 9) masks them (bits from memory, UNVERIFIED).
  No GS stall on a second SIGNAL, no HSync/EDW events.

## D49 — 2026-12-03 — FPU arithmetic: PS2 float model as integer soft-float, one IR instruction
- TyraCraft stops on `C.LE.S` (first FPU arithmetic). Chosen: `Inst::Fp { op: FpOp, a, b }` on `i32` bit patterns
  (add, sub, mul, div, sqrt, rsqrt, cvtsw, cvtws, max, min, ceq, clt, cle; compares give `i1`). The normative
  semantics live in `crates/ir/src/ps2float.rs` (Rust, used by the IR evaluator **and** the MIPS oracle) and the same
  integer algorithms in `pcport_rt.h` (`pcp_f_*`). No host floating point anywhere: no FMA contraction, no
  double rounding, no x87/NEON/MSVC differences.
- Model (UNVERIFIED, from public R5900 descriptions as remembered): no NaN/Inf (exponent 255 is ordinary),
  denormal inputs → ±0, truncation to 24 bits (exact result + sticky bit), overflow → ±0x7FFFFFFF, underflow → ±0,
  x/0 → ±max (also 0/0), sqrt(|x|), rsqrt = div(a, sqrt(b)) with two truncations, CVT.W.S saturating. FCR31 O/U/D/I
  flags not modelled (compiled code reads only the C bit). MADD/MSUB = product truncated, then sum truncated.
- ABS/NEG/MOV stay integer IR (bit operations, no flushing).
- Rejected: host `f32` + fix-ups (C compilers may contract or double-round; results could differ per OS — the
  verification rule needs bit-exact Rust == C); a PS2 add with the hardware's exact guard-bit behaviour (unknown
  without a hardware test; the sticky-bit truncation is the documented approximation).
- Same functions will serve VU0/VU1 (they share the float format; VU clamping/flags differ — separate decision).

## D50 — 2026-12-03 — FILEIO write to the tty and GETSTAT
- TyraCraft calls FILEIO function 3 (write) on fd 1 for its `printf` log and function 12 (getstat) on `mass:/`.
  write: fd 1/2 → reply `size`; the `mis` head bytes from `_fio_write_arg.aligned` plus the rest read from EE RAM
  (`ptr + mis`) go to the program's output stream like the PC-PORT debug print (same cap, escaped by the CLI as
  untrusted). Host files stay read-only (-EACCES), unknown fds -EBADF. Rejected: a separate "IOP tty" channel in the
  report — one output stream is simpler and is what a user sees on a PS2 dev console.
- getstat: `resolve_entry(.., dirs = true)` also accepts directories; the device root (`mass:/`) is the host root.
  io_stat_t = mode (FIO_S_IFDIR 0x1000 / FIO_S_IFREG 0x2000 | 0x1FF, permission bits UNVERIFIED), attr 0, size,
  zero times, hisize; written to the EE pointer. Missing → -ENOENT.

## D51 — 2026-12-05 — VU0 macro mode, part 1: vector float model, shared VU op module, ADD/SUB/MUL/MADD/MSUB/OP
- Float model: VU lanes use the **same PS2 float functions as the FPU** (`ps2float`, D49): no NaN/Inf, denormal inputs
  → ±0, truncation, overflow → ±max, underflow → ±0; MADD/MSUB = product truncated, then sum truncated (UNVERIFIED,
  like D49). VU-specific: per-lane dest mask (x = bit 3 … w = bit 0 of the 4-bit field at bits 24..21), broadcast
  (`bc` = ft lane x/y/z/w), I and Q operands, a 128-bit ACC. MAC/status/clip flags are **not** modelled yet
  (macro part 2: flags, then compiled code that reads them). Clamping of *inputs* (PCSX2-style "clamp modes") is a
  host-float emulator workaround, not hardware behaviour → not needed with integer soft-float.
- Shared VU op module `pc_port_ir::ps2vu`: `Vec4 = [u32; 4]`, `VuArith` (Add, Sub, Mul, Madd, Msub, Op = outer
  product), `VuSrc` (Vec, Bc(lane), I, Q), `operand`, `lane`, `merge(dest)`, halves ↔ lanes. The MIPS oracle uses it
  now; the VU1 interpreter (SCHEDULE 3) reuses it for its upper ops. It lives in the IR crate next to `ps2float`
  because the IR evaluator owns the float reference; it has no MIPS knowledge.
- Outer product: lane x = fs.y·ft.z, y = fs.z·ft.x, z = fs.x·ft.y (OPMULA → ACC, OPMSUB → fd = ACC − product). Only
  dest = xyz decodes; any other dest → reserved (RI), so an unexpected form shows up instead of guessing w.
- New registers (ids after `facc`): `vaccl`, `vacch` (i64 halves, like vf), `vu0i`, `vu0q` (i32 float patterns;
  written by CTC2/VDIV in part 2). vf0 stays (0, 0, 0, 1.0) as a source and ignores writes (D35).
- Encodings (COP2, bit 25 = CO): special1 funct (fd forms) and special2 index `((w >> 6) & 31) << 2 | (w & 3)` with
  funct 0x3C..0x3F (ACC forms) use the same 6-bit code: bc 0x00/0x04/0x08/0x0C/0x18 (ADD/SUB/MADD/MSUB/MUL + lane),
  q 0x20/0x24/0x21/0x25/0x1C, i 0x22/0x26/0x23/0x27/0x1E, vector 0x28/0x2C/0x29/0x2D/0x2A, OP 0x2E. From memory of
  public R5900/VU descriptions, UNVERIFIED (Ghidra EE spec check = SCHEDULE 7). For i/q forms the ft field is ignored
  on decode and zero in the canonical encoding.
- Lifting: per lane on i32 values extracted from the halves (`trunc`/`lshr`), `Inst::Fp` per lane, repacked; masked
  lanes keep the old value. No new IR instruction (rejected: a vector IR type — four scalar ops are enough for the C
  backend and keep the evaluator simple).

## D52 — 2026-12-04 — Generic ray tracing layer (planned, owner request)
- Goal: ray-traced effects for PS2 games that never had them, **without per-game shaders**. Generic core, per-game data
  at most.
- Scene recovery: GS vertices carry screen X/Y, depth Z and perspective Q (= 1/w); with the viewport and a field of view
  (estimated from the projection, or set per game) every vertex maps back to camera space. No per-game VU1 microcode
  analysis needed for this path. Alternative (capturing world space inside VU1 microprograms) kept for later — it is
  per-game work.
- HUD separation by heuristics (no depth test, front-most, orthographic, late in the frame) + optional per-game hints.
- Effects added on top of the original image: AO, reflections, sun-direction shadows, small indirect light. Rejected
  as generic: full path tracing — PS2 lighting is baked into textures/vertex colours, so it would be counted twice.
- Vulkan ray tracing extensions through `ash` (open standard), feature-gated and OFF by default; own open denoiser
  (SVGF-style). No closed components (CLAUDE.md rule 8); dxvk-remix/RT64 only as references after a license check.
- Per-game "graphics packs": data only (FOV, sun, HUD hints, material tags), validated, signed, reviewed like community
  patches; never in the core repo (CLAUDE.md rule 6). Depends on the community patch system (D53).

## D53 — 2026-12-04 — Community patch system (owner request)
- Where: a **separate community repository** (e.g. `pc-port-patches`), never the core repo (CLAUDE.md rule 6). Created
  by the owner or with explicit owner permission. The core repo only ships the format, the applier and a template.
- Format: TOML, data only. A file names one game build by serial + ELF sha256 (title is a free-text label); each patch
  is `address` + `expect` (original word) + `replace`. No scripts, no downloads, no game code, assets, logos or images.
  `expect` makes a patch inapplicable to any other build. Strict schema, size limits, text escaped on display.
- Review pipeline: (1) CI on every PR — schema, hash format, size limits, no binary files, `pc-port scan-injection`;
  (2) AI review by a daily scheduled task — plausibility, suspicious or injected text, legal red flags (code, assets) —
  comments only, never merges, notifies the owner in Turkish; it cannot test the patch in the game (contributors and
  users report that); (3) owner approval for every merge (owner decision 2026-12-03); (4) the merged index is signed
  with the owner's ed25519 key (open-source tooling, e.g. minisign format); the private key never enters any repo.
- PC-PORT side: no network unless the user runs `pc-port patches update`; signature verified before use; patch applied
  only on an exact ELF hash + `expect` match; every patch OFF by default, toggled in the F1 overlay; patch text is
  untrusted data (same rules as binary-derived text).
- Legal: game names only as labels; serial/hash identify the build; takedown (DMCA) process documented; contributors
  confirm the patch is their own work. Graphics packs for the RT layer (D52) use the same pipeline.
- Rejected: patches in the core repo (rule 6); executable patch scripts (security); unsigned downloads.

## D54 — 2026-12-06 — VU0 macro mode, part 2: flags, divide unit, conversions, moves, integer registers
- **Flags** (all UNVERIFIED, from memory of public VU descriptions; check with a hardware test later):
  - MAC (16 bits): for lane l (x = bit 3 … w = bit 0, like dest) Z = result exponent 0, S = result sign bit,
    U = the final rounding step underflowed (non-zero exact result packed as ±0), O = it overflowed (saturated to
    ±max); bits Z 0–3, S 4–7, U 8–11, O 12–15. Lanes not in dest get 0. Written by every FMAC op
    (ADD/SUB/MUL/MADD/MSUB/OPMULA/OPMSUB, ACC forms included); NOT by MAX/MINI/ABS/MOVE/MR32/ITOF/FTOI/CLIP.
    MADD/MSUB/OPMSUB flags come from the final add/sub only (product O/U ignored).
  - Status (12 bits): Z/S/U/O (bits 0–3) = OR over the MAC groups after each FMAC op; I/D (bits 4/5) = last
    DIV/SQRT/RSQRT; bits 6–11 = sticky copies (OR-ed in by the same writes). CTC2 writes only bits 6–11.
  - Clip (24 bits): VCLIPw.xyz shifts it left by 6 and sets +x −x +y −y +z −z (bits 0–5) for fs.x > |ft.w|,
    fs.x < −|ft.w|, … in the D49 compare order (denormals = 0). Only dest = xyz decodes.
- **O/U detection** needs the inside of the soft-float pack step → two new IR ops `fp.addou`, `fp.mulou` (i32 result:
  bit 0 = U, bit 1 = O of `add`/`mul` with the same operands; sub = add with the sign of b flipped, exact in D49). Same
  algorithm in `ps2float` (`add_flags`, `mul_flags`) and `pcport_rt.h`. Rejected: guessing O/U from the result alone
  (an exact ±max or a true 0 would be misflagged).
- **Divide unit:** VDIV Q = fs.fsf / ft.ftf, VSQRT Q = sqrt(ft.ftf), VRSQRT Q = fs.fsf / sqrt(ft.ftf) (D49 functions).
  D = divisor zero and dividend non-zero; I = 0/0, or (SQRT/RSQRT) divisor negative non-zero. Q is written at once
  (no 7-cycle latency); VWAITQ and VNOP are no-ops.
- **Conversions:** VITOFn = cvt.s.w then × 2^-n (exact), VFTOIn = × 2^n then cvt.w.s (saturating), n ∈ {0, 4, 12, 15};
  composed from existing FpOps. VABS clears the sign bit; VMAX/VMINI = D49 max/min per lane (new `VuArith::Max/Min`,
  fd forms only, no Q form); VMOVE/VMR32 (x←y, y←z, z←w, w←x) are bit moves; all dest-masked, vf0 writes dropped.
- **Integer registers:** `vi1..vi15` (i16 storage, vi0 = 0), `vu0st`, `vu0mac`, `vu0clip`, `vu0r` (i32 storage, masked to
  12/16/24/23 bits). VMTIR vi[it] = low 16 bits of fs.fsf; VMFIR ft.dest = sext16(vi[is]); VIADD/VISUB/VIAND/VIOR/VIADDI
  (5-bit signed imm) on 16 bits.
- **CFC2/CTC2** (rd = control register number): 0–15 vi (read zero-extended), 16 status, 17 MAC (read-only), 18 clip,
  20 R, 21 I, 22 Q; the value is sign-extended from 32 bits like CFC1. Others (19, 23–30) read 0 and ignore writes.
  **CTC2 to 31 (CMSAR1 = start VU1) and VCALLMS/VCALLMSR (start a VU0 microprogram) trap with `TRAP_VU` (0x102)**:
  no VU microcode runs yet, so a game that needs it stops visibly at that pc instead of silently skipping (D28).
- Encodings (from memory, UNVERIFIED until SCHEDULE 7): special1 MAX bc 0x10, MINI bc 0x14, MAXi 0x1D, MINIi 0x1F,
  MAX 0x2B, MINI 0x2F, IADD 0x30, ISUB 0x31, IADDI 0x32, IAND 0x34, IOR 0x35, CALLMS 0x38, CALLMSR 0x39; special2
  ITOF 0x10–0x13, FTOI 0x14–0x17, ABS 0x1D, CLIP 0x1F, NOP 0x2F, MOVE 0x30, MR32 0x31, DIV 0x38, SQRT 0x39, RSQRT 0x3A,
  WAITQ 0x3B, MTIR 0x3C, MFIR 0x3D; DIV fields fsf = bits 21–22, ftf = bits 23–24; CFC2 rs = 2, CTC2 rs = 6 (bit 0 =
  interlock, ignored). Not implemented (decode → RI): VLQI/VSQI/VLQD/VSQD/VILWR/VISWR (VU0 data memory), R ops, BC2x.
- Cost: every FMAC op now also computes MAC/status in generated C. Accepted for correctness; a later pass can drop
  flag computation whose result is overwritten before being read (Performance item, SCHEDULE 29).

## D55 — 2026-12-06 — DMA-end interrupts (DMAC handlers), _DisableDmac, SetGsCrt
- When a DMA transfer started by an instruction completes (instant DMA, D38), the run loop handles the channel right
  after that instruction, like the kernel's DMAC interrupt handler: if the channel's D_STAT mask bit (CIM, bit 16 + ch)
  is set, every enabled `AddDmacHandler` handler of the channel runs as a nested call `handler(ch, 0, 0)` (same
  mechanism as INTC handlers, D44), then D_STAT CIS of the channel is cleared (acknowledged); the scheduler runs
  afterwards so an `iSignalSema` in the handler can wake a thread. Masked channels keep CIS set for polling code.
- `_EnableDmac(ch)` / `_DisableDmac(ch)` (syscalls 22/23) enable/disable the handlers and set/clear the CIM bit.
  Return values 0 (UNVERIFIED). INTC cause 1 (DMAC) itself is kernel-internal and not raised to user INTC handlers.
- `SetGsCrt` (syscall 2) records (interlace, mode, ffmd) and returns; the frame size still comes from the GS display
  registers. Motivation: TyraCraft deadlocks in WaitSema after its first GIF DMA (NEXT 1); this is the likely missing
  signal, unconfirmed until the ELF is re-measured. SIF0 handlers keep their own path (packet delivery, D32).

## D56 — 2026-12-06 — scan-injection: spaced-out letters ("i g n o r e  p r e v i o u s")
- **Context:** Open bypass since the 2026-12-01 security review: word-based rules never see a word when every letter
  stands alone. Two shapes: word gaps kept (`i g n o r e  a l l`) and uniform spacing where word breaks are gone.
- **Decision:** New module `crates/scan/src/detect/spaced.rs`. A *run* = single letters/digits each separated by exactly
  one char of the same separator kind (space, `.`, `-`, `_`, `*`, `|`, `/`, `+`, `~`, `,`, `·`, `•`, NBSP); a different
  or wider separator ends the run. Only inputs with a run of ≥ 4 letters are treated. Then (1) all regex rules run on
  a copy with every run (≥ 2 letters) glued into one word; (2) for lines holding a run of ≥ 6 letters, the whole line
  reduced to lower-case letters/digits is matched by separator-free variants (spaces and `\b` removed) of the High
  directive/action/secret rules (`rules::squashed_rules`). Runs after the invisible-char/look-alike normalization.
- **Alternatives:** a fixed list of squashed key phrases (simpler, but every new rule would need a twin); squashing all
  text (separator-free rules would match inside ordinary words: "has an aim" → "asanai").
- **Consequences:** Columns of findings from (1) refer to the joined copy (lines exact), (2) points at the run/word start.
  Squashed variants of rules that need real whitespace or `_` (rm -rf, env var names) simply never match there.
  Spaced benign text (letter-spaced titles, acronyms, bit lists) is tested clean; release perf test covers 5 MB hostile
  spaced input (< 0.5 s).

## D57 — 2026-12-06 — `crates/scan` published separately as `injectguard` under MIT (owner decision)
- **Context:** The owner wants standalone, widely usable pieces of PC-PORT. The scanner has no PC-PORT dependencies
  (only `regex`, `serde`) and every commit to it came from this project's own sessions, with no outside contributor or
  third-party code (nothing in CREDITS.md), so the owner can relicense it.
- **Decision:** New repo `engineer948/injectguard` (MIT): copy of `crates/scan` + a CLI (`--json`, `--fail-on`,
  `--hook` for agent PostToolUse hooks), example, CI (3 OSes, lint, MSRV 1.88, `cargo package`). Publishing to
  crates.io is done by the owner (`cargo publish` with their own token). `crates/scan` stays in PC-PORT unchanged for
  now (GPL-3.0-or-later; MIT code may later be pulled in as a dependency, which is GPL-compatible).
- **Consequences:** Two copies until PC-PORT switches to the `injectguard` crate: fix scanner bugs in injectguard first
  and port them back (or switch the dependency once it is on crates.io).

## D58 — 2026-12-06 — scan-injection hardening after a red-team pass (done in injectguard, ported back)
- **Context:** Owner asked for a heavy security test of injectguard (= `crates/scan`). A 60-attack corpus found only
  13/60 flagged High (narrow phrasing, no decoding, few look-alikes, English only). Fuzzing (300k inputs) and 24
  hostile 5 MB inputs found no panics, no escaping leaks and no DoS.
- **Decision:** New rules (prompt leak, jailbreak/safety override, "from now on", fake end-of-document, fake tool/system
  tags, markdown-image/URL exfiltration, env dumps, off-screen CSS, i18n directive rules for TR/DE/ES/FR/PT/IT/RU/ZH/JA);
  `detect/decode.rs`: lines with entities, `%xx`, `\u`/`\x` escapes, hex, short base64 (16–39 chars), markup inside
  words, leetspeak, ROT13 or reversed keywords are decoded into a *masked* copy (other lines emptied → exact line
  numbers, cost only for changed lines) and rescanned; only High directive/action/secret findings are taken from it.
  More look-alike folding (math alphabets, circled, small caps, combining marks); `\n`/`\r`/`\t` escapes are word
  separators. Decoded base64 blobs use a light directive check (`blob_hits`) instead of a full rescan.
- **Alternatives:** a `RegexSet` for directive checks (measured 3–7× slower on long inputs: big sets lose the lazy DFA);
  full rescans of decoded blobs (2 s on 100k blobs).
- **Consequences:** 57/60 on the tuned corpus, 38/40 on attacks written before tuning; no new High findings on 4,200
  real files nor on our own docs; every hostile 5 MB input < 1 s. Corpora in `crates/scan/tests/data/` (redteam.rs) and
  a deterministic fuzz test. `ai.role_override` and `ai.role_prefix` are narrower ("you are now a member" and
  "Human: 46 chromosomes" no longer High). Known misses: paraphrases without trigger words, other languages.

## D59 — 2026-12-08 — VU1 part 1: `arch-vu` crate, oracle first, simplified timing
- **New crate `crates/arch-vu`** (not a module of `arch-mips`): the VU micro ISA (64-bit pairs, vi/vf files, its own
  memories) is a different CPU; named `arch-*` because a lifter for VU microcode may follow (performance), but part 1
  is the **reference interpreter only** (oracle). Depends only on `pc-port-ir` (for `ps2vu`/`ps2float`); `arch-mips`
  is a dev-dependency for the cross-check tests. The same `Vu` type serves VU1 (16 KiB + 16 KiB) and VU0 micro mode
  (4 KiB + 4 KiB, `VuKind`); runtime-ps2 owns one of each.
- **Upper ops reuse `ps2vu::compute_flags`/`status_fmac`/`clip_*`/`itof`/`ftoi`** — bit-identical to VU0 macro mode
  (D51, D54). The upper decoder is an independent table (same codes as macro mode); a test cross-checks it against
  `arch-mips::isa::decode` for every code, and a random test compares the VU interpreter with the EE oracle's macro ops.
- **Pair semantics:** lower word at +0, upper at +4. Both halves read the pre-pair state; the lower result is
  written first, then the upper result (upper wins on the same vf — from public descriptions, UNVERIFIED). I bit: the
  lower word is an immediate written to I after the upper op read the old I (UNVERIFIED). E bit: the next pair (delay
  slot) still runs, then the unit stops. M/D/T bits ignored. Reserved upper or unimplemented lower word → `Stop` with
  no state change, so a run stops visibly (D28). Part 1 decodes only the canonical lower NOP 0x8000033C.
- **Timing simplifications (accepted for now):** one pair per step; FMAC (4 cycles), FDIV/Q (7) and EFU/P latencies
  are 0 — every result is visible to the next pair; no stalls, no flag pipeline (MAC/status/clip read by lower ops
  see the newest value). Correct for code that waits properly (the hardware stalls); code relying on reading stale
  pipeline values would differ — revisit only if a run needs it.
- **Memory:** pc = byte address, wraps at the micro-memory size; data memory is little-endian bytes, addresses wrap
  at its size (qword addressing for LQ/SQ in part 2). EE view over MMIO (SCHEDULE 3): VU0 micro 0x1100_0000, VU0 data
  0x1100_4000 (4 KiB each), VU1 micro 0x1100_8000, VU1 data 0x1100_C000 (16 KiB each); the VU1-registers window
  inside VU0 data memory (0x4000+ in VU0 address space) is not modelled.

## D60 — 2026-12-08 — VU1 part 2 (started): lower moves, integer ALU, loads/stores
- Implemented lower ops (encodings from memory, UNVERIFIED; the ones shared with macro mode are cross-checked against
  the EE decoder): MOVE/MR32/MTIR/MFIR, IADD/ISUB/IAND/IOR/IADDI (0x40-prefixed, same codes as macro mode), IADDIU/
  ISUBIU (opcode 0x08/0x09, 15-bit immediate = dest field << 11 | bits 10..0), LQ/SQ (0x00/0x01), ILW/ISW (0x04/0x05,
  11-bit signed qword offset), LQI/SQI/LQD/SQD (special2 0x34–0x37), ILWR/ISWR (0x3E/0x3F). Field roles: LQ-type
  loads use `is` (15..11) as base and `ft` (20..16) as target; stores use `fs` (15..11) as source and `it` (20..16) as
  base; ISW/ILW use `is` as base and `it` as the value register.
- Addresses are qword indices: byte = (vi + imm) × 16, wrapped at the data-memory size (VU1 16 KiB, VU0 4 KiB).
  ILW takes the 16 low bits of the word of the **first** dest lane (x before y …) if several are set (UNVERIFIED);
  ISW writes vi zero-extended into every dest lane. LQI/SQI post-increment, LQD/SQD pre-decrement the 16-bit vi.
- Order inside a pair as D59: the lower op executes on the state before the upper result is written (it reads the
  pre-pair registers), then the upper result is applied, so the upper wins on the same vf.
- Still `Unimplemented` (SCHEDULE 4 rest): branches + delay slots (B/BAL/JR/JALR/IBxx), FDIV unit (DIV/SQRT/RSQRT/
  WAITQ), EFU/P (MFP, WAITP, E*), R ops, flag ops (FCxx/FSxx/FMxx), XTOP/XITOP/XGKICK.

## D61 — 2026-12-08 — VU1 part 2 (rest): branches + delay slots, FDIV/Q, EFU/P, R ops, flag ops, XTOP/XITOP
- **Branches:** `Vu` gets `npc` (MIPS-style pc/npc pair). A step executes the pair at `pc`, then `pc ← npc`,
  `npc ← taken ? target : npc + 8`; so the next pair (delay slot) always runs and a branch inside a delay slot behaves
  like on MIPS (one pair at the first target, then the second target). Lower opcodes (bits 31..25): B 0x20,
  BAL 0x21, JR 0x24, JALR 0x25, IBEQ 0x28, IBNE 0x29, IBLTZ 0x2C, IBGTZ 0x2D, IBLEZ 0x2E, IBGEZ 0x2F. Offset = 11-bit
  signed pairs (bits 10..0), target = pc + 8 + off × 8. BAL/JALR link vi[it] = (pc + 16) / 8 (pair index after the
  delay slot); JR/JALR target = vi[is] × 8. IBxx compare 16-bit signed vi[is] (and vi[it] for IBEQ/IBNE). Targets
  wrap in micro memory. A link to vi0 is dropped.
- **Branch hazards simplified (UNVERIFIED):** a branch reads the newest vi (also one written by the pair right
  before it). Real hardware has special cases (integer result of the previous pair, ILW latency); revisit only if a
  run diverges. The lower op of a pair runs before the upper result is written (D59), so vi reads are unaffected.
- **E bit:** the pair after an E-bit pair (its delay slot, i.e. the pair at `npc`, which may be a branch target) is
  the last one (D59). A branch in that last pair still writes its link register but the unit stops anyway
  (`running = false`); pc/npc keep the values a further step would use. MSCAL always restarts with `start(pc)`.
- **FDIV:** DIV/SQRT/RSQRT (special2 0x38/0x39/0x3A, fsf = bits 22..21, ftf = bits 24..23, same codes and fields as
  macro mode, cross-checked against the EE decoder) on `ps2vu::div_unit` + `status_div`; WAITQ (0x3B) is a no-op
  (Q latency 0, D59).
- **EFU (P register), latency 0:** ESADD P = x²+y²+z², ERSADD 1/(x²+y²+z²), ELENG sqrt(x²+y²+z²), ERLENG
  1/sqrt(…), ESUM x+y+z+w, ERCPR 1/fs.fsf, ESQRT sqrt(fs.fsf), ERSQRT 1/sqrt(fs.fsf), all with the D49 soft-float
  `ps2float` add/mul/div/sqrt evaluated left to right (hardware precision of the EFU is not known, UNVERIFIED).
  MFP ft.dest = P broadcast; WAITP no-op. Codes (special2): ESADD 0x70, ERSADD 0x71, ELENG 0x72, ERLENG 0x73, ESUM
  0x76, ESQRT 0x78, ERSQRT 0x79, ERCPR 0x7A, WAITP 0x7B, MFP 0x64. ESIN/EATAN/EATANxy/EATANxz/EEXP (0x7C/0x7D/0x74/
  0x75/0x7E) use undocumented series; they stay `Unimplemented` (stop visibly) until a run needs them.
- **R register** (stored as the 23-bit mantissa; reads as 0x3F80_0000 | r): RINIT R = fs.fsf & 0x7FFFFF, RXOR
  R ^= fs.fsf & 0x7FFFFF, RGET ft.dest = R float, RNEXT advances R then ft.dest = R float. RNEXT step: 23-bit
  shift register, new bit 0 = bit 4 ^ bit 22, shifted left by one (taps confirmed against PCSX2's `AdvanceLFSR`,
  GPL-3.0-or-later, fact only, CREDITS; not hardware-verified). PCSX2 skips the advance when ft = vf0; we always
  advance (no evidence either way). Codes 0x40 RNEXT, 0x41 RGET, 0x42 RINIT, 0x43 RXOR;
  `fsf` = bits 22..21.
- **Flag ops:** clip: FCEQ vi1 = (clip == imm24), FCAND vi1 = (clip & imm24 != 0), FCOR vi1 = ((clip | imm24) ==
  0xFFFFFF), FCSET clip = imm24, FCGET vi[it] = clip & 0xFFF (imm24 = bits 23..0). Status (imm12 = bit 21 << 11 |
  bits 10..0): FSEQ vi[it] = (status == imm12), FSAND vi[it] = status & imm12, FSOR vi[it] = status | imm12, FSSET
  status = (status & 0x03F) | (imm12 & 0xFC0) (only the sticky bits). MAC: FMEQ vi[it] = (mac == vi[is]), FMAND
  vi[it] = mac & vi[is], FMOR vi[it] = mac | vi[is]. Opcodes FCEQ 0x10, FCSET 0x11, FCAND 0x12, FCOR 0x13, FSEQ 0x14,
  FSSET 0x15, FSAND 0x16, FSOR 0x17, FMEQ 0x18, FMAND 0x1A, FMOR 0x1B, FCGET 0x1C. Flags read the newest value (no
  flag pipeline, D59).
- **XTOP/XITOP** (special2 0x68/0x69): vi[it] = `Vu::top` / `Vu::itop` (10-bit), fields that VIF1 sets (SCHEDULE 5;
  0 until then). XGKICK (0x6C) stays `Unimplemented` until SCHEDULE 6.
- All encodings from memory of public VU descriptions, UNVERIFIED until the Ghidra spec check (SCHEDULE 7). The codes
  shared with macro mode (DIV/SQRT/RSQRT/WAITQ) are cross-checked against `arch-mips::isa::decode`.

## D62 — 2026-12-08 — VIF1 part 1: word-stream state machine, instant VU1 runs
- **Module `runtime-ps2/src/vif.rs`** (`Vif1`), owned by `Devices`. DMA channel 1 data goes to it as a stream of
  32-bit words (qword = 4 words, little-endian), like GIF data goes to the GS. In source-chain mode with CHCR.TTE
  (bit 6) the upper 64 bits of each DMA tag qword (two words) are fed to VIF1 before the tag's data (common packet
  style: VIFcodes in the tag). Without TTE the tag is not transferred.
- **VIFcode** = cmd bits 31..24 (bit 7 = interrupt request, stripped; the interrupt/stall itself is not modelled
  yet), NUM 23..16, IMMEDIATE 15..0. A command waiting for data words keeps its state between DMA transfers (a packet
  may be split). Implemented: NOP 0x00, STCYCL 0x01 (CL = imm & 0xFF, WL = imm >> 8), OFFSET 0x02 (OFST = imm &
  0x3FF, DBF = 0, TOPS = BASE), BASE 0x03, ITOP 0x04 (ITOPS), STMOD 0x05 (imm & 3), MSKPATH3 0x06 (bit 15), MARK
  0x07, FLUSHE 0x10 / FLUSH 0x11 / FLUSHA 0x13 (no-ops: VU1 runs to completion at once), MSCAL 0x14, MSCALF 0x15,
  MSCNT 0x17, STMASK 0x20 (1 word), STROW 0x30 / STCOL 0x31 (4 words), MPG 0x4A (NUM pairs, 0 = 256, into micro
  memory at imm × 8), DIRECT 0x50 / DIRECTHL 0x51 (imm qwords, 0 = 65536, to the GIF = PATH2; no path arbitration
  yet). UNPACK 0x60–0x7F (SCHEDULE 6) and unknown codes stop the VIF: the rest of the stream is dropped and counted,
  `Vif1::stopped` keeps the code (visible stop, D28).
- **Alignment:** MPG data must start on a 64-bit boundary and DIRECT data on a qword boundary; the packet builder
  inserts NOPs (hardware requirement). We simply consume the next words; misaligned streams are not detected.
- **Double buffering:** MSCAL/MSCALF/MSCNT: VU1 `itop` = ITOPS, `top` = TOPS, then DBF flips and TOPS = BASE + (DBF ?
  OFST : 0) (from memory, UNVERIFIED). MSCAL/MSCALF start VU1 at imm × 8; MSCNT continues at VU1's current pc.
- **Instant VU1:** a started microprogram runs at once to its E bit within a budget (`VU1_STEP_BUDGET` = 1M pairs, `Vif1::vu_budget` overrides it);
  any other stop (unimplemented op, budget) is recorded in `Vif1::vu_stop` and VU1 stays stopped there. Correct for
  programs that synchronise with FLUSH*/WAIT; timing-dependent overlap of VIF and VU1 is not modelled.
- **Registers:** VIF1 STAT..C3 (0x1000_3C00 + 0x10 × n: STAT, FBRST, ERR, MARK, CYCLE, MODE, NUM, MASK, CODE, ITOPS,
  BASE, OFST, TOPS, ITOP, TOP, then R0..R3 at 0x3D00.., C0..C3 at 0x3D40..) mirror `Vif1` after every DMA so EE reads
  see them (UNVERIFIED addresses). The VIF1 FIFO window (0x1000_5000) and register writes are not modelled yet.

## D63 — 2026-12-08 — VIF1 part 2: FIFO, register writes, i-bit stall, UNPACK, XGKICK, PATH3 masking
All register/cause/format details below are from memory of public PS2 hardware descriptions, UNVERIFIED.
- **FIFO window** 0x1000_5000..0x1000_5010: every EE store there feeds its bytes as little-endian words to
  `Vif1::word` (an `SQ` arrives as two 8-byte writes, low half first = word order). Reads return 0.
- **Register writes** (0x1000_3C00 block): FBRST (+0x10) bit 0 RST = `Vif1::reset` (all VIF state, not VU1);
  bit 3 STC = clear the interrupt stall and a reserved-code stop, then resume a suspended channel-1 DMA. FBK/STP
  bits are ignored. ERR (+0x20) is stored: bit 0 MII masks the i-bit, bit 2 ME1 turns reserved codes into NOPs.
  MARK (+0x30) sets MARK and clears STAT.MRK (bit 6; the MARK code sets it). Other registers are read-only (the
  write is ignored, the mirror keeps the VIF value).
- **i-bit** (VIFcode bit 31, unless ERR.MII): when the command has finished (after its data words), STAT.INT
  (bit 11) and STAT.VIS (bit 10) are set, INTC cause 5 (VIF1) is raised and the VIF **stalls**: further words are
  not consumed. A channel-1 DMA stops at the qword where the stall happened: the unconsumed words of that qword are
  kept in the VIF (`Vif1::held`), MADR/QWC/TADR + the open tag's end flag and the call stack are saved, CHCR.STR
  stays 1 and no DMA-end status is raised. FBRST.STC replays the held words and resumes the transfer
  (`Devices::vif1_resume`). A FIFO store during a stall is held the same way (bounded, 4096 words). The INTC side
  is generic: `Intc::raise` queues any cause for the next poll; the run loop raises cause 5 after the instruction.
- **UNPACK** (0x60–0x7F; vn = cmd bits 3..2, vl = bits 1..0, m = bit 4; imm: ADDR bits 9..0, USN bit 14, FLG bit
  15; NUM = qwords written, 0 = 256). Element = vn+1 components of 32/16/8 bits (vl 0/1/2); vn = 3, vl = 3 is V4-5
  (16 bits: R = b0..4 << 3, G = b5..9 << 3, B = b10..14 << 3, A = b15 << 7); other vl = 3 codes are reserved.
  16/8-bit components are sign-extended unless USN. Elements are packed little-endian in the word stream; the data
  ends at the next word boundary. Missing components: S → x,x,x,x; V2 → x,y,x,y; V3 → w = 0 (hardware: undefined).
  **Addressing** (qword index, wraps at 1024 for VU1): FLG adds TOPS. With CL ≥ WL (or CL/WL = 0) write n goes to
  ADDR + (n / WL) × CL + n % WL (skipping write; = ADDR + n when CL = WL); with CL < WL (filling write) it goes to
  ADDR + n and only cycle positions < CL read an element — the others write the **ROW** registers as their data.
  The cycle counter restarts at every UNPACK. **Mask** (only with m): field for cycle position p = min(n % WL, 3),
  component c = MASK bits 2(4p + c): 0 data, 1 ROW[c], 2 COL[p], 3 write-protect. **Mode** (STMOD, data fields
  only): 1 offset → data + ROW[c]; 2 difference → ROW[c] += data, write ROW[c]. Words still due are kept between
  DMA transfers like other commands.
- **XGKICK** (VU lower special2 0x6C, `is` = vi with a qword address): `arch-vu` copies the whole GIF packet from
  data memory at (vi[is] & 0x3FF) × 16 at once (tags until EOP: PACKED NLOOP × NREG qwords, REGLIST NLOOP × NREG
  dwords rounded up, IMAGE/disabled NLOOP qwords, NREG 0 = 16; addresses wrap; at most 1024 qwords per kick) into
  `Vu::gif_out`. Snapshot at kick time = correct for programs that do not overwrite a buffer before the next
  XGKICK (which real hardware would stall on). VIF1 drains it after each run as PATH1 qwords. VU0 has no XGKICK
  (`Stop::Unimplemented`).
- **Path arbitration (simplified):** every path's data arrives whole in the instant model, so packets do not
  interleave. Only PATH3 masking is modelled: while VIF1 MSKPATH3 or GIF_MODE.M3R (0x1000_3010 bit 0) is set, a
  started GIF DMA (channel 2) is held with STR = 1 and runs when the mask is cleared. A PATH2 packet split across
  DIRECT commands with a PATH3 transfer in between would interleave — not modelled. VIF0 stays unmodelled (no run
  needs it yet).

## D64 — 2026-12-10 — EE timers T0..T3 on the instruction clock (north star: WaitSema deadlock)
- **Cause found:** TyraCraft's 0x002a49e8 "deadlock" was a sleep: a ps2sdk-style alarm library (stripped binary,
  identified by behaviour only) creates a semaphore, arms an alarm whose callback calls `iSignalSema`, and waits.
  The alarm runs on EE Timer 1 (compare interrupt, INTC cause 10); Timer 2 (BUSCLK/256, overflow interrupt, cause
  11) is a free-running 64-bit time base. No timers existed → nobody ever signalled.
- **Model** (`runtime-ps2/src/timers.rs`; register details from memory, UNVERIFIED): timer n at 0x1000_0000 +
  n × 0x800 (COUNT +0, MODE +0x10, COMP +0x20, HOLD +0x30 for T0/T1). MODE: CLKS 0..1 (BUSCLK = instruction clock
  / 2, /16, /256, H-BLANK = 262 lines per VSync interval), ZRET 6, CUE 7, CMPE 8, OVFE 9, EQUF 10 / OVFF 11
  (write 1 to clear). Gating (bits 2..5) is ignored. COUNT is 16 bits; a tick that makes COUNT == COMP sets EQUF
  and with ZRET resets COUNT to 0 (period = COMP ticks); wrapping 0xFFFF → 0 sets OVFF. An interrupt (cause 9 + n)
  is raised only on a flag's 0 → 1 edge while its enable bit is set; writing MODE keeps COUNT.
- **Lazy, deterministic:** timers are advanced only when touched (register access, `Devices::sync_timers` before
  every interrupt poll) from the run loop's instruction clock (`Devices::clock`, also advanced inside nested
  handlers). `Timers::next` caches the clock of the next possible timer interrupt; `lib::next_event` = min(VSync
  events, timer) drives both the per-instruction check and the idle skip, so a sleeping program wakes at the right
  instruction count without host time. Alternative (tick every instruction) rejected: cost on a 600M-instruction run.
- Not modelled: gate modes, HOLD latching on SBUS interrupts, native ports (no MMIO, D38).

## D65 — 2026-12-10 — MMI part 1: lane add/sub/saturation, compares, max/min, logic; PLZCW (SCHEDULE 7)
- **Fact source:** Ghidra upstream has no R5900 language; the EE SLEIGH spec is the separate ghidra-emotionengine
  extension (Apache-2.0 repository LICENSE, `.sinc` files without per-file headers; quarantined, `scan-injection`
  clean except two whitespace "low" findings in cop0.sinc). Used for **encodings and operand order only** (CREDITS):
  MMI0..3 = funct 0x08/0x28/0x09/0x29 of opcode 0x1C, sub-op in bits 10..6. It confirms LESSONS' MADD/MADDU funct
  0x00/0x01. Its semantics are not trusted: the saturation macros compare lane sums in lane width (unsigned
  subtraction never clamps to 0) and MADD adds `lo | hi`. SYNC is decoded with any stype there (our SYNC.P = stype
  0x10 is neither confirmed nor contradicted).
- **Model:** `Op::Mmi { op: Pmmi, rd, rs, rt }` for 32 lane ops (PADD/PSUB W/H/B; PADDS/PSUBS W/H/B signed-saturating;
  PADDU/PSUBU W/H/B unsigned-saturating, sub clamps at 0; PCGT W/H/B signed, PCEQ W/H/B → all-ones/zero lanes;
  PMAX/PMIN W/H signed; PAND/POR/PXOR/PNOR) and `Op::Plzcw { rd, rs }`. Every lane op is lane-local, so the oracle
  (`arch-mips/src/mmi.rs::half`) runs once per 64-bit half of the D30 register pair; rd = r0 writes nothing, r0
  reads 0 in both halves. PLZCW: per 32-bit word of rs[63:0], leading bits equal to the sign bit minus 1; writes
  rd[63:0] only (upper half kept, as every non-128-bit op, D30). Pulled forward from SCHEDULE 8 because TyraCraft
  stopped on it (`0x70801804 plzcw v1, a0` at 0x001cf108).
- **Lifter:** per lane `lshr` + `trunc` to I8/I16/I32, the op in lane width (wrapping add/sub, compares, selects);
  saturation computed exactly in i64 after sext/zext and clamped with compare + select; results `zext` + `shl` + `or`
  back into the half. PLZCW uses a branch-free 5-step binary search with selects (no IR clz op). Alternative (IR
  vector type / i128) rejected again: every op stays expressible on i64 halves (D30), all layers unchanged.
- Left for SCHEDULE 8: PABS, PADSBH, PEXT*/PPAC*/PINT*/PCPY*/PEXCH*/PROT3W/PREVH, multiplies/divides/MADD lanes,
  shifts, MULT1/DIV1/MADD1, SA register + QFSRV/MTSA*, PMFHL.SLW/SH, PMFHI/PMFLO/PMTHI/PMTLO.

## D66 — 2026-12-10 — MMI part 2: permutes, shifts, HI/LO lane multiply/divide, SA register (SCHEDULE 8)
- **Encodings** re-checked against ghidra-emotionengine commit 1973825 (quarantined again, `scan-injection` clean;
  facts only, CREDITS): MMI funct 0x18..0x1B/0x20/0x21 = MULT1/MULTU1/DIV1/DIVU1/MADD1/MADDU1, 0x34/36/37/3C/3E/3F =
  PSLLH/PSRLH/PSRAH/PSLLW/PSRLW/PSRAW, PMFHL fmt 0..4 = LW/UW/SLW/LH/SH; MFSA/MTSA = SPECIAL funct 0x28/0x29;
  MTSAB/MTSAH = REGIMM rt 0x18/0x19. Sub-op tables in `arch-mips/src/mmi2.rs`. PMULTW is missing in that spec and
  takes MMI2 0x0C (PMULTUW is MMI3 0x0C); the spec spells PHMSBH "phmsdh".
- **Model (oracle `mmi2.rs`, on `u128` values):** `Op::Pperm` (28 ops `rd = f(rs, rt)`: PEXTL/PEXTU W/H/B
  interleave rt-first, PPAC W/H/B take even lanes (rt → low 64), PEXT5/PPAC5 1-5-5-5 ↔ 8-8-8-8, PINTH/PINTEH,
  PCPYLD/PCPYUD/PCPYH, PEXCH/PEXCW/PEXEH/PEXEW/PREVH/PROT3W, PABSW/PABSH (MIN → MAX), PADSBH (h0..3 sub, h4..7 add),
  PSLLVW/PSRLVW/PSRAVW: word 0 of each 64-bit half shifted by rs word & 31, result sign-extended to 64);
  `Op::Pshift` (immediate, halfword amount `sa & 15`); `Op::Philo` (17 ops on the 128-bit pair LO|LO1, HI|HI1:
  PMULTW/PMULTUW/PMADDW/PMADDUW/PMSUBW per pipe on word 2i, LO/HI = sext of the result's low/high word, rd half = the
  64-bit result; PDIVW/PDIVUW same DIV rules as DIV/DIVU, no rd; PDIVBW: 4 words ÷ sext(rt.h0), LO/HI words = q/r;
  PMULTH/PMADDH/PMSUBH product k → LO/HI word (k/4·2 + k%2), HI when k%4 ≥ 2, rd = LO.w0, HI.w0, LO.w2, HI.w2;
  PHMADH/PHMSBH even word = p(2m+1) ± p(2m), odd word = p(2m+1) resp. !p(2m+1) (manuals: undefined; our choice,
  UNVERIFIED); PMFHI/PMFLO/PMTHI/PMTLO 128-bit moves). Pipeline-1 MULT1/DIV1/MADD1 are `Mul`/`Div` variants
  (`split()` → base op + pipe flag) on HI1/LO1. PMFHL.SLW: `HI.w0:LO.w0` as i64 saturated to i32, sign-extended;
  PMFHL.SH: sat16 of LO.w0, LO.w1, HI.w0, HI.w1 per pipe.
- **SA register:** new register `sa` (RegId 224, i32) holding a **byte count 0..15**; MTSAB = `(rs ^ imm) & 15`,
  MTSAH = `((rs ^ imm) & 7) * 2`, MTSA = `rs & 15`, MFSA = SA; QFSRV = low 128 bits of `(rs:rt) >> 8·SA`. Ghidra
  models SA as a bit count (×8); the hardware representation seen through MFSA is UNVERIFIED. Only MFSA → MTSA
  round trips (context switches) observe it, and those stay consistent in our model.
- **Lifter:** all on the two i64 halves (D30), no IR vector type; products/divides in i64/i32 with the same
  select-based divide-by-zero handling as DIV.
- Split (owner orchestration rule): oracle, decoder, interpreter, register, MULT1/DIV1 lifting = orchestrator;
  lifter for the new op groups + fuzz kinds = Sonnet A; independent known-value tests = Sonnet B.
- Result (2026-12-10): lifter + fuzz kinds (Sonnet, 368 kinds × 200 states all layers, 600 once locally), 28
  independent tests in `tests/mmi2.rs` (Sonnet). Spec readings the tests pinned: "LO.w0/w1" in PMULTH/PMFHL.SH are
  pipe-local (LO bits 31..0 / 63..32, then LO1); PDIV* write no rd; PMFHL.SLW's rd upper half per pipe = pipe 1.

## D67 — 2026-12-10 — padman HLE (old protocol): one connected DualShock 2 per port (north star)
- **Why now:** TyraCraft's own assertion screen "padPortOpen failed!" (the owner uploaded the ELF this session, so the
  north-star item went first, AUTOMATION §4b). The game binds the old padman server 0x8000010f (its libpad predates
  or skips the new 0x80000100 server) and calls RPC function 1 with the command in word 0 of a 128-byte buffer.
- **Facts** from ps2sdk `ee/rpc/pad/src/libpad.c` (AFL-2.0, quarantined, `scan-injection` clean, facts only,
  CREDITS): commands 0x80000100 OPEN .. 0x8000010e END; results in word 3 (open/close/portmax/slotmax/btnmask),
  word 4 (set-button-info), word 5 (mode/actuator queries); open args = port, slot, -, pad area (16-byte aligned);
  the IOP DMAs a 64-byte `pad_data_old` record (frame u32, state, reqState, ok, data[32] @8, length @40) into one of
  two records; libpad reads the one with the larger frame; STABLE = 6, COMPLETE = 0.
- **Model (`runtime-ps2/src/pad.rs`):** ports 0/1, slot 0 open; each open writes the first record at once and every
  VSync (`service_interrupts`) writes the next record into the other half: state STABLE, reqState COMPLETE, data =
  `00 id btn_lo btn_hi` (+ 4 stick bytes 0x80 for DualShock), id 0x41 digital until `padSetMainMode(1)` → 0x73.
  `padInfoMode`: CURID = id >> 4, CUREXID = current mode-table entry (4 / 7; games test nonzero for "DualShock"),
  CUROFFS, TABLE(-1) = 2, TABLE(0/1) = 4/7. No actuators, no pressure mode. Input is `Pads::input` (all released
  until SCHEDULE 13 adds host keyboard/gamepad). New-padman protocol (0x80000100, `pad_data_new` 256 bytes) not
  modelled: add it when a program binds it. All behaviour beyond the libpad facts (e.g. CUREXID value) UNVERIFIED.
- Alternative "fake padGetState in the EE library (D40 signature stub)" rejected: the RPC level serves every libpad
  version and keeps the game's own library code running (D17).

## D68 — 2026-12-11 — Vulkan 1: `gpu-vk` presents the software frame; winit window; resumable runs (SCHEDULE 9)
- **Dependencies** (pinned with `=`, LICENSE files read from the crate sources): `ash` 0.38.0 (MIT/Apache-2.0;
  feature `loaded` opens the Vulkan loader at run time, nothing is linked → the tool builds and runs headless without
  Vulkan), `ash-window` 0.13.0 (MIT/Apache-2.0; per-OS surface creation), `raw-window-handle` 0.6.2
  (MIT/Apache-2.0/Zlib), `winit` 0.30.13 (Apache-2.0; pure Rust, X11 + Wayland opened by dlopen → no build-time
  system packages; 0.31 is still beta). 137 new transitive crates for Linux/Windows/macOS, all MIT, Apache-2.0,
  Zlib, ISC, BSD-2, Unlicense-or-MIT or Unicode-3.0 (`cargo tree -f '{p} {l}'` per target); no existing pin changed.
- **Alternatives:** SDL3 (zlib; needs the C library built or installed; still the candidate for pads/audio in
  SCHEDULE 13/14, the window may move then), GLFW (C library), wgpu (rejected in D3).
- **Rule 8 (no closed source):** the GPU driver behind the Vulkan loader is the user's system driver, like for any
  graphics program; PC-PORT ships nothing closed and uses only core Vulkan 1.0 + KHR surface/swapchain/portability.
- **Design:** crate `gpu-vk`, transfer commands only (no shaders yet → no shader toolchain): staging buffer → RGBA8
  frame image → clear target black → `vkCmdBlitImage` NEAREST into `fit_rect` (largest centred rectangle, square
  pixels; a 4:3 display-aspect option is SCHEDULE 17) → PRESENT_SRC. UNORM swapchain (frame is display-referred),
  FIFO present mode (VSync, always available), one frame in flight (fence), one "rendered" semaphore per swapchain
  image. Out-of-date/suboptimal/minimised → recreate or skip. MoltenVK: portability enumeration + subset if offered.
- **Headless path kept:** `Gpu::render_offscreen` records exactly the same commands into an offscreen target and
  reads it back → tests run in CI on Mesa lavapipe (software Vulkan, MIT) with `PCPORT_REQUIRE_VULKAN=1` on
  Linux; elsewhere they skip when no loader/device exists. Checked locally with the Khronos validation layer
  (incl. synchronization validation): no messages.
- **Resumable runs:** `runtime-ps2::Session` holds all runtime state (HLE, devices, clock, output) next to the
  `Machine`, so a run can be split into chunks with the same result as one run; `run_interp_traced` uses it.
  `pc-port run --window` runs one VSync interval per chunk and presents the displayed frame after each; the
  headless run stays the default. Real-time pacing and an unthrottled mode are SCHEDULE 12.

## D69 — 2026-12-11 — FILEIO directories + writable save overlay (north star: "Creating Save directory")
- **Stop:** TyraCraft's `opendir("host:saves/")` → FILEIO dopen (fn 9), then mkdir (fn 7); readdir = dread (fn 11)
  was polled 34931× because an unanswered call leaves `arg.p.result` = the fd (> 0 = "entry read"). Function numbers,
  argument unions and `io_dirent_t` (io_stat_t + name[256] + privdata = 300 bytes) are ps2sdk EE client facts
  (`fileio.c`, `fileio-common.h`, AFL-2.0 → facts only, no code).
- **D42 bug fixed:** FILEIO's io_stat_t uses the old `FIO_SO_*` mode bits (reg 0x10, dir 0x20, rwx 0x7); D42 wrote
  the iox `FIO_S_*` values (0x1000/0x2000 | 0x1FF), whose low bits made every entry both a file and a directory for
  newlib's `stat`. Times are now the fixed clock (2000-01-01) instead of zero (mktime of month −1).
- **Writes:** the asset folder (next to the ELF) stays read-only; a separate **save root** is a writable overlay:
  lookups try it first, everything that changes files happens there (write opens copy the asset file first = copy
  on write; parent directories the guest can already see are mirrored). `pc-port run` defaults to `pcport-saves/`
  next to the ELF (created on the first change), `--save-dir DIR` moves it, `--no-saves` makes it read-only (-EROFS).
  Alternatives: writing into the asset folder (rejected: user files change, assets could be overwritten), an
  in-memory FS (rejected: saves must survive the run).
- **Safety:** same strict path parser as D42 (now shared), canonical-root checks on every access, symlinks never
  created/listed/replaced, per-run limits (64 MiB per file, 512 MiB written, 4096 entries created, 4096 listed).
  Write data: the reply promises the size after the limit checks; the bytes are copied from EE RAM right after the
  command like tty output (`HleIop::file_writes`).
- dread returns the name length (> 0; UNVERIFIED, newlib only tests the sign and uses it as d_fileno); listings are
  sorted by name, save entries hide asset entries of the same name; no "." / "..".

## D70 — 2026-12-11 — Vulkan 2: compute rasterizer on a VRAM mirror (SCHEDULE 10)
- **Target = a mirror of GS local memory**, not a colour image: one 4 MiB storage buffer (`uint[1 << 20]`), written
  through the same swizzled addressing as `gpu-ps2::mem::locate` (PSMCT32/24/16/16S frames). Textures, frame and
  (later) Z then share one memory exactly like on the GS, so render-to-texture, odd formats and VRAM transfers need
  no translation layer, and results compare word for word with the software renderer.
- **Compute shader, not the fixed-function rasterizer:** GS rules (12.4 fixed point, top-left fill rule, sampling at
  pixel corners, Gouraud by integer barycentrics, sprite UV stepping, TFX, wrap modes) are reproduced with **64-bit
  integer** edge functions (`shaderInt64`, required; lavapipe, desktop drivers and MoltenVK have it), so flat,
  Gouraud and FST-textured pixels are **bit-exact**. STQ (perspective) coordinates use f32 on the GPU vs f64 in
  the reference: differences only at texel boundaries, compared with a tolerance. One dispatch (8×8 groups over the
  clipped bounding box) per primitive with a buffer barrier in between = primitive order kept; 16-bit pixels share
  words, so every pixel write is `atomicAnd` + `atomicOr` on its own bits. Performance (binning, batching) later.
- **Input = recorded draw calls:** `gpu-ps2::Gs::record` (opt-in) stores each kicked primitive with the registers in
  effect (`DrawCall`), so the hardware path consumes exactly what the reference drew. `gpu-vk::hwraster::pack`
  turns a call into a 64-word record or reports why it cannot (alpha blending, depth/alpha test, indexed or
  unknown formats, lines → SCHEDULE 11 or later; the caller keeps the software result for those).
- **Shader toolchain:** GLSL source `crates/gpu-vk/shaders/*.comp` + the compiled SPIR-V committed next to it
  (`include_bytes!`), rebuilt with `scripts/build-shaders.sh` (glslangValidator, BSD/Apache tool, build time only,
  nothing shipped from it). A test checks the source's SHA-256 recorded by the script, so a stale `.spv` fails CI;
  Linux CI compiles the source with glslang. Alternatives: naga/shaderc crates at build time (more dependencies,
  C++ build for shaderc), runtime compilation (ships a compiler).
- **Result (2026-12-11):** `HwRaster` (pipeline, 4 MiB host-visible VRAM buffer, one dispatch + barrier per record,
  `HwReport { drawn, skipped, skipped_count }`); `sha2` 0.11.3 dev-dependency only (already locked through rmcp).
  Random scenes (all four frame formats, FBMSK, scissor, points/sprites/triangle lists/strips/fans, flat/Gouraud, FST
  textures in CT32/24/16/16S with every TFX/TCC/wrap mode, nearest + bilinear) match the software renderer word for
  word over the whole 4 MiB; STQ: 2 of 143960 drawn words differ. The tests found a reference crash: region clamp
  with MIN > MAX (guest-controlled) panicked in `i32::clamp` → both renderers use `min(max(c, MIN), MAX)`
  (hardware UNVERIFIED). Not wired into `run --window` yet (needs the SCHEDULE 11 features, else most real
  frames fall back).

## D71 — 2026-12-12 — Playable window, part 1: keyboard → pad, pad script, real-time pacing, audsrv HLE (NEXT 1)
- **Why now:** owner goal 2026-12-11 (TyraCraft playable in the window) comes before SCHEDULE 11; it pulls SCHEDULE
  12/13/14 forward. The ELF was not uploaded this session, so everything here is tested without it.
- **Pad input model (`runtime-ps2/src/pad.rs`):** `BTN_*` = libpad `PAD_*` bits of the little-endian button halfword
  (active low on the wire; `PadInput::pressed(mask)` inverts). `Pads::input` now feeds **port 0 only**; port 1 stays
  a connected pad with nothing pressed (two keyboards on one pad would surprise). Gamepads: later (dependency
  decision, e.g. gilrs MIT/Apache) — not in this part.
- **Pad script** `run --pad-script "<vsync>:<buttons>,…"` (e.g. `600:cross,606:none`; buttons `cross+start`, `none`):
  deterministic, counted in **guest** VSyncs (`Pads::vsync` calls, from 1, also before any pad is open); an event at
  VSync n is applied before that VSync's DMA record is built. Strictly increasing, ≤ 4096 events. Alternatives:
  instruction counts (not stable across HLE changes), wall time (not deterministic). With `--window` a script
  disables the keyboard (one input source at a time keeps runs reproducible).
- **Keyboard (`cli/src/window.rs`):** physical keys (layout-independent `KeyCode`): arrows = D-pad, X/Z/S/A =
  Cross/Circle/Square/Triangle, Enter = Start, Backspace = Select, Q/E = L1/R1, 1/3 = L2/R2; held keys tracked as a
  mask, cleared on focus loss (no stuck buttons). Bindings file next to the port: later (SCHEDULE 13/16).
- **Real-time pacing (`cli/src/pacing.rs`):** one guest VSync interval per window frame (as D68), frame deadlines
  `anchor + n · 1001/60 ms` (NTSC 59.94 Hz) computed exactly in integer nanoseconds (no drift); a chunk finishing
  early waits (`ControlFlow::WaitUntil`); more than 4 frames late → re-anchor at "now" (no catch-up burst after a
  stall). Pure logic over `Duration`s → fake-clock tests. `--unthrottled` runs chunks back to back and presents at
  most ~60 times per wall second (FIFO present would otherwise block every chunk on the display refresh).
- **audsrv HLE (`runtime-ps2/src/audsrv.rs`, server 0x0870884e):** facts (function numbers 0x00–0x1d, argument
  words, reply words, error codes, supported formats, ring-buffer sizes, ADPCM header fields) from ps2sdk
  `ee/rpc/audsrv` + `iop/sound/audsrv` (LGPL-2 "Library GPL version 2"; quarantined, scan-injection clean, **facts
  only, no code**; CREDITS). Model: **silent**, but the ring buffer is kept so streaming loops behave: set_format
  (default 48000/16/2 at init) sets feed = (512·freq/48000) << shift, ring = 10 feeds, read head 5 feeds ahead;
  play_audio accepts min(len, available); each VSync the read head advances by the blocks the SPU2 would have played
  (512 samples at 48 kHz per block, ~1.56 per NTSC VSync, exact rational accumulator) × feed while playing — like the
  IOP play thread, it reads on regardless of the write head. ADPCM: load returns the 16-byte header's
  pitch/loop/channels, play returns a channel, "is playing" = 0 (silent samples end at once). The IOP → EE fill-buffer
  callback (threshold) is not sent (no IOP → EE RPC yet); CD audio calls stay unanswered. Real output = SCHEDULE 14.
- **Fix (2026-12-12, with the ELF):** the IOP reboot (D37) replaced the pad HLE, dropping the script, host input and
  VSync count → TyraCraft read "nothing pressed" 15151 times. `Pads::after_iop_reboot` keeps host input, script and
  VSync count and forgets the open pads (the rebooted driver must be opened again).

## D72 — 2026-12-12 — Vulkan 3: blending, depth/alpha test, CLUT, op-stream replay with VRAM transfers (SCHEDULE 11)
- **Shader features (`raster.comp`, record 64 → 80 words):** `plot` follows `gpu-ps2::raster::plot` step by step:
  alpha test (ATST, AREF, AFAIL 0–3) → depth test (ZTST never/always/≥/>) against the Z buffer (ZBUF base, frame
  width, Z clamped to the format's maximum, written when ZMSK = 0 and AFAIL allows) → blend `((A − B)·C >> 7) + D`
  (arithmetic shift, 16-bit destination alpha 0x80) → masked write. A ZTE with an unknown Z format draws untested,
  like the reference. `locate` covers **every** layout (Z tables, T8/T4 swizzle, T8H/T4HL/T4HH), so frames, Z and
  textures may use any format with a layout; indexed texels go through the CLUT (CSA × 16 for 4-bit) and the CLUT
  entry format (CPSM; 16-bit → TEXA expansion, CT24 → TA0/AEM).
- **Triangle Z without 128-bit integers:** the reference sums `w_k · z_k` in i128. In the shader `w_k < 2^36`, so z is
  split into 16-bit halves (`H = Σ w_k·z_hi`, `L = Σ w_k·z_lo`, each < 2^54) and `⌊(H·2^16 + L)/area⌋ =
  ⌊H/area⌋·2^16 + ⌊(r·2^16 + L)/area⌋` with `r = H mod area` — exact, all terms in int64 (w_k ≥ 0 inside).
- **Op stream instead of draw calls:** `Gs::record` now holds `GsOp`s — `Draw(DrawCall)`, `Image` (host→local pixels
  of one transfer, consecutive qwords merged), `Copy` (local→local) and `Clut` (a CSM1 load that happened) — in
  guest order. Transfer and CLUT code moved into `gpu-ps2::xfer` (free functions over a VRAM slice) used by **both**
  the software renderer and the replayer, so memory changes between draws are identical by construction.
  Alternatives: per-pixel write records (huge for uploads), CLUT array inside every `DrawCall` (2 KiB each, breaks
  `Copy`), re-uploading the whole VRAM per transfer (4 MiB each).
- **Replay (`HwRaster::draw(vram, clut, ops)`):** runs of draws are one GPU submission (one dispatch + barrier per
  primitive, as D70); at a transfer/CLUT op the batch is submitted and waited for, and the op is applied by `xfer`
  straight into the mapped host-coherent VRAM buffer (GPU idle). Indexed draws get a **CLUT snapshot** (third
  storage buffer, 512 words per snapshot, a new snapshot only after a CLUT load) — the GS reads its CLUT buffer,
  not VRAM, at draw time. No texture cache is needed: textures are read from the VRAM mirror itself, so
  render-to-texture and uploads are coherent by construction (SCHEDULE's "texture cache" item is moot here).
- **Lines** (same session): kind 3, one invocation per line pixel (n = longer axis ≤ 4096, last pixel skipped,
  truncating lerp of colour and Z like `raster::line`); `Skip::Line` became `Skip::Reserved` (PRIM 7).
- **Result (2026-12-12):** random scenes with blending/tests (Z pools for ties), all 13 texture layouts with CLUT
  loads (CLD 0–5), uploads/copies/render-to-texture between draws, all 13 frame formats, and random lines match the
  software renderer word for word; known-value GPU tests (arithmetic shift, 16-bit dest alpha, ZTST, Z clamp, ZMSK,
  AFAIL, hand-built T4 + CLUT, CLUT snapshot vs later upload). Mutations caught: C selector, ≥/>, CSA, AFAIL 3,
  `>> 7` → `/ 128`, line Z, merge of Image ops, DIR bit 0, ZWRITE.
- **Known limits:** pixels of one primitive run in parallel, so a primitive whose texture, Z buffer or CLUT source
  overlaps its own frame buffer (feedback within one draw) can differ from the sequential reference; lines are
  still skipped; local→host transfers stay unimplemented (as in the reference).

## D73 — 2026-12-12 — Pad input 2: new-padman protocol, key bindings file, gamepads (SCHEDULE 13)
- **Why now:** SCHEDULE 12's leftover needs a real display, so 13 (pad leftovers) is the first item this container
  can do. The ELF was not uploaded (NEXT 1 cannot run).
- **New-padman protocol (`runtime-ps2/src/pad.rs`):** the IOP HLE accepts every bind, so a current ps2sdk
  libpad — which binds 0x80000100 first — talks the *new* protocol, which was unanswered until now (only the old
  0x8000010f one was served). Facts from ps2sdk `ee/rpc/pad/src/libpad.c` (AFL-2.0, quarantined, facts only, no code;
  CREDITS): servers 0x80000100/0x80000101, RPC function 1, commands OPEN 0x01, SET_MMODE 0x06, SET_ACTDIR 0x07,
  SET_ACTALIGN 0x08, GET_BTNMASK 0x09, SET_BTNINFO 0x0A, SET_VREF 0x0B, GET_PORTMAX 0x0C, GET_SLOTMAX 0x0D, CLOSE 0x0E,
  END 0x0F, INIT 0x10 (word 4 = EE status buffer), GET_MODVER 0x12; reply words as in the old protocol (word 3, 4, 5).
  The record is the 128-byte `pad_data_new` (data[32] @0, modeTable u16[4] @80, frame @88, findPadRetries @92,
  length @96, modeConfig @100, modeCurId @101, model @102, buttonDataReady @103, nrOfModes @104, modeCurOffs @105,
  nrOfActuators @106, mode @109, lock @110, state @112, reqState @113, currentTask @114), two of them at the 64-byte
  aligned pad area, the newer frame wins. `padInfoMode`/`padInfoAct` are answered by libpad **from the record**, so
  the record carries: currentTask 1 (required by libpad), modeConfig 2, nrOfModes 2, modeTable {4, 7}, modeCurOffs
  0/1, modeCurId = the D67 id, nrOfActuators 0 (as the old model: no vibration). INIT writes one 128-byte
  `open_slot` record (frame 1, openSlots {1, 1}: slot 0 of both ports connected) to the status buffer. GET_MODVER
  answers 0x0100 (no fact; UNVERIFIED). One `Pads` serves both protocols; each open pad remembers its protocol.
- **Key bindings file (`cli/src/keys.rs`):** plain text, `button = Key, Key` per line, `#` comments, button names as
  `--pad-script`, key names = winit `KeyCode` names (`ArrowUp`, `KeyX`, `Digit1`, `Enter`, `F1`…). A listed button
  replaces that button's default keys, `button =` unbinds it, unlisted buttons keep the D71 defaults. Lookup:
  `run --keys <file>`, else `pc-port-keys.txt` next to the ELF if present, else defaults; `pc-port keys` prints the
  default file to start from. No new dependency (no TOML crate for 16 lines). Errors name the line.
- **Gamepads (`cli/src/gamepad.rs`):** gilrs 0.11.2 (MIT/Apache-2.0, pure Rust; Linux needs libudev at build
  time through libudev-sys) behind the **cargo feature `gamepad`** of the `pc-port` crate — off by default so
  `cargo build` keeps working without system headers; CI and release builds enable it. Mapping (SDL-style
  positions, layout-independent): South/East/West/North = Cross/Circle/Square/Triangle, bumpers = L1/R1, triggers =
  L2/R2 (pressed past half), thumb clicks = L3/R3, Start/Select, D-pad; sticks → data bytes 4..8 (right X, right Y,
  left X, left Y), −1..1 → 0..255 with 0x80 centre, Y up = 0. The first connected gamepad and the keyboard both
  feed port 0 (buttons OR-ed; sticks from the gamepad). The backend-independent mapping is a pure function with
  tests; the gilrs glue is thin. Alternatives: SDL2 (C library, harder to build on three OSes), raw evdev/XInput per
  OS (three backends to maintain).

## D74 — 2026-12-12 — CD clock runs with guest time; thread/semaphore dump in the run report (north star)
- **Why:** the owner uploaded the ELF, so NEXT 1a went first. The new `run --json` fields `threads` (id, `THS_*`
  status, priority, entry, wait kind + semaphore, wakeups, saved pc/ra) and `semas` (count, max, waiters) showed the
  "Loading..." stop is not a deadlock: the main thread (prio 1) runs, workers wait on semaphores, and the hot loop at
  0x002a9174 is newlib `mktime`'s leap-year walk, reached through `gettimeofday` → `time()` → `sceCdReadClock`.
  Our CD clock HLE answered a **fixed** 2000-01-01 00:00:00, so guest wall time never advanced and any "wait until
  time moved" loop spun forever.
- **Model:** `fileio::clock_at(secs)` = 2000-01-01 00:00:00 + `secs` (Gregorian leap years, BCD, year = 2000 + n
  mod 100); `sceCdReadClock` answers `clock_at(vsyncs · 1001 / 60000)` with the guest VSync count
  (`Pads::vsyncs`, which survives IOP reboots, D71) — NTSC 59.94 Hz. Deterministic (no host time), so runs stay
  reproducible. Alternatives: host wall clock (breaks reproducibility, `--pad-script` runs), instruction count
  (changes with every HLE change, like D71's reasoning). No time zone is applied (the PS2 RTC is JST; libraries
  that convert it see 2000-01-01 09:00 or 1999-12-31 15:00 — both fine for elapsed-time loops). File stat times
  (`STAT_TIME`) stay fixed.
- **Dependency bump (same session):** `cargo audit` (RustSec database) flagged the pinned serde_json 1.0.154
  (RUSTSEC-2026-0649/0650/0659: stack overflow and skipped validation on untrusted input — relevant to the MCP
  server, which parses client JSON) and a yanked serde 1.0.229 → pins moved to serde_json =1.0.157 and serde
  =1.0.230 (lockfile: serde_core/serde_derive 1.0.230, pin-project-lite 0.2.19). Left: chrono "unmaintained"
  warning, pulled in by rmcp/schemars (no fixed version; no action until those crates move).

## D75 — 2026-12-12 — Audio 1: audsrv PCM capture, `--audio-out`, host output, fill-buffer callback (SCHEDULE 14)
- **Why now:** SCHEDULE 12's leftover needs a real display; 14 is the first item the session container can do. The
  ELF is not in `.quarantine/` this session.
- **PCM model (`runtime-ps2/src/audsrv.rs`):** PLAY_AUDIO copies the accepted bytes (send data after the length
  word) into a real ring buffer of `ring` bytes at the write head, wrapping. Each 512-sample SPU2 block (the D71
  VSync accumulator: 800.8 frames per NTSC VSync, exact) renders 512 **48 kHz stereo s16** frames: while playing, the
  block reads `feed` bytes at the read head with zero-order hold, source sample `j · freq / 48000` for output frame
  `j` (facts: ps2sdk audsrv upsampler tables, LGPL-2, facts only; checked against the 44.1 kHz table), 8-bit
  unsigned → `b · 257 − 32768`, mono → both channels; not playing / not initialised → 512 silent frames (the IOP
  play thread also sends zero blocks), so the output timeline always equals guest time (A/V sync for free). Volume:
  SET_VOLUME takes the raw SPU2 value 0..0x3fff (the EE client maps 0..100 through a table), out of range →
  ERR_ARGS (fixed: D71 accepted anything); gain = vol / 0x3fff, default 0x3fff. Output frames are kept only while
  capture is on (`Audsrv::capture`, set by the CLI when a sink exists) and are drained with `take_output()`; at most
  ~10 s stay buffered (older frames dropped) so a forgotten drain cannot grow memory. ADPCM voices stay silent
  (SCHEDULE 15).
- **Fill-buffer callback = IOP → EE RPC:** audsrv's IOP side binds the **EE-side** RPC server 0x0870884e (started by
  `audsrv_init` on its own EE thread) during INIT, and after each block, if threshold > 0 and available ≥ threshold,
  calls function 1 (`AUDSRV_FILLBUF_CALLBACK`; 2 = CDDA stop) with no data, one call in flight at a time. The HLE
  acts as that client with the EE's own sifrpc code doing the server work: it queues a BIND packet (rec_id, pkt_addr,
  rpc_id, cd, sid) right before the INIT reply; the EE's `_request_bind` answers with RPC_END (word 8 = BIND, word 9
  = sd, or 0 if the server is not registered yet → re-sent at the next VSync, like the IOP's 0.5 ms retry). Calls
  are CALL packets (cd, rpc_number 1, send_size 0, recvbuf 0, recv_size 0, **rmode 1** so the EE's
  `sceSifExecRequest` answers with an RPC_END command instead of a raw DMA, sd); the RPC_END with word 8 = CALL and
  our `cd` ends the call. Packet layouts: ps2sdk `common/include/sifrpc-common.h`, `ee/kernel/src/sifrpc.c`
  (AFL-2.0, facts only). Simplification: the real play thread blocks while a callback is in flight; the HLE keeps
  consuming and just skips the callback (no audio stall). STOP_AUDIO clears the threshold (as before).
- **`--audio-out out.wav` (CLI):** streams the captured frames into a 48 kHz stereo 16-bit PCM WAV (own ~60-line
  writer, header sizes patched on close; no dependency), headless and window runs.
- **Host output (`cli/src/host_audio.rs`):** cpal =0.18.2 (Apache-2.0; 14 new transitive crates, all MIT/Apache/BSD/Zlib —
  alsa/alsa-sys on Linux, coreaudio-rs/objc2-* on macOS, the existing `windows` crates on Windows; ALSA on Linux via alsa-sys → `libasound2-dev` /
  `alsa-lib-devel`, CoreAudio, WASAPI) behind the cargo feature **`audio`** of `pc-port` (off by default, like
  `gamepad`; CI + release enable it). Only `run --window` plays sound (headless runs are not real time). The EE
  thread pushes frames into a shared queue; the cpal callback pulls, plays silence on underrun, and the queue is
  capped (~200 ms) so a fast `--unthrottled` run drops audio instead of lagging. Device rate ≠ 48 kHz → linear
  resampling in the sink. No device / no feature → silent, the run goes on. Alternatives: rodio (more on top of
  cpal than we need), SDL2 audio (C library), per-OS backends (three to maintain).

## D76 — 2026-12-13 — Audio 2: minimal SPU2 voices, PS-ADPCM, audsrv ADPCM playback (SCHEDULE 15)
- **Why now:** SCHEDULE 12's leftover still needs a real display; 15 is the first item the container can do. No ELF.
- **Model (`runtime-ps2/src/spu2.rs`):** 2 MiB sound RAM (allocated on first write), 2 cores × 24 voices, rendered
  at 48 kHz inside audsrv's 512-frame blocks (D75 clock), summed with the PCM stream and clamped to s16.
  PS-ADPCM decode: 16-byte blocks (byte 0 = shift | filter << 4, byte 1 = loop flags, 28 nibbles low first),
  filters (0,0) (60,0) (115,−52) (98,−55) (122,−60) / 64 with `+32 >> 6` rounding, shift > 12 acts as 9, filter > 4
  clamped to 4, s16 saturation, history carried across blocks. Pitch counter: 12-bit fraction, step = min(pitch,
  0x3fff), 0x1000 = one source sample per output sample. Loop flags: START sets LSA to the block; END sets the
  voice's ENDX bit and jumps to LSA; without REPEAT the voice is muted (stops). KON: NAX = LSA = SSA, history 0,
  ENDX bit cleared. Fixed volume: bits 0..14 = signed volume/2, gain = s15·2 / 32768 (0x3fff ≈ 1.0). Facts from
  public PS1 SPU hardware documentation (psx-spx), no code.
- **Simplifications (documented, UNVERIFIED vs hardware):** sample-and-hold instead of the 4-tap Gaussian
  interpolation (the 512-entry table is not something to write from memory); no ADSR (KON = full envelope; KOFF and
  a non-repeating END mute at once); sweep volumes (bit 15) = full; no reverb, core master volumes, noise, pitch
  modulation, IRQ address; KON resets LSA (real hardware keeps a manually set LSA). ENDX starts all set at reset so
  audsrv sees every voice free (UNVERIFIED: real libsd init state).
- **audsrv ADPCM (facts: ps2sdk `iop/sound/audsrv/src/adpcm.c`, `rpc_server.c`, LGPL-2, commit f59ffda, facts only):**
  LOAD copies `size − 16` data bytes from IOP RAM (after the 16-byte header) into sound RAM at the end of the last
  loaded sample (0x5010 for the first; freeing the last sample makes its space reusable, earlier ones not), reply
  (0, pitch, loop, channels). PLAY(ch, id): unknown id → +5; valid ch busy (ENDX clear) → −7; other ch → first voice
  1..23 with ENDX set (voice 0 is never picked automatically), none → −7; then pitch, SSA, KON on core 1.
  IS_PLAYING(ch, id): ENDX set → 0, unknown id → +5, else SSA == sample address (ch ≥ 24 → 0 here; the server only
  rejects ch > 24). SET_ADPCM_VOL(ch, l, r): l/r outside 0..0x3fff → +5, ch unchecked. INIT_ADPCM: KOFF all 24,
  both volumes 0x3fff, samples forgotten. Voices run whether or not output is captured (ENDX timing is guest-visible).
  Consequence (same as the ps2sdk code): a looping sample sets ENDX at every loop end, so IS_PLAYING reports 0 and
  the voice counts as free while it still sounds.
- **Not covered:** games driving libsd/freesd directly (sdrdrv `sceSdRemote` RPC, register-level SPU2 over IOP LLE)
  — SCHEDULE 26 (IOP devices) or a later HLE item; this model is the backend they will use.

## D77 — 2026-12-13 — North star tools: stick items in `--pad-script`, frame capture by VSync, `--profile` (NEXT 1)
- **Why now:** the owner uploaded the TyraCraft ELF + assets (sha256 match) → NEXT 1 (playable) comes before
  SCHEDULE 16. Checking "past the welcome popup, does the player move?" needs scripted sticks, frames at chosen
  VSyncs (one 11G-instruction run costs ~35 min, so several frames per run) and a time breakdown for the speed work.
- **Stick items (`runtime-ps2/src/pad.rs`):** a script state is `+`-joined tokens: button names, `none`, or
  `lx|ly|rx|ry=<0..255>` (decimal; 0 = left/up, 128 = centre, 255 = right/down, the DualShock byte convention; the
  record carries rx, ry, lx, ly in data bytes 4..8). **Each event is a complete state**: unnamed buttons released,
  unnamed sticks centred (same rule as buttons in D71, so an event never depends on earlier ones). A stick named twice
  is an error. `PadScript::events` became `(vsync, PadInput)`. Alternative (sticks persist until changed): rejected,
  makes `none` ambiguous.
- **Frame capture by VSync (`run --frame-at "<vsync>:<png>,…"`, `--stop-at-vsync N`):** headless only; the run is
  split into chunks and after each chunk the guest VSync counter (`intc.vblanks`, counts idle skips too) is
  compared with the next target; the frame displayed then is written. Chunks are an exact split of one run (D68),
  so capture does not change the run; a frame is taken at most one chunk (VSYNC_INTERVAL / 4 instructions) after
  its VSync — deterministic, not frame-exact (frame-exact would need a hook in `interp_loop`, shared with native
  ports). `--stop-at-vsync` ends the run at the first chunk boundary at or after VSync N (report: step limit).
- **`run --profile`:** wall-time totals for coarse subsystems (GS primitive drawing, GS transfers, VIF/VU1, DMA
  outside GS/VIF, IOP HLE per VSync incl. audio mixing, syscall HLE); "EE interpreter + rest" = total − their sum.
  Timers sit at subsystem entry points (not per instruction), behind an `Option` so a run without `--profile` pays
  one branch per entry. Reported in the run report (`profile`, JSON + text). Host-dependent numbers, never in tests'
  expected values (tests check that the fields exist and add up).

## D78 — 2026-12-13 — GS software rasterizer speed-up, bit-exact against a frozen reference (NEXT 1c)
- **Why:** the first `--profile` of TyraCraft (3G instructions, main menu) spent **81 % of wall time in GS primitive
  drawing** (0.55 ms per primitive), 18 % in the EE interpreter + rest, < 1 % in everything else. So the software
  renderer, not the interpreter, is the first speed lever; the Vulkan path (NEXT 2) and native ports come after.
- **Rule: output stays bit-identical.** The pre-D78 `raster.rs` is frozen as `raster/reference.rs` (test-only
  oracle); random scenes (all frame/Z/texture formats, blend, alpha/depth tests, CLAMP, bilinear/LCM, scissors,
  slivers, degenerate and huge coordinates) must leave the whole VRAM identical after every primitive.
- **What changed:** triangles walk exact per-row spans from the integer edge functions (top-left rule as a threshold
  0/1) with exact i64 stepping; Z/Gouraud sums in i64 when `area < 2^31` (else i128) and skipped when all three
  vertices agree; per-primitive hoisting (CLAMP/ALPHA fields, `linear()` for LCM/FST, locators); a per-format page
  table (`mem::Locator`, checked against `locate()` for all formats) replaces per-pixel swizzle math; power-of-two
  REPEAT wrap by mask; a `floor_i32` without the libm call (falls back on huge/NaN). **Floating-point texture
  coordinate expressions are unchanged** (incremental float stepping would change rounding). Measured ×1.5–2.3 per
  scene (×1.9 on the bench mix, `bench_raster_old_vs_new`, ignored test).
- **Bug fixed on the way:** bilinear's `floor(16·c) − 8` panicked in debug builds for huge/NaN coordinates (guest-
  controlled); now `wrapping_sub` (release behaviour unchanged).
- **Next levers:** textured sampling (~50 ns/pixel: f64 divides, 4 texel reads, TFX/blend); per-scene primitive
  statistics in `--profile` to know which shapes dominate; then the GPU path.

## D79 — 2026-12-13 — Settings overlay 1: settings file, F1 overlay, internal resolution scaling (SCHEDULE 16)
- **Internal resolution = jittered shadow renderers (generic, no per-game code).** Scale N ∈ {1, 2, 4}. The real
  `Gs` stays the only guest-visible state (VRAM, CSR events, prim counts, recording) and is bit-identical whatever
  N is. For N > 1 it owns N² − 1 **shadow** `Gs` copies; every `write_reg`/`image_qword` is forwarded to them, and
  shadow k = (sx, sy) (row-major, k ≥ 1; the real GS is k = 0) moves every kicked vertex by (−16·sx/N, −16·sy/N)
  in 12.4 fixed point (exact for N | 16). So shadow k's pixel (x, y) is the scene sampled at (x + sx/N, y + sy/N):
  the displayed frame at N× is the interleave `out(x·N + sx, y·N + sy) = shadow_k(x, y)`. Each shadow is a whole
  self-consistent PS2 VRAM, so render-to-texture, depth, CLUTs, transfers and blending just work; uploads reach all
  copies. Proof obligation (test): flat primitives at scale N give exactly the image of the same scene with all
  coordinates ×N drawn natively (edge functions scale by N², ties stay ties).
- **Known artefacts (accepted, OFF by default):** post-processing passes that sample the frame buffer as a texture
  see a sub-pixel double shift (the pass is shifted too); 1:1 texel sprites may pick the neighbour texel at the
  shifted sample point (the classic "half-pixel" upscaling issue). Cost: N² × GS drawing and 4 MiB × (N² − 1) RAM
  (60 MiB at 4×). Turning scaling on mid-run clones the real GS (queued vertices shifted too); old content stays
  native-looking until redrawn. Shadow work is not in the `--profile` GS buckets (it shows in "rest").
- **Why not a scaled single target:** a hi-res VRAM needs format-aware scaled swizzling, scaled transfers and texture
  reads from scaled render targets (the hard part of every PS2 upscaler); N² native renders reuse the bit-exact
  rasterizer unchanged. The Vulkan path (NEXT 2) can use the same trick later (N² dispatches with offsets).
- **Settings file** `pc-port-settings.txt` (text, `key = value`, `#` comments, ≤ 64 KiB / 1000 lines, unknown keys and
  bad values are errors with a line number): `--settings <file>`, else next to the ELF. Read for every run;
  `run --scale N` overrides it. Written only when the user changes a value in the overlay (a host tool file, not a
  guest file — D69's read-only ELF folder is about FILEIO). All values default to the original look (scale = 1).
- **F1 overlay** (`run --window`): F1 opens/closes; while open the guest is **paused** (no chunks run, pads released),
  ↑/↓ select, ←/→ change, F1/Escape close (changes are applied at once and saved on close). Drawn in software onto
  the RGBA frame before upload (own 5×7 bitmap font, glyph size follows the frame height), so it is testable
  headless and needs no Vulkan text pipeline.

## D80 — 2026-12-13 — Timer 3 runs from boot (HLE kernel), debugging flags (north star: TyraCraft froze after the popup)
- **Diagnosis (with the ELF):** `run --pc-histogram-from 4560` showed no tight loop but a broad update workload;
  `--peek` showed the engine's fixed-step accumulator (`while (lag > 0.05) { lag -= 0.05; update(); }`) jump from 0 to
  PS2 max (0x7FFF_FFFF) right after Cross closed the popup; `--fpu-watch-from 4519` found `div.s 1.0 / 0.0` in the
  engine loop: `dt = 1 / fps`, with `fps` from a frame-rate counter that reads **T3 COUNT (0x1000_1800)** once per
  frame and computes `15625 / ticks` — it expects T3 to count H-BLANKs (15.6 kHz). Our HLE kernel never starts T3, so
  ticks = 0 → fps = 0 → dt = max → the update loop never ends and nothing is drawn.
- **Fix (generic):** the PS2 kernel owns T3 as its alarm timer and keeps it counting H-BLANKs; the game's own (ps2sdk)
  kernel-patch code, which our HLE never runs (`Copy`/`SetSyscall` are no-ops), programs T3 with MODE 0x83/0x583
  (CUE | H-BLANK [| CMPE]). `Timers::at_boot()` = T3 MODE `0x83` (CUE | CLKS 3), no interrupts; T0..T2 stay off.
  UNVERIFIED against hardware register dumps (value taken from the guest's own patch code + the FPS formula).
- **Debugging flags (headless, documented in `run --help`):** `--pc-histogram-from N` (pc/ra samples every 1009
  instructions), `--peek a,b,…` (RAM words at every `--frame-at` VSync + end), `--fpu-watch-from N` (single-steps; logs
  the first 32 COP1 ops that divide by zero or produce exponent 255). Together they found this bug in 3 runs.
- **Open (FPU, D49):** `max − 0.05` gives `max − 1 ulp` in our model (exact result, then truncation); real hardware
  probably returns `max` (shifted-out bits are lost before the subtraction). Unverified; does not matter here.

## D81 — 2026-12-14 — Settings overlay 2: FSR 1, texture filtering, aspect ratio, frame limiter (SCHEDULE 17)
- **FSR 1 source:** AMD FidelityFX-FSR (github.com/GPUOpen-Effects/FidelityFX-FSR, commit a21ffb8f), MIT — read
  from `license.txt` and the header of `ffx_fsr1.h`; quarantined, `scan-injection` clean (only "long whitespace"
  lows from its ASCII-art banners). Only the 32-bit float EASU + RCAS paths and three `ffx_a.h` approximations
  (`APrxLoRcpF1`, `APrxMedRcpF1`, `APrxLoRsqF1`) were ported; FP16 paths, LFGA, TEPD and the sample app are not used.
  CREDITS entry with the MIT notice; header comment in each derived file.
- **CPU reference = oracle** (`gpu-vk/src/fsr.rs`, written first): direct texel fetches with clamp-to-edge instead of
  `textureGather` (the 12 taps are named by offset, identical values), EASU output quantised to RGBA8 before RCAS
  (= the GPU's RGBA8 intermediate image), alpha 255. **Deviation:** RCAS's limiters divide 0/0 on an all-black
  (`hitMin`) or all-white (`hitMax`) ring; the original relies on the GPU's `max` dropping the NaN (D3D rule, undefined
  in GLSL). We skip such a limiter explicitly — same result as the original on D3D-style hardware, defined
  everywhere. Known effects of the original kept: RCAS's medium-precision reciprocal darkens flat areas by < 0.4 %
  (255 → 254). Tests: constants, 1:1 identity (flat + straight edges), deringing bound vs the 2×2 quad, mirror x/y
  exact, transpose (except `zro` pixels, where FSR picks direction (1, 0)), RCAS hand values, edge sharper than
  bilinear, a pinned diagonal row (catches kernel-orientation bugs the symmetries cannot see).
- **GPU path:** two compute shaders (`fsr_easu.comp`, `fsr_rcas.comp`) mirror the reference operation by operation
  (`imageLoad` with clamped coordinates, bit tricks via `floatBitsToUint`); frame image → EASU → RGBA8 storage image
  at the target rectangle's size → RCAS → second storage image → 1:1 blit into the letterboxed target. Differential
  tests against the CPU reference on lavapipe: ±2 per channel (float contraction, unorm conversion).
- **Present options** (`gpu-vk`): `Upscale::{Nearest, Linear, Fsr{sharpness}}` and `Aspect::{Square, Ratio(a, b),
  Stretch}` (`target_rect`). The library default stays D68 (nearest, square); the settings file defaults to the
  PS2's real look: **4:3** display aspect (a PS2 drove a 4:3 TV; square pixels squashed 640×448 frames), nearest.
- **Texture filtering** (`texture_filter = original | bilinear`): forces TEX1 bilinear sampling (MMAG/MMIN linear)
  in the software GS, real GS and shadows alike (D79 shadows get the flag too). OFF by default; it changes VRAM
  contents, like scaling (an enhancement, not accuracy). The Vulkan rasterizer (not used in runs yet) ignores it.
- **Frame limiter** (`frame_limiter = on | off`): off = `--unthrottled` (D71); the flag still overrides the file.
- **Settings file keys** (strict, D79 rules): `upscale = nearest | linear | fsr`, `sharpness = 0 | 0.25 | 0.5 | 1 |
  2` (stops; 0.25 default, close to AMD's 0.2), `aspect = 4:3 | 16:9 | stretch | square`, `texture_filter`,
  `frame_limiter`. Overlay rows follow the file order. Alternatives rejected: CAS alone (no upscaler), a CPU FSR in
  the present path (~25 ms per 1080p frame single-threaded), FSR 2 (needs depth + motion vectors we do not have).

## D82 — 2026-12-14 — Vulkan GS renderer in runs: record-only GS + per-chunk GPU replay (SCHEDULE 17b, owner: speed first)
- **`run --renderer vulkan`** (window and headless; `software` stays the default). The software `Gs` goes into
  **hardware replay mode** (`Gs::set_hw_replay`): every kicked primitive is recorded as a `GsOp` but not rasterized;
  register state, GIF parsing, transfers, CLUT loads, SIGNAL/FINISH events and prim counts stay exactly as before,
  so the guest sees no difference. `Session::set_gs_flush` runs a hook at the end of every run chunk; there
  `gpu-vk::hwgs::HwGs::flush` replays the chunk's ops with `HwRaster::draw` (D70/D72) and writes VRAM + CLUT back.
- **The replay base is the VRAM the chunk started from**, kept by `HwGs` (= the `Gs` VRAM after the previous flush),
  not the `Gs`'s current VRAM: transfers were already applied there during the chunk, and a draw that reads a texture
  uploaded later in the same chunk would otherwise see the newer data. A mutation using the current VRAM as base
  fails the chunked differential test (1723 words differ). Costs two 4 MiB copies per chunk.
- **Own headless device** for the rasterizer (`Gpu::headless`, leaked once per run so `HwRaster` can borrow it for
  `'static`), separate from the window's presenter: no borrow coupling, the frame is still presented by the D68/D81
  path from `Gs` VRAM (FSR/aspect keep working). Alternative (later, for speed): present straight from the GPU
  mirror and skip the read-back.
- **Chunking:** window runs already chunk per VSync; headless runs with the Vulkan renderer use `CAPTURE_CHUNK`
  (¼ VSync) so the record stays far below `MAX_RECORD` (ops beyond it are counted in `Gs::hw_dropped`).
- **Fallbacks:** no Vulkan / no `shaderInt64` → message + software renderer; a flush error → message, the GS
  switches back to software (that chunk's draws are lost once). Not combined yet: internal resolution > 1 (refused
  by `set_hw_replay`/`set_scale`; the CLI uses 1× with a message), forced bilinear (ignored on the GPU, message),
  `--trace-pc` (no session). `--profile` shows the replay as `gs_vulkan` (includes waiting for the GPU).
- **Tests:** `hwdiff::hw_replay_mode_matches_software_across_chunks` (random blended/indexed scenes with uploads,
  copies and render-to-texture, flushed at random chunk boundaries: VRAM + CLUT + prim count identical);
  `run_ps2::vulkan_renderer_draws_the_same_frame_as_software` (guest ELF drawing through GIF DMA: identical PNG);
  flag checks; scaling refused. Expected effect: GS drawing was 71 % of TyraCraft's run time (D78) — not measured
  on the game in this session (no ELF): `--profile --renderer vulkan` on the owner's machine is the check.
- **Speed fix (same day, owner's first measurement):** on an RTX 5060 `--profile` showed `gs_vulkan` 76 s for 200
  flushes (380 ms each, 70 % of the run): the VRAM mirror was allocated as just HOST_VISIBLE|HOST_COHERENT, which on
  discrete cards is system RAM — every shader atomic crossed PCIe (lavapipe hid it: one memory for all). A first fix
  mapped the mirror in DEVICE_LOCAL|HOST_VISIBLE (BAR) memory; the NVIDIA driver then killed the process (SIGABRT,
  no Rust panic) while the CPU applied a transfer into that mapping. Final design: the mirror is a plain
  DEVICE_LOCAL buffer the CPU never maps; the CPU works on a HOST_CACHED staging copy, and GPU buffer copies move it
  in (before the first draw after a CPU change) and out (before a transfer/CLUT op and at the end), tracked by two
  dirty flags. Checked with the Khronos validation layer incl. synchronization validation on lavapipe: no messages. The summary line counts GPU submissions
  (one per run of draws between transfer/CLUT ops, each waited for) — the next lever if it is still slow: GPU-side
  transfers/CLUT loads so a whole chunk is one submission.
- **Second measurement (RTX 5060, staging design):** no crash; `gs_vulkan` 41 s / 498 flushes = 83 ms (was 380).
  Remaining cost: every host→local image op forced a submit + 4 MiB copy out + copy in. Now image ops become **VRAM
  patches** on the GPU: the CPU turns the pixels into unique (word, mask, value) triples (`hwpack::image_patch`,
  equal to `xfer::image_pixels` for all 13 layouts by test), stored after the CLUT snapshots (snapshots now padded
  to 512-word slots), and a patch record (`F_PATCH`, bit 31) in the same batch applies them in order with the
  draws. Only local→local copies and CLUT loads still sync through the host. Mutation (ignore the mask) caught by
  two differential tests; validation layers clean.


## D83 — 2026-12-14 — Native ports 1: device bus, instruction clock and interrupts in lifted code (SCHEDULE 18)
- **Instruction clock as two CPU pseudo-registers** `clk`, `clk_limit` (i64, RegId 225/226, after `sa`). The oracle
  adds 1 to `clk` for every *completed* step (a trapping step writes nothing, so it does not count). The lifter keeps
  a pending count per straight-line block and flushes `clk += n` before every terminator and every load/store, so a
  trap path counts exactly the steps before the trapping one and device accesses see the exact clock. Because `clk`
  is in the register file, every existing differential test (oracle == IR == C) now also checks the counts.
  Alternatives rejected: an IR "tick" instruction (new IR semantics in evaluator + codegen for one use), counting
  per function in the dispatcher (loops inside a function would never advance time), reusing COP0 Count (32 bits,
  guest-writable).
- **Loop exits:** a taken static branch to `t <= pc` inside the function (a back edge) and every dynamic jump
  dispatch first test `clk >= clk_limit` (unsigned) and, if due, exit with `pc = t, npc = t + 4, ds = 0` — exactly
  the oracle's state at that point, so an exit is a prefix of the oracle run (property-tested on random programs
  incl. nested loops; `fuzz` only branches forward, so `tests/clock.rs` has its own loop generator). Every loop has
  such an edge (a cycle of strictly increasing addresses is impossible). `sanitize_state` sets `clk_limit = MAX`
  for differential tests (the oracle has no notion of leaving a loop). The native build makes back-edge targets
  resume points, so a port continues natively after the runtime ran.
- **Runtime contract (native port):** the Rust side is authoritative for time. On every call from C (syscall,
  interpreter fallback, service, bus access) it takes `intc.clock = max(intc.clock, clk)`; on return it writes
  `clk = intc.clock` and `clk_limit = next_event` (0 if a DMA-end interrupt is pending). The C dispatcher calls
  `pcp_rt_service` after any function exit with `clk >= clk_limit`: VSync/timer/device interrupts, DMA-end handlers
  and the thread switch (`schedule`, incl. idle skips) run there, as in `interp_loop`. A SYSCALL trap counts one
  step (as in `interp_loop`) and idles through `schedule` instead of reporting a deadlock.
- **Device bus in lifted code:** `codegen-c` gets a bus mode: loads/stores become `PCP_BUS_LOAD/STORE` macros
  defined by the port; addresses whose top nibble is 1, 7, 9 or 0xB (a superset of what `Devices` claims) call
  `pcp_rt_bus_read/write` with the current `clk`; the Rust side runs the same `Bus` impl as the interpreter (device
  clock = `clk + 1`, as `interp_loop` increments before the step) and answers "not claimed" → C uses RAM. Interrupt
  causes raised by the access are queued (`intc.raise`/`gs_event`) and the returned limit drops to the current
  clock, so the next back edge or function exit services them. Default codegen (difftests) is unchanged.
- **Latency vs. the interpreter:** the interpreter takes an interrupt between any two instructions; native code
  takes it at the next back edge, function exit, syscall or device access → handlers may run a few instructions
  later. Results equal the interpreter's for programs that synchronize properly (semaphores, polling flags/CSR,
  timers); `native == interpreter` reports compare outcome, stdout, VSync count, GS prims, DMA counts and thread
  switches on such programs (`PCPORT_REPORT=<file>` makes a port write `report_lines` at exit). COP0 Count in
  native code is updated only when the runtime runs (MFC0 Count reads the last value).

## D84 — 2026-12-14 — `pc-port run --native`: lifted code as a shared library inside the normal run (owner: "connect those to native too")
- Owner request after D83: native code must get the window, pad input, audio, asset/save folders and the Vulkan GS
  renderer. All of these already live in `pc-port run` around a `runtime-ps2::Session`. Instead of rebuilding them
  inside the standalone port executable, **the lifted code is compiled into a shared library** (`.so`/`.dylib`/
  `.dll`, clang `-shared`) that `pc-port run <elf> --native` loads; the `Session` then runs lifted functions natively
  and everything else (HLE, devices, IOP, GS, window, audio, pads, settings, `--renderer vulkan`, `--frame-at`, …)
  stays the same code. Alternative rejected: linking winit/ash/cpal/gilrs into `pcport_rt` (a second copy of the
  whole front end per port, two places to keep in sync). The standalone port (D24/D25/D83) stays for tests and
  distribution.
- **Library ABI** (versioned, `pcp_native_abi()`): `pcp_native_entries(&n) -> const uint32_t *` (sorted lifted entry
  pcs) and `pcp_native_run(host, mem, mem_mask, regs, nregs, &trap_code) -> stop` with stop = SERVICE (`clk >=
  clk_limit` at a function exit or loop exit), SYSCALL, NEED_INTERP (pc not lifted or `ds = 1`), TRAP. Device
  accesses call back into the host (`bus_read/bus_write` with `clk` and an out `clk_limit`, as in D83). No guest
  data in the library: RAM is the `Machine`'s.
- **Session native loop** (`runtime-ps2/src/native_run.rs`, trait `NativeCode` so tests can plug in any
  implementation): before entering native code, due events are serviced (as `interp_loop` does between steps);
  `clk = intc.clock`, `clk_limit = min(next_event, chunk end)` so window chunks (one VSync each) and `--max-steps`
  keep working; SYSCALL is counted as one step and handled exactly like `interp_loop` (HLE, IOP packets, schedule);
  NEED_INTERP runs `interp_loop` until the pc is a lifted entry again. Nested handlers (INTC, DMAC, SIF) still run
  in the interpreter. Steps = native `clk` delta + interpreter steps (idle skips do not count, as before).
- **Build + cache:** `--native` builds the library once into `pcport-native/` next to the ELF, named by the ELF's
  SHA-256 (+ ABI version), and reuses it while the ELF and PC-PORT's ABI are unchanged; `--native-rebuild` forces a
  rebuild. The library is loaded with `libloading` (=0.8.9, ISC; already in the lockfile through `ash`). A library
  we built ourselves from the user's ELF is trusted like the ELF; a file someone else put in the cache folder is
  not checked (documented; same trust as the ELF next to it). Build failure or missing clang → message + interpreter.
- **As built (same day):** `native.rs::emit_native_library_parts` (shared lifting/prelude with the executable,
  exports with hidden default visibility), split over several C files compiled in parallel above 2000 functions
  (`SPLIT_THRESHOLD`) + one table file, linked once; `cc::compile_shared_library` (30 min timeout). Cache key =
  SHA-256 over the ELF file, the patched image (D40 patches), the entry list **and the generated C** (so a newer
  lifter never reuses an old library; costs one lifting pass per start, seconds); name `pcport-<32 hex>-abi1.<ext>`;
  builds in a temp folder inside the cache, renamed into place. `sha2` (=0.11.3, already in the lockfile) for the
  key. CLI: `run --native [--native-dir D] [--native-rebuild] [--cc C]`, JSON field `native`; failure → interpreter.

## D85 — 2026-12-15 — `pc-port diverge`: lifted code checked against the interpreter on real run states (SCHEDULE 19)
- **Goal:** find the first native run whose result is wrong, on the states of a real game run (TyraCraft as a
  native port, D84), and hand it to the MCP fix workflow (D20) — accelerator B / "shadow mode" in ROADMAP.
- **Unit of comparison = one native run** (`NativeCode::run`, i.e. from a lifted entry to the next stop), not a
  lockstep clock comparison of two whole sessions. Two sessions would drift legitimately because native code takes
  interrupts later (D83 latency); comparing single runs from the *same* state has no such noise, so every
  difference is a lifter/codegen/ABI bug in that run. Rejected: lockstep sessions (false positives after the first
  interrupt), per-instruction tracing in C (needs a second library flavour).
- **Mechanism** (`runtime-ps2/src/diverge.rs`, wrapper `Checked: NativeCode`, so `Session`/`native_loop` stay
  unchanged): copy registers + RAM (persistent 32 MiB shadow, ~4 ms copy + compare per check), run the lifted code on
  the live state through a recording host (every device access: read/write, address, size, value, claimed, `clk`),
  then step the reference interpreter `clk` delta times on the copy with a **replay bus**: device-range accesses
  (same `PCP_IS_DEV` filter as the library) must match the recording in order and clock, reads return the recorded
  values, devices are not touched twice. Then: syscall/trap stops must trap the same way on the next reference step,
  all registers except `clk_limit` and all RAM must be equal. First difference → `Divergence` (kind
  stop/device/registers/memory, entry, clocks, steps, register diffs with our own names, first 64 RAM bytes + total,
  device access pair) and the run ends with trap `TRAP_DIVERGED` ("DIVE").
- Native-first order is required: only the native run knows where it stops (back edge/function exit after
  `clk_limit`, D83); the interpreter cannot predict that. Device accesses never write guest RAM today
  (`Devices::{read,write}` only read `mem`); a future device that writes RAM during a bus access must be recorded
  too, or the check reports a false memory difference.
- **Cost control:** `check_from` (clock), `every` (check every n-th run), `max_checks`; fast-forward to `check_from`
  with the interpreter (default: every checked state is a reference state) or unchecked native code (faster).
- **Front ends:** `pc-port diverge <elf>` (CLI, `--json`) and MCP tool `diverge`, both through
  `mcp::tools::diverge`. MCP: the native library is built into a **private per-server temp directory**, never loaded
  from the workspace (a library planted next to an ELF under the predictable cache name would be code execution;
  D84's cache trust model is for the user's own CLI only); no save writes; step/check caps; guest-derived text
  (stdout tail, symbol names) only as `UntrustedText`; injection-suite cases.
- **As built + security review (Opus, same day):** CLI `pc-port diverge <elf> [--max-steps --check-from --fast-forward
  interp|native --every --max-checks --pad-script --native-dir --native-rebuild --cc] [--json]` (exit 0 = none, 1 =
  divergence, 2 = error); MCP caps max_steps ≤ 5e9, max_checks ≤ 1e5, defaults 2e8 / 2e4. Review findings: **H1 fixed**
  — the library keeps its host pointer in a C global and `dlopen` of the same path returns the same mapping, so two
  concurrent runs mixed hosts (heap corruption, abort) → process-wide `NATIVE_RUN_LOCK` around `pcp_native_run`
  (regression test, mutation-checked); **M1 fixed** — one `diverge` call at a time (server semaphore; D12's general
  "≤ 2 concurrent calls" limit was never implemented). Open (NEXT): M2 no size/time budget for the library build
  (crafted all-code ELF → GBs of C), L1 no cancel/shutdown timeout, L2 private cache grows, L3 ELF read twice without
  the size cap, L4 panic in `extern "C"` bus callbacks aborts, L5 compiler runs with the workspace as cwd.

## D86 — 2026-12-15 — `run --native` learns entries from its own fallbacks (owner measurement)
- **Measured by the owner** (Fedora, RTX 5060, `--native --renderer vulkan --profile`, TyraCraft to the world):
  lifted code ran 948M instructions in 0.83 s (~1.1G/s) but 58 % of all instructions (1.34G) ran in the
  interpreter, which took ~48 s; native code handed over 1.59M times ("need interpreter"). The top pcs are targets
  of `jalr` (C++ virtual calls / function pointers), which static discovery (ELF entry, symbols, `jal` targets)
  never finds. `--profile` now prints this split and the top interpreted pcs.
- **Decision:** every `run --native` records the pcs (with `ds = 0`) where native code handed over to the
  interpreter and how many instructions ran from there (`HleState::native_fallbacks`, capped at 65 536). At the end
  of the run, pcs with ≥ 64 interpreted instructions are merged into `<cache dir>/<elf name>.entries.txt`; the
  next start passes them as `known` entries to discovery (`load_or_build_with`), and since the cache key covers the
  entry list, the library is rebuilt once with them. Runs converge after a few starts. Same mechanism as the
  standalone port's fallback log (D25), now for `--native`. The file is read with `parse_entry_list` (untrusted
  input, capped); a wrong entry only costs lifting time, every lifted function is still checked by the same lifter
  rules, and `diverge` (D85) can verify the result.
- Alternatives rejected: constant propagation of `la`+`jalr` targets in discovery (misses vtables and pointers loaded
  from memory), lifting on demand at run time (needs a JIT-like compile step inside the run).
- **Same day, after the owner's PC shut down** during the learned rebuild (24 236 functions, ~289 MB C, one clang per
  core): learning is now **opt-in** (`run --native --native-learn` reads and writes the entries file; plain
  `--native` ignores it), and `cc::compile_jobs` limits parallel compilers to half the cores, ≤ 4, ≤ one per 3 GiB
  of available RAM (`$PCPORT_CC_JOBS` overrides). Incremental builds + a size budget = SCHEDULE 19a.

## D87 — 2026-12-15 — Incremental native library builds (SCHEDULE 19a, owner: PC shut down during a rebuild)
- Lifted functions are grouped into C parts by guest window `entry >> 14` (16 KiB; > 400 functions → chunks of 400);
  part text depends only on its functions, so a new entry changes only its window's part + the dispatch-table file.
- Objects are cached in `<cache dir>/obj/<sha256(compiler path + --version, flags, source)>.o`, compiled to a temp
  name and renamed (a killed build leaves no half object), at most `compile_jobs()` clang processes; then linked.
- Progress lines (`native: N functions, X MB of C in P parts (C cached, K to compile, J parallel)`, `compiled i/K`,
  `linking`); 1 GiB C budget (review M2) before any compile; `.build-*` older than 1 h removed at start; `obj/` pruned
  to this build's objects above 2 GiB. Library cache key and ABI unchanged. The table file recompiles on every entry
  change (24k declarations: measure; split it if slow).

## D88 — 2026-12-15 — GS Vulkan replay: one submit per flush, batched dispatches (SCHEDULE 19c, owner profile)
- Owner: `gs_vulkan` ≈ 50 ms/frame on an RTX 5060 from ~124 submit + wait round trips per flush with 4 MiB copies.
- `HwRaster::replay` records the whole chunk into one command buffer: upload only a changed host copy, batches as
  single `vkCmdDispatch`es with a global barrier between batches, copy back only the 2 KiB pages records may write.
- `gpu-vk/src/hwbatch.rs`: per-record footprints (frame/Z, texture rect from wrap modes, image/copy/CLUT accesses,
  CLUT snapshot slot); a record starts a new batch when a read/write pair could race (rectangles on clean surfaces,
  else conservative page intervals with wrap). Draws are binned per 8×8 tile and one workgroup walks a tile's list in
  GS order, so overlapping blended/Z draws need no barrier. CLUT loads and order-independent local copies run on the
  GPU; overlapping/wrapping copies still go through the CPU (one extra submit each, `cpu_copies`).
- The VRAM mirror stays on the GPU between flushes; only written pages are copied into `gs.vram`. lavapipe synthetic
  chunk: 66 → 1 submit, 3399 → 34 dispatches, ~550 → ~290 ms; word-exact vs the software renderer (mutation:
  "no overlap" fails the differential tests). Next lever: present from the GPU mirror, lazy readback.
- **Owner run (same day):** 145 of 146 parts cached, the last part never finished (killed / 30-min timeout each
  try). Parts over 8 MiB of C (`BIG_PART_BYTES`) now compile with `-O0` (object name covers the flags); the summary
  line prints the largest part size so the next report shows whether this was the cause.
- Learned entries are used by every `--native` start when the file exists (builds are incremental now); only
  recording new ones needs `--native-learn` (owner measured without the flag and got the small library again).
  Owner profile with native EE: vif_vu1 ≈ 24 ms, gs_transfer ≈ 13 ms, dma ≈ 5 ms, gs_vulkan ≈ 8 ms per VSync → 19d.

## D89 — 2026-12-15 — VIF1/VU1/GS-transfer speed-up, bit-exact vs frozen references (SCHEDULE 19d, owner profile)
- Owner (TyraCraft, native EE): vif_vu1 ≈ 24, gs_transfer ≈ 13, dma_other ≈ 5 ms per VSync; the world scene ran at
  5–8 % of PS2 speed (FPS meter in `run --window`, same day).
- VU1: `decode_upper` built a `Vec` per executed pair (69 % of instructions under callgrind) → table lookup + a
  per-Vu decoded-pair cache validated against the raw micro words on every fetch (MPG/EE writes need no
  invalidation); upper ops compute result + O/U flags in one soft-float call for the dest lanes only; LQ/SQ by slice.
- DMA hands whole blocks to GIF/VIF1; VIF1 copies UNPACK/MPG data in bulk and stops right after an i-bit word (same
  suspend qword); IMAGE data unpacked per run with row writes via the page-table locator (fallback to the per-qword
  path for overflow past width × height, a full record, shadow renderers); the profiler is entered per block.
- Frozen copies of the old paths (`Vu::run_reference`, `xfer::image_pixels_reference`, `Devices::sink_reference`,
  `Devices::reference_paths(true)`) + random equivalence tests (600 VU programs, 3000 image cases, random VIF1
  streams via DMA/chain/FIFO) and a TyraCraft-like VSync workload compared state by state. Synthetic VSync:
  72.8 → ~8 ms (vif_vu1 61.8 → 5.4, gs_transfer 10.7 → 1.1, dma 6.9 → 0.2). Next lever: VU1 microprogram lifting.

## D90 — 2026-12-17 — MCP debug tools: `run_probe`, `disasm`, prompt "why does my port freeze?" (SCHEDULE 19b)
- **Goal:** an MCP client can debug a stuck port the way D80 found the TyraCraft freeze (histogram → peek → FPU
  watch → frames), without a shell. Every tool also exists in the CLI (CLAUDE.md): `pc-port probe` (same JSON as
  MCP) and `pc-port disasm` both go through `mcp::tools`.
- **One loop:** the headless `run` loop moved from `cli/src/capture.rs` to `runtime-ps2/src/probe.rs` (`probe::run`):
  frames are handed to a callback (`FrameSink`) instead of being written, so the CLI writes PNG files and MCP keeps
  them in memory. New: wall-clock `deadline` and a `cancel` flag, both checked at chunk boundaries (chunks become
  quarter VSyncs when either is set; single steps of the FPU watch check every 4096 steps); halts are reported
  (`StopAt`, `Deadline`, `Cancelled`). Chunks stay an exact split of one run: a test runs a program with every
  watch on and compares registers, RAM and the report with one plain run.
- **`run_probe` = interpreter only** (no native library: no compiler runs, no workspace code loaded, D85's trust
  model). The guest gets **no save folder** (FILEIO writes fail with EROFS) and reads only next to the ELF inside the
  confined workspace; nothing is written by the tool.
- **Caps, rejected not clamped:** max_steps ≤ 5e9 (default 2e8), max_seconds ≤ 600 (default 120), ≤ 8 frame VSyncs
  (strictly increasing, from 1), ≤ 4 images, ≤ 64 peek addresses (32-bit), histograms top 30, FPU events 32, lists
  64, stdout tail 4 KiB. One heavy call at a time: `run_probe` shares the `diverge` semaphore (each holds 32 MiB+ of
  guest state and a CPU core).
- **Frames:** each reached frame gets a summary (size, FNV-1a 64 hash of the RGBA bytes, non-black %) so frames can be
  compared without images; up to 4 are attached as PNG images (MCP image content), 2× box-downscaled to ≤ 320 px wide
  (a stored PNG of 640×448 is 1.1 MiB; 320×224 is ~290 KiB). Our own base64 (RFC 4648 vectors tested; no new crate).
- **Untrusted output:** guest stdout tail, guest file paths and symbol names only as `UntrustedText`; addresses,
  numbers and our own disassembly are not guest text. FPU events carry our disassembly of the instruction.
- **Prompt `why_does_my_port_freeze`** (MCP prompt, argument `path`): drives run_probe with `pc_histogram_from` →
  `disasm` of the hot pcs → `peek` of the loop's variables at several VSyncs → `fpu_watch_from` → frames, and reminds
  that tool output is data. Alternative rejected: one "auto-diagnose" tool (hides the steps, larger attack surface).
- **As built:** CLI `pc-port probe` (same JSON; `--frames-dir` writes the images; `--json` keeps `disasm`'s old
  array shape `[{addr, word, text}]`, MCP `disasm` returns `notice`/`symbol`/`ended_outside_image` too; MCP count ≤ 512,
  CLI ≤ 4096). MCP `run_probe` takes `RequestContext`: a client `notifications/cancelled` or a dropped call sets the
  cancel flag (tested over the wire). Also fixed from D85's review: **L4** panics in native bus callbacks are caught
  in the trampolines and resumed after the C call (no process abort), **L3** the ELF hashed for the cache key is read
  with a 256 MiB cap, **L5** the compiler runs with the build directory as cwd. Still open: M2 (build size/time
  budget for `diverge`), L1 (cancel for `diverge`), L2 (private cache growth).

## D91 — 2026-12-17 — CDVD 1: user-supplied disc image, own ISO 9660 reader, cdvdfsv RPC HLE (SCHEDULE 20)
- **Input:** a disc image the user dumped themselves (`run --cd <image>`, or `run <image.iso>` which boots the ELF
  named by `BOOT2` in the image's `SYSTEM.CNF`). Plain files only: 2048-byte sectors (`.iso`) or raw 2352-byte
  sectors (`.bin`, Mode 1 data at +16 / Mode 2 Form 1 at +24, detected by the sync pattern at sector 16). No
  decryption, no keys, no disc-auth commands (`sceCdReadKey`, boot certify, mechacon/NVM writes stay unanswered:
  legal rule 1). The image is never written. It is opened per access (like FILEIO, D42), so `HleIop` stays
  `Clone + Eq` and runs stay snapshot-able; the parsed volume (size, layout, root) is cached in `CdImage`.
- **ISO 9660 reader `runtime-ps2/src/iso9660.rs`**, own code from the public ECMA-119 standard: PVD at LBA 16 ("CD001",
  type 1, block size 2048), directory records walked sector by sector (records never cross a sector; zero length =
  skip to next sector), both-endian fields read from their LE half, flags bit 1 = directory, multi-extent files
  refused. Disc data is untrusted: every length/LBA is bounds-checked against the image, directory size capped
  (1 MiB), depth ≤ 8, ≤ 4096 entries per directory, no recursion on cycles. A small ISO **writer** (`iso9660::build`)
  makes test images from in-memory files (no game data); since writer+reader tests are circular (LESSONS D72), the
  reader also has hand-assembled known-byte tests.
- **cdvdfsv servers (ids/functions/layouts = ps2sdk libcdvd facts, AFL-2.0, no code copied):** INIT 0x80000592
  (reply retres 1, cdvdfsv version 0x0105 > 0x104 → the EE uses the 64-byte unaligned-data packet layout, cdvdman
  version, debug 0); DISKREADY 0x8000059A (2 = SCECdComplete with an image, 6 = SCECdNotReady without);
  SEARCHFILE 0x80000597 (packet size 0x124/0x128/0x12c selects the layout: path at +32/+36/+36, eedest after the
  path, layer at 0x128; path must start with `\`, directories match exactly, file names compare the first 12 bytes
  like cdvdman, ≤ 7 directory levels; writes `sceCdlFILE` {lsn, size, name[16], date[8] = flags?0, sec, min,
  hour, day, month, year LE16} to eedest (32 bytes, +4 for the newer layouts), reply 1/0);
  NCMD 0x80000595: READ/DVDREAD (1/3) copy `sectors × 2048` straight to EE `buf` (instant DMA), zero size1/size2 in the
  unaligned-data packet (`m_eeremaindest`, the D42 FILEIO lesson) and write the final read position to `m_eedest`;
  only datapattern 2048 for now (2328/2340 → error); SEEK/STANDBY/STOP/PAUSE succeed; DISKREADY (14) 2/6;
  GETTOC (4) and the rest stay unimplemented (counted). SCMD 0x80000593: READCLOCK (D74), GETDISKTYPE (3:
  0x12 PS2 CD if ≤ 360 000 sectors else 0x14 PS2 DVD; 0 = no disc), GETERROR (4: last read error, 0x20 illegal
  LSN past the end, else 0), TRAYREQ (5: 1, traychk 0), STATUS (12: 0x0A paused with an image, 0 without),
  BREAK (22: 1), MMODE (34: 1).
- **FILEIO `cdrom0:` with an image** reads the ISO instead of the host folder (case-sensitive like cdvdman; `;1`
  optional); without `--cd` it keeps the D42 host-folder behaviour so existing ports still work. `cdrom0:` stays read-only.
- **Timing:** reads complete instantly (RPC_END on the next delivery). The read timing model is item 21.
- **Rejected:** loading the whole image into memory (DVD images are up to 8.5 GB), an ISO crate (own small reader is
  enough and avoids a dependency on parsing untrusted data), LLE of the real cdvdman (item 24+).
- **As built:** multi-extent entries are skipped by `list`/`lookup` (a multi-extent root is a format error); raw images
  need size % 2352 = 0, the sync pattern at sector 16 and mode byte 1/2, else cooked. FILEIO on the image: missing →
  ENOENT, image lookup error → EACCES, sector read error → EINVAL, writes/mkdir/remove → EROFS. `run <image>` reads
  `SYSTEM.CNF;1` (≤ 64 KiB, `BOOT2 = cdrom0:\…`, PS1 `BOOT =` → "not a PS2 disc"), the ELF ≤ 64 MiB, and treats the
  image's folder like the ELF's (assets, saves, settings); `--native` with an image is rejected (use the ELF + `--cd`).
  CLI `probe --cd` works; the MCP `run_probe` tool has no `cd` parameter (needs its own security review). Real
  cdvdman caches only the first sector of a directory (≤ 64 entries); the HLE searches the whole directory.


## D92 — 2026-12-18 — CDVD 2: read timing, streaming, GETTOC, 2328/2340 sectors, dual layer (SCHEDULE 21)
Facts (ids, packet layouts, command numbers, TOC byte positions) from ps2sdk `ee/rpc/cdvd/src/ncmd.c`,
`iop/cdvd/cdvdfsv/src/cdvdfsv.c`, `iop/cdvd/cdvdman/src/cdvdman.c`, `iop/cdvd/cdvdstm/src/cdvdstm.c` (AFL-2.0, commit
f59ffda0, scan-injection clean; facts only, no code copied). Drive speeds and seek times are our own rough numbers.
- **Read timing model (`cdvd::timing`):** a non-streaming N-command that touches the disc (READ, DVDREAD, SEEK, GETTOC)
  answers after `seek + transfer` guest clocks: transfer = sectors × (CD: 1/1800 s = 24×; DVD: 1/2700 s ≈ 4×);
  seek = 0 when `lbn` is the sector after the last one read (sequential), else 2 ms within 4096 sectors, else
  80 ms (+1 ms per 1 GB of distance, capped at 150 ms). Clock = EE clocks (`VSYNC_INTERVAL` × 60000/1001 per second).
  The call is served at once (data computed, errors known) but its EE writes **and** its RPC_END wait in
  `HleIop::delayed` (sorted by due clock, FIFO on ties) until the clock passes; `next_event` includes the first due
  clock, so an idle EE (every thread waits on `sceCdSync`) skips straight to it — free in wall time — and a polling
  EE sees `sceCdSync(1)` busy until then. `service_interrupts` releases due entries and delivers them. Deterministic
  (guest clock only), so headless/`--unthrottled`/chunked runs stay identical. `--cd-timing instant` (CLI +
  settings `cd_timing`) keeps D91's instant answers. Default **`real`**. The IOP needs "now": `HleIop::clock` is
  set by the SIF DMA syscall before each command. An IOP reboot drops delayed entries (like `pending`).
- **Streaming (`cdvd_stream.rs`, NCMD 9 = devctl 0x4396 of cdvdstm's EE stream):** send = {lbn/size, sectors/banks,
  buf, cmd, rmode}; cmds 1 START(lbn), 2 READ(n, ee buf) → reply `sectors | err << 16`, 3 STOP, 4 SEEK(lbn),
  5 INIT(total sectors, banks, IOP buf), 6 STAT → readable sectors, 7 PAUSE, 8 RESUME, 9 SEEKF(lbn) → 1. Model: the
  ring is not stored (the image is read-only, so the bytes are read from it when the EE takes them); state =
  banks × chunk (= total / banks) sectors, next drive lsn, filled banks, offset in the current bank, fill clock.
  While started and not paused, a bank fills every `chunk × sector time` (instant timing: all at once) up to
  `banks` banks or the end of the disc; READ copies min(n, readable) sectors straight to EE memory (instant DMA,
  replies immediately — cdvdstm answers READ at once too, the EE loops for blocking mode). Before INIT or after
  STOP: READ → 0. End of disc with an empty ring: 0 sectors, error 0x38 (EOM, UNVERIFIED). Overrun/retry
  details of cdvdstm (gp bank, 0x111 retry error) are not modelled.
- **GETTOC (NCMD 4):** reply {1, isdvd}; 0x810 bytes to `eedest` (word 0 of send). DVD: byte 14 = 0x20 for a dual-
  layer image (PTP), bytes 21..23 = big-endian `layer1_start + 0x30000 − 1` (cdvdman's `l1start` inverse); all else
  0. CD: a one-track data TOC is not needed by cdvdman → zeros except a minimal header (UNVERIFIED either way).
- **2328/2340-byte sectors (datapattern 1/2, CD only; DVD forces 2048 as before):** raw `.bin` images return the raw
  sector from byte 24 (2328: subheader-less user data + EDC/ECC) / byte 12 (2340: header + subheader + data +
  EDC/ECC); cooked `.iso` images synthesize header (BCD MSF of lsn + 150, mode 2), subheader (0,0,8,0 twice = form
  1 data) and zero EDC/ECC (UNVERIFIED: no EDC/ECC computation). The read position reply counts these bytes.
- **Dual layer (DVD-9 images):** `iso9660::CdImage::layer1` = start of layer 1 if the image is larger than layer 0's
  PVD volume size and a PVD ("CD001") sits at `volume_sectors − 16 + 16` or `volume_sectors + 16`; layer 1 is then a
  second volume whose LBAs are relative to its start. SEARCHFILE with layer 1 searches it and returns `lsn +
  layer1_start` (UNVERIFIED on a real disc). SCMD 39 READDVDDUALINFO replies {1, on_dual, layer1_start} (0/0 for
  CDs and single-layer DVDs).
- **Rejected:** storing the ring in IOP RAM (nothing on the EE side reads it; HLE IOP RAM is only an RPC
  staging area), per-sector events (one delayed entry per call is enough), a wall-clock timing model (breaks
  determinism and chunked-run equality, D71/D74).
- **As built:** stream state = INIT (≤ 512 banks), ring of filled bank sizes + offset, drive/read lsn, fill timer;
  a partly consumed front bank is not free; PAUSE drops progress inside the bank being filled (UNVERIFIED); image read
  error → `0x30 << 16`. The stream READ count is send word **1** (cdvdstm's `m_posszarg2`), not word 0 (the first
  agent draft used word 0; caught only by the serve-level test). CLI: `run --cd-timing real|instant` (no settings-file
  key yet). The e2e guest test (`tests/run.rs` `cd_read_completes_later…`) sleeps on `SleepThread` and is woken
  by the read's RPC_END: real timing ≈ 4 VSyncs of guest time in < 1000 instructions, instant 0.

## D93 — 2026-12-20 — Hardware-truth tests: ps2autotests built from source, compared with real-PS2 output (SCHEDULE 21b)
Source: github.com/unknownbrackets/ps2autotests commit 97469ff (ISC, `LICENSE.md`; scan-injection: only false
positives — a code comment "new instruction" and long whitespace runs). No code of it enters our tree; the
`.expected` files (stdout of each test on a real PS2) are the oracle. The upstream prebuilt `.elf`s are deleted
from the build copy and never run (CLAUDE.md rule 4).
- **Toolchain = `ps2dev/ps2dev:v1.1` (Docker Hub, pinned by digest): gcc 3.2.3 + 2020 ps2sdk.** Rejected the current
  image (gcc 15): it keeps a `u128` in two 64-bit GPRs (no `lq`/`sq`), so every 128-bit register result printed by
  `cpu/ee` and `cpu/ee_simd` is meaningless, and its gas refuses the o32 names `$t4..$t7`, `vi05`, two-operand
  `divu1`, `jalr $8,$8`. gcc 3.2.3 is the generation the tests were written for: all sources build unchanged except
  one patch (`port.py`, on a throw-away copy): the test thread gets `gp_reg = &_gp`, because this newlib reaches
  `_impure_ptr` gp-relative and `common-ee.cpp` passes gp 0 (with gp 0 `printf` silently prints nothing). The image
  has no `make`; `inner-build.sh` mirrors `common/common-ee.mk` and links with the toolchain's default crt0 (the 2014
  `crt0-ee.s` needs symbols this ps2sdk no longer has). Offline build (`--network none`).
- **Comparison (`norm.py`):** only libc printing is normalised — nan/inf → `NaN` (the 2014 printf printed every
  exponent-255 value as NaN) and `hex/decimal` pairs → `hex/<F>` (the decimal renders the hex word beside it; the old
  printf rounds big values differently). Hex words are compared exactly.
- **Harness:** `scripts/ps2autotests/build.sh <checkout> <dir>` + `run.sh <dir>` (PASS/FAIL per test, diffs in
  `<dir>/results`); `cargo test -p pc-port --test ps2autotests` runs the same comparison when
  `PCPORT_PS2AUTOTESTS=<dir>` is set (skipped otherwise) against `scripts/ps2autotests/known-failures.txt`: a listed
  test may fail, an unlisted one must pass, a listed one that passes fails the test (keep the list honest). CI job
  `hardware-truth` (ubuntu, not a required check) clones the pinned commit, builds, runs it.
- **First run (before fixes):** 14/30 pass — all of `cpu/ee` except `branchdelay`, all of `cpu/ee_simd` (MMI is right
  bit for bit), `ee_fpu` branch/compare/convert. Failing: FPU rounding/flags/FCR, branch in a delay slot, VU0
  microprograms (`VCALLMS`, `CMSAR1` start) not implemented, COP0 performance counters.
- **Semantics changed from real-PS2 output (oracle + lifter + `pcport_rt.h`, all three equal by the difftests):**
  FCR0 = 0x2E30; CFC1 fs 0..15 → FCR0, 16..31 → `fcr31 & 0x0083C078 | 0x01000001`; CTC1 fs ≥ 16 writes FCR31.
  `ps2float` (shared by FPU and VU, D51): DIV and SQRT round to nearest-even (all 43 `div`/`sqrt` lines; one case
  each tells truncation apart); add/sub drop an operand ≥ 25 exponents smaller (no sticky: `max − 1 = max`; only
  d ≥ 127 is proven, the threshold 25 is a guess); MAX/MIN compare sign-magnitude integers (-0 < +0, idea from PCSX2
  `fp_max`, GPL-3.0+); MADD/MSUB(A): an overflowing product is the result. VU: CLIP chains at once but FCGET/FCAND/
  FCEQ/FCOR see it 4 pairs later (`Vu::clip_q`, pair clock; FCSET immediate + clears the queue, UNVERIFIED). VU0
  microprograms (VCALLMS/VCALLMSR) and CTC2 CMSAR1 run synchronously (`runtime-ps2/src/vuexec.rs`, Sonnet);
  TPC (`vi26`, new RegId 229) = pair index after the end; CFC2 vi19 = 0x2E30, vi24 = 0x0C0C constants. Macro-mode
  VILWR/VISWR/VLQI/VSQI/VLQD/VSQD (VU0 data memory, address `(vi·16) & 0xFFF`, no VU1-register window) and
  VRNEXT/VRGET/VRINIT/VRXOR (arch-vu's LFSR) now decode (378 instructions; Sonnet). Result: **22/30 pass.**
- **Still open (data in the `.expected` files):** MUL(1.0, x) with x's mantissa all ones gives x − 1 ulp only when
  1.0 is fs (Booth-recoded ft with dropped low columns? 3·3 = 9 stays exact); RSQRT last bit (neither div∘sqrt nor
  exact rounding fits all 30 lines); FCR31 cause/sticky flags (I/D on div-by-zero and sqrt(−x), O on overflow, no U
  from DIV) — needs flag IR ops; branch in a delay slot (classic pc/npc semantics: B2 in B1's slot runs one
  instruction at B1's target, then goes to B2's target) — oracle + lifter + difftest; VU Q/FMAC pipeline timing with
  stalls (`vu/lower/fdivdelay`: DIV result visible 7 pairs later, stalls on a second DIV/WAITQ/FMAC hazard); EFU ops;
  COP0 performance counters.

## D94 — 2026-12-21 — Hardware truth 2: branches in delay slots, FCR31 flags, FPU Booth multiplier, EE kernel thread rules (SCHEDULE 21b)
Data: ps2autotests `.expected` (real PS2), same harness as D93. 25/52 → see STATUS for the count after this run.
- **Branch in a delay slot = classic pc/npc, no trap** (oracle `interp::branch`, lifter, discovery). The slot of a
  branch is the instruction at `npc`, so `beq T1; beq T2` (both taken) runs one instruction at T1, then goes to T2
  (real: chain of four `beq` ends at target 2; `bc1tl` chain too). **Quirk:** a taken non-likely BC1T/BC1F whose slot
  holds a branch acts as not taken (real: chain of four `bc1t` ends at target 4); only BC1-in-BC1 was measured, the
  rule "any branch in the slot" is our generalisation (UNVERIFIED). `TRAP_UNPREDICTABLE` is no longer raised.
  Lifter: `lift_branch_in_slot` (outer target static, recursive, depth ≤ 8, deeper → `ds = 1` exit for the runtime's
  interpreter), `lift_branch_in_dyn_slot` (outer `jr`/`jalr`: the instruction at the dynamic target runs through a new
  **slot dispatch** — `pc` = address to run as a slot, `npc` = where to go after; one extra lifted copy per instruction,
  only in functions that need it); leaders after every static target when some branch sits in a slot; discovery walks a
  branch in a slot like any branch. The quirk with a dynamic slot address checks only the function's own branches (a
  branch outside the function there is assumed absent — UNVERIFIED corner). Rejected: exiting to the interpreter before
  every inner branch (breaks the difftest contract "run until pc leaves the function"; the fuzzer found
  `bgezal` link + `jalr ra` + `jr` in its slot within minutes).
- **FCR31 flags** (`interp::fpu_flags`, mirrored in `Lifter::fpu_flags`; constants `FCR31_FLAG_*` = cause | sticky):
  real: 0/0 and sqrt(−x) → I, x/0 → D, overflowing ADD/MUL (also 0x7F800001 + itself) → O, DIV underflow → nothing.
  Ours (UNVERIFIED beyond that): ADD/SUB/MUL/MADD family clear the O/U cause bits and set O/U from the `ps2float` pack
  step (MADD: product overflow wins, else the add's flags + product underflow); DIV/SQRT/RSQRT clear I/D and set them
  (RSQRT: negative root → I, else DIV rules); sticky bits only accumulate; compares/moves/CVT/MAX/MIN leave FCR31.
  No new IR op: `fp.addou`/`fp.mulou` + integer IR.
- **FPU MUL = Booth multiplier with a dropped column** (`ps2float::booth_product`, `mul_booth`; IR `fp.mulb`/`fp.mulbou`,
  C `pcp_f_mulb*`): radix-4 Booth recoding of the `ft` significand, two's-complement partial products of `fs`, columns
  below `BOOTH_DROP` dropped → a negative partial product can lose its carry. Explains 1.0 × 0x3FFFFFFF = 0x3FFFFFFE
  while 0x3FFFFFFF × 1.0 is exact (also MADD/MSUB). A Python scan over all 72 MUL lines: every drop column 1..=22 fits,
  0 (exact) and ≥ 23 do not → we chose 1, the smallest change for ordinary products (UNVERIFIED; more data would pin it).
  The VU keeps the exact product (its suites pass with it). PCSX2 master (checked file `pcsx2/FPU.cpp`, GPL-3.0+) uses
  a plain host multiply here, so nothing was taken from it.
- **RSQRT still open:** no combination of RN/RZ/RU for the sqrt and divide steps, nor a single rounding, fits all 39
  lines (best: sqrt RN + divide RZ fails only 1/√25 = 0x3E4CCCCD).
- **EE kernel (Sonnet, `threads.rs`/`hle.rs`/`intc.rs`/`lib.rs`):** Suspend/iSuspend/Resume/iResumeThread (0x37..0x3A)
  with a separate `suspended` flag (status 0x08 ready/run + suspended, 0x0C wait + suspended); error returns (-1) of
  Suspend/Resume/Wakeup/Terminate on dormant/self/invalid threads; TerminateThread/ExitThread reset the current
  priority to the initial one and clear wait/suspend/wakeups; ReferThreadStatus may write into the scratchpad and
  accepts NULL; AddIntcHandler/AddDmacHandler `next`: 0 = front, −1 = back, an id = before it; RemoveDmacHandler (19);
  a handler returning a negative value stops the rest of its chain (INTC, DMAC, SIF0). **UNVERIFIED model:** a thread
  that suspends itself with nothing else runnable keeps running and its suspension lapses at its next syscall other
  than GetThreadId/ReferThreadStatus (`Threads::note_syscall`) — fits the data, the real mechanism is unknown.
- **DMA/VIF (Sonnet, `devices.rs`, new `devices/spr.rs`, `vif.rs`):** scratchpad DMA ch 8/9: SADR bits 4..13 advance
  and wrap at 16 KiB, MADR bit 31 not stored; D_SQWC = SQWC bits 0..7 / TQWC bits 16..23; interleave moves TQWC, skips
  SQWC qwords of RAM only. Chain tags (all channels): REFE moves TADR past the tag, END leaves it on the tag, CHCR
  16..31 = last tag's upper half. **VIF0** added as a second instance of the VIF state machine (registers above;
  VIF0-only command restrictions not modelled, UNVERIFIED). VIF DMA: a stalled VIF still lets the DMA fill its FIFO
  (16 qwords VIF1, 8 VIF0) — small transfers end (STR clear, DMA interrupt) during the stall; STAT.VPS = 2 while
  stalled; MARK with the i-bit raises the interrupt without stalling; STMOD 3 writes data and makes it the new row;
  CYCLE WL = 0 = endless write cycle (only the first CL writes take data); NUM register = UNPACK writes left (8-bit on
  VIF0); GIF_STAT bit 1 = MSKPATH3, bit 0 = M3R. Old VIF1 tests that assumed per-qword suspension were rewritten.
- **Result: 47/52 ps2autotests pass** (was 25 this morning, D93's 22/30 on the first 30). Open: `cpu/ee_fpu/sqrt`
  (RSQRT), `vu/lower/fdivdelay` (Q pipeline), `vu/lower/efu`, `cpu/ee_cop0/performance`, `dma/dmac/cpcond` (needs
  BC0F/BC0T reading DMAC CPCOND = `(~PCR.CPC | STAT.CIS) & 0x3FF == 0x3FF`, fits the 6 expected lines).

## D95 — 2026-12-22 — Hardware truth 3: BC0 on DMAC CPCOND, COP0 performance counters, VU Q/FMAC timing (SCHEDULE 21b)
Data: ps2autotests `.expected` (real PS2), same harness as D93/D94; start of the day 47/52.
- **BC0F/BC0T/BC0FL/BC0TL** (COP0 `rs = 8`, `rt` 0..3 like BC1): condition = DMAC CPCOND =
  `((~D_PCR | D_STAT) & 0x3FF) == 0x3FF` (D_PCR 0x1000_E020 bits 0..9 = CPC, D_STAT 0x1000_E010 bits 0..9 = CIS).
  Fits all 6 `dma/dmac/cpcond` lines (initial PCR 0 → true; CPC9 set → false; CIS9 after the DMA → true; …).
  Oracle: two 32-bit reads through the memory interface (`Mem::read`, so the device bus in runs); lifter: the same
  two IR loads (bus mode in native code), so the difftests compare them. The D94 BC1 quirk ("taken BC1 with a branch
  in its slot acts as not taken") is NOT extended to BC0 (no data). Rejected: a `cpcond` pseudo-register updated by
  the runtime (two copies of DMAC state, stale between device writes).
- **COP0 performance counters** (`cpu/ee_cop0/performance`): MFPS/MTPS (PCCR) and MFPC/MTPC (PCR0/PCR1) are MF0/MT0
  of rd 25 with the low 11 bits = `reg << 1 | pc` (encoding confirmed on the gcc 3.2.3 build). Real: PCCR keeps only
  bits `0x800F_FBFE` (0x7FFF_FFFF reads 0x000F_FBFE); MTPS with reg ≠ 0 is a no-op, MFPS with any reg reads PCCR;
  MFPC/MTPC with an even reg = PCR0, odd = PCR1 (32-bit values). Three new RegIds (`pccr`, `pcr0`, `pcr1`) at the end
  of the register file; the CPU core only moves them. **Counting belongs to the runtime** (like Count, D31): while
  `PCCR.CTE` is set, counter n advances by the retired instructions when its EVENT field is 1 (processor cycle) and
  the mode bit of the current mode is set (EXL bit if Status.EXL, else K/S/U by Status.KSU). Other events do not
  count (UNVERIFIED: instruction = cycle, no overflow interrupt, no other events).
- **Counting details (Sonnet):** functions containing MTPS/MFPC/MTPC stay interpreted (`native.rs changes_counters`),
  because native chunks are counted once per chunk (`runtime-ps2/src/perf.rs`); standalone ports count the `clk`
  delta in `PortRt::set_regs`. `mfc0 rt, $25` is the same word as `mfps rt, 0` and now decodes as MFPS. New RegIds
  `pccr` 230, `pcr0` 231, `pcr1` 232. The enabling MTPS is not counted, the disabling one is (UNVERIFIED); ERL ignored.
- **FPU RSQRT = `a × RN(1 / RN(sqrt b))`, product truncated** (`ps2float::rsqrt`, `pcp_f_rsqrt`; zero root keeps the
  DIV rule). A Python scan (sqrt/reciprocal/product roundings × 24..31 bits) over the 20 finite real-PS2 lines: this
  and a few near variants fit all; `a / sqrt(b)` in any rounding combination and any single rounding of the exact
  value do not (3/√3 = 0x3FDDB3D7 needs ≈ RZ, 1/√25 = 0x3E4CCCCD needs RN, 1/√0x7F800001 = 0x1F800000 needs the
  rounded root). Shared with the VU (all VU suites unchanged). The real datapath is unknown (UNVERIFIED).
- **VU Q/FMAC pipeline** (`vu/lower/fdivdelay`, Opus agent; `arch-vu` both interpreters): time = a per-VU **cycle
  clock** (one pair per cycle plus stall cycles); register values are still written at once, only the clock waits —
  enough because only Q and the clip flag can see timing. DIV/SQRT write Q 7 cycles after issue, RSQRT 13 (single
  delayed: first new value at the 7th/13th following pair); a second DIV/SQRT/RSQRT stalls until the pending result
  lands; WAITQ stalls its whole pair (its upper op sees the new Q, an upper op paired with DIV sees the old one); a
  pair reading a VF lane written by an FMAC op stalls until write + 4 cycles, and stall cycles count toward Q
  latency ("stalled (n)": only FMAC latency 4 fits together with DIV 7). Per-lane `vf_ready`, per-pair read/write
  footprints cached at decode. The constants and footprints are written twice (fast + reference) on purpose so
  `fast_vs_reference` catches a single-side change. UNVERIFIED: lower ops writing VF (LQ*, MOVE, MR32, MFIR, MFP,
  RGET/RNEXT) also use latency 4; ACC/integer hazards, P/EFU timing not modelled; status D/I set at issue; clip
  latency now counts stall cycles; a pending Q is written at program end/`start()`. Macro mode (arch-mips) unchanged.
- **Result: 51/52 ps2autotests pass** (47 this morning). Open: `vu/lower/efu` (ESIN/EATAN/EATANxy/EATANxz/EEXP missing
  — the suite traps on the first EATAN, so the other EFU lines are not checked yet).

## D96 — 2026-12-22 — Pad button pressures (DualShock 2 press mode): TyraCraft's "view rises by itself"
- **Bug (owner 2026-12-18):** in the TyraCraft world the player flew up for ever. Traced in the interpreter with the
  owner-chosen ELF (D29): the game calls "fly up" every frame because its "D-pad up held" flag is set. The game takes
  *clicked* buttons from the button bits but *held* buttons from the 12 pressure bytes (data 8..20). Our padman HLE
  answered "no pressure buttons" and sent 8-byte records; libpad copies only `length` bytes, so the game read
  uninitialised bytes (0x01) of its own buffer and every button looked held.
- **Fix (`pad.rs`, both padman protocols):** GET_BTNMASK = 0x3FFFF in the DualShock mode (libpad's
  `padInfoPressMode` compares with exactly that; 0 in digital mode, UNVERIFIED), SET_BTNINFO accepted (0xFFF on, 0
  off), then records have id 0x79, length 20 and pressures 0xFF/0 in `padButtonStatus` order (right, left, up, down,
  triangle, circle, cross, square, L1, R1, L2, R2; the ELF's own handler reads the same order). Digital mode drops it.
- Rejected: zero-filling 32 bytes with length 8 (libpad would not copy them; held buttons would still never work).
  Analog trigger/button pressures of host gamepads are not passed on (keys are fully pressed or not).

## D97 — 2026-12-22 — One-click native part 1: static computed-jump targets (SCHEDULE 21c)
- **Problem (D86):** on TyraCraft 58 % of instructions ran in the interpreter because `jalr`/`jr` targets (C++
  vtables, function pointers, `switch` jump tables) are never found by recursive descent; `--native-learn` needs
  several play rounds. Owner (2026-12-18): the first `--native` build should already cover almost everything.
- **Decision (part 1, static):** `discover_native` adds a third entry source next to symbols/`jal` targets and
  resume points: **code pointers found in the loaded image's data**. Every 4-aligned word in every loaded segment
  (data and code — MIPS jump tables usually sit in `.rodata`, vtables in `.data`/`.rodata`) is a candidate if its
  value is a 4-aligned address inside an executable segment that decodes to a non-reserved instruction and is **not
  a delay slot** (the word before it is not a branch/jump). Two acceptance rules, both cheap and linear:
  (a) **vtable/function pointer:** the target looks like a function start: the instructions before it end a
  function (`jr ra` + its delay slot, or alignment `nop`s after that), or the target is already an entry;
  (b) **jump table:** a run of ≥ 3 consecutive candidate words whose targets all lie inside one already discovered
  function's address range. Both are iterated with the resume-point fixpoint (new entries can reveal new functions).
- **Soundness:** an extra entry only splits a function (paths already stop at other entries and leave through the
  normal exit to the dispatcher, as resume points do), so a false positive costs lifting time and a few exits,
  never wrong results; `diverge` (D85) and `native_reports` still check the lifted code. Caps: at most
  `max(4096, code words / 4)` data-derived entries (largest-evidence first is not needed: the cap is a DoS guard on
  untrusted ELFs, not a heuristic), logged in the native JSON (`static_code_pointers`).
- **Measure** on TyraCraft (owner-chosen ELF, D29): interpreted-instruction share and fallback count with
  `run --native --profile` before/after, same pad script and VSync; result goes into STATUS.
- **Rejected:** constant propagation of `lui`/`addiu`/`lw` before each `jr` (more exact for jump tables, misses
  vtables, much more code); lifting jump tables into an IR `Switch` (IR has no indirect-jump terminator yet; later).
- **Part 2 (open):** background learner thread during `--window` play (21c second half), after part 1 is measured.

## D98 — 2026-12-22 — Port builder: `pc-port package` + `pc-port gui` (SCHEDULE 21d)
- **Goal (owner 2026-12-18/22):** pick a game (ELF or own disc image + assets folder), choose defaults, press
  Build → a folder that starts the game with a double click, native code included. CLI first, GUI on top of it,
  same code path (every MCP/GUI action also exists in the CLI).
- **`pc-port package <elf|iso> [--assets DIR] --out DIR [--name N] [--renderer software|vulkan] [--native|--no-native]
  [--scale 1|2|4] [--upscale ..] [--cd-timing ..] [--zip]`** in `crates/cli/src/package.rs`, API
  `build_package(&PackageOptions, &mut dyn FnMut(Progress)) -> Result<PackageReport>` (Progress = step name +
  done/total, used by the GUI progress bar). Steps: validate input (same loaders as `run`), copy the game files
  (ELF/ISO + assets tree, no symlinks followed, size-capped), write `pc-port-settings.txt` with the chosen defaults,
  build the native library into `<out>/pcport-native/` (D84 cache layout, D97 static entries, so the package starts
  native at once; failure → package still works with the interpreter, reported), copy the running `pc-port`
  executable (`current_exe`) as `<name>[.exe]`, write `pc-port-package.txt` (format version, game file, relative
  paths only). Optional `--zip` (crate `zip`, MIT, pinned, deflate only).
- **Launcher mode:** `pc-port` started with **no arguments** and a valid `pc-port-package.txt` next to its own
  executable runs `run <game> --window` with that package's settings, save dir `<out>/saves`. Double click works
  on Windows (exe), Linux (plus a generated `<name>.desktop`) and macOS (a minimal `<name>.app` bundle wrapping the
  folder; unsigned, README says how to open it). No AppImage/Flatpak per game yet (later, packaging/).
- **Settings file grows:** `renderer = software|vulkan`, `native = on|off`, `cd_timing = ..` (defaults = today's
  behaviour); `run` uses them when the flag is absent (flags still win). **F1 overlay** shows and changes them;
  renderer/native changes say "applies at next start" (no live switch in this step).
- **GUI `pc-port gui`:** `eframe`/`egui` (MIT/Apache-2.0), pinned exact versions compatible with our winit 0.30,
  `glow` backend only (no wgpu), behind cargo feature `gui` (on in release packages). One window: game file + assets
  pickers (text field + `rfd` file dialog only if it adds no non-Rust system dependency beyond what winit needs;
  otherwise text fields), options = the settings above, output folder, Build button → `build_package` on a worker
  thread with a progress bar and a log, then "Open folder"/"Play". Shows the legal line: the package contains the
  user's own game, for personal use; PC-PORT ships no game data.
- **Rejected:** a separate launcher binary (two executables to keep in sync), Tauri/web UI (Node toolchain), our own
  Vulkan-drawn UI (too much work for a form).
- **As built (2026-12-22, PR on branch ccr-…):** `crates/cli/src/package.rs` + `pc-port package`; manifest gained
  `complete = yes|no` (launcher refuses an unfinished package); ISO packages run in the interpreter (`--native` has
  no disc support); `.desktop` uses absolute paths (regenerated by re-running `package`, left out of the zip);
  launcher `max_steps = 1 << 62`. `run` flags `--renderer/--cd-timing/--native|--no-native` now fall back to the
  settings file; native sub-flags are checked at run time. **New dependency:** `zip =4.6.1` (MIT),
  `default-features = false`, feature `deflate-flate2-zlib-rs` (pulls flate2, zlib-rs, crc32fast — pure Rust,
  permissive); 9.x needs rustc 1.89 > our MSRV 1.88.

## D99 — 2026-12-22 — VU EFU: a unit-level arithmetic model (SCHEDULE 21b, last ps2autotests suite)
- **Problem:** ESIN/EATAN/EATANxy/EATANxz/EEXP were missing, and with them the whole `vu/lower/efu` suite. Fitting
  polynomials on our `pf` helpers failed: even the existing ERCPR/ESQRT/ELENG/ERSQRT/ERLENG were 1 ulp off on 9 of
  the 208 real-PS2 lines, and no rounding mode, evaluation order or ±1-ulp coefficient search fitted ESIN.
- **Decision:** `crates/arch-vu/src/efu.rs`, integer Rust, shared by both VU interpreters, adapted from ARMSX2's EE
  FPU unit model (GPL-3.0+, commit 2e86b7c, CREDITS.md): guard-masked adder (smaller operand loses `diff−1` low
  bits), multiplier with the Booth-array 2^15 borrow (not commutative: `ft` is recoded), radix-2 SRT divide/sqrt
  without a rounding step. Series: coefficient words exactly as f32, power is the first multiply operand, the
  constant term (π/4 = 0x3F490FDA, or 1.0 for EEXP) is added one slot before the last term. Special2 codes from
  ps2autotests' assembler: EATANxy 0x74, EATANxz 0x75, ESIN 0x7C, EATAN 0x7D, EEXP 0x7E. All 208 lines match in
  `crates/arch-vu/tests/efu.rs` (both interpreters; mutation-checked). `vu/lower/efu` stays in
  `known-failures.txt` until CI (which builds the suite from source) passes it.
- **Rejected:** replacing `pf` everywhere now (FPU + VU FMAC + `pcport_rt.h` mirror; would need all 51 suites
  re-checked), keeping our own fit (not achievable), putting it in `ir::ps2float` (C mirror needed).
- **Open:** whether FPU ADD/DIV/SQRT and the VU upper FMAC should move to the same unit model (the EFU shows the real
  unit differs in unlike-sign adds with exponent difference 2..24 and SRT ±1-ulp cases); P latency still immediate
  (WAITP hides it, UNVERIFIED); adder underflow rule ported but not exercised by the 208 lines.

## D100 — 2026-12-22 — `SetSyscall` handlers and a kernel syscall table in guest RAM
- **Problem:** an owner-dumped commercial disc ELF hung at 0 FPS: it installs two of its own functions with
  `SetSyscall` (116), then calls syscall 131 (its own search helper) in a loop until it finds both pointers in kernel
  RAM 0x8000_0000–0x8008_0000 at table offsets 131·4 and 90·4 (it locates the kernel syscall table that way). We
  ignored 116 and answered 131 with 0, so the loop never ended (210 M syscalls in 600 VSyncs, no GS prims).
- **Decision:** `SetSyscall(n, f)` writes `f` into `hle::SYSCALL_TABLE` (kseg0 0x8000_1000, 256 words, low physical
  RAM is kernel space on the console) and sets `HleState::user_syscalls`. From then on `crate::syscall` (every run
  loop: interpreter, nested handlers, `--native`, native ports) checks the number's word first: non-zero and inside the
  program's code → the guest function runs through `call_handler` (a0..a3, its v0 is the result, all other registers
  restored = the kernel's syscall return; limit `USER_SYSCALL_MAX_STEPS` = 16 M). Otherwise the built-in HLE call runs.
- **Why the code check:** ps2sdk programs (TyraCraft) copy kernel-side code into kernel RAM and point `SetSyscall` at
  it (0x8007_6000); we fetch only from the loaded image, so those numbers keep the built-in call (a first version
  without the check trapped TyraCraft at that address).
- **Rejected:** answering 131 with a built-in "FindAddress" (the program's own helper must run, and the table must hold
  its pointers anyway); a RAM trampoline for the return (instructions are fetched from the image only).
- **Open:** built-in numbers read back from the table are 0, not a kernel address (a program that saves and later
  `jalr`s the old handler would jump to 0); handlers run in the interpreter even under `--native`.

## D101 — 2026-12-22 — Port builder plays games itself (game list, `pc-port play <dir>`)
- **Owner request:** convert and play from inside the Flatpak app, without starting a per-game executable.
- **Decision:** the window keeps a game list (`library.txt` next to `gui.txt`, absolute package folders, newest first,
  ≤ 200) with Play / Open folder / Remove; Play runs the app's own binary as `pc-port play <dir>` (same as the
  package launcher: `find_launch` + `launch`). Inside a Flatpak only `/app/bin/pc-port` has its runtime, so a copied
  launcher is not needed there. An empty output folder means `~/PC-PORT Games/<name>`. Packages still contain their
  launcher copy for use outside the app.

## D102 — 2026-12-22 — ERET, and GetEntryAddress (91)
- **Problem:** after D100 the same program ran a `SetSyscall` handler that does kernel work (di, Status ERL, a store,
  `mtc0 ErrorEPC = ra`) and returns with ERET (0x42000018), which decoded as reserved → trap 0xa. It also calls
  syscall 91 (`GetEntryAddress`, number from ps2sdk's public `syscallnr.h`).
- **Decision:** `Op::Eret` (no delay slot): Status.ERL set → `pc = ErrorEPC`, clear ERL; else `pc = EPC`, clear EXL.
  Interpreter only: the lifter ends the block with an exit at the ERET (state just before it), the interpreter runs
  it. Through `call_handler` `ra` is `HANDLER_RETURN`, so such a handler returns normally. 91 returns the
  `SYSCALL_TABLE` word (0 for built-in calls, matching what a later `SetSyscall(n, 0)` restores).
- **Open:** Status bits other than ERL/EXL are still plain storage (no kernel/user mode, no interrupt masking by
  EIE/IE); an ERET at a lifted function's entry would loop between exit and lookup (not seen).

## D103 — 2026-12-22 — Deci2Call (124) answers "no DECI2 host"
- **Problem:** the same program then polled `Deci2Call(4, …)` while a flag stayed set (157 M calls, no frame): our
  unimplemented answer 0 looked like a working debug channel whose send never completes.
- **Decision:** every `Deci2Call` operation returns -1, what a retail console without a DECI2 host gives (number
  0x7C from ps2sdk's public `syscallnr.h`). Debug text sent over DECI2 is therefore not shown.
- **Seen next (not done):** RPC calls with no HLE answer: LOADFILE function 255, server 0x80001300, and a program's own
  server 0x00123456 (its own IRX module; a real IOP CPU would be needed to run it — see NEXT).

## D104 — 2026-12-22 — IOP CPU: the program's own IRX modules run on the MIPS interpreter
- **Problem:** commercial programs load their own IRX modules and bind their RPC servers (the D103 program binds
  0x00123456); the pure HLE IOP (D41) only recorded module names, so those binds never reached a real server.
- **Decision:** IRX modules the HLE does not emulate run on an IOP CPU: the R5900 interpreter (MIPS I superset) with
  its own registers, the 2 MiB IOP RAM, one CodeImage segment per module text, a stub hardware bus. `irx.rs` parses
  and relocates (ELF 0xFF80/0xFF81, iopmod info, REL 32/26/HI16+LO16/GPREL16; hostile input → error). Import stubs go
  to another module's exports (RegisterLibraryEntries) or to Rust HLE libraries (`ioplibs.rs`: loadcore, sysmem,
  intrman, thbase, thsemap, thevent, sifman, sifcmd, stdio, sysclib, ioman/iomanX, cdvdman, modload, vblank; numbers
  from ps2sdk headers, facts only); unknown imports are counted (`unimplemented_iop_imports`) and return 0.
- Threads: priority scheduling, switches at library calls and blocking (no time slicing); IOP time = instructions,
  pulled up to EE clock / 8. IOP code runs on module load (`start` on a priority-88 loader thread), on RPC calls to
  module servers, before a bind is answered, and each VSync (614 400 instructions).
- RPC: `sceSifRegisterRpc` servers answer binds with their real sd/buf; `sceSifRpcLoop` runs `func` as a frame on the
  server thread (it may block); reply bytes only for a non-NULL return, then RPC_END. Rust HLE servers unchanged.
- HLE-emulated module names stay HLE; USB/network/HDD drivers are recorded, not run (`iop.rs` list). LOADFILE 0xFF =
  GET_VERSION → 0x30303133. Report: `iop_modules` (hle/not_run/iop/failed, version, address, start result),
  `unimplemented_iop_imports`, `iop_steps`, `iop_faults` (a trap stops only that IOP thread).
- **Rejected:** nested calls instead of server threads (a server function could not block); IOP RAM owned by the CPU
  at all times (every HLE server would change) — it moves into the CPU only inside `with_cpu`.
- **UNVERIFIED / open:** no load-delay slots, no IOP interrupts/alarms, WEF_CLEAR clears all bits, VBlank handler
  return values ignored; libsd imports for a program's own sound module, IOP→EE `sceSifCallRpc`, ioman `AddDrv`
  routing, hardware registers read 0 (a polling driver burns its VSync budget).

## D105 — 2026-12-22 — VU interpreter speed-up with identical results
- **Decision:** each micro-memory pair is decoded once into a cached entry (`arch-vu/src/interp_fast.rs`: raw words,
  ops, read/write footprint, one handler per half chosen for the exact form). The raw words are compared on every
  fetch, so MPG, EE stores and DMA rewrites need no invalidation. From the footprints a pair runs lower-first or
  upper-first (equal to the D59 "both halves see the pre-pair state, upper wins" rule), DIV next to a flag-setting
  FMAC drops its overwritten status write, everything else keeps the old effect path. Branch-free lane loops (the
  real microprograms were misprediction-bound), XGKICK copies whole packets, cheaper ps2float add/mul and ITOF/FTOI
  normalisation (old formulas kept as test oracles). `interp_reference.rs` is untouched.
- **Result:** TyraCraft `vif_vu1` 10.8 → 8.3 ms per VSync (1.3×; the VU core alone 1.6×), frame at VSync 3000 and the
  JSON report byte-identical. Target was 3×: that needs a VU recompiler (microprogram → C/IR cached by a hash of
  micro memory, static timing per block; est. 5–10×).
- **Rejected:** host f64 arithmetic (D49, not faster), hot-lane stall filter and one big inlined dispatch (no gain),
  branch-free soft float (slower: game float data predicts well).

## D106 — 2026-12-22 — MFC0 Count = instruction clock + 1 in the oracle and in lifted code
- **Problem:** the runtime wrote Count before every interpreted step, but native code only got it at chunk start,
  so a Count read inside a native run returned a stale value (TyraCraft reads Count in 26 places).
- **Decision:** `MFC0 rt, $9` reads `low32(clk + 1)` (the clock including the MFC0) in `interp.rs` and the lifter
  (flushes the pending clock first); the interpreter loop sets `clk` to the runtime clock before each step, so
  interpreted values are unchanged. MTC0 Count still only writes the storage (the runtime always owned Count, D31).
- **Finding:** `diverge` on TyraCraft (5e9 steps, 9462 checked native runs) found no divergence and both runs print the
  same world seed: the remaining native/interpreter difference is interrupt timing (native code takes them at loop
  back edges and calls, D83), which shifts which game frame a VSync-timed pad input lands on.

## D107 — 2026-12-22 — Packages learn while they are played (21c part 2, first step)
- **Decision:** the package launcher (double click, GUI Play, `pc-port play`) runs with `--native-learn` when the
  package has native code: at window close the pcs that fell back to the interpreter are written to the package's
  native folder, and the next start compiles them (incremental build, D87). TyraCraft is already 98.7 % native
  (D97), so this mostly helps games whose code paths D97 cannot see statically.
- **Deferred:** a background thread that compiles while the game runs (start-up rebuild then disappears); needs a
  hot-swap of the loaded library and its own cancellation — not worth it before a game shows many fallbacks.

## D108 — 2026-12-24 — Disc boots get argv[0]; ROM LOADFILE version "3000"; mode-0 disc opens; IOP trace
- **Found on an owner-dumped commercial disc** (never named in the repo), each a generic PS2 rule:
  - The boot ROM passes a disc program its BOOT2 path as `argv[0]` (`cdrom0:\NAME;1`); programs derive their file
    device from it (that one built empty module paths with `argc = 0`). `Machine::boot_argv` is written by the
    `SetupThread` HLE into the crt0 argument block (`argc` +0, `argv[16]` +4, 256-byte payload +0x44); the CLI sets
    it from SYSTEM.CNF whenever a disc image is attached (`disc::boot_argv0`).
  - Sony's EE loadfile client compares LOADFILE's GET_VERSION word with its own and refuses module loads
    otherwise. The ROM LOADFILE answers "3000" (ps2sdk's IOP LOADFILE says "3100"; homebrew never asks); after a
    reset that boots an `IOPRPnn…` image the answer is "nn00".
  - The read-only `cdrom0:` device ignores the access bits: mode-0 opens read.
- **Debug aid:** `PCPORT_TRACE_IOP=1` logs every SIF command, SIF DMA (data as escaped ASCII), LOADFILE path
  request and FILEIO open on stderr.
- **Result there:** 8 IRX modules load from the disc and run on the IOP CPU (D104), no unanswered RPC, first GS
  primitives. Next missing: sio2man/libsd/timrman/secrman imports, syscalls 74/75/107, `thbase#43`.

## D109 — 2026-12-24 — IOP: timrman hard timers, GetSystemTimeLow, first libsd
- **timrman** (export numbers/id layout from ps2sdk, facts only): Alloc/Free/SetTimerHandler/SetupHardTimer/
  Start/StopHardTimer/GetTimerCounter; a running timer queues its time-up handler as an IOP interrupt every
  `compare` ticks (system clock / prescale, pixel, H-line), at most 8 catch-up interrupts per scheduler step.
  UNVERIFIED: the handler's return value (next compare, 0 = stop) is ignored.
- **thbase#43 GetSystemTimeLow** = low word of the IOP clock (sound/stream modules polled it 112× and saw 0).
- **libsd first step:** VoiceTrans completes at once and calls the channel's transfer interrupt handler,
  VoiceTransStatus = done, settings accepted, reads 0. The data is not copied into SPU2 RAM yet (no sound).
- **Effect on the D108 disc:** 345 k GS primitives by VSync 4000 (was 2); still on its legal screen.

## D113 — 2026-12-24 — IOP `sceSifGetOtherData` (IOP reads EE memory)
- The IOP CPU cannot see EE RAM, so `sifcmd#23` queues an `EeRead` and blocks the thread (`Wait::EeRead`);
  `hle::drain_iop_output` (runs after SIF commands and every VSync, with EE RAM at hand) copies the bytes into IOP
  RAM and wakes the thread. Latency: until the next service point (UNVERIFIED against real SIF DMA timing).

## D115 — 2026-12-24 — Get/SetOsdConfigParam (74/75) and sceSifStopDma (107)
- `GetOsdConfigParam` writes the stored settings word, default `DEFAULT_OSD_CONFIG` = English, 4:3, RGB, OSD
  version 2, GMT (ps2sdk `osd_config.h` layout, facts only); before, programs read whatever was in their buffer
  (0 = Japanese). `SetOsdConfigParam` stores it; `sceSifStopDma` returns 0 (SIF DMA always completes at once).
- **Effect:** TyraCraft now takes another path through its menus: with the same pad script its world seed is
  2123327254 (was 2024900272) — reference frames at VSync 2800 changed; the world still loads.

## D116 — 2026-12-24 — Native code for disc images
- Native code is built from an ELF file, so a disc boot (`run <disc.iso> --native`, or a package made from a disc
  image) writes the boot ELF to `<native dir>/<disc stem>.boot.elf` (rewritten only when it changed) and builds
  and caches the library from that copy. The package builder does the same at build time, so its launcher finds
  the library. The GUI's native checkbox now applies to disc images too. Learned entries live next to the copy.

## D114 — 2026-12-24 — SIO2 HLE for a program's own pad and memory-card drivers
- `sio2man` and `secrman` stay HLE modules; their exports run in Rust (`runtime-ps2/src/sio2.rs`): transfers
  complete synchronously, each sub-transfer goes to the device its first byte selects (0x01 pad, 0x81 card;
  anything else answers 0xFF with the missing-device status). Port 0 = DualShock 2 fed by the host pad input or
  `--pad-script`; port 1 = a neutral pad. Each card slot holds an 8 MiB card in the raw 528-byte-page `.ps2`
  format at `<save dir>/mcdN.ps2`: blank until the first write, then written through; a wrong-sized file or a
  symlink is never touched (card absent). The transfer lock is a real IOP semaphore (as in ps2sdk).
- MagicGate is not emulated: SecrAuthCard returns success, handler registrations are recorded, the card answers
  the F0/F3/F7/BF steps. SIO2 interrupts and multitap callbacks are recorded, never run.
- Reply bytes adapted from PCSX2 (GPL-3.0-or-later, CREDITS.md); export numbers and layouts are ps2sdk facts.
  Report: `sio2.transfers`, `sio2.memcard_writes`. Rejected: real SIO2MAN on SIO2 registers (needs a dmacman/
  intrman IRQ model); an RPC-level mcserv HLE (the program brings its own drivers).

## D117 — 2026-12-24 — sifman `sceSifSetDmaIntr`
- `sifman#32 (dmat, count, callback, userdata)`: the same instant IOP→EE copy as `sceSifSetDma`, then the
  completion callback is queued as an IOP interrupt with `userdata`.

## D111 — 2026-12-24 — Native EE: cheaper lifted code per instruction
- Measured (TyraCraft, 3000 VSyncs): native_code 11.7 ms/VSync for ~2.9 M instructions; exits were not the cost
  (learning cut them 6.6 M → 38 K with no speed-up). Causes: guest registers lived in `pcp_ctx` and every RAM
  byte store (a `uint8_t` store may alias anything) forced gcc to keep them in memory; RAM accesses were byte
  loops; every instruction of a function with `jr` was a dispatch target; a 43k-entry binary search per
  call/return; ~650 ordinary functions compiled at -O0 next to two huge ones.
- Decisions: registers a function uses are C locals, written back in one epilogue (`clk_limit` stays in ctx:
  device callbacks lower it); one-access RAM helpers on little-endian hosts when the access does not wrap (the
  byte loop stays the reference); a 4096-slot lookup cache before the search; parts end before 4 MiB of C;
  dynamic jumps dispatch to block starts only, other in-function targets exit with the exact oracle state
  (difftests finish such runs in the oracle: `resume_inside`). `--profile` counts native device accesses.
- Result: native_code ≈ 5.5–6 ms/VSync, identical run counts, frame at 2800 and diverge (9462 checks, none).
- Rejected: a fast + slow copy of every function (2× C over the 1 GiB budget); `restrict` on ctx (does not stop
  char aliasing through `ctx->mem`). Next: -O2/clang, direct calls between lifted functions, tail-call starts.

## D118 — 2026-12-24 — IOP debugging aids
- Run report: `iop_threads` (id, entry, priority, state incl. what it waits for, saved pc) at the end of the run.
- `PCPORT_TRACE_IOP=1` additionally logs timrman calls and the first 3000 IOP library calls (library#number,
  thread id, interrupt context, a0/a1).

## D110 — 2026-12-24 — The GS on its own thread, pipelined with EE/VU (bit-identical)
- `gpu-ps2::pipe::GsPipe`: the `Gs` behind `Arc<Mutex>` + optional worker thread; GIF data in 4096-qword batches
  over a `sync_channel(64)` (back-pressure); commands run strictly in order, so the `Gs` passes through exactly the
  single-threaded states. Guest-visible answers of GIF data (SIGNAL/FINISH → CSR/INTC, SIGLBLID) come from
  `gpu-ps2::front::GifFront` on the EE side (same GIFtag walk), so the EE never waits for drawing; local→host is
  only counted (no GS data reaches EE RAM).
- Sync points (`GsPipe::lock` drains): `frame()`, reports, scale/filter/profile/reference switches, Vulkan attach.
  `request()` runs a closure at the queue position without waiting (`Session::request_frame`); the window shows
  each frame one chunk later. Vulkan: `GsFlush` is `Send` and queued at chunk ends; `HwGs` (not `Send`) lives in a
  CLI thread-local on the GS thread (compile-checked only; CI lavapipe is the first real test).
- On by default in run/probe/MCP; `PCPORT_GS_THREAD=0` = off; profile rows `gs_thr_*` = parallel worker time.
- TyraCraft: frames and report identical threaded vs not; ≈101 → ≈79 ms/VSync with the software renderer, whose
  rasterizer is now the critical path; Vulkan estimate ≈ max(CPU 23, GPU 35) ms instead of their sum.

## D112 — 2026-12-24 — VU block engine: straight-line runs with timing resolved per entry state
- `Vu::run` executes blocks (up to a branch + delay slot, the pair after an E bit, a stopping pair, 96 pairs) cached
  per start pc; raw words are checked once per run. A block's D95 stalls depend only on its entry state (ready
  cycles of vf lanes read by its first three pairs, a pending FDIV); per key the timing is simulated once and
  compiled into fn-pointer steps (decode-cache handlers, clock steps before DIV/CLIP/clip-flag pairs, land-Q steps,
  final clock and vf ready cycles). `step()` and the oracle are unchanged.
- Result: TyraCraft `vif_vu1` 10.2–10.6 → 6.5–6.8 ms/VSync (loaded machine, ≈1.55×), frame and report identical.
  3× needs blocks compiled to C (vf lanes in locals, dead flags/lanes removed by the compiler). Rejected:
  dest-mask specialised handlers (~20 % slower), forced inlining of soft-float (noise).

## D119 — 2026-12-24 — EE boot Status / EIE model; fromSPR destination chain; sceCdSC
- Programs and started threads begin with COP0 Status 0x70030C11 (what a loader leaves on a real PS2); EI/DI
  toggle EIE (interpreter + lifter); INTC/DMA-end handlers and SIF packets wait while IE/EIE is off or EXL/ERL is
  set and run once per pending cause at EI (device state keeps going; the idle loop always takes interrupts).
  Before, Status 0 made a disc's thread-start wrapper skip StartThread (stuck first screen).
- fromSPR (DMA 8) chain mode is a destination chain (tags in the scratchpad, ADDR = RAM destination).
- sceCdSC: -9 → 0x0226, -13/-12 → 1, others 0. Debug: `PCPORT_WATCH=<hex>` logs writes to one RAM word.
- Result: the owner's disc reaches its main menu and accepts the pad; after "New Game" it waits — next: wire libsd
  (SetParam/SetAddr/SetSwitch/GetAddr/GetSwitch/VoiceTrans) to `spu2.rs` so NAX/ENDX advance.

## D120 — 2026-12-24 — Band-parallel software GS rasterizer (bit-identical)
- `raster::setup` (register reads, counters, in order) is split from `raster::draw(Mem, Job, Rows)`; VRAM is
  accessed as relaxed atomics (no data race; serial speed unchanged). Inside `gif_qwords` primitives form segments
  drawn by the GS thread plus a persistent std-thread pool taking 16-row stripes from a counter (jobs sorted per
  stripe, every primitive in order); late workers do not join, so a descheduled thread cannot stall a segment.
- Exactness: each frame/Z buffer stays in a rectangle where its mapping cannot alias (words shared only inside
  aligned 8/16-row blocks → one stripe owns each word); different buffers use disjoint pages; no texture reads a
  written page (conservative page sets). A breaking primitive ends the segment or is drawn alone. CLUT snapshots
  per indexed primitive; transfers and local copies flush.
- `PCPORT_GS_THREADS` (1 = serial; default min(cores, 4)); segments under 4096 estimated pixels draw serially.
- TyraCraft 2800 VSyncs: `gs_thr_draw` 157 → 52 s (4 threads), frame identical; whole run ≈171 → ≈70 s.
- Rejected: fixed row shares per thread (stragglers: 6 threads slower than 4); stepped Gouraud/Z division (slower).

## D123 — 2026-12-24 — Progress window while the native library builds before play
- A window run (launcher, `play`, `--window`) that has to build the native library shows a small egui window
  (progress from the build's `native:` lines: "N to compile", "compiled i/N parts", "linking"); the build runs on
  a worker thread; the window opens only on a real build, never on a cache hit. Cancel quits (compiled parts stay
  cached, D87). The main thread reloads the library from the cache afterwards (it cannot cross threads; the code
  is lifted twice, seconds). Without `gui`, without a display, or headless: unchanged; a first stderr line always
  says a build after an update takes a few minutes. Untested here (no display); macOS second event loop unchecked.

## D121 — 2026-12-24 — Native EE: the next ~2× (TyraCraft native_code −46 % A/B)
- A SIGPROF sampler showed `pcp_f_mulbf` (FPU MUL Booth loop, 13 unpredictable branches) at 33 % of native time.
  Only Booth column 0 is dropped, so booth(x, y) = x·y − (y1 ? 2 − (y0&x0) : (y0&x0)); `pcp_f_top` uses clz.
- Direct exits: an exit to a constant lifted entry with ds = 0 tail-calls it while clk < clk_limit, at most 64 per
  dispatch; `-foptimize-sibling-calls` makes gcc -O1 jump; functions over 1 MB never chain (−7 %). Aligned RAM
  accesses skip the end check; `PCP_IS_DEV` rules out main RAM with one compare (−6 %).
- D97 rule (a) also accepts function starts after `j`/`jr` + slot (not `b`): need-interpreter 40238 → 29240.
- Rejected: -O2 (gcc 12: no gain, ~1.8× build time), another sign-extension form (gcc already emits movslq), a
  scratchpad pointer (device accesses ≈ 0.1 ms/VSync). Identical run counts, frame at 2800, diverge none.

## D122 — 2026-12-24 — IOP: libsd drives the SPU2 model
- `runtime-ps2/src/libsd.rs` (state in `HleIop::sd`) on the same SPU2 as audsrv: voice params, KON/KOFF, ENDX
  (from the model, cleared on write), SSA/LSAX/NAX, core attributes; sceSdInit sets the state ps2sdk's open libsd
  sets up; VoiceTrans copies IOP↔SPU2 RAM at once (DMA 64-byte blocks → handler/callback; I/O halfwords);
  BlockTrans AutoDMA (per 256 frames 512 B L + 512 B R) feeds the core input queue each VSync, mixed via MMIX
  bits 7/6, handler per finished half; status (half<<24)|address. Reverb accepted, ignored; READ not modelled.
- Loop address: LSAX before KON kept (START may replace it), after KON wins (UNVERIFIED, after psx-spx).
- Result on the owner's disc: no sound-library errors, no repeated disc reads, real audio in the WAV; it still
  stalls after "New Game" with all IOP threads idle and EE threads waiting on semaphores → next: EE side.

## D125 — 2026-12-25 — IPU (MPEG-2 macroblock decoder) with DMA channels 3/4 (SCHEDULE 27–28)
- `runtime-ps2/src/ipu/` + `devices/ipu_bus.rs`: registers 0x1000_2000..0x40, FIFO windows 0x1000_7000/7010, all
  10 commands (BCLR, IDEC, BDEC, VDEC, FDEC, SETIQ, SETVQ, CSC, PACK, SETTH). Commands run synchronously in atomic
  units (one macroblock / one address increment) with bitstream rollback when input runs out; toIPU (normal +
  source chain) keeps the 8-qword FIFO full; fromIPU (normal) drains; output back-pressure ≤ 8 qwords; command end
  raises INTC 8, DMA ends set D_STAT. Adapted from PCSX2 (GPL-3.0+ / GPL-2.0+ files, master a06903e8; no GPL-2.0-only
  file): VLC tables, libmpeg2 integer IDCT, fixed-point CSC, dither, VQ, register/bit-buffer model.
- Inverse quantisation follows ISO/IEC 13818-2 7.4 where PCSX2 differs (truncation, natural-position matrix,
  mismatch control): UNVERIFIED, as are IDCT bit-exactness and the IDEC QSC mapping. No decode timing.
- Verified against our own test encoder and an independent oracle (code tables from the standard, float IDCT):
  exact for DC-only, ±1 otherwise; IEEE-1180 limits; a guest ELF (interrupt, DMA in, pixels out) in interpreter
  and native code. Rejected: unbounded FIFO slurping (breaks suspend/rewind of toIPU), a per-bit state machine.

## D124 / D126 — 2026-12-26 — Semaphore trace; DMAC handler argument; native loop under DI
- D124: `PCPORT_TRACE_SEMA=1` logs EE semaphore calls (thread, pc, ra) to stderr.
- D126: syscall 0x12 used as `AddDmacHandler2` passes an argument in a3; DMAC (and SIF0) handlers now run as
  `(channel, arg, 0)` like INTC handlers (before: 0, so a handler counting DMA ends through its argument wrote to
  address 0 and the main loop waited forever). `native_loop` keeps running guest code when a pending DMA end cannot
  be delivered because interrupts are disabled (before: it retried the service forever and never reached the EI).
- Result on the owner's disc (with the D125 IPU): past "New Game" — an IPU movie, then a fully rendered 3D
  in-engine scene by VSync 3500. Controllable gameplay not yet checked.
