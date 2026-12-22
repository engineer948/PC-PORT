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
1. **D104 IOP CPU is merged** (1174 tests green, carry mutation checked; TyraCraft on the merged branch reaches its
   world at VSync 2800, same frame as before; its usb/bdm modules are recorded `not_run`, the rest `hle`). **D105 VU1/VIF speed agent was interrupted**: its worktree `.claude/worktrees/agent-ad26e74e878506649`
   (based on `main`!) may hold commits — check `git -C <wt> log --oneline a853d54..`, cherry-pick what is green, or
   restart that task (bit-exact, ≥3× `vif_vu1`, frame PNG identical).
2. Owner retests the commercial ELF: `./gow probe <elf> --stop-at-vsync 600 --pc-histogram-from 100 --profile
   --no-images --max-seconds 600 --max-steps 5000000000` (limits: steps ≤ 5e9, seconds ≤ 600) + `disasm` of the hot
   loop + `--json run … | python3 -c` for `unimplemented_syscalls`/`unimplemented_rpc_calls`/`iop_modules`.
   Give the owner short one-line commands (long lines get split when pasted).
3. Vulkan path speed: ask the owner for the `renderer vulkan: … replay N ms` line on TyraCraft; GS replay was
   ~35 ms/VSync on an RTX 5060 (submissions/waits per chunk?).
4. ~~Native vs interpreter divergence~~ (D106): `diverge` finds none in 9462 checked runs, same seed; native frame at
   VSync 2800 is byte-identical to the interpreter's, at 3000 the same scene (clouds differ by a few pixels).
5. 21c part 2 background learner; 21d leftovers (`.desktop` Icon, Windows console window); 21e release notes;
   Windows CI test failure (needs the log; owner pastes it).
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
