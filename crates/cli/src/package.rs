// SPDX-License-Identifier: GPL-3.0-or-later
//! Port builder (D98): `pc-port package` turns a game file (+ assets) into a
//! self-contained folder that starts the game with a double click.
//!
//! Layout of the output folder `<out>`:
//!
//! ```text
//! <out>/<name>[.exe]       copy of the running pc-port executable (launcher mode)
//! <out>/pc-port-package.txt  manifest (this module's `Manifest`)
//! <out>/pc-port-settings.txt chosen defaults (D79 file)
//! <out>/game/              the ELF / disc image + assets tree
//! <out>/saves/             save directory (created at the first write)
//! <out>/pcport-native/     native library (D84 cache layout), when built
//! <out>/<name>.desktop     Linux launcher entry (absolute paths)
//! <out>/<name>.app/        macOS bundle (relative, wraps the folder)
//! ```
//!
//! The manifest is parsed as untrusted input (a package may come from
//! anywhere): size and line caps, strict keys, relative paths only.

use crate::settings::{self, Settings};
use anyhow::{bail, ensure, Context, Result};
use pc_port_mcp::tools;
use serde::Serialize;
use std::io::Read as _;
use std::path::{Path, PathBuf};

/// Manifest file name (next to the executable).
pub const MANIFEST_FILE: &str = "pc-port-package.txt";
/// Manifest format version written and accepted.
pub const MANIFEST_VERSION: u32 = 1;
/// Largest manifest that is read.
pub const MAX_MANIFEST_BYTES: usize = 16 * 1024;
/// Most lines a manifest may have.
pub const MAX_MANIFEST_LINES: usize = 100;
/// Longest relative path accepted in a manifest.
pub const MAX_REL_PATH: usize = 512;
/// Default cap for the copied game files (64 GiB).
pub const DEFAULT_MAX_BYTES: u64 = 64 << 30;
/// Default cap for the number of copied files.
pub const DEFAULT_MAX_FILES: u64 = 200_000;
/// Deepest folder nesting that is copied.
const MAX_DEPTH: usize = 64;

/// Folder inside the package that holds the game.
pub const GAME_DIR: &str = "game";
/// Save folder inside the package.
pub const SAVES_DIR: &str = "saves";
/// Native library folder inside the package (D84 default name).
pub const NATIVE_DIR: &str = "pcport-native";

/// What kind of game file the package holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GameKind {
    Elf,
    /// A disc image booted directly (D91).
    Disc,
}

impl GameKind {
    fn as_str(self) -> &'static str {
        match self {
            GameKind::Elf => "elf",
            GameKind::Disc => "disc",
        }
    }
}

/// Everything `build_package` needs.
#[derive(Debug, Clone)]
pub struct PackageOptions {
    /// The ELF (or disc image) to package.
    pub game: PathBuf,
    /// Folder with the game's other files (copied next to the ELF); not
    /// for disc images.
    pub assets: Option<PathBuf>,
    /// Output folder: new, empty, or a previous package.
    pub out: PathBuf,
    /// Name of the executable and launchers; `None` = the game file's stem.
    pub name: Option<String>,
    /// Defaults written to `pc-port-settings.txt`. `native` is ignored here:
    /// the file records whether a native library was really built.
    pub settings: Settings,
    /// Try to build the native library (D84); failure falls back to the
    /// interpreter and is reported.
    pub native: bool,
    /// C compiler for the native build (default: `$PCPORT_CC`, clang, cc, gcc).
    pub cc: Option<String>,
    /// Also write `<out>.zip` next to the folder.
    pub zip: bool,
    /// Executable to copy as the launcher; `None` = `current_exe()`.
    pub executable: Option<PathBuf>,
    /// Cap for the total size of the copied game files.
    pub max_bytes: u64,
    /// Cap for the number of copied files.
    pub max_files: u64,
}

impl PackageOptions {
    /// Options with the defaults of `pc-port package` (native on).
    pub fn new(game: impl Into<PathBuf>, out: impl Into<PathBuf>) -> Self {
        PackageOptions {
            game: game.into(),
            assets: None,
            out: out.into(),
            name: None,
            settings: Settings::default(),
            native: true,
            cc: None,
            zip: false,
            executable: None,
            max_bytes: DEFAULT_MAX_BYTES,
            max_files: DEFAULT_MAX_FILES,
        }
    }
}

/// Progress of `build_package`. `step` is a human-readable line; `done` /
/// `total` count inside that step (bytes while copying or zipping), with
/// `total == 0` when the step has no measurable length (native build).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub step: String,
    pub done: u64,
    pub total: u64,
}

/// Result of `build_package` (printed by `package --json`). Paths are
/// absolute unless named "relative".
#[derive(Debug, Clone, Serialize)]
pub struct PackageReport {
    pub out_dir: String,
    pub name: String,
    pub kind: GameKind,
    /// Game file, relative to `out_dir`.
    pub game: String,
    pub executable: String,
    pub files_copied: u64,
    pub bytes_copied: u64,
    pub native_requested: bool,
    /// "native" when a library was built (or found in the cache),
    /// else "interpreter".
    pub mode: String,
    /// Built library, relative to `out_dir`.
    pub native_library: Option<String>,
    /// Why the package runs in the interpreter (when native was requested).
    pub native_note: Option<String>,
    pub settings_file: String,
    pub manifest: String,
    pub desktop_file: Option<String>,
    pub app_bundle: Option<String>,
    pub zip: Option<String>,
    /// Skipped symlinks and other things worth knowing.
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------------------
// Manifest
// ---------------------------------------------------------------------------

/// The parsed `pc-port-package.txt`. All paths are relative, `/`-separated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub kind: GameKind,
    pub game: String,
    pub settings: String,
    pub saves: String,
    /// Start with native code (the library is in `native_dir`).
    pub native: bool,
    pub native_dir: String,
    /// `false` while the package is being built or after a failed build.
    pub complete: bool,
}

const MANIFEST_KEYS: [&str; 9] = [
    "format",
    "name",
    "kind",
    "game",
    "settings",
    "saves",
    "native",
    "native_dir",
    "complete",
];

