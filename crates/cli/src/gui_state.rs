// SPDX-License-Identifier: GPL-3.0-or-later
//! Logic behind the port builder window (D98): form state, validation,
//! progress formatting and the remembered-options file. Everything here is
//! plain data and functions so it can be tested without a display; `gui.rs`
//! only draws it.

use crate::package::{self, GameKind, PackageOptions, Progress};
use crate::settings::{Aspect, Renderer, Settings, Sharpness, TextureFilter, Upscale};
use pc_port_runtime_ps2::cdvd::CdTiming;
use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// Name of the remembered-options file inside the config folder.
pub const CONFIG_DIR_NAME: &str = "pc-port";
/// File name of the remembered options.
pub const CONFIG_FILE: &str = "gui.txt";
/// Largest remembered-options file that is read.
pub const MAX_CONFIG_BYTES: usize = 16 * 1024;
/// Most lines of the remembered-options file that are looked at.
pub const MAX_CONFIG_LINES: usize = 100;
/// Longest remembered path.
pub const MAX_CONFIG_PATH: usize = 4096;
/// Most lines the log panel keeps.
pub const MAX_LOG_LINES: usize = 2000;

/// What the form holds. Paths are text so the user can type or paste them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Form {
    pub game: String,
    pub assets: String,
    pub out: String,
    /// Empty = the default made from the game file name.
    pub name: String,
    /// Defaults written into the package's settings file. `native` here is
    /// unused; the form has its own `native` flag.
    pub settings: Settings,
    /// Build the native library (ignored for disc images).
    pub native: bool,
    pub zip: bool,
    /// What `game` points at; refreshed by [`Form::refresh_kind`].
    pub kind: Option<GameKind>,
}

impl Default for Form {
    fn default() -> Self {
        Form {
            game: String::new(),
            assets: String::new(),
            out: String::new(),
            name: String::new(),
            settings: Settings::default(),
            native: true,
            zip: false,
            kind: None,
        }
    }
}

/// Looks at the first bytes of `path`: an ELF, a disc image (anything else
/// that is a file), or nothing usable. Cheap; the real validation is done by
/// `build_package`.
pub fn detect_kind(path: &Path) -> Option<GameKind> {
    let mut f = std::fs::File::open(path).ok()?;
    if !f.metadata().ok()?.is_file() {
        return None;
    }
    let mut magic = [0u8; 4];
    if f.read_exact(&mut magic).is_err() {
        return None;
    }
    Some(if magic == *b"\x7fELF" {
        GameKind::Elf
    } else {
        GameKind::Disc
    })
}

impl Form {
    /// Re-reads what the game path points at. Call when the text changes.
    pub fn refresh_kind(&mut self) {
        let g = self.game.trim();
        self.kind = if g.is_empty() {
            None
        } else {
            detect_kind(Path::new(g))
        };
    }

    pub fn is_disc(&self) -> bool {
        self.kind == Some(GameKind::Disc)
    }

    /// The name that will be used: the typed one, else the default made
    /// from the game file name.
    pub fn effective_name(&self) -> String {
        let typed = self.name.trim();
        if !typed.is_empty() {
            return typed.to_string();
        }
        let stem = Path::new(self.game.trim())
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        package::default_name(&stem)
    }

    /// Live message about the package name (`None` = fine).
    pub fn name_problem(&self) -> Option<String> {
        let typed = self.name.trim();
        if typed.is_empty() {
            return None;
        }
        package::check_name(typed).err()
    }

    /// Everything that stops the Build button; empty = ready.
    pub fn problems(&self) -> Vec<String> {
        let mut v = Vec::new();
        let game = self.game.trim();
        if game.is_empty() {
            v.push("Choose the game file.".to_string());
        } else if self.kind.is_none() {
            v.push("The game file does not exist or is not a file.".to_string());
        }
        if !self.is_disc()
            && !self.assets.trim().is_empty()
            && !Path::new(self.assets.trim()).is_dir()
        {
            v.push("The assets folder does not exist.".to_string());
        }
        if self.out.trim().is_empty() {
            v.push("Choose the output folder.".to_string());
        }
        if let Some(p) = self.name_problem() {
            v.push(format!("Package name: {p}"));
        }
        v
    }

