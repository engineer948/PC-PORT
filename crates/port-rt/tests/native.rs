// SPDX-License-Identifier: GPL-3.0-or-later
//! Native build vs interpreter: the same hand-built ELFs must give the same
//! debug output and exit status when lifted to C, linked with the
//! `pcport_rt` static library (built here with cargo) and run natively.

use pc_port_arch_mips::isa::{encode, Alu3, AluImm, Br2, Mem, Op, Shift};
use pc_port_core::{CodeImage, Loader};
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use pc_port_platform_ps2::Elf32Loader;
use pc_port_runtime_ps2::hle::{SYS_EXIT, SYS_PCPORT_DEBUG_PRINT};
use pc_port_runtime_ps2::native::{build_executable, EXIT_TRAP};
use pc_port_runtime_ps2::{Machine, Outcome};
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

const CODE: u32 = 0x0010_0000;
const DATA: u32 = 0x0020_0000;
const ZERO: u8 = 0;
const V0: u8 = 2;
const V1: u8 = 3;
const A0: u8 = 4;
const A1: u8 = 5;
const T0: u8 = 8;
const T1: u8 = 9;
const T9: u8 = 25;
const RA: u8 = 31;

fn imm(op: AluImm, rt: u8, rs: u8, imm: i16) -> Op {
    Op::AluImm {
        op,
        rt,
        rs,
        imm: imm as u16,
    }
}
fn li(rt: u8, v: i16) -> Op {
    imm(AluImm::Addiu, rt, ZERO, v)
}
fn addu(rd: u8, rs: u8, rt: u8) -> Op {
    Op::Alu3 {
        op: Alu3::Addu,
        rd,
        rs,
        rt,
    }
}
fn beq0(off: i16) -> Op {
    Op::Br2 {
        op: Br2::Beq,
        rs: ZERO,
        rt: ZERO,
        off,
    }
}
fn jal(addr: u32) -> Op {
    Op::J {
        link: true,
        index: (addr >> 2) & 0x03ff_ffff,
    }
}
const NOP: Op = Op::Shift {
    op: Shift::Sll,
    rd: 0,
    rt: 0,
    sa: 0,
};
const SYSCALL: Op = Op::Syscall { code: 0 };

fn set_v1(num: i32) -> [Op; 2] {
    [
        Op::Lui {
            rt: V1,
            imm: (num as u32 >> 16) as u16,
        },
        imm(AluImm::Ori, V1, V1, (num as u32 & 0xffff) as u16 as i16),
    ]
}
fn exit_with(reg: u8) -> [Op; 3] {
    [addu(A0, reg, ZERO), li(V1, SYS_EXIT as i16), SYSCALL]
}

fn image(ops: &[Op], data: &[u8]) -> CodeImage {
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let mut segs: Vec<(u32, &[u8], u32)> = vec![(CODE, &code, PF_R | PF_X)];
    if !data.is_empty() {
        segs.push((DATA, data, PF_R | PF_W));
    }
    Elf32Loader
        .load(&build_elf32(CODE, &segs, &[]))
        .expect("load")
}

struct Native {
    code: i32,
    stdout: Vec<u8>,
    stderr: String,
}

/// `cargo test` does not produce staticlib artifacts, so build `pcport_rt`
/// with cargo (same profile; cargo releases its lock before running tests)
/// and take the library path from cargo's JSON messages — never derive it
/// from the test binary's location (cargo's directory layout changes).
fn build_rt_lib() -> PathBuf {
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

fn rt_lib() -> &'static PathBuf {
    static LIB: OnceLock<PathBuf> = OnceLock::new();
    LIB.get_or_init(build_rt_lib)
}

fn run_native(img: &CodeImage) -> Native {
    let dir = tempfile::tempdir().unwrap();
    let (exe, _) = build_executable(img, dir.path(), "port", None, rt_lib(), &Default::default())
        .expect("build");
    let o = Command::new(&exe).output().expect("run native");
    Native {
        code: o.status.code().expect("exit code"),
        stdout: o.stdout,
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
    }
}

/// Native and interpreter agree on output and exit status.
fn assert_same(img: CodeImage, want_status: i32) -> Native {
    let n = run_native(&img);
    let r = Machine::new(img).unwrap().run_interp(1_000_000);
    assert_eq!(r.outcome, Outcome::Exited(want_status));
    assert_eq!(n.code, want_status & 0xff, "native stderr: {}", n.stderr);
    assert_eq!(n.stdout, r.stdout);
    n
}

