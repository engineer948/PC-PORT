// SPDX-License-Identifier: GPL-3.0-or-later
//! `Session::set_profile` (D77): a guest that draws a GS sprite through GIF
//! DMA, calls a syscall and runs past a VSync, with and without the profile.

use pc_port_arch_mips::isa::{encode, AluImm, Br2, Mem, Op, Shift};
use pc_port_core::Loader;
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use pc_port_platform_ps2::Elf32Loader;
use pc_port_runtime_ps2::hle::{SYS_EXIT, SYS_PCPORT_DEBUG_PRINT};
use pc_port_runtime_ps2::{Machine, Outcome, RunReport, Session};
use std::time::Duration;

const CODE: u32 = 0x0010_0000;
const DATA: u32 = 0x0020_0000;
const GIF_DMA: u32 = 0x1000_A000;
const NOP: Op = Op::Shift {
    op: Shift::Sll,
    rd: 0,
    rt: 0,
    sa: 0,
};

fn li(ops: &mut Vec<Op>, rt: u8, v: u32) {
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
}

fn store(ops: &mut Vec<Op>, addr: u32, v: u32) {
    li(ops, 9, addr);
    li(ops, 10, v);
    ops.push(Op::Mem {
        op: Mem::Sw,
        rt: 10,
        base: 9,
        imm: 0,
    });
}

fn machine() -> Machine {
    let mut ops = Vec::new();
    store(&mut ops, GIF_DMA + 0x10, DATA + 0x400); // MADR
    store(&mut ops, GIF_DMA + 0x20, 7); // QWC
    store(&mut ops, GIF_DMA, 0x101); // CHCR: STR | DIR
    li(&mut ops, 4, DATA);
    li(&mut ops, 5, 2);
    li(&mut ops, 3, SYS_PCPORT_DEBUG_PRINT as u32);
    ops.push(Op::Syscall { code: 0 });
    // Busy loop past one VSync (3 instructions per iteration).
    li(&mut ops, 8, 1_700_000);
    ops.push(Op::AluImm {
        op: AluImm::Addiu,
        rt: 8,
        rs: 8,
        imm: (-1i16) as u16,
    });
    ops.push(Op::Br2 {
        op: Br2::Bne,
        rs: 8,
        rt: 0,
        off: -2,
    });
    ops.push(NOP);
    li(&mut ops, 4, 0);
    li(&mut ops, 3, SYS_EXIT as u32);
    ops.push(Op::Syscall { code: 0 });
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let mut data = vec![0u8; 0x1000];
    data[..2].copy_from_slice(b"hi");
    let mut q = |at: usize, lo: u64, hi: u64| {
        data[at..at + 8].copy_from_slice(&lo.to_le_bytes());
        data[at + 8..at + 16].copy_from_slice(&hi.to_le_bytes());
    };
    q(0x400, 6 | 1 << 15 | 1 << 60, 0xE); // GIFtag: 6 loops of A+D
    q(0x410, 1 << 16, 0x4C); // FRAME_1
    q(0x420, 63 << 16 | 31 << 48, 0x40); // SCISSOR_1
    q(0x430, 6, 0x00); // PRIM sprite
    q(0x440, 0x00FF_00FF, 0x01); // RGBAQ
    q(0x450, (8 << 4) | (4 << 4) << 16, 0x05); // XYZ2
    q(0x460, (16 << 4) | (8 << 4) << 16, 0x05); // XYZ2
    let elf = build_elf32(
        CODE,
        &[(CODE, &code, PF_R | PF_X), (DATA, &data, PF_R | PF_W)],
        &[],
    );
    Machine::new(Elf32Loader.load(&elf).expect("load")).expect("machine")
}

fn run(profile: bool) -> (RunReport, Vec<u8>) {
    let mut m = machine();
    let mut s = Session::new(&m);
    s.set_profile(profile);
    // Two chunks: the totals must add up across `run` calls.
    s.run(&mut m, 3_000_000);
    s.run(&mut m, 50_000_000);
    (s.report(), m.state.mem.clone())
}

#[test]
fn profile_counts_and_adds_up() {
    let (r, _) = run(true);
    assert_eq!(r.outcome, Outcome::Exited(0), "{r:?}");
    assert_eq!(r.gs_prims, 1);
    let p = r.profile.expect("profile on");
    assert!(p.gs_draw.calls > 0, "{p:?}");
    assert_eq!(p.gs_draw.calls, 1);
    assert!(p.dma_other.calls >= 1, "{p:?}");
    assert!(p.syscall.calls >= 2, "{p:?}"); // debug print + Exit
    assert!(r.vblanks >= 1 && p.iop_vsync.calls >= 1, "{p:?}");
    assert!(p.total > Duration::ZERO);
    assert!(p.total >= p.sum(), "{p:?}");
    assert_eq!(p.ee_and_rest(), p.total - p.sum());
    // The busy loop is EE work, nothing timed separately.
    assert!(p.ee_and_rest() > p.sum(), "{p:?}");
}

#[test]
fn profile_off_reports_none() {
    assert!(run(false).0.profile.is_none());
}

#[test]
fn profile_does_not_change_the_run() {
    let (a, ma) = run(true);
    let (b, mb) = run(false);
    assert_eq!(a.steps, b.steps);
    assert_eq!(a.vblanks, b.vblanks);
    assert_eq!(a.frame, b.frame);
    assert_eq!(a.gs_prims, b.gs_prims);
    assert_eq!(a.outcome, b.outcome);
    assert_eq!(a.stdout, b.stdout);
    assert!(ma == mb, "guest memory differs");
}
