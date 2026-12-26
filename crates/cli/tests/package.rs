// SPDX-License-Identifier: GPL-3.0-or-later
//! `pc-port package` and the launcher mode (D98), end to end through the
//! binary. Native-on cases skip when no working C compiler is installed.

use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_X};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Guest that exits with status 3 (so `run` finishes by itself).
fn elf() -> Vec<u8> {
    use pc_port_arch_mips::isa::{encode, AluImm, Op};
    let li = |rt, v| Op::AluImm {
        op: AluImm::Addiu,
        rt,
        rs: 0,
        imm: v,
    };
    let ops = [li(4, 3), li(3, 4), Op::Syscall { code: 0 }];
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    build_elf32(0x0010_0000, &[(0x0010_0000, &code, PF_R | PF_X)], &[])
}

fn pc_port(dir: &Path, args: &[&str]) -> Output {
    // Bare starts would open the port builder window on Windows/macOS (D98).
    Command::new(env!("CARGO_BIN_EXE_pc-port"))
        .current_dir(dir)
        .env("PCPORT_NO_GUI", "1")
        .args(args)
        .output()
        .unwrap()
}

/// Runs a freshly copied executable. On Linux a child forked by a parallel
/// test may still hold the copy's write descriptor ("Text file busy").
fn output_retrying(c: &mut Command) -> Output {
    for _ in 0..50 {
        match c.output() {
            Err(e) if e.raw_os_error() == Some(26) && cfg!(target_os = "linux") => {
                std::thread::sleep(std::time::Duration::from_millis(20))
            }
            r => return r.unwrap(),
        }
    }
    c.output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn setup() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let game = dir.path().join("g.elf");
    std::fs::write(&game, elf()).unwrap();
    (dir, game)
}

fn package_json(dir: &Path, args: &[&str]) -> (Output, serde_json::Value) {
    let mut a = vec!["--json", "package"];
    a.extend_from_slice(args);
    let o = pc_port(dir, &a);
    let v = serde_json::from_slice(&o.stdout).unwrap_or(serde_json::Value::Null);
    (o, v)
}

#[test]
fn package_without_native_writes_the_folder() {
    let (dir, game) = setup();
    let out = dir.path().join("pkg");
    let (o, v) = package_json(
        dir.path(),
        &[
            game.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--no-native",
            "--scale",
            "2",
            "--renderer",
            "vulkan",
            "--cd-timing",
            "instant",
            "--name",
            "Test Game",
        ],
    );
    assert!(o.status.success(), "{}", text(&o.stderr));
    assert_eq!(v["mode"], "interpreter");
    assert_eq!(v["name"], "Test Game");
    assert_eq!(v["game"], "game/g.elf");
    assert_eq!(v["kind"], "elf");
    assert!(out.join("game/g.elf").is_file());
    let exe = if cfg!(windows) {
        "Test Game.exe"
    } else {
        "Test Game"
    };
    assert!(out.join(exe).is_file());
    assert_eq!(out.join("Test Game.desktop").is_file(), !cfg!(windows));
    assert!(out.join("Test Game.app/Contents/Info.plist").is_file());
    let manifest = std::fs::read_to_string(out.join("pc-port-package.txt")).unwrap();
    assert!(manifest.contains("native = off") && manifest.contains("complete = yes"));
    let settings = std::fs::read_to_string(out.join("pc-port-settings.txt")).unwrap();
    for want in [
        "scale = 2",
        "renderer = vulkan",
        "cd_timing = instant",
        "native = off",
    ] {
        assert!(settings.contains(want), "{want}\n{settings}");
    }
    // The packaged settings file is accepted by `run` (flags still win).
    let o = pc_port(
        dir.path(),
        &[
            "--json",
            "run",
            out.join("game/g.elf").to_str().unwrap(),
            "--settings",
            out.join("pc-port-settings.txt").to_str().unwrap(),
            "--renderer",
            "software",
        ],
    );
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stderr));
    let r: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(r["outcome"], "exited with status 3");
    assert_eq!(r["native"], false);
}

