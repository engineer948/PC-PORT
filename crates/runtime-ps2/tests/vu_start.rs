// SPDX-License-Identifier: GPL-3.0-or-later
//! EE-started VU microprograms (synchronous model, `vuexec`): VCALLMS,
//! VCALLMSR and CTC2 to CMSAR1 run the program at once; the results are
//! visible in the COP2 macro registers and in VU data memory.

use pc_port_arch_mips::isa::{encode, AluImm, Mem, Op};
use pc_port_arch_mips::{vf_hi, vf_lo, vi, VU0_CMSAR0};
use pc_port_arch_vu::isa::{arith, encode_upper};
use pc_port_core::Loader;
use pc_port_ir::ps2vu::{VuArith, VuSrc};
use pc_port_platform_ps2::testutil::{build_elf32, PF_R, PF_W, PF_X};
use pc_port_platform_ps2::Elf32Loader;
use pc_port_runtime_ps2::hle::SYS_EXIT;
use pc_port_runtime_ps2::{Machine, Outcome};

const CODE: u32 = 0x0010_0000;
const DATA: u32 = 0x0020_0000;
const NOP_U: u32 = 0x0000_02FF;
const NOP_L: u32 = 0x8000_033C;
const BIT_E: u32 = 1 << 30;
const XYZW: u32 = 15 << 21;
const T0: u8 = 8;
const T1: u8 = 9;
const T2: u8 = 10;
const T3: u8 = 11;

fn ori(rt: u8, rs: u8, imm: u16) -> Op {
    Op::AluImm {
        op: AluImm::Ori,
        rt,
        rs,
        imm,
    }
}
fn lui(rt: u8, imm: u16) -> Op {
    Op::Lui { rt, imm }
}
fn mem(op: Mem, rt: u8, base: u8, imm: u16) -> Op {
    Op::Mem {
        op,
        rt,
        base,
        imm: imm as i16,
    }
}
/// Ops that store the (lower, upper) pairs at micro memory `base` (a
/// physical window address) using $t0 (window) and $t1 (word).
fn load_micro(base: u32, pairs: &[(u32, u32)]) -> Vec<Op> {
    let mut v = vec![lui(T0, (base >> 16) as u16), ori(T0, T0, base as u16)];
    for (i, &(l, u)) in pairs.iter().enumerate() {
        for (j, w) in [l, u].into_iter().enumerate() {
            v.push(lui(T1, (w >> 16) as u16));
            v.push(ori(T1, T1, w as u16));
            v.push(mem(Mem::Sw, T1, T0, (i * 8 + j * 4) as u16));
        }
    }
    v
}
/// $t2 = 5 (so a read of 0 is visible), then after `start`: store
/// CFC2 $29, the first word of VU data memory at `data` and exit.
fn finish(data: u32) -> Vec<Op> {
    vec![
        ori(T2, 0, 5),
        Op::Cfc2 {
            rt: T2,
            rd: 29,
            il: false,
        },
        lui(T3, (data >> 16) as u16),
        ori(T3, T3, data as u16),
        mem(Mem::Lw, T3, T3, 0),
        lui(T0, (DATA >> 16) as u16),
        mem(Mem::Sw, T2, T0, 0),
        mem(Mem::Sw, T3, T0, 4),
        ori(4, 0, 0),
        ori(3, 0, SYS_EXIT as u16),
        Op::Syscall { code: 0 },
    ]
}
fn machine(ops: &[Op]) -> Machine {
    let code: Vec<u8> = ops.iter().flat_map(|o| encode(o).to_le_bytes()).collect();
    let d = [0u8; 16];
    let elf = build_elf32(
        CODE,
        &[(CODE, &code, PF_R | PF_X), (DATA, &d, PF_R | PF_W)],
        &[],
    );
    Machine::new(Elf32Loader.load(&elf).unwrap()).unwrap()
}
fn set_vf(m: &mut Machine, n: u8, v: [f32; 4]) {
    let b = |i: usize| v[i].to_bits() as u64;
    m.state.regs[vf_lo(n).0 as usize] = b(0) | b(1) << 32;
    m.state.regs[vf_hi(n).0 as usize] = b(2) | b(3) << 32;
}
fn get_vf(m: &Machine, n: u8) -> [f32; 4] {
    let (lo, hi) = (m.state.reg(vf_lo(n)), m.state.reg(vf_hi(n)));
    [lo as u32, (lo >> 32) as u32, hi as u32, (hi >> 32) as u32].map(f32::from_bits)
}
fn word(m: &Machine, off: u32) -> u32 {
    let a = (DATA + off) as usize;
    u32::from_le_bytes(m.state.mem[a..a + 4].try_into().unwrap())
}

