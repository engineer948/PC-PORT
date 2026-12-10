# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (scheduled runs; §3 subagents, §4b day-by-day big tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion, no per-game hacks), D18 (no closed
source), D19 (licenses), D40 (library HLE rules). Plan: `docs/ROADMAP.md`. Before every push: `cargo fmt --all` +
`cargo +stable clippy --workspace --all-targets -- -D warnings` (CI toolchain, LESSONS).

## Where we are (2026-12-10, after D64 EE timers + D65 MMI part 1)
TyraCraft (north star, D28/D29) no longer deadlocks: the WaitSema stop was an alarm sleep on EE Timer 1 (D64). With
PLZCW (D65) it runs 3G instructions, draws its own **assertion screen "padPortOpen failed!" (src/pad/pad.cpp:38)**
at 640×448 (35 primitives) and keeps re-sending GIF DMA (6.3M transfers). Unanswered IOP RPCs: server 0x8000010f
fn 1 (padman, by id range — check), server 0x0870884e fn 0/8/3/22 (identify from ps2sdk, facts only). The ELF is
uploaded by the owner per session (sha256 f4f62a54…7b1eb, `.quarantine/`, never committed).
Measure: `PCPORT_FROM_SOURCE=1 scripts/northstar.sh <elf> 3000000000` (~25 s release), frame: `run --frame f.png`.

## ORDER
1. **North star (only with the ELF): pad HLE** — the next stop. Identify both RPC servers from ps2sdk (padman EE
   client `ee/rpc/pad/src/libpad.c`, server ids, function numbers, reply layouts; AFL-2.0 → facts only, CREDITS) and
   answer padInit/padPortOpen/padGetState with "pad connected, no buttons" (DMA buffer the game reads; libpad polls
   a 256-byte-aligned EE buffer). This is the first part of SCHEDULE 13; do it as a north-star item.
2. **Big tasks: `docs/SCHEDULE.md`** (first item not `done`). Next: **SCHEDULE 8 MMI 2** (PLZCW already done in D65):
   PMULT*/PDIV*/PMADD*/PHMADH…, MULT1/DIV1/MADD1, PSLL*/PSRL*/PSRA* + variable shifts, PEXT*/PPAC*/PINT*/PCPY*/
   PEXCH*/PROT3W/PREVH, PABS*/PADSBH, SA register + QFSRV/MTSA*, PMFHL.SLW/SH, PMFHI/PMFLO/PMTHI/PMTLO. Encodings: the
   ghidra-emotionengine table in `arch-mips/src/mmi.rs` style (CREDITS); semantics NOT from its macros (D65). Pattern:
   `mmi.rs` oracle + `lift.rs` lane builder (`mmi_half`); update the hard-coded counts (fuzz.rs ×2, decode.rs,
   difftest.rs) and reserved-word fixtures (LESSONS).
3. VIF/VU leftovers (when a run needs them): VIF0 + VU0 microprograms, real path arbitration, ESIN/EATAN*/EEXP,
   hardware check of D63 details.
4. Other syscalls seen (unimplemented, return 0): RemoveDmacHandler 19, Set/GetOsdConfigParam 74/75,
   GetOsdConfigParam2 111, Copy 90, GetEntryAddress 91, sceSifStopDma 107, SetSyscall 116.
5. Timer leftovers (D64): gate modes, HOLD latching, timers in native ports; hardware check of register/bit layout.
6. VU0 macro leftovers: VLQI/VSQI/VLQD/VSQD/VILWR/VISWR, R ops, BC2F/BC2T; VCALLMS → `Devices::vu0`.
7. GS leftovers when a run needs them: mipmaps, CSM2 CLUT, DATE/DATM, dithering, fog, local→host.
8. FPU/VU leftovers: FCR31 O/U/D/I flags; hardware check of D49/D54; dead-flag elimination (SCHEDULE 29).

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
