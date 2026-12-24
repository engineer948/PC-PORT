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
0. **Merged today:** D110 GS thread, D111 native per-instruction cost (11.7 → ~5.5 ms/VSync), D112 VU block engine
   (≈1.55×), D114 SIO2. TyraCraft (software GS) ≈101 → ≈59 ms/VSync, frame identical. **Agents may be running**
   (worktrees under `.claude/worktrees/`, based on this branch): D119+ disc boot blocker, D120 parallel software GS
   rasterizer, D121 native -O2/direct calls. On "stop": TaskStop all, keep worktrees; on "devam et": SendMessage
   them. Merge = cherry-pick, tests, mutation check, TyraCraft frame of the same build.
1. **Owner's own commercial disc** (owner copied it into the container under `/home/node/games/` — ELF + ISO; it
   never goes into the repo, and no name, serial, string or screenshot of it may appear in commits or docs): run the
   ELF with `--cd <iso> --native --cc gcc --native-dir /home/node/gwork/native --stop-at-vsync 4000 --save-dir
   /home/node/gwork/saves --frame-at 4000:/home/node/gwork/fr/x.png` from the ELF's folder. State: boots, 8 own IRX
   modules run on the IOP CPU, its first screen is drawn every frame, then it waits — likely pad/memory-card
   detection over SIO2 (D114 agent). `PCPORT_TRACE_IOP=1` logs SIF traffic.
2. **FPS (owner: Vulkan also ~15 FPS on TyraCraft):** CPU side per VSync 11 ms native + 8 ms VU1 + ~4 ms rest; GS
   replay on the owner's GPU was ~35 ms and synchronous → D110 overlap. Ask the owner for the `renderer vulkan: …`
   exit line when convenient.
3. **Release 1.0:** version 1.0.0, notes `docs/RELEASE_NOTES.md`; the session cannot tag (no token) — owner
   publishes. CI: lint fixed for Rust 1.101 (3956e8c); Windows + macOS test jobs red (logs need auth).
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
