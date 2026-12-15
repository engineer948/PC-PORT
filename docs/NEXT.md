# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs; §3 subagents, §4b day-by-day big tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion, no per-game hacks), D18 (no closed
source), D19 (licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Before every push: `cargo fmt --all` +
`cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain; `rustup update stable` first).
Linux builds with the gamepad/audio features need `libudev-dev libasound2-dev` (Fedora: `systemd-devel alsa-lib-devel`).
## Where we are (2026-12-15, after D85)
- **North star TyraCraft** (D28/D29): ELF sha256 f4f62a54…7b1eb + `ASSETS.7z` 2505a87b…a661 (release v0.86.140) from
  the owner per session into `.quarantine/tyracraft-assets/` (py7zr, LESSONS). D80: world drawn after Cross at VSync
  4520. Debug flags `--pc-histogram-from`, `--peek`, `--fpu-watch-from`, `--frame-at`, `--profile` (D77/D80).
- **Native ports 1 (D83):** `clk`/`clk_limit` pseudo-registers, loop exits in `arch-mips/src/lift.rs`, codegen bus
  mode, `PortRt`, tests `port-rt/tests/{native,native_reports}.rs`. Open: a native non-SYSCALL trap stops in C
  without writing the report; COP0 Count in native code only updates when the runtime runs; the bus clock `clk + 1`
  in `port.rs`/`native_run.rs::Host::at` is untested at a VSync/timer boundary (diverge checks the lifter's `clk`).
- **`diverge` (D85, SCHEDULE 19 done):** `runtime-ps2/src/diverge.rs` (`Checked`, `run`), MCP `tools::diverge` +
  server tool, CLI `pc-port diverge <elf> [--check-from N --fast-forward interp|native --every N --max-checks N
  --pad-script …] [--json]`; tests `runtime-ps2/tests/diverge{,_lib}.rs`, `mcp/tests/diverge.rs`, `cli/tests/diverge.rs`.
  Security review open items (D85): M2 library build has no size/time budget (cap C bytes/functions + one overall
  deadline), L1 cancel flag + `shutdown_timeout`, L2 cache growth + capped compiler output, L3 pass the already-read
  ELF bytes to `load_or_build`, L4 `catch_unwind` in `tramp_read/write`, L5 compiler `current_dir` = build dir.
- **`run --native` (D84):** `native_run.rs` (Session loop), `nativelib.rs` (load/build/cache), `native.rs`
  (`emit_native_library_parts`, split > 2000 functions), CLI `--native/--native-dir/--native-rebuild/--cc`; tests
  `runtime-ps2/tests/native_lib.rs`, `cli/tests/run_ps2.rs`. **First thing with the ELF (or ask the owner):**
  `diverge tyracraft.elf --pad-script … --check-from <clk> --every 50` (D85: first native-vs-interpreter difference),
  then `run tyracraft.elf --native --stop-at-vsync 4700 --pad-script … --frame-at …` vs the interpreter (same frames?),
  `--profile` speed, build time of the library. Open: fallback-log entries not used by `--native`; Windows/macOS
  library builds only checked by CI tests; a DLL rename failure keeps the temp build folder.
## ORDER
0. **Owner ran `--native --renderer vulkan --profile` on Fedora (RTX 5060, 2026-12-15):** world loads, 2.3G insns in
   77.6 s: ee_and_rest 50.4 s (only ~46M insns/s, ×1.6 vs interpreter → most code likely still interpreted),
   gs_vulkan 20.4 s (468 flushes, 48k submits, 96k dispatches → batch prims), vif_vu1 4.0 s. `--profile` now prints
   the native/interpreter split + top interpreted pcs: ask the owner for that output, then lift/feed those pcs
   (computed-jump targets, handlers: `known` entries from the fallback log) before 19b.
1. **OWNER GOAL: TyraCraft PLAYABLE** (ELF needed for a/b; without it do c/2).
   a. **Check playing:** walk (`ly=0`), turn (`rx=255`), jump (cross), break/place blocks (R2/L2?) with `--frame-at`
      pictures 30 VSyncs apart; confirm the 4700 view change is movement and not a falling/looking-up camera.
      Ask the owner to try `run --window` on Fedora (F1 overlay, `--scale 2`, `upscale = fsr`).
   b. **Speed is now the blocker for real play:** ~5M insns/VSync of game work at ~28M insns/s ≈ 1/6 real time
      (+ GS drawing). Levers: `--profile` on the world scene, `run --window --renderer vulkan` (item 2), native ports
      (SCHEDULE 18/19), a save-state (Machine + Session snapshot; DECISIONS first) to skip the 20-min approach.
   c. Other clocks the real kernel runs that our HLE does not (D80 lesson): check `Count` (COP0 9) advance vs. T3
      and the CD clock agree (ratio test); FPU `max − tiny` (D80 open note).
2. **Vulkan renderer (D82, done; owner's RTX 5060 measurements):** `gs_vulkan` per VSync 380 ms (system-RAM
   mirror) → 83 ms (device-local + staging) → 35 ms (uploads as GPU pixels, PR #61). A frame now costs ~185 ms:
   EE interpreter ~130 ms (70 %), GS replay ~35 ms, VIF/VU1 + transfers ~20 ms → native ports (D83 = step 1).
   GS levers left: batch primitives (one dispatch per run of non-overlapping prims instead of dispatch + barrier
   each), keep VRAM on the GPU and present from it (no 4 MiB copy back per chunk), GPU-side CLUT loads/copies.
   Ask the owner for the `renderer vulkan:` summary line (GPU vs CPU split) before choosing.
3. **Big tasks: `docs/SCHEDULE.md`** (first item not `done`): 12 needs the owner's real-display confirmation →
   **19b MCP debug tools** (`run_probe` = headless run with `pc_histogram_from`, `peek`, `fpu_watch_from`, `frame_at`,
   `stop_at_vsync`, `pad_script`, `profile`; `disasm`; prompt "why does my port freeze?"). DECISIONS first. Reuse D85:
   options struct in `mcp/src/tools.rs` shared with the CLI, caps rejected not clamped, guest text only as
   `UntrustedText`, one heavy call at a time (semaphore like `diverge_gate`), injection cases, Opus review. Fix the
   D85 review leftovers M2/L1–L5 with it (same files). Then item 20 (CDVD 1).
4. Syscalls seen (unimplemented, return 0): RemoveDmacHandler 19, Set/GetOsdConfigParam 74/75, GetOsdConfigParam2
   111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116 — check whether the post-popup loop needs one.
5. Leftovers: VIF0, VU0 microprograms, ESIN/EATAN*/EEXP, timers (D64), GS (mipmaps, CSM2, DATE, fog), FPU flags.

## Accelerators (owner 2026-12-01): A Ghidra spec ✓ · B `diverge` ✓ (D85) · C syscall name table · D incremental
rebuild cache · E ps2sdk samples in CI · G `missing_report` · H MCP fix workflow (D20).
## Smaller open items
- SPU2 leftovers (D76): ADSR, Gaussian interpolation, reverb, sweep volumes, libsd/freesd direct users, CD audio.
- FILEIO D69 leftovers (dread result UNVERIFIED, no chstat/rename, fileXio not served); file-open log caps at 64.
- `--frame-at` paths cannot contain `,`; `--profile` with `--trace-pc` is rejected. `chrono` unmaintained warning (via rmcp/schemars) in `cargo audit`; re-run `cargo audit` each release.
- IR: `Switch`/indirect-jump terminator, `TrapIf`. MCP: `list_failing`, `missing_hle` (`disasm`/`run_probe` = 19b).
- Packaging: no AppImage; deb/rpm lack libvulkan1/libxkbcommon-x11. D79/D81: overlay saves `--scale`; FSR unchecked on
  a real display. Licenses to re-check: parallel-GS, nxdk, libxenon, FidelityFX-SDK. TyraCraft CI build blocked (D29).

## Commands
```
cargo run --release -p pc-port -- --json run .quarantine/tyracraft-assets/tyracraft.elf --max-steps 20000000000 \
  --stop-at-vsync 4700 --pad-script "<base script above>" --frame-at "4500:a.png,4600:b.png" --profile
cargo run --release -p pc-port -- disasm <elf> <addr> --count 40      # + jal-word search for callers (LESSONS)
cargo test --release -p pc-port-port-rt --test native_reports   # native == interpreter reports (D83)
cargo run --release -p pc-port -- diverge <elf> --json --max-checks 2000      # first native divergence (D85)
```

## Open questions for the owner
- TyraCraft source access was declined earlier; work from the binary unless the owner allows read access.
