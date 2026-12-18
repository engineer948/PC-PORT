# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs; §3 subagents, §4b day-by-day big tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion, no per-game hacks), D18 (no closed
source), D19 (licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Before every push: `cargo fmt --all` +
`cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain; `rustup update stable` first).
Linux builds with the gamepad/audio features need `libudev-dev libasound2-dev` (Fedora: `systemd-devel alsa-lib-devel`).
## Where we are (2026-12-18, after D92)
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
  Security review open items (D85): M2 `diverge` library build has no size/time budget (cap C bytes/functions + one
  overall deadline), L1 cancel flag for `diverge` (reuse D90's `RequestContext` pattern from `run_probe`), L2 private
  cache growth + capped compiler output. L3/L4/L5 fixed in D90.
- **MCP debug tools (D90):** `run_probe`/`disasm`/prompt (`mcp/src/{server,tools}.rs`, `runtime-ps2/src/probe.rs`).
- **CDVD 1 (D91):** `runtime-ps2/src/iso9660.rs` (reader + `build` test writer), `cdvd.rs` (servers, `Cdvd::serve`),
  FILEIO `cdrom0:` on `HostFiles::cd`, CLI `run --cd`, `run <image>` (`cli/src/disc.rs`), `probe --cd` (CLI only).
  **CDVD 2 (D92):** `cdvd::CdTiming`, `Served::due` → `HleIop::delayed` (released in `service_interrupts`),
  `cdvd_stream.rs`, `iso9660::{layer, read_format, build_dual}`, `run --cd-timing`; no real libcdvd client test.
- **`run --native` (D84):** `native_run.rs` (Session loop), `nativelib.rs` (load/build/cache), `native.rs`
  (`emit_native_library_parts`, split > 2000 functions), CLI `--native/--native-dir/--native-rebuild/--cc`; tests
  `runtime-ps2/tests/native_lib.rs`, `cli/tests/run_ps2.rs`. **First thing with the ELF (or ask the owner):**
  `diverge tyracraft.elf --pad-script … --check-from <clk> --every 50` (D85: first native-vs-interpreter difference),
  then `run tyracraft.elf --native --stop-at-vsync 4700 --pad-script … --frame-at …` vs the interpreter (same frames?),
  `--profile` speed, build time of the library. Open: fallback-log entries not used by `--native`; Windows/macOS
  library builds only checked by CI tests; a DLL rename failure keeps the temp build folder.
## ORDER
0. **Speed (19a/19c/19d done, D87–D89):** ask the owner for the FPS meter line in the world scene (was 3–5 VSync/s
   = 5–8 % of PS2 before D89). If still low: VU1 microprogram lifting (35 ns/pair left), `Gs::vertex` allocations.
   Owner report: the view "goes up" by itself in the world — check stick centre values (keyboard/gamepad, D73).
1. **OWNER GOAL: TyraCraft PLAYABLE** (ELF needed for a/b; without it do c/2).
   a. **Check playing:** walk (`ly=0`), turn (`rx=255`), jump (cross), break/place blocks (R2/L2?) with `--frame-at`
      pictures 30 VSyncs apart; confirm the 4700 view change is movement and not a falling/looking-up camera.
      Ask the owner to try `run --window` on Fedora (F1 overlay, `--scale 2`, `upscale = fsr`).
   b. **Speed is now the blocker for real play:** ~5M insns/VSync of game work at ~28M insns/s ≈ 1/6 real time
      (+ GS drawing). Levers: `--profile` on the world scene, `run --window --renderer vulkan` (item 2), native ports
      (SCHEDULE 18/19), a save-state (Machine + Session snapshot; DECISIONS first) to skip the 20-min approach.
   c. Other clocks the real kernel runs that our HLE does not (D80 lesson): check `Count` (COP0 9) advance vs. T3
      and the CD clock agree (ratio test); FPU `max − tiny` (D80 open note).
2. **Vulkan renderer (D82/D88 done):** owner's RTX 5060: frame ~185 ms before D87–D89 (EE interpreter 70 %, GS replay
   ~35 ms, VIF/VU1 ~20 ms). Ask the owner for the `renderer vulkan:` and FPS lines before choosing the next lever.
3. **Big tasks: `docs/SCHEDULE.md`** → **item 21b hardware-truth tests (owner, first):** build ps2autotests from source
   (`.quarantine/ps2autotests`, ISC; open ps2sdk toolchain; never run the prebuilt `.elf`s), diff `pc-port run` stdout
   with `.expected`, fix FPU/VU0/VU1/EE mismatches. **TyraCraft repro (2026-12-18, interpreter, no native):** ELF +
   ASSETS from github.com/Wellinator/tyracraft releases v0.86.140 (sha256 = D29), empty save dir, `--pad-script
   "$(cat scripts/tyracraft-newworld.pad.txt)"` (owner's menu path + Create → new world): world visible at VSync
   1290, blocks gone by 1320, clouds below the horizon by 2000 (view rises; small stick offsets change nothing). RAM diff 3.12G–3.30G insns: only a slow yaw matrix
   at 0x771380 changes. Menu Steve's face shows hair over the face. + PCSX2 interpreter defs (license per file).
   Then 21c (one-click native: static vtable/jump-table discovery + background learner), then 22 (memory card).
4. Syscalls seen (unimplemented, return 0): RemoveDmacHandler 19, Set/GetOsdConfigParam 74/75, GetOsdConfigParam2
   111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116 — check whether the post-popup loop needs one.
5. Leftovers: VIF0, VU0 microprograms, ESIN/EATAN*/EEXP, timers (D64), GS (mipmaps, CSM2, DATE, fog), FPU flags.

## Accelerators (owner 2026-12-01): A Ghidra spec ✓ · B `diverge` ✓ (D85) · C syscall name table · D incremental
rebuild cache · E ps2sdk samples in CI · G `missing_report` · H MCP fix workflow (D20).
## Smaller open items
- SPU2 leftovers (D76): ADSR, Gaussian interpolation, reverb, sweep volumes, libsd/freesd direct users, CD audio.
- FILEIO D69 leftovers (dread result UNVERIFIED, no chstat/rename, fileXio not served); file-open log caps at 64.
- `--frame-at` paths cannot contain `,`; `--profile` with `--trace-pc` is rejected. `chrono` unmaintained warning (via rmcp/schemars) in `cargo audit`; re-run `cargo audit` each release.
- IR: `Switch`/indirect-jump terminator, `TrapIf`. MCP: `list_failing`, `missing_hle`; `run_probe` with `--native`/save folder (not offered: trust model).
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

## Open questions for the owner: TyraCraft source access was declined earlier; work from the binary.
