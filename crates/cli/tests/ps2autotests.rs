// SPDX-License-Identifier: GPL-3.0-or-later
//! Hardware-truth tests (DECISIONS D93): ps2autotests ELFs, built from source by
//! `scripts/ps2autotests/build.sh`, run in `pc-port run` and compared with the `.expected`
//! files recorded on a real PS2 (after the libc-printing normalisation of `norm.py`).
//!
//! Set `PCPORT_PS2AUTOTESTS=<build.sh output dir>` to run them; without it the test is skipped.
//! `scripts/ps2autotests/known-failures.txt` lists tests that may fail; an unlisted failure, or a
//! listed test that now passes, fails this test.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(300);

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `[+-]?(?:nan|inf)\b` -> `NaN` (case-insensitive).
fn replace_nan_inf(line: &str) -> String {
    let c: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        let mut j = i;
        if c[j] == '+' || c[j] == '-' {
            j += 1;
        }
        let word: String = c[j..(j + 3).min(c.len())]
            .iter()
            .collect::<String>()
            .to_ascii_lowercase();
        if (word == "nan" || word == "inf") && c.get(j + 3).is_none_or(|&n| !is_word(n)) {
            out.push_str("NaN");
            i = j + 3;
        } else {
            out.push(c[i]);
            i += 1;
        }
    }
    out
}

/// `\b([0-9a-f]{8})/(?:[+-]?\d+\.\d+|NaN)` -> `\1/<F>`.
fn replace_hex_float(line: &str) -> String {
    let c: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        if let Some(end) = hex_float_at(&c, i) {
            out.extend(&c[i..i + 8]);
            out.push_str("/<F>");
            i = end;
        } else {
            out.push(c[i]);
            i += 1;
        }
    }
    out
}

/// End of a hex/float match starting at `i`, if any.
fn hex_float_at(c: &[char], i: usize) -> Option<usize> {
    if i > 0 && is_word(c[i - 1]) {
        return None;
    }
    if i + 9 > c.len()
        || !c[i..i + 8]
            .iter()
            .all(|&x| x.is_ascii_digit() || ('a'..='f').contains(&x))
        || c[i + 8] != '/'
    {
        return None;
    }
    let mut j = i + 9;
    if c[j..].starts_with(&['N', 'a', 'N']) {
        return Some(j + 3);
    }
    if j < c.len() && (c[j] == '+' || c[j] == '-') {
        j += 1;
    }
    let digits = |mut k: usize| {
        let s = k;
        while k < c.len() && c[k].is_ascii_digit() {
            k += 1;
        }
        (k > s).then_some(k)
    };
    let k = digits(j)?;
    if c.get(k) != Some(&'.') {
        return None;
    }
    digits(k + 1)
}

/// Line prefixes followed by a code address of this build (`norm.py`
/// `ADDRESS_LINES`, D94): the value depends on the code layout.
const ADDRESS_LINES: &[&str] = &["jalr: non-ra: "];

/// `<prefix><8 hex digits>` → `<prefix><code address>`.
fn replace_address(line: String) -> String {
    for p in ADDRESS_LINES {
        if let Some(rest) = line.strip_prefix(p) {
            if rest.len() == 8 && rest.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) {
                return format!("{p}<code address>");
            }
        }
    }
    line
}

/// Port of `scripts/ps2autotests/norm.py`.
fn normalise(text: &str) -> String {
    let lines: Vec<String> = text
        .replace('\r', "")
        .split('\n')
        .map(|l| replace_address(replace_hex_float(&replace_nan_inf(l))))
        .collect();
    let mut s = lines.join("\n");
    s.truncate(s.trim_end_matches('\n').len());
    s.push('\n');
    s
}

fn find_elfs(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read_dir {}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            find_elfs(&p, out);
        } else if p.extension().is_some_and(|e| e == "elf") {
            out.push(p);
        }
    }
}