    pub fn can_build(&self) -> bool {
        self.problems().is_empty()
    }

    /// The options for `build_package`, or the problems that block it.
    pub fn to_options(&self) -> Result<PackageOptions, Vec<String>> {
        let problems = self.problems();
        if !problems.is_empty() {
            return Err(problems);
        }
        let mut o = PackageOptions::new(self.game.trim(), self.out.trim());
        let disc = self.is_disc();
        if !disc && !self.assets.trim().is_empty() {
            o.assets = Some(PathBuf::from(self.assets.trim()));
        }
        if !self.name.trim().is_empty() {
            o.name = Some(self.name.trim().to_string());
        }
        o.settings = self.settings;
        o.native = self.native && !disc;
        o.zip = self.zip;
        Ok(o)
    }
}

/// Fraction for the progress bar: `None` = indeterminate (`total == 0`).
pub fn progress_fraction(p: &Progress) -> Option<f32> {
    if p.total == 0 {
        None
    } else {
        Some((p.done as f64 / p.total as f64).clamp(0.0, 1.0) as f32)
    }
}

/// Bytes as `12.3 MiB`.
pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u + 1 < UNITS.len() {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// One line for the status text under the bar.
pub fn progress_text(p: &Progress) -> String {
    if p.total == 0 {
        format!("{} ...", p.step)
    } else {
        format!(
            "{}: {} of {}",
            p.step,
            human_bytes(p.done),
            human_bytes(p.total)
        )
    }
}

/// Log of build steps: a step is logged once, however many progress
/// updates it sends; bounded.
#[derive(Debug, Default)]
pub struct Log {
    pub lines: Vec<String>,
    last_step: String,
}

impl Log {
    pub fn push_progress(&mut self, p: &Progress) {
        if p.step != self.last_step {
            self.last_step.clone_from(&p.step);
            self.push(p.step.clone());
        }
    }

    pub fn push(&mut self, line: String) {
        self.lines.push(line);
        if self.lines.len() > MAX_LOG_LINES {
            let extra = self.lines.len() - MAX_LOG_LINES;
            self.lines.drain(..extra);
        }
    }
}

// ---------------------------------------------------------------------------
// Remembered options
// ---------------------------------------------------------------------------

/// The operating systems whose config folder rules we know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostOs {
    Windows,
    Mac,
    Other,
}

impl HostOs {
    pub fn current() -> HostOs {
        if cfg!(windows) {
            HostOs::Windows
        } else if cfg!(target_os = "macos") {
            HostOs::Mac
        } else {
            HostOs::Other
        }
    }
}

/// Where the remembered options live, from environment lookups (injected so
/// tests need no real environment). Relative or empty values are ignored.
pub fn config_file_path(os: HostOs, env: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let abs = |k: &str| {
        env(k)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.as_os_str().len() > 1)
    };
    let base = match os {
        HostOs::Windows => abs("APPDATA")?,
        HostOs::Mac => abs("HOME")?.join("Library").join("Application Support"),
        HostOs::Other => {
            abs("XDG_CONFIG_HOME").or_else(|| abs("HOME").map(|h| h.join(".config")))?
        }
    };
    Some(base.join(CONFIG_DIR_NAME).join(CONFIG_FILE))
}

/// [`config_file_path`] for this machine.
pub fn default_config_path() -> Option<PathBuf> {
    config_file_path(HostOs::current(), &|k| std::env::var_os(k))
}

fn ok_path_text(s: &str) -> bool {
    s.len() <= MAX_CONFIG_PATH && !s.chars().any(char::is_control)
}

const PATH_KEYS: [&str; 3] = ["game", "assets", "out"];

