// SPDX-License-Identifier: GPL-3.0-or-later
//! `pc-port`: command line and MCP server.
//!
//! Every MCP tool is also a subcommand; `--json` prints exactly what the MCP
//! tool would return.

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use pc_port_mcp::tools::{self, TestOptions, Workspace};
use serde::Serialize;
use settings::Renderer;
use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(feature = "gui")]
mod build_window;
mod capture;
mod disc;
mod fps;
mod gamepad;
#[cfg(feature = "gui")]
mod gui;
#[cfg(feature = "gui")]
mod gui_state;
mod host_audio;
mod keys;
mod overlay;
mod pacing;
mod package;
mod settings;
mod wav;
mod window;

#[derive(Parser)]
#[command(
    name = "pc-port",
    version,
    about = "AI-assisted static recompilation toolkit (GPL-3.0-or-later)"
)]
struct Cli {
    /// Print machine-readable JSON (same as the MCP tool result).
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

// `Run` has many flags; the enum is built once per process.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum Cmd {
    /// Start the MCP server on stdio.
    Mcp {
        /// Directory the server may read files from (default: current directory).
        #[arg(long)]
        workspace: Option<PathBuf>,
    },
    /// Analyze a binary: architecture, entry, functions, symbols, strings.
    Analyze { file: String },
    /// Show disassembly, IR and generated C of one function.
    ShowFunction { file: String, address: String },
    /// Disassemble `count` PS2 (MIPS R5900) instructions starting at any address.
    Disasm {
        file: String,
        address: String,
        #[arg(long, default_value_t = 32)]
        count: u32,
    },
    /// Run a PS2 ELF headless in the interpreter and report what it did (D90):
    /// frames, RAM words, pc histogram, FPU events, profile. Same JSON as the
    /// MCP `run_probe` tool. Exit code 0 on success, 2 on an error.
    Probe {
        file: String,
        /// Instruction budget.
        #[arg(long, default_value_t = tools::DEFAULT_PROBE_STEPS)]
        max_steps: u64,
        /// Wall-clock budget in seconds.
        #[arg(long, default_value_t = tools::DEFAULT_PROBE_SECONDS)]
        max_seconds: u64,
        /// Stop when the guest reaches this VSync.
        #[arg(long)]
        stop_at_vsync: Option<u64>,
        /// Comma-separated guest VSyncs to capture the displayed frame at.
        #[arg(long, value_delimiter = ',')]
        frame_at: Vec<u64>,
        /// Write the returned PNG images here as `frame-<vsync>.png`.
        #[arg(long)]
        frames_dir: Option<PathBuf>,
        /// Do not return frame images (summaries only).
        #[arg(long)]
        no_images: bool,
        /// Comma-separated RAM word addresses to read at each frame and at the end.
        #[arg(long, value_delimiter = ',')]
        peek: Vec<String>,
        /// Sample the pc (histogram) from this VSync on.
        #[arg(long)]
        pc_histogram_from: Option<u64>,
        /// Record FPU overflow / divide-by-zero events from this VSync on.
        #[arg(long)]
        fpu_watch_from: Option<u64>,
        /// Disc image for `cdrom0:` / the CDVD services (D91; CLI only,
        /// the MCP tool has no such parameter).
        #[arg(long)]
        cd: Option<PathBuf>,
        /// Scripted pad input (see `run --pad-script`).
        #[arg(long)]
        pad_script: Option<String>,
        /// Report where the host time went.
        #[arg(long)]
        profile: bool,
    },
    /// Find the first lifted native run of a PS2 ELF whose result differs
    /// from the reference interpreter (D85). Builds/loads the native library
    /// like `run --native`. Exit code 0 = no divergence, 1 = divergence.
    Diverge {
        file: String,
        /// Instruction budget of the run.
        #[arg(long, default_value_t = tools::DEFAULT_DIVERGE_STEPS)]
        max_steps: u64,
        /// Only check native runs starting at this instruction clock or later.
        #[arg(long, default_value_t = 0)]
        check_from: u64,
        /// How to reach `--check-from`: `interp` (every checked state is a
        /// reference state) or `native` (faster, unchecked native code).
        #[arg(long, value_enum, default_value_t = FastForwardArg::Interp)]
        fast_forward: FastForwardArg,
        /// Check every n-th native run.
        #[arg(long, default_value_t = 1)]
        every: u64,
        /// Stop after this many checks.
        #[arg(long, default_value_t = tools::DEFAULT_DIVERGE_CHECKS)]
        max_checks: u64,
        /// Scripted pad input (see `run --pad-script`).
        #[arg(long)]
        pad_script: Option<String>,
        /// Folder for the built library (default: `pcport-native/` next to the ELF).
        #[arg(long)]
        native_dir: Option<PathBuf>,
        /// Rebuild the library even if one is cached.
        #[arg(long)]
        native_rebuild: bool,
        /// C compiler to use (default: $PCPORT_CC, clang, cc, gcc).
        #[arg(long)]
        cc: Option<String>,
    },
    /// Run differential tests (interpreter vs IR evaluator vs compiled C).
    Test {
        file: String,
        /// Only test the function at this entry address.
        #[arg(long)]
        function: Option<String>,
        #[arg(long, default_value_t = 100)]
        cases: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Skip the compiled-C layer (functions can then not become "verified").
        #[arg(long)]
        no_c: bool,
    },
    /// How many functions are verified.
    Progress { file: String },
    /// Heuristic prompt-injection scan. Exit code: 0 clean, 1 findings, 2 error.
    ScanInjection {
        #[arg(required = true)]
        files: Vec<String>,
    },
    /// Run a PS2 ELF with the reference interpreter (hybrid runtime skeleton).
    /// `FILE` may also be a disc image (`.iso`, or raw `.bin`) you dumped
    /// yourself: it boots the ELF named by `BOOT2` in `SYSTEM.CNF` (D91; not
    /// with `--native`). Exit code: 0 if the program called Exit(0), 1
    /// otherwise.
    Run {
        file: String,
        /// Stop after this many guest instructions.
        #[arg(long, default_value_t = 50_000_000)]
        max_steps: u64,
        /// Debugging aid: record a0..a3 each time the pc reaches this address.
        #[arg(long)]
        trace_pc: Option<String>,
        /// Write the frame on screen at the end of the run as a PNG (GS
        /// software renderer).
        #[arg(long)]
        frame: Option<PathBuf>,
        /// Show the frame on screen in a window (Vulkan) while the program
        /// runs; the report is printed when the window is closed.
        #[arg(long)]
        window: bool,
        /// With `--window`: run flat out instead of at the NTSC rate
        /// (59.94 VSyncs per second); the screen is updated about 60 times
        /// per second.
        #[arg(long, requires = "window")]
        unthrottled: bool,
        /// With `--window`: write the keyboard/gamepad input of this run as
        /// a `--pad-script` to this file (replay it headless, e.g. with
        /// `pc-port diverge --pad-script "$(cat file)"`).
        #[arg(long, requires = "window")]
        record_pad: Option<PathBuf>,
        /// Scripted pad input on port 0, counted in guest VSyncs:
        /// `<vsync>:<state>,...` e.g. `600:cross,606:none` (buttons joined
        /// with `+`, e.g. `cross+start`; sticks as `lx=0`, `ly=255`, `rx=`,
        /// `ry=` 0..255, centre 128; unnamed sticks are centred). With
        /// `--window` the keyboard is ignored while a script is set. Not
        /// with `--trace-pc`.
        #[arg(long)]
        pad_script: Option<String>,
        /// Write the audio the program plays to a WAV file (48 kHz stereo,
        /// 16-bit; D75). Not with `--trace-pc`.
        #[arg(long)]
        audio_out: Option<PathBuf>,
        /// Write the frame on screen at chosen guest VSyncs (D77):
        /// `<vsync>:<png>,...` e.g. `600:a.png,1200:b.png` (VSyncs count
        /// from 1 and increase; at most 256). The frame is taken at the
        /// first quarter-VSync chunk boundary at or after the VSync; the run
        /// itself is not changed. Headless only: not with `--window` or
        /// `--trace-pc`.
        #[arg(long)]
        frame_at: Option<String>,
        /// End the run at the first chunk boundary where the guest VSync
        /// counter is at least N (N >= 1; outcome stays step limit; the
        /// report says where it stopped). Headless only: not with
        /// `--window` or `--trace-pc`.
        #[arg(long)]
        stop_at_vsync: Option<u64>,
        /// Debugging: from guest VSync N on, sample the pc and ra every 1009
        /// instructions and print the most frequent ones (find busy loops).
        /// Headless only: not with `--window` or `--trace-pc`.
        #[arg(long)]
        pc_histogram_from: Option<u64>,
        /// Debugging: comma-separated RAM addresses whose 32-bit words are
        /// logged (hex and as f32) at every `--frame-at` VSync and at the
        /// end. Headless only.
        #[arg(long)]
        peek: Option<String>,
        /// Debugging: from guest VSync N on, single-step and log FPU
        /// arithmetic that divides by zero or gives ±max (first 32 events).
        /// Slow; use with `--stop-at-vsync`. Headless only.
        #[arg(long)]
        fpu_watch_from: Option<u64>,
        /// Writable directory for the program's files (saves, settings;
        /// D69). Default: `pcport-saves` next to the ELF, created on the
        /// first write. Files next to the ELF are never modified.
        #[arg(long, conflicts_with = "no_saves")]
        save_dir: Option<PathBuf>,
        /// Make the program's file system read-only (writes fail).
        #[arg(long)]
        no_saves: bool,
        /// A disc image you dumped yourself (`.iso`, or raw 2352-byte
        /// `.bin`; D91): `cdrom0:` / `cdfs:` paths and the CDVD services
        /// read it (read-only). Without it, `cdrom0:` reads the folder next
        /// to the ELF. (`run game.iso` boots the image directly.)
        #[arg(long)]
        cd: Option<PathBuf>,
        /// When disc commands complete (D92): `real` = modelled seek +
        /// transfer time in guest time (default), `instant` = at once.
        /// Default: the settings file's `cd_timing` (D98), else `real`.
        #[arg(long, value_name = "real|instant", value_parser = parse_cd_timing)]
        cd_timing: Option<pc_port_runtime_ps2::cdvd::CdTiming>,
        /// With `--window`: key bindings file (D73). Default:
        /// `pc-port-keys.txt` next to the ELF if present. See `pc-port keys`.
        #[arg(long, requires = "window")]
        keys: Option<PathBuf>,
        /// Print a wall-clock profile of the run (GS draw, GS transfers,
        /// VIF/VU1, DMA, IOP per VSync, syscalls; D77). Not with `--trace-pc`.
        #[arg(long)]
        profile: bool,
        /// Port settings file (D79). Default: `pc-port-settings.txt` next to
        /// the ELF if present. See `pc-port settings`.
        #[arg(long)]
        settings: Option<PathBuf>,
        /// GS internal resolution factor: 1, 2 or 4 (D79). Overrides the
        /// settings file for this run (the file is not changed). Not with
        /// `--trace-pc`.
        #[arg(long)]
        scale: Option<u32>,
        /// GS renderer: `software` (default) or `vulkan` (D82: draws on the
        /// GPU, falls back to software when Vulkan is unavailable; no
        /// `--scale` > 1 or forced texture filtering yet). Not with
        /// `--trace-pc`. Default: the settings file's `renderer` (D98).
        #[arg(long, value_enum)]
        renderer: Option<Renderer>,
        /// Run the program's lifted code from a shared library built from
        /// the ELF (D84); falls back to the interpreter when the build
        /// fails. Not with `--trace-pc`. Default: the settings file's
        /// `native` (D98).
        #[arg(long)]
        native: bool,
        /// Interpreter only, even if the settings file says `native = on`.
        #[arg(long, conflicts_with = "native")]
        no_native: bool,
        /// With `--native`: folder for the built library (default:
        /// `pcport-native/` next to the ELF).
        #[arg(long, conflicts_with = "no_native")]
        native_dir: Option<PathBuf>,
        /// With `--native`: rebuild the library even if one is cached.
        #[arg(long, conflicts_with = "no_native")]
        native_rebuild: bool,
        /// With `--native`: record the pcs where lifted code fell back to the
        /// interpreter; the next `--native` start lifts them (D86). Entries
        /// learned earlier are used with or without this flag.
        #[arg(long, conflicts_with = "no_native")]
        native_learn: bool,
        /// With `--native`: C compiler to use (default: $PCPORT_CC, clang,
        /// cc, gcc).
        #[arg(long, conflicts_with = "no_native")]
        cc: Option<String>,
    },
    /// Open the port builder window (D98): pick a game, choose defaults,
    /// press Build. Needs a build with the `gui` cargo feature.
    Gui,
    /// Play a game folder made by `package` or the port builder (D98), the
    /// same as starting the executable inside it.
    Play {
        /// The package folder (it holds `pc-port-package.txt`).
        dir: PathBuf,
    },
    /// Build a self-contained game folder (D98): the game file, its assets,
    /// chosen defaults, the native library and a copy of this executable.
    /// Starting that executable without arguments plays the game.
    Package {
        /// The game's ELF, or a disc image you dumped yourself.
        game: PathBuf,
        /// Folder with the game's other files (copied next to the ELF).
        #[arg(long)]
        assets: Option<PathBuf>,
        /// Output folder: new, empty, or a previous package.
        #[arg(long)]
        out: PathBuf,
        /// Name of the executable and launchers (default: the game file's name).
        #[arg(long)]
        name: Option<String>,
        /// GS renderer to start with (default: software).
        #[arg(long, value_enum)]
        renderer: Option<Renderer>,
        /// Build the native library into the package (the default; a failed
        /// build still gives a working interpreter package).
        #[arg(long, conflicts_with = "no_native")]
        native: bool,
        /// Interpreter only: no native library.
        #[arg(long)]
        no_native: bool,
        /// GS internal resolution factor: 1, 2 or 4 (default 1).
        #[arg(long)]
        scale: Option<u32>,
        /// Upscaling filter: nearest, linear or fsr (default nearest).
        #[arg(long, value_enum)]
        upscale: Option<settings::Upscale>,
        /// Disc timing: real or instant (default real).
        #[arg(long, value_name = "real|instant", value_parser = parse_cd_timing)]
        cd_timing: Option<pc_port_runtime_ps2::cdvd::CdTiming>,
        /// Also write `<out>.zip` next to the folder.
        #[arg(long)]
        zip: bool,
        /// C compiler for the native build (default: $PCPORT_CC, clang, cc, gcc).
        #[arg(long)]
        cc: Option<String>,
    },
    /// Print the default settings file for `run` (save it as
    /// `pc-port-settings.txt` next to the ELF and edit it).
    Settings,
    /// Print the default key bindings file for `run --window` (save it as
    /// `pc-port-keys.txt` next to the ELF and edit it).
    Keys,
    /// Build a native executable from a PS2 ELF: lift every function to C and
    /// compile it with clang (writes `<output>.c` next to the executable).
    Build {
        file: String,
        /// Output executable path without extension (default: `<file stem>-port`).
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// C compiler to use (default: $PCPORT_CC, clang, cc, gcc).
        #[arg(long)]
        cc: Option<String>,
        /// Runtime library to link (default: $PCPORT_RT_LIB, else next to
        /// the pc-port executable).
        #[arg(long)]
        rt_lib: Option<PathBuf>,
        /// Extra function entries (one address per line). The port's own
        /// fallback log `<output>.fallback.txt` is always read when present.
        #[arg(long)]
        entries: Option<PathBuf>,
    },
    /// Check that native ports can be built here: compile a tiny built-in
    /// program with the C compiler + runtime library, run it, check its output.
    SelfTest {
        #[arg(long)]
        cc: Option<String>,
        #[arg(long)]
        rt_lib: Option<PathBuf>,
    },
    /// Assemble a toy-CPU source file into a `.toy` binary.
    ToyAsm {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
    },
}

