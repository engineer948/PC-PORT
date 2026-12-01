// SPDX-License-Identifier: GPL-3.0-or-later
//! Locating and invoking the host C compiler.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Picks the C compiler: explicit override, then `$PCPORT_CC`, then the first
/// of clang, cc, gcc that answers `--version`.
pub fn find_c_compiler(pref: Option<&str>) -> Result<String, String> {
    let env = std::env::var("PCPORT_CC")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let candidates: Vec<String> = match pref.map(str::to_string).or(env) {
        Some(p) => vec![p],
        None => vec!["clang".into(), "cc".into(), "gcc".into()],
    };
    for c in &candidates {
        if Command::new(c)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return Ok(c.clone());
        }
    }
    Err(format!(
        "no working C compiler found (tried {}); install clang or set PCPORT_CC",
        candidates.join(", ")
    ))
}

/// Compiles a single C11 translation unit into an executable inside `dir`.
pub fn compile_executable(cc: &str, src: &str, dir: &Path, stem: &str) -> Result<PathBuf, String> {
    let c_path = dir.join(format!("{stem}.c"));
    let exe = dir.join(if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    });
    std::fs::write(&c_path, src).map_err(|e| format!("write C source: {e}"))?;
    let out = Command::new(cc)
        .arg("-std=c11")
        .arg("-O1")
        .arg("-o")
        .arg(&exe)
        .arg(&c_path)
        .output()
        .map_err(|e| format!("run {cc}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "C compilation failed: {}",
            truncate(&String::from_utf8_lossy(&out.stderr), 4000)
        ));
    }
    Ok(exe)
}

pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max).collect();
        t.push_str("...[truncated]");
        t
    }
}