#[test]
fn package_refuses_a_foreign_non_empty_folder() {
    let (dir, game) = setup();
    let out = dir.path().join("pkg");
    std::fs::create_dir(&out).unwrap();
    std::fs::write(out.join("mine.txt"), "precious").unwrap();
    let o = pc_port(
        dir.path(),
        &[
            "package",
            game.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--no-native",
        ],
    );
    assert_eq!(o.status.code(), Some(2));
    assert!(text(&o.stderr).contains("not empty"), "{}", text(&o.stderr));
    assert_eq!(
        std::fs::read_to_string(out.join("mine.txt")).unwrap(),
        "precious"
    );
    assert!(!out.join("pc-port-package.txt").exists());
}

#[test]
fn package_rejects_bad_input() {
    let (dir, game) = setup();
    let out = dir.path().join("pkg");
    let junk = dir.path().join("junk.elf");
    std::fs::write(&junk, b"not an elf at all").unwrap();
    for args in [
        vec![junk.to_str().unwrap(), "--no-native"],
        vec![game.to_str().unwrap(), "--scale", "3"],
        vec![game.to_str().unwrap(), "--name", "../x"],
        vec![game.to_str().unwrap(), "--native", "--no-native"],
    ] {
        let mut a = vec!["package"];
        a.extend(args.iter().copied());
        a.extend(["--out", out.to_str().unwrap()]);
        let o = pc_port(dir.path(), &a);
        assert!(!o.status.success(), "{args:?}");
        assert!(!out.join("pc-port-package.txt").exists(), "{args:?}");
    }
}

#[test]
fn package_with_native_runs_from_the_package_cache() {
    let (dir, game) = setup();
    let out = dir.path().join("pkg");
    let (o, v) = package_json(
        dir.path(),
        &[game.to_str().unwrap(), "--out", out.to_str().unwrap()],
    );
    assert!(o.status.success(), "{}", text(&o.stderr));
    if v["mode"] != "native" {
        // No (working) C compiler here: the package must say why.
        eprintln!("skipping native part: {}", v["native_note"]);
        assert!(v["native_note"].is_string());
        return;
    }
    assert!(out.join(v["native_library"].as_str().unwrap()).is_file());
    // Starting the way the launcher does reuses the packaged library.
    let o = pc_port(
        dir.path(),
        &[
            "--json",
            "run",
            out.join("game/g.elf").to_str().unwrap(),
            "--settings",
            out.join("pc-port-settings.txt").to_str().unwrap(),
            "--native-dir",
            out.join("pcport-native").to_str().unwrap(),
        ],
    );
    let err = text(&o.stderr);
    let r: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_default();
    assert_eq!(r["native"], true, "{err}");
    assert!(err.contains("native: using cached"), "{err}");
    // `--no-native` wins over `native = on` in the settings file.
    let o = pc_port(
        dir.path(),
        &[
            "--json",
            "run",
            out.join("game/g.elf").to_str().unwrap(),
            "--settings",
            out.join("pc-port-settings.txt").to_str().unwrap(),
            "--no-native",
        ],
    );
    let r: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_default();
    assert_eq!(r["native"], false, "{}", text(&o.stderr));
    assert_eq!(r["outcome"], "exited with status 3");
}

#[test]
fn native_sub_flags_need_native_code() {
    let (dir, game) = setup();
    let o = pc_port(
        dir.path(),
        &[
            "run",
            game.to_str().unwrap(),
            "--native-dir",
            dir.path().join("n").to_str().unwrap(),
        ],
    );
    assert!(!o.status.success());
    assert!(text(&o.stderr).contains("--native"), "{}", text(&o.stderr));
}

#[test]
fn settings_file_values_are_validated_by_run() {
    let (dir, game) = setup();
    let s = dir.path().join("s.txt");
    for bad in ["renderer = gpu", "native = maybe", "cd_timing = fast"] {
        std::fs::write(&s, format!("{bad}\n")).unwrap();
        let o = pc_port(
            dir.path(),
            &[
                "run",
                game.to_str().unwrap(),
                "--settings",
                s.to_str().unwrap(),
            ],
        );
        assert_eq!(o.status.code(), Some(2), "{bad}");
        assert!(text(&o.stderr).contains("line 1"), "{}", text(&o.stderr));
    }
    // The printed default settings file lists the new keys.
    let o = pc_port(dir.path(), &["settings"]);
    let t = text(&o.stdout);
    for k in ["renderer = software", "native = off", "cd_timing = real"] {
        assert!(t.contains(k), "{k}\n{t}");
    }
}

