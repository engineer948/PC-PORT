// SPDX-License-Identifier: GPL-3.0-or-later
//! `pc-port diverge`: a correct small program has no divergence (exit 0);
//! invalid options are errors (exit 1).

use pc_port_arch_mips::isa::{encode, AluImm, Br2, Op, Shift};
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_X};
use std::process::Command;

fn addiu(rt: u8, rs: u8, v: i16) -> Op {
    Op::AluImm {
        op: AluImm::Addiu,
        rt,
        rs,
        imm: v as u16,
    }
}

/// Counts to 50 in a loop, then `Exit(0)`.
fn elf() -> Vec<u8> {
    let nop = Op::Shift {
        op: Shift::Sll,
        rd: 0,
        rt: 0,
        sa: 0,
    };
    let ops = [
        addiu(8, 0, 0),
        addiu(9, 0, 50),
        addiu(8, 8, 1),
        Op::Br2 {
            op: Br2::Bne,
            rs: 8,
            rt: 9,
            off: -2,
        },
        nop,
        addiu(4, 0, 0),
        addiu(3, 0, 4),
        Op::Syscall { code: 0 },
    ];
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    build_elf32(0x0010_0000, &[(0x0010_0000, &code, PF_R | PF_X)], &[])
}

fn run(args: &[&str]) -> (std::process::Output, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.elf");
    std::fs::write(&path, elf()).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_pc-port"))
        .arg("--json")
        .arg("diverge")
        .arg(&path)
        .args(args)
        .output()
        .unwrap();
    (out, dir)
}

#[test]
fn clean_program_exits_zero() {
    if let Err(e) = pc_port_difftest::cc::find_c_compiler(None) {
        eprintln!("skipping: no C compiler ({e})");
        return;
    }
    let (out, _d) = run(&[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["checks"].as_u64().unwrap() > 0, "{v}");
    assert!(v["divergence"].is_null(), "{v}");
    assert_eq!(v["outcome"], "exited 0");
}

#[test]
fn invalid_options_fail() {
    let (out, _d) = run(&["--every", "0"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("every"));
    let (out, _d) = run(&["--max-steps", "9999999999999"]);
    assert!(!out.status.success());
}