/// Checks a path taken from a manifest or built for one: relative,
/// `/`-separated, no `..`/`.` parts, no drive letters, no control or
/// Windows-reserved characters, no leading/trailing blanks.
pub fn check_rel_path(p: &str) -> Result<(), String> {
    if p.is_empty() {
        return Err("empty path".into());
    }
    if p.len() > MAX_REL_PATH {
        return Err(format!("path longer than {MAX_REL_PATH} bytes"));
    }
    if p.starts_with('/') || p.starts_with('\\') {
        return Err(format!("absolute path `{p}`"));
    }
    if p.chars()
        .any(|c| c.is_control() || matches!(c, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return Err(format!(
            "path `{}` has a forbidden character",
            p.escape_debug()
        ));
    }
    for part in p.split('/') {
        if part.is_empty() {
            return Err(format!("empty path component in `{p}`"));
        }
        if part == ".." || part == "." {
            return Err(format!("`{part}` in path `{p}`"));
        }
        if part != part.trim() || part.ends_with('.') {
            return Err(format!(
                "path component `{part}` has blanks or a trailing dot"
            ));
        }
    }
    Ok(())
}

/// Names that would collide with package contents or are reserved on Windows.
fn reserved_name(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    let base = l.split('.').next().unwrap_or("");
    if [
        GAME_DIR,
        SAVES_DIR,
        NATIVE_DIR,
        "pc-port-package",
        "pc-port-settings",
    ]
    .contains(&l.as_str())
    {
        return true;
    }
    matches!(base, "con" | "prn" | "aux" | "nul")
        || ((base.starts_with("com") || base.starts_with("lpt"))
            && base.len() == 4
            && base.as_bytes()[3].is_ascii_digit())
}

/// Checks a package name (executable and launcher file names).
pub fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err("name must be 1 to 64 characters".into());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-'))
    {
        return Err("name may only use letters, digits, space, `.`, `_` and `-`".into());
    }
    if name != name.trim() || name.starts_with('.') || name.ends_with('.') {
        return Err("name must not start or end with a blank or a dot, or start with a dot".into());
    }
    if reserved_name(name) {
        return Err(format!("`{name}` is a reserved name"));
    }
    Ok(())
}

/// A valid default name made from a file stem.
pub fn default_name(stem: &str) -> String {
    let s: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    let s = s.trim().trim_matches('.').to_string();
    if check_name(&s).is_ok() {
        s
    } else {
        "game".to_string() + "-port"
    }
}

impl Manifest {
    /// Parses a manifest. Strict: unknown keys, repeated keys, missing keys,
    /// bad values, hostile paths and oversized input are errors.
    pub fn parse(text: &str) -> Result<Manifest, String> {
        if text.len() > MAX_MANIFEST_BYTES {
            return Err(format!(
                "manifest too large (more than {} KiB)",
                MAX_MANIFEST_BYTES / 1024
            ));
        }
        if text.lines().count() > MAX_MANIFEST_LINES {
            return Err(format!("too many lines (more than {MAX_MANIFEST_LINES})"));
        }
        let mut seen: Vec<&str> = Vec::new();
        let mut vals: Vec<(&str, &str)> = Vec::new();
        for (i, raw) in text.lines().enumerate() {
            let n = i + 1;
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err(format!("line {n}: expected `key = value`"));
            };
            let (key, value) = (key.trim(), value.trim());
            if !MANIFEST_KEYS.contains(&key) {
                return Err(format!("line {n}: unknown key `{key}`"));
            }
            if seen.contains(&key) {
                return Err(format!("line {n}: duplicate key `{key}`"));
            }
            seen.push(key);
            vals.push((key, value));
        }
        let get = |k: &str| -> Result<&str, String> {
            vals.iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| *v)
                .ok_or_else(|| format!("missing key `{k}`"))
        };
        let version: u32 = get("format")?
            .parse()
            .map_err(|_| "bad value for `format`".to_string())?;
        if version != MANIFEST_VERSION {
            return Err(format!(
                "package format {version} is not supported (this pc-port reads format {MANIFEST_VERSION})"
            ));
        }
        let flag = |k: &str, yes: &str, no: &str| -> Result<bool, String> {
            let v = get(k)?;
            if v == yes {
                Ok(true)
            } else if v == no {
                Ok(false)
            } else {
                Err(format!("bad value `{v}` for `{k}` (allowed: {yes}, {no})"))
            }
        };
        let path = |k: &str| -> Result<String, String> {
            let v = get(k)?;
            check_rel_path(v).map_err(|e| format!("`{k}`: {e}"))?;
            Ok(v.to_string())
        };
        let name = get("name")?;
        check_name(name).map_err(|e| format!("`name`: {e}"))?;
        let kind = match get("kind")? {
            "elf" => GameKind::Elf,
            "disc" => GameKind::Disc,
            v => return Err(format!("bad value `{v}` for `kind` (allowed: elf, disc)")),
        };
        Ok(Manifest {
            name: name.to_string(),
            kind,
            game: path("game")?,
            settings: path("settings")?,
            saves: path("saves")?,
            native: flag("native", "on", "off")?,
            native_dir: path("native_dir")?,
            complete: flag("complete", "yes", "no")?,
        })
    }

    /// The manifest text; `parse` reads it back to the same value.
    pub fn to_text(&self) -> String {
        format!(
            "# PC-PORT package manifest (D98). Paths are relative to this folder.\n\
             format = {MANIFEST_VERSION}\n\
             name = {}\n\
             kind = {}\n\
             game = {}\n\
             settings = {}\n\
             saves = {}\n\
             native = {}\n\
             native_dir = {}\n\
             complete = {}\n",
            self.name,
            self.kind.as_str(),
            self.game,
            self.settings,
            self.saves,
            if self.native { "on" } else { "off" },
            self.native_dir,
            if self.complete { "yes" } else { "no" },
        )
    }
}

/// Joins a validated relative manifest path onto `root`.
fn join_rel(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(root.to_path_buf(), |p, c| p.join(c))
}

/// A package found next to the executable, ready to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub root: PathBuf,
    pub manifest: Manifest,
    pub game: PathBuf,
    pub settings: PathBuf,
    pub saves: PathBuf,
    pub native_dir: PathBuf,
}

/// Reads a regular file of at most `max` bytes (no symlinks followed for the
/// final component).
fn read_small(path: &Path, max: usize) -> Result<String> {
    let md = std::fs::symlink_metadata(path)?;
    ensure!(md.is_file(), "not a regular file");
    let f = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    f.take(max as u64 + 1).read_to_end(&mut buf)?;
    ensure!(
        buf.len() <= max,
        "manifest too large (more than {} KiB)",
        max / 1024
    );
    String::from_utf8(buf).context("not valid UTF-8")
}

