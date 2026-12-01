// SPDX-License-Identifier: GPL-3.0-or-later
//! Locating and invoking the host C compiler.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Wall-clock limit for one C compilation.
pub const COMPILE_TIMEOUT: Duration = Duration::from_secs(180);
/// Wall-clock limit for one harness run.
pub const RUN_TIMEOUT: Duration = Duration::from_secs(120);

/// Runs `cmd` to completion, killing it after `limit`. Output is captured via
/// temporary files (avoids pipe-buffer deadlocks without extra threads).
pub fn output_with_timeout(
    mut cmd: Command,
    limit: Duration,
    what: &str,
) -> Result<Output, String> {
    let dir = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
    let out_f = std::fs::File::create(dir.path().join("out")).map_err(|e| e.to_string())?;
    let err_f = std::fs::File::create(dir.path().join("err")).map_err(|e| e.to_string())?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(out_f)
        .stderr(err_f)
        .spawn()
        .map_err(|e| format!("cannot start {what}: {e}"))?;
    let start = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(st) => break st,
            None if start.elapsed() > limit => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{what} timed out after {}s and was killed",
                    limit.as_secs()
                ));
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    Ok(Output {
        status,
        stdout: std::fs::read(dir.path().join("out")).unwrap_or_default(),
        stderr: std::fs::read(dir.path().join("err")).unwrap_or_default(),
    })
}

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
    compile_executable_with(cc, src, dir, stem, &[])
}

/// [`compile_executable`] with extra arguments after the source file
/// (libraries to link).
pub fn compile_executable_with(
    cc: &str,
    src: &str,
    dir: &Path,
    stem: &str,
    extra: &[std::ffi::OsString],
) -> Result<PathBuf, String> {
    let c_path = dir.join(format!("{stem}.c"));
    let exe = dir.join(if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    });
    std::fs::write(&c_path, src).map_err(|e| format!("write C source: {e}"))?;
    let mut cmd = Command::new(cc);
    cmd.arg("-std=c11")
        .arg("-O1")
        .arg("-o")
        .arg(&exe)
        .arg(&c_path)
        .args(extra);
    let out = output_with_timeout(cmd, COMPILE_TIMEOUT, "C compiler")?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).replace(&*dir.to_string_lossy(), "<tmp>");
        return Err(format!("C compilation failed: {}", truncate(&msg, 4000)));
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
