// SPDX-License-Identifier: GPL-3.0-or-later
//! BC0 on DMAC CPCOND and the COP0 performance-counter moves (D95): known
//! values from the real-PS2 outputs of ps2autotests `dma/dmac/cpcond` and
//! `cpu/ee_cop0/performance`.

use pc_port_arch_mips::fuzz::image_from_ops;
use pc_port_arch_mips::isa::{decode, disasm, encode, Bc1, Op};
use pc_port_arch_mips::{MipsArch, DMAC_D_PCR, DMAC_D_STAT, MEM_SIZE, PC, PCCR, PCR0, PCR1};
use pc_port_core::{Arch, StepResult};
use pc_port_ir::{GuestState, RegId};

const BASE: u32 = 0x1000;
const V0: u8 = 2;
const A0: u8 = 4;

/// The 8 new instructions: word, operation, disassembly (branches at 0x1000).
/// The perf words are those of the gcc 3.2.3 test binary (rt = v0 / a0).
#[test]
fn encode_decode_disasm() {
    let cases: [(u32, Op, &str); 12] = [
        (0x4100_0003, Op::Bc0 { op: Bc1::F, off: 3 }, "bc0f 0x1010"),
        (0x4101_0003, Op::Bc0 { op: Bc1::T, off: 3 }, "bc0t 0x1010"),
        (
            0x4102_0003,
            Op::Bc0 {
                op: Bc1::Fl,
                off: 3,
            },
            "bc0fl 0x1010",
        ),
        (
            0x4103_FFFF,
            Op::Bc0 {
                op: Bc1::Tl,
                off: -1,
            },
            "bc0tl 0x1000",
        ),
        (0x4002_C800, Op::Mfps { rt: V0, reg: 0 }, "mfps v0, 0"),
        (0x4002_C83E, Op::Mfps { rt: V0, reg: 31 }, "mfps v0, 31"),
        (0x4084_C800, Op::Mtps { rt: A0, reg: 0 }, "mtps a0, 0"),
        (0x4084_C81E, Op::Mtps { rt: A0, reg: 15 }, "mtps a0, 15"),
        (0x4002_C801, Op::Mfpc { rt: V0, reg: 0 }, "mfpc v0, 0"),
        (0x4002_C83F, Op::Mfpc { rt: V0, reg: 31 }, "mfpc v0, 31"),
        (0x4084_C803, Op::Mtpc { rt: A0, reg: 1 }, "mtpc a0, 1"),
        (0x4084_C83D, Op::Mtpc { rt: A0, reg: 30 }, "mtpc a0, 30"),
    ];
    for (w, op, text) in cases {
        assert_eq!(decode(w), op, "{w:#010x}");
        assert_eq!(encode(&op), w, "{op:?}");
        assert_eq!(disasm(&op, BASE as u64), text);
    }
    // Bits 6..10 set, or rt > 3 for BC0: not implemented.
    for w in [0x4002_C840, 0x4104_0000] {
        assert_eq!(decode(w), Op::Reserved(w));
    }
}

struct Cpu {
    arch: MipsArch,
    img: pc_port_core::CodeImage,
    st: GuestState,
}

