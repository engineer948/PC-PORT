# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs), `docs/STATUS.md`, `docs/LESSONS.md` first.
Principles: DECISIONS D17 (generic PS2 conversion, hybrid engine, no per-game hacks), D18 (no closed source), D19
(licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Pacing: AUTOMATION §2–3. Before every push:
`cargo fmt --all` + `cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain, LESSONS).

## Where we are (2026-12-02, scheduled run)
TyraCraft (north star, D28/D29) runs past crt0, SIF/IOP boot, IOP reboot, 3 SBV patches (stubbed, D40) and draws
through the GS software renderer (first image, D39). Last measured stop: it **loads its IOP modules over RPC and
spins at 0x00210c94**. This run added the HLE RPC servers LOADFILE (fn 0/6) + IOP heap (fn 1/2), IOP RAM, reply data
and RPC_RDATA (D41) — tested with hand-built packets only; the ELF was not uploaded, so **re-measure first** when it
is. Measure: `PCPORT_FROM_SOURCE=1 scripts/northstar.sh <elf>` (now also lists "IOP modules (HLE)"); picture:
`pc-port run <elf> --max-steps 60000000 --frame out.png`; debug: `pc-port disasm <elf> <addr>`,
`run --json --trace-pc <addr>`. The ELF is uploaded by the owner per session (sha256 f4f62a54…7b1eb, `.quarantine/`,
never committed). The stop point is always the next task (D28).

## ORDER (owner 2026-12-01/02: north star first, graphics early, "a then b" done)
1. **HLE IOP RPC servers, step 2** (`crates/runtime-ps2/src/iop.rs`, D41 pattern: `serve()` reads args at
   `sd + 0x100` in IOP RAM, returns reply words). If the ELF is available: re-run northstar, check that 9 modules are
   listed and no 0x80000006/0x80000003 calls remain unimplemented, then follow the new stop point. Otherwise:
   - FILEIO 0x80000001 (D-entry first: workspace-confined, read-only, files next to the ELF; host paths are
     untrusted guest strings). Facts: ps2sdk `ee/kernel/src/fileio.c` + `common/include/fileio-common.h` (already
     scanned clean at commit b5d7430; re-clone into `.quarantine/` — it is not kept between sessions).
   - 0x80000593 fn 1: look the server id up in ps2sdk (grep the clone); unknown → keep counting it.
2. **Thread model** (D-entry first; replaces the D33 semaphore placeholders): CreateThread 32, StartThread 34,
   GetThreadId 47, ChangeThreadPriority 41, ReferThreadStatus 48, real WaitSema/SignalSema; cooperative scheduling
   in the interpreter loop is enough at first.
3. **Interrupts**: AddIntcHandler 16, _EnableIntc 20, GsPutIMR 113, VSync (GS CSR VSINT + INTC) so frame loops run;
   COP0 Count advancing (D31) at the same time.
4. **GS + VU path**: textures (TEX0/TEX1/CLAMP, PSMT8/4 + CLUT), alpha blending, depth test, PSMCT16; VIF1 → VU1
   (Tyra draws 3D through VU1 microcode: VU1 interpreter first); GS CSR/FINISH/SIGNAL. Vulkan layer after that,
   tested against the software renderer (ROADMAP Phase 1 item 8).
5. **CPU as the run demands**: FPU/VU0 arithmetic (plan in D34: PS2 float ops on i32 patterns, Rust + C reference),
   more MMI, MFSA/MTSA, MULT1/DIV1; verify encodings with the Ghidra EE spec (accelerator A).
6. Other syscalls seen (unimplemented, return 0): SetGsCrt 2, RemoveDmacHandler 19, _DisableDmac 23,
   Set/GetOsdConfigParam 74/75, GetOsdConfigParam2 111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116.
7. **Native ports + devices**: lifted loads/stores must use the same device bus as the interpreter (D38).
8. Then ROADMAP: settings overlay (F1) + resolution scaling + FSR 1; audio, pad, CDVD; packaging of user ports.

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