#[test]
fn no_arguments_without_a_package_prints_the_usage() {
    let dir = tempfile::tempdir().unwrap();
    let o = pc_port(dir.path(), &[]);
    assert_eq!(o.status.code(), Some(2));
    assert!(text(&o.stderr).contains("Usage"), "{}", text(&o.stderr));
}

/// A package whose manifest is hostile must be refused by the launcher.
/// The executable is a copy of pc-port in a temp folder.
#[test]
fn launcher_refuses_a_hostile_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir
        .path()
        .join(format!("pcp{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_pc-port"), &exe).unwrap();
    let mf = dir.path().join("pc-port-package.txt");
    std::fs::write(
        &mf,
        "format = 1\nname = x\nkind = elf\ngame = ../../etc/passwd\nsettings = s.txt\n\
         saves = saves\nnative = off\nnative_dir = n\ncomplete = yes\n",
    )
    .unwrap();
    let o = output_retrying(Command::new(&exe).env("PCPORT_NO_GUI", "1"));
    assert_eq!(o.status.code(), Some(2));
    let e = text(&o.stderr);
    assert!(
        e.contains("pc-port-package.txt") && e.contains("`game`"),
        "{e}"
    );
    assert!(!dir.path().join("saves").exists());
}

/// Without a display the launcher gets as far as opening the window, which
/// proves it found the package, its settings and its save folder.
#[cfg(target_os = "linux")]
#[test]
fn launcher_starts_the_packaged_game() {
    let (dir, game) = setup();
    let out = dir.path().join("pkg");
    let o = pc_port(
        dir.path(),
        &[
            "package",
            game.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--no-native",
        ],
    );
    assert!(o.status.success(), "{}", text(&o.stderr));
    let o = Command::new(out.join("g"))
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .output()
        .unwrap();
    let e = text(&o.stderr);
    assert!(e.contains("pc-port-settings.txt"), "{e}");
    assert!(e.contains("--window"), "{e}");
    assert!(out.join("saves").is_dir());
}

/// `pc-port play <dir>` (the port builder's Play button) refuses a folder
/// without a package and starts a package like its launcher does.
#[test]
fn play_starts_a_package_folder() {
    let (dir, game) = setup();
    let o = pc_port(dir.path(), &["play", dir.path().to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(2));
    assert!(
        text(&o.stderr).contains("not a PC-PORT game folder"),
        "{}",
        text(&o.stderr)
    );
    let out = dir.path().join("pkg");
    let o = pc_port(
        dir.path(),
        &[
            "package",
            game.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--no-native",
        ],
    );
    assert!(o.status.success(), "{}", text(&o.stderr));
    if !cfg!(target_os = "linux") {
        return; // elsewhere a window could open
    }
    let o = Command::new(env!("CARGO_BIN_EXE_pc-port"))
        .args(["play", out.to_str().unwrap()])
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .output()
        .unwrap();
    let e = text(&o.stderr);
    assert!(
        e.contains("pc-port-settings.txt") && e.contains("--window"),
        "{e}"
    );
    assert!(out.join("saves").is_dir());
}

/// A disc image package builds native code from the disc's boot ELF (D116):
/// the copy sits in the package's native folder, next to the library.
#[test]
fn disc_package_builds_native_code_from_the_boot_elf() {
    let dir = tempfile::tempdir().unwrap();
    let iso = dir.path().join("game.iso");
    std::fs::write(
        &iso,
        pc_port_runtime_ps2::iso9660::build(&[
            ("SYSTEM.CNF", b"BOOT2 = cdrom0:\\MAIN.ELF;1\r\n"),
            ("MAIN.ELF", &elf()),
        ]),
    )
    .unwrap();
    let out = dir.path().join("pkg");
    let (o, v) = package_json(
        dir.path(),
        &[iso.to_str().unwrap(), "--out", out.to_str().unwrap()],
    );
    assert!(o.status.success(), "{}", text(&o.stderr));
    assert_eq!(v["kind"], "disc");
    if v["mode"] != "native" {
        eprintln!("skipping native part: {}", v["native_note"]);
        return;
    }
    let copy = out.join("pcport-native").join("game.boot.elf");
    assert_eq!(std::fs::read(&copy).unwrap(), elf());
    assert!(out.join(v["native_library"].as_str().unwrap()).is_file());
}
