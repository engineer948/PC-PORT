// SPDX-License-Identifier: GPL-3.0-or-later
//! Port settings (D79): `pc-port-settings.txt` next to the ELF (or
//! `--settings <file>`), changed live in the F1 overlay of `run --window`.
//! Every value defaults to the original look.

use anyhow::{Context, Result};
use pc_port_runtime_ps2::cdvd::CdTiming;
use std::path::{Path, PathBuf};

/// File next to the ELF that holds the settings when `--settings` is absent.
pub const SETTINGS_FILE: &str = "pc-port-settings.txt";

/// Largest settings file that is read.
pub const MAX_BYTES: usize = 64 * 1024;

/// Most lines a settings file may have.
pub const MAX_LINES: usize = 1000;

/// Upscaling filter of the presented frame (D81).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Upscale {
    #[default]
    Nearest,
    Linear,
    Fsr,
}

impl Upscale {
    pub const ALL: [Upscale; 3] = [Upscale::Nearest, Upscale::Linear, Upscale::Fsr];

    /// The settings-file spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Upscale::Nearest => "nearest",
            Upscale::Linear => "linear",
            Upscale::Fsr => "fsr",
        }
    }
}

/// FSR RCAS sharpness in quarter stops (0, 1, 2, 4, 8 = 0 .. 2 stops).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sharpness(pub u8);

/// The selectable sharpness values, sharpest first.
pub const SHARPNESS: [Sharpness; 5] = [
    Sharpness(0),
    Sharpness(1),
    Sharpness(2),
    Sharpness(4),
    Sharpness(8),
];

impl Sharpness {
    /// Stops as used by `Fsr { sharpness }`: 0, 0.25, 0.5, 1, 2.
    pub fn stops(self) -> f32 {
        f32::from(self.0) / 4.0
    }

    /// The settings-file spelling.
    pub fn as_str(self) -> &'static str {
        match self.0 {
            0 => "0",
            1 => "0.25",
            2 => "0.5",
            4 => "1",
            _ => "2",
        }
    }
}

impl Default for Sharpness {
    fn default() -> Self {
        Sharpness(1)
    }
}

/// Display aspect ratio of the presented frame (D81).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Aspect {
    #[default]
    Tv4x3,
    Wide16x9,
    Stretch,
    Square,
}

impl Aspect {
    pub const ALL: [Aspect; 4] = [
        Aspect::Tv4x3,
        Aspect::Wide16x9,
        Aspect::Stretch,
        Aspect::Square,
    ];

    /// The settings-file spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Aspect::Tv4x3 => "4:3",
            Aspect::Wide16x9 => "16:9",
            Aspect::Stretch => "stretch",
            Aspect::Square => "square",
        }
    }
}

/// Texture sampling: as the game asked, or forced bilinear (D81).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextureFilter {
    #[default]
    Original,
    Bilinear,
}

impl TextureFilter {
    pub const ALL: [TextureFilter; 2] = [TextureFilter::Original, TextureFilter::Bilinear];

    /// The settings-file spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            TextureFilter::Original => "original",
            TextureFilter::Bilinear => "bilinear",
        }
    }
}

/// GS renderer (D82, D98): software (default) or Vulkan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Renderer {
    #[default]
    Software,
    Vulkan,
}

impl Renderer {
    pub const ALL: [Renderer; 2] = [Renderer::Software, Renderer::Vulkan];

    /// The settings-file spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Renderer::Software => "software",
            Renderer::Vulkan => "vulkan",
        }
    }
}

/// Disc timings (D92) in settings-file order.
pub const CD_TIMINGS: [CdTiming; 2] = [CdTiming::Real, CdTiming::Instant];

/// The settings-file spelling of a disc timing.
pub fn cd_timing_str(t: CdTiming) -> &'static str {
    match t {
        CdTiming::Real => "real",
        CdTiming::Instant => "instant",
    }
}

/// All settings of a port. Defaults = original PS2 look (4:3 display).
///
/// `renderer`, `native` and `cd_timing` (D98) are read at start; `run` uses
/// them when the matching flag is absent. The F1 overlay changes them but
/// they apply at the next start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// GS internal resolution factor: 1, 2 or 4
    /// (`pc_port_gpu_ps2::SCALES`; D79).
    pub scale: u32,
    pub upscale: Upscale,
    pub sharpness: Sharpness,
    pub aspect: Aspect,
    pub texture_filter: TextureFilter,
    /// false = run unthrottled.
    pub frame_limiter: bool,
    pub renderer: Renderer,
    /// Run lifted code from a native library (D84).
    pub native: bool,
    pub cd_timing: CdTiming,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            scale: 1,
            upscale: Upscale::default(),
            sharpness: Sharpness::default(),
            aspect: Aspect::default(),
            texture_filter: TextureFilter::default(),
            frame_limiter: true,
            renderer: Renderer::default(),
            native: false,
            cd_timing: CdTiming::default(),
        }
    }
}

