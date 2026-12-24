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

/// Guest that turns on GS display circuit 1 (a 64x16 PSMCT32 frame) and then
/// loops forever, so it reaches VSyncs and has a frame to capture.
fn display_loop_elf() -> Vec<u8> {
    let ops = [
        Op::Lui { rt: 8, imm: 0x1200 }, // t0 = GS privileged registers
        li(9, 1),
        Op::AluImm {
            op: AluImm::Ori,
            rt: 10,
            rs: 0,
            imm: 0xF03F,
        },
    ];
    let mut words: Vec<u32> = ops.iter().map(encode).collect();
    words.push(0xAD09_0000); // sw t1, 0(t0)     PMODE: EN1
    words.push(0xAD0A_0084); // sw t2, 0x84(t0)  DISPLAY1 high: DW=63, DH=15
    words.push(0x1000_ffff); // b .
    words.push(0);
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    build_elf32(0x0010_0000, &[(0x0010_0000, &code, PF_R | PF_X)], &[])
}

fn loop_elf() -> Vec<u8> {
    let code: Vec<u8> = [0x1000_ffffu32, 0]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect();
    build_elf32(0x0010_0000, &[(0x0010_0000, &code, PF_R | PF_X)], &[])
}

fn run_json(elf: &[u8], dir: &std::path::Path, args: &[&str]) -> (bool, serde_json::Value, String) {
    let path = dir.join("g.elf");
    std::fs::write(&path, elf).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_pc-port"))
        .arg("--json")
        .arg("run")
        .arg(&path)
        .args(args)
        .output()
        .unwrap();
    let v = serde_json::from_slice(&o.stdout).unwrap_or(serde_json::Value::Null);
    (
        o.status.success(),
        v,
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

#[test]
fn frame_at_writes_pngs_and_stop_at_vsync_stops_early() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.png"), dir.path().join("b.png"));
    let spec = format!("1:{},3:{}", a.display(), b.display());
    let (_, v, err) = run_json(
        &display_loop_elf(),
        dir.path(),
        &[
            "--max-steps",
            "60000000",
            "--frame-at",
            &spec,
            "--stop-at-vsync",
            "3",
        ],
    );
    assert!(!v.is_null(), "{err}");
    let frames = v["frames_at"].as_array().unwrap();
    assert_eq!(frames.len(), 2, "{v}");
    assert_eq!(frames[0]["vsync"], 1);
    assert_eq!(frames[1]["vsync"], 3);
    assert_eq!(
        (frames[0]["width"].as_u64(), frames[0]["height"].as_u64()),
        (Some(64), Some(16))
    );
    for p in [&a, &b] {
        assert_eq!(&std::fs::read(p).unwrap()[1..4], b"PNG");
    }
    let stopped = v["stopped_at_vsync"].as_u64().unwrap();
    // A busy loop sees every VSync, so the run stops exactly at 3.
    assert_eq!(stopped, 3, "{v}");
    assert_eq!(v["vblanks"], 3, "{v}");
    assert_eq!(frames[1]["taken_at_vsync"], 3, "{v}");
    assert!(v["vblanks"].as_u64().unwrap() >= 3);
    assert!(v["steps"].as_u64().unwrap() < 60_000_000, "{v}");
    assert!(v["outcome"].as_str().unwrap().contains("step limit"));
}

#[test]
fn frame_at_without_a_frame_records_a_note() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.png");
    let spec = format!("1:{}", a.display());
    let (_, v, err) = run_json(
        &loop_elf(),
        dir.path(),
        &["--max-steps", "12000000", "--frame-at", &spec],
    );
    assert!(!v.is_null(), "{err}");
    assert!(v["frames_at"].as_array().unwrap().is_empty());
    assert!(v["capture_notes"][0]
        .as_str()
        .unwrap()
        .contains("no frame yet"));
    assert!(!a.exists());
}