impl Cpu {
    fn new(ops: &[Op]) -> Self {
        let arch = MipsArch::new();
        let img = image_from_ops(BASE, ops, &[]);
        let mut st = GuestState::new(arch.reg_file(), arch.mem_model());
        st.set_reg(arch.reg_file(), PC, BASE as u64);
        arch.sanitize_state(&mut st);
        Cpu { arch, img, st }
    }
    fn step(&mut self) {
        let r = self.arch.step(&self.img, &mut self.st);
        assert_eq!(r, StepResult::Continue);
    }
    fn reg(&self, r: RegId) -> u64 {
        self.st.reg(r)
    }
    fn gpr(&self, r: u8) -> u64 {
        self.st.regs[r as usize]
    }
    fn poke(&mut self, addr: u32, v: u32) {
        let o = addr as usize & (MEM_SIZE as usize - 1);
        self.st.mem[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
}

/// The six lines of `dma/dmac/cpcond`: (D_PCR, D_STAT, printed value). CPC9 /
/// CIS9 are bit 9.
#[test]
fn cpcond_truth_table() {
    const B9: u32 = 1 << 9;
    for (pcr, stat, want) in [
        (0, 0, true),   // initial value
        (B9, 0, false), // after setting PCR.CPC
        (B9, B9, true), // after sending DMA
        (0, B9, true),  // after clearing PCR.CPC
        (B9, B9, true), // after restoring PCR.CPC
        (B9, 0, false), // after resetting STAT.CIS
    ] {
        for (op, taken_if, likely) in [
            (Bc1::T, true, false),
            (Bc1::F, false, false),
            (Bc1::Tl, true, true),
            (Bc1::Fl, false, true),
        ] {
            let nop = decode(0);
            let mut c = Cpu::new(&[Op::Bc0 { op, off: 3 }, nop, nop, nop, nop]);
            // Upper bits of both registers do not matter.
            c.poke(DMAC_D_PCR, pcr | 0xFFFF_FC00);
            c.poke(DMAC_D_STAT, stat | 0x03FF_0000);
            c.step();
            let taken = want == taken_if;
            let pc = c.reg(PC) as u32;
            if !taken && likely {
                assert_eq!(pc, BASE + 8, "{op:?} {pcr:#x} {stat:#x}: nullified");
            } else {
                c.step();
                let want_pc = if taken { BASE + 16 } else { BASE + 8 };
                assert_eq!(c.reg(PC) as u32, want_pc, "{op:?} {pcr:#x} {stat:#x}");
            }
        }
    }
}

#[test]
fn pccr_mask_and_register_mapping() {
    let mut c = Cpu::new(&[
        Op::Mtps { rt: A0, reg: 0 },
        Op::Mfps { rt: V0, reg: 0 },
        Op::Mtps { rt: 5, reg: 15 }, // no-op
        Op::Mfps { rt: 3, reg: 31 }, // any reg reads PCCR
        Op::Mtpc { rt: 6, reg: 30 }, // even: PCR0
        Op::Mtpc { rt: 7, reg: 31 }, // odd: PCR1
        Op::Mfpc { rt: 8, reg: 12 },
        Op::Mfpc { rt: 9, reg: 13 },
    ]);
    c.st.regs[A0 as usize] = 0x7FFF_FFFF;
    c.st.regs[5] = 0x1234_5678;
    c.st.regs[6] = 0xFFFF_FFFF_89AB_CDEF;
    c.st.regs[7] = 0x0123_4567;
    c.step();
    c.step();
    assert_eq!(c.reg(PCCR), 0x000F_FBFE);
    assert_eq!(c.gpr(V0), 0x000F_FBFE);
    c.step();
    c.step();
    assert_eq!(c.gpr(3), 0x000F_FBFE, "MTPS reg 15 changed nothing");
    for _ in 0..4 {
        c.step();
    }
    assert_eq!(c.reg(PCR0), 0x89AB_CDEF);
    assert_eq!(c.reg(PCR1), 0x0123_4567);
    assert_eq!(c.gpr(8), 0xFFFF_FFFF_89AB_CDEF, "MFPC sign-extends");
    assert_eq!(c.gpr(9), 0x0123_4567);

    // CTE (bit 31) is kept and MFPS sign-extends.
    let mut c = Cpu::new(&[Op::Mtps { rt: A0, reg: 0 }, Op::Mfps { rt: V0, reg: 0 }]);
    c.st.regs[A0 as usize] = 0x8000_8020;
    c.step();
    c.step();
    assert_eq!(c.gpr(V0), 0xFFFF_FFFF_8000_8020);
}