/// Text of the remembered-options file for `form`.
pub fn config_text(form: &Form) -> String {
    let mut t = String::from("# PC-PORT port builder: remembered options. Safe to delete.\n");
    for (k, v) in [
        ("game", &form.game),
        ("assets", &form.assets),
        ("out", &form.out),
    ] {
        if ok_path_text(v) {
            t.push_str(&format!("{k} = {}\n", v.trim()));
        }
    }
    t.push_str(&format!("native_build = {}\n", on_off(form.native)));
    t.push_str(&format!("zip = {}\n", on_off(form.zip)));
    // The settings lines (without the comment lines) in the settings-file spelling.
    for line in form.settings.to_file_text().lines() {
        if !line.starts_with('#') && !line.trim().is_empty() && !line.starts_with("native =") {
            t.push_str(line);
            t.push('\n');
        }
    }
    t
}

fn on_off(b: bool) -> &'static str {
    if b {
        "on"
    } else {
        "off"
    }
}

/// Applies one settings line (`key`, `value`) to `s`; false = not a valid
/// setting. Reuses the strict settings parser on that single line.
fn apply_setting(s: &mut Settings, key: &str, value: &str) -> bool {
    if key == "native" {
        return false;
    }
    let Ok(one) = Settings::parse(&format!("{key} = {value}")) else {
        return false;
    };
    match key {
        "scale" => s.scale = one.scale,
        "upscale" => s.upscale = one.upscale,
        "sharpness" => s.sharpness = one.sharpness,
        "aspect" => s.aspect = one.aspect,
        "texture_filter" => s.texture_filter = one.texture_filter,
        "frame_limiter" => s.frame_limiter = one.frame_limiter,
        "renderer" => s.renderer = one.renderer,
        "cd_timing" => s.cd_timing = one.cd_timing,
        _ => return false,
    }
    true
}

/// Parses remembered options as untrusted text: size and line caps, bad
/// lines ignored. Starts from defaults.
pub fn parse_config(text: &str) -> Form {
    let mut form = Form::default();
    if text.len() > MAX_CONFIG_BYTES {
        return form;
    }
    for raw in text.lines().take(MAX_CONFIG_LINES) {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        if PATH_KEYS.contains(&key) {
            if ok_path_text(value) {
                match key {
                    "game" => form.game = value.to_string(),
                    "assets" => form.assets = value.to_string(),
                    _ => form.out = value.to_string(),
                }
            }
            continue;
        }
        match (key, value) {
            ("native_build", "on" | "off") => form.native = value == "on",
            ("zip", "on" | "off") => form.zip = value == "on",
            _ => {
                apply_setting(&mut form.settings, key, value);
            }
        }
    }
    form
}

/// Loads the remembered options (defaults when missing or unreadable).
pub fn load_config(path: &Path) -> Form {
    let text = std::fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .and_then(|_| std::fs::File::open(path).ok())
        .and_then(|f| {
            let mut buf = Vec::new();
            f.take(MAX_CONFIG_BYTES as u64 + 1)
                .read_to_end(&mut buf)
                .ok()?;
            String::from_utf8(buf).ok()
        })
        .unwrap_or_default();
    let mut form = parse_config(&text);
    form.refresh_kind();
    form
}

/// Saves the remembered options; errors are returned for the log, never fatal.
pub fn save_config(path: &Path, form: &Form) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, config_text(form))
}

// ---------------------------------------------------------------------------
// Launching things (no shell: the path is always its own argument)
// ---------------------------------------------------------------------------

/// Program and arguments that open `dir` in the OS file manager.
pub fn file_manager_command(os: HostOs, dir: &Path) -> (&'static str, Vec<OsString>) {
    let program = match os {
        HostOs::Windows => "explorer",
        HostOs::Mac => "open",
        HostOs::Other => "xdg-open",
    };
    (program, vec![dir.as_os_str().to_os_string()])
}

/// Opens `dir` in the file manager.
pub fn open_folder(dir: &Path) -> std::io::Result<()> {
    let (prog, args) = file_manager_command(HostOs::current(), dir);
    std::process::Command::new(prog)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
}

/// Starts the package's executable with no arguments, inside its folder.
/// How the window starts a package: this executable with `play <dir>`, so
/// no copied launcher has to run (inside a Flatpak only the app's own
/// binary has its runtime).
pub fn play_command(exe: &Path, dir: &Path) -> (PathBuf, Vec<OsString>) {
    (
        exe.to_path_buf(),
        vec!["play".into(), dir.as_os_str().to_os_string()],
    )
}