/// Launcher detection (D98): `Ok(None)` when `exe_dir` has no manifest (the
/// normal command line applies), `Ok(Some)` for a complete valid package,
/// `Err` for a manifest that is broken or whose game is missing.
pub fn find_launch(exe_dir: &Path) -> Result<Option<Launch>> {
    let mf = exe_dir.join(MANIFEST_FILE);
    if std::fs::symlink_metadata(&mf).is_err() {
        return Ok(None);
    }
    let text = read_small(&mf, MAX_MANIFEST_BYTES).with_context(|| format!("{}", mf.display()))?;
    let manifest = Manifest::parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", mf.display()))?;
    ensure!(
        manifest.complete,
        "{}: the package was not finished (the build failed); build it again",
        mf.display()
    );
    let game = join_rel(exe_dir, &manifest.game);
    ensure!(
        game.is_file(),
        "the game file {} is missing",
        game.display()
    );
    Ok(Some(Launch {
        settings: join_rel(exe_dir, &manifest.settings),
        saves: join_rel(exe_dir, &manifest.saves),
        native_dir: join_rel(exe_dir, &manifest.native_dir),
        game,
        root: exe_dir.to_path_buf(),
        manifest,
    }))
}

/// [`find_launch`] for the folder of the running executable.
pub fn find_launch_for_current_exe() -> Result<Option<Launch>> {
    let exe = std::env::current_exe().context("locating the running executable")?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    match exe.parent() {
        Some(dir) => find_launch(dir),
        None => Ok(None),
    }
}

// ---------------------------------------------------------------------------
// Building
// ---------------------------------------------------------------------------

struct Reporter<'a> {
    cb: &'a mut dyn FnMut(Progress),
}

impl Reporter<'_> {
    fn step(&mut self, step: impl Into<String>, done: u64, total: u64) {
        (self.cb)(Progress {
            step: step.into(),
            done,
            total,
        });
    }
}

struct FileEntry {
    src: PathBuf,
    rel: String,
    size: u64,
}

/// The files of a folder tree. Symlinks and special files are skipped
/// (noted), never followed. Caps are checked while scanning.
struct Tree {
    dirs: Vec<String>,
    files: Vec<FileEntry>,
    bytes: u64,
}

fn scan_tree(
    root: &Path,
    skip_top: &[&str],
    max_bytes: u64,
    max_files: u64,
    notes: &mut Vec<String>,
) -> Result<Tree> {
    let mut tree = Tree {
        dirs: Vec::new(),
        files: Vec::new(),
        bytes: 0,
    };
    let mut stack: Vec<(PathBuf, String, usize)> = vec![(root.to_path_buf(), String::new(), 0)];
    while let Some((dir, rel, depth)) = stack.pop() {
        ensure!(
            depth <= MAX_DEPTH,
            "{} is nested deeper than {MAX_DEPTH} folders",
            dir.display()
        );
        let rd = std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))?;
        let mut entries: Vec<_> = rd
            .collect::<std::io::Result<_>>()
            .with_context(|| format!("reading {}", dir.display()))?;
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let fname = e.file_name().to_string_lossy().into_owned();
            let child_rel = if rel.is_empty() {
                fname.clone()
            } else {
                format!("{rel}/{fname}")
            };
            if depth == 0 && skip_top.contains(&fname.as_str()) {
                notes.push(format!("skipped `{child_rel}` (PC-PORT's own folder)"));
                continue;
            }
            let md = std::fs::symlink_metadata(e.path())
                .with_context(|| format!("reading {}", e.path().display()))?;
            if md.file_type().is_symlink() {
                notes.push(format!("skipped symlink `{child_rel}`"));
            } else if md.is_dir() {
                tree.dirs.push(child_rel.clone());
                stack.push((e.path(), child_rel, depth + 1));
            } else if md.is_file() {
                check_rel_path(&child_rel)
                    .map_err(|m| anyhow::anyhow!("cannot package `{child_rel}`: {m}; rename it"))?;
                tree.bytes = tree.bytes.saturating_add(md.len());
                ensure!(
                    tree.bytes <= max_bytes,
                    "the game files are larger than {} GiB (limit)",
                    max_bytes >> 30
                );
                ensure!(
                    (tree.files.len() as u64) < max_files,
                    "the game folder has more than {max_files} files (limit)"
                );
                tree.files.push(FileEntry {
                    src: e.path(),
                    rel: child_rel,
                    size: md.len(),
                });
            } else {
                notes.push(format!("skipped special file `{child_rel}`"));
            }
        }
    }
    Ok(tree)
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Copies one file; a destination that is the same file is left alone.
fn copy_file(src: &Path, dst: &Path) -> Result<()> {
    if same_file(src, dst) {
        return Ok(());
    }
    // Never write through a symlink that was left in a previous package.
    if let Ok(md) = std::fs::symlink_metadata(dst) {
        ensure!(
            !md.file_type().is_symlink() && !md.is_dir(),
            "{} exists and is not a regular file",
            dst.display()
        );
    }
    if let Some(d) = dst.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    std::fs::copy(src, dst)
        .with_context(|| format!("copying {} to {}", src.display(), dst.display()))?;
    Ok(())
}

fn write_file(path: &Path, text: &str) -> Result<()> {
    if let Ok(md) = std::fs::symlink_metadata(path) {
        ensure!(
            md.is_file(),
            "{} exists and is not a regular file",
            path.display()
        );
    }
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .with_context(|| format!("setting permissions of {}", path.display()))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<()> {
    Ok(())
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Minimal macOS bundle `<out>/<name>.app` that starts the executable in the
/// folder around it.
fn write_app_bundle(out: &Path, name: &str) -> Result<PathBuf> {
    let app = out.join(format!("{name}.app"));
    let macos = app.join("Contents").join("MacOS");
    std::fs::create_dir_all(&macos).with_context(|| format!("creating {}", macos.display()))?;
    let id: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase();
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>CFBundleName</key><string>{n}</string>\n\
         \t<key>CFBundleDisplayName</key><string>{n}</string>\n\
         \t<key>CFBundleIdentifier</key><string>org.pcport.package.{id}</string>\n\
         \t<key>CFBundleExecutable</key><string>launcher</string>\n\
         \t<key>CFBundlePackageType</key><string>APPL</string>\n\
         \t<key>CFBundleVersion</key><string>1</string>\n\
         \t<key>CFBundleShortVersionString</key><string>1.0</string>\n\
         \t<key>NSHighResolutionCapable</key><true/>\n\
         </dict>\n\
         </plist>\n",
        n = xml_escape(name),
    );
    write_file(&app.join("Contents").join("Info.plist"), &plist)?;
    // Contents/MacOS -> Contents -> <name>.app -> the package folder.
    let script = format!(
        "#!/bin/sh\n\
         # Starts the PC-PORT package in the folder that holds this bundle.\n\
         cd \"$(dirname \"$0\")/../../..\" || exit 1\n\
         exec \"./{name}\"\n"
    );
    let launcher = macos.join("launcher");
    write_file(&launcher, &script)?;
    make_executable(&launcher)?;
    Ok(app)
}

/// Linux `<name>.desktop` with absolute paths; `None` when the folder's path
/// cannot be written safely into the file.
fn write_desktop_file(out: &Path, name: &str, exe_name: &str) -> Result<Option<PathBuf>> {
    let abs = std::fs::canonicalize(out).with_context(|| format!("resolving {}", out.display()))?;
    let Some(dir) = abs.to_str() else {
        return Ok(None);
    };
    if dir
        .chars()
        .any(|c| c.is_control() || matches!(c, '"' | '$' | '`' | '\\' | '%'))
    {
        return Ok(None);
    }
    let text = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={name}\n\
         Comment=Game built with PC-PORT\n\
         Exec=\"{dir}/{exe_name}\"\n\
         Path={dir}\n\
         Terminal=false\n\
         Categories=Game;\n"
    );
    let p = out.join(format!("{name}.desktop"));
    write_file(&p, &text)?;
    make_executable(&p)?;
    Ok(Some(p))
}

