# PC-PORT 1.0 — release notes (draft)

PC-PORT turns PS2 programs **you own and have dumped yourself** into PC programs for Linux, Windows and macOS. It
never decrypts anything and ships no game, BIOS or key. GPL-3.0-or-later.

## What 1.0 can do
- **Port builder window** (`pc-port gui`, or start PC-PORT with no arguments): pick a decrypted ELF or your own disc
  image, choose defaults, press Build. It makes a game folder with native code (when a C compiler is installed),
  and keeps a game list with a **Play** button. On the command line: `pc-port package`, `pc-port play <folder>`.
- **Native code for the main CPU:** the EE (R5900) is statically recompiled to C and compiled on your machine; code
  it could not see in advance runs in the reference interpreter and is learned for the next start. On the homebrew
  game TyraCraft 98.7 % of instructions run as native code.
- **Verified against an oracle:** every CPU instruction is checked against an in-repo reference interpreter
  (differential tests); 52 hardware test suites (ps2autotests, built from source) match a real PS2.
- **Graphics:** GS software renderer and a Vulkan renderer (`--renderer vulkan`), window with scaling, FSR 1
  upscaling, 4:3/16:9, F1 settings overlay. **Input:** keyboard and gamepads. **Sound:** SPU2 ADPCM voices + audsrv.
- **Disc and files:** ISO/BIN images (`cdrom0:`), host files, save folder per game.
- **IOP:** common modules are emulated at high level; a program's **own IOP modules now run on an IOP CPU** (new).
- **For AI clients:** an MCP server (`pc-port mcp`) with tools to find divergences, missing pieces and verify fixes.

## Honest limits
- **Commercial games mostly do not run yet.** Each one needs missing PS2 pieces (IOP libraries such as libsd,
  IPU/MPEG video, memory cards, more kernel calls). Progress is made one generic PS2 feature at a time — never with
  game-specific code.
- **Speed:** TyraCraft runs at about a quarter of full speed (GS drawing and VU1 are the bottlenecks).
- Disc images run in the interpreter only (no native code yet).
- Windows test suite currently fails in CI; macOS builds are unsigned (right click → Open the first time).

## Packages
Flatpak (main Linux format), .deb, .rpm, .tar.gz; Windows .msi and zip; macOS universal tar.gz. Native code needs a
C compiler (clang or gcc; the Flatpak includes gcc).
