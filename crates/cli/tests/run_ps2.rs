// SPDX-License-Identifier: GPL-3.0-or-later
//! `pc-port run`: a hand-built ELF prints (with a terminal escape that must be
//! neutralised) and exits; the exit code and JSON report are checked.

use pc_port_arch_mips::isa::{encode, AluImm, Op};
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use std::path::PathBuf;
use std::process::Command;

fn li(rt: u8, v: u16) -> Op {
    Op::AluImm {
        op: AluImm::Addiu,
        rt,
        rs: 0,
        imm: v,
    }
}

fn elf(exit_status: u16) -> Vec<u8> {
    let ops = [
        Op::Lui { rt: 4, imm: 0x0020 }, // a0 = data
        li(5, 7),                       // a1 = 7
        Op::Lui { rt: 3, imm: 0x5043 },
        Op::AluImm {
            op: AluImm::Ori,
            rt: 3,
            rs: 3,
            imm: 0x5054,
        },
        Op::Syscall { code: 0 },
        li(3, 0x43), // unimplemented
        Op::Syscall { code: 0 },
        li(4, exit_status),
        li(3, 4), // Exit
        Op::Syscall { code: 0 },
    ];
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    build_elf32(
        0x0010_0000,
        &[
            (0x0010_0000, &code, PF_R | PF_X),
            (0x0020_0000, b"hi\x1b[2J\n", PF_R | PF_W),
        ],
        &[],
    )
}

fn run(elf: &[u8], json: bool) -> std::process::Output {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.elf");
    std::fs::write(&path, elf).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_pc-port"));
    if json {
        c.arg("--json");
    }
    c.arg("run").arg(&path).output().unwrap()
}

#[test]
fn run_prints_escaped_output_and_exit_code() {
    let o = run(&elf(0), false);
    assert!(o.status.success(), "{o:?}");
    assert_eq!(String::from_utf8_lossy(&o.stdout), "hi\\x1b[2J\n");
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("exited with status 0"), "{err}");
    assert!(err.contains("unimplemented syscall 67"), "{err}");

    let o = run(&elf(3), true);
    assert_eq!(o.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["outcome"], "exited with status 3");
    assert_eq!(v["stdout"]["untrusted"], true);
    assert_eq!(v["unimplemented_syscalls"][0]["syscall"], 67);
}

/// `cargo test` does not produce staticlib artifacts, so build `pcport_rt`
/// with cargo (same profile; cargo releases its lock before running tests)
/// and take the library path from cargo's JSON messages — never derive it
/// from the test binary's location (cargo's directory layout changes).
///
/// Built once per test binary: several tests here need the library, and
/// concurrent `cargo build` runs could relink it while another test is
/// already using it ("libpcport_rt.a not found" on macOS CI, 2026-12-01).
fn build_rt_lib() -> PathBuf {
    static LIB: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    LIB.get_or_init(build_rt_lib_once).clone()
}

fn build_rt_lib_once() -> PathBuf {
    let mut cmd = Command::new(env!("CARGO"));
    cmd.args([
        "build",
        "-p",
        "pc-port-port-rt",
        "--message-format=json-render-diagnostics",
    ])
    .current_dir(env!("CARGO_MANIFEST_DIR"))
    .stderr(std::process::Stdio::inherit());
    if !cfg!(debug_assertions) {
        cmd.arg("--release");
    }
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "building pcport_rt failed");
    let name = pc_port_runtime_ps2::native::rt_lib_name();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if v["reason"] != "compiler-artifact" {
            continue;
        }
        for f in v["filenames"].as_array().into_iter().flatten() {
            let p = PathBuf::from(f.as_str().unwrap_or_default());
            if p.file_name().is_some_and(|n| n == name) {
                return p;
            }
        }
    }
    panic!("cargo reported no {name} artifact");
}

#[test]
fn build_produces_a_native_port_with_the_same_behaviour() {
    let rt_lib = build_rt_lib();
    let dir = tempfile::tempdir().unwrap();
    let elf_path = dir.path().join("t.elf");
    std::fs::write(&elf_path, elf(5)).unwrap();
    let out = dir.path().join("t-port");
    let o = Command::new(env!("CARGO_BIN_EXE_pc-port"))
        .args(["--json", "build"])
        .arg(&elf_path)
        .arg("-o")
        .arg(&out)
        .arg("--rt-lib")
        .arg(&rt_lib)
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let exe = v["executable"].as_str().unwrap().to_string();
    assert!(v["functions"].as_u64().unwrap() >= 1);
    let n = Command::new(&exe).output().unwrap();
    assert_eq!(n.status.code(), Some(5));
    assert_eq!(n.stdout, b"hi\x1b[2J\n");
    assert!(String::from_utf8_lossy(&n.stderr).contains("unimplemented syscall 67"));
}

#[test]
fn self_test_passes() {
    let rt_lib = build_rt_lib();
    let o = Command::new(env!("CARGO_BIN_EXE_pc-port"))
        .arg("self-test")
        .arg("--rt-lib")
        .arg(&rt_lib)
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
    assert!(String::from_utf8_lossy(&o.stdout).contains("self-test ok"));
}

