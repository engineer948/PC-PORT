# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs), `docs/STATUS.md`, `docs/LESSONS.md` first.
Principles: DECISIONS D17 (generic PS2 conversion, hybrid engine, no per-game hacks), D18 (no closed source), D19
(licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Pacing: AUTOMATION §2–3. Before every push:
`cargo fmt --all` + `cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain, LESSONS).

## Where we are (2026-12-03, scheduled run)
TyraCraft (north star, D28/D29) runs past crt0, SIF/IOP boot, IOP reboot, 3 SBV patches (stubbed, D40) and draws
through the GS software renderer (first image, D39). Last measured stop: it **loads its IOP modules over RPC and
spins at 0x00210c94**. Since then (not yet measured against the ELF): HLE RPC servers LOADFILE + IOP heap, reply data,
RPC_RDATA (D41); FILEIO open/close/read/lseek (read-only, files next to the ELF) + CD clock (D42); real EE threads +
semaphores (D43); INTC + deterministic VSync, idle skip (D44); GS textures/blend/depth (D45, D46) and every GS
memory layout + CLUT + indexed/16-bit textures (D47) — tested with hand-built programs only. **Re-measure first** when the ELF is uploaded. Measure: `PCPORT_FROM_SOURCE=1
scripts/northstar.sh <elf>` (lists "IOP modules (HLE)" and "FILEIO open (HLE)"); picture: `pc-port run <elf>
--max-steps 60000000 --frame out.png`; debug: `pc-port disasm <elf> <addr>`, `run --json --trace-pc <addr>`. The ELF
is uploaded by the owner per session (sha256 f4f62a54…7b1eb, `.quarantine/`, never committed). The stop point is
always the next task (D28).

## ORDER (owner 2026-12-01/02: north star first, graphics early; owner 2026-12-02: keep going, ELF upload comes later)
1. **If the ELF is available:** re-run northstar; check 9 modules are listed, no 0x80000006/03/01 calls remain
   unimplemented, FILEIO opens resolve (copy the data files TyraCraft needs next to the ELF in `.quarantine/`); then
   follow the new stop point (a `TRAP_DEADLOCK` stop = a wait no VSync ends: timers/alarms/event flags next). Small FILEIO follow-ups only if the run asks for them: GETSTAT 12, DOPEN/DREAD/DCLOSE
   9–11, writes to fd 1/2 (tty), case-insensitive lookup for `cdrom0:` paths, a host root for native ports.
2. **GS + VU path** (next without the ELF): textures, blending, depth/alpha test, all layouts + CLUT CSM1 done
   (D45–D47). Next, in order: (a) bilinear filtering (TEX1 MMAG/MMIN, LCM/L/K; mipmaps later) in
   `crates/gpu-ps2/src/raster.rs` `shade`; (b) local→local transfers (TRXDIR 2, BITBLTBUF SBP/SBW/SPSM, TRXPOS
   SSAX/SSAY/DIR) via `mem::locate` — games copy CLUTs/textures in VRAM; (c) GS CSR/FINISH/SIGNAL/LABEL privileged
   regs in `crates/runtime-ps2/src/devices.rs`; (d) VIF1 → VU1 (Tyra draws 3D through VU1 microcode: VU1
   interpreter first, big — plan it in DECISIONS before coding). Vulkan layer after that, tested against the
   software renderer (ROADMAP Phase 1 item 8). Small leftovers: CSM2 CLUT (TEXCLUT), DATE/DATM, dithering, fog.
3. **CPU as the run demands**: FPU/VU0 arithmetic (plan in D34: PS2 float ops on i32 patterns, Rust + C reference),
   more MMI, MFSA/MTSA, MULT1/DIV1; verify encodings with the Ghidra EE spec (accelerator A).
4. Other syscalls seen (unimplemented, return 0): SetGsCrt 2, RemoveDmacHandler 19, _DisableDmac 23,
   Set/GetOsdConfigParam 74/75, GetOsdConfigParam2 111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116.
5. **Native ports + devices**: lifted loads/stores must use the same device bus as the interpreter (D38).
6. Then ROADMAP: settings overlay (F1) + resolution scaling + FSR 1; audio, pad, CDVD; packaging of user ports.

## PS2 accelerators (owner 2026-12-01) — weave in where they fit
- A. Ghidra EE spec (Apache-2.0): verify UNVERIFIED R5900 encodings, generate MMI/FPU tables.
- B. `pc-port diverge <elf>` + MCP `diverge`: interpreter vs native, first diverging function (basis of D20).
- C. Generated syscall name table from ps2sdk `syscallnr.h` facts (numbers verified 2026-12-01).
- D. Incremental rebuild cache (hash lifted IR per function).
- E. ps2sdk samples + GS command-stream tests in CI (AFL-2.0: build only, never copy); "N of M samples work".
- G. `missing_report` (CLI + MCP): counts of missing syscalls / RPC calls / GS features per run, no game data.
- H. MCP fix workflow (D20): diverge → missing_report → fix → run_tests → rebuild.

## Smaller open items
- IR: `Switch`/indirect-jump terminator, `TrapIf`. MCP: `disasm`, `run` (with frame), `list_failing`, `missing_hle`.
- Security leftovers: spaced-letter detector bypass; L2 rest (O_NOFOLLOW/openat).
- GS tables (D47, D39, D46) are from memory: when a hardware capture or a second open implementation (license
  check first) is available, compare `mem::locate` for all 13 formats (LESSONS).
- Licenses to re-check before use: parallel-GS, nxdk, libxenon, FidelityFX-SDK. Verify README MCP config paths.
- Packaging: AppImage not produced; rpm has no install smoke test. Release notes for the next version: PS2 core,
  HLE IOP, GS renderer (first image) — prepare when the owner wants a release (AUTOMATION §5).
- TyraCraft source build in CI stays blocked (Tyra's Dockerfile downloads a closed `vcl` binary; D29, owner's
  options: open VCL replacement / prebuilt ELF (current) / ps2sdk-gsKit VU1 samples first).

## Commands
```
cargo build --workspace && cargo test --workspace
cargo fmt --all && cargo +stable clippy --workspace --all-targets -- -D warnings
PCPORT_FROM_SOURCE=1 scripts/northstar.sh <file.elf>          # progress report (stop pc, syscalls, RPC, DMA, GS)
cargo run --release -p pc-port -- run <elf> --frame out.png    # render the displayed frame
cargo run -p pc-port -- disasm <elf> <addr> --count 32
```

## Open questions for the owner
- None open. Decided this session: SBV patches → library HLE stubs (D40), GS software renderer before IOP work.