#[test]
fn frame_at_run_equals_plain_run() {
    let dir = tempfile::tempdir().unwrap();
    let (fa, fb) = (dir.path().join("plain.png"), dir.path().join("cap.png"));
    let cap = dir.path().join("c.png");
    let spec = format!("2:{}", cap.display());
    let elf = display_loop_elf();
    let (_, p, e1) = run_json(
        &elf,
        dir.path(),
        &["--max-steps", "17000003", "--frame", fa.to_str().unwrap()],
    );
    let (_, c, e2) = run_json(
        &elf,
        dir.path(),
        &[
            "--max-steps",
            "17000003",
            "--frame",
            fb.to_str().unwrap(),
            "--frame-at",
            &spec,
        ],
    );
    assert!(!p.is_null() && !c.is_null(), "{e1} {e2}");
    assert_eq!(p["steps"], c["steps"]);
    assert_eq!(p["vblanks"], c["vblanks"]);
    assert_eq!(p["pc"], c["pc"]);
    assert_eq!(std::fs::read(&fa).unwrap(), std::fs::read(&fb).unwrap());
    assert_eq!(c["frames_at"].as_array().unwrap().len(), 1);
}

#[test]
fn frame_at_works_with_audio_out() {
    let dir = tempfile::tempdir().unwrap();
    let (a, wav) = (dir.path().join("a.png"), dir.path().join("o.wav"));
    let spec = format!("1:{}", a.display());
    let (ok, v, err) = run_json(
        &display_loop_elf(),
        dir.path(),
        &[
            "--max-steps",
            "12000000",
            "--frame-at",
            &spec,
            "--audio-out",
            wav.to_str().unwrap(),
        ],
    );
    let _ = ok; // a step-limit run exits with 1
    assert!(!v.is_null(), "{err}");
    assert_eq!(v["steps"], 12_000_000);
    assert_eq!(v["frames_at"].as_array().unwrap().len(), 1);
    assert_eq!(wav_data_size(&wav) % 4, 0);
}

#[test]
fn capture_flag_errors() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &["--frame-at", "x"][..],
        &["--frame-at", "2:a.png,1:b.png"],
        &["--stop-at-vsync", "0"],
        &["--frame-at", "1:a.png", "--trace-pc", "0x100000"],
        &["--stop-at-vsync", "1", "--trace-pc", "0x100000"],
    ] {
        let (ok, _, err) = run_json(&loop_elf(), dir.path(), args);
        assert!(!ok, "{args:?}");
        assert!(
            err.contains("--frame-at") || err.contains("--stop-at-vsync"),
            "{err}"
        );
    }
}