fn known_failures() -> Vec<String> {
    let p =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/ps2autotests/known-failures.txt");
    std::fs::read_to_string(&p)
        .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
        .lines()
        .map(|l| l.split('#').next().unwrap().trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// Run one ELF; `Err` = could not run / timed out. Returns normalised stdout.
fn run_elf(elf: &Path) -> Result<String, String> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pc-port"))
        .args(["run"])
        .arg(elf)
        .args(["--max-steps", "2000000000"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("spawn: {e}"))?;
    let mut so = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = so.read_to_end(&mut v);
        v
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() > TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(format!("timed out after {} s", TIMEOUT.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("wait: {e}")),
        }
    }
    let out = reader.join().unwrap();
    Ok(normalise(&String::from_utf8_lossy(&out)))
}

/// Up to `max` differing lines, `-expected` / `+actual`, by line index.
fn diff(expected: &str, actual: &str, max: usize) -> String {
    let (e, a): (Vec<_>, Vec<_>) = (expected.lines().collect(), actual.lines().collect());
    let mut out = Vec::new();
    for i in 0..e.len().max(a.len()) {
        let (x, y) = (e.get(i), a.get(i));
        if x != y {
            if out.len() >= max {
                out.push("  ...".to_string());
                break;
            }
            out.push(format!(
                "  line {}:\n    - {}\n    + {}",
                i + 1,
                x.unwrap_or(&"<missing>"),
                y.unwrap_or(&"<missing>")
            ));
        }
    }
    out.join("\n")
}

/// `Ok(None)` = matches; `Ok(Some(diff))` = differs; `Err` = could not run.
type Outcome = Result<Option<String>, String>;

#[test]
fn ps2autotests_match_real_ps2() {
    let Some(root) = std::env::var_os("PCPORT_PS2AUTOTESTS") else {
        eprintln!("ps2autotests: PCPORT_PS2AUTOTESTS not set, skipping (D93)");
        return;
    };
    let root = PathBuf::from(root);
    let tests_dir = root.join("src/tests");
    let mut elfs = Vec::new();
    find_elfs(&tests_dir, &mut elfs);
    assert!(
        !elfs.is_empty(),
        "no .elf files under {}",
        tests_dir.display()
    );
    let known = known_failures();

    // (name, Ok(None)=pass | Ok(Some(diff)) | Err(msg))
    let results: Mutex<Vec<(String, Outcome)>> = Mutex::new(Vec::new());
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism()
        .map_or(2, |n| n.get())
        .min(8);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some(elf) = elfs.get(i) else { break };
                let name = elf
                    .strip_prefix(&tests_dir)
                    .unwrap()
                    .with_extension("")
                    .to_string_lossy()
                    .replace('\\', "/");
                let r = (|| {
                    let expected = std::fs::read_to_string(elf.with_extension("expected"))
                        .map_err(|e| format!("reading .expected: {e}"))?;
                    let expected = normalise(&expected);
                    let actual = run_elf(elf)?;
                    Ok((expected != actual).then(|| diff(&expected, &actual, 20)))
                })();
                results.lock().unwrap().push((name, r));
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by(|a, b| a.0.cmp(&b.0));

    let (mut passed, mut known_fail) = (0, 0);
    let mut problems = Vec::new();
    for (name, r) in &results {
        let listed = known.contains(name);
        let failure = match r {
            Ok(None) => None,
            Ok(Some(d)) => Some(d.clone()),
            Err(m) => Some(format!("  {m}")),
        };
        match (failure, listed) {
            (None, false) => {
                passed += 1;
                println!("PASS {name}");
            }
            (None, true) => {
                println!("PASS {name} (but listed as known failure)");
                problems.push(format!(
                    "{name}: passes now: remove {name} from known-failures.txt"
                ));
            }
            (Some(_), true) => {
                known_fail += 1;
                println!("known failure {name}");
            }
            (Some(d), false) => {
                println!("FAIL {name}\n{d}");
                problems.push(format!("{name}: output differs from real PS2 (unlisted)"));
            }
        }
    }
    for k in &known {
        if !results.iter().any(|(n, _)| n == k) {
            println!("note: known-failures.txt lists {k}, which was not found in the build");
        }
    }
    println!("ps2autotests: {passed} passed, {known_fail} known failures");
    assert!(
        problems.is_empty(),
        "ps2autotests:\n{}",
        problems.join("\n")
    );
}

#[cfg(test)]
mod norm_tests {
    use super::normalise;

    #[test]
    fn inf_and_hex_float() {
        assert_eq!(
            normalise("  abs 7f800000/+inf: 7f800000/+inf"),
            "  abs 7f800000/<F>: 7f800000/<F>\n"
        );
        assert_eq!(
            normalise("5eadbeef/+6259853398707798888.20"),
            "5eadbeef/<F>\n"
        );
        assert_eq!(normalise("3f800000/1.000000 x"), "3f800000/<F> x\n");
    }

    #[test]
    fn nan_inf_words() {
        assert_eq!(normalise("result = nan"), "result = NaN\n");
        assert_eq!(normalise("a -INF b"), "a NaN b\n");
        assert_eq!(normalise("info banana"), "info banana\n");
    }

    #[test]
    fn hex_word_untouched() {
        assert_eq!(normalise("deadbeef 12345678/x"), "deadbeef 12345678/x\n");
        assert_eq!(normalise("xdeadbeef/1.5"), "xdeadbeef/1.5\n");
        assert_eq!(normalise("deadbeef/12"), "deadbeef/12\n");
    }

    #[test]
    fn code_address_lines() {
        assert_eq!(
            normalise("jalr: non-ra: 001003f8"),
            "jalr: non-ra: <code address>\n"
        );
        assert_eq!(
            normalise("jalr: non-ra: 0010037"),
            "jalr: non-ra: 0010037\n"
        );
        assert_eq!(
            normalise("jalr: ra order: 00000002"),
            "jalr: ra order: 00000002\n"
        );
    }

    #[test]
    fn line_endings() {
        assert_eq!(normalise("a\r\nb\r\n\r\n\r\n"), "a\nb\n");
        assert_eq!(normalise(""), "\n");
    }
}