#[test]
fn loop_print_store_and_exit() {
    let mut ops = vec![
        li(T0, 0),
        li(T1, 10),
        addu(T0, T0, T1),
        imm(AluImm::Addiu, T1, T1, -1),
        Op::Br2 {
            op: Br2::Bne,
            rs: T1,
            rt: ZERO,
            off: -3,
        },
        NOP,
        Op::Lui {
            rt: A0,
            imm: 0x0020,
        },
        Op::Mem {
            op: Mem::Sw,
            rt: T0,
            base: A0,
            imm: 0x10,
        },
        li(A1, 7),
    ];
    ops.extend(set_v1(SYS_PCPORT_DEBUG_PRINT));
    ops.extend([SYSCALL, li(V1, 0x43), SYSCALL]);
    ops.extend(exit_with(T0));
    let n = assert_same(image(&ops, b"hello\r\n"), 55);
    assert_eq!(n.stdout, b"hello\r\n");
    assert!(
        n.stderr.contains("unimplemented syscall 67"),
        "{}",
        n.stderr
    );
}

/// Calls and returns: main calls f twice (`jal`, `jr ra`), sums the results.
#[test]
fn calls_and_returns() {
    let f = CODE + 4 * 9;
    let ops = vec![
        jal(f), // 0
        NOP,
        addu(T0, V0, ZERO), // 2: return site
        jal(f),
        NOP,
        addu(T0, T0, V0), // 5: return site
        addu(A0, T0, ZERO),
        li(V1, SYS_EXIT as i16),
        SYSCALL,
        li(V0, 42), // 9: f
        Op::Jr { rs: RA },
        NOP,
    ];
    assert_same(image(&ops, &[]), 84);
}

/// A syscall in a taken branch's delay slot resumes at the branch target.
#[test]
fn syscall_in_delay_slot() {
    let ops = vec![
        li(V1, 0x41),
        beq0(2), // → index 4
        SYSCALL,
        Op::Break { code: 0 },
        li(T0, 7),
        li(V1, SYS_EXIT as i16),
        addu(A0, T0, ZERO),
        SYSCALL,
    ];
    assert_same(image(&ops, &[]), 7);
}

fn jump_to(addr: u32) -> [Op; 4] {
    [
        Op::Lui {
            rt: T9,
            imm: (addr >> 16) as u16,
        },
        imm(AluImm::Ori, T9, T9, (addr & 0xffff) as i16),
        Op::Jr { rs: T9 },
        NOP,
    ]
}

/// Computed jumps to addresses that are no function entry run in the
/// interpreter fallback. `f` is lifted (main calls it statically). The
/// interpreted region calls `f`, so control returns to native code; `f`
/// returns to a site that discovery never saw (it lies in code reachable only
/// through the computed jump), so a second, separate fallback starts there.
/// Two fallbacks prove that control really went back to native code.
#[test]
fn computed_jumps_run_in_interpreter_fallback() {
    let f = CODE + 4 * 15;
    let mut ops = vec![jal(f), NOP]; // 0: native call
    ops.extend(jump_to(CODE + 4 * 7)); // 2..=5
    ops.push(Op::Break { code: 0 }); // 6
    ops.extend([li(T0, 9), jal(f), NOP]); // 7: interpreted → native f
    ops.push(addu(T0, T0, V0)); // 10: undiscovered return site → interpreter
    ops.extend(exit_with(T0)); // 11..=13
    ops.push(Op::Break { code: 0 }); // 14
    ops.extend([li(V0, 33), Op::Jr { rs: RA }, NOP]); // 15: f
    let n = assert_same(image(&ops, &[]), 42);
    let lines: Vec<&str> = n
        .stderr
        .lines()
        .filter(|l| l.contains("interpreter fallback at pc"))
        .collect();
    assert_eq!(lines.len(), 2, "{}", n.stderr);
    assert!(lines[0].ends_with("0x0010001c"), "{}", n.stderr);
    assert!(lines[1].ends_with("0x00100028"), "{}", n.stderr);
}

#[test]
fn fatal_trap_is_reported() {
    let n = run_native(&image(&[NOP, Op::Break { code: 0 }], &[]));
    assert_eq!(n.code, EXIT_TRAP);
    assert!(
        n.stderr.contains("trap 0x9 at pc 0x00100004"),
        "{}",
        n.stderr
    );
}

#[test]
fn self_test_program_matches_natively() {
    use pc_port_runtime_ps2::native::{self_test_image, SELF_TEST_OUTPUT, SELF_TEST_STATUS};
    let n = assert_same(self_test_image(), SELF_TEST_STATUS);
    assert_eq!(n.stdout, SELF_TEST_OUTPUT);
    assert!(n.stderr.contains("interpreter fallback"), "{}", n.stderr);
}