/// Starts the package in `dir` as its own process.
pub fn play_package(dir: &Path) -> std::io::Result<()> {
    let (exe, args) = play_command(&std::env::current_exe()?, dir);
    std::process::Command::new(exe)
        .args(args)
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
}

// ---------------------------------------------------------------------------
// Game library: the packages built in this window, played from it
// ---------------------------------------------------------------------------

/// The library file, next to the remembered options.
pub const LIBRARY_FILE: &str = "library.txt";
/// Most library entries kept (newest first).
pub const MAX_LIBRARY: usize = 200;

pub fn library_path(config: &Path) -> PathBuf {
    config.with_file_name(LIBRARY_FILE)
}

/// One absolute package folder per line; anything else is skipped.
pub fn parse_library(text: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    for line in text.lines().take(MAX_LIBRARY * 2) {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || !ok_path_text(line) {
            continue;
        }
        let p = PathBuf::from(line);
        if p.is_absolute() && !v.contains(&p) && v.len() < MAX_LIBRARY {
            v.push(p);
        }
    }
    v
}

pub fn library_text(lib: &[PathBuf]) -> String {
    let mut t = String::from("# PC-PORT: games built in the port builder. Safe to delete.\n");
    for p in lib {
        if let Some(s) = p.to_str().filter(|s| ok_path_text(s)) {
            t.push_str(s);
            t.push('\n');
        }
    }
    t
}

pub fn load_library(path: &Path) -> Vec<PathBuf> {
    let text = std::fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.is_file() && m.len() <= (MAX_LIBRARY * (MAX_CONFIG_PATH + 1)) as u64)
        .and_then(|_| std::fs::read_to_string(path).ok())
        .unwrap_or_default();
    parse_library(&text)
}

pub fn save_library(path: &Path, lib: &[PathBuf]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, library_text(lib))
}

/// Puts `dir` first (moved there when already listed).
pub fn library_add(lib: &mut Vec<PathBuf>, dir: PathBuf) {
    lib.retain(|p| *p != dir);
    lib.insert(0, dir);
    lib.truncate(MAX_LIBRARY);
}

/// Folder for new packages when the output folder is left empty:
/// `PC-PORT Games` in the home folder.
pub fn games_dir(os: HostOs, env: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let key = if os == HostOs::Windows {
        "USERPROFILE"
    } else {
        "HOME"
    };
    env(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.as_os_str().len() > 1)
        .map(|h| h.join("PC-PORT Games"))
}

impl Form {
    /// The form to build: an empty output folder becomes
    /// `<games_dir>/<package name>`.
    pub fn with_default_out(&self, games_dir: Option<&Path>) -> Form {
        let mut f = self.clone();
        if f.out.trim().is_empty() && !f.game.trim().is_empty() {
            if let Some(g) = games_dir {
                f.out = g.join(f.effective_name()).display().to_string();
            }
        }
        f
    }
}

// ---------------------------------------------------------------------------
// Option labels and help texts
// ---------------------------------------------------------------------------

pub fn renderer_label(r: Renderer) -> &'static str {
    match r {
        Renderer::Software => "Software (exact, works everywhere)",
        Renderer::Vulkan => "Vulkan (faster, needs a Vulkan GPU)",
    }
}

pub fn upscale_label(u: Upscale) -> &'static str {
    match u {
        Upscale::Nearest => "Nearest (sharp pixels)",
        Upscale::Linear => "Linear (smooth)",
        Upscale::Fsr => "FSR (smooth and sharpened)",
    }
}

pub fn aspect_label(a: Aspect) -> &'static str {
    match a {
        Aspect::Tv4x3 => "4:3 (original TV)",
        Aspect::Wide16x9 => "16:9 (wide)",
        Aspect::Stretch => "Stretch to the window",
        Aspect::Square => "Square pixels",
    }
}

pub fn filter_label(f: TextureFilter) -> &'static str {
    match f {
        TextureFilter::Original => "As the game asked",
        TextureFilter::Bilinear => "Always smooth (bilinear)",
    }
}

pub fn cd_timing_label(t: CdTiming) -> &'static str {
    match t {
        CdTiming::Real => "Real (like the disc drive)",
        CdTiming::Instant => "Instant (no loading waits)",
    }
}

