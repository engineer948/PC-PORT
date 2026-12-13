# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs; §3 subagents, §4b day-by-day big tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion, no per-game hacks), D18 (no closed
source), D19 (licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Before every push: `cargo fmt --all` +
`cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain; `rustup update stable` first).
Linux builds with the gamepad/audio features need `libudev-dev libasound2-dev` (Fedora: `systemd-devel alsa-lib-devel`).

## Where we are (2026-12-13, after D79)
- **North star TyraCraft** (D28/D29): ELF + assets come from the owner per session (ELF sha256 f4f62a54…7b1eb;
  github.com/Wellinator/tyracraft release v0.86.140, `ASSETS.7z` sha256 2505a87b…a661; extract with py7zr, LESSONS)
  into `.quarantine/tyracraft-assets/`. Uploaded on 2026-12-13.
- **Owner report 2026-12-13: "it stays on the same screen" (sky + hotbar).** Reproduced headless (STATUS row 21):
  Cross at VSync 4520 closes the welcome popup, then **no GS primitive is drawn any more** (13G insns) while the main
  thread is 100 % busy in float code (pcs 0x00154408, 0x00275eac = floor-like helper). Stick input has no visible
  effect because no frame is drawn. Not known yet: very heavy work, or an endless loop from wrong FPU semantics.
- **Settings (D79, SCHEDULE 16 done):** `pc-port-settings.txt` (`crates/cli/src/settings.rs`), F1 overlay
  (`overlay.rs`, `ITEMS` table — add rows there), `run --scale 1|2|4` = N² shadow GS renders (`gpu-ps2` `set_scale`).
- **Speed (D77/D78):** `--profile` showed GS software drawing = 81 % of wall time; D78 made it ×1.5–2.3 faster,
  bit-exact (now ~71 %). The EE interpreter is ~28M insns/s.

## ORDER
1. **OWNER GOAL: TyraCraft PLAYABLE** (ELF needed for 1a/1b; without it do 1c/2).
   a. **Find the post-popup loop.** Add a pc histogram (e.g. `run --profile` also counts sampled pcs every 64K
      instructions, top 20 with function entry guesses) or `--trace-pc` over 0x00154408 / 0x00275eac with a
      `--stop-at-vsync 4700` run (trace + pad script are exclusive today → allow both, or use a run without script
      that dismisses nothing — check). Then `pc-port disasm` the callers (jal-word search, LESSONS) and look for a loop
      whose exit depends on a float compare: check our FPU (D49) against PS2 rules (no inf/NaN, x/0 → ±max, denormals
      → 0, C.cond flags). If it is genuinely heavy work, measure how many instructions one game frame needs.
      Commands: `scripts/` none yet; base script `1600:cross,1800:none,2450:cross,2650:none,3400:r1,3500:none,
      3700:cross,3900:none,4520:cross,4540:none` (popup at ~4300, closed at 4540; ~25 min to VSync 4950 in release).
   b. When frames are drawn again: check movement with `4600:ly=0` and camera with `4600:ry=255` via `--frame-at`.
   c. **Speed:** next rasterizer levers (D78: textured sampling ~50 ns/pixel), per-shape primitive statistics in
      `--profile`; then item 2. A save-state (snapshot of Machine + Session to a file) would cut the 25-minute
      approach to the popup to seconds — worth a DECISIONS entry (format, versioning, never shared between ELFs).
2. **Wire the GPU renderer into runs:** `run --window --renderer vulkan` — keep `Gs::record` on, replay ops per
   VSync chunk with `HwRaster::draw` over a persistent VRAM/CLUT mirror; the software renderer skips rasterization
   (a `Gs` flag) but still applies transfers/CLUT loads. DECISIONS first (VRAM ownership, present from the mirror,
   batching). Test: headless `Session` run with both renderers gives the same frames.
3. **Big tasks: `docs/SCHEDULE.md`** (first item not `done`): 12 needs the owner's real-display confirmation →
   **17 Settings overlay 2**: FSR 1 (MIT — read the LICENSE in `.quarantine/`, CREDITS, header comments; EASU+RCAS
   as a Vulkan compute pass in `gpu-vk` on the presented frame, CPU reference for tests), texture filtering option
   (force bilinear in `gpu-ps2` = settings key, OFF by default), aspect ratio (4:3 / 16:9 stretch / fit in
   `fit_rect`), frame limiter (on / off = `--unthrottled`) — each a new `Settings` field + parse/round-trip tests +
   an `ITEMS` row (then add a multi-item Up/Down wrap test). D79 open ends: overlay text has no inner padding; the
   overlay saves `--scale` overrides too if the user changes a value; upscaling in the Vulkan renderer (NEXT 2).
4. Syscalls seen (unimplemented, return 0): RemoveDmacHandler 19, Set/GetOsdConfigParam 74/75, GetOsdConfigParam2
   111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116 — check whether the post-popup loop needs one.
5. VIF/VU leftovers (VIF0, VU0 microprograms, ESIN/EATAN*/EEXP), timer leftovers (D64), GS leftovers (mipmaps, CSM2,
   DATE/DATM, dithering, fog, local→host), FPU flags; hardware checks of D49/D54/D63/D66/D70; D72 limit.

## Accelerators (owner 2026-12-01) — weave in where they fit
A Ghidra EE spec · B `diverge` · C syscall name table · D incremental rebuild cache · E ps2sdk samples in CI ("N of
M samples work") · G `missing_report` · H MCP fix workflow (D20).

## Smaller open items
- SPU2 leftovers (D76): ADSR, Gaussian interpolation, reverb, sweep volumes, libsd/freesd direct users, CD audio.
- Audio against the real game: `runA.wav` (83 s) was written this session but not listened to (no device).
- Second gamepad → port 1; gamepad bindings in the file; pressure-sensitive buttons.
- FILEIO D69 leftovers (dread result UNVERIFIED, no chstat/rename, fileXio not served); file-open log caps at 64.
- `--frame-at` paths cannot contain `,`; `--profile` with `--trace-pc` is rejected.
- `chrono` unmaintained warning (via rmcp/schemars) in `cargo audit`; re-run `cargo audit` each release.
- IR: `Switch`/indirect-jump terminator, `TrapIf`. MCP: `disasm`, `run` (with frame), `list_failing`, `missing_hle`.
- Packaging: AppImage not produced; deb/rpm do not declare libvulkan1/libxkbcommon-x11.
- Licenses to re-check before use: parallel-GS, nxdk, libxenon, FidelityFX-SDK. TyraCraft CI build blocked (D29).

## Commands
```
cargo run --release -p pc-port -- --json run .quarantine/tyracraft-assets/tyracraft.elf --max-steps 20000000000 \
  --stop-at-vsync 4700 --pad-script "<base script above>" --frame-at "4500:a.png,4600:b.png" --profile
cargo run --release -p pc-port -- disasm <elf> <addr> --count 40      # + jal-word search for callers (LESSONS)
cargo test --release -p pc-port-gpu-ps2 -- --ignored --nocapture bench_raster_old_vs_new
```

## Open questions for the owner
- Access to the TyraCraft source repository was declined this session; the next session works from the binary only
  (facts from the open source would speed up 1a — owner may allow read access).
