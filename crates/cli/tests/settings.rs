// SPDX-License-Identifier: GPL-3.0-or-later
//! Port settings and `--scale` (D79), end to end through `pc-port run`.

use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_X};
use std::path::Path;
use std::process::{Command, Output};

/// Guest that turns on GS display circuit 1 (64x16) and loops forever.
fn display_elf() -> Vec<u8> {
    let words: [u32; 8] = [
        0x3C08_1200, // lui t0, 0x1200
        0x2409_0001, // addiu t1, zero, 1
        0x340A_F03F, // ori t2, zero, 0xF03F
        0xAD09_0000, // sw t1, 0(t0)     PMODE: EN1
        0xAD0A_0084, // sw t2, 0x84(t0)  DISPLAY1: DW=63, DH=15
        0x1000_ffff, // b .
        0,
        0,
    ];
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    build_elf32(0x0010_0000, &[(0x0010_0000, &code, PF_R | PF_X)], &[])
}

fn pc_port(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pc-port"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

fn setup() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("g.elf"), display_elf()).unwrap();
    dir
}

/// Runs the guest to its second VSync and returns (PNG size, stderr).
fn run_frame(dir: &Path, extra: &[&str]) -> ((u32, u32), String) {
    let png = dir.join("out.png");
    let _ = std::fs::remove_file(&png);
    let mut args = vec![
        "run",
        "g.elf",
        "--max-steps",
        "3000000",
        "--frame",
        "out.png",
    ];
    args.extend_from_slice(extra);
    let o = pc_port(dir, &args);
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(o.status.success() || png.exists(), "{err}");
    let b = std::fs::read(&png).unwrap_or_default();
    assert!(b.len() > 24, "no PNG written: {err}");
    let be = |i: usize| u32::from_be_bytes(b[i..i + 4].try_into().unwrap());
    ((be(16), be(20)), err)
}

#[test]
fn scale_flag_and_settings_file_scale_the_frame() {
    let dir = setup();
    let d = dir.path();
    assert_eq!(run_frame(d, &[]).0, (64, 16));
    let (size, err) = run_frame(d, &["--scale", "2"]);
    assert_eq!(size, (128, 32), "{err}");
    assert_eq!(run_frame(d, &["--scale", "4"]).0, (256, 64));
    assert!(!err.contains("settings:"), "{err}");

    // The file next to the ELF applies; --scale overrides it for one run.
    let file = d.join("pc-port-settings.txt");
    std::fs::write(&file, "# test\nscale = 2\n").unwrap();
    let (size, err) = run_frame(d, &[]);
    assert_eq!(size, (128, 32), "{err}");
    assert!(err.contains("settings: "), "{err}");
    assert_eq!(run_frame(d, &["--scale", "1"]).0, (64, 16));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "# test\nscale = 2\n",
        "--scale must not write the file"
    );

    // --settings picks another file.
    let other = d.join("other.txt");
    std::fs::write(&other, "scale = 4\n").unwrap();
    assert_eq!(run_frame(d, &["--settings", "other.txt"]).0, (256, 64));
}

#[test]
fn invalid_settings_and_scale_fail() {
    let dir = setup();
    let d = dir.path();
    std::fs::write(d.join("pc-port-settings.txt"), "scale = 2\n\nfoo = 1\n").unwrap();
    let o = pc_port(d, &["run", "g.elf", "--max-steps", "1000"]);
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("line 3: unknown setting `foo`"), "{err}");
    assert!(err.contains("pc-port-settings.txt"), "{err}");

    std::fs::remove_file(d.join("pc-port-settings.txt")).unwrap();
    let o = pc_port(d, &["run", "g.elf", "--scale", "3"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("--scale"));
    let o = pc_port(
        d,
        &["run", "g.elf", "--scale", "2", "--trace-pc", "0x100000"],
    );
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("--trace-pc"));
}

#[test]
fn settings_subcommand_prints_a_parseable_default_file() {
    let dir = setup();
    let o = pc_port(dir.path(), &["settings"]);
    assert!(o.status.success());
    let text = String::from_utf8(o.stdout).unwrap();
    assert!(text.contains("scale = 1"), "{text}");
    // Saved as the settings file, it runs and keeps the original look.
    std::fs::write(dir.path().join("pc-port-settings.txt"), &text).unwrap();
    assert_eq!(run_frame(dir.path(), &[]).0, (64, 16));
}
