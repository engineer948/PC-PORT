# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs; §3 subagents, §4b day-by-day big tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion, no per-game hacks), D18 (no closed
source), D19 (licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Before every push: `cargo fmt --all` +
`cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain, LESSONS).

## Where we are (2026-12-08, after D63: VIF1 complete + XGKICK, first VU1 triangle; TyraCraft state from 2026-12-04)
TyraCraft (north star, D28/D29) boots, loads 10 IOP modules, prints its log through FILEIO (D50) and initializes its
renderer, then **deadlocked in WaitSema (syscall 68) at 0x002a49e8** after 722 VSyncs (measured 2026-12-04); GIF DMA
ran once, 0 primitives. Since then DMA-end interrupts (D55) and the whole VU1/VIF1 path (D59–D63) — **unmeasured**.
Measure: `PCPORT_FROM_SOURCE=1 scripts/northstar.sh <elf> 3000000000`. The ELF is uploaded by the owner per session
(sha256 f4f62a54…7b1eb, `.quarantine/`, never committed) — scheduled sessions usually do not have it.
VU1 + VIF1: `crates/arch-vu` (all ops except ESIN/EATAN*/EEXP), `runtime-ps2/src/vif.rs` (`Vif1::word`, UNPACK,
i-bit stall/`resume`, `reset`), `devices.rs` (DMA ch 1 + FIFO 0x1000_5000, `vif1_reg_write`, ch-1 suspend,
`path3_held`). End-to-end example: `runtime-ps2/tests/vu1_triangle.rs`.

## ORDER
1. **North star (small, only with the ELF):** re-measure. If it still deadlocks in WaitSema: `run --json --trace-pc
   0x002a49e0` (a0 = sema id), disasm the caller, find who should `iSignalSema`. New stops to expect: `vif1.stopped`
   (reserved code), `vif1.vu_stop` = ESIN/EATAN/EEXP (implement in `arch-vu` like the other EFU ops), a VIF1 stall
   nobody clears (the game needs an INTC cause-5 handler that writes FBRST.STC — check `irq_causes`/STAT.VIS).
2. **Big tasks: `docs/SCHEDULE.md`** (first item not `done`; AUTOMATION §4b). Next: **SCHEDULE 7 MMI 1**: Ghidra EE
   SLEIGH spec as a *fact source only* (license check from its own LICENSE file — Ghidra is Apache-2.0, but check the
   processor module files' headers; download into `.quarantine/`, `scan-injection`, take encodings only, CREDITS
   with commit hash); verify our R5900 encodings + LESSONS "Unverified assumptions" (MADD/MADDU, SYNC.P); then
   parallel add/sub/saturating, compares, logic MMI ops on all layers (oracle, lifter, C; every-opcode difftest —
   update the hard-coded instruction counts in fuzz.rs ×2, decode.rs, difftest.rs, and the reserved-word fixtures,
   LESSONS). Split: Opus = design + saturation/lane semantics core; Sonnet = encodings table cross-check + tests.
3. VIF/VU leftovers (when a run needs them): VIF0 + VU0 microprograms (VCALLMS/CTC2 vi31 → `Devices::vu0`), real
   path arbitration (a PATH2 packet split across DIRECT commands with PATH3 in between interleaves today), ESIN/
   EATAN*/EEXP, hardware check of D63 details (V2/V3 missing components, fill = ROW, INTC cause 5, register offsets).
4. Other syscalls seen (unimplemented, return 0): RemoveDmacHandler 19, Set/GetOsdConfigParam 74/75,
   GetOsdConfigParam2 111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116.
5. VU0 macro leftovers (only when a run needs them): VLQI/VSQI/VLQD/VSQD/VILWR/VISWR (VU0 data memory), R ops
   (VRNEXT/VRGET/VRINIT/VRXOR), BC2F/BC2T. VCALLMS/CTC2 vi31 can now run `Devices::vu0`/`vu1` (`arch-vu` lower ops complete, D61) instead of trapping 0x102.
6. GS leftovers when a run needs them: mipmaps, CSM2 CLUT, DATE/DATM, dithering, fog, local→host.
7. FPU/VU leftovers: FCR31 O/U/D/I flags (only if code reads them); hardware check of the D49/D54 models (guard bits,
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
