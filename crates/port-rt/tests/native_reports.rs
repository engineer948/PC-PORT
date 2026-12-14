// SPDX-License-Identifier: GPL-3.0-or-later
//! Native == interpreter run reports (D83): guest programs that use devices
//! and interrupts from lifted code — GIF DMA kicked by native stores, a
//! VSync handler polled by a native loop, GS CSR polling — must give the
//! same `report_lines` (outcome, VSyncs, GS prims, DMA counts, thread
//! switches) as `pc-port run`.

use pc_port_arch_mips::isa::{encode, Alu3, AluImm, Br2, Mem, Op, Shift};
use pc_port_core::{CodeImage, Loader};
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use pc_port_platform_ps2::Elf32Loader;
use pc_port_runtime_ps2::hle::SYS_EXIT;
use pc_port_runtime_ps2::native::build_executable;
use pc_port_runtime_ps2::{report_lines, Machine, Outcome, RunReport};
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

const CODE: u32 = 0x0010_0000;
const DATA: u32 = 0x0020_0000;
const ZERO: u8 = 0;
const V1: u8 = 3;
const A0: u8 = 4;
const A1: u8 = 5;
const A2: u8 = 6;
const A3: u8 = 7;
const T0: u8 = 8;
const T1: u8 = 9;
const T2: u8 = 10;
const T3: u8 = 11;
const T4: u8 = 12;
const S0: u8 = 16;
const RA: u8 = 31;
const NOP: Op = Op::Shift {
    op: Shift::Sll,
    rd: 0,
    rt: 0,
    sa: 0,
};
const SYSCALL: Op = Op::Syscall { code: 0 };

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
fn la(rt: u8, a: u32) -> [Op; 2] {
    [
        Op::Lui {
            rt,
            imm: (a >> 16) as u16,
        },
        imm(AluImm::Ori, rt, rt, (a & 0xffff) as u16 as i16),
    ]
}
fn lw(rt: u8, base: u8, off: i16) -> Op {
    Op::Mem {
        op: Mem::Lw,
        rt,
        base,
        imm: off,
    }
}
fn sw(rt: u8, base: u8, off: i16) -> Op {
    Op::Mem {
        op: Mem::Sw,
        rt,
        base,
        imm: off,
    }
}
fn syscall(num: i32) -> [Op; 2] {
    [li(V1, num as i16), SYSCALL]
}
fn exit_with(reg: u8) -> Vec<Op> {
    let mut v = vec![Op::Alu3 {
        op: Alu3::Addu,
        rd: A0,
        rs: reg,
        rt: ZERO,
    }];
    v.extend(syscall(SYS_EXIT));
    v
}
/// Branch from instruction index `at` to index `to`.
fn br(op: Br2, rs: u8, rt: u8, at: usize, to: usize) -> Op {
    Op::Br2 {
        op,
        rs,
        rt,
        off: to as i16 - at as i16 - 1,
    }
}

fn image(ops: &[Op], data: &[u8]) -> CodeImage {
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let segs: Vec<(u32, &[u8], u32)> = vec![(CODE, &code, PF_R | PF_X), (DATA, data, PF_R | PF_W)];
    Elf32Loader
        .load(&build_elf32(CODE, &segs, &[]))
        .expect("load")
}

/// See `tests/native.rs`: build `pcport_rt` with cargo, path from its JSON.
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

/// Runs `img` in the interpreter and as a native port; asserts both reports
/// agree and returns the interpreter's.
fn assert_same_report(img: CodeImage) -> RunReport {
    let dir = tempfile::tempdir().unwrap();
    let (exe, _) = build_executable(
        &img,
        dir.path(),
        "port",
        None,
        rt_lib(),
        &Default::default(),
    )
    .expect("build");
    let report = dir.path().join("report.txt");
    let o = Command::new(&exe)
        .env("PCPORT_REPORT", &report)
        .output()
        .expect("run native");
    let native = std::fs::read_to_string(&report).unwrap_or_else(|e| {
        panic!(
            "no report ({e}); status {:?}, stderr: {}",
            o.status,
            String::from_utf8_lossy(&o.stderr)
        )
    });
    let r = Machine::new(img).unwrap().run_interp(100_000_000);
    assert_eq!(native, report_lines(&r), "native vs interpreter");
    if let Outcome::Exited(s) = r.outcome {
        assert_eq!(o.status.code(), Some(s & 0xff));
    }
    r
}

fn put_q(data: &mut [u8], at: usize, lo: u64, hi: u64) {
    data[at..at + 8].copy_from_slice(&lo.to_le_bytes());
    data[at + 8..at + 16].copy_from_slice(&hi.to_le_bytes());
}