/// vf3 = vf1 + vf2; vi5 = 7; store vf3 at VU data 0 (E on the SQ pair).
fn program() -> Vec<(u32, u32)> {
    let vadd = encode_upper(&arith(VuArith::Add, VuSrc::Vec, false, 15, 3, 1, 2));
    let iaddiu = 0x08 << 25 | 5 << 16 | 7;
    let sq = 0x01 << 25 | XYZW | 3 << 11;
    vec![(iaddiu, vadd), (sq, NOP_U | BIT_E), (NOP_L, NOP_U)]
}

fn vcall(imm: u16) -> Op {
    // COP2 CO | imm15 << 6 | 0x38
    pc_port_arch_mips::isa::decode(0x4A00_0038 | (imm as u32) << 6)
}

#[test]
fn vcallms_runs_vu0_and_copies_registers_back() {
    // Program at pair 2 (byte 16) to prove imm*8 is the start address.
    let mut pairs = vec![(NOP_L, NOP_U); 2];
    pairs.extend(program());
    let mut ops = load_micro(0x1100_0000, &pairs);
    ops.push(vcall(2));
    ops.extend(finish(0x1100_4000));
    let mut m = machine(&ops);
    set_vf(&mut m, 1, [1.0, 2.0, 3.0, 4.0]);
    set_vf(&mut m, 2, [10.0, 20.0, 30.0, 40.0]);
    let r = m.run_interp(10_000);
    assert_eq!(r.outcome, Outcome::Exited(0));
    assert_eq!(get_vf(&m, 3), [11.0, 22.0, 33.0, 44.0]);
    assert_eq!(m.state.reg(vi(5)), 7);
    assert_eq!(word(&m, 0), 0, "VPU_STAT reads 0 after the call");
    assert_eq!(word(&m, 4), 11.0f32.to_bits(), "SQ visible at 0x11004000");
    // E bit on pair 3, delay pair 4: TPC = 5 (D93).
    assert_eq!(m.state.reg(pc_port_arch_mips::VU0_TPC), 5);
}

#[test]
fn vcallmsr_starts_at_cmsar0() {
    let mut ops = load_micro(0x1100_0000, &program());
    ops.push(ori(T2, 0, 0));
    ops.push(Op::Ctc2 {
        rt: T2,
        rd: 27,
        il: false,
    });
    ops.push(Op::VuCallmsr);
    ops.extend(finish(0x1100_4000));
    let mut m = machine(&ops);
    set_vf(&mut m, 1, [1.0; 4]);
    set_vf(&mut m, 2, [2.0; 4]);
    let r = m.run_interp(10_000);
    assert_eq!(r.outcome, Outcome::Exited(0));
    assert_eq!(get_vf(&m, 3), [3.0; 4]);
    assert_eq!(m.state.reg(vi(5)), 7);
    assert_eq!(m.state.reg(VU0_CMSAR0), 0);
}

#[test]
fn ctc2_cmsar1_runs_vu1() {
    // VU1 sees vf/vi of its own (zero): store a constant through vi5.
    // vi5 = 7; ISW.x vi5 at data 0 (E on the ISW pair).
    let iaddiu = 0x08 << 25 | 5 << 16 | 7;
    let isw_x = 0x05 << 25 | 8 << 21 | 5 << 16;
    let pairs = [(iaddiu, NOP_U), (isw_x, NOP_U | BIT_E), (NOP_L, NOP_U)];
    let mut ops = load_micro(0x1100_8000, &pairs);
    ops.push(Op::Ctc2 {
        rt: 0,
        rd: 31,
        il: false,
    });
    ops.extend(finish(0x1100_C000));
    let mut m = machine(&ops);
    let r = m.run_interp(10_000);
    assert_eq!(r.outcome, Outcome::Exited(0));
    assert_eq!(word(&m, 0), 0, "VPU_STAT reads 0 after the call");
    assert_eq!(word(&m, 4), 7, "VU1 data memory visible at 0x1100C000");
}
