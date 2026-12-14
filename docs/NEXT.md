# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs; §3 subagents, §4b day-by-day big tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion, no per-game hacks), D18 (no closed
source), D19 (licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Before every push: `cargo fmt --all` +
`cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain; `rustup update stable` first).
Linux builds with the gamepad/audio features need `libudev-dev libasound2-dev` (Fedora: `systemd-devel alsa-lib-devel`).

## Where we are (2026-12-14, after D84)
- **North star TyraCraft** (D28/D29): ELF + assets come from the owner per session (ELF sha256 f4f62a54…7b1eb;
  github.com/Wellinator/tyracraft release v0.86.140, `ASSETS.7z` sha256 2505a87b…a661; extract with py7zr, LESSONS)
  into `.quarantine/tyracraft-assets/`. Not uploaded this session.
- **D80:** after Cross at VSync 4520 the world is drawn, ~20 updates/s of guest time, sticks change the view. Debug
  flags: `--pc-histogram-from N`, `--peek a,b`, `--fpu-watch-from N`, `--frame-at`, `--profile` (D77/D80).
- **Settings (D79/D81):** `cli/src/settings.rs`, F1 overlay `overlay.rs`, FSR `gpu-vk/src/fsr{,pass}.rs` (ARCHITECTURE).
- **Speed (D77/D78):** GS software drawing ≈ 71 % of wall time; EE interpreter ~28M insns/s.
- **Native ports 1 (D83, SCHEDULE 18 done):** `clk`/`clk_limit` CPU pseudo-registers (RegId 225/226), loop exits in
  `arch-mips/src/lift.rs` (`edge`, `flush_clk`), codegen bus mode, `PortRt::{service, bus_read, bus_write}`,
  `pcp_rt_service`; tests `arch-mips/tests/clock.rs`, `port-rt/tests/{native,native_reports}.rs`
  (`PCPORT_REPORT=<file>` → `report_lines`). Open ends: a native non-SYSCALL trap stops in C without writing the
  report; COP0 Count in native code only updates when the runtime runs; no C-layer test of a *firing* loop check
  (IR-level prefix property + end-to-end port tests only); bus clock off-by-one (`clk + 1`, in `port.rs` and
  `native_run.rs::Host::at`) is not caught by any test — needs a read exactly at a VSync/timer boundary.
- **`run --native` (D84):** `native_run.rs` (Session loop), `nativelib.rs` (load/build/cache), `native.rs`
  (`emit_native_library_parts`, split > 2000 functions), CLI `--native/--native-dir/--native-rebuild/--cc`; tests
  `runtime-ps2/tests/native_lib.rs`, `cli/tests/run_ps2.rs`. **First thing with the ELF (or ask the owner):**
  `run tyracraft.elf --native --stop-at-vsync 4700 --pad-script … --frame-at …` vs the interpreter (same frames?),
  `--profile` speed, build time of the library. Open: fallback-log entries not used by `--native`; Windows/macOS
  library builds only checked by CI tests; a DLL rename failure keeps the temp build folder.

## ORDER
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
   **19 Native ports 2** (`pc-port diverge` + MCP `diverge`: run port and interpreter side by side, report the first
   differing state; untrusted fields, injection suite, Opus security review) together with **19b** (MCP `run_probe`
   + `disasm` + "why does my port freeze?" prompt). DECISIONS first. `diverge` should compare `run --native`
   against the interpreter (D84 session), not only the standalone port.
   Open ends of D79/D81: overlay saves `--scale`/`--unthrottled` overrides; FSR/aspect/limiter unchecked on a real
   display (ask the owner); forced bilinear ignored by the Vulkan GS rasterizer.
4. Syscalls seen (unimplemented, return 0): RemoveDmacHandler 19, Set/GetOsdConfigParam 74/75, GetOsdConfigParam2
   111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116 — check whether the post-popup loop needs one.
5. Leftovers: VIF0, VU0 microprograms, ESIN/EATAN*/EEXP, timers (D64), GS (mipmaps, CSM2, DATE, fog), FPU flags.

## Accelerators (owner 2026-12-01) — weave in where they fit
A Ghidra EE spec · B `diverge` · C syscall name table · D incremental rebuild cache · E ps2sdk samples in CI ("N of
M samples work") · G `missing_report` · H MCP fix workflow (D20).

## Smaller open items
- SPU2 leftovers (D76): ADSR, Gaussian interpolation, reverb, sweep volumes, libsd/freesd direct users, CD audio.
- FILEIO D69 leftovers (dread result UNVERIFIED, no chstat/rename, fileXio not served); file-open log caps at 64.
- `--frame-at` paths cannot contain `,`; `--profile` with `--trace-pc` is rejected. `chrono` unmaintained warning (via rmcp/schemars) in `cargo audit`; re-run `cargo audit` each release.
- IR: `Switch`/indirect-jump terminator, `TrapIf`. MCP: `disasm`, `run` (with frame), `list_failing`, `missing_hle`.
- Packaging: no AppImage; deb/rpm lack libvulkan1/libxkbcommon-x11 deps. Second gamepad, pressure buttons.
- Licenses to re-check before use: parallel-GS, nxdk, libxenon, FidelityFX-SDK. TyraCraft CI build blocked (D29).

## Commands
```
cargo run --release -p pc-port -- --json run .quarantine/tyracraft-assets/tyracraft.elf --max-steps 20000000000 \
  --stop-at-vsync 4700 --pad-script "<base script above>" --frame-at "4500:a.png,4600:b.png" --profile
cargo run --release -p pc-port -- disasm <elf> <addr> --count 40      # + jal-word search for callers (LESSONS)
cargo test --release -p pc-port-port-rt --test native_reports   # native == interpreter reports (D83)
```

## Open questions for the owner
- Access to the TyraCraft source repository was declined this session; the next session works from the binary only
  (facts from the open source would speed up 1a — owner may allow read access).
