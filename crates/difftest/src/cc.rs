// SPDX-License-Identifier: GPL-3.0-or-later
//! Locating and invoking the host C compiler.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Wall-clock limit for one C compilation.
pub const COMPILE_TIMEOUT: Duration = Duration::from_secs(180);
/// Wall-clock limit for one compiler command of a shared library build (big
/// programs make huge C files).
pub const LIBRARY_COMPILE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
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

/// File name of a shared library `stem` for this OS.
pub fn shared_library_file_name(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.dll")
    } else if cfg!(target_os = "macos") {
        format!("lib{stem}.dylib")
    } else {
        format!("lib{stem}.so")
    }
}

/// Flags of one library object compile (hashed into object cache names).
pub fn object_flags() -> Vec<&'static str> {
    // Sibling calls turn the chained exits of lifted functions (D121) into
    // jumps; -O1 does not enable them by itself (gcc).
    let mut v = vec!["-std=c11", "-O1", "-foptimize-sibling-calls"];
    if !cfg!(windows) {
        v.extend(["-fPIC", "-fvisibility=hidden"]);
    }
    v.push("-c");
    v
}

/// Compiler identity for object cache names: the command and the first
/// 2 KiB of its `--version` output.
pub fn compiler_identity(cc: &str) -> String {
    let v = Command::new(cc)
        .arg("--version")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    format!("{cc}\n{}", truncate(&v, 2048))
}

/// One object to compile: C text and the final object path.
pub struct ObjectJob<'a> {
    pub source: &'a str,
    pub out: PathBuf,
    /// Compile without optimization (`-O0`): huge generated files take
    /// clang hours and gigabytes at `-O1` (D87).
    pub fast: bool,
}

/// [`object_flags`] with `-O0` instead of `-O1` when `fast`.
pub fn object_flags_for(fast: bool) -> Vec<&'static str> {
    object_flags()
        .into_iter()
        .map(|f| if fast && f == "-O1" { "-O0" } else { f })
        .collect()
}

/// Compiles each job's source to its `out` with at most `jobs` compiler
/// processes. Work happens in `build_dir` (source and a temporary object);
/// the object is renamed into place only when the compile succeeded, so a
/// killed build never leaves a half object. `progress(done, total)` is called
/// after each finished object (from worker threads).
pub fn compile_objects(
    cc: &str,
    work: &[ObjectJob<'_>],
    build_dir: &Path,
    jobs: usize,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<(), String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let errors = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|sc| {
        for _ in 0..jobs.clamp(1, work.len().max(1)) {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= work.len() {
                    break;
                }
                let c = build_dir.join(format!("part_{i}.c"));
                let tmp = build_dir.join(format!("part_{i}.o.tmp"));
                let r = std::fs::write(&c, work[i].source)
                    .map_err(|e| format!("write C source: {e}"))
                    .and_then(|()| {
                        let mut cmd = Command::new(cc);
                        cmd.args(object_flags_for(work[i].fast))
                            .arg("-o")
                            .arg(&tmp)
                            .arg(&c);
                        run_checked(cmd, build_dir, "C compiler")
                    })
                    .and_then(|()| {
                        std::fs::rename(&tmp, &work[i].out)
                            .map_err(|e| format!("cannot store object: {e}"))
                    });
                let _ = std::fs::remove_file(&c);
                let _ = std::fs::remove_file(&tmp);
                match r {
                    Ok(()) => progress(done.fetch_add(1, Ordering::SeqCst) + 1, work.len()),
                    Err(e) => {
                        errors.lock().unwrap().push(e);
                        next.store(work.len(), Ordering::SeqCst);
                        break;
                    }
                }
            });
        }
    });
    match errors.into_inner().unwrap().into_iter().next() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Links object files into `dir/<shared library file for stem>`.
pub fn link_shared_library(
    cc: &str,
    objs: &[PathBuf],
    dir: &Path,
    stem: &str,
) -> Result<PathBuf, String> {
    let lib = dir.join(shared_library_file_name(stem));
    let mut cmd = Command::new(cc);
    cmd.arg("-shared").arg("-o").arg(&lib).args(objs);
    run_checked(cmd, dir, "linker")?;
    Ok(lib)
}

