# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs; §3 subagents, §4b day-by-day big tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion, no per-game hacks), D18 (no closed
source), D19 (licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Before every push: `cargo fmt --all` +
`cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain, LESSONS).

## Where we are (2026-12-08, after D59 VU1 part 1 + D60 lower ops part 1; TyraCraft state from 2026-12-04)
TyraCraft (north star, D28/D29) boots, loads 10 IOP modules, prints its log through FILEIO (D50) and initializes its
renderer, then **deadlocked in WaitSema (syscall 68) at 0x002a49e8** after 722 VSyncs (measured 2026-12-04); GIF DMA
ran once, 0 primitives. Since then DMA-end interrupts (D55) — the likely fix, **unconfirmed**. Measure:
`PCPORT_FROM_SOURCE=1 scripts/northstar.sh <elf> 3000000000`. The ELF is uploaded by the owner per session (sha256
f4f62a54…7b1eb, `.quarantine/`, never committed) — scheduled sessions usually do not have it.
VU1: `crates/arch-vu` = oracle interpreter (`Vu::new(VuKind::Vu1)`, `put_pair`, `start(pc)`, `run(max)` → `Stop`);
upper ops complete, lower ops part 1 (D60). runtime-ps2 `Devices` owns `vu0`/`vu1`, memories mapped on the EE bus.

## ORDER
1. **North star (small, only with the ELF):** re-measure. If it still deadlocks in WaitSema: `run --json --trace-pc
   0x002a49e0` (a0 = sema id), disasm the caller, find who should `iSignalSema`. A stop on `trap 0x102` (VCALLMS /
   CTC2 vi31 = VU start) or VIF traffic means SCHEDULE 4–6 (VU1/VIF1) — expected, Tyra draws through VU1.
2. **Big tasks: `docs/SCHEDULE.md`** (first item not `done`; AUTOMATION §4b). Next: **SCHEDULE 4 rest** (partial):
   in `crates/arch-vu/src/isa.rs` (`decode_lower`) + `interp.rs` (`Vu::lower`, `Vu::step`):
   - branches B/BAL/JR/JALR/IBEQ/IBNE/IBLTZ/IBGTZ/IBLEZ/IBGEZ (opcodes 0x20/0x21/0x24/0x25/0x28/0x29/0x2C–0x2F,
     11-bit signed offset in pairs, target = pc + 8 + off × 8, link = return pair index); a delay slot = the next pair.
     Needs an `npc` in `Vu` and a rule for a branch in the E-bit delay slot. Design first (DECISIONS D61).
   - FDIV unit DIV/SQRT/RSQRT/WAITQ (special2 0x38–0x3B, reuse `ps2vu::div_unit` + `status_div`), EFU (P: ESADD,
     ERSADD, ELENG, ERLENG, ESUM, ERCPR, ESQRT, ERSQRT, ESIN, EATAN*, EEXP, MFP, WAITP) — EFU only the ones a run
     needs; R ops (RINIT/RGET/RNEXT/RXOR), flag ops (FSAND/FSEQ/FSOR/FSSET, FMAND/FMEQ/FMOR, FCAND/FCEQ/FCOR/FCSET/
     FCGET), XTOP/XITOP (return 0 until VIF1, item 5). Every encoding from memory → UNVERIFIED in DECISIONS;
     cross-check the codes shared with macro mode (DIV/SQRT/RSQRT/WAITQ) against `arch-mips::isa::decode` like
     `crates/arch-vu/tests/lower.rs::shared_codes_match_the_ee_decoder`.
   - Microprogram tests with loops (IBNE countdown) + E bit; mutation-check.
   Then SCHEDULE 5 = VIF1 part 1 (MSCAL starts `Devices::vu1`).
3. Other syscalls seen (unimplemented, return 0): RemoveDmacHandler 19, Set/GetOsdConfigParam 74/75,
   GetOsdConfigParam2 111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116.
4. VU0 macro leftovers (only when a run needs them): VLQI/VSQI/VLQD/VSQD/VILWR/VISWR (VU0 data memory), R ops
   (VRNEXT/VRGET/VRINIT/VRXOR), BC2F/BC2T. VCALLMS can now run `Devices::vu0` (`arch-vu`, VuKind::Vu0) once lower ops are complete.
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