pub fn sharpness_label(s: Sharpness) -> String {
    format!("{} stops", s.as_str())
}

pub const HELP_GAME: &str =
    "Your own game: a decrypted ELF file, or a disc image you dumped yourself.";
pub const HELP_ASSETS: &str = "Folder with the game's other files, copied next to the ELF.";
pub const HELP_ASSETS_DISC: &str = "Not used: a disc image already holds the game's files.";
pub const HELP_OUT: &str = "The package is created in this folder (new, empty, or an earlier \
     package). Empty = \"PC-PORT Games\" in your home folder.";
pub const HELP_NAME: &str =
    "Name of the program file inside the package. Empty = the game file name.";
pub const HELP_RENDERER: &str =
    "How the picture is drawn. Software is the most exact; Vulkan is faster on a capable GPU.";
pub const HELP_NATIVE: &str =
    "Translate the game's code to native code now, so it runs faster. The build can take a while.";
pub const HELP_NATIVE_DISC: &str =
    "Not available for disc images yet: the package runs in the interpreter.";
pub const HELP_SCALE: &str = "Internal resolution: 1 = original, 2 or 4 = sharper but slower.";
pub const HELP_UPSCALE: &str =
    "How the picture is enlarged when the window is bigger than the frame.";
pub const HELP_SHARPNESS: &str = "Sharpening for the FSR enlargement (0 = sharpest).";
pub const HELP_ASPECT: &str = "Shape of the picture in the window.";
pub const HELP_FILTER: &str = "Texture smoothing: keep what the game asked, or always smooth.";
pub const HELP_LIMITER: &str = "On = real-time speed. Off = as fast as the computer can go.";
pub const HELP_CD: &str = "Real = loading takes as long as the disc drive; Instant = no waiting.";
pub const HELP_ZIP: &str = "Also create a .zip next to the folder, to move or share it.";

/// The always-visible legal line.
pub const LEGAL_LINE: &str = "The package contains your own game for your personal use. PC-PORT ships no game data and does not remove copy protection.";

#[cfg(test)]
mod tests {
    #[test]
    fn library_round_trip_dedupes_and_skips_junk() {
        let a = PathBuf::from(if cfg!(windows) { "C:\\g\\a" } else { "/g/a" });
        let b = PathBuf::from(if cfg!(windows) { "C:\\g\\b" } else { "/g/b" });
        let mut lib = vec![a.clone()];
        library_add(&mut lib, b.clone());
        library_add(&mut lib, a.clone());
        assert_eq!(lib, vec![a.clone(), b.clone()]);
        let text = library_text(&lib) + "relative/x\n# c\n\n" + &library_text(&lib);
        assert_eq!(parse_library(&text), vec![a, b]);
        let d = tempfile::tempdir().unwrap();
        let path = library_path(&d.path().join("sub").join(CONFIG_FILE));
        save_library(&path, &lib).unwrap();
        assert_eq!(load_library(&path), lib);
        assert!(load_library(&d.path().join("missing")).is_empty());
    }

    #[test]
    fn library_is_capped() {
        let mut lib = Vec::new();
        for i in 0..MAX_LIBRARY + 5 {
            library_add(&mut lib, PathBuf::from(format!("/g/{i}")));
        }
        assert_eq!(lib.len(), MAX_LIBRARY);
        assert_eq!(lib[0], PathBuf::from(format!("/g/{}", MAX_LIBRARY + 4)));
    }

    #[test]
    fn empty_output_folder_defaults_to_the_games_folder() {
        let home = std::env::temp_dir();
        let env =
            |k: &str| (k == "HOME" || k == "USERPROFILE").then(|| home.clone().into_os_string());
        let g = games_dir(HostOs::current(), &env).unwrap();
        assert_eq!(g, home.join("PC-PORT Games"));
        assert_eq!(games_dir(HostOs::Other, &|_| Some("rel".into())), None);
        let f = Form {
            game: "/x/My Game.elf".into(),
            ..Form::default()
        };
        let built = f.with_default_out(Some(&g));
        assert_eq!(PathBuf::from(&built.out), g.join(f.effective_name()));
        let typed = Form {
            out: "/o".into(),
            ..f.clone()
        };
        assert_eq!(typed.with_default_out(Some(&g)).out, "/o");
        assert_eq!(Form::default().with_default_out(Some(&g)).out, "");
    }