/// Guest that draws through GIF DMA (flat sprite, Gouraud triangle, blended
/// sprite), shows the 64x32 PSMCT32 frame on display circuit 1 and loops.
fn gif_scene_elf() -> Vec<u8> {
    use pc_port_arch_mips::isa::Mem;
    const CODE: u32 = 0x0010_0000;
    const DATA: u32 = 0x0020_0000;
    let mut ops: Vec<Op> = Vec::new();
    let li = |ops: &mut Vec<Op>, rt: u8, v: u32| {
        ops.push(Op::Lui {
            rt,
            imm: (v >> 16) as u16,
        });
        ops.push(Op::AluImm {
            op: AluImm::Ori,
            rt,
            rs: rt,
            imm: v as u16,
        });
    };
    let store = |ops: &mut Vec<Op>, addr: u32, v: u32| {
        li(ops, 9, addr);
        li(ops, 10, v);
        ops.push(Op::Mem {
            op: Mem::Sw,
            rt: 10,
            base: 9,
            imm: 0,
        });
    };
    store(&mut ops, 0x1000_A010, DATA); // GIF DMA MADR
    store(&mut ops, 0x1000_A020, 14); // QWC
    store(&mut ops, 0x1000_A000, 0x101); // CHCR: STR | DIR
    store(&mut ops, 0x1200_0000, 1); // PMODE: EN1
    store(&mut ops, 0x1200_0084, 0x1F << 12 | 0x3F); // DISPLAY1 high: DW 63, DH 31
    let mut words: Vec<u32> = ops.iter().map(encode).collect();
    words.push(0x1000_ffff); // b .
    words.push(0);
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let mut data = vec![0u8; 0x1000];
    let mut at = 0;
    let mut q = |lo: u64, hi: u64| {
        data[at..at + 8].copy_from_slice(&lo.to_le_bytes());
        data[at + 8..at + 16].copy_from_slice(&hi.to_le_bytes());
        at += 16;
    };
    let xy = |x: u64, y: u64| (x << 4) | (y << 4) << 16;
    q(13 | 1 << 15 | 1 << 60, 0xE); // GIFtag: 13 loops of A+D
    q(1 << 16, 0x4C); // FRAME_1: FBW 1 (64 px), PSMCT32
    q(63 << 16 | 31 << 48, 0x40); // SCISSOR_1
    q(6, 0x00); // PRIM sprite
    q(0x8000_40C0, 0x01); // RGBAQ
    q(xy(2, 2), 0x05);
    q(xy(40, 20), 0x05);
    q(4 | 1 << 3, 0x00); // PRIM triangle, Gouraud
    q(0x80FF_0000, 0x01);
    q(xy(10, 30), 0x05);
    q(0x8000_FF00, 0x01);
    q(xy(60, 4), 0x05);
    q(0x8000_00FF, 0x01);
    q(xy(30, 31), 0x05);
    // (13 loops: FRAME, SCISSOR, PRIM, RGBAQ, XYZ2 ×2, PRIM, RGBAQ/XYZ2 ×3)
    build_elf32(
        CODE,
        &[(CODE, &code, PF_R | PF_X), (DATA, &data, PF_R | PF_W)],
        &[],
    )
}

#[test]
fn vulkan_renderer_draws_the_same_frame_as_software() {
    let dir = tempfile::tempdir().unwrap();
    let (sw, hw) = (dir.path().join("sw.png"), dir.path().join("hw.png"));
    let elf = gif_scene_elf();
    // A step-limit stop exits with a failure code; the frame is written.
    let (_, v, err) = run_json(
        &elf,
        dir.path(),
        &["--max-steps", "6000000", "--frame", sw.to_str().unwrap()],
    );
    assert_eq!(v["gs"]["prims_drawn"], 2, "{v} {err}");
    let (_, v, err) = run_json(
        &elf,
        dir.path(),
        &[
            "--max-steps",
            "6000000",
            "--renderer",
            "vulkan",
            "--frame",
            hw.to_str().unwrap(),
        ],
    );
    assert_eq!(v["gs"]["prims_drawn"], 2, "{v} {err}");
    if err.contains("renderer vulkan: unavailable") {
        assert_ne!(
            std::env::var("PCPORT_REQUIRE_VULKAN").as_deref(),
            Ok("1"),
            "Vulkan required: {err}"
        );
        eprintln!("skipped: {err}");
        return;
    }
    assert!(err.contains("renderer: vulkan on"), "{err}");
    assert!(err.contains("2 primitives drawn on the GPU"), "{err}");
    let (a, b) = (std::fs::read(&sw).unwrap(), std::fs::read(&hw).unwrap());
    assert_eq!(a, b, "frames differ");
    // The scene is not empty (the sprite colour is in the PNG data).
    assert!(a.len() > 200, "{}", a.len());
}

#[test]
fn vulkan_renderer_flag_checks() {
    let dir = tempfile::tempdir().unwrap();
    let (ok, _, err) = run_json(
        &loop_elf(),
        dir.path(),
        &["--max-steps", "1000", "--renderer", "gpu"],
    );
    assert!(!ok && err.contains("software"), "{err}");
    let (ok, _, err) = run_json(
        &loop_elf(),
        dir.path(),
        &[
            "--max-steps",
            "1000",
            "--renderer",
            "vulkan",
            "--trace-pc",
            "0x100000",
        ],
    );
    assert!(!ok && err.contains("--trace-pc"), "{err}");
}

