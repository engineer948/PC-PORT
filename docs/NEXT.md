# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs; §3 subagents, §4b day-by-day big tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion, no per-game hacks), D18 (no closed
source), D19 (licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Before every push: `cargo fmt --all` +
`cargo +stable clippy --workspace --all-targets --features pc-port/gamepad,pc-port/audio -- -D warnings` (CI toolchain; run
`rustup update stable` first, LESSONS). Linux builds with the gamepad/audio features need `libudev-dev libasound2-dev` (Fedora: `systemd-devel alsa-lib-devel`).

## Where we are (2026-12-13, after D76)
- **North star TyraCraft** (D28/D29): loads its world (D74; "Welcome to TyraCraft!" popup at 11G insns / 4458
  VSyncs); the owner ran it in the window on Fedora (very slow). ELF + assets come from the owner per session
  (sha256 f4f62a54…7b1eb; github.com/Wellinator/tyracraft release v0.86.140: `Tyracraft.-.v0.86.140-pre-alpha.elf`,
  `ASSETS.7z` sha256 2505a87b…a661) into `.quarantine/`. Not uploaded in the D75/D76 sessions.
- **SCHEDULE 15 done** (D76): `runtime-ps2/src/spu2.rs` = minimal SPU2 (2 MiB sound RAM, 2×24 voices, PS-ADPCM,
  pitch, L/R volume, loop flags/ENDX; no ADSR/interpolation/reverb); audsrv LOAD/PLAY/IS_PLAYING/SET_ADPCM_VOL/
  INIT_ADPCM/FREE are real and voices mix into the 48 kHz output (`--audio-out`, cpal). **Unverified:** audio on a
  real device and against a real game → with the ELF, run `--audio-out` and listen to the WAV (menu song = PCM,
  effects = ADPCM); ask the owner whether the window plays sound on Fedora (`--features pc-port/gamepad,pc-port/audio`).

## ORDER
1. **OWNER GOAL: TyraCraft PLAYABLE in the window** (ELF needed for checks; without it, work on 1c/2).
   a. Past the welcome popup: `--pad-script` + Cross after the popup (~VSync 4500+), then check that the player moves
      with stick input in a headless run (sticks in `PadInput::sticks`; a script cannot set sticks yet → add
      `lx=…`-style stick items to `--pad-script`, D71 format extension, DECISIONS first).
   b. Ask the owner what the window shows after the popup (textures/blocks/movement); compare with `--frame`.
   c. **Speed** is now the blocker for "playable": 1/6–1/15 speed. Two tracks, both big: wire the Vulkan rasterizer
      into runs (item 2) and native ports (SCHEDULE 18/19). Profile first: how much time is GS software raster vs
      EE interpreter (9.9M prims in 11G insns → the software renderer is likely a large share).
2. **Wire the GPU renderer into runs:** `run --window --renderer vulkan` — keep `Gs::record` on, take the ops per
   VSync chunk and replay them with `HwRaster::draw` over a persistent VRAM/CLUT mirror instead of drawing in
   software; the software renderer then skips rasterization (a `Gs` flag) but still applies transfers/CLUT loads.
   DECISIONS first: VRAM ownership (GPU mirror as truth, CPU copy only for `--frame`), present from the mirror,
   batching many primitives per dispatch. Test: a headless `Session` run with both renderers gives the same frames.
3. **Big tasks: `docs/SCHEDULE.md`** (first item not `done`): 12 needs a real display (the owner's window run on
   Fedora counts once they confirm pacing) → then **16 Settings overlay 1** (F1 overlay, config file next to the
   port, internal resolution scaling). DECISIONS first: overlay drawing (own minimal text/quad renderer in `gpu-vk`
   on top of the presented frame vs. a GUI crate — license + size check), config format (TOML next to the ELF like
   `pc-port-keys.txt`), what "internal resolution" means while the software renderer is the default.
4. Syscalls seen (unimplemented, return 0): RemoveDmacHandler 19, Set/GetOsdConfigParam 74/75, GetOsdConfigParam2
   111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116 — TyraCraft runs past them, but check.
5. VIF/VU leftovers (VIF0 + VU0 microprograms, path arbitration, ESIN/EATAN*/EEXP), timer leftovers (D64), VU0 macro
   leftovers, GS leftovers (mipmaps, CSM2, DATE/DATM, dithering, fog, local→host), FPU flags; hardware checks of
   D49/D54/D63/D66/D70; D72 limit (feedback within one primitive).

## Accelerators (owner 2026-12-01) — weave in where they fit
A Ghidra EE spec · B `diverge` · C syscall name table · D incremental rebuild cache · E ps2sdk samples in CI ("N of
M samples work") · G `missing_report` · H MCP fix workflow (D20).

## Smaller open items
- SPU2 leftovers (D76): ADSR envelopes, Gaussian interpolation, reverb, sweep volumes, libsd/freesd direct users
  (need IOP LLE, SCHEDULE 24–26), CD audio (audsrv CD functions 0x09–0x15 unserved).
- Second gamepad → port 1 (D73 feeds port 0 only); gamepad bindings in the file; pressure-sensitive buttons.
- FILEIO D69 leftovers (dread result UNVERIFIED, no chstat/rename, fileXio not served); file-open log caps at 64.
- `chrono` unmaintained warning (via rmcp/schemars) in `cargo audit`; re-run `cargo audit` each release.
- IR: `Switch`/indirect-jump terminator, `TrapIf`. MCP: `disasm`, `run` (with frame), `list_failing`, `missing_hle`.
- Packaging: AppImage not produced; deb/rpm do not declare libvulkan1/libxkbcommon-x11 (rpm now needs systemd-libs).
- Licenses to re-check before use: parallel-GS, nxdk, libxenon, FidelityFX-SDK. TyraCraft CI build blocked (D29).

## Commands
```
cargo build --workspace && cargo test --workspace --features pc-port/gamepad
cargo run --release -p pc-port -- --json run .quarantine/tyracraft-assets/tyracraft.elf --max-steps 11000000000 \
  --pad-script "1600:cross,1800:none,2450:cross,2650:none,3400:r1,3500:none,3700:cross,3900:none" --frame f.png  # ~32 min
cargo run --release -p pc-port -- disasm <elf> <addr> --count 40      # + jal-word search for callers (LESSONS)
```

## Open questions for the owner
- None. Decided 2026-12-03: no permission allow-rule for PRs (a refused PR/merge is reported under "ONAY GEREKİYOR").
