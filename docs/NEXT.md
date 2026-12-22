# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs; §3 subagents, §4b day-by-day big tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion, no per-game hacks), D18 (no closed
source), D19 (licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Before every push: `cargo fmt --all` +
`cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain; `rustup update stable` first).
Linux builds with the gamepad/audio features need `libudev-dev libasound2-dev` (Fedora: `systemd-devel alsa-lib-devel`).
## Where we are (2026-12-22, after D95)
- **North star TyraCraft** (D28/D29): ELF sha256 f4f62a54…7b1eb + `ASSETS.7z` 2505a87b…a661 (release v0.86.140) from
  the owner per session into `.quarantine/tyracraft-assets/` (py7zr, LESSONS). D80: world drawn after Cross at VSync
  4520. Debug flags `--pc-histogram-from`, `--peek`, `--fpu-watch-from`, `--frame-at`, `--profile` (D77/D80).
- **Native ports 1 (D83):** `clk`/`clk_limit` pseudo-registers, loop exits in `arch-mips/src/lift.rs`, codegen bus
  mode, `PortRt`, tests `port-rt/tests/{native,native_reports}.rs`. Open: a native non-SYSCALL trap stops in C
  without writing the report; COP0 Count in native code only updates when the runtime runs; the bus clock `clk + 1`
  in `port.rs`/`native_run.rs::Host::at` is untested at a VSync/timer boundary (diverge checks the lifter's `clk`).
- **`diverge` (D85), MCP debug tools (D90), CDVD 1/2 (D91/D92):** see STATUS + DECISIONS; open D85 review items
  M2 (diverge build budget), L1 (cancel flag), L2 (cache growth); no real libcdvd client test yet.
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
3. **Big tasks: `docs/SCHEDULE.md`** → **item 21b continues (partial, D93–D95; 51/52 pass):** harness —
   clone github.com/unknownbrackets/ps2autotests @97469ff into `.quarantine/`, start `dockerd` (background), then
   `scripts/ps2autotests/build.sh .quarantine/ps2autotests /tmp/at` (~5 min) and `scripts/ps2autotests/run.sh /tmp/at`
   or `PCPORT_PS2AUTOTESTS=/tmp/at cargo test --release -p pc-port --test ps2autotests` (`known-failures.txt` = only
   `vu/lower/efu`). Next, in order: (a) **EFU** `vu/lower/efu` (arch-vu, both interpreters + disasm): ESIN, EATAN,
   EATANxy, EATANxz, EEXP are missing (suite traps on the first EATAN, so ESADD..ESUM lines are unchecked too). Data:
   EEXP(x) ≈ e^−x (EEXP(1) = 0x3EBC5ABF), ESIN valid on [−π/2, π/2] (ESIN(π) = 0x3B565DE0, ESIN(3π/2) = −0.6), EATAN(0) =
   0x33E60000 (not 0), EATANxy(0,0) = 0x7FC90FD7 → polynomials evaluated with VU float ops; fit the coefficients and
   evaluation order in Python first (LESSONS), compare with PCSX2's VU EFU code only after checking its file header
   (GPL-3.0+ needed, CREDITS with path + commit). Also P-register latency for WAITP (D95 left EFU timing out).
   (b) **PCSX2 comparison part of 21b** (FPU/VU interpreter definitions vs ours where tests are silent; licence check
   per file). (c) more suites: iop/*, kernel/ee other dirs. **TyraCraft "view rises" bug, started 2026-12-22:** since D94/D95 the menus
   come later, so `scripts/tyracraft-newworld.pad.txt` stops at the Load tab. Working tail instead of `1240:r1…`:
   `1335:cross,1337:none,1362:r1,1364:none,1392:cross,1394:none` → "Loading UI" at 1800, world not reached by 2000.
   Player code (from the ELF): update 0x1207A8, gravity 0x11E188 (velocity at player+32, −340/s²), ground search
   0x11EAF8 (BVH query 0x129738 → min/max height at +1964/+1968, default 0 = no block found), ground clamp 0x1202B0
   (y < 0 or > 1024 → reset to spawn +96), collision 0x11E620; +85 on ground, +86 flying (toggle at 0x1A4CB4,
   fly up 0x11E2A0). Next: trace these at the moment the blocks vanish. Then 21c, 21d, 21e, 22.
   UNVERIFIED models to remember: self-suspend lapses at next syscall (D94), BC1 quirk generalisation, Booth drop
   column 1, RSQRT datapath, VU lower-op VF latency 4, perf counter = instruction count (D95).
4. Syscalls seen (unimplemented, return 0): Set/GetOsdConfigParam 74/75, GetOsdConfigParam2
   111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116 — check whether the post-popup loop needs one.
5. Leftovers: VIF0, VU0/VU1 pipeline timing (only clip latency modelled), native code still traps on VCALLMS/CTC2
   CMSAR1 (D93), ESIN/EATAN*/EEXP, timers (D64), GS (mipmaps, CSM2, DATE, fog).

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
