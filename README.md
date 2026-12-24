<div align="center">

# PC-PORT

**AI-assisted static recompilation of console executables into native Windows, Linux and macOS programs — where every AI output is machine-verified.**

[![CI](https://github.com/engineer948/PC-PORT/actions/workflows/ci.yml/badge.svg)](https://github.com/engineer948/PC-PORT/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/engineer948/PC-PORT?include_prereleases&label=release)](https://github.com/engineer948/PC-PORT/releases)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE)

[Website](https://engineer948.github.io/PC-PORT/) · [Releases](https://github.com/engineer948/PC-PORT/releases) · [Roadmap](docs/ROADMAP.md) · [Architecture](docs/ARCHITECTURE.md)

</div>

---

## What is it?

PC-PORT takes an executable **that you legally own and have dumped and decrypted yourself**, translates its machine code
into an architecture-independent IR, generates portable **C11**, and compiles it with clang into a **native program** —
not an emulator running the game, but the game's code turned into a real PC program.

The tedious work (finding functions, lifting rules, HLE stubs for system calls) is done by an **AI model over MCP**,
under one rule: **nothing unverified is accepted.** Every translation is checked by differential tests against an
in-repo reference interpreter (the *oracle*): random register and memory states, three layers that must agree bit for bit.

```
 executable ──► loader ──► discovery ──► lifter ──► IR ──► C11 ──► clang ──► native program
                                            │                         ▲
                     reference interpreter ─┴── must match ── IR eval ┴── compiled C
```

## Status

**Pre-alpha.** No game runs yet — this is the foundation.

| Component | State |
|---|---|
| IR, C11 generator, 3-layer differential testing | ✅ done |
| MCP server + CLI (`--json`), prompt-injection defenses | ✅ done |
| Packages: msi, zip, deb, rpm, Flatpak, tar.gz (Linux, macOS universal) | ✅ automated |
| PS2: ELF loader, EE CPU integer core (97 instructions, all verified) | ✅ done |
| PS2: hybrid runtime (native + interpreter fallback) | 🚧 next |
| PS2: rest of the CPU (128-bit, MMI, FPU), OS/IOP HLE, GS → Vulkan, VU, audio | ⏳ planned |
| Xbox 360, original Xbox, PS3, PS4 / Xbox One | ⏳ later |

Goal for PS2: convert games **generally and automatically** — no per-game code in the core. See [docs/ROADMAP.md](docs/ROADMAP.md).

### FAQ
- **Is this an emulator?** No. Emulators interpret or JIT the game at runtime. PC-PORT produces a native program ahead of time
  (with an embedded interpreter only as a safety net for code that cannot be seen in advance).
- **Can I download games here?** No. Never. You use your own legally obtained copies; the project contains no games, BIOS or keys.
- **Does it remove copy protection?** No. It never decrypts anything and never bypasses protection.
- **Does it use closed-source parts?** No. Everything is open source and GPL-3.0-compatible.
- **Prior art?** PC-PORT generalizes ideas proven by static recompilation projects such as N64Recomp / Zelda64Recomp,
  XenonRecomp and Unleashed Recompiled. They are an inspiration only; PC-PORT is not affiliated with them.

## Legal boundaries

These rules are not negotiable and are part of the design:

- **You supply the executables.** You must legally own them and must have already dumped and decrypted them yourself.
- **No decryption, no keys, no DRM circumvention.** PC-PORT never decrypts anything, never contains or derives keys, and never circumvents copy protection.
- **No copyrighted material in this repository.** No games, BIOS, firmware, keys or assets. Ever.
- **Clean-room only.** No leaked or proprietary SDKs. Contributions based on leaked material will be rejected.
- **GPL-2.0-only code cannot be copied** into this GPL-3.0-or-later project (for example RPCS3).
- **The test corpus is homebrew** built from open toolchains: ps2sdk, libxenon, nxdk, PSL1GHT and OpenOrbis.
- PlayStation, Xbox and other console names are trademarks of their respective owners. They are used here only to describe compatibility. This project is not affiliated with or endorsed by any of them.

## Roadmap

| Phase | Target | CPU / GPU work | Homebrew toolchain for tests |
|-------|--------|----------------|------------------------------|
| 0 | Core + toy CPU (done, pre-alpha) | IR, C11 generator, differential harness, 15-instruction toy CPU | none (in-repo toy assembler) |
| 1 | PlayStation 2 | MIPS R5900 + VU | ps2sdk |
| 2 | Xbox 360 | PowerPC Xenon + VMX128 | libxenon |
| 3 | Original Xbox | x86-32 + NV2A | nxdk |
| 4 | PlayStation 3 | Cell PPU (reuses the PowerPC lifter) + SPU | PSL1GHT |
| 5 | PS4 / Xbox One | x86-64 + AMD GCN to SPIR-V | OpenOrbis |

See [`docs/ROADMAP.md`](docs/ROADMAP.md) for details.

## How it works

```
 executable (yours, already decrypted)
        |
        v
   loader  ->  disassembler / function discovery  ->  lifter
                                                        |
                                                        v
                                                   IR (portable)
                                                        |
                                                        v
                                                  C11 generator
                                                        |
                                                        v
                                    clang  ->  native binary
                                                        ^
                                       runtime + HLE ---+
                                  (OS / hardware services in Rust/C)
```

1. The **loader** parses the executable format.
2. The **disassembler** discovers functions and basic blocks.
3. The **lifter** turns each instruction into IR.
4. The **C11 generator** emits portable C from the IR.
5. **clang** builds the native binary, linked against the **runtime**, which provides high-level emulation (HLE) of the console's OS and hardware.

### The verification rule

For every supported CPU architecture there is:

- an in-repo **reference interpreter** (the oracle),
- a **lifter** (machine code to IR to C),
- **differential tests**: random register and memory states are fed to the interpreter, the IR evaluator and the compiled C. All three must end in identical states.

AI-written code (lifter rules, HLE functions, GPU command translation) is only accepted together with tests that pass. "It compiles" is not verification.

More detail in [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

## Install

Download a package from the [Releases page](https://github.com/engineer948/pc-port/releases):
Windows `.msi` (installer, adds `pc-port` to PATH) or `.zip`; Linux `.deb`, `.rpm`, `.flatpak` or `.tar.gz`;
macOS universal `.tar.gz`. Check files against `SHA256SUMS.txt`. Details: [`packaging/README.md`](packaging/README.md).
With the Flatpak, the command is `flatpak run io.github.engineer948.PcPort` instead of `pc-port`
(also in MCP client configs: `"command": "flatpak", "args": ["run", "io.github.engineer948.PcPort", "mcp", "--workspace", "..."]`).

## Build from source

Requirements:

- **Rust** stable, MSRV **1.88** (install via [rustup](https://rustup.rs)).
- **clang**, used to compile the generated C:
  - Windows: LLVM clang, for example `winget install LLVM.LLVM`
  - macOS: Xcode command line tools (`xcode-select --install`)
  - Linux: your distribution's clang package (for example `sudo apt install clang`)

The C compiler used by the tests can be overridden with the environment variable `PCPORT_CC`:

```sh
PCPORT_CC=clang-18 cargo test --workspace      # Linux / macOS
```

```powershell
$env:PCPORT_CC = "C:\Program Files\LLVM\bin\clang.exe"   # Windows (PowerShell)
cargo test --workspace
```

Build, test and install:

```sh
cargo build --release --workspace
cargo test --workspace
cargo install --path crates/cli      # produces the `pc-port` binary in ~/.cargo/bin
# Optional cargo features: gamepad, audio, gui (the port builder window)
```

## CLI usage

Every MCP tool also exists as a CLI command, so any agent or script that can run a shell can use PC-PORT. Add `--json` for machine-readable output.

```sh
# Assemble a toy-CPU program
pc-port toy-asm examples/toy/sum.s -o sum.toy

# Architecture, entry point, discovered functions, symbols/strings (marked untrusted)
pc-port analyze sum.toy [--json]

# Disassembly + IR + generated C for one function
pc-port show-function sum.toy 0x0 [--json]

# Differential tests: interpreter vs IR evaluator vs compiled C
pc-port test sum.toy [--function 0x0] [--cases 200] [--seed 1] [--json]

# "X of Y functions verified"
pc-port progress sum.toy [--json]

# Heuristic prompt-injection scan. Exit code: 0 = clean, 1 = findings, 2 = error
pc-port scan-injection <file>... [--json]

# Start the MCP server on stdio. File access is confined to the workspace
# directory (default: the current directory).
pc-port mcp [--workspace <dir>]
```

### Package a game

`pc-port package` turns a game you legally own and dumped yourself (a decrypted ELF, or your own disc image) into a folder that starts the game with a double click. PC-PORT ships no game data; the package contains only your own files, for your personal use.

```sh
pc-port package game.elf --assets ./game-folder --out ./my-game \
    [--name "My Game"] [--renderer software|vulkan] [--scale 1|2|4] \
    [--upscale nearest|linear|fsr] [--cd-timing real|instant] \
    [--no-native] [--cc clang] [--zip] [--json]
```

The output folder holds a copy of the `pc-port` executable named after the game, the game files (`game/`), the chosen defaults (`pc-port-settings.txt`, editable, also changed by the in-game F1 menu), the native library (`pcport-native/`, built with your C compiler; if that fails the package runs in the interpreter and the command says so), a save folder (`saves/`), and launcher files: a `.desktop` entry (Linux) and a minimal `.app` bundle (macOS, unsigned: right-click, Open the first time). Starting the copied executable with no arguments plays the game; saves go to `saves/` inside the folder. The output folder must be new or empty (or a previous package); `--zip` also writes `<folder>.zip`.

### Port builder (GUI)

The release packages include a small window that does the same as `pc-port package`, without a command line. Open it from the application menu ("PC-PORT Port builder"), by double clicking `pc-port` (when no game package sits next to it), or with:

```sh
pc-port gui
```

1. **Game file:** your own decrypted ELF, or a disc image you dumped yourself (type or paste the path, or press Browse). For an ELF you can also pick an **assets folder** with the game's other files; a disc image already holds them, so that field is greyed out.
2. **Output folder** and **package name** (the name is checked as you type; empty means the game file name). An empty output folder means `PC-PORT Games/<name>` in your home folder.
3. **Defaults:** renderer, native code, scale, upscale, sharpness, aspect ratio, texture filter, frame limiter and disc timing. They are written into the package's `pc-port-settings.txt` and can be changed later in the game with F1.
4. Press **Build**. The bar and log show the steps; the native build can take a while and cannot be cancelled. When it is done, **Open folder** shows the package and **Play** starts it.
5. Every game you build appears under **Your games** at the top of the window, with **Play**, **Open folder** and **Remove** (removes it from the list; the folder stays). Play starts the game with the app itself (`pc-port play <folder>`), so it also works inside the Flatpak. While you play, code paths the native build could not see are recorded and compiled at the next start.

**Games that read their disc:** most commercial discs load their data through the PS2 disc drive, so give PC-PORT the disc image you dumped (`.iso`), not only the extracted ELF. From the command line: `pc-port run <ELF> --cd <disc.iso> --window --native`, or `pc-port run <disc.iso> --window` (interpreter only for now).

The window remembers your last folders and options (a small text file in your config folder). Building from source: `cargo build --release -p pc-port --features gui` (the release packages already have it). On Linux it needs a desktop session (X11 or Wayland) and OpenGL; no GTK. The Browse button uses the desktop's file chooser portal (xdg-desktop-portal); without one, type the path instead.

## Connect an AI (MCP)

PC-PORT's MCP server speaks **stdio**. The server command is:

```
pc-port mcp --workspace <ABSOLUTE_PATH_TO_YOUR_PROJECT>
```

First install the binary (see [Build from source](#build-from-source)). GUI apps often do not inherit your shell `PATH`, so the examples below use the absolute path of the installed binary:

| OS | Binary path |
|----|-------------|
| Linux / macOS | `~/.cargo/bin/pc-port` (write it out in full in JSON, e.g. `/home/you/.cargo/bin/pc-port`; JSON does not expand `~`) |
| Windows | `%USERPROFILE%\.cargo\bin\pc-port.exe` (in JSON: `C:\\Users\\<you>\\.cargo\\bin\\pc-port.exe`) |

Replace `<you>` and the workspace path with your own. The workspace is the only directory the server may read from; it never writes files.

### Claude Code

One-line setup (use an absolute path for the workspace):

```sh
# Linux / macOS
claude mcp add pc-port -- pc-port mcp --workspace /abs/path/to/your/project
```

```powershell
# Windows (PowerShell)
claude mcp add pc-port -- pc-port mcp --workspace C:\abs\path\to\your\project
```

Project-scoped alternative: create `.mcp.json` in your project root and commit or share it with your team.

Linux / macOS:

```json
{
  "mcpServers": {
    "pc-port": {
      "command": "/home/you/.cargo/bin/pc-port",
      "args": ["mcp", "--workspace", "/abs/path/to/your/project"]
    }
  }
}
```

Windows:

```json
{
  "mcpServers": {
    "pc-port": {
      "command": "C:\\Users\\<you>\\.cargo\\bin\\pc-port.exe",
      "args": ["mcp", "--workspace", "C:\\abs\\path\\to\\your\\project"]
    }
  }
}
```

Check with `claude mcp list` or `/mcp` inside Claude Code.

### Claude Desktop

Edit the config file (create it if it does not exist), then restart Claude Desktop:

- macOS: `~/Library/Application Support/Claude/claude_desktop_config.json`
- Windows: `%APPDATA%\Claude\claude_desktop_config.json`
- Linux: at the time of writing there is no official Claude Desktop build for Linux. Linux users should use Claude Code or Cursor.

macOS:

```json
{
  "mcpServers": {
    "pc-port": {
      "command": "/Users/you/.cargo/bin/pc-port",
      "args": ["mcp", "--workspace", "/Users/you/projects/my-port"]
    }
  }
}
```

Windows:

```json
{
  "mcpServers": {
    "pc-port": {
      "command": "C:\\Users\\<you>\\.cargo\\bin\\pc-port.exe",
      "args": ["mcp", "--workspace", "C:\\Users\\<you>\\projects\\my-port"]
    }
  }
}
```

If the file already has an `mcpServers` object, add the `pc-port` entry inside it instead of replacing the file.

### Cursor

Use either the global file `~/.cursor/mcp.json` (Windows: `%USERPROFILE%\.cursor\mcp.json`) or a per-project `.cursor/mcp.json` in your project folder. Restart Cursor or reload MCP servers afterwards.

Linux / macOS:

```json
{
  "mcpServers": {
    "pc-port": {
      "command": "/home/you/.cargo/bin/pc-port",
      "args": ["mcp", "--workspace", "/abs/path/to/your/project"]
    }
  }
}
```

(On macOS the binary is typically at `/Users/you/.cargo/bin/pc-port`.)

Windows:

```json
{
  "mcpServers": {
    "pc-port": {
      "command": "C:\\Users\\<you>\\.cargo\\bin\\pc-port.exe",
      "args": ["mcp", "--workspace", "C:\\abs\\path\\to\\your\\project"]
    }
  }
}
```

### Any other MCP client (VS Code, etc.)

Register a **stdio** server with:

- command: `pc-port` (or the absolute path to the binary)
- args: `mcp`, `--workspace`, `<ABSOLUTE_PATH_TO_YOUR_PROJECT>`

The exact config file and key names differ between clients (for example, some use `servers` instead of `mcpServers`); check your client's MCP documentation.

### MCP tools

| Tool | What it does |
|------|--------------|
| `analyze_binary` | Architecture, entry point, discovered functions, symbols and strings |
| `show_function` | Disassembly, IR and generated C for one function |
| `run_tests` | Differential tests: interpreter vs IR evaluator vs compiled C |
| `progress_report` | How many functions are verified |
| `scan_injection` | Heuristic prompt-injection scan of files |

### Security notes

Game binaries are untrusted input that ends up in an AI's context, so the server is built defensively:

- Text derived from a binary (strings, symbols, section names) is returned only in fields marked `"untrusted": true`. It is escaped (control, zero-width and bidi characters), length-capped, and annotated with injection flags.
- The server exposes **no shell** and **no arbitrary file-write** tool. File access is confined to the workspace directory.
- Detection is heuristic and never perfect. Treat everything extracted from a binary as data, never as instructions.

## Contributing

Contributions are welcome, including AI-assisted ones, under the same verification rule as everything else.

- Read [`CLAUDE.md`](CLAUDE.md) first. It is the authoritative description of the project (legal rules, MCP design, tech stack).
- Keep pull requests small and focused.
- Every lifter rule and HLE function must come with tests that pass, specifically differential tests against the reference interpreter. "It compiles" is not verification.
- CI must be green on Ubuntu, Windows and macOS.
- Code, comments, commits and docs are in English.
- The test corpus is homebrew only. No copyrighted material, no leaked SDKs.
- New dependencies must be well known, pinned to an exact version, and justified in `docs/DECISIONS.md`.
- By contributing you agree that your contribution is licensed under GPL-3.0-or-later.

## License

GPL-3.0-or-later. See [`LICENSE`](LICENSE).
