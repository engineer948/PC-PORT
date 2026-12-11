# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs; §3 subagents, §4b day-by-day big tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion, no per-game hacks), D18 (no closed
source), D19 (licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Before every push: `cargo fmt --all` +
`cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain, LESSONS).

## Where we are (2026-12-11, after D68 Vulkan 1)
`pc-port run <elf> --window` shows the GS software frame live through Vulkan (crate `gpu-vk`, winit, resumable
`runtime-ps2::Session`; D68); offscreen tests run on Mesa lavapipe in Linux CI. R5900 MMI is complete (368 instructions). TyraCraft (north star, D28/D29) now passes renderer,
audio and **pad init** (padman HLE, D67) and stops on its own assertion screen **"Failed to load
host:textures/gui/splash/tyracraft.png"** (png_loader.cpp:39): it reads its asset folder through FILEIO `host:`.
audsrv (RPC server 0x0870884e, fn 0/8/3/22) is unanswered ("AUDSRV returned error"). The ELF is uploaded by the owner
per session (sha256 f4f62a54…7b1eb, `.quarantine/`, never committed).
Measure: `PCPORT_FROM_SOURCE=1 scripts/northstar.sh <elf> 3000000000` (~25 s release; not while agents build).

## ORDER
1. **North star (ELF + assets in `.quarantine/`):** assets = github.com/Wellinator/tyracraft release v0.86.140
   `ASSETS.7z` (owner's link; extract into `.quarantine/tyracraft-assets/`, copy the ELF next to it, never commit).
   Stop: save-dir creation over **fileXio** (RPC server 0x80000001: fn 11 polled 34931×, fn 7, fn 9). Identify the
   functions from ps2sdk `ee/rpc/filexio` (AFL-2.0, facts only), decide host write access for `host:saves/` (D42 is
   read-only: a sandboxed writable save dir next to the port, DECISIONS entry), then why the frame stays black
   (8737 prims, 0 textured). Run: `pc-port run .quarantine/tyracraft-assets/tyracraft.elf --max-steps 3000000000`.
2. **Big tasks: `docs/SCHEDULE.md`** (first item not `done`). Next: **SCHEDULE 10 Vulkan 2** — hardware raster of
   sprites/triangles (flat, Gouraud, textured) into a VRAM-mirroring target, compared with `gpu-ps2` per primitive.
   Needs shaders: decide the SPIR-V source (prebuilt `.spv` committed from GLSL via glslang in CI, or a pure-Rust
   compiler crate such as naga — license check, DECISIONS entry). Build on `gpu-vk` (`Gpu`, `record_frame`,
   `render_offscreen` readback; tests skip without Vulkan, `PCPORT_REQUIRE_VULKAN=1` on Linux CI). Install lavapipe +
   validation layer + Xvfb locally first (LESSONS 2026-12-11). Window leftovers: 4:3 display aspect (SCHEDULE 17),
   pacing (12), the deb/rpm packages do not declare libxkbcommon-x11 / libvulkan1 (only needed for `--window`).
3. audsrv HLE (SCHEDULE 14, pulled forward if the north star needs it): identify fn 0/8/3/22 from ps2sdk
   `ee/rpc/audsrv` (AFL-2.0 → facts only, CREDITS) and answer init/format/volume with success.
4. Pad leftovers (SCHEDULE 13): host keyboard/gamepad → `Pads::input`, new-padman protocol (0x80000100,
   `pad_data_new`), key bindings next to the port.
5. VIF/VU leftovers (when a run needs them): VIF0 + VU0 microprograms, real path arbitration, ESIN/EATAN*/EEXP.
6. Other syscalls seen (unimplemented, return 0): RemoveDmacHandler 19, Set/GetOsdConfigParam 74/75,
   GetOsdConfigParam2 111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116.
7. Timer leftovers (D64), VU0 macro leftovers (VLQI/VSQI/…, R ops, BC2F/BC2T), GS leftovers (mipmaps, CSM2,
   DATE/DATM, dithering, fog, local→host), FPU flags; hardware checks of D49/D54/D63/D66 (SA representation,
   PHMADH/PHMSBH odd words).

## Accelerators (owner 2026-12-01) — weave in where they fit
A Ghidra EE spec · B `diverge` · C syscall name table · D incremental rebuild cache · E ps2sdk samples in CI ("N of
M samples work") · G `missing_report` · H MCP fix workflow (D20).

## Smaller open items
- IR: `Switch`/indirect-jump terminator, `TrapIf`. MCP: `disasm`, `run` (with frame), `list_failing`, `missing_hle`.
- Security leftovers: L2 rest (O_NOFOLLOW/openat). Scanner also lives in github.com/engineer948/injectguard (MIT, D57):
  once on crates.io, replace `crates/scan` with that dependency (pinned, DECISIONS entry).
- GS tables (D39, D46, D47) and filtering/IMR bits (D48), the D49 float model: from memory — verify with hardware.
- Licenses to re-check before use: parallel-GS, nxdk, libxenon, FidelityFX-SDK. Verify README MCP config paths.
- Packaging: AppImage not produced; rpm has no install smoke test. Release notes for the next version when the owner
  wants a release (AUTOMATION §5).
- TyraCraft source build in CI stays blocked (closed `vcl` binary, D29).

## Commands
```
cargo build --workspace && cargo test --workspace
cargo fmt --all && cargo +stable clippy --workspace --all-targets -- -D warnings
PCPORT_FROM_SOURCE=1 scripts/northstar.sh <file.elf> 3000000000   # progress report
cargo run --release -p pc-port -- run <elf> --max-steps 3000000000 --frame out.png
cargo run -p pc-port -- disasm <elf> <addr> --count 32
```

## Open questions for the owner
- None. Decided 2026-12-03: **no permission allow-rule** for PRs — the owner wants to approve every time. A scheduled
  run whose PR creation/merge is refused pushes its branch and reports it under "ONAY GEREKİYOR" (AUTOMATION §4b).