/// Finds the shared library built into `dir` (not in subfolders).
fn find_native_library(dir: &Path) -> Option<PathBuf> {
    // Platform spelling of `pcport-<hash>-abiN` (prefix `lib`, suffix `.so`, ...).
    let probe = pc_port_difftest::cc::shared_library_file_name("pcport-");
    let (pre, suf) = probe.split_once("pcport-")?;
    let (head, tail) = (format!("{pre}pcport-"), suf.to_string());
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if !(n.starts_with(&head) && n.ends_with(&tail)) {
            continue;
        }
        let Ok(md) = e.metadata() else { continue };
        if !md.is_file() {
            continue;
        }
        let t = md.modified().unwrap_or(std::time::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(bt, _)| t > *bt) {
            best = Some((t, e.path()));
        }
    }
    best.map(|(_, p)| p)
}

/// Builds the native library for the packaged ELF into `native_dir`.
/// Returns the library path, or the reason it could not be built.
fn build_native(
    elf: &Path,
    native_dir: &Path,
    cc: Option<&str>,
    rep: &mut Reporter,
) -> std::result::Result<PathBuf, String> {
    use pc_port_runtime_ps2::{nativelib, Machine};
    let bytes = std::fs::read(elf).map_err(|e| format!("cannot read {}: {e}", elf.display()))?;
    let (_, img) = tools::load(&bytes).map_err(|e| e.to_string())?;
    let m = Machine::new(img).map_err(|e| e.to_string())?;
    let known = std::collections::BTreeSet::new();
    let mut lines = 0u64;
    let code = nativelib::load_or_build_with(
        m.image(),
        elf,
        Some(native_dir),
        cc,
        false,
        &known,
        &mut |s| {
            lines += 1;
            rep.step(
                format!("native: {}", s.trim_start_matches("native: ")),
                lines,
                0,
            );
        },
    )?;
    drop(code);
    // The incremental object cache is only useful for rebuilds on this machine.
    let _ = std::fs::remove_dir_all(native_dir.join("obj"));
    find_native_library(native_dir)
        .ok_or_else(|| "the build finished but no library was found".to_string())
}

