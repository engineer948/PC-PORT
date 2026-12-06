# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs; §3 subagents, §4b day-by-day big tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion, no per-game hacks), D18 (no closed
source), D19 (licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Before every push: `cargo fmt --all` +
`cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain, LESSONS).

## Where we are (2026-12-06, after D54 VU0 macro part 2 + D55 DMA-end interrupts; TyraCraft state from 2026-12-04)
TyraCraft (north star, D28/D29) boots, loads 10 IOP modules, prints its log through FILEIO (D50) and initializes its
renderer ("RendererCore3D initialized!"), then **deadlocked in WaitSema (syscall 68) at 0x002a49e8** after 722 VSyncs
(measured 2026-12-04); GIF DMA ran once (20 qwords), 0 primitives. Since then: DMA-end interrupts run enabled DMAC
handlers and ack D_STAT CIS (D55), SetGsCrt is recorded — the likely fix, **unconfirmed**. Measure:
`PCPORT_FROM_SOURCE=1 scripts/northstar.sh <elf> 3000000000`; log + picture: `pc-port run <elf> --max-steps
3000000000 --frame out.png`. The ELF is uploaded by the owner per session (sha256 f4f62a54…7b1eb, `.quarantine/`,
never committed) — scheduled sessions usually do not have it. The stop point is the next task (D28).

## ORDER
1. **North star (small, only with the ELF):** re-measure. If it still deadlocks in WaitSema: `run --json --trace-pc
   0x002a49e0` (a0 = sema id), disasm the caller, find who should `iSignalSema` (DMAC handler of another channel? VIF1
   = channel 1, PATH3 GIF, an INTC cause, an alarm?). If it now stops on `trap 0x102` (VU microprogram start) or VIF
   traffic, that is SCHEDULE 3–6 (VU1/VIF1) — expected, Tyra draws through VU1.
2. **Big tasks: `docs/SCHEDULE.md`** (one item per scheduled day, first item not `done`; AUTOMATION §4b). Next:
   **SCHEDULE 3 = VU1 part 1**: design first (DECISIONS): new crate (e.g. `crates/arch-vu`) or module; VU1 state
   (vf0..31, vi0..15, ACC/I/Q/P/R, flags, 16 KiB data + 16 KiB micro memory), upper ops reuse `pc_port_ir::ps2vu`
   (`compute_flags`, `status_fmac`, `div_unit`, `itof/ftoi`, `clip_*`) — the same semantics the EE's VU0 macro mode
   uses (D51, D54); decode of the 64-bit upper/lower instruction pair; oracle-first (interpreter + known-value tests),
   VU memory visible over MMIO (0x1100_8000/0x1100_C000) in `runtime-ps2/src/devices.rs`. Timing simplifications
   (no pipeline stalls; Q/P written at once like D54) must be written down. Lower ops = SCHEDULE 4.
3. Other syscalls seen (unimplemented, return 0): RemoveDmacHandler 19, Set/GetOsdConfigParam 74/75,
   GetOsdConfigParam2 111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116.
4. VU0 macro leftovers (only when a run needs them): VLQI/VSQI/VLQD/VSQD/VILWR/VISWR (VU0 data memory), R ops
   (VRNEXT/VRGET/VRINIT/VRXOR), BC2F/BC2T. VCALLMS needs a VU0 micro interpreter (= the VU1 interpreter on VU0 memory).
5. GS leftovers when a run needs them: mipmaps, CSM2 CLUT, DATE/DATM, dithering, fog, local→host.
6. FPU/VU leftovers: FCR31 O/U/D/I flags (only if code reads them); hardware check of the D49/D54 models (guard bits,
   flag rules, MADD product overflow); dead-flag elimination in lifted code (performance, SCHEDULE 29).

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
