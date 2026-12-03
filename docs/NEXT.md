# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs; §3 subagents, §4b day-by-day big tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion, no per-game hacks), D18 (no closed
source), D19 (licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Before every push: `cargo fmt --all` +
`cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain, LESSONS).

## Where we are (2026-12-04, after D49 FPU + D50 FILEIO tty)
TyraCraft (north star, D28/D29) boots, loads 10 IOP modules, prints its log through FILEIO (D50) and initializes its
renderer ("RendererCore3D initialized!"), then **deadlocks in WaitSema (syscall 68) at 0x002a49e8** after 722 VSyncs;
GIF DMA ran once (20 qwords), 0 primitives, display 512×448 set (SetGsCrt = syscall 2, unimplemented). Measure:
`PCPORT_FROM_SOURCE=1 scripts/northstar.sh <elf> 3000000000`; log + picture: `pc-port run <elf> --max-steps
3000000000 --frame out.png`. The ELF is uploaded by the owner per session (sha256 f4f62a54…7b1eb, `.quarantine/`,
never committed) — scheduled sessions usually do not have it. The stop point is the next task (D28).

## ORDER
1. **North-star deadlock (small, only with the ELF):** find who should signal the semaphore. Likely a DMA-end
   interrupt: DMAC cause (INTC 1) + per-channel handlers (AddDmacHandler, D_STAT CIS bits, D_PCR CPC) are not raised
   when GIF/VIF DMA completes (`crates/runtime-ps2/src/devices.rs` `run_dma`, `lib.rs` `service_interrupts`).
   Debug: `run --json --trace-pc 0x002a49e0` (a0 = sema id), disasm the caller, look for `iSignalSema` in handlers.
   Also implement SetGsCrt (2) → store mode, it is now called.
2. **Big tasks: `docs/SCHEDULE.md`** (one item per scheduled day, first item not `done`; AUTOMATION §4b). Next:
   VU0 macro mode part 1.
3. Other syscalls seen (unimplemented, return 0): SetGsCrt 2, RemoveDmacHandler 19, _DisableDmac 23,
   Set/GetOsdConfigParam 74/75, GetOsdConfigParam2 111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116.
4. GS leftovers when a run needs them: mipmaps, CSM2 CLUT, DATE/DATM, dithering, fog, local→host.
5. FPU leftovers: FCR31 O/U/D/I flags (only if code reads them), hardware check of the D49 model (add guard bits).

## Accelerators (owner 2026-12-01) — weave in where they fit
A Ghidra EE spec · B `diverge` · C syscall name table · D incremental rebuild cache · E ps2sdk samples in CI ("N of
M samples work") · G `missing_report` · H MCP fix workflow (D20).

## Smaller open items
- IR: `Switch`/indirect-jump terminator, `TrapIf`. MCP: `disasm`, `run` (with frame), `list_failing`, `missing_hle`.
- Security leftovers: spaced-letter detector bypass; L2 rest (O_NOFOLLOW/openat).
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
