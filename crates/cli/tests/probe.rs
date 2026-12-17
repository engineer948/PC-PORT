// SPDX-License-Identifier: GPL-3.0-or-later
//! `pc-port probe` and `pc-port disasm` (D90): both go through `mcp::tools`.

use pc_port_arch_mips::isa::{encode, AluImm, Br2, Mem, Op, Shift};
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use std::process::{Command, Output};

const BASE: u32 = 0x0010_0000;

fn li(rt: u8, v: u16) -> Op {
    Op::AluImm {
        op: AluImm::Addiu,
        rt,
        rs: 0,
        imm: v,
    }
}

fn nop() -> Op {
    Op::Shift {
        op: Shift::Sll,
        rd: 0,
        rt: 0,
        sa: 0,
    }
}

fn elf(ops: &[Op]) -> Vec<u8> {
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let mut data = vec![0u8; 0x200];
    data[..2].copy_from_slice(b"hi");
    build_elf32(
        BASE,
        &[
            (BASE, &code, PF_R | PF_X),
            (0x0020_0000, &data, PF_R | PF_W),
        ],
        &[],
    )
}

/// Prints "hi", stores 0x12345678 at 0x200100 and calls `Exit(5)`.
fn printing_elf() -> Vec<u8> {
    elf(&[
        Op::Lui { rt: 4, imm: 0x0020 }, // a0 = data
        li(5, 2),                       // a1 = 2 bytes
        Op::Lui { rt: 3, imm: 0x5043 },
        Op::AluImm {
            op: AluImm::Ori,
            rt: 3,
            rs: 3,
            imm: 0x5054,
        }, // v1 = debug print
        Op::Syscall { code: 0 },
        Op::Lui { rt: 8, imm: 0x1234 },
        Op::AluImm {
            op: AluImm::Ori,
            rt: 8,
            rs: 8,
            imm: 0x5678,
        },
        Op::Lui { rt: 9, imm: 0x0020 },
        Op::Mem {
            op: Mem::Sw,
            rt: 8,
            base: 9,
            imm: 0x100,
        },
        li(4, 5),
        li(3, 4), // Exit
        Op::Syscall { code: 0 },
    ])
}

/// `addiu v0, zero, 1` then an endless loop.
fn loop_elf() -> Vec<u8> {
    elf(&[
        li(2, 1),
        Op::Br2 {
            op: Br2::Beq,
            rs: 0,
            rt: 0,
            off: -1,
        },
        nop(),
    ])
}

fn pc_port(elf: &[u8], args: &[&str]) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.elf");
    std::fs::write(&path, elf).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_pc-port"));
    c.arg("--json").arg(args[0]).arg(&path).args(&args[1..]);
    c.output().unwrap()
}

fn ok_json(o: &Output) -> serde_json::Value {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    serde_json::from_slice(&o.stdout).unwrap()
}

fn probe(elf: &[u8], args: &[&str]) -> serde_json::Value {
    let mut a = vec!["probe"];
    a.extend_from_slice(args);
    ok_json(&pc_port(elf, &a))
}

fn assert_clean_error(o: &Output) {
    assert_eq!(o.status.code(), Some(2), "{o:?}");
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.starts_with("error:"), "{err}");
    assert!(!err.contains("panicked"), "{err}");
}

#[test]
fn probe_exit_stdout_and_peek() {
    let v = probe(&printing_elf(), &["--peek", "0x200100,0x200000"]);
    assert_eq!(v["outcome"], "exited 5");
    assert!(v["steps"].as_u64().unwrap() > 0);
    assert_eq!(v["stdout_tail"]["untrusted"], true);
    assert!(v["stdout_tail"]["text"].as_str().unwrap().contains("hi"));
    let last = v["peeks"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["words"][0]["value"], "0x12345678");
}

#[test]
fn probe_text_mode() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.elf");
    std::fs::write(&path, printing_elf()).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_pc-port"))
        .args(["probe"])
        .arg(&path)
        .args(["--peek", "0x200100"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
    let t = String::from_utf8_lossy(&o.stdout);
    assert!(t.starts_with("exited 5:"), "{t}");
    assert!(t.contains("0x12345678"), "{t}");
    assert!(t.contains("guest output (tail): hi"), "{t}");
}

#[test]
fn probe_step_limit_and_vsync_stop() {
    let v = probe(&loop_elf(), &["--max-steps", "5000"]);
    assert_eq!(v["outcome"], "step limit");
    assert_eq!(v["steps"], 5000);
    let v = probe(&loop_elf(), &["--stop-at-vsync", "2"]);
    assert!(
        v["outcome"]
            .as_str()
            .unwrap()
            .starts_with("stopped at VSync"),
        "{v}"
    );
}

#[test]
fn probe_bad_options_are_errors() {
    for args in [
        &["--frame-at", "5,5"][..],
        &["--max-steps", "0"],
        &["--max-seconds", "601"],
    ] {
        let mut a = vec!["probe"];
        a.extend_from_slice(args);
        assert_clean_error(&pc_port(&loop_elf(), &a));
    }
    let peeks = (0..65)
        .map(|i| format!("{:#x}", 0x200000 + 4 * i))
        .collect::<Vec<_>>()
        .join(",");
    assert_clean_error(&pc_port(&loop_elf(), &["probe", "--peek", &peeks]));
}

#[test]
fn probe_pc_histogram_finds_the_loop() {
    let v = probe(
        &loop_elf(),
        &["--pc-histogram-from", "0", "--max-steps", "5000000"],
    );
    assert!(v["pc_samples"].as_u64().unwrap() > 0, "{v}");
    // The loop is the branch at 0x100004 and its delay slot at 0x100008.
    let top = v["pc_histogram"][0]["addr"].as_str().unwrap();
    assert!(top == "0x100004" || top == "0x100008", "{top}");
}

#[test]
fn disasm_known_word_and_limits() {
    let o = pc_port(&loop_elf(), &["disasm", "0x100000", "--count", "2"]);
    let v = ok_json(&o);
    assert_eq!(v[0]["addr"], "0x00100000");
    assert_eq!(v[0]["word"], "0x24020001");
    assert!(v[0]["text"].as_str().unwrap().contains("addiu"), "{v}");

    assert_clean_error(&pc_port(
        &loop_elf(),
        &["disasm", "0x100000", "--count", "4097"],
    ));
    assert_clean_error(&pc_port(
        &loop_elf(),
        &["disasm", "0x100000", "--count", "0"],
    ));

    // Past the loaded image: fewer lines than asked (here: none).
    let v = ok_json(&pc_port(
        &loop_elf(),
        &["disasm", "0x300000", "--count", "4"],
    ));
    assert_eq!(v.as_array().unwrap().len(), 0);
    let v = ok_json(&pc_port(
        &loop_elf(),
        &["disasm", "0x100008", "--count", "16"],
    ));
    let n = v.as_array().unwrap().len();
    assert!((1..16).contains(&n), "{n}");
}