#[test]
fn native_flag_errors() {
    let dir = tempfile::tempdir().unwrap();
    for (args, needle) in [
        (&["--native-rebuild"][..], "--native"),
        (&["--native-dir", "x"], "--native"),
        (&["--native-learn"], "--native"),
        (&["--cc", "clang"], "--native"),
        (&["--native", "--trace-pc", "0x100000"], "--trace-pc"),
    ] {
        let (ok, _, err) = run_json(&elf(0), dir.path(), args);
        assert!(!ok, "{args:?}");
        assert!(err.contains(needle), "{args:?}: {err}");
    }
}

#[test]
fn native_run_matches_interpreter() {
    let dir = tempfile::tempdir().unwrap();
    let ndir = dir.path().join("nat");
    let (ok0, v0, e0) = run_json(&elf(3), dir.path(), &[]);
    assert!(!v0.is_null(), "{e0}");
    assert_eq!(v0["native"], false);
    let (ok1, v1, e1) = run_json(
        &elf(3),
        dir.path(),
        &["--native", "--native-dir", ndir.to_str().unwrap()],
    );
    assert!(!v1.is_null(), "{e1}");
    assert!(v1["native"].is_boolean(), "{e1}");
    if v1["native"] == false {
        assert!(e1.contains("native: off"), "{e1}");
    }
    assert_eq!(ok0, ok1);
    assert_eq!(v0["outcome"], v1["outcome"]);
    assert_eq!(v0["stdout"], v1["stdout"]);
}

#[test]
fn native_run_uses_library() {
    let dir = tempfile::tempdir().unwrap();
    let ndir = dir.path().join("nat");
    let (_, v, e) = run_json(
        &elf(3),
        dir.path(),
        &["--native", "--native-dir", ndir.to_str().unwrap()],
    );
    assert_eq!(v["native"], true, "{e}");
    assert_eq!(v["outcome"], "exited with status 3");
    // Learning (D86) is opt-in: a plain --native run writes no entries file.
    let learned: Vec<_> = std::fs::read_dir(&ndir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".entries.txt"))
        .collect();
    assert!(learned.is_empty(), "{learned:?}");
}

// ---- D91: disc images ------------------------------------------------------

fn cnf(boot: &str) -> Vec<u8> {
    format!("{boot}\r\nVER = 1.00\r\nVMODE = NTSC\r\n").into_bytes()
}

fn run_args(path: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_pc-port"))
        .arg("run")
        .arg(path)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn run_with_cd_image_works_and_bad_cd_is_a_clear_error() {
    let dir = tempfile::tempdir().unwrap();
    let elf_path = dir.path().join("t.elf");
    std::fs::write(&elf_path, elf(0)).unwrap();
    let iso = dir.path().join("d.iso");
    std::fs::write(
        &iso,
        pc_port_runtime_ps2::iso9660::build(&[("A.TXT", b"a")]),
    )
    .unwrap();
    let o = run_args(&elf_path, &["--cd", iso.to_str().unwrap()]);
    assert!(o.status.success(), "{o:?}");
    assert_eq!(String::from_utf8_lossy(&o.stdout), "hi\\x1b[2J\n");

    let missing = dir.path().join("nope.iso");
    let o = run_args(&elf_path, &["--cd", missing.to_str().unwrap()]);
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("--cd") && err.contains("nope.iso"), "{err}");

    let junk = dir.path().join("junk.iso");
    std::fs::write(&junk, vec![7u8; 100_000]).unwrap();
    let o = run_args(&elf_path, &["--cd", junk.to_str().unwrap()]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("not an ISO 9660"));
}

