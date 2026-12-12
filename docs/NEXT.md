# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs; §3 subagents, §4b day-by-day big tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion, no per-game hacks), D18 (no closed
source), D19 (licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Before every push: `cargo fmt --all` +
`cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain, LESSONS).

## Where we are (2026-12-12, after D72)
- **North star TyraCraft** (D28/D29): with `--pad-script` it reaches its main menu and a "Loading..." screen whose bar
  stays empty (STATUS step 19). ELF + assets come from the owner per session (sha256 f4f62a54…7b1eb; assets =
  github.com/Wellinator/tyracraft release v0.86.140 `ASSETS.7z`, owner's link) into `.quarantine/tyracraft-assets/`
  (never commit; `CHANGELOG.md` there is UTF-16 → benign scan-injection flags).
- **Vulkan 3 done** (D72, PR #48): the compute rasterizer covers blending, alpha/depth test, every layout, CLUT,
  lines and replays a `GsOp` stream (uploads/copies/CLUT loads between draws) bit-exact vs software. Not yet used
  by runs. The window loop (D71) is build-only tested here (no display); SCHEDULE 12's leftover needs a real one.

## ORDER
1. **OWNER GOAL (2026-12-11): TyraCraft PLAYABLE in the window** — first whenever the ELF is in `.quarantine/`.
   a. "Loading..." stop: 11G insns ran 6.3M VSyncs (idle skips dominate), no new file opens, end pc 0x002a9174
      (compute loop). Add a thread-state dump to the `run --json` report first (states, wait objects, priorities),
      then find what the loader waits for (WaitSema / alarms D64 / iWakeupThread / worker threads / audsrv).
      Commands: `cargo run --release -p pc-port -- run .quarantine/tyracraft-assets/tyracraft.elf --max-steps
      11000000000 --pad-script "1600:cross,1800:none,2450:cross,2650:none,3400:r1,3500:none,3700:cross,3900:none"
      --frame f.png --json` (~30 min). Fix each stop with a DECISIONS entry, no per-game hacks (D17).
   b. audsrv fill-buffer callback (IOP → EE RPC) if the game needs it (D71 left it out).
   c. Window smoke test with a Vulkan ICD + display; speed (native ports, SCHEDULE 18/19).
2. **Wire the GPU renderer into runs** (not a SCHEDULE item, but needed before the window is useful at speed):
   `run --window --renderer vulkan` — keep `Gs::record` on, take the ops per VSync chunk and replay them with
   `HwRaster::draw` over a persistent VRAM/CLUT mirror instead of drawing in software; the software renderer must
   then skip rasterization (add a `Gs` flag) while still applying transfers/CLUT loads (needed by the EE side:
   CSR/FINISH, local→host later). Design in DECISIONS first: who owns VRAM (GPU mirror as truth, CPU copy only for
   `--frame`/snapshot), present directly from the mirror (DISPFB read in a shader) to avoid the 4 MiB copy back,
   batching many primitives per dispatch (binning) for speed. Test: a headless `Session` run with both renderers
   gives the same frames (lavapipe in CI).
3. **Big tasks: `docs/SCHEDULE.md`** (first item not `done`): 12 needs a real display → **13 Pad input leftovers**:
   gamepad (gilrs? MIT/Apache — license check + DECISIONS), new-padman protocol (0x80000100), key bindings file
   next to the port. Then 14 (keep PCM, `--audio-out out.wav`, host output dependency), 15 SPU2.
4. VIF/VU leftovers (when a run needs them): VIF0 + VU0 microprograms, real path arbitration, ESIN/EATAN*/EEXP.
5. Other syscalls seen (unimplemented, return 0): RemoveDmacHandler 19, Set/GetOsdConfigParam 74/75,
   GetOsdConfigParam2 111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116.
6. Timer leftovers (D64), VU0 macro leftovers (VLQI/VSQI/…, R ops, BC2F/BC2T), GS leftovers (mipmaps, CSM2,
   DATE/DATM, dithering, fog, local→host), FPU flags; hardware checks of D49/D54/D63/D66, the D70 region-clamp
   MIN > MAX rule; D72 limit: feedback within one primitive (texture/Z overlapping its own frame) runs in parallel.

## Accelerators (owner 2026-12-01) — weave in where they fit
A Ghidra EE spec · B `diverge` · C syscall name table · D incremental rebuild cache · E ps2sdk samples in CI ("N of
M samples work") · G `missing_report` · H MCP fix workflow (D20).

## Smaller open items
- FILEIO D69 leftovers: `save_base()` creates the empty save root even when the change then fails (harmless);
  dread result = name length is UNVERIFIED; no chstat/rename; fileXio (iomanX RPC) not served.
- IR: `Switch`/indirect-jump terminator, `TrapIf`. MCP: `disasm`, `run` (with frame), `list_failing`, `missing_hle`.
- Security leftovers: L2 rest (O_NOFOLLOW/openat). Scanner also lives in github.com/engineer948/injectguard (MIT, D57).
- GS tables (D39, D46, D47), filtering/IMR bits (D48), the D49 float model: from memory — verify with hardware.
- Licenses to re-check before use: parallel-GS, nxdk, libxenon, FidelityFX-SDK. Verify README MCP config paths.
- Packaging: AppImage not produced; rpm has no install smoke test; deb/rpm do not declare libvulkan1/libxkbcommon-x11.
- TyraCraft source build in CI stays blocked (closed `vcl` binary, D29).

## Commands
```
cargo build --workspace && cargo test --workspace
cargo fmt --all && cargo +stable clippy --workspace --all-targets -- -D warnings
PCPORT_REQUIRE_VULKAN=1 cargo test -j2 -p pc-port-gpu-vk --release   # needs mesa-vulkan-drivers (lavapipe)
scripts/build-shaders.sh            # after editing crates/gpu-vk/shaders/*.comp (needs glslang-tools)
cargo run --release -p pc-port -- run <elf> --max-steps 3000000000 --frame out.png
```

## Open questions for the owner
- None. Decided 2026-12-03: **no permission allow-rule** for PRs — the owner wants to approve every time. A scheduled
  run whose PR creation/merge is refused pushes its branch and reports it under "ONAY GEREKİYOR" (AUTOMATION §4b).