fn allowed_scales() -> String {
    pc_port_gpu_ps2::SCALES
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn join<T: Copy>(all: &[T], f: impl Fn(T) -> &'static str) -> String {
    all.iter().map(|&v| f(v)).collect::<Vec<_>>().join(", ")
}

/// Looks `value` up among `all` by its file spelling.
fn pick<T: Copy>(all: &[T], f: impl Fn(T) -> &'static str, value: &str) -> Option<T> {
    all.iter().copied().find(|&v| f(v) == value)
}

fn on_off(value: &str) -> Option<bool> {
    match value {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

impl Settings {
    /// Parses a settings file. Strict: unknown keys, bad values, lines
    /// without `=` and repeated keys are errors that name the line.
    pub fn parse(text: &str) -> Result<Settings, String> {
        if text.len() > MAX_BYTES {
            return Err(format!(
                "file too large (more than {} KiB)",
                MAX_BYTES / 1024
            ));
        }
        if text.lines().count() > MAX_LINES {
            return Err(format!("too many lines (more than {MAX_LINES})"));
        }
        let mut s = Settings::default();
        let mut seen: Vec<&str> = Vec::new();
        for (i, raw) in text.lines().enumerate() {
            let n = i + 1;
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err(format!("line {n}: expected `key = value`"));
            };
            let (key, value) = (key.trim(), value.trim());
            let bad = |allowed: String| {
                format!("line {n}: bad value `{value}` for `{key}` (allowed: {allowed})")
            };
            if !KEYS.contains(&key) {
                return Err(format!("line {n}: unknown setting `{key}`"));
            }
            if seen.contains(&key) {
                return Err(format!("line {n}: duplicate setting `{key}`"));
            }
            seen.push(key);
            match key {
                "scale" => {
                    s.scale = value
                        .parse::<u32>()
                        .ok()
                        .filter(|v| pc_port_gpu_ps2::SCALES.contains(v))
                        .ok_or_else(|| bad(allowed_scales()))?;
                }
                "upscale" => {
                    s.upscale = pick(&Upscale::ALL, Upscale::as_str, value)
                        .ok_or_else(|| bad(join(&Upscale::ALL, Upscale::as_str)))?;
                }
                "sharpness" => {
                    s.sharpness = pick(&SHARPNESS, Sharpness::as_str, value)
                        .ok_or_else(|| bad(join(&SHARPNESS, Sharpness::as_str)))?;
                }
                "aspect" => {
                    s.aspect = pick(&Aspect::ALL, Aspect::as_str, value)
                        .ok_or_else(|| bad(join(&Aspect::ALL, Aspect::as_str)))?;
                }
                "texture_filter" => {
                    s.texture_filter = pick(&TextureFilter::ALL, TextureFilter::as_str, value)
                        .ok_or_else(|| bad(join(&TextureFilter::ALL, TextureFilter::as_str)))?;
                }
                "frame_limiter" => {
                    s.frame_limiter = on_off(value).ok_or_else(|| bad("on, off".to_string()))?;
                }
                "renderer" => {
                    s.renderer = pick(&Renderer::ALL, Renderer::as_str, value)
                        .ok_or_else(|| bad(join(&Renderer::ALL, Renderer::as_str)))?;
                }
                "native" => {
                    s.native = on_off(value).ok_or_else(|| bad("on, off".to_string()))?;
                }
                _ => {
                    s.cd_timing = pick(&CD_TIMINGS, cd_timing_str, value)
                        .ok_or_else(|| bad(join(&CD_TIMINGS, cd_timing_str)))?;
                }
            }
        }
        Ok(s)
    }

    /// The commented file text; `parse` reads it back to the same value.
    pub fn to_file_text(self) -> String {
        format!(
            "# PC-PORT settings. Every value defaults to the original PS2 look.\n\
             # Format: `key = value`; `#` starts a comment.\n\
             \n\
             # scale: internal resolution factor ({}); 1 = original\n\
             scale = {}\n\
             # upscale: filter when the window is larger than the frame ({})\n\
             upscale = {}\n\
             # sharpness: FSR sharpening in stops ({}); 0 = sharpest\n\
             sharpness = {}\n\
             # aspect: display aspect ratio ({})\n\
             aspect = {}\n\
             # texture_filter: texture sampling ({}); bilinear forces smoothing\n\
             texture_filter = {}\n\
             # frame_limiter: on = real-time speed, off = as fast as possible\n\
             frame_limiter = {}\n\
             # renderer: GS drawing ({}); applies at the next start\n\
             renderer = {}\n\
             # native: run lifted code from a native library (on, off); applies at the next start\n\
             native = {}\n\
             # cd_timing: when disc commands complete ({}); applies at the next start\n\
             cd_timing = {}\n",
            allowed_scales(),
            self.scale,
            join(&Upscale::ALL, Upscale::as_str),
            self.upscale.as_str(),
            join(&SHARPNESS, Sharpness::as_str),
            self.sharpness.as_str(),
            join(&Aspect::ALL, Aspect::as_str),
            self.aspect.as_str(),
            join(&TextureFilter::ALL, TextureFilter::as_str),
            self.texture_filter.as_str(),
            if self.frame_limiter { "on" } else { "off" },
            join(&Renderer::ALL, Renderer::as_str),
            self.renderer.as_str(),
            if self.native { "on" } else { "off" },
            join(&CD_TIMINGS, cd_timing_str),
            cd_timing_str(self.cd_timing),
        )
    }
}

/// Setting keys in file order.
const KEYS: [&str; 9] = [
    "scale",
    "upscale",
    "sharpness",
    "aspect",
    "texture_filter",
    "frame_limiter",
    "renderer",
    "native",
    "cd_timing",
];

/// The settings file for a run: the `--settings` file if given, else
/// `SETTINGS_FILE` in the ELF's folder (None when neither is known).
pub fn settings_path(elf: Option<&Path>, flag: Option<&Path>) -> Option<PathBuf> {
    match flag {
        Some(p) => Some(p.to_path_buf()),
        None => elf.and_then(Path::parent).map(|d| d.join(SETTINGS_FILE)),
    }
}

/// Reads a settings file; a missing file gives the defaults.
pub fn load(path: &Path) -> Result<Settings> {
    let name = path.display();
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
        Err(e) => anyhow::bail!("{name}: {e}"),
    };
    anyhow::ensure!(
        meta.len() <= MAX_BYTES as u64,
        "{name}: file too large (more than {} KiB)",
        MAX_BYTES / 1024
    );
    let text = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
    Settings::parse(&text).map_err(|e| anyhow::anyhow!("{name}: {e}"))
}

/// Writes the settings file atomically (temp file, then rename over).
pub fn save(path: &Path, s: &Settings) -> Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, (*s).to_file_text())
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_values_comments_and_whitespace() {
        assert_eq!(Settings::parse("").unwrap(), Settings::default());
        assert_eq!(Settings::parse("scale=2").unwrap().scale, 2);
        let t = "# top\n\n  scale \t=  4  # trailing\n# end\n";
        assert_eq!(Settings::parse(t).unwrap().scale, 4);
        assert_eq!(Settings::parse("scale = 1\r\n").unwrap().scale, 1);
    }

    #[test]
    fn errors_name_the_line() {
        let e = Settings::parse("# c\n\nfoo = 1\n").unwrap_err();
        assert_eq!(e, "line 3: unknown setting `foo`");
        let e = Settings::parse("scale\n").unwrap_err();
        assert!(e.starts_with("line 1: "), "{e}");
        for bad in ["3", "0", "", "x", "-1", "2.0", "99999999999"] {
            let e = Settings::parse(&format!("\nscale = {bad}")).unwrap_err();
            assert!(e.starts_with("line 2: bad value"), "{e}");
        }
        let e = Settings::parse("scale = 2\n# x\nscale = 2\n").unwrap_err();
        assert_eq!(e, "line 3: duplicate setting `scale`");
    }

    #[test]
    fn limits() {
        let long = format!("# {}\n", "x".repeat(MAX_BYTES));
        assert!(Settings::parse(&long).unwrap_err().contains("too large"));
        let ok_lines = "\n".repeat(MAX_LINES);
        assert!(Settings::parse(&ok_lines).is_ok());
        let many = "\n".repeat(MAX_LINES + 1);
        assert!(Settings::parse(&many)
            .unwrap_err()
            .contains("too many lines"));
    }

    #[test]
    fn round_trips_every_scale() {
        for scale in pc_port_gpu_ps2::SCALES {
            let s = Settings {
                scale,
                ..Settings::default()
            };
            assert_eq!(Settings::parse(&s.to_file_text()).unwrap(), s);
        }
        let d = Settings::default();
        assert_eq!(Settings::parse(&d.to_file_text()).unwrap(), d);
    }

    #[test]
    fn round_trips_every_combination() {
        let mut n = 0;
        for scale in pc_port_gpu_ps2::SCALES {
            for upscale in Upscale::ALL {
                for sharpness in SHARPNESS {
                    for aspect in Aspect::ALL {
                        for texture_filter in TextureFilter::ALL {
                            for frame_limiter in [true, false] {
                                for renderer in Renderer::ALL {
                                    for native in [false, true] {
                                        for cd_timing in CD_TIMINGS {
                                            let s = Settings {
                                                scale,
                                                upscale,
                                                sharpness,
                                                aspect,
                                                texture_filter,
                                                frame_limiter,
                                                renderer,
                                                native,
                                                cd_timing,
                                            };
                                            let back = Settings::parse(&s.to_file_text());
                                            assert_eq!(back.unwrap(), s);
                                            n += 1;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(n, 720 * 8);
    }

    #[test]
    fn new_keys_parse_strictly() {
        let s = Settings::parse("upscale = fsr\nsharpness = 0.5\naspect = 16:9\ntexture_filter = bilinear\nframe_limiter = off\n").unwrap();
        assert_eq!(s.upscale, Upscale::Fsr);
        assert_eq!(s.sharpness, Sharpness(2));
        assert!((s.sharpness.stops() - 0.5).abs() < 1e-6);
        assert_eq!(s.aspect, Aspect::Wide16x9);
        assert_eq!(s.texture_filter, TextureFilter::Bilinear);
        assert!(!s.frame_limiter);
        // old files: other keys default
        let o = Settings::parse("scale = 2").unwrap();
        assert_eq!(o.aspect, Aspect::Tv4x3);
        assert!(o.frame_limiter);
        for (k, bad) in [
            ("upscale", "cubic"),
            ("sharpness", "0.3"),
            ("sharpness", "1.0"),
            ("aspect", "4x3"),
            ("texture_filter", "on"),
            ("frame_limiter", "yes"),
            ("frame_limiter", ""),
        ] {
            let e = Settings::parse(&format!("\n{k} = {bad}")).unwrap_err();
            assert!(
                e.starts_with(&format!("line 2: bad value `{bad}` for `{k}` (allowed: ")),
                "{e}"
            );
        }
        for k in [
            "upscale",
            "sharpness",
            "aspect",
            "texture_filter",
            "frame_limiter",
        ] {
            let v = match k {
                "upscale" => "nearest",
                "sharpness" => "1",
                "aspect" => "4:3",
                "texture_filter" => "original",
                _ => "on",
            };
            let e = Settings::parse(&format!("{k} = {v}\n{k} = {v}\n")).unwrap_err();
            assert_eq!(e, format!("line 2: duplicate setting `{k}`"));
        }
    }

    #[test]
    fn d98_keys_parse_strictly_and_default_to_today() {
        let d = Settings::default();
        assert_eq!(d.renderer, Renderer::Software);
        assert!(!d.native);
        assert_eq!(d.cd_timing, CdTiming::Real);
        // Old files without the new keys keep today's behaviour.
        assert_eq!(Settings::parse("scale = 2\n").unwrap().renderer, d.renderer);
        let t = "renderer = vulkan\nnative = on\ncd_timing = instant\n";
        let s = Settings::parse(t).unwrap();
        assert_eq!(s.renderer, Renderer::Vulkan);
        assert!(s.native);
        assert_eq!(s.cd_timing, CdTiming::Instant);
        for (k, bad) in [
            ("renderer", "gpu"),
            ("native", "yes"),
            ("native", "true"),
            ("cd_timing", "fast"),
            ("cd_timing", ""),
        ] {
            let e = Settings::parse(&format!("\n{k} = {bad}")).unwrap_err();
            assert!(
                e.starts_with(&format!("line 2: bad value `{bad}` for `{k}` (allowed: ")),
                "{e}"
            );
        }
        for (k, v) in [
            ("renderer", "software"),
            ("native", "off"),
            ("cd_timing", "real"),
        ] {
            let e = Settings::parse(&format!("{k} = {v}\n{k} = {v}\n")).unwrap_err();
            assert_eq!(e, format!("line 2: duplicate setting `{k}`"));
        }
    }

    #[test]
    fn path_resolution() {
        let elf = Path::new("/g/game.elf");
        assert_eq!(
            settings_path(Some(elf), None),
            Some(PathBuf::from("/g").join(SETTINGS_FILE))
        );
        assert_eq!(
            settings_path(Some(elf), Some(Path::new("s.txt"))),
            Some(PathBuf::from("s.txt"))
        );
        assert_eq!(settings_path(None, None), None);
    }

    #[test]
    fn load_and_save() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join(SETTINGS_FILE);
        assert_eq!(load(&p).unwrap(), Settings::default());
        save(
            &p,
            &Settings {
                scale: 4,
                ..Settings::default()
            },
        )
        .unwrap();
        assert!(!dir.path().join("pc-port-settings.txt.tmp").exists());
        assert_eq!(load(&p).unwrap().scale, 4);
        std::fs::write(&p, "a = 1").unwrap();
        let e = load(&p).unwrap_err().to_string();
        assert!(e.contains(SETTINGS_FILE) && e.contains("line 1"), "{e}");
        std::fs::write(&p, vec![b'#'; MAX_BYTES + 1]).unwrap();
        assert!(load(&p).unwrap_err().to_string().contains("too large"));
    }
}
