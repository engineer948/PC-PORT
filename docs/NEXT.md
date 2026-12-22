# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (§2 branch/PR, §3 subagents, §4b day-by-day tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion), D18 (no closed source), D19 (licenses),
D40 (library HLE). Before every push: `cargo fmt --all` + `cargo +stable clippy --workspace --all-targets
--features pc-port/gamepad,pc-port/audio,pc-port/gui -- -D warnings`. Linux gamepad/audio builds need `libudev-dev
libasound2-dev` (Fedora: `systemd-devel alsa-lib-devel`). **Every web search/fetch → `.quarantine/web/` + scan-injection.**
## Where we are (2026-12-22 night, owner goal: 1.0 by 2026-12-25; owner: "after the IOP, do the rest without asking")
- Branch `ccr-53e56fba-4px09l` pushed (D97–D103 + GUI game list). Owner opened the PR; CI: Linux/Fedora/lint/
  hardware-truth (52/52 incl. efu)/Flatpak green, **Windows test red (owner: fix last, Linux first)**, macOS runner
  not acquired (GitHub capacity).
- Owner's own commercial disc ELF (never name it in the repo): D100 SetSyscall table, D102 ERET + GetEntryAddress,
  D103 Deci2Call = -1 got it past three EE-kernel hangs; now it waits on **its own IRX module** (RPC server
  0x00123456 func 0, LOADFILE func 255, server 0x80001300 unanswered, `iop_modules` empty) → needs an IOP CPU.
- GUI (D101): game list + Play (`pc-port play <dir>`), empty output → `~/PC-PORT Games/<name>`. Never opened here.
- TyraCraft: ~15 FPS even with Vulkan (owner). Software profile/VSync: GS 74 ms, VIF/VU1 14 ms, EE native 13 ms.
## ORDER
1. **Owner retests the commercial ELF** with the IOP CPU (D104): `./gow probe <elf> --stop-at-vsync 600
   --pc-histogram-from 100 --profile --no-images --max-seconds 600 --max-steps 5000000000` (limits: steps ≤ 5e9,
   seconds ≤ 600) + `disasm` of the hot loop + `--json run … | python3 -c` printing `unimplemented_syscalls`,
   `unimplemented_rpc_calls`, `iop_modules`, `unimplemented_iop_imports`, `iop_faults`. Give one-line commands
   (long pasted lines get split). Expect next: libsd imports, IOP→EE RPC, alarms (D104 open list).
2. **Release 1.0 (21e):** version is 1.0.0, notes in `docs/RELEASE_NOTES.md`; merge the PR after CI, then the owner
   publishes a release with tag v1.0.0 (session cannot tag; AUTOMATION §5). Windows CI test is still red (main is
   green → caused on this branch; needs the job log from the owner).
3. **Speed:** Vulkan path — ask the owner for the `renderer vulkan: … replay N ms` line on TyraCraft (GS replay was
   ~35 ms/VSync on an RTX 5060). VU recompiler idea (D105: est. 5–10× on VU1). GS on its own thread.
4. Background compile while playing (D107 deferred part); SCHEDULE 22 memory card onward.
## Smaller open items
- Unimplemented syscalls seen: 74/75, 111, 90, 91, 107, 116. Leftovers: VIF0, VU pipeline timing, native traps on
  VCALLMS/CTC2 CMSAR1 (D93), timers (D64), GS (mipmaps, CSM2, DATE, fog). SPU2 (D76) ADSR/reverb/interp.
- D85 review items M2/L1/L2; FILEIO D69 leftovers; IR `Switch` terminator; MCP `list_failing`, `missing_hle`.
- Packaging: no per-game AppImage/Flatpak; licenses to re-check: parallel-GS, nxdk, libxenon, FidelityFX-SDK.
- UNVERIFIED: D94 self-suspend, BC1 quirk, Booth column 1, RSQRT datapath, VU VF latency 4, perf counter (D95),
  EFU P latency + adder underflow rule (D99).
## Commands
```
cargo build --release -p pc-port -p pc-port-port-rt --features gui
target/release/pc-port package <elf> --assets <dir> --out <dir> [--cc gcc] --json     # D98
target/release/pc-port run <elf> --native --cc gcc --profile --stop-at-vsync 3000 --pad-script "$(cat …)"
cargo run --release -p pc-port -- diverge <elf> --json --max-checks 2000      # first native divergence (D85)
```
TyraCraft files: release v0.86.140 (ELF sha256 f4f62a54…7b1eb, ASSETS.7z 2505a87b…a661) into
`.quarantine/tyracraft-assets/`; no 7z/py7zr? a scratch `sevenz-rust` tool works (LESSONS).