    #[test]
    fn play_runs_this_executable_with_the_folder() {
        let (exe, args) = play_command(Path::new("/app/bin/pc-port"), Path::new("/g/a b"));
        assert_eq!(exe, PathBuf::from("/app/bin/pc-port"));
        assert_eq!(args, vec![OsString::from("play"), OsString::from("/g/a b")]);
    }

    use super::*;

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn form_for(game: &Path, out: &Path) -> Form {
        let mut f = Form {
            game: game.display().to_string(),
            out: out.display().to_string(),
            ..Form::default()
        };
        f.refresh_kind();
        f
    }

    #[test]
    fn elf_default_form_builds_native() {
        let d = tmp();
        let g = write(d.path(), "game.elf", b"\x7fELFxxxx");
        let f = form_for(&g, &d.path().join("out"));
        assert_eq!(f.kind, Some(GameKind::Elf));
        let o = f.to_options().unwrap();
        assert!(o.native);
        assert_eq!(o.settings, Settings::default());
        assert_eq!(o.name, None);
        assert!(o.assets.is_none());
        assert!(!o.zip);
    }

    #[test]
    fn disc_default_form_is_interpreter_without_assets() {
        let d = tmp();
        let g = write(d.path(), "game.iso", b"CD001 not an elf");
        std::fs::create_dir(d.path().join("assets")).unwrap();
        let mut f = form_for(&g, &d.path().join("out"));
        f.assets = d.path().join("assets").display().to_string();
        assert_eq!(f.kind, Some(GameKind::Disc));
        let o = f.to_options().unwrap();
        assert!(!o.native);
        assert!(o.assets.is_none());
    }

    #[test]
    fn invalid_names_block_build() {
        let d = tmp();
        let g = write(d.path(), "game.elf", b"\x7fELFxxxx");
        let mut f = form_for(&g, &d.path().join("out"));
        assert!(f.can_build());
        for bad in ["a/b", "con", "..", "x:y", "game"] {
            f.name = bad.into();
            assert!(!f.can_build(), "{bad}");
            assert!(f.to_options().is_err());
            assert!(f.name_problem().is_some());
        }
        f.name = "My Game".into();
        assert!(f.can_build());
        assert_eq!(f.to_options().unwrap().name.as_deref(), Some("My Game"));
    }

    #[test]
    fn missing_inputs_are_reported() {
        let f = Form::default();
        assert_eq!(f.problems().len(), 2);
        let mut f = Form {
            game: "/nonexistent/x.elf".into(),
            out: "o".into(),
            ..Form::default()
        };
        f.refresh_kind();
        assert!(f.problems()[0].contains("does not exist"));
    }

    #[test]
    fn effective_name_defaults_to_stem() {
        let f = Form {
            game: "/x/My Game.elf".into(),
            ..Form::default()
        };
        assert_eq!(f.effective_name(), "My Game");
        let f = Form {
            game: "/x/My Game.elf".into(),
            name: " Other ".into(),
            ..Form::default()
        };
        assert_eq!(f.effective_name(), "Other");
    }

    #[test]
    fn progress_formatting() {
        let p = |t, d| Progress {
            step: "Copying".into(),
            done: d,
            total: t,
        };
        assert_eq!(progress_fraction(&p(0, 5)), None);
        assert_eq!(progress_fraction(&p(100, 25)), Some(0.25));
        assert_eq!(progress_fraction(&p(10, 99)), Some(1.0));
        assert_eq!(progress_text(&p(0, 0)), "Copying ...");
        assert_eq!(progress_text(&p(2048, 1024)), "Copying: 1.0 KiB of 2.0 KiB");
        assert_eq!(human_bytes(12), "12 B");
    }