/// Native stores kick a GIF DMA transfer (sprite packet); the program reads
/// CHCR back and exits with STR + 10 (10 = transfer finished).
#[test]
fn gif_dma_from_native_code() {
    let mut data = vec![0u8; 0x200];
    put_q(&mut data, 0x100, 6 | 1 << 15 | 1 << 60, 0xE); // GIFtag: 6 × A+D
    let regs: [(u64, u64); 5] = [
        (0x4C, 1 << 16),
        (0x40, 63 << 16 | 31 << 48),
        (0x00, 6),
        (0x01, 0x00FF_00FF),
        (0x05, (8 << 4) | (4 << 4) << 16),
    ];
    for (i, (r, v)) in regs.iter().enumerate() {
        put_q(&mut data, 0x110 + 16 * i, *v, *r);
    }
    put_q(&mut data, 0x160, (16 << 4) | (8 << 4) << 16, 0x05);
    let mut ops = Vec::new();
    ops.extend(la(T0, 0x1000_A000)); // GIF channel (ch 2) CHCR
    ops.extend(la(T1, DATA + 0x100));
    ops.push(sw(T1, T0, 0x10)); // MADR
    ops.push(li(T1, 7));
    ops.push(sw(T1, T0, 0x20)); // QWC
    ops.push(li(T1, 0x101));
    ops.push(sw(T1, T0, 0)); // CHCR: STR, normal mode, from memory
    ops.push(lw(T2, T0, 0));
    ops.push(Op::Shift {
        op: Shift::Srl,
        rd: T2,
        rt: T2,
        sa: 8,
    });
    ops.push(imm(AluImm::Addiu, T2, T2, 10));
    ops.extend(exit_with(T2));
    let r = assert_same_report(image(&ops, &data));
    assert_eq!(r.outcome, Outcome::Exited(10));
    assert_eq!(r.gs_prims, 1);
    assert_eq!(r.dma_qwords[2], 7);
}

/// A VSync handler counts in RAM; a native loop polls the counter (it has no
/// device access, so only the loop exit at the back edge lets the runtime
/// deliver the interrupt) and exits after 3 VSyncs.
#[test]
fn vsync_handler_polled_by_a_native_loop() {
    let handler = CODE + 4 * 32;
    let mut ops = Vec::new();
    ops.push(li(A0, 2)); // VBLANK_S
    ops.extend(la(A1, handler));
    ops.push(li(A2, 0));
    ops.push(li(A3, 0));
    ops.extend(syscall(0x10)); // AddIntcHandler
    ops.push(li(A0, 2));
    ops.extend(syscall(0x14)); // EnableIntc
    ops.extend(la(T0, DATA));
    let top = ops.len();
    ops.push(lw(T1, T0, 0));
    ops.push(imm(AluImm::Sltiu, T2, T1, 3));
    ops.push(br(Br2::Bne, T2, ZERO, ops.len(), top));
    ops.push(NOP);
    ops.extend(exit_with(T1));
    assert!(ops.len() <= 32);
    ops.resize(32, NOP);
    // handler: counter += 1
    ops.extend(la(T3, DATA));
    ops.push(lw(T4, T3, 0));
    ops.push(imm(AluImm::Addiu, T4, T4, 1));
    ops.push(sw(T4, T3, 0));
    ops.push(Op::Jr { rs: RA });
    ops.push(NOP);
    let r = assert_same_report(image(&ops, &[0u8; 16]));
    assert_eq!(r.outcome, Outcome::Exited(3));
    assert_eq!(r.vblanks, 3);
}

/// A native loop polls GS CSR.VSINT through the device bus, acknowledges it
/// and exits after 4 VSyncs.
#[test]
fn gs_csr_vsync_polling_in_native_code() {
    let mut ops = Vec::new();
    ops.extend(la(T0, 0x1200_1000)); // GS CSR
    ops.push(li(S0, 0));
    let top = ops.len();
    ops.push(lw(T1, T0, 0));
    ops.push(imm(AluImm::Andi, T1, T1, 8)); // VSINT
    ops.push(br(Br2::Beq, T1, ZERO, ops.len(), top));
    ops.push(NOP);
    ops.push(li(T1, 8));
    ops.push(sw(T1, T0, 0)); // write 1 to clear VSINT
    ops.push(imm(AluImm::Addiu, S0, S0, 1));
    ops.push(imm(AluImm::Sltiu, T2, S0, 4));
    ops.push(br(Br2::Bne, T2, ZERO, ops.len(), top));
    ops.push(NOP);
    ops.extend(exit_with(S0));
    let r = assert_same_report(image(&ops, &[0u8; 16]));
    assert_eq!(r.outcome, Outcome::Exited(4));
    assert_eq!(r.vblanks, 4);
}