fn library_flags(cmd: &mut Command) {
    cmd.arg("-std=c11")
        .arg("-O1")
        .arg("-foptimize-sibling-calls");
    if !cfg!(windows) {
        // Everything but the exported entry points stays private to the library.
        cmd.arg("-fPIC").arg("-fvisibility=hidden");
    }
}

fn run_checked(mut cmd: Command, dir: &Path, what: &str) -> Result<(), String> {
    // The compiler runs inside the build directory, never in the user's
    // workspace or the server's cwd (D85 review L5). Only for absolute
    // directories: the path arguments are built from `dir`, so they are
    // absolute too and do not depend on the working directory.
    if dir.is_absolute() {
        cmd.current_dir(dir);
    }
    let out = output_with_timeout(cmd, LIBRARY_COMPILE_TIMEOUT, what)?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).replace(&*dir.to_string_lossy(), "<tmp>");
        return Err(format!("{what} failed: {}", truncate(&msg, 4000)));
    }
    Ok(())
}

/// Parallel compiler processes for [`compile_shared_library`]:
/// `$PCPORT_CC_JOBS` if set, else half the CPU cores, at most one per 3 GiB
/// of available RAM (Linux), at most 4 — a big generated C file can take
/// gigabytes in clang, and all cores at once overloaded a 2026-12-15 owner
/// machine (D86).
pub fn compile_jobs() -> usize {
    if let Some(n) = std::env::var("PCPORT_CC_JOBS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
    {
        return n.clamp(1, 64);
    }
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut jobs = (cores / 2).clamp(1, 4);
    if let Some(kib) = std::fs::read_to_string("/proc/meminfo").ok().and_then(|t| {
        t.lines()
            .find(|l| l.starts_with("MemAvailable:"))
            .and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
    }) {
        jobs = jobs.min(((kib / (3 << 20)) as usize).max(1));
    }
    jobs
}

/// Compiles C11 translation units into one shared library inside `dir`
/// (`lib<stem>.so`, `lib<stem>.dylib` or `<stem>.dll`). A single source is
/// compiled and linked in one command; several are compiled to objects in
/// parallel (at most [`compile_jobs`] compiler processes) and linked.
pub fn compile_shared_library(
    cc: &str,
    sources: &[String],
    dir: &Path,
    stem: &str,
) -> Result<PathBuf, String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let lib = dir.join(shared_library_file_name(stem));
    let mut c_paths = Vec::new();
    for (i, src) in sources.iter().enumerate() {
        let p = dir.join(format!("{stem}_{i}.c"));
        std::fs::write(&p, src).map_err(|e| format!("write C source: {e}"))?;
        c_paths.push(p);
    }
    if c_paths.len() == 1 {
        let mut cmd = Command::new(cc);
        library_flags(&mut cmd);
        cmd.arg("-shared").arg("-o").arg(&lib).arg(&c_paths[0]);
        run_checked(cmd, dir, "C compiler")?;
        return Ok(lib);
    }
    let objs: Vec<PathBuf> = (0..c_paths.len())
        .map(|i| dir.join(format!("{stem}_{i}.o")))
        .collect();
    let next = AtomicUsize::new(0);
    let jobs = compile_jobs().min(c_paths.len());
    let errors = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|sc| {
        for _ in 0..jobs {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= c_paths.len() {
                    break;
                }
                let mut cmd = Command::new(cc);
                library_flags(&mut cmd);
                cmd.arg("-c").arg("-o").arg(&objs[i]).arg(&c_paths[i]);
                if let Err(e) = run_checked(cmd, dir, "C compiler") {
                    errors.lock().unwrap().push(e);
                    // Stop handing out work.
                    next.store(c_paths.len(), Ordering::SeqCst);
                    break;
                }
            });
        }
    });
    if let Some(e) = errors.into_inner().unwrap().into_iter().next() {
        return Err(e);
    }
    let mut cmd = Command::new(cc);
    cmd.arg("-shared").arg("-o").arg(&lib).args(&objs);
    run_checked(cmd, dir, "linker")?;
    Ok(lib)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_objects_compile_without_optimization() {
        let slow = object_flags_for(false);
        let fast = object_flags_for(true);
        assert!(slow.contains(&"-O1") && !slow.contains(&"-O0"));
        assert!(fast.contains(&"-O0") && !fast.contains(&"-O1"));
        assert_eq!(slow.len(), fast.len());
    }
}