/// Code reachable only through a computed jump runs in the interpreter and
/// its pc lands in `<port>.fallback.txt`; the next `pc-port build` reads that
/// log, lifts the code, and the rebuilt port no longer falls back.
#[test]
fn fallback_log_feeds_the_next_build() {
    let target: u32 = 0x0010_0000 + 4 * 5;
    let ops = [
        Op::Lui {
            rt: 25,
            imm: (target >> 16) as u16,
        },
        Op::AluImm {
            op: AluImm::Ori,
            rt: 25,
            rs: 25,
            imm: (target & 0xffff) as u16,
        },
        Op::Jr { rs: 25 },
        li(0, 0),
        Op::Break { code: 0 },
        li(4, 7), // 5: only reachable through jr
        li(3, 4),
        Op::Syscall { code: 0 },
    ];
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let elf = build_elf32(0x0010_0000, &[(0x0010_0000, &code, PF_R | PF_X)], &[]);
    let rt_lib = build_rt_lib();
    let dir = tempfile::tempdir().unwrap();
    let elf_path = dir.path().join("j.elf");
    std::fs::write(&elf_path, elf).unwrap();
    let out = dir.path().join("j-port");
    let build = || {
        let o = Command::new(env!("CARGO_BIN_EXE_pc-port"))
            .args(["--json", "build"])
            .arg(&elf_path)
            .arg("-o")
            .arg(&out)
            .arg("--rt-lib")
            .arg(&rt_lib)
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        let exe = v["executable"].as_str().unwrap().to_string();
        let r = Command::new(&exe).output().unwrap();
        assert_eq!(r.status.code(), Some(7));
        (v, String::from_utf8_lossy(&r.stderr).into_owned())
    };
    let (v1, err1) = build();
    assert_eq!(v1["known_entries"], 0);
    assert!(
        err1.contains("interpreter fallback at pc 0x00100014"),
        "{err1}"
    );
    let log = std::fs::read_to_string(dir.path().join("j-port.fallback.txt")).unwrap();
    assert_eq!(log, "0x00100014\n");
    let (v2, err2) = build();
    assert_eq!(v2["known_entries"], 1);
    assert!(!err2.contains("interpreter fallback"), "{err2}");
}

/// `pc-port disasm` lists instructions from any address; `run --json` reports
/// the pc where the program stopped.
#[test]
fn disasm_any_address_and_stop_pc() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.elf");
    std::fs::write(&path, elf(0)).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_pc-port"))
        .args(["--json", "disasm"])
        .arg(&path)
        .args(["0x100012", "--count", "2"]) // misaligned → rounded down
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v[0]["addr"], "0x00100010");
    assert_eq!(v[0]["text"], "syscall");
    assert_eq!(v[1]["text"], "addiu v1, zero, 67");
    let o = run(&elf(0), true);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["pc"], "0x00100024"); // the Exit syscall
}

/// `--window` without a display server must be a clean error, not a panic.
#[cfg(target_os = "linux")]
#[test]
fn window_without_display_is_a_clean_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.elf");
    std::fs::write(&path, elf(0)).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_pc-port"))
        .arg("run")
        .arg(&path)
        .arg("--window")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success(), "{o:?}");
    assert!(err.contains("--window"), "{err}");
    assert!(!err.contains("panicked"), "{err}");
}

#[test]
fn window_rejects_trace_pc() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.elf");
    std::fs::write(&path, elf(0)).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_pc-port"))
        .args(["run"])
        .arg(&path)
        .args(["--window", "--trace-pc", "0x100000"])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success(), "{o:?}");
    assert!(
        err.contains("--trace-pc") && err.contains("--window"),
        "{err}"
    );
}

#[test]
fn pad_script_headless() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.elf");
    std::fs::write(&path, elf(0)).unwrap();
    let go = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_pc-port"))
            .arg("run")
            .arg(&path)
            .args(args)
            .output()
            .unwrap()
    };
    let ok = go(&["--pad-script", "1:cross,6:none"]);
    assert!(ok.status.success(), "{ok:?}");
    let bad = go(&["--pad-script", "nonsense"]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("--pad-script"));
    let both = go(&["--pad-script", "1:cross", "--trace-pc", "0x100000"]);
    assert!(!both.status.success());
    assert!(String::from_utf8_lossy(&both.stderr).contains("--pad-script"));
}

fn wav_data_size(path: &std::path::Path) -> u32 {
    let w = std::fs::read(path).unwrap();
    assert_eq!(&w[0..4], b"RIFF");
    assert_eq!(&w[8..16], b"WAVEfmt ");
    assert_eq!(&w[36..40], b"data");
    let data = u32::from_le_bytes(w[40..44].try_into().unwrap());
    assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()), 36 + data);
    assert_eq!(w.len(), 44 + data as usize);
    assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 48000);
    assert_eq!(u32::from_le_bytes(w[28..32].try_into().unwrap()), 192000);
    data
}

#[test]
fn audio_out_writes_a_valid_wav() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.elf");
    let wav = dir.path().join("o.wav");
    std::fs::write(&path, elf(0)).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_pc-port"))
        .arg("--json")
        .arg("run")
        .arg(&path)
        .arg("--audio-out")
        .arg(&wav)
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let info = v["audio"].as_str().unwrap();
    let frames: u64 = info.split(' ').next().unwrap().parse().unwrap();
    let data = wav_data_size(&wav);
    assert_eq!(data % 4, 0);
    assert_eq!(u64::from(data), 4 * frames, "{info}");
}

/// An endless loop with a step budget that is not a multiple of the 10M chunk:
/// the chunks must add up to exactly the budget, and silence is captured.
#[test]
fn audio_out_chunks_sum_to_max_steps() {
    let code: Vec<u8> = [0x1000_ffffu32, 0]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect();
    let img = build_elf32(0x0010_0000, &[(0x0010_0000, &code, PF_R | PF_X)], &[]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.elf");
    let wav = dir.path().join("o.wav");
    std::fs::write(&path, img).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_pc-port"))
        .arg("--json")
        .arg("run")
        .arg(&path)
        .args(["--max-steps", "25000000", "--audio-out"])
        .arg(&wav)
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["steps"], 25_000_000, "{v}");
    assert_eq!(wav_data_size(&wav) % 4, 0);
}
