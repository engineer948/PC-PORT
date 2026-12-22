# NEXT — handoff for the next session

Read `CLAUDE.md`, `docs/AUTOMATION.md` (§2 branch/PR, §3 subagents, §4b day-by-day tasks), `docs/STATUS.md`,
`docs/LESSONS.md` first. Principles: DECISIONS D17 (generic PS2 conversion), D18 (no closed source), D19 (licenses),
D40 (library HLE). Before every push: `cargo fmt --all` + `cargo +stable clippy --workspace --all-targets
--features pc-port/gamepad,pc-port/audio,pc-port/gui -- -D warnings`. Linux gamepad/audio builds need `libudev-dev
libasound2-dev` (Fedora: `systemd-devel alsa-lib-devel`). **Every web search/fetch → `.quarantine/web/` + scan-injection.**
## Where we are (2026-12-22 evening, owner goal: 1.0 by 2026-12-25)
- Branch `ccr-53e56fba-4px09l` is pushed with D97–D99 + GUI; **no PR yet** (this Podman session had no `gh`/token;
  the owner opens it: github.com/engineer948/PC-PORT/compare/main...ccr-53e56fba-4px09l). Then: CI result
  (`scripts/ci-wait.sh <sha>`), merge per AUTOMATION §2; the release workflow builds the **Flatpak** artifact on that
  PR (packaging files changed) — the owner wants the Flatpak most; fix its job first if it fails.
- **D96 verified:** TyraCraft no longer rises by itself (interpreter, before/after frames at VSync 2700–3400).
- **D97 (21c part 1):** data code pointers → 3 400 extra entries on TyraCraft (42 961 functions); `run --native`
  to VSync 3000: **98.7 % of instructions native** (D86 had 42 %), gcc build 436 MB C / 187 parts ≈ 6 min here.
- **D98 (21d):** `pc-port package` (folder + launcher mode + zip), settings keys renderer/native/cd_timing + F1 rows,
  `pc-port gui` (eframe 0.33.3/glow, rfd xdg-portal). **The window was never opened** (no display here).
- **D99 (21b):** EFU unit model (`arch-vu/src/efu.rs`, from ARMSX2 GPL-3.0+): 208/208 real-PS2 lines in unit tests.
## ORDER
1. **PR + CI + Flatpak** (above). Remove `vu/lower/efu` from `scripts/ps2autotests/known-failures.txt` only when
   the CI ps2autotests job (built from source) passes it.
2. **Owner checks on Fedora** (ask for screenshots/terminal output): `pc-port gui` look and Build → Play with
   TyraCraft (native on); Flatpak install + GUI; walking/jumping/blocks in the world; `run --window --renderer vulkan
   --native` FPS line.
3. **Native timing differs from the interpreter:** with the same pad script the native run (VSync 3000) shows another
   world and hotbar slot 2 (interpreter: slot 1). Run `diverge tyracraft.elf --pad-script "$(cat
   scripts/tyracraft-newworld.pad.txt)"` (D85) and find the first difference (clock per chunk? Count/T3? D83 open
   items: COP0 Count only updates when the runtime runs, `clk + 1` bus clock untested at VSync boundaries).
   Top interpreted pcs left: 0x256e28, 0x22b750, 0x1148e4 (check why they are not entries).
4. **21c part 2:** background learner thread during `--window` play (D97 last bullet); DECISIONS first.
5. **21d leftovers (decide, small):** Windows console window on double click (`windows_subsystem` only for
   launcher/GUI starts?), Flatpak `xdg-open` for "Open folder", `.desktop` Icon, macOS `.app` unsigned.
6. **21e release** (SCHEDULE): version bump, honest release notes, assets; the session cannot tag → "Publish
   release" link for the owner (AUTOMATION §5).
7. 21b (b): should FPU ADD/DIV/SQRT and VU FMAC move to the D99 unit model? (all 51 suites + `pcport_rt.h` mirror).
   Then SCHEDULE 22 (memory card) onward.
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