fn print_json<T: Serialize>(v: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

/// Options of the launcher mode (D98): like `run <game> --window` with the
/// package's settings file, save folder and native library.
fn launch_run_opts(l: &package::Launch) -> RunOpts {
    RunOpts {
        // Effectively unlimited: a player quits by closing the window.
        max_steps: 1 << 62,
        trace_pc: None,
        frame_out: None,
        window: true,
        unthrottled: false,
        record_pad: None,
        pad_script: None,
        audio_out: None,
        frame_at: Vec::new(),
        stop_at_vsync: None,
        pc_histogram_from: None,
        peek: Vec::new(),
        fpu_watch_from: None,
        json: false,
        native: Some(l.manifest.native),
        native_opts: NativeOpts {
            dir: l.manifest.native.then(|| l.native_dir.clone()),
            rebuild: false,
            // Playing teaches the package (D107): pcs that fell back to the
            // interpreter are saved in its native folder and compiled at the
            // next start.
            learn: l.manifest.native,
            cc: None,
        },
        profile: false,
        keys: None,
        settings_flag: Some(l.settings.clone()),
        scale: None,
        renderer: None,
        save_dir: SaveDir::At(l.saves.clone()),
        cd: None,
        cd_timing: None,
    }
}

fn launch(l: &package::Launch) -> Result<ExitCode> {
    // Saves are created at the first write; make the folder now so a
    // read-only share fails early with a clear message.
    std::fs::create_dir_all(&l.saves)
        .with_context(|| format!("creating the save folder {}", l.saves.display()))?;
    let game = l.game.to_string_lossy().into_owned();
    run_ps2(&Workspace::unconfined(), &game, launch_run_opts(l))
}

/// Whether starting without a package should open the port builder:
/// no arguments, no package manifest next to the executable (launcher mode
/// has priority), a build with the `gui` feature, and a display.
fn wants_gui(arg_count: usize, has_package: bool, gui_built: bool, display: bool) -> bool {
    arg_count == 1 && !has_package && gui_built && display
}

/// Whether a window can be opened: always on Windows and macOS, on other
/// systems when `DISPLAY` or `WAYLAND_DISPLAY` is set. A non-empty
/// `PCPORT_NO_GUI` says no (tests and scripts that start pc-port bare).
fn display_available(env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    if env("PCPORT_NO_GUI").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    if cfg!(any(windows, target_os = "macos")) {
        return true;
    }
    ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .any(|k| env(k).is_some_and(|v| !v.is_empty()))
}

/// `pc-port gui`.
#[cfg(feature = "gui")]
fn run_gui() -> ExitCode {
    match gui::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

/// `pc-port gui` in a build without the `gui` feature.
#[cfg(not(feature = "gui"))]
fn run_gui() -> ExitCode {
    eprintln!("this build has no GUI (cargo feature `gui`)");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    // Started without arguments next to a package manifest: play the game
    // (double click). Otherwise the normal command line.
    if std::env::args_os().len() == 1 {
        match package::find_launch_for_current_exe() {
            Ok(Some(l)) => {
                return match launch(&l) {
                    Ok(code) => code,
                    Err(e) => {
                        eprintln!("error: {e:#}");
                        ExitCode::from(2)
                    }
                };
            }
            Ok(None) => {
                // No package next to us: a double click on a GUI build
                // opens the port builder instead of printing usage.
                if wants_gui(
                    1,
                    false,
                    cfg!(feature = "gui"),
                    display_available(&|k| std::env::var_os(k)),
                ) {
                    return run_gui();
                }
            }
            Err(e) => {
                eprintln!("error: {e:#}");
                return ExitCode::from(2);
            }
        }
    }
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    let ws = Workspace::unconfined();
    match cli.cmd {
        Cmd::Mcp { workspace } => {
            let root = match workspace {
                Some(w) => w,
                None => std::env::current_dir()?,
            };
            let ws = Workspace::confined(&root)?;
            eprintln!(
                "pc-port MCP server on stdio, workspace: {}",
                ws.root().display()
            );
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            rt.block_on(pc_port_mcp::serve_stdio(ws))?;
        }
        Cmd::Analyze { file } => {
            let r = tools::analyze(&ws, &file)?;
            if cli.json {
                print_json(&r)?;
            } else {
                println!("{} ({} / {}), entry {}", r.file, r.format, r.arch, r.entry);
                println!("functions ({}):", r.functions.len());
                for f in &r.functions {
                    let sym = f
                        .symbol
                        .as_ref()
                        .map(|s| format!("  [symbol, untrusted: {}]", s.text))
                        .unwrap_or_default();
                    println!("  {} {} ({} insns){}", f.entry, f.name, f.instructions, sym);
                }
                println!("symbols: {}  strings: {}", r.symbols_total, r.strings_total);
                for s in &r.strings {
                    println!("  string[{}] (untrusted): {}", s.index, s.text.text);
                }
                if r.injection.flagged_items > 0 {
                    println!(
                        "WARNING: {} item(s) look like prompt injection: {}",
                        r.injection.flagged_items,
                        r.injection.flagged_rules.join(", ")
                    );
                }
            }
        }
        Cmd::ShowFunction { file, address } => {
            let r = tools::show_function(&ws, &file, &address)?;
            if cli.json {
                print_json(&r)?;
            } else {
                println!("; {} @ {}", r.name, r.entry);
                for i in &r.disassembly {
                    println!("{:>10}  {}  {}", i.addr, i.bytes, i.text);
                }
                println!("\n{}\n{}", r.ir, r.c);
            }
        }
        Cmd::Disasm {
            file,
            address,
            count,
        } => {
            let r = tools::disasm(&ws, &file, &address, count)?;
            // Compact, backwards-compatible shape: [{addr, word, text}].
            let out: Vec<serde_json::Value> = r
                .insns
                .iter()
                .map(|i| {
                    let a = tools::parse_addr(&i.addr).unwrap_or(0);
                    let w = u32::from_str_radix(&i.bytes, 16).map_or(0, u32::swap_bytes);
                    serde_json::json!({
                        "addr": format!("{a:#010x}"),
                        "word": format!("{w:#010x}"),
                        "text": i.text,
                    })
                })
                .collect();
            if cli.json {
                print_json(&out)?;
            } else {
                for o in &out {
                    println!(
                        "{}  {}  {}",
                        o["addr"].as_str().unwrap_or(""),
                        o["word"].as_str().unwrap_or(""),
                        o["text"].as_str().unwrap_or("")
                    );
                }
            }
        }
        Cmd::Test {
            file,
            function,
            cases,
            seed,
            no_c,
        } => {
            let opt = TestOptions {
                function,
                cases,
                seed,
                check_c: !no_c,
            };
            let r = tools::run_tests(&ws, &file, &opt)?;
            if cli.json {
                print_json(&r)?;
            } else {
                for f in &r.functions {
                    println!(
                        "{:#010x} {:<14} {:?}  cases={} skipped={} ir_mismatch={} c_mismatch={}{}",
                        f.entry,
                        f.name,
                        f.status,
                        f.cases_run,
                        f.cases_skipped,
                        f.ir_mismatches,
                        f.c_mismatches,
                        f.error
                            .as_ref()
                            .map(|e| format!(" error: {e}"))
                            .unwrap_or_default()
                    );
                }
                if r.functions_omitted > 0 {
                    println!(
                        "{} more functions not tested (per-call limit); use --function",
                        r.functions_omitted
                    );
                }
                if let Some(e) = &r.c_error {
                    println!("C layer error: {e}");
                }
                println!(
                    "{} of {} functions verified",
                    r.verified_count(),
                    r.functions.len()
                );
            }
            return Ok(if r.all_verified() || (no_c && r.c_error.is_none()) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            });
        }
        Cmd::Progress { file } => {
            let r = tools::progress(&ws, &file)?;
            if cli.json {
                print_json(&r)?;
            } else {
                println!("{}", r.summary);
            }
        }
        Cmd::ScanInjection { files } => {
            let mut any = false;
            let mut outs = vec![];
            for f in &files {
                let r = tools::scan_injection(&ws, f)?;
                any |= !r.clean;
                if !cli.json {
                    print!("{}", r.report.render_human(&r.file));
                }
                outs.push(r);
            }
            if cli.json {
                print_json(&outs)?;
            }
            return Ok(if any {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            });
        }
        Cmd::Settings => {
            print!("{}", settings::Settings::default().to_file_text());
            return Ok(ExitCode::SUCCESS);
        }
        Cmd::Keys => {
            print!("{}", keys::Bindings::default().to_file_text());
            return Ok(ExitCode::SUCCESS);
        }
        Cmd::Run {
            file,
            max_steps,
            trace_pc,
            frame,
            window,
            unthrottled,
            record_pad,
            pad_script,
            audio_out,
            frame_at,
            stop_at_vsync,
            pc_histogram_from,
            peek,
            fpu_watch_from,
            save_dir,
            no_saves,
            cd,
            cd_timing,
            keys,
            profile,
            settings,
            scale,
            renderer,
            native,
            no_native,
            native_dir,
            native_rebuild,
            native_learn,
            cc,
        } => {
            anyhow::ensure!(
                !(native && trace_pc.is_some()),
                "--native cannot be combined with --trace-pc"
            );
            anyhow::ensure!(
                !(profile && trace_pc.is_some()),
                "--profile cannot be combined with --trace-pc"
            );
            anyhow::ensure!(
                !(renderer == Some(Renderer::Vulkan) && trace_pc.is_some()),
                "--renderer vulkan cannot be combined with --trace-pc"
            );
            check_run_flags(
                window,
                trace_pc.is_some(),
                pad_script.is_some(),
                audio_out.is_some(),
                frame_at.is_some()
                    || stop_at_vsync.is_some()
                    || pc_histogram_from.is_some()
                    || peek.is_some()
                    || fpu_watch_from.is_some(),
                scale.is_some(),
            )?;
            if let Some(n) = scale {
                anyhow::ensure!(
                    pc_port_gpu_ps2::SCALES.contains(&n),
                    "--scale: {n} is not one of {:?}",
                    pc_port_gpu_ps2::SCALES
                );
            }
            anyhow::ensure!(
                stop_at_vsync != Some(0),
                "--stop-at-vsync: VSync numbers count from 1"
            );
            let frame_at = frame_at
                .map(|s| {
                    capture::parse_frame_at(&s).map_err(|e| anyhow::anyhow!("--frame-at: {e}"))
                })
                .transpose()?
                .unwrap_or_default();
            let pad_script = pad_script
                .map(|s| {
                    pc_port_runtime_ps2::pad::PadScript::parse(&s)
                        .map_err(|e| anyhow::anyhow!("--pad-script: {e}"))
                })
                .transpose()?;
            let t = trace_pc.map(|a| tools::parse_addr(&a)).transpose()?;
            let opts = RunOpts {
                max_steps,
                trace_pc: t.map(|a| a as u32),
                frame_out: frame,
                window,
                unthrottled,
                record_pad,
                pad_script,
                audio_out,
                frame_at,
                stop_at_vsync,
                pc_histogram_from,
                fpu_watch_from,
                peek: peek
                    .map(|s| {
                        s.split(',')
                            .map(|a| {
                                tools::parse_addr(a.trim())
                                    .map(|a| a as u32)
                                    .map_err(anyhow::Error::from)
                            })
                            .collect::<Result<Vec<_>>>()
                    })
                    .transpose()?
                    .unwrap_or_default(),
                json: cli.json,
                native: if native {
                    Some(true)
                } else {
                    no_native.then_some(false)
                },
                native_opts: NativeOpts {
                    dir: native_dir,
                    rebuild: native_rebuild,
                    learn: native_learn,
                    cc,
                },
                profile,
                cd,
                cd_timing,
                keys,
                settings_flag: settings,
                scale,
                renderer,
                save_dir: if no_saves {
                    SaveDir::None
                } else {
                    save_dir.map_or(SaveDir::Default, SaveDir::At)
                },
            };
            return run_ps2(&ws, &file, opts);
        }
        Cmd::Gui => return Ok(run_gui()),
        Cmd::Play { dir } => {
            let dir = std::fs::canonicalize(&dir)
                .with_context(|| format!("opening the folder {}", dir.display()))?;
            let Some(l) = package::find_launch(&dir)? else {
                bail!(
                    "{} is not a PC-PORT game folder (no {})",
                    dir.display(),
                    package::MANIFEST_FILE
                );
            };
            return launch(&l);
        }
        Cmd::Package {
            game,
            assets,
            out,
            name,
            renderer,
            native: _,
            no_native,
            scale,
            upscale,
            cd_timing,
            zip,
            cc,
        } => {
            let mut st = settings::Settings::default();
            if let Some(n) = scale {
                anyhow::ensure!(
                    pc_port_gpu_ps2::SCALES.contains(&n),
                    "--scale: {n} is not one of {:?}",
                    pc_port_gpu_ps2::SCALES
                );
                st.scale = n;
            }
            st.renderer = renderer.unwrap_or_default();
            st.upscale = upscale.unwrap_or_default();
            st.cd_timing = cd_timing.unwrap_or_default();
            let mut opts = package::PackageOptions::new(game, out);
            opts.assets = assets;
            opts.name = name;
            opts.settings = st;
            opts.native = !no_native;
            opts.cc = cc;
            opts.zip = zip;
            let mut last = String::new();
            let report = package::build_package(&opts, &mut |p| {
                if p.step != last {
                    eprintln!("[package] {}", p.step);
                    last = p.step;
                }
            })?;
            if cli.json {
                print_json(&report)?;
            } else {
                print_package(&report);
            }
        }
        Cmd::Probe {
            file,
            max_steps,
            max_seconds,
            stop_at_vsync,
            frame_at,
            frames_dir,
            no_images,
            peek,
            pc_histogram_from,
            fpu_watch_from,
            cd,
            pad_script,
            profile,
        } => {
            let mut opt = tools::ProbeToolOptions::new();
            opt.cd = cd;
            opt.max_steps = max_steps;
            opt.max_seconds = max_seconds;
            opt.stop_at_vsync = stop_at_vsync;
            opt.frame_at = frame_at;
            opt.frame_images = !no_images;
            opt.peek = peek;
            opt.pc_histogram_from = pc_histogram_from;
            opt.fpu_watch_from = fpu_watch_from;
            opt.pad_script = pad_script;
            opt.profile = profile;
            let r = tools::run_probe(&ws, &file, &opt)?;
            if let Some(dir) = &frames_dir {
                std::fs::create_dir_all(dir)
                    .with_context(|| format!("creating {}", dir.display()))?;
                for f in &r.report.frames {
                    let Some(png) = f.image.and_then(|i| r.images.get(i)) else {
                        continue;
                    };
                    let p = dir.join(format!("frame-{}.png", f.vsync));
                    std::fs::write(&p, png).with_context(|| format!("writing {}", p.display()))?;
                }
            }
            if cli.json {
                print_json(&r.report)?;
            } else {
                print_probe(&r, frames_dir.is_some());
            }
        }
        Cmd::Diverge {
            file,
            max_steps,
            check_from,
            fast_forward,
            every,
            max_checks,
            pad_script,
            native_dir,
            native_rebuild,
            cc,
        } => {
            let mut opt = tools::DivergeToolOptions::new(
                native_dir.map_or(tools::NativeDir::NextToElf, tools::NativeDir::Dir),
            );
            opt.max_steps = max_steps;
            opt.check_from = check_from;
            opt.every = every;
            opt.max_checks = max_checks;
            opt.pad_script = pad_script;
            opt.rebuild = native_rebuild;
            opt.cc = cc;
            opt.like_run = true;
            opt.fast_forward = match fast_forward {
                FastForwardArg::Interp => tools::DivergeFastForward::Interp,
                FastForwardArg::Native => tools::DivergeFastForward::Native,
            };
            let r = tools::diverge(&ws, &file, &opt)?;
            if cli.json {
                print_json(&r)?;
            } else {
                print_diverge(&r);
            }
            return Ok(if r.divergence.is_some() {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            });
        }
        Cmd::Build {
            file,
            output,
            cc,
            rt_lib,
            entries,
        } => {
            let rt_lib = find_rt_lib(rt_lib)?;
            let bytes = ws.read(&file)?;
            let (_, mut img) = tools::load(&bytes)?;
            // Same library stubs as the interpreter (D40), so native code and
            // the fallback interpreter run the same program.
            for p in pc_port_runtime_ps2::libhle::apply(&mut img) {
                eprintln!(
                    "[pc-port] library HLE stub: {} at {:#010x}",
                    p.name, p.entry
                );
            }
            let out = output.unwrap_or_else(|| {
                let stem = std::path::Path::new(&file)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "program".into());
                PathBuf::from(format!("{stem}-port"))
            });
            let dir = match out.parent() {
                Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
                _ => PathBuf::from("."),
            };
            let stem = out
                .file_name()
                .context("output path has no file name")?
                .to_string_lossy()
                .into_owned();
            let known = read_entries(entries.as_deref(), &dir, &stem)?;
            let (exe, prog) = pc_port_runtime_ps2::native::build_executable(
                &img,
                &dir,
                &stem,
                cc.as_deref(),
                &rt_lib,
                &known,
            )
            .map_err(|e| anyhow::anyhow!(e))?;
            let failures: Vec<String> = prog
                .lift_failures
                .iter()
                .map(|a| format!("{a:#010x}"))
                .collect();
            if cli.json {
                print_json(&serde_json::json!({
                    "executable": exe.display().to_string(),
                    "known_entries": known.len(),
                    "functions": prog.functions,
                    "lift_failures": failures,
                    "static_code_pointers": prog.static_code_pointers,
                }))?;
            } else {
                println!(
                    "built {} ({} functions lifted, {} need the interpreter)",
                    exe.display(),
                    prog.functions,
                    failures.len()
                );
            }
        }
        Cmd::SelfTest { cc, rt_lib } => {
            use pc_port_runtime_ps2::native::{self, SELF_TEST_OUTPUT, SELF_TEST_STATUS};
            let rt_lib = find_rt_lib(rt_lib)?;
            let dir = tempfile::tempdir()?;
            let (exe, _) = native::build_executable(
                &native::self_test_image(),
                dir.path(),
                "self-test",
                cc.as_deref(),
                &rt_lib,
                &Default::default(),
            )
            .map_err(|e| anyhow::anyhow!(e))?;
            let o = std::process::Command::new(&exe)
                .output()
                .context("running the self-test port")?;
            let ok = o.status.code() == Some(SELF_TEST_STATUS) && o.stdout == SELF_TEST_OUTPUT;
            if cli.json {
                print_json(&serde_json::json!({
                    "ok": ok,
                    "runtime_library": rt_lib.display().to_string(),
                    "exit_code": o.status.code(),
                }))?;
            } else if ok {
                println!("self-test ok (runtime library: {})", rt_lib.display());
            } else {
                eprintln!(
                    "self-test FAILED: exit code {:?} (want {SELF_TEST_STATUS}), output {:?}",
                    o.status.code(),
                    String::from_utf8_lossy(&o.stdout)
                );
            }
            return Ok(if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            });
        }
        Cmd::ToyAsm { input, output } => {
            let src = std::fs::read_to_string(&input)
                .with_context(|| format!("reading {}", input.display()))?;
            let a = pc_port_arch_toy::asm::assemble(&src)
                .map_err(|e| anyhow::anyhow!("{}: {e}", input.display()))?;
            std::fs::write(&output, a.to_bytes())
                .with_context(|| format!("writing {}", output.display()))?;
            if cli.json {
                print_json(
                    &serde_json::json!({"output": output.display().to_string(), "instructions": a.code.len()}),
                )?;
            } else {
                println!("wrote {} ({} instructions)", output.display(), a.code.len());
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Guest output is untrusted: escape everything except printable ASCII,
/// newline and tab, so a program cannot send terminal control sequences.
fn escape_guest_output(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        match b {
            b'\n' | b'\t' | 0x20..=0x7e => out.push(b as char),
            _ => out.push_str(&format!("\\x{b:02x}")),
        }
    }
    out
}

struct RunOpts {
    max_steps: u64,
    trace_pc: Option<u32>,
    frame_out: Option<PathBuf>,
    window: bool,
    unthrottled: bool,
    record_pad: Option<PathBuf>,
    pad_script: Option<pc_port_runtime_ps2::pad::PadScript>,
    audio_out: Option<PathBuf>,
    frame_at: Vec<capture::FrameTarget>,
    stop_at_vsync: Option<u64>,
    pc_histogram_from: Option<u64>,
    peek: Vec<u32>,
    fpu_watch_from: Option<u64>,
    json: bool,
    /// `--native` / `--no-native`; `None` = the settings file decides (D98).
    native: Option<bool>,
    /// The `--native-*` sub-options (D84); used when native code is on.
    native_opts: NativeOpts,
    profile: bool,
    keys: Option<PathBuf>,
    settings_flag: Option<PathBuf>,
    scale: Option<u32>,
    /// `--renderer` (D82); `None` = the settings file decides (D98).
    renderer: Option<Renderer>,
    save_dir: SaveDir,
    /// `--cd` disc image (D91).
    cd: Option<PathBuf>,
    /// `--cd-timing` (D92); `None` = the settings file decides (D98).
    cd_timing: Option<pc_port_runtime_ps2::cdvd::CdTiming>,
}

fn parse_cd_timing(s: &str) -> Result<pc_port_runtime_ps2::cdvd::CdTiming, String> {
    pc_port_runtime_ps2::cdvd::CdTiming::parse(s)
        .ok_or_else(|| format!("unknown CD timing `{s}` (allowed: real, instant)"))
}

/// `run --native` options (D84).
struct NativeOpts {
    dir: Option<PathBuf>,
    rebuild: bool,
    /// `--native-learn` (D86).
    learn: bool,
    cc: Option<String>,
}

/// Loads (building if needed) the native library for `m` and installs it in
/// `session`. Never fails the run: on error prints why and keeps the
/// interpreter. Returns whether native code is active.
fn attach_native(
    session: &mut pc_port_runtime_ps2::Session,
    m: &pc_port_runtime_ps2::Machine,
    elf: Option<&std::path::Path>,
    opts: &NativeOpts,
    show_progress: bool,
) -> bool {
    let Some(elf) = elf else {
        eprintln!("native: off (cannot locate the ELF file); using the interpreter");
        return false;
    };
    use pc_port_runtime_ps2::nativelib;
    // Entries learned from earlier runs (D86): pcs where lifted code fell
    // back to the interpreter, lifted as entries this time.
    // Entries learned earlier are always used (builds are incremental since
    // D87); `--native-learn` only decides whether new ones are recorded.
    let known = nativelib::read_entries(
        &nativelib::entries_path(elf, opts.dir.as_deref()),
        &mut |s| eprintln!("{s}"),
    );
    if !known.is_empty() {
        eprintln!("native: {} learned entries", known.len());
    }
    let game = elf.file_stem().map_or_else(
        || "the game".to_string(),
        |s| s.to_string_lossy().into_owned(),
    );
    eprintln!(
        "native: preparing the native library for {game} (a build after an update takes \
         a few minutes; a cached library loads at once)"
    );
    // D123: a window run shows a progress window while the library is built.
    #[cfg_attr(not(feature = "gui"), allow(unused_mut))]
    let mut rebuild = opts.rebuild;
    #[cfg(feature = "gui")]
    if show_progress && display_available(&|k| std::env::var_os(k)) {
        let outcome = build_window::run_with_window(&game, |log| {
            nativelib::load_or_build_with(
                m.image(),
                elf,
                opts.dir.as_deref(),
                opts.cc.as_deref(),
                rebuild,
                &known,
                log,
            )
            .map(drop)
        });
        match outcome {
            build_window::Outcome::Cancelled => {
                eprintln!("native: build cancelled; quitting (finished parts stay cached)");
                std::process::exit(0);
            }
            build_window::Outcome::Finished(Err(e)) => {
                eprintln!("native: off ({e}); using the interpreter");
                return false;
            }
            // The library is in the cache now: load it below.
            build_window::Outcome::Finished(Ok(())) => rebuild = false,
        }
    }
    #[cfg(not(feature = "gui"))]
    let _ = show_progress;
    match nativelib::load_or_build_with(
        m.image(),
        elf,
        opts.dir.as_deref(),
        opts.cc.as_deref(),
        rebuild,
        &known,
        &mut |s| eprintln!("{s}"),
    ) {
        Ok(code) => {
            session.set_native(Some(code));
            eprintln!("native: on");
            true
        }
        Err(e) => {
            eprintln!("native: off ({e}); using the interpreter");
            false
        }
    }
}

/// `diverge --fast-forward` (D85).
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum FastForwardArg {
    Interp,
    Native,
}

/// Prints a [`package::PackageReport`] as text.
fn print_package(r: &package::PackageReport) {
    println!(
        "packaged {} ({} files, {} bytes) into {}",
        r.name, r.files_copied, r.bytes_copied, r.out_dir
    );
    println!("start it with: {}", r.executable);
    println!("mode: {}", r.mode);
    if let Some(n) = &r.native_note {
        println!("note: {n}");
    }
    for n in &r.notes {
        println!("note: {n}");
    }
    if let Some(z) = &r.zip {
        println!("zip: {z}");
    }
}

/// Prints a [`tools::ProbeResult`] as text.
fn print_probe(r: &tools::ProbeResult, written: bool) {
    let p = &r.report;
    println!(
        "{}: {} steps, {} VSyncs, pc {} ra {}, {} GS prims",
        p.outcome, p.steps, p.vsyncs, p.pc, p.ra, p.gs_prims_drawn
    );
    for f in &p.frames {
        if f.captured {
            println!(
                "frame @VSync {} (taken at {}): {}x{}, hash {}, {}% non-black",
                f.vsync, f.taken_at_vsync, f.width, f.height, f.rgba_hash, f.non_black_percent
            );
        } else {
            println!("frame @VSync {}: display not set up", f.vsync);
        }
    }
    if !p.frames_not_reached.is_empty() {
        println!("frames not reached: {:?}", p.frames_not_reached);
    }
    if !r.images.is_empty() {
        println!(
            "{} frame image(s) returned{}",
            r.images.len(),
            if written {
                ""
            } else {
                " (use --frames-dir to write them)"
            }
        );
    }
    for pk in &p.peeks {
        println!("peek @VSync {}:", pk.vsync);
        for w in &pk.words {
            println!("  {}  {}  {}", w.addr, w.value, w.f32);
        }
    }
    if p.pc_samples > 0 {
        println!("pc histogram ({} samples):", p.pc_samples);
        for h in p.pc_histogram.iter().take(10) {
            println!("  {:>10}  {:>6}  {}%", h.addr, h.samples, h.percent);
        }
    }
    if !p.fpu_events.is_empty() {
        println!("FPU events:");
        for e in &p.fpu_events {
            println!("  VSync {} {} {}  ({})", e.vsync, e.pc, e.text, e.ra);
        }
    }
    if let Some(pr) = &p.profile {
        println!("profile ({:.1} ms):", pr.total_ms);
        for row in &pr.rows {
            println!(
                "  {:<14} {:>10.2} ms {:>10} calls {:>5.1}%",
                row.name, row.ms, row.calls, row.percent
            );
        }
    }
    if !p.stdout_tail.text.is_empty() {
        println!("guest output (tail): {}", p.stdout_tail.text);
    }
}

/// Prints a [`tools::DivergeOut`] as text.
fn print_diverge(r: &tools::DivergeOut) {
    println!(
        "{}: {} steps, clk {}, {} native runs, {} checks ({} instructions){}",
        r.outcome,
        r.steps,
        r.clk,
        r.native_runs,
        r.checks,
        r.checked_steps,
        if r.checks_exhausted {
            ", check limit reached"
        } else {
            ""
        }
    );
    if !r.stdout_tail.text.is_empty() {
        println!("guest output (tail): {}", r.stdout_tail.text);
    }
    let Some(d) = &r.divergence else {
        println!("no divergence found");
        return;
    };
    println!(
        "DIVERGENCE ({}) in check {} at clk {}: entry {}{}",
        d.kind,
        d.check,
        d.clk,
        d.entry,
        d.entry_symbol
            .as_ref()
            .map(|s| format!(" <{}>", s.text))
            .unwrap_or_default()
    );
    println!(
        "  native: {} steps, stop {}, pc {}",
        d.native_steps, d.native_stop, d.native_pc
    );
    println!(
        "  reference: {} steps, stop {}, pc {}",
        d.reference_steps, d.reference_stop, d.reference_pc
    );
    for x in &d.registers {
        println!(
            "  reg {}: native {} reference {}",
            x.name, x.native, x.reference
        );
    }
    for x in &d.memory {
        println!(
            "  mem {}: native {} reference {}",
            x.addr, x.native, x.reference
        );
    }
    if d.memory_diff_bytes > 0 {
        println!("  ({} differing RAM bytes in total)", d.memory_diff_bytes);
    }
    if let Some(dev) = &d.device {
        let f = |a: &Option<tools::AccessOut>| match a {
            Some(a) => format!(
                "{} {} x{} value {} claimed {} clk {}",
                if a.write { "write" } else { "read" },
                a.addr,
                a.bytes,
                a.value,
                a.claimed,
                a.clk
            ),
            None => "none".into(),
        };
        println!("  device access #{}:", dev.index);
        println!("    native:    {}", f(&dev.native));
        println!("    reference: {}", f(&dev.reference));
    }
    for i in &d.disasm {
        println!("{:>10}  {}  {}", i.addr, i.bytes, i.text);
    }
    println!("{}", d.hint);
}

/// After a `run --native`: stores the pcs where lifted code fell back to
/// the interpreter, so the next start lifts them too (D86).
fn learn_native_entries(
    session: &pc_port_runtime_ps2::Session,
    elf: Option<&std::path::Path>,
    opts: &NativeOpts,
) {
    use pc_port_runtime_ps2::nativelib;
    let Some(elf) = elf else { return };
    if !opts.learn {
        return;
    }
    let path = nativelib::entries_path(elf, opts.dir.as_deref());
    let known = nativelib::read_entries(&path, &mut |_| {});
    let interp: u64 = session.hs.native_fallbacks.values().sum();
    match nativelib::learn_entries(&path, &known, &session.hs.native_fallbacks) {
        Ok(0) => {}
        Ok(n) => eprintln!(
            "native: learned {n} new entries ({interp} instructions ran in the interpreter); \
             the next --native start compiles them (rebuild takes a while once)"
        ),
        Err(e) => eprintln!("native: could not save learned entries: {e}"),
    }
}

/// Writes a disc's boot ELF next to the native library of `disc` (D116):
/// `<native dir>/<disc file stem>.boot.elf`, rewritten only when it changed.
pub(crate) fn write_boot_elf_copy(
    disc: Option<&std::path::Path>,
    dir: Option<&std::path::Path>,
    bytes: &[u8],
) -> Result<std::path::PathBuf> {
    let disc = disc.context("the disc image path is unknown")?;
    let cache = pc_port_runtime_ps2::nativelib::cache_dir_for(disc, dir);
    let stem = disc
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "disc".into());
    let path = cache.join(format!("{stem}.boot.elf"));
    if std::fs::read(&path).ok().as_deref() != Some(bytes) {
        std::fs::create_dir_all(&cache).with_context(|| format!("creating {}", cache.display()))?;
        std::fs::write(&path, bytes).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(path)
}

thread_local! {
    /// The Vulkan GS renderer (D82) of a run, kept on the thread that runs
    /// the GS: the GS thread (D110) or the main thread without it. Only
    /// closures run through `devices.gs` touch it.
    static HW_GS: std::cell::RefCell<Option<pc_port_gpu_vk::hwgs::HwGs>> =
        const { std::cell::RefCell::new(None) };
}

/// Switches `session`'s GS to the Vulkan renderer (D82); `false` (with a
/// message) when Vulkan is unavailable, then the software renderer stays.
/// The renderer is created, attached and flushed on the GS's own thread
/// (D110), so the replay of a chunk overlaps with emulating the next one.
fn vulkan_renderer(session: &mut pc_port_runtime_ps2::Session, bilinear: bool) -> bool {
    let made = session
        .hs
        .devices
        .gs
        .request(|gs| -> Result<String, String> {
            let mut hw = pc_port_gpu_vk::hwgs::HwGs::new().map_err(|e| {
                format!("renderer vulkan: unavailable ({e}); using the software renderer")
            })?;
            hw.attach(gs)
                .map_err(|e| format!("renderer vulkan: {e}; using the software renderer"))?;
            let name = hw.device_name().to_string();
            HW_GS.with(|h| *h.borrow_mut() = Some(hw));
            Ok(name)
        })
        .wait();
    match made {
        Ok(name) => eprintln!("renderer: vulkan on {name}"),
        Err(msg) => {
            eprintln!("{msg}");
            return false;
        }
    }
    if bilinear {
        eprintln!("renderer vulkan: texture_filter = bilinear is ignored (software renderer only)");
    }
    session.set_gs_flush(Some(Box::new(|gs| {
        if !gs.hw_replay() {
            return;
        }
        HW_GS.with(|h| {
            if let Some(hw) = h.borrow_mut().as_mut() {
                if let Err(e) = hw.flush(gs) {
                    eprintln!("renderer vulkan: {e}; switching to the software renderer");
                    let _ = gs.set_hw_replay(false);
                }
            }
        });
    })));
    true
}

/// One line about the Vulkan renderer's work (D82), after the GS caught up.
fn vulkan_summary(session: &mut pc_port_runtime_ps2::Session) -> Option<String> {
    let s = session
        .hs
        .devices
        .gs
        .request(|_| HW_GS.with(|h| h.borrow().as_ref().map(|hw| hw.stats)))
        .wait()?;
    Some(format!(
        "renderer vulkan: {} primitives drawn on the GPU, {} skipped, {} ops dropped, {} flushes, \
         {} GPU submissions, {} dispatches; replay {:.0} ms = GPU (submit + wait) {:.0} ms + CPU {:.0} ms",
        s.drawn,
        s.skipped,
        s.dropped,
        s.flushes,
        s.submits,
        s.dispatches,
        s.draw_ns as f64 / 1e6,
        s.gpu_ns as f64 / 1e6,
        s.draw_ns.saturating_sub(s.gpu_ns) as f64 / 1e6
    ))
}

/// Rejects flag combinations `run` cannot honour.
fn check_run_flags(
    window: bool,
    trace_pc: bool,
    pad_script: bool,
    audio: bool,
    capture: bool,
    scale: bool,
) -> Result<()> {
    anyhow::ensure!(
        !(capture && (window || trace_pc)),
        "--frame-at / --stop-at-vsync need a headless run (not --window or --trace-pc)"
    );
    anyhow::ensure!(
        !(window && trace_pc),
        "--trace-pc cannot be combined with --window"
    );
    anyhow::ensure!(
        !(pad_script && trace_pc),
        "--pad-script cannot be combined with --trace-pc"
    );
    anyhow::ensure!(
        !(audio && trace_pc),
        "--audio-out cannot be combined with --trace-pc"
    );
    anyhow::ensure!(
        !(scale && trace_pc),
        "--scale cannot be combined with --trace-pc"
    );
    Ok(())
}

/// File next to the ELF that is read as key bindings when `--keys` is absent.
const KEYS_FILE: &str = "pc-port-keys.txt";

/// Key bindings for `run --window` (D73): the `--keys` file, else
/// `pc-port-keys.txt` next to the ELF, else the defaults. Also returns the
/// file used.
fn find_bindings(
    elf: Option<&std::path::Path>,
    flag: Option<&std::path::Path>,
) -> Result<(keys::Bindings, Option<PathBuf>)> {
    let path = match flag {
        Some(p) => p.to_path_buf(),
        None => match elf.and_then(|e| e.parent()).map(|d| d.join(KEYS_FILE)) {
            Some(p) if p.is_file() => p,
            _ => return Ok((keys::Bindings::default(), None)),
        },
    };
    let name = path.display();
    let len = std::fs::metadata(&path)
        .map_err(|e| anyhow::anyhow!("{name}: {e}"))?
        .len();
    anyhow::ensure!(
        len <= 64 * 1024,
        "{name}: file too large (more than 64 KiB)"
    );
    let text = std::fs::read_to_string(&path).map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
    let b = keys::Bindings::parse(&text).map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
    Ok((b, Some(path)))
}

/// Where FILEIO may write (D69).
enum SaveDir {
    None,
    Default,
    At(PathBuf),
}

fn outcome_text(o: pc_port_runtime_ps2::Outcome, max_steps: u64) -> String {
    use pc_port_runtime_ps2::Outcome;
    match o {
        Outcome::Exited(s) => format!("exited with status {s}"),
        Outcome::Trap { code, pc } => match pc_port_arch_mips::trap_name(code) {
            Some(n) => format!("stopped: trap {code:#x} ({n}) at pc {pc:#010x}"),
            None => format!("stopped: trap {code:#x} at pc {pc:#010x}"),
        },
        Outcome::StepLimit => format!("stopped: step limit ({max_steps}) reached"),
    }
}

fn run_ps2(ws: &Workspace, file: &str, opts: RunOpts) -> Result<ExitCode> {
    use pc_port_runtime_ps2::{Machine, Outcome, Session};
    let RunOpts {
        max_steps,
        trace_pc,
        frame_out,
        window,
        unthrottled,
        record_pad,
        pad_script,
        audio_out,
        frame_at,
        stop_at_vsync,
        pc_histogram_from,
        peek,
        fpu_watch_from,
        json,
        native: native_flag,
        native_opts,
        profile,
        keys,
        settings_flag,
        scale,
        renderer,
        save_dir,
        cd,
        cd_timing,
    } = opts;
    let mut native_on = false;
    let mut audio_info: Option<String> = None;
    let mut cap_report = capture::CaptureReport::default();
    // A disc image as the input file boots from it (D91); the folder of the
    // image then plays the role of the ELF's folder.
    let disc = disc::open_if_disc(std::path::Path::new(file));
    let (bytes, cd_image, elf) = if let Some(image) = disc {
        anyhow::ensure!(
            cd.is_none(),
            "{file} is a disc image already; --cd is for running an ELF with a disc"
        );
        let bytes = disc::boot_elf(&image)?;
        let path = std::fs::canonicalize(file).with_context(|| format!("reading {file}"))?;
        (bytes, Some(image), Some(path))
    } else {
        let image = cd
            .as_deref()
            .map(|p| {
                pc_port_runtime_ps2::iso9660::CdImage::open(p)
                    .map_err(|e| anyhow::anyhow!("--cd {}: {e}", p.display()))
            })
            .transpose()?;
        (ws.read(file)?, image, ws.resolve_file(file).ok())
    };
    let from_disc = cd_image.is_some() && cd.is_none();
    // Port settings (D79): read for every run; flags win over the file
    // (`--scale` for this run only, the file is not changed).
    let settings_path = settings::settings_path(elf.as_deref(), settings_flag.as_deref());
    let mut settings = match &settings_path {
        Some(p) => settings::load(p)?,
        None => settings::Settings::default(),
    };
    if let Some(p) = settings_path.as_deref().filter(|p| p.is_file()) {
        eprintln!("settings: {}", p.display());
    }
    let vulkan = renderer.unwrap_or(settings.renderer) == Renderer::Vulkan && trace_pc.is_none();
    let mut native_wanted = native_flag.unwrap_or(settings.native) && trace_pc.is_none();
    // Native code is built from an ELF file: a disc boot writes its boot ELF
    // into the native folder and builds from that copy (D116).
    let mut native_elf = elf.clone();
    if native_wanted && from_disc {
        match write_boot_elf_copy(elf.as_deref(), native_opts.dir.as_deref(), &bytes) {
            Ok(p) => native_elf = Some(p),
            Err(e) => {
                eprintln!("native: off ({e:#}); using the interpreter");
                native_wanted = false;
            }
        }
    }
    if !native_wanted && trace_pc.is_none() {
        anyhow::ensure!(
            native_opts.dir.is_none()
                && !native_opts.rebuild
                && !native_opts.learn
                && native_opts.cc.is_none(),
            "--native-dir, --native-rebuild, --native-learn and --cc need native code: \
             pass --native or set `native = on` in the settings file"
        );
    }
    let native = native_wanted.then_some(native_opts);
    let (_, img) = tools::load(&bytes)?;
    let mut m = Machine::new(img)?;
    // The boot ROM hands a disc's program its BOOT2 path as argv[0] (D108);
    // programs pick `cdrom0:` paths from it.
    if let Some(a) = cd_image.as_ref().and_then(|c| c.boot_argv0()) {
        m.boot_argv = vec![a];
    }
    m.cd_image = cd_image;
    m.cd_timing = cd_timing.unwrap_or(settings.cd_timing);
    // HLE FILEIO reads files next to the ELF, read-only (D42).
    m.host_root = elf
        .as_ref()
        .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
    // Writes go to a separate save directory (D69).
    m.save_root = match save_dir {
        SaveDir::None => None,
        SaveDir::Default => m.host_root.as_ref().map(|r| r.join("pcport-saves")),
        SaveDir::At(d) => Some(d),
    };
    if let Some(n) = scale {
        settings.scale = n;
    }
    if unthrottled {
        settings.frame_limiter = false;
    }
    let bilinear = settings.texture_filter == settings::TextureFilter::Bilinear;
    let (r, trace) = if window {
        let (bindings, used) = find_bindings(elf.as_deref(), keys.as_deref())?;
        if let Some(path) = used {
            eprintln!("key bindings: {}", path.display());
        }
        let mut session = Session::new(&m);
        session.set_gs_thread(pc_port_runtime_ps2::gs_thread_from_env());
        if let Some(n) = &native {
            native_on = attach_native(&mut session, &m, native_elf.as_deref(), n, true);
        }
        if vulkan && settings.scale != 1 {
            eprintln!(
                "renderer vulkan: internal resolution {}x is not supported yet, using 1x",
                settings.scale
            );
            settings.scale = 1;
        }
        session
            .set_scale(settings.scale)
            .map_err(|e| anyhow::anyhow!("scale: {e}"))?;
        session.set_texture_filter(bilinear);
        let hw = vulkan && vulkan_renderer(&mut session, bilinear);
        session.set_profile(profile);
        if let Some(s) = pad_script {
            session.hs.iop.pads.script = s;
        }
        // `--audio-out` in a window run: the WAV gets the same frames as
        // the host device (D75).
        let mut wav_out = match &audio_out {
            Some(path) => Some((
                wav::WavWriter::create(path, pc_port_runtime_ps2::audsrv::OUT_RATE, 2)
                    .with_context(|| format!("creating {}", path.display()))?,
                None::<std::io::Error>,
            )),
            None => None,
        };
        let mut sink = |s: &[i16]| {
            if let Some((w, err)) = wav_out.as_mut() {
                if err.is_none() {
                    *err = w.write_samples(s).err();
                }
            }
        };
        let recorded = window::run_windowed(
            &mut m,
            &mut session,
            max_steps,
            &|o| outcome_text(o, max_steps),
            bindings,
            audio_out.as_ref().map(|_| &mut sink as window::AudioSink),
            settings,
            settings_path.clone(),
        )?;
        if let Some(path) = &record_pad {
            let text: Vec<String> = recorded
                .iter()
                .map(|(v, p)| format!("{v}:{}", pc_port_runtime_ps2::pad::format_pad_state(p)))
                .collect();
            std::fs::write(path, text.join(","))
                .with_context(|| format!("writing {}", path.display()))?;
            eprintln!(
                "pad input: {} events written to {}",
                recorded.len(),
                path.display()
            );
        }
        if let (Some((w, err)), Some(path)) = (wav_out, &audio_out) {
            let frames = w.data_bytes() / 4;
            w.finish()
                .and(err.map_or(Ok(()), Err))
                .with_context(|| format!("writing {}", path.display()))?;
            audio_info = Some(format!(
                "{frames} frames ({:.2} s) written to {}",
                frames as f64 / f64::from(pc_port_runtime_ps2::audsrv::OUT_RATE),
                path.display()
            ));
        }
        if let Some(line) = hw.then(|| vulkan_summary(&mut session)).flatten() {
            eprintln!("{line}");
        }
        if let (true, Some(n)) = (native_on, &native) {
            learn_native_entries(&session, native_elf.as_deref(), n);
        }
        (session.report(), Vec::new())
    } else if trace_pc.is_some() {
        m.run_interp_traced(max_steps, trace_pc)
    } else {
        let mut session = Session::new(&m);
        session.set_gs_thread(pc_port_runtime_ps2::gs_thread_from_env());
        if let Some(n) = &native {
            native_on = attach_native(&mut session, &m, native_elf.as_deref(), n, false);
        }
        if vulkan && settings.scale != 1 {
            eprintln!(
                "renderer vulkan: internal resolution {}x is not supported yet, using 1x",
                settings.scale
            );
            settings.scale = 1;
        }
        session
            .set_scale(settings.scale)
            .map_err(|e| anyhow::anyhow!("scale: {e}"))?;
        session.set_texture_filter(bilinear);
        let hw = vulkan && vulkan_renderer(&mut session, bilinear);
        session.set_profile(profile);
        if let Some(s) = pad_script {
            session.hs.iop.pads.script = s;
        }
        let cap = capture::CaptureOpts {
            frames: frame_at,
            stop_at: stop_at_vsync,
            pc_from: pc_histogram_from,
            peek: peek.clone(),
            fpu_from: fpu_watch_from,
        };
        if let Some(path) = &audio_out {
            session.set_audio_capture(true);
            let mut w = wav::WavWriter::create(path, pc_port_runtime_ps2::audsrv::OUT_RATE, 2)
                .with_context(|| format!("creating {}", path.display()))?;
            let mut werr = None;
            let mut sink = |s: &[i16]| {
                if werr.is_none() {
                    werr = w.write_samples(s).err();
                }
            };
            cap_report =
                capture::run_headless(&mut session, &mut m, max_steps, &cap, Some(&mut sink))?.1;
            if werr.is_none() {
                werr = w.write_samples(&session.take_audio()).err();
            }
            let frames = w.data_bytes() / 4;
            w.finish()
                .and(werr.map_or(Ok(()), Err))
                .with_context(|| format!("writing {}", path.display()))?;
            audio_info = Some(format!(
                "{frames} frames ({:.2} s) written to {}",
                frames as f64 / f64::from(pc_port_runtime_ps2::audsrv::OUT_RATE),
                path.display()
            ));
        } else {
            cap_report = capture::run_headless(&mut session, &mut m, max_steps, &cap, None)?.1;
        }
        if let Some(line) = hw.then(|| vulkan_summary(&mut session)).flatten() {
            eprintln!("{line}");
        }
        if let (true, Some(n)) = (native_on, &native) {
            learn_native_entries(&session, native_elf.as_deref(), n);
        }
        (session.report(), Vec::new())
    };
    let trace: Vec<_> = trace.iter().map(|a| a.map(|v| format!("{v:#x}"))).collect();
    let frame_info = match (&r.frame, &frame_out) {
        (Some(f), Some(path)) => {
            std::fs::write(
                path,
                pc_port_gpu_ps2::png::encode(f.width, f.height, &f.rgba),
            )
            .with_context(|| format!("writing {}", path.display()))?;
            Some(format!(
                "{}x{} written to {}",
                f.width,
                f.height,
                path.display()
            ))
        }
        (Some(f), None) => Some(format!("{}x{}", f.width, f.height)),
        (None, _) => None,
    };
    let outcome = outcome_text(r.outcome, max_steps);
    let unimplemented: Vec<_> = r
        .unimplemented
        .iter()
        .map(|u| serde_json::json!({"syscall": u.num, "first_pc": format!("{:#010x}", u.first_pc), "count": u.count}))
        .collect();
    if json {
        print_json(&serde_json::json!({
            "outcome": outcome,
            "native": native_on,
            "steps": r.steps,
            "pc": format!("{:#010x}", m.state.reg(pc_port_arch_mips::PC) as u32),
            "stdout": {"untrusted": true, "text": escape_guest_output(&r.stdout)},
            "unimplemented_syscalls": unimplemented,
            "profile": r.profile.as_ref().map(|p| serde_json::json!({
                "total_ms": p.total.as_secs_f64() * 1000.0,
                "rows": p.lines().iter().map(|(n, ms, calls, pct)| serde_json::json!({"name": n, "ms": ms, "calls": calls, "percent": pct})).collect::<Vec<_>>(),
            })),
            "trace": trace,
            "audio": audio_info,
            "frames_at": cap_report.frames.iter().map(|f| serde_json::json!({"vsync": f.vsync, "taken_at_vsync": f.taken_at, "path": f.path.display().to_string(), "width": f.width, "height": f.height, "bytes": std::fs::metadata(&f.path).map(|m| m.len()).ok()})).collect::<Vec<_>>(),
            "capture_notes": cap_report.notes,
            "stopped_at_vsync": cap_report.stopped_at,
            "pc_samples": cap_report.samples,
            "peeks": cap_report.peeks.iter().map(|(v, ws)| serde_json::json!({"vsync": v, "words": ws.iter().map(|w| format!("{w:#010x}")).collect::<Vec<_>>(), "f32": ws.iter().map(|w| f32::from_bits(*w)).collect::<Vec<_>>()})).collect::<Vec<_>>(),
            "pc_histogram": cap_report.pc_hist.iter().map(|(a, n)| serde_json::json!({"pc": format!("{a:#010x}"), "samples": n})).collect::<Vec<_>>(),
            "ra_histogram": cap_report.ra_hist.iter().map(|(a, n)| serde_json::json!({"ra": format!("{a:#010x}"), "samples": n})).collect::<Vec<_>>(),
            "library_hle": m.lib_patches.iter().map(|p| serde_json::json!({"function": p.name, "entry": format!("{:#010x}", p.entry)})).collect::<Vec<_>>(),
            "gs": {
                "prims_drawn": r.gs_prims,
                "frame": frame_info,
                "unsupported": {
                    "textured_prims": r.gs_unsupported.textured_prims,
                    "alpha_blended_prims": r.gs_unsupported.alpha_blended_prims,
                    "depth_tested_prims": r.gs_unsupported.depth_tested_prims,
                    "pixel_formats": r.gs_unsupported.pixel_formats,
                    "clut_csm2_loads": r.gs_unsupported.clut_csm2,
                    "local_to_host_transfers": r.gs_unsupported.local_to_host,
                    "mixed_size_copies": r.gs_unsupported.mixed_size_copies,
                    "mipmapped_prims": r.gs_unsupported.mipmapped_prims,
                },
            },
            "unimplemented_rpc_calls": r.rpc_calls.iter().map(|c| serde_json::json!({"server": format!("{:#010x}", c.sid), "function": c.func, "count": c.count})).collect::<Vec<_>>(),
            "iop_modules": {"untrusted": true, "modules": r.iop_modules.iter().map(|m| serde_json::json!({"id": m.id, "name": pc_port_scan::escape_untrusted(&String::from_utf8_lossy(&m.name), 64).0, "loadfile_function": m.func, "run": m.run.name(), "version": format!("{:#06x}", m.version), "load_address": format!("{:#010x}", m.base), "started": m.started, "resident": m.resident, "start_result": m.start_result})).collect::<Vec<_>>()},
            "unimplemented_iop_imports": {"untrusted": true, "imports": r.unimplemented_iop_imports.iter().map(|u| serde_json::json!({"library": pc_port_scan::escape_untrusted(&pc_port_runtime_ps2::irx::lib_name(&u.lib), 16).0, "function": u.fno, "count": u.count, "first_pc": format!("{:#010x}", u.first_pc)})).collect::<Vec<_>>()},
            "iop_steps": r.iop_steps,
            "iop_threads": r.iop_threads.iter().map(|(id, entry, prio, state, pc)| serde_json::json!({"id": id, "entry": format!("{entry:#010x}"), "prio": prio, "state": state, "pc": format!("{pc:#010x}")})).collect::<Vec<_>>(),
            "sio2": {"transfers": r.sio2_transfers, "memcard_writes": r.memcard_writes},
            "iop_faults": r.iop_faults.iter().map(|f| serde_json::json!({"pc": format!("{:#010x}", f.pc), "code": f.code, "thread": f.thread})).collect::<Vec<_>>(),
            "thread_switches": r.thread_switches,
            "threads": r.threads.iter().map(|t| serde_json::json!({"id": t.id, "status": t.status, "prio": t.prio, "entry": format!("{:#010x}", t.entry), "wait": t.wait, "wait_sema": t.wait_sema, "wakeups": t.wakeups, "pc": t.pc.map(|v| format!("{v:#010x}")), "ra": t.ra.map(|v| format!("{v:#010x}"))})).collect::<Vec<_>>(),
            "semas": r.semas.iter().map(|s| serde_json::json!({"id": s.id, "count": s.count, "max": s.max, "waiters": s.waiters})).collect::<Vec<_>>(),
            "vblanks": r.vblanks,
            "file_opens": {"untrusted": true, "files": r.file_opens.iter().map(|f| serde_json::json!({"path": pc_port_scan::escape_untrusted(&String::from_utf8_lossy(&f.name), 256).0, "result": f.result})).collect::<Vec<_>>()},
            "dma": (0..10).filter(|&c| r.dma_transfers[c] > 0).map(|c| serde_json::json!({"channel": c, "transfers": r.dma_transfers[c], "qwords": r.dma_qwords[c]})).collect::<Vec<_>>(),
            "unknown_iop_commands": r.unknown_iop_commands.iter().map(|c| serde_json::json!({"cid": format!("{:#010x}", c.cid), "count": c.count})).collect::<Vec<_>>(),
        }))?;
    } else {
        print!("{}", escape_guest_output(&r.stdout));
        eprintln!("[pc-port] {outcome} after {} instructions", r.steps);
        if native.is_some() {
            eprintln!(
                "[pc-port] native code: {}",
                if native_on { "on" } else { "off" }
            );
        }
        if let Some(a) = &audio_info {
            eprintln!("[pc-port] audio: {a}");
        }
        if let Some(k) = cap_report.stopped_at {
            eprintln!("[pc-port] stopped at VSync {k}");
        }
        for f in &cap_report.frames {
            let bytes = std::fs::metadata(&f.path).map_or(0, |m| m.len());
            eprintln!(
                "[pc-port] frame at VSync {} (taken at {}): {}x{}, {bytes} bytes, {}",
                f.vsync,
                f.taken_at,
                f.width,
                f.height,
                f.path.display()
            );
        }
        for n in &cap_report.notes {
            eprintln!("[pc-port] note: {n}");
        }
        for e in &cap_report.fpu_events {
            eprintln!(
                "[pc-port] fpu VSync {} pc {:#010x} insn {:#010x} fs {:#010x} ({}) ft {:#010x} ({}) -> fd {:#010x} ra {:#010x}",
                e.vsync,
                e.pc,
                e.insn,
                e.fs,
                f32::from_bits(e.fs),
                e.ft,
                f32::from_bits(e.ft),
                e.fd,
                e.ra
            );
        }
        for (v, ws) in &cap_report.peeks {
            let items: Vec<String> = peek
                .iter()
                .zip(ws)
                .map(|(a, w)| format!("{a:#010x}={w:#010x} ({})", f32::from_bits(*w)))
                .collect();
            eprintln!("[pc-port] peek at VSync {v}: {}", items.join("  "));
        }
        if cap_report.samples > 0 {
            let pct = |n: u64| 100.0 * n as f64 / cap_report.samples as f64;
            eprintln!("[pc-port] {} pc samples; top pcs:", cap_report.samples);
            for (a, n) in &cap_report.pc_hist {
                eprintln!("  {a:#010x}  {n:>8}  {:5.1} %", pct(*n));
            }
            eprintln!("[pc-port] top ra values:");
            for (a, n) in &cap_report.ra_hist {
                eprintln!("  {a:#010x}  {n:>8}  {:5.1} %", pct(*n));
            }
        }
        if let Some(p) = &r.profile {
            eprintln!("[pc-port] profile (wall time):");
            for (n, ms, calls, pct) in p.lines() {
                eprintln!("[pc-port]   {n:<12} {ms:>10.1} ms {pct:>5.1} %  {calls} calls");
            }
            let ns = &p.native_stats;
            if ns.runs > 0 {
                let all = (ns.native_insns + ns.interp_insns).max(1) as f64;
                eprintln!(
                    "[pc-port] native split: {} insns native ({:.1} %), {} interpreted; {} native runs \
                     (service {}, syscall {}, need interpreter {})",
                    ns.native_insns,
                    100.0 * ns.native_insns as f64 / all,
                    ns.interp_insns,
                    ns.runs,
                    ns.stop_service,
                    ns.stop_syscall,
                    ns.stop_need_interp
                );
                eprintln!(
                    "[pc-port] native device accesses: {} reads, {} writes",
                    ns.bus_reads, ns.bus_writes
                );
                eprintln!("[pc-port] top interpreted pcs (pc, times, insns):");
                for (pc, c, i) in ns.top_fallbacks(15) {
                    eprintln!(
                        "[pc-port]   {pc:#010x} {c:>10} {i:>14}  {:5.1} %",
                        100.0 * i as f64 / all
                    );
                }
            }
        }
        for u in &r.unimplemented {
            eprintln!(
                "[pc-port] unimplemented syscall {} (first at {:#010x}, {} calls)",
                u.num, u.first_pc, u.count
            );
        }
    }
    Ok(if r.outcome == Outcome::Exited(0) {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

/// The `pcport_rt` static library linked into native ports. Order:
/// `--rt-lib`, `$PCPORT_RT_LIB`, next to the pc-port executable (zip/tar.gz,
/// msi, developer builds), `<exe dir>/../lib/pc-port/` (deb, rpm, Flatpak).
fn find_rt_lib(explicit: Option<PathBuf>) -> Result<PathBuf> {
    let name = pc_port_runtime_ps2::native::rt_lib_name();
    if let Some(p) = explicit.or_else(|| {
        std::env::var_os("PCPORT_RT_LIB")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }) {
        anyhow::ensure!(p.is_file(), "runtime library {} not found", p.display());
        return Ok(p);
    }
    let exe = std::env::current_exe().context("cannot locate the pc-port executable")?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let dir = exe
        .parent()
        .context("pc-port executable has no directory")?;
    let candidates = [
        dir.join(name),
        dir.join("..").join("lib").join("pc-port").join(name),
    ];
    candidates
        .iter()
        .find(|p| p.is_file())
        .cloned()
        .with_context(|| {
            format!(
                "runtime library {name} not found (looked in {} and {}); developers: \
                 `cargo build -p pc-port-port-rt`; or pass --rt-lib / set PCPORT_RT_LIB",
                candidates[0].display(),
                candidates[1].display()
            )
        })
}

/// Extra discovery entries: `--entries` file plus the port's fallback log
/// (`<dir>/<stem>.fallback.txt`) from earlier runs, if it exists.
fn read_entries(
    explicit: Option<&std::path::Path>,
    dir: &std::path::Path,
    stem: &str,
) -> Result<std::collections::BTreeSet<u64>> {
    use pc_port_runtime_ps2::native::{fallback_log_name, parse_entry_list};
    let mut out = std::collections::BTreeSet::new();
    let log = dir.join(fallback_log_name(stem));
    for (path, required) in [(explicit.map(PathBuf::from), true), (Some(log), false)] {
        let Some(path) = path else { continue };
        if !required && !path.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let set =
            parse_entry_list(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        out.extend(set);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gui_opens_only_without_arguments_package_and_with_display() {
        assert!(wants_gui(1, false, true, true));
        assert!(!wants_gui(2, false, true, true), "arguments given");
        assert!(
            !wants_gui(1, true, true, true),
            "launcher mode has priority"
        );
        assert!(!wants_gui(1, false, false, true), "no gui feature");
        assert!(!wants_gui(1, false, true, false), "no display");
    }

    #[test]
    fn display_detection_reads_the_environment() {
        let none = |_: &str| None;
        let x11 = |k: &str| (k == "DISPLAY").then(|| std::ffi::OsString::from(":0"));
        let wl = |k: &str| (k == "WAYLAND_DISPLAY").then(|| std::ffi::OsString::from("wayland-0"));
        let empty = |_: &str| Some(std::ffi::OsString::new());
        let no_gui = |k: &str| (k != "WAYLAND_DISPLAY").then(|| std::ffi::OsString::from("1"));
        assert!(!display_available(&no_gui), "PCPORT_NO_GUI wins everywhere");
        if cfg!(any(windows, target_os = "macos")) {
            assert!(display_available(&none));
        } else {
            assert!(!display_available(&none));
            assert!(!display_available(&empty));
            assert!(display_available(&x11));
            assert!(display_available(&wl));
        }
    }

    #[test]
    fn unthrottled_requires_window() {
        assert!(Cli::try_parse_from(["pc-port", "run", "x.elf", "--unthrottled"]).is_err());
        assert!(
            Cli::try_parse_from(["pc-port", "run", "x.elf", "--window", "--unthrottled"]).is_ok()
        );
    }

    #[test]
    fn pad_script_rejects_trace_pc() {
        assert!(check_run_flags(false, true, true, false, false, false).is_err());
        assert!(check_run_flags(false, false, true, false, false, false).is_ok());
        assert!(check_run_flags(true, false, true, false, false, false).is_ok());
    }

    #[test]
    fn capture_flags_are_headless_only() {
        assert!(check_run_flags(true, false, false, false, true, false).is_err());
        assert!(check_run_flags(false, true, false, false, true, false).is_err());
        assert!(check_run_flags(false, false, false, false, true, false).is_ok());
        // Together with audio and a pad script.
        assert!(check_run_flags(false, false, true, true, true, false).is_ok());
        let c = Cli::try_parse_from([
            "pc-port",
            "run",
            "x.elf",
            "--frame-at",
            "1:a.png",
            "--stop-at-vsync",
            "2",
        ])
        .unwrap();
        assert!(matches!(
            c.cmd,
            Cmd::Run {
                frame_at: Some(_),
                stop_at_vsync: Some(2),
                pc_histogram_from: None,
                peek: None,
                fpu_watch_from: None,
                ..
            }
        ));
        assert!(Cli::try_parse_from(["pc-port", "run", "x.elf", "--stop-at-vsync", "x"]).is_err());
    }

    #[test]
    fn audio_out_parses_and_rejects_trace_pc() {
        let c = Cli::try_parse_from(["pc-port", "run", "x.elf", "--audio-out", "o.wav"]).unwrap();
        assert!(matches!(
            c.cmd,
            Cmd::Run {
                audio_out: Some(_),
                ..
            }
        ));
        assert!(Cli::try_parse_from(["pc-port", "run", "x.elf", "--audio-out"]).is_err());
        assert!(check_run_flags(false, true, false, true, false, false).is_err());
        assert!(check_run_flags(false, false, false, true, false, false).is_ok());
        assert!(check_run_flags(true, false, false, true, false, false).is_ok());
    }

    #[test]
    fn scale_rejects_trace_pc() {
        assert!(check_run_flags(false, true, false, false, false, true).is_err());
        assert!(check_run_flags(false, false, false, false, false, true).is_ok());
        assert!(check_run_flags(true, false, false, false, false, true).is_ok());
        let c = Cli::try_parse_from(["pc-port", "run", "x.elf", "--scale", "2"]).unwrap();
        assert!(matches!(c.cmd, Cmd::Run { scale: Some(2), .. }));
        assert!(Cli::try_parse_from(["pc-port", "run", "x.elf", "--scale", "x"]).is_err());
    }

    #[test]
    fn package_parses_and_native_flags_conflict() {
        let c = Cli::try_parse_from([
            "pc-port",
            "package",
            "g.elf",
            "--out",
            "o",
            "--assets",
            "a",
            "--renderer",
            "vulkan",
            "--no-native",
            "--scale",
            "2",
            "--upscale",
            "fsr",
            "--cd-timing",
            "instant",
            "--zip",
        ])
        .unwrap();
        assert!(matches!(
            c.cmd,
            Cmd::Package {
                no_native: true,
                zip: true,
                scale: Some(2),
                ..
            }
        ));
        assert!(Cli::try_parse_from(["pc-port", "package", "g.elf"]).is_err()); // --out
        assert!(Cli::try_parse_from([
            "pc-port",
            "package",
            "g.elf",
            "--out",
            "o",
            "--native",
            "--no-native"
        ])
        .is_err());
        assert!(Cli::try_parse_from([
            "pc-port",
            "package",
            "g.elf",
            "--out",
            "o",
            "--cd-timing",
            "x"
        ])
        .is_err());
        // run: --no-native conflicts with --native; flags are optional.
        assert!(
            Cli::try_parse_from(["pc-port", "run", "x.elf", "--native", "--no-native"]).is_err()
        );
        let c = Cli::try_parse_from(["pc-port", "run", "x.elf"]).unwrap();
        assert!(matches!(
            c.cmd,
            Cmd::Run {
                renderer: None,
                cd_timing: None,
                native: false,
                no_native: false,
                ..
            }
        ));
    }

    #[test]
    fn launcher_options_mirror_run_window() {
        let root = PathBuf::from("/pkg");
        let l = package::Launch {
            root: root.clone(),
            manifest: package::Manifest::parse(
                "format = 1\nname = g\nkind = elf\ngame = game/g.elf\n\
                 settings = pc-port-settings.txt\nsaves = saves\nnative = on\n\
                 native_dir = pcport-native\ncomplete = yes\n",
            )
            .unwrap(),
            game: root.join("game/g.elf"),
            settings: root.join("pc-port-settings.txt"),
            saves: root.join("saves"),
            native_dir: root.join("pcport-native"),
        };
        let o = launch_run_opts(&l);
        assert!(o.window && !o.json && o.trace_pc.is_none());
        assert_eq!(o.native, Some(true));
        assert_eq!(o.native_opts.dir, Some(root.join("pcport-native")));
        assert!(o.native_opts.learn, "a native package learns while playing");
        assert_eq!(o.settings_flag, Some(root.join("pc-port-settings.txt")));
        assert!(matches!(o.save_dir, SaveDir::At(ref d) if *d == root.join("saves")));
        assert!(o.renderer.is_none() && o.cd_timing.is_none()); // the settings file decides
        assert!(o.max_steps > 1 << 50);
    }

    #[test]
    fn keys_requires_window() {
        assert!(Cli::try_parse_from(["pc-port", "run", "x.elf", "--keys", "k.txt"]).is_err());
        assert!(
            Cli::try_parse_from(["pc-port", "run", "x.elf", "--window", "--keys", "k.txt"]).is_ok()
        );
        assert!(Cli::try_parse_from(["pc-port", "keys"]).is_ok());
    }

    #[test]
    fn bindings_lookup_order() {
        use pc_port_runtime_ps2::pad::BTN_CROSS;
        use winit::keyboard::KeyCode;
        let dir = tempfile::tempdir().unwrap();
        let elf = dir.path().join("game.elf");
        let beside = dir.path().join(KEYS_FILE);
        let flag = dir.path().join("other.txt");

        // Nothing: defaults.
        let (b, used) = find_bindings(Some(&elf), None).unwrap();
        assert!(used.is_none());
        assert_eq!(b, keys::Bindings::default());
        // File next to the ELF.
        std::fs::write(&beside, "cross = KeyC\n").unwrap();
        let (b, used) = find_bindings(Some(&elf), None).unwrap();
        assert_eq!(used.as_deref(), Some(beside.as_path()));
        assert_eq!(b.mask_for(KeyCode::KeyC), BTN_CROSS as u32);
        // Flag wins.
        std::fs::write(&flag, "cross = KeyV\n").unwrap();
        let (b, used) = find_bindings(Some(&elf), Some(&flag)).unwrap();
        assert_eq!(used.as_deref(), Some(flag.as_path()));
        assert_eq!(b.mask_for(KeyCode::KeyV), BTN_CROSS as u32);
        assert_eq!(b.mask_for(KeyCode::KeyC), 0);
        // Missing flag file is an error, even with a file next to the ELF.
        assert!(find_bindings(Some(&elf), Some(&dir.path().join("nope.txt"))).is_err());
        // Invalid file next to the ELF is an error naming the file.
        std::fs::write(&beside, "cross = Bogus\n").unwrap();
        let e = find_bindings(Some(&elf), None).unwrap_err().to_string();
        assert!(e.contains(KEYS_FILE) && e.contains("line 1"), "{e}");
        // Too large.
        std::fs::write(&flag, vec![b'#'; 64 * 1024 + 1]).unwrap();
        assert!(find_bindings(None, Some(&flag)).is_err());
        // No ELF path and no flag: defaults.
        assert!(find_bindings(None, None).unwrap().1.is_none());
    }
}