    #[test]
    fn log_dedups_steps_and_is_bounded() {
        let mut l = Log::default();
        for d in 0..5 {
            l.push_progress(&Progress {
                step: "A".into(),
                done: d,
                total: 5,
            });
        }
        assert_eq!(l.lines, vec!["A"]);
        for i in 0..(MAX_LOG_LINES + 10) {
            l.push(format!("{i}"));
        }
        assert_eq!(l.lines.len(), MAX_LOG_LINES);
    }

    #[test]
    fn config_roundtrip() {
        let mut f = Form {
            game: "/g/a.elf".into(),
            assets: "/g/assets".into(),
            out: "/o".into(),
            native: false,
            zip: true,
            ..Form::default()
        };
        f.settings.scale = 2;
        f.settings.renderer = Renderer::Vulkan;
        f.settings.upscale = Upscale::Fsr;
        f.settings.frame_limiter = false;
        f.settings.cd_timing = CdTiming::Instant;
        let back = parse_config(&config_text(&f));
        assert_eq!(back, f);
    }

    #[test]
    fn config_is_untrusted() {
        let text = "game = /a.elf\nscale = 99\nrenderer = banana\nzip = maybe\nno equals\n\
                    out = /o\u{1b}[31m\nsharpness = 2\nunknown = 1\nnative = on\n";
        let f = parse_config(text);
        assert_eq!(f.game, "/a.elf");
        assert_eq!(f.settings.scale, 1);
        assert_eq!(f.settings.renderer, Renderer::Software);
        assert!(!f.zip);
        assert_eq!(f.out, "");
        assert_eq!(f.settings.sharpness, Sharpness(8));
        // Too large: ignored entirely.
        let big = format!("game = /a\n{}", "#".repeat(MAX_CONFIG_BYTES));
        assert_eq!(parse_config(&big), Form::default());
        // Lines past the cap are ignored.
        let many = format!("{}game = /late\n", "# c\n".repeat(MAX_CONFIG_LINES));
        assert_eq!(parse_config(&many).game, "");
    }

    #[test]
    fn config_save_and_load_files() {
        let d = tmp();
        let path = d.path().join("sub").join("gui.txt");
        let f = Form {
            out: "/o".into(),
            zip: true,
            ..Form::default()
        };
        save_config(&path, &f).unwrap();
        assert_eq!(load_config(&path).out, "/o");
        assert_eq!(load_config(&d.path().join("missing.txt")), Form::default());
    }

    #[test]
    fn config_paths_per_os() {
        let base = std::env::temp_dir();
        let (home, xdg, appdata) = (base.join("home"), base.join("xdg"), base.join("appdata"));
        let env = |k: &str| match k {
            "HOME" => Some(home.clone().into_os_string()),
            "XDG_CONFIG_HOME" => Some(xdg.clone().into_os_string()),
            "APPDATA" => Some(appdata.clone().into_os_string()),
            _ => None,
        };
        let tail = Path::new("pc-port").join("gui.txt");
        assert_eq!(config_file_path(HostOs::Other, &env), Some(xdg.join(&tail)));
        assert_eq!(
            config_file_path(HostOs::Windows, &env),
            Some(appdata.join(&tail))
        );
        assert_eq!(
            config_file_path(HostOs::Mac, &env),
            Some(home.join("Library").join("Application Support").join(&tail))
        );
        let only_home = |k: &str| (k == "HOME").then(|| home.clone().into_os_string());
        assert_eq!(
            config_file_path(HostOs::Other, &only_home),
            Some(home.join(".config").join(&tail))
        );
        let rel = |_: &str| Some(OsString::from("relative"));
        assert_eq!(config_file_path(HostOs::Other, &rel), None);
        assert_eq!(config_file_path(HostOs::Other, &|_| None), None);
    }

    #[test]
    fn file_manager_command_keeps_the_path_as_one_argument() {
        let p = Path::new("/tmp/a b; rm -rf x");
        for (os, prog) in [
            (HostOs::Windows, "explorer"),
            (HostOs::Mac, "open"),
            (HostOs::Other, "xdg-open"),
        ] {
            let (name, args) = file_manager_command(os, p);
            assert_eq!(name, prog);
            assert_eq!(args, vec![p.as_os_str().to_os_string()]);
        }
    }
}