/// Checks that `out` may be used: missing, empty, or a previous package.
fn prepare_out(out: &Path) -> Result<()> {
    match std::fs::symlink_metadata(out) {
        Ok(md) => {
            ensure!(md.is_dir(), "{} exists and is not a folder", out.display());
            let mut rd =
                std::fs::read_dir(out).with_context(|| format!("reading {}", out.display()))?;
            if rd.next().is_some() {
                let mf = out.join(MANIFEST_FILE);
                ensure!(
                    std::fs::symlink_metadata(&mf).is_ok_and(|m| m.is_file()),
                    "{} is not empty and is not a previous PC-PORT package (no {MANIFEST_FILE}); \
                     choose a new or empty folder",
                    out.display()
                );
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
        }
        Err(e) => bail!("{}: {e}", out.display()),
    }
    Ok(())
}

/// Builds a package. See the module docs for the layout; the steps are
/// validate, copy, native build, executable, settings, launchers, manifest,
/// optional zip. A failed native build is not an error (the package runs in
/// the interpreter; see `PackageReport::native_note`).
pub fn build_package(
    opts: &PackageOptions,
    progress: &mut dyn FnMut(Progress),
) -> Result<PackageReport> {
    let mut rep = Reporter { cb: progress };
    let mut notes: Vec<String> = Vec::new();

    // 1. Validate the input with the same loaders as `run`.
    rep.step("Checking the game file", 0, 0);
    let game_src = std::fs::canonicalize(&opts.game)
        .with_context(|| format!("game file {}", opts.game.display()))?;
    let game_file_name = game_src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .context("the game path has no file name")?;
    let (kind, native_possible) = if let Some(image) = crate::disc::open_if_disc(&game_src) {
        let boot = crate::disc::boot_elf(&image)?;
        let (_, img) = tools::load(&boot)?;
        pc_port_runtime_ps2::Machine::new(img)?;
        ensure!(
            opts.assets.is_none(),
            "--assets is for ELF games; a disc image already holds its files"
        );
        // Native code is built from the boot ELF (D116).
        (GameKind::Disc, true)
    } else {
        let bytes = tools::Workspace::unconfined().read(&game_src.to_string_lossy())?;
        let (_, img) = tools::load(&bytes)?;
        pc_port_runtime_ps2::Machine::new(img)?;
        (GameKind::Elf, true)
    };
    let stem = Path::new(&game_file_name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = match &opts.name {
        Some(n) => {
            check_name(n).map_err(|e| anyhow::anyhow!("--name: {e}"))?;
            n.clone()
        }
        None => default_name(&stem),
    };
    let assets_src = match &opts.assets {
        Some(a) => {
            let c = std::fs::canonicalize(a).with_context(|| format!("assets {}", a.display()))?;
            ensure!(c.is_dir(), "--assets {} is not a folder", a.display());
            Some(c)
        }
        None => None,
    };
    let mut native_note: Option<String> = None;

    // 2. Output folder: new, empty, or a previous package.
    prepare_out(&opts.out)?;
    let out = std::fs::canonicalize(&opts.out)
        .with_context(|| format!("resolving {}", opts.out.display()))?;
    if let Some(a) = &assets_src {
        ensure!(
            !out.starts_with(a) && !a.starts_with(&out),
            "the output folder and the assets folder must not contain each other"
        );
    }
    let exe_src = match &opts.executable {
        Some(p) => p.clone(),
        None => std::env::current_exe().context("locating the running pc-port executable")?,
    };
    let exe_name = format!("{name}{}", std::env::consts::EXE_SUFFIX);

    // Where the game goes: inside game/, keeping its place in the assets tree.
    let game_rel = match &assets_src {
        Some(a) => match game_src.strip_prefix(a) {
            Ok(r) => r
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/"),
            Err(_) => game_file_name.clone(),
        },
        None => game_file_name.clone(),
    };
    check_rel_path(&game_rel)
        .map_err(|e| anyhow::anyhow!("the game file name cannot be packaged: {e}"))?;
    let game_manifest_path = format!("{GAME_DIR}/{game_rel}");

    // A first manifest marks the folder as ours while the build is running.
    let mut manifest = Manifest {
        name: name.clone(),
        kind,
        game: game_manifest_path.clone(),
        settings: settings::SETTINGS_FILE.to_string(),
        saves: SAVES_DIR.to_string(),
        native: false,
        native_dir: NATIVE_DIR.to_string(),
        complete: false,
    };
    let manifest_path = out.join(MANIFEST_FILE);
    write_file(&manifest_path, &manifest.to_text())?;

    // 3. Copy the game files.
    let game_dir = out.join(GAME_DIR);
    let (mut files_copied, mut bytes_copied) = (0u64, 0u64);
    let mut plan: Vec<FileEntry> = Vec::new();
    let mut dirs: Vec<String> = Vec::new();
    if let Some(a) = &assets_src {
        let t = scan_tree(
            a,
            &[NATIVE_DIR, "pcport-saves"],
            opts.max_bytes,
            opts.max_files,
            &mut notes,
        )?;
        dirs = t.dirs;
        plan = t.files;
    }
    let game_in_plan = plan.iter().any(|f| f.rel == game_rel);
    if !game_in_plan {
        let size = std::fs::metadata(&game_src)?.len();
        plan.push(FileEntry {
            src: game_src.clone(),
            rel: game_rel.clone(),
            size,
        });
    }
    let total: u64 = plan.iter().map(|f| f.size).sum();
    ensure!(
        total <= opts.max_bytes,
        "the game files are larger than {} GiB (limit)",
        opts.max_bytes >> 30
    );
    ensure!(
        plan.len() as u64 <= opts.max_files,
        "more than {} files (limit)",
        opts.max_files
    );
    std::fs::create_dir_all(&game_dir)
        .with_context(|| format!("creating {}", game_dir.display()))?;
    for d in &dirs {
        std::fs::create_dir_all(join_rel(&game_dir, d)).with_context(|| format!("creating {d}"))?;
    }
    rep.step("Copying the game files", 0, total);
    for f in &plan {
        copy_file(&f.src, &join_rel(&game_dir, &f.rel))?;
        files_copied += 1;
        bytes_copied += f.size;
        rep.step("Copying the game files", bytes_copied, total);
    }
    let game_dst = join_rel(&game_dir, &game_rel);

    // 4. Native library.
    let native_dir = out.join(NATIVE_DIR);
    let mut native_library: Option<PathBuf> = None;
    if opts.native && native_possible {
        rep.step("Building the native library (this can take a while)", 0, 0);
        // A disc: build from the boot ELF copy the launcher's run also uses.
        let native_src = match kind {
            GameKind::Disc => crate::disc::open_if_disc(&game_dst)
                .context("the packaged disc image does not open")
                .and_then(|image| crate::disc::boot_elf(&image))
                .and_then(|boot| {
                    crate::write_boot_elf_copy(Some(&game_dst), Some(&native_dir), &boot)
                })
                .map_err(|e| format!("{e:#}")),
            GameKind::Elf => Ok(game_dst.clone()),
        };
        match native_src
            .and_then(|src| build_native(&src, &native_dir, opts.cc.as_deref(), &mut rep))
        {
            Ok(p) => native_library = Some(p),
            Err(e) => {
                native_note = Some(format!(
                    "native build failed, the package uses the interpreter: {e}"
                ))
            }
        }
    }
    manifest.native = native_library.is_some();

    // 5. Executable.
    rep.step("Copying the pc-port executable", 0, 0);
    let exe_dst = out.join(&exe_name);
    copy_file(&exe_src, &exe_dst)?;
    make_executable(&exe_dst)?;

    // 6. Settings: the chosen defaults; `native` records what was built.
    rep.step("Writing the settings", 0, 0);
    let mut s = opts.settings;
    s.native = manifest.native;
    let settings_path = out.join(settings::SETTINGS_FILE);
    write_file(&settings_path, &s.to_file_text())?;

    // 7. Launchers.
    rep.step("Writing the launchers", 0, 0);
    // A Linux entry; Windows paths (`\\?\C:\...`) cannot be written into it.
    let desktop = if cfg!(windows) {
        None
    } else {
        write_desktop_file(&out, &name, &exe_name)?
    };
    if desktop.is_none() && !cfg!(windows) {
        notes.push(
            "no .desktop file: the folder path has characters that cannot be written into it"
                .into(),
        );
    }
    let app = write_app_bundle(&out, &name)?;

    // 8. The manifest, complete now.
    manifest.complete = true;
    write_file(&manifest_path, &manifest.to_text())?;

    // 9. Optional zip next to the folder.
    let zip_path = if opts.zip {
        Some(write_zip(&out, &mut rep)?)
    } else {
        None
    };
    rep.step("Done", 1, 1);

    let rel = |p: &Path| -> String {
        p.strip_prefix(&out)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| p.display().to_string())
    };
    Ok(PackageReport {
        out_dir: out.display().to_string(),
        name,
        kind,
        game: game_manifest_path,
        executable: exe_dst.display().to_string(),
        files_copied,
        bytes_copied,
        native_requested: opts.native,
        mode: if manifest.native {
            "native"
        } else {
            "interpreter"
        }
        .to_string(),
        native_library: native_library.as_deref().map(rel),
        native_note,
        settings_file: settings_path.display().to_string(),
        manifest: manifest_path.display().to_string(),
        desktop_file: desktop.map(|p| p.display().to_string()),
        app_bundle: Some(app.display().to_string()),
        zip: zip_path.map(|p| p.display().to_string()),
        notes,
    })
}

/// Writes `<out>.zip` (folder name as the top-level folder inside). The
/// `.desktop` file is left out: it holds absolute paths of this machine.
fn write_zip(out: &Path, rep: &mut Reporter) -> Result<PathBuf> {
    use zip::write::SimpleFileOptions;
    let folder = out
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .context("the output folder has no name")?;
    let mut zip_path = out.as_os_str().to_owned();
    zip_path.push(".zip");
    let zip_path = PathBuf::from(zip_path);
    if let Ok(md) = std::fs::symlink_metadata(&zip_path) {
        let mut magic = [0u8; 2];
        let is_zip = md.is_file()
            && std::fs::File::open(&zip_path)
                .and_then(|mut f| f.read_exact(&mut magic))
                .is_ok()
            && &magic == b"PK";
        ensure!(
            is_zip,
            "{} exists and is not a zip file; not overwriting it",
            zip_path.display()
        );
    }
    let mut notes = Vec::new();
    // Everything in the folder, none of the symlinks.
    let tree = scan_tree(out, &[], u64::MAX, u64::MAX, &mut notes)?;
    let files: Vec<&FileEntry> = tree
        .files
        .iter()
        .filter(|f| !f.rel.ends_with(".desktop") || f.rel.contains('/'))
        .collect();
    let total: u64 = files.iter().map(|f| f.size).sum();
    rep.step("Writing the zip file", 0, total);
    let file = std::fs::File::create(&zip_path)
        .with_context(|| format!("creating {}", zip_path.display()))?;
    let mut zw = zip::ZipWriter::new(std::io::BufWriter::new(file));
    let mut done = 0u64;
    for f in files {
        let mut o = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .large_file(f.size >= 0xFFFF_FFFF);
        if is_exec_entry(&f.rel) {
            o = o.unix_permissions(0o755);
        } else {
            o = o.unix_permissions(0o644);
        }
        zw.start_file(format!("{folder}/{}", f.rel), o)
            .with_context(|| format!("adding {}", f.rel))?;
        let mut src =
            std::fs::File::open(&f.src).with_context(|| format!("reading {}", f.src.display()))?;
        std::io::copy(&mut src, &mut zw).with_context(|| format!("adding {}", f.rel))?;
        done += f.size;
        rep.step("Writing the zip file", done, total);
    }
    zw.finish().context("finishing the zip file")?;
    Ok(zip_path)
}

/// Entries that must stay executable inside the zip: the launcher
/// executable (top level, no extension or `.exe`) and the .app script.
fn is_exec_entry(rel: &str) -> bool {
    if rel.ends_with(".app/Contents/MacOS/launcher") {
        return true;
    }
    !rel.contains('/')
        && !rel.ends_with(".txt")
        && !rel.ends_with(".desktop")
        && !rel.ends_with(".zip")
}

#[cfg(test)]
mod tests {
    use super::*;
    use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_X};

    fn elf_bytes() -> Vec<u8> {
        let words: [u32; 4] = [0x1000_ffff, 0, 0, 0]; // b . ; nop
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        build_elf32(0x0010_0000, &[(0x0010_0000, &code, PF_R | PF_X)], &[])
    }

    /// A tiny stand-in for the pc-port executable (the test binary is large).
    fn fake_exe(dir: &Path) -> PathBuf {
        let p = dir.join("fake-pc-port");
        std::fs::write(&p, b"#!/bin/sh\nexit 0\n").unwrap();
        p
    }

    struct Fixture {
        _tmp: tempfile::TempDir,
        game: PathBuf,
        out: PathBuf,
        exe: PathBuf,
        root: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let game = src.join("my game.elf");
        std::fs::write(&game, elf_bytes()).unwrap();
        let exe = fake_exe(&root);
        Fixture {
            game,
            out: root.join("out"),
            exe,
            root,
            _tmp: tmp,
        }
    }

    fn opts(f: &Fixture) -> PackageOptions {
        let mut o = PackageOptions::new(&f.game, &f.out);
        o.native = false;
        o.executable = Some(f.exe.clone());
        o
    }

    fn build(o: &PackageOptions) -> Result<(PackageReport, Vec<Progress>)> {
        let mut seen = Vec::new();
        let r = build_package(o, &mut |p| seen.push(p))?;
        Ok((r, seen))
    }

    fn sample() -> Manifest {
        Manifest {
            name: "My Game".into(),
            kind: GameKind::Elf,
            game: "game/a b/x.elf".into(),
            settings: "pc-port-settings.txt".into(),
            saves: "saves".into(),
            native: true,
            native_dir: "pcport-native".into(),
            complete: true,
        }
    }

    #[test]
    fn manifest_round_trips() {
        let m = sample();
        assert_eq!(Manifest::parse(&m.to_text()).unwrap(), m);
        let d = Manifest {
            kind: GameKind::Disc,
            native: false,
            complete: false,
            ..m
        };
        assert_eq!(Manifest::parse(&d.to_text()).unwrap(), d);
    }

    #[test]
    fn hostile_manifest_paths_are_rejected() {
        let good = sample().to_text();
        for bad in [
            "../x.elf",
            "game/../../etc/passwd",
            "/etc/passwd",
            "\\\\server\\share\\x",
            "C:\\x.elf",
            "C:/x.elf",
            "game\\x.elf",
            "game//x.elf",
            "./x.elf",
            "game/./x.elf",
            "",
            "game/x\u{0}.elf",
            "game/x\n.elf",
            "game/x.elf.",
            "..",
        ] {
            for key in ["game", "settings", "saves", "native_dir"] {
                let text = good
                    .lines()
                    .map(|l| {
                        if l.starts_with(&format!("{key} =")) {
                            format!("{key} = {bad}")
                        } else {
                            l.to_string()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                // A value with a newline splits into a second line; either
                // way the manifest must not parse into a different package.
                let r = Manifest::parse(&text);
                assert!(r.is_err(), "{key} = {bad:?} was accepted: {r:?}");
            }
        }
    }

    #[test]
    fn hostile_manifest_shapes_are_rejected() {
        let good = sample().to_text();
        assert!(Manifest::parse(&good).is_ok());
        // too large
        let big = format!("{good}# {}\n", "x".repeat(MAX_MANIFEST_BYTES));
        assert!(Manifest::parse(&big).unwrap_err().contains("too large"));
        // too many lines
        let many = format!("{good}{}", "\n".repeat(MAX_MANIFEST_LINES));
        assert!(Manifest::parse(&many)
            .unwrap_err()
            .contains("too many lines"));
        // unknown / duplicate / missing / garbage
        assert!(Manifest::parse(&format!("{good}extra = 1\n"))
            .unwrap_err()
            .contains("unknown key"));
        assert!(Manifest::parse(&format!("{good}name = x\n"))
            .unwrap_err()
            .contains("duplicate key"));
        assert!(Manifest::parse(&good.replace("saves = saves\n", ""))
            .unwrap_err()
            .contains("missing key `saves`"));
        assert!(Manifest::parse("no equals sign\n").is_err());
        assert!(Manifest::parse(&good.replace("format = 1", "format = 2"))
            .unwrap_err()
            .contains("not supported"));
        assert!(Manifest::parse(&good.replace("native = on", "native = yes")).is_err());
        assert!(Manifest::parse(&good.replace("kind = elf", "kind = exe")).is_err());
        // name with a path separator
        assert!(Manifest::parse(&good.replace("name = My Game", "name = ../x")).is_err());
        assert!(Manifest::parse(&good.replace("name = My Game", "name = a/b")).is_err());
        // path longer than the cap
        let long = "a/".repeat(MAX_REL_PATH);
        assert!(Manifest::parse(&good.replace("game/a b/x.elf", &long)).is_err());
    }

    #[test]
    fn names() {
        for ok in ["mygame", "My Game 2", "a.b-c_d", "X"] {
            assert!(check_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            " x",
            "x ",
            ".x",
            "x.",
            "a/b",
            "a\\b",
            "a:b",
            "game",
            "Saves",
            "NUL",
            "com1",
            "pcport-native",
            "pc-port-package",
            "x\ny",
            &"y".repeat(65),
        ] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert_eq!(default_name("Foo Bar!"), "Foo Bar_");
        assert!(check_name(&default_name("???")).is_ok());
        assert!(check_name(&default_name("game")).is_ok());
    }

    #[test]
    fn launcher_detection() {
        let d = tempfile::tempdir().unwrap();
        // No manifest: normal command line.
        assert_eq!(find_launch(d.path()).unwrap(), None);
        // Manifest but no game.
        std::fs::write(d.path().join(MANIFEST_FILE), sample().to_text()).unwrap();
        assert!(find_launch(d.path())
            .unwrap_err()
            .to_string()
            .contains("missing"));
        // Valid.
        std::fs::create_dir_all(d.path().join("game/a b")).unwrap();
        std::fs::write(d.path().join("game/a b/x.elf"), b"x").unwrap();
        let l = find_launch(d.path()).unwrap().unwrap();
        assert_eq!(l.game, d.path().join("game").join("a b").join("x.elf"));
        assert_eq!(l.saves, d.path().join("saves"));
        assert_eq!(l.native_dir, d.path().join("pcport-native"));
        assert_eq!(l.settings, d.path().join("pc-port-settings.txt"));
        assert!(l.manifest.native);
        // Unfinished build.
        let m = Manifest {
            complete: false,
            ..sample()
        };
        std::fs::write(d.path().join(MANIFEST_FILE), m.to_text()).unwrap();
        assert!(find_launch(d.path())
            .unwrap_err()
            .to_string()
            .contains("not finished"));
        // Garbage and hostile manifests are errors naming the file, not "no package".
        std::fs::write(d.path().join(MANIFEST_FILE), "game = ../../x\n").unwrap();
        let e = find_launch(d.path())
            .unwrap_err()
            .chain()
            .map(|c| c.to_string())
            .collect::<String>();
        assert!(e.contains(MANIFEST_FILE), "{e}");
        std::fs::write(
            d.path().join(MANIFEST_FILE),
            vec![b'#'; MAX_MANIFEST_BYTES + 1],
        )
        .unwrap();
        assert!(find_launch(d.path())
            .unwrap_err()
            .chain()
            .map(|c| c.to_string())
            .collect::<String>()
            .contains("too large"));
        std::fs::write(d.path().join(MANIFEST_FILE), [0xffu8, 0xfe]).unwrap();
        assert!(find_launch(d.path()).is_err());
        // A directory called like the manifest is not a manifest.
        std::fs::remove_file(d.path().join(MANIFEST_FILE)).unwrap();
        std::fs::create_dir(d.path().join(MANIFEST_FILE)).unwrap();
        assert!(find_launch(d.path()).is_err());
    }

    #[test]
    fn package_without_native() {
        let f = fixture();
        let (r, seen) = build(&opts(&f)).unwrap();
        assert_eq!(r.name, "my game");
        assert_eq!(r.mode, "interpreter");
        assert_eq!(r.game, "game/my game.elf");
        assert!(r.native_note.is_none());
        let out = &f.out;
        assert_eq!(
            std::fs::read(out.join("game/my game.elf")).unwrap(),
            elf_bytes()
        );
        assert_eq!(out.join("my game.desktop").is_file(), !cfg!(windows));
        assert!(out.join("my game.app/Contents/Info.plist").is_file());
        let script =
            std::fs::read_to_string(out.join("my game.app/Contents/MacOS/launcher")).unwrap();
        assert!(script.contains("exec \"./my game\""), "{script}");
        assert!(!out.join(NATIVE_DIR).exists());
        // Launcher mode finds it, with the settings the package says.
        let l = find_launch(&std::fs::canonicalize(out).unwrap())
            .unwrap()
            .unwrap();
        assert!(!l.manifest.native && l.manifest.complete);
        let s = settings::load(&l.settings).unwrap();
        assert_eq!(s, Settings::default());
        assert!(seen
            .iter()
            .any(|p| p.step.contains("Copying") && p.total > 0));
        assert_eq!(seen.last().unwrap().step, "Done");
        // JSON-serialisable.
        serde_json::to_string(&r).unwrap();
        // A second build into the same (now previous-package) folder works.
        let (r2, _) = build(&opts(&f)).unwrap();
        assert_eq!(r2.files_copied, 1);
    }

    #[test]
    fn settings_defaults_are_written() {
        let f = fixture();
        let mut o = opts(&f);
        o.settings.scale = 2;
        o.settings.renderer = settings::Renderer::Vulkan;
        o.settings.cd_timing = pc_port_runtime_ps2::cdvd::CdTiming::Instant;
        o.settings.native = true; // ignored: native is off
        build(&o).unwrap();
        let s = settings::load(&f.out.join(settings::SETTINGS_FILE)).unwrap();
        assert_eq!(s.scale, 2);
        assert_eq!(s.renderer, settings::Renderer::Vulkan);
        assert_eq!(s.cd_timing, pc_port_runtime_ps2::cdvd::CdTiming::Instant);
        assert!(!s.native);
    }

    #[test]
    fn non_empty_out_is_refused_but_previous_package_is_reused() {
        let f = fixture();
        std::fs::create_dir_all(&f.out).unwrap();
        let precious = f.out.join("precious.txt");
        std::fs::write(&precious, "mine").unwrap();
        let e = build(&opts(&f)).unwrap_err().to_string();
        assert!(e.contains("not empty"), "{e}");
        assert_eq!(std::fs::read_to_string(&precious).unwrap(), "mine");
        // An out path that is a file.
        let file = f.root.join("afile");
        std::fs::write(&file, "x").unwrap();
        let mut o = opts(&f);
        o.out = file;
        assert!(build(&o).is_err());
        // A previous package may be rebuilt; foreign files stay.
        std::fs::remove_file(&precious).unwrap();
        build(&opts(&f)).unwrap();
        std::fs::write(&precious, "mine").unwrap();
        build(&opts(&f)).unwrap();
        assert_eq!(std::fs::read_to_string(&precious).unwrap(), "mine");
    }

    #[test]
    fn invalid_inputs_fail_before_writing() {
        let f = fixture();
        let junk = f.root.join("junk.elf");
        std::fs::write(&junk, b"not an elf").unwrap();
        let mut o = opts(&f);
        o.game = junk;
        assert!(build(&o).is_err());
        assert!(!f.out.exists(), "nothing is created for an invalid game");
        o.game = f.root.join("missing.elf");
        assert!(build(&o).is_err());
        let mut o = opts(&f);
        o.name = Some("../evil".into());
        assert!(build(&o).unwrap_err().to_string().contains("--name"));
        assert!(!f.out.exists());
        let mut o = opts(&f);
        o.name = Some("game".into());
        assert!(build(&o).is_err());
    }

    #[test]
    fn assets_are_copied_symlinks_skipped_and_caps_hold() {
        let f = fixture();
        let assets = f.root.join("src");
        std::fs::create_dir_all(assets.join("DATA/sub")).unwrap();
        std::fs::write(assets.join("DATA/sub/a.bin"), [1u8; 100]).unwrap();
        std::fs::write(assets.join("b.dat"), [2u8; 50]).unwrap();
        std::fs::create_dir_all(assets.join(NATIVE_DIR)).unwrap();
        std::fs::write(assets.join(NATIVE_DIR).join("old.so"), b"x").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/passwd", assets.join("link.txt")).unwrap();
            std::os::unix::fs::symlink("/etc", assets.join("linkdir")).unwrap();
        }
        let mut o = opts(&f);
        o.assets = Some(assets.clone());
        let (r, _) = build(&o).unwrap();
        // The ELF lives in the assets folder, so it keeps its place there.
        assert_eq!(r.game, "game/my game.elf");
        assert_eq!(
            std::fs::read(f.out.join("game/DATA/sub/a.bin"))
                .unwrap()
                .len(),
            100
        );
        assert!(f.out.join("game/b.dat").is_file());
        assert!(!f.out.join("game").join(NATIVE_DIR).exists());
        assert!(!f.out.join("game/link.txt").exists());
        assert!(!f.out.join("game/linkdir").exists());
        #[cfg(unix)]
        assert!(
            r.notes.iter().any(|n| n.contains("symlink `link.txt`")),
            "{:?}",
            r.notes
        );
        assert_eq!(r.files_copied, 3);

        // Size and file-count caps.
        let mut o = opts(&f);
        o.out = f.root.join("out2");
        o.assets = Some(assets.clone());
        o.max_bytes = 120;
        assert!(build(&o).unwrap_err().to_string().contains("larger than"));
        o.max_bytes = DEFAULT_MAX_BYTES;
        o.max_files = 2;
        assert!(build(&o).unwrap_err().to_string().contains("files"));

        // Output inside the assets folder is refused.
        let mut o = opts(&f);
        o.out = assets.join("pkg");
        o.assets = Some(assets);
        assert!(build(&o)
            .unwrap_err()
            .to_string()
            .contains("contain each other"));
    }

    #[test]
    fn elf_outside_assets_goes_next_to_assets_root() {
        let f = fixture();
        let assets = f.root.join("data");
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::write(assets.join("x.bin"), b"1").unwrap();
        let mut o = opts(&f);
        o.assets = Some(assets);
        let (r, _) = build(&o).unwrap();
        assert_eq!(r.game, "game/my game.elf");
        assert!(f.out.join("game/x.bin").is_file());
    }

    #[test]
    fn zip_is_written_with_deflate() {
        let f = fixture();
        let mut o = opts(&f);
        o.zip = true;
        let (r, _) = build(&o).unwrap();
        let zp = PathBuf::from(r.zip.unwrap());
        // The report gives the canonical path (`\\?\` on Windows, `/private`
        // temp folders on macOS): compare canonical forms.
        let want = PathBuf::from(format!("{}.zip", f.out.display()));
        assert_eq!(
            std::fs::canonicalize(&zp).unwrap(),
            std::fs::canonicalize(&want).unwrap()
        );
        let mut z = zip::ZipArchive::new(std::fs::File::open(&zp).unwrap()).unwrap();
        let names: Vec<String> = (0..z.len())
            .map(|i| z.by_index(i).unwrap().name().to_string())
            .collect();
        assert!(
            names.contains(&"out/pc-port-package.txt".to_string()),
            "{names:?}"
        );
        assert!(
            names.contains(&"out/game/my game.elf".to_string()),
            "{names:?}"
        );
        assert!(!names.iter().any(|n| n.ends_with(".desktop")), "{names:?}");
        let mut t = String::new();
        z.by_name("out/pc-port-package.txt")
            .unwrap()
            .read_to_string(&mut t)
            .unwrap();
        assert!(Manifest::parse(&t).unwrap().complete);
        // An existing non-zip file is not overwritten; a previous zip is.
        build(&o).unwrap();
        std::fs::write(&zp, "precious").unwrap();
        assert!(build(&o).unwrap_err().to_string().contains("not a zip"));
        assert_eq!(std::fs::read_to_string(&zp).unwrap(), "precious");
    }

    #[test]
    fn native_build_into_the_package() {
        if pc_port_difftest::cc::find_c_compiler(None).is_err() {
            eprintln!("skipping: no C compiler");
            return;
        }
        let f = fixture();
        let mut o = opts(&f);
        o.native = true;
        let (r, _) = build(&o).unwrap();
        if r.mode != "native" {
            // A compiler exists but cannot build shared libraries here.
            eprintln!("skipping: {:?}", r.native_note);
            assert!(r
                .native_note
                .as_deref()
                .unwrap_or("")
                .contains("interpreter"));
            return;
        }
        let lib = f.out.join(r.native_library.clone().unwrap());
        assert!(lib.is_file());
        assert!(!f.out.join(NATIVE_DIR).join("obj").exists());
        let l = find_launch(&std::fs::canonicalize(&f.out).unwrap())
            .unwrap()
            .unwrap();
        assert!(l.manifest.native);
        assert!(settings::load(&l.settings).unwrap().native);
    }

    #[test]
    fn native_failure_falls_back_to_the_interpreter() {
        let f = fixture();
        let mut o = opts(&f);
        o.native = true;
        o.cc = Some("/definitely/not/a/compiler".into());
        let (r, _) = build(&o).unwrap();
        assert_eq!(r.mode, "interpreter");
        assert!(r.native_note.unwrap().contains("interpreter"));
        let l = find_launch(&std::fs::canonicalize(&f.out).unwrap())
            .unwrap()
            .unwrap();
        assert!(!l.manifest.native);
    }
}
