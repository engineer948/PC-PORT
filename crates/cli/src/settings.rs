// SPDX-License-Identifier: GPL-3.0-or-later
//! Port settings (D79): `pc-port-settings.txt` next to the ELF (or
//! `--settings <file>`), changed live in the F1 overlay of `run --window`.
//! Every value defaults to the original look.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// File next to the ELF that holds the settings when `--settings` is absent.
pub const SETTINGS_FILE: &str = "pc-port-settings.txt";

/// Largest settings file that is read.
pub const MAX_BYTES: usize = 64 * 1024;

/// Most lines a settings file may have.
pub const MAX_LINES: usize = 1000;

/// All settings of a port. Defaults = original PS2 look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// GS internal resolution factor: 1, 2 or 4
    /// (`pc_port_gpu_ps2::SCALES`; D79).
    pub scale: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { scale: 1 }
    }
}

fn allowed_scales() -> String {
    pc_port_gpu_ps2::SCALES
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ")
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
        let mut seen_scale = false;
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
            match key {
                "scale" => {
                    if seen_scale {
                        return Err(format!("line {n}: duplicate setting `scale`"));
                    }
                    seen_scale = true;
                    s.scale = value
                        .parse::<u32>()
                        .ok()
                        .filter(|v| pc_port_gpu_ps2::SCALES.contains(v))
                        .ok_or_else(|| {
                            format!(
                                "line {n}: bad value `{value}` for `scale` (allowed: {})",
                                allowed_scales()
                            )
                        })?;
                }
                _ => return Err(format!("line {n}: unknown setting `{key}`")),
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
             scale = {}\n",
            allowed_scales(),
            self.scale
        )
    }
}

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
#[allow(dead_code)] // used by the F1 overlay (D79 step 3)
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
            let s = Settings { scale };
            assert_eq!(Settings::parse(&s.to_file_text()).unwrap(), s);
        }
        let d = Settings::default();
        assert_eq!(Settings::parse(&d.to_file_text()).unwrap(), d);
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
        save(&p, &Settings { scale: 4 }).unwrap();
        assert!(!dir.path().join("pc-port-settings.txt.tmp").exists());
        assert_eq!(load(&p).unwrap().scale, 4);
        std::fs::write(&p, "a = 1").unwrap();
        let e = load(&p).unwrap_err().to_string();
        assert!(e.contains(SETTINGS_FILE) && e.contains("line 1"), "{e}");
        std::fs::write(&p, vec![b'#'; MAX_BYTES + 1]).unwrap();
        assert!(load(&p).unwrap_err().to_string().contains("too large"));
    }
}
