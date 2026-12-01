// SPDX-License-Identifier: GPL-3.0-or-later
//! `pc-port run`: a hand-built ELF prints (with a terminal escape that must be
//! neutralised) and exits; the exit code and JSON report are checked.

use pc_port_arch_mips::isa::{encode, AluImm, Op};
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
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
        li(3, 0x40), // unimplemented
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
    assert!(err.contains("unimplemented syscall 64"), "{err}");

    let o = run(&elf(3), true);
    assert_eq!(o.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["outcome"], "exited with status 3");
    assert_eq!(v["stdout"]["untrusted"], true);
    assert_eq!(v["unimplemented_syscalls"][0]["syscall"], 64);
}

/// `cargo test` does not build staticlibs; build `pcport_rt` next to the
/// pc-port binary (where `pc-port build` looks for it).
fn ensure_rt_lib() {
    let bin = std::path::PathBuf::from(env!("CARGO_BIN_EXE_pc-port"));
    let mut cmd = Command::new(env!("CARGO"));
    cmd.args(["build", "-p", "pc-port-port-rt"])
        .current_dir(env!("CARGO_MANIFEST_DIR"));
    if bin
        .parent()
        .unwrap()
        .file_name()
        .is_some_and(|n| n == "release")
    {
        cmd.arg("--release");
    }
    assert!(cmd.status().unwrap().success());
}

#[test]
fn build_produces_a_native_port_with_the_same_behaviour() {
    ensure_rt_lib();
    let dir = tempfile::tempdir().unwrap();
    let elf_path = dir.path().join("t.elf");
    std::fs::write(&elf_path, elf(5)).unwrap();
    let out = dir.path().join("t-port");
    let o = Command::new(env!("CARGO_BIN_EXE_pc-port"))
        .args(["--json", "build"])
        .arg(&elf_path)
        .arg("-o")
        .arg(&out)
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let exe = v["executable"].as_str().unwrap().to_string();
    assert!(v["functions"].as_u64().unwrap() >= 1);
    let n = Command::new(&exe).output().unwrap();
    assert_eq!(n.status.code(), Some(5));
    assert_eq!(n.stdout, b"hi\x1b[2J\n");
    assert!(String::from_utf8_lossy(&n.stderr).contains("unimplemented syscall 64"));
}
