# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs; §3 subagents, §4b day-by-day big tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion, no per-game hacks), D18 (no closed
source), D19 (licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Before every push: `cargo fmt --all` +
`cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain, LESSONS).

## Where we are (2026-12-11, after D69 + D70)
- **North star TyraCraft** (D28/D29) shows its first real screen: the textured **language menu** (1598 VSyncs in 3G
  instructions), after FILEIO got directories + a writable save overlay (D69: `pcport-saves/` next to the ELF). It
  now waits for a pad button: our pad HLE (D67) always reports "nothing pressed". audsrv (RPC 0x0870884e fn
  0/8/3/22/23) is still unanswered ("AUDSRV returned error"). The ELF + assets are uploaded per session (sha256
  f4f62a54…7b1eb; assets = github.com/Wellinator/tyracraft release v0.86.140 `ASSETS.7z`, owner's link) into
  `.quarantine/tyracraft-assets/` (never commit; `CHANGELOG.md` there is UTF-16 → benign scan-injection flags).
- **Vulkan 2 done** (D70): `gpu-ps2::Gs::record` → `gpu-vk::hwpack::pack` → `hwraster::HwRaster::draw` (compute
  shader `crates/gpu-vk/shaders/raster.comp`, committed SPIR-V; rebuild with `scripts/build-shaders.sh`, a test
  checks the source hash). Bit-exact vs the software renderer for flat/Gouraud/FST textures; not wired into runs.

## ORDER
1. **OWNER GOAL (2026-12-11): TyraCraft must open and be PLAYABLE in the window.** Do this first, before the next
   SCHEDULE item. It pulls SCHEDULE 12 + 13 forward; the input/window parts need no ELF, so do them even when the ELF
   is not in `.quarantine/`. Steps, each with tests:
   a. **Host input → `Pads::input`** (D67): keyboard in `run --window` (winit key events, default bindings: arrows =
      D-pad, X/Z/S/A = Cross/Circle/Square/Triangle, Enter = Start, Backspace = Select, Q/E = L1/R1; a bindings file
      next to the port later); gamepad via an open-source crate (license check, DECISIONS entry) if it fits the budget.
   b. **Headless button script** for tests and north-star runs: `run --pad-script "<vsync>:<buttons>,…"` (deterministic),
      then press Cross on the language menu and measure the next stop with the ELF:
      `cargo run --release -p pc-port -- run .quarantine/tyracraft-assets/tyracraft.elf --max-steps 3000000000 --frame f.png`
      (~2.5 min); fix each stop like before (DECISIONS entry per fix, no per-game hacks, D17).
   c. **Live window loop** (SCHEDULE 12): continuous run, real-time VSync pacing (59.94 Hz NTSC, fake-clock tests),
      unthrottled option — the game must feel normal speed in `--window`.
   d. **audsrv HLE** (SCHEDULE 14 facts: ps2sdk `ee/rpc/audsrv`, AFL-2.0 → facts only): answer init/format/volume/play
      with success (silence first, real audio output later) so the game stops logging "AUDSRV returned error".
   e. Speed check: if the interpreter is too slow for real time in the window, measure and note it in STATUS
      (native ports = SCHEDULE 18/19; a release build is required).
   The ELF + assets come from the owner per session (sha256 f4f62a54…7b1eb; assets = github.com/Wellinator/tyracraft
   release v0.86.140 `ASSETS.7z`, owner's link) → `.quarantine/tyracraft-assets/`, never commit.
2. **Big tasks: `docs/SCHEDULE.md`** (first item not `done`) → **SCHEDULE 11 Vulkan 3**: in `raster.comp` + `hwpack`
   add alpha blending (ALPHA, incl. 16-bit destination alpha 0x80), depth test + Z write (PSMZ32/24/16/16S block
   tables — port `BLOCK32Z`/`BLOCK16Z`/`BLOCK16SZ` from `gpu-ps2/src/mem.rs`), alpha test (AFAIL modes), indexed
   textures + CLUT (upload `Gs::clut` per draw call: add it to `DrawCall` or a CLUT snapshot buffer), lines. Each
   feature: extend `crates/gpu-vk/tests/hwdiff.rs` random scenes (bit-exact; Z interpolation needs i128 in the
   reference → check int64 overflow ranges in the shader first). Then wire it: `run --window --renderer vulkan`
   replaying each frame's draw calls over the VRAM at frame start, transfers/copies included (VRAM writes between
   draws must be recorded too — design it in DECISIONS).
3. Pad leftovers (SCHEDULE 13): new-padman protocol (0x80000100), key bindings file next to the port.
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
