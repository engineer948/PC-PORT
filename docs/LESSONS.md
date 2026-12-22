# LESSONS

Add entries immediately when you hit them. Keep ≤ 300 lines; compress/delete obsolete entries.

## Gotchas
- **ps2autotests need gcc 3.2.3 (`ps2dev/ps2dev:v1.1`), not the current toolchain** (D93): gcc 15 keeps `u128` in
  two GPRs, so 128-bit results are garbage; v1.1 newlib reads `_impure_ptr` via gp, and a thread created with
  `gp_reg = 0` makes `printf` print nothing (no error). Docker Hub works from the session, ghcr.io/apk mirrors do not.
- **Real-PS2 FPU facts that contradict "everything truncates"** (D93): DIV/SQRT round to nearest; MUL(1.0, x) with
  x mantissa all ones gives x − 1 ulp only when 1.0 is fs (Booth-style, open); a 25+-exponent-smaller addend vanishes.
- **C integer promotion:** `uint16_t * uint16_t` promotes to signed `int` and can overflow (UB). Generated C does all arithmetic on `uint64_t` and truncates afterwards. Signed compares use the sign-bit-flip trick, sign extension uses `(x ^ s) - s` — no signed types anywhere in generated code.
- **rmcp 3.x API:** server info type is `ServerInfo` (= `InitializeResult`) built with `ServerInfo::new(caps).with_server_info(..).with_instructions(..)`; content type is `ContentBlock::text`; tool macros `#[tool_router]`/`#[tool]`/`#[tool_handler]`; transport `rmcp::transport::stdio()`.
- **Random states must be valid:** register values must fit their type (an `i1` register holding 15 broke the IR evaluator). `difftest::random_state` debug-asserts this.
- **Mutation-test your tests:** a differential test that never fails proves nothing. `broken_lifter_is_detected` (toy) and a manual runtime-header mutation confirmed the harness catches bugs. Edge values (0) can mask bugs in some cases — assert "many" mismatches, not "all".
- **scan-injection false positives (known, benign):** our own README/CLAUDE.md (MCP setup text, `.mcp.json`, "Claude"), rustdoc `display:none` style blocks in crate READMEs, `curl | sh` installer lines. Medium = review, High = read carefully; never auto-act either way.
- **regex perf (scan crate):** Unicode `\b` can make the lazy DFA bail on non-ASCII → use `(?-u:\b)`; case-insensitive alternations of long literals are ~50x slower → wrap them in `(?-i:...)`; per-match column computation must be cached per line (O(n²) otherwise).
- **Hidden-char traps** (D58): decoded `'\u{FEFF}'` yields a real hidden char; write `\u{200B}`, never the raw char.
- **Hostile-binary DoS is the main MCP risk**, not injection: every per-call loop/allocation must be bounded by input-independent limits (see DECISIONS D12). Allocation failure aborts the whole process — `spawn_blocking` cannot contain it.
- **Child processes need timeouts:** `Command::output()` waits forever; use `difftest::cc::output_with_timeout` (captures to temp files, kills on timeout). Killing the clang driver may leave `cc1` running (unverified).
- **Cloud session proxy:** pushing tags (`git push origin vX`) and GitHub API writes (`git/refs`, releases) are refused; only branch pushes work. A maintainer creates tags/releases in the GitHub UI; `release.yml` also runs on `release: published`.
- **Run `cargo fmt --all` after every scripted edit**; `rustup update stable` THEN `cargo +stable clippy --workspace
  --all-targets -- -D warnings` (an old local stable missed `chunks_exact` → `as_chunks`, PR #73). Merge only on exit 0.
- **`arch-mips::fuzz` only branches forward** (2026-12-14, D83): random programs never loop, so back edges were only
  covered by hand-written tests. Loop-specific code (clock checks) needs its own generator (`tests/clock.rs`).
- **A test that compares whole register files breaks when the register file grows:** new pseudo-registers (`clk`)
  must be added to the "only pc/npc differ" exemption lists in `tests/mmi.rs` / `tests/semantics.rs`.
- **MIPS fuzz programs must not end with `jr ra`:** after a not-taken `bltzal`/`bgezal`, `ra` points back into the program → infinite loop → all cases skipped. Generators end with `jr t9`/`jr t1`.
- **IR total semantics pay off:** `udiv/urem` already match R5900 DIVU-by-zero and `sdiv/srem` match MIN/-1; only the DIV-by-zero quotient needs a `select`.
- **ps2sdk is AFL-2.0 (GPL-incompatible):** use it only as a CI toolchain to build test binaries; never copy its code. RPCS3 = GPL-2.0-only, rev.ng = GPL-2.0 → never copy.
- **MIPS interpreter fetches from `CodeImage`, not guest RAM:** overlays/self-modifying code need fetch-from-RAM.
- **`arch-mips` discovery does not use `jal` targets as entries** (ARCH_MIPS §5 says it does): only ELF entry + symbols.
  The native build adds them as resume points (`runtime-ps2/src/native.rs`); stripped ELFs depend on that.
- **Native ports need resume points:** a function-entry-only dispatcher cannot resume after a `SYSCALL` or at a call's
  return site unless those addresses are entries. Mutation-tested in `runtime-ps2/tests/native.rs`.
- **Build `pcport_rt` once per test binary (`OnceLock`)**: parallel `cargo build`s raced on macOS CI.
- **`cargo test` does not produce `staticlib` artifacts.** Tests that link `pcport_rt` run `$CARGO build -p
  pc-port-port-rt` themselves (same profile); this does not deadlock because cargo releases its lock before running tests.
  Take the artifact path from `--message-format=json` (`compiler-artifact.filenames`): newer cargo puts test binaries
  under `target/<profile>/build/...`, so paths derived from `current_exe()` broke in CI (local cargo was older).
- **Code reachable only through computed jumps is never discovered**, so calls inside it add no entries/resume points;
  it runs interpreted (logged as fallback pcs). Plan: feed the fallback log back into discovery (NEXT).
- **A fallback test must prove control returns to native code**: with `is_entry` stubbed to 0 everything still
  produces the right output; only counting separate fallbacks caught it.
- **Differential tests cannot catch a shared misreading of the spec** (interpreter and lifter written from the same
  formulas). For new instructions also add an independent semantics test, e.g. a known idiom (`lwl 3(a)/lwr 0(a)` =
  unaligned load) checked against plain byte arithmetic (`arch-mips/tests/semantics.rs`).
- The decode slot scan randomizes rs/rd/sa, so encodings with a fixed rs *and* fixed low bits (EI/DI, MFC0/MTC0)
  must be added to its exact-word list in `tests/decode.rs`.
- The every-opcode difftest builds ONE instance per kind, so register 0 (r0, vf0) is almost never an operand: a lifter
  reading vf0's storage instead of the constant passed. Hard-wired registers have their own difftest
  (`hard_wired_registers_all_layers`) — extend it for every new hard-wired/special register.
- Instruction counts are hard-coded in fuzz.rs (×2), decode.rs and difftest.rs; reserved-word examples in decode.rs and
  semantics.rs (`reserved_traps_ri`) must be moved when an opcode gets implemented; a new COP2 `Op` also needs an arm
  in `arch-vu/tests/decode.rs` (exhaustive EE↔VU cross-check).
- **CI waiting:** only `scripts/ci-wait.sh` (required checks; hand loops waited 10–20 min on a hung Flatpak job or
  runner-less cancels). Exit 4 = "merge" only when the diff is docs-only (a late run once caught a macOS failure).
- **Tests must not depend on host files:** a symlink test pointing at `/etc/hostname` passed on Linux, but macOS has
  no such file (dangling link → ENOENT instead of EACCES). Create every fixture the test needs.
- **Check a project's whole toolchain, not only its license:** Tyra (PS2 engine) builds with a prebuilt `vcl` binary
  downloaded by its Dockerfile — a closed tool hidden in an open project (CLAUDE.md rules 4, 8). Stage-1 review jobs
  (print license + build files, run nothing) catch this before anything is built.
- **SIF RPC send data arrives before its packet:** ps2sdk's `_SifSendCmd` puts the data transfer (src → `cd->buf`)
  first and the command packet second in ONE `sceSifSetDma`. An HLE server can therefore read its arguments when
  the packet is decoded; process transfers in array order. Reply data must be in EE RAM before RPC_END runs the
  handler (D41).
- **Finding an RPC server id:** grep the IOP side of ps2sdk for `sceSifRegisterRpc(..., 0x8000xxxx` (e.g. 0x80000593 =
  cdvdfsv sCmd) and the EE client for the function enum. Clone with `--filter=blob:none --sparse`, then
  `git sparse-checkout disable` to grep everything (a few MB). Scan each file read with `scan-injection`.
- **FILEIO read is two-part on real hardware:** the IOP DMAs the 16-byte-aligned middle and passes unaligned head/tail
  bytes in `_fio_read_data` for the EE handler to memcpy. With instant HLE DMA write everything directly and zero
  size1/size2 — otherwise the handler copies stale bytes over good data.
- **Equivalent mutants exist** (thread scheduler tie-break, swapped C.EQ operands, clamp Sgt→Sge): when a mutation
  survives, first check whether it can change behaviour at all before adding tests.
- **A "spin" can be a delay loop:** TyraCraft's stop at 0x00210c94 for two runs was `lui v0,0x100; nop×4; addiu;
  bne` inside a 5× outer loop (~500M instructions). Disassemble the loop and compute its trip count before
  treating a step-limit stop as a hang; measure the north star with 1.5G steps.
- **Parallel Sonnet agents** (D49, D79): disjoint files, worktrees from an explicit pushed commit (stub modules +
  `mod` lines in the base so both compile), ~5–9 min each. Watch: lints in the base, `cargo fmt --all` outside scope,
  heredocs refused in their shells.
- **OOM with full parallelism (2026-12-05):** two worktree agents + the orchestrator each running `cargo test
  --workspace` got processes OOM-killed. Use `cargo test -j2 --workspace -- --test-threads=2` while agents build.
- **Float rounding tests need a case where IEEE nearest-even and truncation differ**, e.g. 1.5 × (1 + 2^-23) →
  0x3FC00001 (truncated) vs 0x3FC00002 (IEEE); (1 + ε)² does not separate them.
- **Permutation tables are guarded only by tests that use them:** swapping `OUTER_FS`/`OUTER_FT` entries in `ps2vu`
  is caught only by the cross-product tests (VOPMULA/VOPMSUB). Keep a known-value test for every lane permutation.
- **A new opcode space breaks "reserved word" fixtures:** the fuzz generator drew reserved words from COP2, which
  became decodable with VU0 macro ops → moved to opcode 0x13 (COP3, absent on the EE). Also move decode.rs
  `reserved_words` examples when implementing an encoding space.
- **PS2 float max is 0x7FFFFFFF, not 0x7F7FFFFF** (D49: exponent 255 is an ordinary exponent). 0x7F7FFFFF × 2 does
  NOT overflow; use 0x7FFFFFFF inputs to provoke O flags/saturation. (Own test expectation was wrong, 2026-12-06.)
- **`vi(0)` aliases `VU0_Q`** (`vi(i) = RegId(204 + i)`, and vi0 has no storage): every vi read/write must special-case
  vi0 first, or a read leaks Q / a write clobbers it. Guarded by semantics + `vi0_is_hard_wired_all_layers`.
- **`every_opcode_all_layers` holds all cases in memory:** at 271 kinds one run grew to ~9 GB and was SIGKILLed with no
  output → it runs in chunks of 70 kinds. A silent SIGKILL in tests = memory, check `dmesg`/chunk sizes first.
- Worktree-isolated subagent shells refuse compound commands that mention git: brief them to use single git commands.
  Mutations that remove a loop exit make tests hang, not fail: run them under `timeout`, commit before mutating
  (a `git checkout <file>` restore is blocked/destructive), restore in a separate command (D84 agent reports).
- **Tables encoded and decoded by the same code hide table bugs** (2026-12-08): swapping two opcodes in `arch-vu`'s
  `arith_code` passed every round-trip and known-value test built with `encode_upper`; only the cross-check against
  the independent EE decoder and raw hand-written words caught it. Keep raw-word tests for every new encoding table.
- Mutation runs need `cargo test --no-fail-fast`: cargo stops after the first failing test binary, hiding which other
  tests would have caught the mutant.
- **A "deadlock" can be a timer sleep** (2026-12-10): TyraCraft's WaitSema stop at 0x002a49e8 (open for 6 days) was
  an alarm-based sleep: create sema → arm a timer alarm whose callback runs `iSignalSema` → WaitSema. Find the
  sema's creator (`--trace-pc` the WaitSema wrapper, disassemble the caller) and look for MMIO stores near it
  (0x1000_0000..0x1000_1830 = timers) before assuming a missing signal path (D64).
- **Ghidra upstream has no R5900/EE language**; the EE spec is the ghidra-emotionengine extension. Use it for
  encodings and operand order only: its saturation macros and MADD semantics are wrong (D65).
- Timer model edge (Sonnet report): with COMP = 0 the 0xFFFF → 0 wrap is also a compare match (EQUF + OVFF).
  `Timers` clamps time to never go backwards. The `threads.rs` test `Asm` helper puts WORKER at CODE + 0x400, which
  main overflows at ~40 syscall sequences — use CODE + 0x1000 in bigger guest programs.
- **Mutating a clamp's compare (Sgt → Sge) is an equivalent mutant** (at the bound both give the bound): mutate
  clamps by removing them or changing the bound. MMI encodings are shared by oracle, lifter and fuzz (`mmi::encoding`),
  so only the raw-word table in `tests/mmi.rs` catches a swapped encoding — keep it pinned (Sonnet report, D65).
- **Parallel agent builds + a release run can OOM the sandbox** (2026-12-10): two worktree `cargo test` runs plus a
  3G-step TyraCraft run got killed. Run the north-star measurement when agents are idle, and the big fuzz (difftest
  `every_opcode_all_layers`) tops out near 600 cases per kind in memory here (Sonnet report).
- **Trace an HLE server's requests before guessing** (D67): a temporary `eprintln!` of the request words showed
  TyraCraft's exact libpad sequence (OPEN, INFO_MODE table -1/0/1, then CUREXID) in one run; remove it before commit.
- PMFHL/PMULTH "LO.w1" means pipe-local word 1 (LO bits 63..32), not 128-bit word 1 — say so in briefs (D66). `Cpu::set_hilo` (arch-mips tests) covers HI/LO only.
- **Branch chains through delay slots** (D94): the fuzzer already generates adjacent branches; once the trap was gone
  it found `bgezal` (links even when not taken) + `jalr ra` into the function + `jr` in its slot in seconds. Lifter
  `goto(n + 4)` after an outer target needs that address as a block leader ("not a block leader" lift error).
- **Python first for hardware-data hypotheses** (D94): a 40-line script scanning all `.expected` lines of an op
  (Booth drop column 0..24, RSQRT rounding combos) settles in a minute what Rust round trips take an hour for.
- **Split a hardware op into separately rounded steps** (D95): RSQRT fit no `a / sqrt(b)` rounding pair nor any single
  rounding, but `a × RN(1/RN(√b))` truncated fits all — scan step decompositions, not just rounding modes.
- **Per-chunk runtime counting vs lifted code** (D95 agent): a counter the runtime advances once per native chunk
  reads 0 if enable/loop/disable sit in one chunk — keep the control/read instructions out of lifted code. A branch
  condition reading memory must read in the same order in oracle and lifter (diverge compares device access order).
- **Old semantics tests are hypotheses** (D95): two `arch-vu` micro tests encoded "Q visible on the next pair",
  contradicted by real data. `run.sh` overwrites `<dir>/results` — copy a baseline before re-running.
- **"Moves by itself" = check the input the game believes in** (D96): trace the game's own call (fly up) and its flag
  before suspecting FPU/physics; HLE replies that are shorter than the client's struct leave stale bytes behind.
- **Skip long approaches** (D96): fork the paused process at a VSync and trace in the children (throw-away patch in a
  copy): each experiment then takes seconds instead of 6+ minutes.
- **Some `.expected` lines print code addresses** (`jalr: non-ra`): our gcc 3.2.3 build has another layout →
  `norm.py ADDRESS_LINES` (also in the cargo harness); check such a value by hand with `pc-port disasm`.
- **PCSX2 master's FPU MUL/RSQRT are plain host float ops** (2026-12-21, `pcsx2/FPU.cpp`): no help for last-bit
  quirks; sparse clone `--filter=blob:none --sparse` + `sparse-checkout set --no-cone /path` fetches one file.
- **The EE scratchpad is not guest RAM** (D94): syscalls writing user pointers special-case 0x7000_0000.. (`devices.scratchpad`).
- **`scan-injection` reads UTF-16 as bytes** (2026-12-22): TyraCraft `CHANGELOG.md` (BOM FF FE) → many false `unicode.control`
  highs; `iconv -f UTF-16 -t UTF-8` first. Podman container w/o root may lack cargo/7z (rustup; scratch `sevenz-rust`).

## Don't do this
- Don't put binary-derived text (symbols, strings) into generated C/IR, not even comments (`*/` breakout, prompt injection).
- Don't let generated C rely on implementation-defined behaviour (signed right shift, signed overflow, out-of-range signed conversion).
- Don't mark a function verified without the compiled-C layer. Don't copy GPL-2.0-only code (RPCS3).

## Unverified assumptions (test before relying on them)
- **R5900 (from the oracle subagent, 2026-12-01):** (MADD/MADDU funct 0x00/0x01 confirmed by the Ghidra EE spec, D65) SYNC.P stype 0x10;
  DIV/DIVU divide-by-zero results (lo = ±1/-1, hi = rs32); DADDI/DADD/DSUB/LWU/REGIMM traps as in MIPS III; trap instructions compare 64-bit;
  must-be-zero fields ignored (lenient decode); LWR with a partial word keeps rt[63:32] (PCSX2-observed); EE kernel `Exit` = syscall 4 (runtime-ps2 HLE, from memory of the public ps2sdk list). Verify with a hardware test homebrew before relying on them.
- **EE threads (D43):** main thread priority 0 (inferred from ps2sdk `InitThread`, which starts a priority-0 thread and
  then lowers main to 1); whether a running thread that lowers itself to an *equal* priority yields; PollSema/
  failed calls return -1 (real kernel error codes not checked); initial thread `sp` = stack top & ~15 (the real
  kernel may reserve a context area). Verify with a hardware test homebrew.
- **Interrupts (D44):** VSync = 4.92M instructions assumes 1 instruction per cycle (real EE IPC is lower, so guest
  frames are "faster" than hardware); `_EnableIntc` return value (1 = changed)
  and GS IMR reset value 0x7F00 from memory. Verify with a hardware test homebrew.
- **GS textures (D45):** texel = floor(u) without a −0.5 offset, TFX formulas (`>> 7`), HIGHLIGHT alpha, blend
  rounding (arithmetic shift of negative products) are from memory; compare with a hardware capture or a second
  implementation before tuning the Vulkan layer against the software renderer. Also the PSMZ32 block table (D46).
- **GS layouts + CLUT (D47):** 16-bit/8-bit/4-bit block tables, the computed T8/T4 column swizzle, CSM1 T8 index
  swizzle (bits 3/4), CSA × 16 for T4, flat 512-entry CLUT buffer, 16-bit destination alpha 0x80 for blending — all
  from memory. A wrong table shows up as scrambled textures, not crashes: verify with a hardware capture first.
- **GS filtering + events (D48):** bilinear texel-centre offset and 1/16 weights, LOD from q for FST = 1 (q = 1),
  GS IMR SIGMSK/FINISHMSK bit numbers, raw copies between formats of different size — from memory, verify with a
  hardware capture.
- **Hand-computed test expectations are the weakest link:** 4 "failing" tests in one session were wrong expectations
  ("0.75 ulp" was 1.5 ulp) while a property test vs f64 caught the real bugs. Prefer property tests against an
  independent computation; redo the arithmetic before touching code.
- **TyraCraft prints a log** through FILEIO write on fd 1 (D50): `pc-port run <elf>` shows "LOG: IRX: …", "Path3
  initialized". Read it first when a run stops — it says what the game was doing.
- **Chain the gates with `&&` before `git push`** (`;` pushed a commit that failed clippy, 2026-12-08).
- **Branch/delay-slot mutants are caught only by programs that branch over code with side effects**: both "no delay
  slot" and "link = pc + 8" were caught by `arch-vu/tests/branch.rs`, but only because each skipped pair increments a
  distinct vi. Keep one "never runs" pair with a side effect after every branch in such tests.
- VU special2 lower words: DIV words `dest = fsf | ftf << 2`, R/EFU words `dest = fsf`; a decoder-table mutation was
  caught only by raw-word decode tests, not helper-built semantics tests — keep both kinds for every new op group.
- VIF1 TOP is set only through OFFSET (TOPS = BASE) and MSCAL; a packet with BASE but no OFFSET gives TOP = 0 on the
  first MSCAL (D62 model; Sonnet report). A 1M-pair VU1 budget takes ~4 s in debug: tests set `Vif1::vu_budget`.
- **New hardware behaviour breaks old fixtures silently-on-purpose** (D63): three VIF1 tests encoded "i-bit ignored"
  and "UNPACK stops"; NOP *lower* words (0x8000_033C) read as VIFcodes carry the i-bit. When a model gains a
  feature, grep the tests for fixtures that relied on its absence (here: set ERR.MII to keep the old meaning).
- **Count i-bit stalls by qword, not by command:** a stall in the last qword of a DMA ends the transfer with the
  remaining words held in the VIF, so the DMA finishes one STC earlier than "number of i-bit codes" suggests (my
  own first expectation was wrong twice: 9, then 7 → 6 during the DMA + 1 after).
- **A subagent's "nothing outside my crate failed" is a claim** (2026-12-08): the XGKICK agent ran the workspace on
  its own base commit, which predated the orchestrator's VIF1 changes; after the cherry-pick a runtime-ps2 test that
  used XGKICK as its "unimplemented" fixture failed. Re-run the workspace after every cherry-pick. When an op gets
  implemented, grep all tests for its raw words (e.g. `special2(0x6C` / `0x0EFC`) — ESIN 0x7C is the new fixture.
- **VIF1/UNPACK (D63) from memory, UNVERIFIED:** INTC cause 5 for VIF1, FIFO at 0x1000_5000, STAT bit numbers (MRK 6,
  VIS 10, INT 11, ER1 13), V2 → xyxy / V3 w = 0, fill writes = ROW, mode not applied to fill writes, GIF_MODE M3R.
- **Vulkan in the session (2026-12-11):** `apt-get update && apt-get install -y mesa-vulkan-drivers vulkan-tools
  vulkan-validationlayers` gives lavapipe + the Khronos validation layer. Check new Vulkan code with
  `VK_INSTANCE_LAYERS=VK_LAYER_KHRONOS_validation cargo test -p pc-port-gpu-vk -- --nocapture | grep VUID` (prints to
  stdout without a debug messenger; `VK_LOADER_DEBUG=layer` confirms the layer loaded).
- **1:1 image tests hide filter and clear bugs** (Sonnet report, D68): NEAREST → LINEAR and a wrong clear alpha pass
  every identity test (texel centres, nothing uncovered); only scaled and letterboxed targets catch them. Use
  neighbour-distinct pixel patterns. Keep `entry` (the loaded Vulkan library) alive until `destroy_instance`.
- **winit panics instead of erroring when `libxkbcommon-x11` is missing** (X11, found with Xvfb 2026-12-11):
  `window.rs::new_event_loop` catches it. Smoke-test the window path with `apt-get install -y xvfb
  libxkbcommon-x11-0`, `Xvfb :99 &`, `DISPLAY=:99 timeout 15 pc-port run t.elf --window` (exit 124 = window still
  open after the run ended = good). Session tests (Sonnet): Timer1 without ZRET is periodic (16-bit wrap).
- **Windows CI runners have a Vulkan loader but no driver**: `vkCreateInstance` → `ERROR_INCOMPATIBLE_DRIVER`, which
  must count as "no device" (skip), not a failure. Reproduce locally with `VK_ICD_FILENAMES=/nonexistent.json`.
- **An unanswered RPC call can look like success** (D69): the reply shares the request's union, so a missing reply
  leaves the fd as the "result" (dread looped 34931 times). Check which reply field the client reads.
- **FILEIO (old) and iomanX use different stat mode bits** (`FIO_SO_*` 0x10/0x20 vs `FIO_S_*` 0x2000/0x1000); D42
  mixed them up. Read the client's conversion code (newlib glue), not only the header with the constants.
- **Never `clamp` with guest-controlled bounds** (D70): `i32::clamp(lo, hi)` panics when lo > hi; `max(lo).min(hi)`.
- **Compute rasterizer checks** (D70): samples are at pixel corners (16·px), so exact edge ties need integer vertex
  coordinates; changing `<` to `<=` for horizontal bottom edges in the top-left rule is an *equivalent* mutant
  (the bounding box already excludes that row). Mutate the edge direction instead (`>`), or bilinear weights.
- **Agent worktrees live in `.claude/worktrees/` (gitignored):** merge/cherry-pick the agent's commit by sha.
- **Windows CI:** autocrlf breaks hashes of text files (`.gitattributes` pins shaders LF, `.spv` binary); `*`, `?`,
  tab are invalid in file names (such fixtures `cfg!(unix)`); a failing test binary hides later crates' failures.
- **Check unit arithmetic in subagent briefs** (D71): the brief's "n · 1_001_000_000 / 60_000 ns" was 1000× off
  (1001/60 ms = 1_001_000_000 / 60 ns); the agent caught it only because the brief also asked for hand-checked
  values. Always give one worked known value next to a formula.
- **`cargo fmt --all` in an agent worktree reformats files outside its scope** when the base commit was not
  formatted; run `cargo fmt --all` + clippy on the base before pushing it for agents (D71: an unformatted pad.rs and a
  clippy `field_reassign_with_default` in the orchestrator's base commit were reported by both agents).
- **Host-side state must survive `HleIop::finish_reboot`** (D71 fix): games reboot the IOP while loading modules,
  and the reboot reset the whole pad HLE, so a `--pad-script` set at start never reached the game (the window's
  keyboard hid it by rewriting the input every chunk). Found by tracing the button halfword after `padRead`
  (`--trace-pc` one instruction after the load: the trace hook sees registers *before* the traced pc executes).
- **Shader record layouts: multi-word fields hide overlaps** (D72): a new `W_ALPHA = 12` collided with `W_EXTENT + 1`
  (the dispatch height); blending read the height as selectors. Comment every multi-word field with its word range.
- **GLSL hex literals without `u` are signed** (D72): `int64_t(0xFFFFFFFF)` is −1, so `clamp(z, 0, …)` saturated
  every interpolated Z to 0xFFFFFFFF. Write `0xFFFFFFFFu`. Both found in minutes by switching random-scene features
  on one at a time (`TEST`, `ABE`, prim type) — do that before reading shader code.
- **Restore mutants from a commit, not the index** (D72, again D79; `grep -c` that a sed mutant applied, D76): `git checkout -- f` after editing uncommitted
  code in `f` throws those edits away too. Commit (or stage) own edits before mutating a file.
- **Shared-code replay tests are circular** (D72): `xfer` replay == `Gs` proves recorder/replayer consistency only;
  bugs inside `xfer` need known-value tests (only those caught the DIR mutant).
- **`cargo +stable` in a fresh session can be months old** (D72: 1.97 locally vs 1.100 in CI → `needless_range_loop`
  failed only in CI). Run `rustup update stable` at session start, before the first clippy.
- **A constant HLE clock looks like a hang** (D74): TyraCraft's "Loading..." spun 11G instructions in newlib
  `mktime` because `sceCdReadClock` always returned the same date, so `time()`/`gettimeofday` never advanced. Any
  HLE value a program may poll for change (clocks, counters, status words) must change with guest time. The run
  report's `threads`/`semas` dump separates "everyone waits" (deadlock) from "main thread busy" (polling) at once.
- **Callers in a stripped ELF:** search PT_LOAD for the `jal` word `0x0c000000 | (target >> 2)` + `pc-port disasm`.
- **gilrs needs libudev headers on Linux** (libudev-sys via pkg-config): CI/release install `libudev-dev`
  (Fedora: `systemd-devel`); without the `gamepad` feature nothing changes for contributors.
- **IOP → EE callbacks are SIF RPC in reverse** (D75): ps2sdk audsrv's fill-buffer callback is the IOP *binding and
  calling an EE-side RPC server*; the EE's own sifrpc code answers. The EE replies with an RPC_END *command* only if
  the call packet's `rmode` = 1; with 0 it raw-DMAs the end packet to `pkt_addr` (invisible to the HLE).
- **audsrv's ring starts "5 feeds ahead"**: data written at write head 0 is heard only after 5 silent blocks; a test
  that sets `readpos = writepos` gets `available() == 0` (equal heads = full), not an empty ring.
- **Current stable clippy wants `as_chunks::<N>().0` over `chunks_exact(N)`** (`chunks_exact_to_as_chunks`, D75);
  cpal 0.18 made `SampleRate`/`ChannelCount` plain integers and uses `cpal::Error` everywhere (older examples break).
- **Window smoke test with keys works in the container** (D79): `apt-get install -y xvfb libxkbcommon-x11-0
  mesa-vulkan-drivers xdotool imagemagick`, `Xvfb :99 &`, start `run --window`, then `xdotool windowactivate`/
  `windowfocus` the window **before** `xdotool key --window $W F1` (without focus the keys are lost), `import -window
  root shot.png`. Clippy: `wrong_self_convention` wants `to_*(self)` on `Copy` types (Sonnet report).
- **TyraCraft assets (`.7z`):** `pip install py7zr`, `python3 -I -m py7zr x ASSETS.7z x` in `.quarantine/`, move
  `lang models sounds textures` next to `tyracraft-assets/tyracraft.elf` (D77).
- **Background runs:** use the tool's background mode, not `pgrep -f` loops (they match themselves); agents' cargo
  builds triple a long run's wall time on the 4-core container — run north-star runs before/after agents (D77).
- **A run that ends at the step limit exits with code 1**: end-to-end tests check the JSON report, not the status.
  `--frame-at` paths cannot contain `,` (item separator; `C:\x.png` works, the first `:` splits) (D77 agent).
- **A "busy, draws nothing" game can be a fixed-step loop fed by a broken clock** (D80): check every hardware clock
  the guest may read (T0..T3 COUNT, Count, CD clock) — the real kernel leaves T3 counting H-BLANKs. Find it with
  `--peek` on the accumulator + `--fpu-watch-from` (x/0 → ±max is a PS2 tell-tale). Identical frames with/without
  input meant "nothing drawn", not "input ignored" (D77): compare `gs.prims_drawn` first.
- **GPU vs CPU tolerance for chained filters (D81):** a 1-LSB difference after EASU is amplified by RCAS up to
  1/(1 + 4·lobe) ≈ 4× at sharpness 0 → bound per sharpness, not a flat ±2. Random 8-bit noise has neighbours with
  exactly equal luma, where EASU's direction analysis divides rounding noise: CPU and GPU may pick different
  directions (diffs up to ~50 in small clusters) — test noise by "few bytes over the bound", edges/gradients exactly.
- **lavapipe hides memory-type mistakes** (D82): one memory type has every flag there. On discrete GPUs a
  HOST_VISIBLE buffer is system RAM (shader atomics over PCIe, 380 ms/frame) and CPU writes into mapped BAR memory
  crashed the NVIDIA driver. Keep shader buffers DEVICE_LOCAL and unmapped; stage through host memory.
- **Replaying recorded GS ops needs the VRAM from before the ops** (D82): the record-only GS already applied the
  chunk's transfers to its own VRAM; replaying on top of that lets early draws see later uploads.
- `cargo test <filter>` filters per test binary; a full debug `cargo test --workspace` + cold `+stable clippy` takes
  ~50 min in the container — iterate with `--bin pc-port -- settings::` / `--test <name>`.
- **Diverge (D85):** a survivor mutant (comparing `clk_limit` too) passed the fake-native tests because only a
  device write that makes an interrupt due lowers `clk_limit` (GIF DMA program in `diverge_lib.rs` caught it). A
  `jal` callee runs inside its caller's native run, so a divergence reports the *caller's* entry; handlers passed in
  registers are not lifted (`known = {}`) and run interpreted. A new MCP tool must also be added to the tool list in
  `crates/cli/tests/mcp_stdio.rs`. Corrupted-C tests match printed constants (`UINT64_C(0x7)`): codegen changes break them loudly.
- **`dlopen` of the same path returns the same mapping** (D85 review): C globals in a loaded library (the native
  host pointer) are shared by every `NativeLib` of that file, even after the file was replaced. Serialize native
  runs or keep per-run state out of C globals. A 4-thread test aborted 3/3 without the lock.
- **Probe/debug tools (D90):** `pc_histogram_from`/`fpu_watch_from`/`frame_at` are guest **VSync** numbers, and pc
  sampling starts at the first chunk boundary after that VSync: a program shorter than one chunk (¼ VSync) gives no
  samples. Peeks exist only at frame targets and the end (use the last entry). A raw JSON-RPC test client must stash
  responses of other ids (two calls behind the shared gate finish in any order; dropping them hung a test run).
- **rmcp 3.12:** `#[tool_router]` and `#[prompt_router]` need separate `impl` blocks (+ a `prompt_router` field);
  a tool can take `context: RequestContext<RoleServer>` and await `context.ct.cancelled_owned()` for client cancels.
- **A panic unwinding out of an `extern "C"` callback aborts the process** (D85 L4): catch it in the trampoline,
  make the C code stop (`limit = 0`), resume the panic after the C call returns. Test aborted with SIGABRT without it.
- **Timed IOP answers delay data + RPC_END together** (D92, `HleIop::delayed`, due clock in `next_event` → free idle
  skip). Check packet words against the IOP handler too (cdvdstm READ count = word 1; agent tests shared the slip).
- **CDVD search packets are told apart by their send size** (D91): libcdvd's EE `SearchFilePkt` is 0x124 bytes (path at
  +32), newer clients 0x128/0x12c (path at +36, layer at 0x128) — the HLE needs the call's send_size, not only the
  buffer address. cdvdman compares file names on 12 bytes (`;1` needed for short names, `LONGNAME.DATX` finds
  `LONGNAME.DAT;1`) and directories exactly; the reply data goes to the packet's own `dest` pointer.