#[test]
fn run_boots_the_elf_named_by_system_cnf() {
    let dir = tempfile::tempdir().unwrap();
    let direct = run(&elf(3), true);
    let iso = dir.path().join("game.iso");
    let image = |boot: &str| {
        pc_port_runtime_ps2::iso9660::build(&[
            ("SYSTEM.CNF", &cnf(boot)),
            ("GAME/MAIN.ELF", &elf(3)),
        ])
    };
    for boot in [
        "BOOT2 = cdrom0:\\GAME\\MAIN.ELF;1",
        "BOOT2=cdrom0:\\GAME\\MAIN.ELF",
    ] {
        std::fs::write(&iso, image(boot)).unwrap();
        let o = Command::new(env!("CARGO_BIN_EXE_pc-port"))
            .args(["--json", "run"])
            .arg(&iso)
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(1), "{o:?}");
        let a: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        let b: serde_json::Value = serde_json::from_slice(&direct.stdout).unwrap();
        assert_eq!(a["outcome"], "exited with status 3");
        for k in ["outcome", "stdout", "unimplemented_syscalls", "steps"] {
            assert_eq!(a[k], b[k], "{k}");
        }
        assert!(String::from_utf8_lossy(&o.stderr).contains("disc: booting"));
    }
    // Plain output equals the direct run too.
    let o = run_args(&iso, &[]);
    assert_eq!(String::from_utf8_lossy(&o.stdout), "hi\\x1b[2J\n");

    // Errors.
    let bad = |files: &[(&str, &[u8])], needle: &str| {
        std::fs::write(&iso, pc_port_runtime_ps2::iso9660::build(files)).unwrap();
        let o = run_args(&iso, &[]);
        assert!(!o.status.success());
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert!(err.contains(needle), "{err}");
        assert!(!err.contains('\x1b'), "{err:?}");
    };
    bad(&[("A.TXT", b"x")], "no SYSTEM.CNF");
    let ps1 = cnf("BOOT = cdrom:\\SLUS_000.01;1");
    bad(&[("SYSTEM.CNF", &ps1)], "not a PS2 disc");
    let missing = cnf("BOOT2 = cdrom0:\\GAME\\NOPE.ELF;1");
    bad(&[("SYSTEM.CNF", &missing)], "not on the disc");
    let wrong_case = cnf("BOOT2 = cdrom0:\\game\\main.elf;1");
    bad(
        &[("SYSTEM.CNF", &wrong_case), ("GAME/MAIN.ELF", &elf(0))],
        "not on the disc",
    );
    let hostile = cnf("BOOT2 = cdrom0:\\\u{1b}[2JX.ELF;1");
    bad(&[("SYSTEM.CNF", &hostile)], "plain text");
    let not_elf = cnf("BOOT2 = cdrom0:\\A.TXT;1");
    bad(&[("SYSTEM.CNF", &not_elf), ("A.TXT", b"text")], "");
}

/// A disc boot with `--native` builds from a copy of the boot ELF in the
/// native folder (D116); `--cd` next to a disc image still conflicts.
#[test]
fn disc_with_native_builds_from_the_boot_elf_and_cd_with_disc_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let iso = dir.path().join("game.iso");
    let c = cnf("BOOT2 = cdrom0:\\MAIN.ELF;1");
    std::fs::write(
        &iso,
        pc_port_runtime_ps2::iso9660::build(&[("SYSTEM.CNF", &c), ("MAIN.ELF", &elf(0))]),
    )
    .unwrap();
    let o = run_args(&iso, &["--native"]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let copy = dir.path().join("pcport-native").join("game.boot.elf");
    assert_eq!(std::fs::read(&copy).unwrap(), elf(0));
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("native: on") || err.contains("native: off"),
        "{err}"
    );
    let o = run_args(&iso, &["--cd", iso.to_str().unwrap()]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("disc image already"));
}
