# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs; §3 subagents, §4b day-by-day big tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion, no per-game hacks), D18 (no closed
source), D19 (licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Before every push: `cargo fmt --all` +
`cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain, LESSONS).

## Where we are (2026-12-12, after D71)
- **North star TyraCraft** (D28/D29) shows its textured **language menu** (1598 VSyncs in 3G instructions) and waits
  for a pad button. **Now possible (D71):** keyboard → pad port 0 in `run --window`, deterministic `--pad-script`,
  real-time pacing, and audsrv (0x0870884e) is answered (silent) → "AUDSRV returned error" should be gone. Not yet
  re-measured: the ELF was not uploaded on 12-12. ELF + assets come from the owner per session (sha256
  f4f62a54…7b1eb; assets = github.com/Wellinator/tyracraft release v0.86.140 `ASSETS.7z`, owner's link) into
  `.quarantine/tyracraft-assets/` (never commit; `CHANGELOG.md` there is UTF-16 → benign scan-injection flags).
- **Vulkan 2 done** (D70): compute rasterizer `gpu-vk::hwraster` (bit-exact vs software for flat/Gouraud/FST), not
  wired into runs. Window loop (D71) is build-only tested: the session container had no Vulkan driver/ICD.

## ORDER
1. **OWNER GOAL (2026-12-11): TyraCraft must open and be PLAYABLE in the window** — first, before SCHEDULE 11.
   Done in D71: keyboard, pad script, pacing + `--unthrottled`, silent audsrv. Left:
   a. **Done 12-12:** language menu → main menu with `--pad-script "1600:cross,1800:none"` (after the IOP-reboot fix).
      Then `2450:cross,2650:none` (Play Game → world list), `3400:r1,3500:none,3700:cross,3900:none` (Create) →
      **new stop: "Loading..." with an empty bar**; 11G insns ran 6.3M VSyncs (the clock mostly idle-skips), no
      new files opened, end pc 0x002a9174 (compute loop). Find what the loader waits for: thread states / WaitSema /
      alarms (D64) / iWakeupThread, worker threads, maybe sleeping on audsrv or a timer; add a thread-state dump to
      the `--json` report first (cheap, reusable). Runs take ~30 min here (~6M insn/s). **With the ELF:** `cargo run --release -p pc-port -- run .quarantine/tyracraft-assets/tyracraft.elf
      --max-steps 3000000000 --pad-script "1700:cross,1706:none" --frame f.png --json` (pick the VSync after the menu
      appears: 1598 VSyncs at 3G; ~2.5 min) → check audsrv calls left `unimplemented_rpc_calls`, fix each new stop
      like before (DECISIONS entry per fix, no per-game hacks, D17).
   b. If the game depends on the audsrv fill-buffer callback (IOP → EE RPC, `AUDSRV_FILLBUF_CALLBACK` = 1 on the EE
      server the client registers) or blocking `wait_audio`, design IOP → EE RPC calls (D71 left it out).
   c. Gamepad (gilrs? MIT/Apache — license check, DECISIONS) + key bindings file next to the port (SCHEDULE 13).
   d. Window smoke test on a machine/container with a Vulkan ICD (`mesa-vulkan-drivers` + Xvfb): keys, pacing.
   e. Speed: interpreter ≈ 20M insn/s vs ≈ 295M/s needed when the EE is busy (STATUS) → native ports (SCHEDULE
      18/19) or interpreter speed-ups; measure the real VSync rate in the window with `--unthrottled`.
2. **Big tasks: `docs/SCHEDULE.md`** (first item not `done`) → **SCHEDULE 11 Vulkan 3**: in `raster.comp` + `hwpack`
   add alpha blending (ALPHA, incl. 16-bit destination alpha 0x80), depth test + Z write (PSMZ32/24/16/16S block
   tables — port `BLOCK32Z`/`BLOCK16Z`/`BLOCK16SZ` from `gpu-ps2/src/mem.rs`), alpha test (AFAIL modes), indexed
   textures + CLUT (upload `Gs::clut` per draw call: add it to `DrawCall` or a CLUT snapshot buffer), lines. Each
   feature: extend `crates/gpu-vk/tests/hwdiff.rs` random scenes (bit-exact; Z interpolation needs i128 in the
   reference → check int64 overflow ranges in the shader first). Then wire it: `run --window --renderer vulkan`
   replaying each frame's draw calls over the VRAM at frame start, transfers/copies included (VRAM writes between
   draws must be recorded too — design it in DECISIONS).
3. Pad leftovers (SCHEDULE 13): new-padman protocol (0x80000100). Audio leftovers (SCHEDULE 14): keep PCM, `--audio-out`.
4. VIF/VU leftovers (when a run needs them): VIF0 + VU0 microprograms, real path arbitration, ESIN/EATAN*/EEXP.
5. Other syscalls seen (unimplemented, return 0): RemoveDmacHandler 19, Set/GetOsdConfigParam 74/75,
   GetOsdConfigParam2 111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116.
6. Timer leftovers (D64), VU0 macro leftovers (VLQI/VSQI/…, R ops, BC2F/BC2T), GS leftovers (mipmaps, CSM2,
   DATE/DATM, dithering, fog, local→host), FPU flags; hardware checks of D49/D54/D63/D66 and the D70 region-clamp
   MIN > MAX rule.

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
