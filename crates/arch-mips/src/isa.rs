// SPDX-License-Identifier: GPL-3.0-or-later
//! MIPS R5900 integer-core instruction decoding, encoding and disassembly
//! (scope: `docs/ARCH_MIPS.md` §4).
//!
//! Decoding is *lenient* about fields the architecture defines as "must be
//! zero" (e.g. `rs` of `SLL`, `rt` of `BLEZ`, `rd` of `DIV`): they are ignored,
//! as hardware is assumed to ignore them. Consequently [`encode`] produces the
//! canonical word (unused fields zero) and `decode(encode(op)) == op` holds for
//! every op, while `encode(decode(w)) == w` holds only for canonical words.
//! Code fields (`SYSCALL`/`BREAK` code, trap code, `SYNC` stype) are kept.

use pc_port_core::CodeImage;

/// Three-register ALU ops: `op rd, rs, rt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alu3 {
    Add,
    Addu,
    Sub,
    Subu,
    And,
    Or,
    Xor,
    Nor,
    Slt,
    Sltu,
    Dadd,
    Daddu,
    Dsub,
    Dsubu,
    Movz,
    Movn,
}

/// Immediate shifts: `op rd, rt, sa`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shift {
    Sll,
    Srl,
    Sra,
    Dsll,
    Dsrl,
    Dsra,
    Dsll32,
    Dsrl32,
    Dsra32,
}

/// Variable shifts: `op rd, rt, rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShiftV {
    Sllv,
    Srlv,
    Srav,
    Dsllv,
    Dsrlv,
    Dsrav,
}

/// Immediate ALU ops: `op rt, rs, imm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AluImm {
    Addi,
    Addiu,
    Slti,
    Sltiu,
    Andi,
    Ori,
    Xori,
    Daddi,
    Daddiu,
}

/// R5900 three-operand multiplies: `op rd, rs, rt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mul {
    Mult,
    Multu,
    Madd,
    Maddu,
    /// Pipeline-1 forms (MMI funct 0x18/0x19/0x20/0x21): the same on HI1/LO1.
    Mult1,
    Multu1,
    Madd1,
    Maddu1,
}

impl Mul {
    /// (pipeline-0 form, is pipeline 1).
    pub fn split(self) -> (Mul, bool) {
        match self {
            Mul::Mult1 => (Mul::Mult, true),
            Mul::Multu1 => (Mul::Multu, true),
            Mul::Madd1 => (Mul::Madd, true),
            Mul::Maddu1 => (Mul::Maddu, true),
            m => (m, false),
        }
    }
}

/// Divides: `op rs, rt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Div {
    Div,
    Divu,
    /// Pipeline-1 forms (MMI funct 0x1A/0x1B): the same on HI1/LO1.
    Div1,
    Divu1,
}

impl Div {
    /// (pipeline-0 form, is pipeline 1).
    pub fn split(self) -> (Div, bool) {
        match self {
            Div::Div1 => (Div::Div, true),
            Div::Divu1 => (Div::Divu, true),
            d => (d, false),
        }
    }
}

/// Loads and stores: `op rt, imm(base)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mem {
    Lb,
    Lbu,
    Lh,
    Lhu,
    Lw,
    Lwu,
    Ld,
    Sb,
    Sh,
    Sw,
    Sd,
    /// Unaligned word access (little-endian merge semantics, ARCH_MIPS §4).
    Lwl,
    Lwr,
    Swl,
    Swr,
    /// Unaligned doubleword access (same merge semantics, 8 bytes).
    Ldl,
    Ldr,
    Sdl,
    Sdr,
    /// 128-bit load/store (R5900): address `& !15`, never traps.
    Lq,
    Sq,
    /// FPU word load/store (`rt` = FPU register `ft`); aligned like LW/SW.
    Lwc1,
    Swc1,
    /// VU0 128-bit load/store (`rt` = vf register); address `& !15` like LQ.
    Lqc2,
    Sqc2,
}

/// Instructions without architectural effect in our model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoEffect {
    Pref,
    Cache,
}

pub const EI_WORD: u32 = 0x4200_0038;
pub const DI_WORD: u32 = 0x4200_0039;
/// `ERET` (COP0 CO function 0x18).
pub const ERET_WORD: u32 = 0x4200_0018;

/// Two-register branches: `op rs, rt, target`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Br2 {
    Beq,
    Bne,
    Beql,
    Bnel,
}

/// FPU condition-bit branches `BC1x target` (condition = FCR31 bit 23).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bc1 {
    F,
    T,
    Fl,
    Tl,
}

/// FPU arithmetic on single-precision patterns (COP1 fmt S, plus `cvt.s.w`
/// from fmt W). Semantics: `pc_port_ir::ps2float`; fields an instruction does
/// not use are 0 in the decoded [`Op`] (see [`fpu_uses`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fpu {
    Add,
    Sub,
    Mul,
    Div,
    /// Reads `ft` (R5900), not `fs`.
    Sqrt,
    Abs,
    Mov,
    Neg,
    Rsqrt,
    Adda,
    Suba,
    Mula,
    Madd,
    Msub,
    Madda,
    Msuba,
    CvtWS,
    Max,
    Min,
    CF,
    CEq,
    CLt,
    CLe,
    /// fmt W: `fd = float(fs)`.
    CvtSW,
}

impl Fpu {
    pub const ALL: [Fpu; 24] = [
        Fpu::Add,
        Fpu::Sub,
        Fpu::Mul,
        Fpu::Div,
        Fpu::Sqrt,
        Fpu::Abs,
        Fpu::Mov,
        Fpu::Neg,
        Fpu::Rsqrt,
        Fpu::Adda,
        Fpu::Suba,
        Fpu::Mula,
        Fpu::Madd,
        Fpu::Msub,
        Fpu::Madda,
        Fpu::Msuba,
        Fpu::CvtWS,
        Fpu::Max,
        Fpu::Min,
        Fpu::CF,
        Fpu::CEq,
        Fpu::CLt,
        Fpu::CLe,
        Fpu::CvtSW,
    ];
}

/// Which of (`fd`, `fs`, `ft`) the instruction uses.
pub fn fpu_uses(op: Fpu) -> (bool, bool, bool) {
    use Fpu::*;
    match op {
        Add | Sub | Mul | Div | Rsqrt | Madd | Msub | Max | Min => (true, true, true),
        Sqrt => (true, false, true),
        Abs | Mov | Neg | CvtWS | CvtSW => (true, true, false),
        Adda | Suba | Mula | Madda | Msuba | CF | CEq | CLt | CLe => (false, true, true),
    }
}

/// Builds `Op::Fpu` with unused fields zeroed (the canonical form).
pub fn fpu_op(op: Fpu, fd: u8, fs: u8, ft: u8) -> Op {
    let (d, s, t) = fpu_uses(op);
    Op::Fpu {
        op,
        fd: if d { fd } else { 0 },
        fs: if s { fs } else { 0 },
        ft: if t { ft } else { 0 },
    }
}

pub use pc_port_ir::ps2vu::{VuArith, VuSrc};

/// Every VU0 upper form implemented in macro mode (D51, D54): (op, src, acc).
pub fn vu_forms() -> Vec<(VuArith, VuSrc, bool)> {
    use VuArith::*;
    let mut v = Vec::new();
    for acc in [false, true] {
        for op in [Add, Sub, Mul, Madd, Msub] {
            v.push((op, VuSrc::Vec, acc));
            v.extend((0..4).map(|b| (op, VuSrc::Bc(b), acc)));
            v.push((op, VuSrc::I, acc));
            v.push((op, VuSrc::Q, acc));
        }
        v.push((Op, VuSrc::Vec, acc));
    }
    // MAX / MINI: fd forms only, no Q form (D54).
    for op in [Max, Min] {
        v.push((op, VuSrc::Vec, false));
        v.extend((0..4).map(|b| (op, VuSrc::Bc(b), false)));
        v.push((op, VuSrc::I, false));
    }
    v
}

/// 6-bit code of a VU upper form: special1 funct (fd forms) or special2
/// index (ACC forms) — the two tables agree for these operations.
fn vu_code(op: VuArith, src: VuSrc) -> Option<u32> {
    use VuArith::*;
    // (bc base, q, i, vector)
    let (bc, q, i, v) = match op {
        Add => (0x00, Some(0x20), 0x22, 0x28),
        Sub => (0x04, Some(0x24), 0x26, 0x2C),
        Madd => (0x08, Some(0x21), 0x23, 0x29),
        Msub => (0x0C, Some(0x25), 0x27, 0x2D),
        Mul => (0x18, Some(0x1C), 0x1E, 0x2A),
        Max => (0x10, None, 0x1D, 0x2B),
        Min => (0x14, None, 0x1F, 0x2F),
        Op => {
            return (src == VuSrc::Vec).then_some(0x2E);
        }
    };
    match src {
        VuSrc::Bc(b) => Some(bc + (b as u32 & 3)),
        VuSrc::Q => q,
        VuSrc::I => Some(i),
        VuSrc::Vec => Some(v),
    }
}

/// The upper form with `code`; `acc` = special2 table (no MAX/MINI there).
fn vu_decode_code(code: u32, acc: bool) -> Option<(VuArith, VuSrc)> {
    vu_forms()
        .into_iter()
        .filter(|f| f.2 == acc)
        .map(|(op, src, _)| (op, src))
        .find(|&(op, src)| vu_code(op, src) == Some(code))
}

/// Builds `Op::Vu` in canonical form (unused fields zeroed).
pub fn vu_op(op: VuArith, src: VuSrc, acc: bool, dest: u8, fd: u8, fs: u8, ft: u8) -> Op {
    Op::Vu {
        op,
        src,
        acc,
        dest: dest & 15,
        fd: if acc { 0 } else { fd },
        fs,
        ft: if matches!(src, VuSrc::I | VuSrc::Q) {
            0
        } else {
            ft
        },
    }
}

/// Dest mask of the outer product forms (the only one that decodes).
pub const VU_DEST_XYZ: u8 = 0b1110;

/// Decodes a COP2 word with the CO bit (25) set; `None` = not implemented.
fn vu_decode(w: u32) -> Option<Op> {
    let funct = w & 0x3F;
    let (code, acc) = if funct < 0x3C {
        (funct, false)
    } else {
        ((((w >> 6) & 31) << 2) | (funct & 3), true)
    };
    let dest = ((w >> 21) & 15) as u8;
    let f = |sh: u32| ((w >> sh) & 31) as u8;
    if let Some((op, src)) = vu_decode_code(code, acc) {
        if op == VuArith::Op && dest != VU_DEST_XYZ {
            return None;
        }
        return Some(vu_op(op, src, acc, dest, f(6), f(11), f(16)));
    }
    let (ft, fs, fd) = (f(16), f(11), f(6));
    let fsf = ((w >> 21) & 3) as u8;
    let ftf = ((w >> 23) & 3) as u8;
    Some(if !acc {
        match code {
            0x30 => vu_ialu(VuIalu::Add, fd, fs, ft),
            0x31 => vu_ialu(VuIalu::Sub, fd, fs, ft),
            0x34 => vu_ialu(VuIalu::And, fd, fs, ft),
            0x35 => vu_ialu(VuIalu::Or, fd, fs, ft),
            0x32 => Op::VuIaddi {
                it: ft & 15,
                is: fs & 15,
                imm: (((fd << 3) as i8) >> 3),
            },
            0x38 => Op::VuCallms {
                imm: ((w >> 6) & 0x7FFF) as u16,
            },
            0x39 => Op::VuCallmsr,
            _ => return None,
        }
    } else {
        match code {
            0x10..=0x13 => vu_un(VuUnary::Itof(code as u8 & 3), dest, ft, fs),
            0x14..=0x17 => vu_un(VuUnary::Ftoi(code as u8 & 3), dest, ft, fs),
            0x1D => vu_un(VuUnary::Abs, dest, ft, fs),
            0x30 => vu_un(VuUnary::Move, dest, ft, fs),
            0x31 => vu_un(VuUnary::Mr32, dest, ft, fs),
            0x1F if dest == VU_DEST_XYZ => Op::VuClip { fs, ft },
            0x2F => Op::VuNop { waitq: false },
            0x3B => Op::VuNop { waitq: true },
            0x38 => vu_div(VuDiv::Div, fs, fsf, ft, ftf),
            0x39 => vu_div(VuDiv::Sqrt, fs, fsf, ft, ftf),
            0x3A => vu_div(VuDiv::Rsqrt, fs, fsf, ft, ftf),
            0x3C => Op::VuMtir {
                it: ft & 15,
                fs,
                fsf,
            },
            0x3D => Op::VuMfir {
                dest,
                ft,
                is: fs & 15,
            },
            // VU0 data memory (D93): vf/vi roles differ per op.
            0x34 | 0x36 => Op::VuMem {
                op: if code == 0x34 {
                    VuMemOp::Lqi
                } else {
                    VuMemOp::Lqd
                },
                dest,
                vf: ft,
                vi: fs & 15,
            },
            0x35 | 0x37 => Op::VuMem {
                op: if code == 0x35 {
                    VuMemOp::Sqi
                } else {
                    VuMemOp::Sqd
                },
                dest,
                vf: fs,
                vi: ft & 15,
            },
            0x3E | 0x3F => Op::VuMem {
                op: if code == 0x3E {
                    VuMemOp::Ilwr
                } else {
                    VuMemOp::Iswr
                },
                dest,
                vf: ft & 15,
                vi: fs & 15,
            },
            0x40 | 0x41 => Op::VuR {
                op: if code == 0x40 {
                    VuROp::Next
                } else {
                    VuROp::Get
                },
                dest,
                ft,
                fs: 0,
                fsf: 0,
            },
            0x42 | 0x43 => Op::VuR {
                op: if code == 0x42 {
                    VuROp::Init
                } else {
                    VuROp::Xor
                },
                dest: 0,
                ft: 0,
                fs,
                fsf,
            },
            _ => return None,
        }
    })
}

pub use pc_port_ir::ps2vu::VuDiv;

/// VU0 data-memory ops of the macro-mode stream (D93).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VuMemOp {
    /// `VILWR.dest vi[it], (vi[is])`
    Ilwr,
    /// `VISWR.dest vi[it], (vi[is])`
    Iswr,
    /// `VLQI.dest vf[ft], (vi[is]++)`
    Lqi,
    /// `VSQI.dest vf[fs], (vi[it]++)`
    Sqi,
    /// `VLQD.dest vf[ft], (--vi[is])`
    Lqd,
    /// `VSQD.dest vf[fs], (--vi[it])`
    Sqd,
}

/// VU0 random-number ops (R register, D93).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VuROp {
    Next,
    Get,
    Init,
    Xor,
}

/// Base of VU0 data memory in the EE physical address space.
pub const VU0_MEM_BASE: u32 = 0x1100_4000;

/// One RNEXT step of the 23-bit R register (same taps as `arch-vu` `rnext`).
pub fn vu_rnext(r: u32) -> u32 {
    let bit = ((r >> 4) ^ (r >> 22)) & 1;
    ((r << 1) | bit) & 0x7F_FFFF
}

/// Lane-wise VU0 move/convert ops (special2 table, `ft.dest = f(fs)`, D54).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VuUnary {
    Move,
    /// x ← y, y ← z, z ← w, w ← x.
    Mr32,
    Abs,
    /// ITOF0/4/12/15 (index into `ps2vu::FIX_SHIFTS`).
    Itof(u8),
    /// FTOI0/4/12/15.
    Ftoi(u8),
}

/// VU0 integer ALU ops on vi registers (16 bits).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VuIalu {
    Add,
    Sub,
    And,
    Or,
}

/// Canonical `Op::VuUn`.
pub fn vu_un(op: VuUnary, dest: u8, ft: u8, fs: u8) -> Op {
    let op = match op {
        VuUnary::Itof(n) => VuUnary::Itof(n & 3),
        VuUnary::Ftoi(n) => VuUnary::Ftoi(n & 3),
        o => o,
    };
    Op::VuUn {
        op,
        dest: dest & 15,
        ft: ft & 31,
        fs: fs & 31,
    }
}

/// Canonical `Op::VuDiv` (SQRT has no fs operand: fs = fsf = 0).
pub fn vu_div(op: VuDiv, fs: u8, fsf: u8, ft: u8, ftf: u8) -> Op {
    let sq = op == VuDiv::Sqrt;
    Op::VuDiv {
        op,
        fs: if sq { 0 } else { fs & 31 },
        fsf: if sq { 0 } else { fsf & 3 },
        ft: ft & 31,
        ftf: ftf & 3,
    }
}

/// Canonical `Op::VuIalu` (vi registers 0..15).
pub fn vu_ialu(op: VuIalu, id: u8, is: u8, it: u8) -> Op {
    Op::VuIalu {
        op,
        id: id & 15,
        is: is & 15,
        it: it & 15,
    }
}

/// Special2 code of a unary op.
fn vu_un_code(op: VuUnary) -> u32 {
    match op {
        VuUnary::Itof(n) => 0x10 + (n as u32 & 3),
        VuUnary::Ftoi(n) => 0x14 + (n as u32 & 3),
        VuUnary::Abs => 0x1D,
        VuUnary::Move => 0x30,
        VuUnary::Mr32 => 0x31,
    }
}

/// COP2 CO word: special1 (`code` < 0x3C in the funct field, `sa` = bits
/// 6..10) or special2 (`code` = 7-bit index).
fn cop2_co(special2: bool, code: u32, hi: u32, ft: u32, fs: u32, sa: u32) -> u32 {
    let low = if special2 {
        ((code >> 2) << 6) | 0x3C | (code & 3)
    } else {
        ((sa & 31) << 6) | code
    };
    (OP_COP2 << 26) | (1 << 25) | ((hi & 15) << 21) | ((ft & 31) << 16) | ((fs & 31) << 11) | low
}

pub fn vu_name(op: VuArith, src: VuSrc, acc: bool) -> String {
    let base = match op {
        VuArith::Add => "vadd",
        VuArith::Sub => "vsub",
        VuArith::Mul => "vmul",
        VuArith::Madd => "vmadd",
        VuArith::Msub => "vmsub",
        VuArith::Op if acc => "vopmula",
        VuArith::Op => "vopmsub",
        VuArith::Max => "vmax",
        VuArith::Min => "vmini",
    };
    let a = if acc && op != VuArith::Op { "a" } else { "" };
    let suffix = match src {
        VuSrc::Vec => "",
        VuSrc::Bc(b) => ["x", "y", "z", "w"][b as usize & 3],
        VuSrc::I => "i",
        VuSrc::Q => "q",
    };
    format!("{base}{a}{suffix}")
}

/// `.xyzw`-style suffix of a dest mask.
pub fn vu_dest_name(dest: u8) -> String {
    "xyzw"
        .chars()
        .enumerate()
        .filter(|&(i, _)| dest & (8 >> i) != 0)
        .map(|(_, c)| c)
        .collect()
}

pub const FMT_S: u32 = 0x10;
pub const FMT_W: u32 = 0x14;

/// (fmt, funct) of an FPU instruction.
fn fpu_enc(op: Fpu) -> (u32, u32) {
    use Fpu::*;
    let f = match op {
        Add => 0x00,
        Sub => 0x01,
        Mul => 0x02,
        Div => 0x03,
        Sqrt => 0x04,
        Abs => 0x05,
        Mov => 0x06,
        Neg => 0x07,
        Rsqrt => 0x16,
        Adda => 0x18,
        Suba => 0x19,
        Mula => 0x1A,
        Madd => 0x1C,
        Msub => 0x1D,
        Madda => 0x1E,
        Msuba => 0x1F,
        CvtWS => 0x24,
        Max => 0x28,
        Min => 0x29,
        CF => 0x30,
        CEq => 0x32,
        CLt => 0x34,
        CLe => 0x36,
        CvtSW => return (FMT_W, 0x20),
    };
    (FMT_S, f)
}

fn fpu_decode_s(funct: u32) -> Option<Fpu> {
    Fpu::ALL
        .iter()
        .copied()
        .find(|&o| o != Fpu::CvtSW && fpu_enc(o).1 == funct)
}

pub fn fpu_name(op: Fpu) -> &'static str {
    use Fpu::*;
    match op {
        Add => "add.s",
        Sub => "sub.s",
        Mul => "mul.s",
        Div => "div.s",
        Sqrt => "sqrt.s",
        Abs => "abs.s",
        Mov => "mov.s",
        Neg => "neg.s",
        Rsqrt => "rsqrt.s",
        Adda => "adda.s",
        Suba => "suba.s",
        Mula => "mula.s",
        Madd => "madd.s",
        Msub => "msub.s",
        Madda => "madda.s",
        Msuba => "msuba.s",
        CvtWS => "cvt.w.s",
        Max => "max.s",
        Min => "min.s",
        CF => "c.f.s",
        CEq => "c.eq.s",
        CLt => "c.lt.s",
        CLe => "c.le.s",
        CvtSW => "cvt.s.w",
    }
}

pub fn bc0_name(op: Bc1) -> &'static str {
    match op {
        Bc1::F => "bc0f",
        Bc1::T => "bc0t",
        Bc1::Fl => "bc0fl",
        Bc1::Tl => "bc0tl",
    }
}

pub fn bc1_name(op: Bc1) -> &'static str {
    match op {
        Bc1::F => "bc1f",
        Bc1::T => "bc1t",
        Bc1::Fl => "bc1fl",
        Bc1::Tl => "bc1tl",
    }
}

/// One-register branches: `op rs, target`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Br1 {
    Blez,
    Bgtz,
    Bltz,
    Bgez,
    Bltzal,
    Bgezal,
    Blezl,
    Bgtzl,
    Bltzl,
    Bgezl,
    Bltzall,
    Bgezall,
}

/// Register trap ops: `op rs, rt` (10-bit code).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrapR {
    Tge,
    Tgeu,
    Tlt,
    Tltu,
    Teq,
    Tne,
}

/// Immediate trap ops: `op rs, imm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrapI {
    Tgei,
    Tgeiu,
    Tlti,
    Tltiu,
    Teqi,
    Tnei,
}

/// A decoded instruction. Register fields are 0..=31.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Alu3 {
        op: Alu3,
        rd: u8,
        rs: u8,
        rt: u8,
    },
    Shift {
        op: Shift,
        rd: u8,
        rt: u8,
        sa: u8,
    },
    ShiftV {
        op: ShiftV,
        rd: u8,
        rt: u8,
        rs: u8,
    },
    AluImm {
        op: AluImm,
        rt: u8,
        rs: u8,
        imm: u16,
    },
    Lui {
        rt: u8,
        imm: u16,
    },
    Mul {
        op: Mul,
        rd: u8,
        rs: u8,
        rt: u8,
    },
    Div {
        op: Div,
        rs: u8,
        rt: u8,
    },
    Mfhi {
        rd: u8,
    },
    Mflo {
        rd: u8,
    },
    Mthi {
        rs: u8,
    },
    Mtlo {
        rs: u8,
    },
    Mem {
        op: Mem,
        rt: u8,
        base: u8,
        imm: i16,
    },
    Br2 {
        op: Br2,
        rs: u8,
        rt: u8,
        off: i16,
    },
    Br1 {
        op: Br1,
        rs: u8,
        off: i16,
    },
    /// `BC1F/T/FL/TL off`.
    Bc1 {
        op: Bc1,
        off: i16,
    },
    /// `BC0F/T/FL/TL off` (D95): the condition is the DMAC CPCOND signal; the
    /// four variants are those of [`Bc1`].
    Bc0 {
        op: Bc1,
        off: i16,
    },
    /// `MFPS rt, reg`: PCCR (D95; `reg` is ignored by the hardware).
    Mfps {
        rt: u8,
        reg: u8,
    },
    /// `MTPS rt, reg`: PCCR if `reg == 0`, else no effect.
    Mtps {
        rt: u8,
        reg: u8,
    },
    /// `MFPC rt, reg`: PCR0 (even `reg`) or PCR1 (odd).
    Mfpc {
        rt: u8,
        reg: u8,
    },
    /// `MTPC rt, reg`.
    Mtpc {
        rt: u8,
        reg: u8,
    },
    /// `J` (`link = false`) / `JAL` (`link = true`); `index` is 26 bits.
    J {
        link: bool,
        index: u32,
    },
    Jr {
        rs: u8,
    },
    Jalr {
        rd: u8,
        rs: u8,
    },
    /// 20-bit code.
    Syscall {
        code: u32,
    },
    /// 20-bit code.
    Break {
        code: u32,
    },
    /// 5-bit stype (R5900: 0 = `sync.l`, 0x10 = `sync.p`).
    Sync {
        stype: u8,
    },
    /// `PREF hint, imm(base)` / `CACHE op, imm(base)`: no architectural
    /// effect in our model (no caches; `rt` = hint / cache op).
    NoEffect {
        op: NoEffect,
        rt: u8,
        base: u8,
        imm: i16,
    },
    /// `MFC0 rt, rd`: `rt = sext(cop0[rd])`.
    Mfc0 {
        rt: u8,
        rd: u8,
    },
    /// `MTC0 rt, rd`: `cop0[rd] = rt[31:0]`.
    Mtc0 {
        rt: u8,
        rd: u8,
    },
    /// `MFC1 rt, fs`: `rt = sext(f[fs])` (bit pattern).
    Mfc1 {
        rt: u8,
        fs: u8,
    },
    /// `MTC1 rt, fs`: `f[fs] = rt[31:0]` (bit pattern).
    Mtc1 {
        rt: u8,
        fs: u8,
    },
    /// `QMFC2[.I] rt, vfd`: 128-bit GPR = vf register (`il` = interlock bit,
    /// no effect in our model).
    Qmfc2 {
        rt: u8,
        fd: u8,
        il: bool,
    },
    /// `QMTC2[.I] rt, vfd`: vf register = 128-bit GPR.
    Qmtc2 {
        rt: u8,
        fd: u8,
        il: bool,
    },
    /// MMI `MFHI1/MFLO1 rd`, `MTHI1/MTLO1 rs`: moves of HI1/LO1 (D36).
    Mfhi1 {
        rd: u8,
    },
    Mflo1 {
        rd: u8,
    },
    Mthi1 {
        rs: u8,
    },
    Mtlo1 {
        rs: u8,
    },
    /// MMI `PMFHL.fmt rd` (fmt 0 = LW, 1 = UW, 2 = SLW, 3 = LH, 4 = SH;
    /// D36, D66) and `PMTHL.LW rs`.
    Pmfhl {
        rd: u8,
        fmt: u8,
    },
    Pmthl {
        rs: u8,
    },
    /// MMI lane-wise op `rd = op(rs, rt)` on 128-bit GPRs (D65).
    Mmi {
        op: crate::mmi::Pmmi,
        rd: u8,
        rs: u8,
        rt: u8,
    },
    /// MMI part 2 (D66): `rd = op(rs, rt)` permutes/packs/abs/variable shifts.
    Pperm {
        op: crate::mmi2::Pperm,
        rd: u8,
        rs: u8,
        rt: u8,
    },
    /// MMI immediate shift `rd = rt op sa` (PSLLH .. PSRAW).
    Pshift {
        op: crate::mmi2::Pshift,
        rd: u8,
        rt: u8,
        sa: u8,
    },
    /// MMI op on the 128-bit HI/LO pair (PMULTW .. PMTLO).
    Philo {
        op: crate::mmi2::Philo,
        rd: u8,
        rs: u8,
        rt: u8,
    },
    /// `QFSRV rd, rs, rt`: funnel shift of rs:rt right by SA bytes.
    Qfsrv {
        rd: u8,
        rs: u8,
        rt: u8,
    },
    /// `MFSA rd` / `MTSA rs`: move the SA register (byte count, D66).
    Mfsa {
        rd: u8,
    },
    Mtsa {
        rs: u8,
    },
    /// `MTSAB rs, imm` / `MTSAH rs, imm` (REGIMM rt = 0x18 / 0x19).
    Mtsab {
        rs: u8,
        imm: u16,
    },
    Mtsah {
        rs: u8,
        imm: u16,
    },
    /// MMI `PLZCW rd, rs` (D65): leading sign-bit count − 1 per word of the
    /// low 64 bits; rd's upper 64 bits are kept.
    Plzcw {
        rd: u8,
        rs: u8,
    },
    /// `CFC1 rt, fs`: FCR31 (fs = 31) or the constant FCR0 (fs = 0; value
    /// UNVERIFIED); other control registers read 0.
    Cfc1 {
        rt: u8,
        fs: u8,
    },
    /// `CTC1 rt, fs`: FCR31 = rt[31:0] (fs = 31); other fs ignored.
    Ctc1 {
        rt: u8,
        fs: u8,
    },
    /// FPU arithmetic / compare / convert (see [`Fpu`]).
    Fpu {
        op: Fpu,
        fd: u8,
        fs: u8,
        ft: u8,
    },
    /// VU0 macro-mode upper float operation (D51): `fd` (or ACC when `acc`)
    /// = `op`(`fs`, operand) on the lanes selected by `dest` (x = bit 3 ..
    /// w = bit 0). Canonical form: `fd = 0` when `acc`, `ft = 0` for I/Q.
    Vu {
        op: VuArith,
        src: VuSrc,
        acc: bool,
        dest: u8,
        fd: u8,
        fs: u8,
        ft: u8,
    },
    /// VU0 move/convert `ft.dest = op(fs)` (D54).
    VuUn {
        op: VuUnary,
        dest: u8,
        ft: u8,
        fs: u8,
    },
    /// `VCLIPw.xyz fs, ft`: clip flag judgement of fs.xyz against |ft.w|.
    VuClip {
        fs: u8,
        ft: u8,
    },
    /// `VDIV/VSQRT/VRSQRT Q, fs.fsf, ft.ftf` (field 0 = x .. 3 = w).
    VuDiv {
        op: VuDiv,
        fs: u8,
        fsf: u8,
        ft: u8,
        ftf: u8,
    },
    /// `VNOP` / `VWAITQ` (no effect: Q is written at once, D54).
    VuNop {
        waitq: bool,
    },
    /// `VMTIR it, fs.fsf`: vi[it] = low 16 bits of the lane.
    VuMtir {
        it: u8,
        fs: u8,
        fsf: u8,
    },
    /// `VMFIR.dest ft, is`: ft lanes = sext16(vi[is]).
    VuMfir {
        dest: u8,
        ft: u8,
        is: u8,
    },
    /// VU0 data memory op (D93). `vi` = address register (`is` for
    /// ILWR/ISWR/LQI/LQD, `it` for SQI/SQD); `vf` = the vf register (`ft`
    /// for LQI/LQD, `fs` for SQI/SQD) or, for ILWR/ISWR, the vi register `it`.
    VuMem {
        op: VuMemOp,
        dest: u8,
        vf: u8,
        vi: u8,
    },
    /// `VRNEXT/VRGET.dest ft` (fs, fsf = 0) or `VRINIT/VRXOR fs.fsf`
    /// (dest, ft = 0) (D93).
    VuR {
        op: VuROp,
        dest: u8,
        ft: u8,
        fs: u8,
        fsf: u8,
    },
    /// `VIADD/VISUB/VIAND/VIOR id, is, it` (16 bits).
    VuIalu {
        op: VuIalu,
        id: u8,
        is: u8,
        it: u8,
    },
    /// `VIADDI it, is, imm5`.
    VuIaddi {
        it: u8,
        is: u8,
        imm: i8,
    },
    /// `VCALLMS imm` (start VU0 microprogram at imm·8) → `TRAP_VU`.
    VuCallms {
        imm: u16,
    },
    /// `VCALLMSR vi27` → `TRAP_VU`.
    VuCallmsr,
    /// `CFC2[.I] rt, vi{rd}`: rt = sext32(control register rd) (D54).
    Cfc2 {
        rt: u8,
        rd: u8,
        il: bool,
    },
    /// `CTC2[.I] rt, vi{rd}`: control register rd = rt (D54).
    Ctc2 {
        rt: u8,
        rd: u8,
        il: bool,
    },
    /// `EI` / `DI` (COP0 Status.EIE). No effect until interrupts are
    /// modelled (DECISIONS D27).
    Ei,
    Di,
    /// `ERET`: return from an exception (no delay slot). Status.ERL set →
    /// `pc = ErrorEPC`, ERL cleared; else `pc = EPC`, EXL cleared (D102).
    Eret,
    TrapR {
        op: TrapR,
        rs: u8,
        rt: u8,
        code: u16,
    },
    TrapI {
        op: TrapI,
        rs: u8,
        imm: i16,
    },
    /// Anything outside the step-1 scope → `Trap(RI)`.
    Reserved(u32),
}

impl Op {
    /// True for every branch and jump (instructions with a delay slot).
    pub fn is_branch(&self) -> bool {
        matches!(
            self,
            Op::Br2 { .. }
                | Op::Br1 { .. }
                | Op::Bc1 { .. }
                | Op::Bc0 { .. }
                | Op::J { .. }
                | Op::Jr { .. }
                | Op::Jalr { .. }
        )
    }
}

// Primary opcodes.
const OP_SPECIAL: u32 = 0x00;
const OP_REGIMM: u32 = 0x01;
const OP_J: u32 = 0x02;
const OP_JAL: u32 = 0x03;
const OP_LUI: u32 = 0x0F;
const OP_MMI: u32 = 0x1C;
const OP_COP0: u32 = 0x10;
const OP_COP1: u32 = 0x11;
const OP_COP2: u32 = 0x12;

fn alu3_funct(op: Alu3) -> u32 {
    match op {
        Alu3::Movz => 0x0A,
        Alu3::Movn => 0x0B,
        Alu3::Add => 0x20,
        Alu3::Addu => 0x21,
        Alu3::Sub => 0x22,
        Alu3::Subu => 0x23,
        Alu3::And => 0x24,
        Alu3::Or => 0x25,
        Alu3::Xor => 0x26,
        Alu3::Nor => 0x27,
        Alu3::Slt => 0x2A,
        Alu3::Sltu => 0x2B,
        Alu3::Dadd => 0x2C,
        Alu3::Daddu => 0x2D,
        Alu3::Dsub => 0x2E,
        Alu3::Dsubu => 0x2F,
    }
}

fn shift_funct(op: Shift) -> u32 {
    match op {
        Shift::Sll => 0x00,
        Shift::Srl => 0x02,
        Shift::Sra => 0x03,
        Shift::Dsll => 0x38,
        Shift::Dsrl => 0x3A,
        Shift::Dsra => 0x3B,
        Shift::Dsll32 => 0x3C,
        Shift::Dsrl32 => 0x3E,
        Shift::Dsra32 => 0x3F,
    }
}

fn shiftv_funct(op: ShiftV) -> u32 {
    match op {
        ShiftV::Sllv => 0x04,
        ShiftV::Srlv => 0x06,
        ShiftV::Srav => 0x07,
        ShiftV::Dsllv => 0x14,
        ShiftV::Dsrlv => 0x16,
        ShiftV::Dsrav => 0x17,
    }
}

fn aluimm_opcode(op: AluImm) -> u32 {
    match op {
        AluImm::Addi => 0x08,
        AluImm::Addiu => 0x09,
        AluImm::Slti => 0x0A,
        AluImm::Sltiu => 0x0B,
        AluImm::Andi => 0x0C,
        AluImm::Ori => 0x0D,
        AluImm::Xori => 0x0E,
        AluImm::Daddi => 0x18,
        AluImm::Daddiu => 0x19,
    }
}

/// (primary opcode, funct) of a multiply.
fn mul_enc(op: Mul) -> (u32, u32) {
    match op {
        Mul::Mult => (OP_SPECIAL, 0x18),
        Mul::Multu => (OP_SPECIAL, 0x19),
        Mul::Madd => (OP_MMI, 0x00),
        Mul::Maddu => (OP_MMI, 0x01),
        Mul::Mult1 => (OP_MMI, 0x18),
        Mul::Multu1 => (OP_MMI, 0x19),
        Mul::Madd1 => (OP_MMI, 0x20),
        Mul::Maddu1 => (OP_MMI, 0x21),
    }
}

/// (primary opcode, funct) of a divide.
fn div_enc(op: Div) -> (u32, u32) {
    match op {
        Div::Div => (OP_SPECIAL, 0x1A),
        Div::Divu => (OP_SPECIAL, 0x1B),
        Div::Div1 => (OP_MMI, 0x1A),
        Div::Divu1 => (OP_MMI, 0x1B),
    }
}

fn mem_opcode(op: Mem) -> u32 {
    match op {
        Mem::Lb => 0x20,
        Mem::Lh => 0x21,
        Mem::Lw => 0x23,
        Mem::Lbu => 0x24,
        Mem::Lhu => 0x25,
        Mem::Lwu => 0x27,
        Mem::Sb => 0x28,
        Mem::Sh => 0x29,
        Mem::Sw => 0x2B,
        Mem::Ld => 0x37,
        Mem::Sd => 0x3F,
        Mem::Lwl => 0x22,
        Mem::Lwr => 0x26,
        Mem::Swl => 0x2A,
        Mem::Swr => 0x2E,
        Mem::Ldl => 0x1A,
        Mem::Ldr => 0x1B,
        Mem::Sdl => 0x2C,
        Mem::Sdr => 0x2D,
        Mem::Lq => 0x1E,
        Mem::Sq => 0x1F,
        Mem::Lwc1 => 0x31,
        Mem::Swc1 => 0x39,
        Mem::Lqc2 => 0x36,
        Mem::Sqc2 => 0x3E,
    }
}

fn br2_opcode(op: Br2) -> u32 {
    match op {
        Br2::Beq => 0x04,
        Br2::Bne => 0x05,
        Br2::Beql => 0x14,
        Br2::Bnel => 0x15,
    }
}

/// (primary opcode, rt field) of a one-register branch.
fn br1_enc(op: Br1) -> (u32, u32) {
    match op {
        Br1::Blez => (0x06, 0),
        Br1::Bgtz => (0x07, 0),
        Br1::Blezl => (0x16, 0),
        Br1::Bgtzl => (0x17, 0),
        Br1::Bltz => (OP_REGIMM, 0x00),
        Br1::Bgez => (OP_REGIMM, 0x01),
        Br1::Bltzl => (OP_REGIMM, 0x02),
        Br1::Bgezl => (OP_REGIMM, 0x03),
        Br1::Bltzal => (OP_REGIMM, 0x10),
        Br1::Bgezal => (OP_REGIMM, 0x11),
        Br1::Bltzall => (OP_REGIMM, 0x12),
        Br1::Bgezall => (OP_REGIMM, 0x13),
    }
}

fn trapr_funct(op: TrapR) -> u32 {
    match op {
        TrapR::Tge => 0x30,
        TrapR::Tgeu => 0x31,
        TrapR::Tlt => 0x32,
        TrapR::Tltu => 0x33,
        TrapR::Teq => 0x34,
        TrapR::Tne => 0x36,
    }
}

fn trapi_rt(op: TrapI) -> u32 {
    match op {
        TrapI::Tgei => 0x08,
        TrapI::Tgeiu => 0x09,
        TrapI::Tlti => 0x0A,
        TrapI::Tltiu => 0x0B,
        TrapI::Teqi => 0x0C,
        TrapI::Tnei => 0x0E,
    }
}

pub fn decode(w: u32) -> Op {
    let opc = w >> 26;
    let rs = ((w >> 21) & 31) as u8;
    let rt = ((w >> 16) & 31) as u8;
    let rd = ((w >> 11) & 31) as u8;
    let sa = ((w >> 6) & 31) as u8;
    let funct = w & 0x3F;
    let imm = w as u16;
    let simm = imm as i16;
    let alu3 = |op| Op::Alu3 { op, rd, rs, rt };
    let shift = |op| Op::Shift { op, rd, rt, sa };
    let shiftv = |op| Op::ShiftV { op, rd, rt, rs };
    let aluimm = |op| Op::AluImm { op, rt, rs, imm };
    let mem = |op| Op::Mem {
        op,
        rt,
        base: rs,
        imm: simm,
    };
    let br1 = |op| Op::Br1 { op, rs, off: simm };
    let br2 = |op| Op::Br2 {
        op,
        rs,
        rt,
        off: simm,
    };
    let trapr = |op| Op::TrapR {
        op,
        rs,
        rt,
        code: ((w >> 6) & 0x3FF) as u16,
    };
    let trapi = |op| Op::TrapI { op, rs, imm: simm };
    match opc {
        OP_SPECIAL => match funct {
            0x00 => shift(Shift::Sll),
            0x02 => shift(Shift::Srl),
            0x03 => shift(Shift::Sra),
            0x04 => shiftv(ShiftV::Sllv),
            0x06 => shiftv(ShiftV::Srlv),
            0x07 => shiftv(ShiftV::Srav),
            0x08 => Op::Jr { rs },
            0x09 => Op::Jalr { rd, rs },
            0x0A => alu3(Alu3::Movz),
            0x0B => alu3(Alu3::Movn),
            0x0C => Op::Syscall {
                code: (w >> 6) & 0xF_FFFF,
            },
            0x0D => Op::Break {
                code: (w >> 6) & 0xF_FFFF,
            },
            0x0F => Op::Sync { stype: sa },
            0x10 => Op::Mfhi { rd },
            0x11 => Op::Mthi { rs },
            0x12 => Op::Mflo { rd },
            0x13 => Op::Mtlo { rs },
            0x14 => shiftv(ShiftV::Dsllv),
            0x16 => shiftv(ShiftV::Dsrlv),
            0x17 => shiftv(ShiftV::Dsrav),
            0x18 => Op::Mul {
                op: Mul::Mult,
                rd,
                rs,
                rt,
            },
            0x19 => Op::Mul {
                op: Mul::Multu,
                rd,
                rs,
                rt,
            },
            0x1A => Op::Div {
                op: Div::Div,
                rs,
                rt,
            },
            0x1B => Op::Div {
                op: Div::Divu,
                rs,
                rt,
            },
            0x20 => alu3(Alu3::Add),
            0x21 => alu3(Alu3::Addu),
            0x28 => Op::Mfsa { rd },
            0x29 => Op::Mtsa { rs },
            0x22 => alu3(Alu3::Sub),
            0x23 => alu3(Alu3::Subu),
            0x24 => alu3(Alu3::And),
            0x25 => alu3(Alu3::Or),
            0x26 => alu3(Alu3::Xor),
            0x27 => alu3(Alu3::Nor),
            0x2A => alu3(Alu3::Slt),
            0x2B => alu3(Alu3::Sltu),
            0x2C => alu3(Alu3::Dadd),
            0x2D => alu3(Alu3::Daddu),
            0x2E => alu3(Alu3::Dsub),
            0x2F => alu3(Alu3::Dsubu),
            0x30 => trapr(TrapR::Tge),
            0x31 => trapr(TrapR::Tgeu),
            0x32 => trapr(TrapR::Tlt),
            0x33 => trapr(TrapR::Tltu),
            0x34 => trapr(TrapR::Teq),
            0x36 => trapr(TrapR::Tne),
            0x38 => shift(Shift::Dsll),
            0x3A => shift(Shift::Dsrl),
            0x3B => shift(Shift::Dsra),
            0x3C => shift(Shift::Dsll32),
            0x3E => shift(Shift::Dsrl32),
            0x3F => shift(Shift::Dsra32),
            _ => Op::Reserved(w),
        },
        OP_REGIMM => match rt {
            0x00 => br1(Br1::Bltz),
            0x01 => br1(Br1::Bgez),
            0x02 => br1(Br1::Bltzl),
            0x03 => br1(Br1::Bgezl),
            0x08 => trapi(TrapI::Tgei),
            0x09 => trapi(TrapI::Tgeiu),
            0x0A => trapi(TrapI::Tlti),
            0x0B => trapi(TrapI::Tltiu),
            0x0C => trapi(TrapI::Teqi),
            0x0E => trapi(TrapI::Tnei),
            0x10 => br1(Br1::Bltzal),
            0x11 => br1(Br1::Bgezal),
            0x12 => br1(Br1::Bltzall),
            0x13 => br1(Br1::Bgezall),
            0x18 => Op::Mtsab { rs, imm },
            0x19 => Op::Mtsah { rs, imm },
            _ => Op::Reserved(w),
        },
        OP_J => Op::J {
            link: false,
            index: w & 0x03FF_FFFF,
        },
        OP_JAL => Op::J {
            link: true,
            index: w & 0x03FF_FFFF,
        },
        0x04 => br2(Br2::Beq),
        0x05 => br2(Br2::Bne),
        0x06 => br1(Br1::Blez),
        0x07 => br1(Br1::Bgtz),
        0x08 => aluimm(AluImm::Addi),
        0x09 => aluimm(AluImm::Addiu),
        0x0A => aluimm(AluImm::Slti),
        0x0B => aluimm(AluImm::Sltiu),
        0x0C => aluimm(AluImm::Andi),
        0x0D => aluimm(AluImm::Ori),
        0x0E => aluimm(AluImm::Xori),
        OP_LUI => Op::Lui { rt, imm },
        0x14 => br2(Br2::Beql),
        0x15 => br2(Br2::Bnel),
        0x16 => br1(Br1::Blezl),
        0x17 => br1(Br1::Bgtzl),
        0x18 => aluimm(AluImm::Daddi),
        0x19 => aluimm(AluImm::Daddiu),
        OP_MMI => match funct {
            0x00 => Op::Mul {
                op: Mul::Madd,
                rd,
                rs,
                rt,
            },
            0x01 => Op::Mul {
                op: Mul::Maddu,
                rd,
                rs,
                rt,
            },
            0x10 => Op::Mfhi1 { rd },
            0x11 => Op::Mthi1 { rs },
            0x12 => Op::Mflo1 { rd },
            0x13 => Op::Mtlo1 { rs },
            0x18 | 0x19 | 0x20 | 0x21 => Op::Mul {
                op: match funct {
                    0x18 => Mul::Mult1,
                    0x19 => Mul::Multu1,
                    0x20 => Mul::Madd1,
                    _ => Mul::Maddu1,
                },
                rd,
                rs,
                rt,
            },
            0x1A => Op::Div {
                op: Div::Div1,
                rs,
                rt,
            },
            0x1B => Op::Div {
                op: Div::Divu1,
                rs,
                rt,
            },
            0x30 if sa <= 4 => Op::Pmfhl { rd, fmt: sa },
            0x31 if sa == 0 => Op::Pmthl { rs },
            0x04 => Op::Plzcw { rd, rs },
            f => {
                if let Some(op) = crate::mmi2::shift_from_funct(f) {
                    Op::Pshift { op, rd, rt, sa }
                } else if let Some(op) = crate::mmi::from_encoding(f, sa as u32) {
                    Op::Mmi { op, rd, rs, rt }
                } else if let Some(op) = crate::mmi2::perm_from_encoding(f, sa as u32) {
                    Op::Pperm { op, rd, rs, rt }
                } else if let Some(op) = crate::mmi2::hilo_from_encoding(f, sa as u32) {
                    Op::Philo { op, rd, rs, rt }
                } else if (f, sa as u32) == crate::mmi2::QFSRV_ENC {
                    Op::Qfsrv { rd, rs, rt }
                } else {
                    Op::Reserved(w)
                }
            }
        },
        0x20 => mem(Mem::Lb),
        0x21 => mem(Mem::Lh),
        0x23 => mem(Mem::Lw),
        0x24 => mem(Mem::Lbu),
        0x25 => mem(Mem::Lhu),
        0x27 => mem(Mem::Lwu),
        0x28 => mem(Mem::Sb),
        0x29 => mem(Mem::Sh),
        0x2B => mem(Mem::Sw),
        0x37 => mem(Mem::Ld),
        0x3F => mem(Mem::Sd),
        0x22 => mem(Mem::Lwl),
        0x26 => mem(Mem::Lwr),
        0x2A => mem(Mem::Swl),
        0x2E => mem(Mem::Swr),
        0x1A => mem(Mem::Ldl),
        0x1B => mem(Mem::Ldr),
        0x2C => mem(Mem::Sdl),
        0x2D => mem(Mem::Sdr),
        0x1E => mem(Mem::Lq),
        0x1F => mem(Mem::Sq),
        0x31 => mem(Mem::Lwc1),
        0x39 => mem(Mem::Swc1),
        0x36 => mem(Mem::Lqc2),
        0x3E => mem(Mem::Sqc2),
        OP_COP2 if rs == 1 && w & 0x7FE == 0 => Op::Qmfc2 {
            rt,
            fd: rd,
            il: w & 1 != 0,
        },
        OP_COP2 if rs == 5 && w & 0x7FE == 0 => Op::Qmtc2 {
            rt,
            fd: rd,
            il: w & 1 != 0,
        },
        OP_COP2 if rs == 2 && w & 0x7FE == 0 => Op::Cfc2 {
            rt,
            rd,
            il: w & 1 != 0,
        },
        OP_COP2 if rs == 6 && w & 0x7FE == 0 => Op::Ctc2 {
            rt,
            rd,
            il: w & 1 != 0,
        },
        OP_COP2 if w & (1 << 25) != 0 => vu_decode(w).unwrap_or(Op::Reserved(w)),
        OP_COP1 if rs == 0 && w & 0x7FF == 0 => Op::Mfc1 { rt, fs: rd },
        OP_COP1 if rs == 4 && w & 0x7FF == 0 => Op::Mtc1 { rt, fs: rd },
        OP_COP1 if rs == 2 && w & 0x7FF == 0 => Op::Cfc1 { rt, fs: rd },
        OP_COP1 if rs == 6 && w & 0x7FF == 0 => Op::Ctc1 { rt, fs: rd },
        OP_COP1 if rs == 8 && rt < 4 => Op::Bc1 {
            op: [Bc1::F, Bc1::T, Bc1::Fl, Bc1::Tl][rt as usize],
            off: simm,
        },
        OP_COP1 if rs as u32 == FMT_S => match fpu_decode_s(funct) {
            Some(op) => fpu_op(op, sa, rd, rt),
            None => Op::Reserved(w),
        },
        OP_COP1 if rs as u32 == FMT_W && funct == 0x20 => fpu_op(Fpu::CvtSW, sa, rd, rt),
        0x33 | 0x2F => Op::NoEffect {
            op: if opc == 0x33 {
                NoEffect::Pref
            } else {
                NoEffect::Cache
            },
            rt,
            base: rs,
            imm: w as u16 as i16,
        },
        OP_COP0 if rs == 8 && rt < 4 => Op::Bc0 {
            op: [Bc1::F, Bc1::T, Bc1::Fl, Bc1::Tl][rt as usize],
            off: simm,
        },
        // Performance counters (D95): rd 25, low 11 bits = `reg << 1 | pc`
        // (`pc` = 1 selects a counter, 0 the event register). Checked before
        // MF0/MT0: `mfc0 rt, $25` is the same word as `mfps rt, 0`.
        OP_COP0 if (rs == 0 || rs == 4) && rd == 25 && w & 0x7C0 == 0 => {
            let reg = ((w >> 1) & 31) as u8;
            match (rs, w & 1) {
                (0, 0) => Op::Mfps { rt, reg },
                (0, _) => Op::Mfpc { rt, reg },
                (_, 0) => Op::Mtps { rt, reg },
                (_, _) => Op::Mtpc { rt, reg },
            }
        }
        // Other MF0/MT0: a zero low field only (R5900 uses the low bits of
        // rd 24 for debug-register variants, not implemented).
        OP_COP0 if rs == 0 && w & 0x7FF == 0 => Op::Mfc0 { rt, rd },
        OP_COP0 if rs == 4 && w & 0x7FF == 0 => Op::Mtc0 { rt, rd },
        0x10 if w == EI_WORD => Op::Ei,
        0x10 if w == DI_WORD => Op::Di,
        0x10 if w == ERET_WORD => Op::Eret,
        _ => Op::Reserved(w),
    }
}

fn r_type(opc: u32, rs: u8, rt: u8, rd: u8, sa: u32, funct: u32) -> u32 {
    (opc << 26)
        | ((rs as u32 & 31) << 21)
        | ((rt as u32 & 31) << 16)
        | ((rd as u32 & 31) << 11)
        | ((sa & 31) << 6)
        | (funct & 0x3F)
}

fn i_type(opc: u32, rs: u8, rt: u32, imm: u16) -> u32 {
    (opc << 26) | ((rs as u32 & 31) << 21) | ((rt & 31) << 16) | imm as u32
}

/// MFPS/MTPS/MFPC/MTPC word: MF0/MT0 (`rs`) of rd 25, low bits `reg << 1 | pc`.
fn perf_word(rs: u8, rt: u8, reg: u8, pc: u32) -> u32 {
    r_type(OP_COP0, rs, rt, 25, 0, 0) | (reg as u32 & 31) << 1 | pc
}

/// Canonical encoding of `op` (unused fields zero). `Reserved(w)` encodes as `w`.
pub fn encode(op: &Op) -> u32 {
    match *op {
        Op::Alu3 { op, rd, rs, rt } => r_type(OP_SPECIAL, rs, rt, rd, 0, alu3_funct(op)),
        Op::Shift { op, rd, rt, sa } => r_type(OP_SPECIAL, 0, rt, rd, sa as u32, shift_funct(op)),
        Op::ShiftV { op, rd, rt, rs } => r_type(OP_SPECIAL, rs, rt, rd, 0, shiftv_funct(op)),
        Op::AluImm { op, rt, rs, imm } => i_type(aluimm_opcode(op), rs, rt as u32, imm),
        Op::Lui { rt, imm } => i_type(OP_LUI, 0, rt as u32, imm),
        Op::Mul { op, rd, rs, rt } => {
            let (opc, f) = mul_enc(op);
            r_type(opc, rs, rt, rd, 0, f)
        }
        Op::Div { op, rs, rt } => {
            let (opc, f) = div_enc(op);
            r_type(opc, rs, rt, 0, 0, f)
        }
        Op::Pperm { op, rd, rs, rt } => {
            let (f, sub) = crate::mmi2::perm_encoding(op);
            r_type(OP_MMI, rs, rt, rd, sub, f)
        }
        Op::Pshift { op, rd, rt, sa } => {
            r_type(OP_MMI, 0, rt, rd, sa as u32, crate::mmi2::shift_funct(op))
        }
        Op::Philo { op, rd, rs, rt } => {
            let (f, sub) = crate::mmi2::hilo_encoding(op);
            r_type(OP_MMI, rs, rt, rd, sub, f)
        }
        Op::Qfsrv { rd, rs, rt } => {
            let (f, sub) = crate::mmi2::QFSRV_ENC;
            r_type(OP_MMI, rs, rt, rd, sub, f)
        }
        Op::Mfsa { rd } => r_type(OP_SPECIAL, 0, 0, rd, 0, 0x28),
        Op::Mtsa { rs } => r_type(OP_SPECIAL, rs, 0, 0, 0, 0x29),
        Op::Mtsab { rs, imm } => i_type(OP_REGIMM, rs, 0x18, imm),
        Op::Mtsah { rs, imm } => i_type(OP_REGIMM, rs, 0x19, imm),
        Op::Mfhi { rd } => r_type(OP_SPECIAL, 0, 0, rd, 0, 0x10),
        Op::Mfhi1 { rd } => r_type(OP_MMI, 0, 0, rd, 0, 0x10),
        Op::Mthi1 { rs } => r_type(OP_MMI, rs, 0, 0, 0, 0x11),
        Op::Mflo1 { rd } => r_type(OP_MMI, 0, 0, rd, 0, 0x12),
        Op::Mtlo1 { rs } => r_type(OP_MMI, rs, 0, 0, 0, 0x13),
        Op::Pmfhl { rd, fmt } => r_type(OP_MMI, 0, 0, rd, fmt as u32, 0x30),
        Op::Pmthl { rs } => r_type(OP_MMI, rs, 0, 0, 0, 0x31),
        Op::Mmi { op, rd, rs, rt } => {
            let (f, sub) = crate::mmi::encoding(op);
            r_type(OP_MMI, rs, rt, rd, sub, f)
        }
        Op::Plzcw { rd, rs } => r_type(OP_MMI, rs, 0, rd, 0, 0x04),
        Op::Mthi { rs } => r_type(OP_SPECIAL, rs, 0, 0, 0, 0x11),
        Op::Mflo { rd } => r_type(OP_SPECIAL, 0, 0, rd, 0, 0x12),
        Op::Mtlo { rs } => r_type(OP_SPECIAL, rs, 0, 0, 0, 0x13),
        Op::Mem { op, rt, base, imm } => i_type(mem_opcode(op), base, rt as u32, imm as u16),
        Op::Br2 { op, rs, rt, off } => i_type(br2_opcode(op), rs, rt as u32, off as u16),
        Op::Br1 { op, rs, off } => {
            let (opc, rt) = br1_enc(op);
            i_type(opc, rs, rt, off as u16)
        }
        Op::J { link, index } => {
            let opc = if link { OP_JAL } else { OP_J };
            (opc << 26) | (index & 0x03FF_FFFF)
        }
        Op::Jr { rs } => r_type(OP_SPECIAL, rs, 0, 0, 0, 0x08),
        Op::Jalr { rd, rs } => r_type(OP_SPECIAL, rs, 0, rd, 0, 0x09),
        Op::Syscall { code } => ((code & 0xF_FFFF) << 6) | 0x0C,
        Op::Break { code } => ((code & 0xF_FFFF) << 6) | 0x0D,
        Op::Sync { stype } => r_type(OP_SPECIAL, 0, 0, 0, stype as u32, 0x0F),
        Op::NoEffect { op, rt, base, imm } => {
            let opc = match op {
                NoEffect::Pref => 0x33,
                NoEffect::Cache => 0x2F,
            };
            i_type(opc, base, rt as u32, imm as u16)
        }
        Op::Mfc0 { rt, rd } => r_type(OP_COP0, 0, rt, rd, 0, 0),
        Op::Mfc1 { rt, fs } => r_type(OP_COP1, 0, rt, fs, 0, 0),
        Op::Qmfc2 { rt, fd, il } => r_type(OP_COP2, 1, rt, fd, 0, il as u32),
        Op::Qmtc2 { rt, fd, il } => r_type(OP_COP2, 5, rt, fd, 0, il as u32),
        Op::Cfc2 { rt, rd, il } => r_type(OP_COP2, 2, rt, rd, 0, il as u32),
        Op::Ctc2 { rt, rd, il } => r_type(OP_COP2, 6, rt, rd, 0, il as u32),
        Op::VuUn { op, dest, ft, fs } => {
            cop2_co(true, vu_un_code(op), dest as u32, ft as u32, fs as u32, 0)
        }
        Op::VuClip { fs, ft } => cop2_co(true, 0x1F, VU_DEST_XYZ as u32, ft as u32, fs as u32, 0),
        Op::VuDiv {
            op,
            fs,
            fsf,
            ft,
            ftf,
        } => {
            let code = match op {
                VuDiv::Div => 0x38,
                VuDiv::Sqrt => 0x39,
                VuDiv::Rsqrt => 0x3A,
            };
            let hi = (fsf as u32 & 3) | (ftf as u32 & 3) << 2;
            cop2_co(true, code, hi, ft as u32, fs as u32, 0)
        }
        Op::VuNop { waitq } => cop2_co(true, if waitq { 0x3B } else { 0x2F }, 0, 0, 0, 0),
        Op::VuMtir { it, fs, fsf } => cop2_co(true, 0x3C, fsf as u32 & 3, it as u32, fs as u32, 0),
        Op::VuMfir { dest, ft, is } => cop2_co(true, 0x3D, dest as u32, ft as u32, is as u32, 0),
        Op::VuMem { op, dest, vf, vi } => {
            let (code, ft, fs) = match op {
                VuMemOp::Lqi => (0x34, vf, vi),
                VuMemOp::Sqi => (0x35, vi, vf),
                VuMemOp::Lqd => (0x36, vf, vi),
                VuMemOp::Sqd => (0x37, vi, vf),
                VuMemOp::Ilwr => (0x3E, vf, vi),
                VuMemOp::Iswr => (0x3F, vf, vi),
            };
            cop2_co(true, code, dest as u32, ft as u32, fs as u32, 0)
        }
        Op::VuR {
            op,
            dest,
            ft,
            fs,
            fsf,
        } => match op {
            VuROp::Next => cop2_co(true, 0x40, dest as u32, ft as u32, 0, 0),
            VuROp::Get => cop2_co(true, 0x41, dest as u32, ft as u32, 0, 0),
            VuROp::Init => cop2_co(true, 0x42, fsf as u32 & 3, 0, fs as u32, 0),
            VuROp::Xor => cop2_co(true, 0x43, fsf as u32 & 3, 0, fs as u32, 0),
        },
        Op::VuIalu { op, id, is, it } => {
            let code = match op {
                VuIalu::Add => 0x30,
                VuIalu::Sub => 0x31,
                VuIalu::And => 0x34,
                VuIalu::Or => 0x35,
            };
            cop2_co(false, code, 0, it as u32, is as u32, id as u32)
        }
        Op::VuIaddi { it, is, imm } => {
            cop2_co(false, 0x32, 0, it as u32, is as u32, imm as u8 as u32 & 31)
        }
        Op::VuCallms { imm } => (OP_COP2 << 26) | (1 << 25) | ((imm as u32 & 0x7FFF) << 6) | 0x38,
        Op::VuCallmsr => (OP_COP2 << 26) | (1 << 25) | 0x39,
        Op::Mtc1 { rt, fs } => r_type(OP_COP1, 4, rt, fs, 0, 0),
        Op::Cfc1 { rt, fs } => r_type(OP_COP1, 2, rt, fs, 0, 0),
        Op::Ctc1 { rt, fs } => r_type(OP_COP1, 6, rt, fs, 0, 0),
        Op::Bc1 { op, off } => {
            let c = match op {
                Bc1::F => 0,
                Bc1::T => 1,
                Bc1::Fl => 2,
                Bc1::Tl => 3,
            };
            i_type(OP_COP1, 8, c, off as u16)
        }
        Op::Bc0 { op, off } => {
            let c = match op {
                Bc1::F => 0,
                Bc1::T => 1,
                Bc1::Fl => 2,
                Bc1::Tl => 3,
            };
            i_type(OP_COP0, 8, c, off as u16)
        }
        Op::Mfps { rt, reg } => perf_word(0, rt, reg, 0),
        Op::Mfpc { rt, reg } => perf_word(0, rt, reg, 1),
        Op::Mtps { rt, reg } => perf_word(4, rt, reg, 0),
        Op::Mtpc { rt, reg } => perf_word(4, rt, reg, 1),
        Op::Vu {
            op,
            src,
            acc,
            dest,
            fd,
            fs,
            ft,
        } => {
            let code = vu_code(op, src).expect("valid VU form");
            let ft = if matches!(src, VuSrc::I | VuSrc::Q) {
                0
            } else {
                ft
            };
            let low = if acc {
                ((code >> 2) << 6) | 0x3C | (code & 3)
            } else {
                ((fd as u32 & 31) << 6) | code
            };
            (OP_COP2 << 26)
                | (1 << 25)
                | ((dest as u32 & 15) << 21)
                | ((ft as u32 & 31) << 16)
                | ((fs as u32 & 31) << 11)
                | low
        }
        Op::Fpu { op, fd, fs, ft } => {
            let (fmt, funct) = fpu_enc(op);
            let (d, s, t) = fpu_uses(op);
            let pick = |u: bool, v: u8| if u { v } else { 0 };
            r_type(
                OP_COP1,
                fmt as u8,
                pick(t, ft),
                pick(s, fs),
                pick(d, fd) as u32,
                funct,
            )
        }
        Op::Mtc0 { rt, rd } => r_type(OP_COP0, 4, rt, rd, 0, 0),
        Op::Ei => EI_WORD,
        Op::Di => DI_WORD,
        Op::Eret => ERET_WORD,
        Op::TrapR { op, rs, rt, code } => {
            (OP_SPECIAL << 26)
                | ((rs as u32 & 31) << 21)
                | ((rt as u32 & 31) << 16)
                | ((code as u32 & 0x3FF) << 6)
                | trapr_funct(op)
        }
        Op::TrapI { op, rs, imm } => i_type(OP_REGIMM, rs, trapi_rt(op), imm as u16),
        Op::Reserved(w) => w,
    }
}

/// Target of a conditional branch at `pc`: `pc + 4 + (sext(off) << 2)` (32-bit).
pub fn branch_target(pc: u32, off: i16) -> u32 {
    pc.wrapping_add(4)
        .wrapping_add((off as i32 as u32).wrapping_shl(2))
}

/// Target of `J`/`JAL` at `pc`: `((pc + 4) & 0xF000_0000) | (index << 2)`.
pub fn jump_target(pc: u32, index: u32) -> u32 {
    (pc.wrapping_add(4) & 0xF000_0000) | ((index & 0x03FF_FFFF) << 2)
}

/// Fetches the little-endian instruction word at `addr` (must be 4-aligned and
/// fully inside an executable segment).
pub fn fetch(image: &CodeImage, addr: u64) -> Option<u32> {
    if !addr.is_multiple_of(4) {
        return None;
    }
    image
        .code_bytes(addr, 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

pub const REG_NAMES: [&str; 32] = [
    "zero", "at", "v0", "v1", "a0", "a1", "a2", "a3", "t0", "t1", "t2", "t3", "t4", "t5", "t6",
    "t7", "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "t8", "t9", "k0", "k1", "gp", "sp", "fp",
    "ra",
];

fn rn(r: u8) -> &'static str {
    REG_NAMES[(r & 31) as usize]
}

pub fn alu3_name(op: Alu3) -> &'static str {
    match op {
        Alu3::Add => "add",
        Alu3::Addu => "addu",
        Alu3::Sub => "sub",
        Alu3::Subu => "subu",
        Alu3::And => "and",
        Alu3::Or => "or",
        Alu3::Xor => "xor",
        Alu3::Nor => "nor",
        Alu3::Slt => "slt",
        Alu3::Sltu => "sltu",
        Alu3::Dadd => "dadd",
        Alu3::Daddu => "daddu",
        Alu3::Dsub => "dsub",
        Alu3::Dsubu => "dsubu",
        Alu3::Movz => "movz",
        Alu3::Movn => "movn",
    }
}

pub fn shift_name(op: Shift) -> &'static str {
    match op {
        Shift::Sll => "sll",
        Shift::Srl => "srl",
        Shift::Sra => "sra",
        Shift::Dsll => "dsll",
        Shift::Dsrl => "dsrl",
        Shift::Dsra => "dsra",
        Shift::Dsll32 => "dsll32",
        Shift::Dsrl32 => "dsrl32",
        Shift::Dsra32 => "dsra32",
    }
}

pub fn shiftv_name(op: ShiftV) -> &'static str {
    match op {
        ShiftV::Sllv => "sllv",
        ShiftV::Srlv => "srlv",
        ShiftV::Srav => "srav",
        ShiftV::Dsllv => "dsllv",
        ShiftV::Dsrlv => "dsrlv",
        ShiftV::Dsrav => "dsrav",
    }
}

pub fn aluimm_name(op: AluImm) -> &'static str {
    match op {
        AluImm::Addi => "addi",
        AluImm::Addiu => "addiu",
        AluImm::Slti => "slti",
        AluImm::Sltiu => "sltiu",
        AluImm::Andi => "andi",
        AluImm::Ori => "ori",
        AluImm::Xori => "xori",
        AluImm::Daddi => "daddi",
        AluImm::Daddiu => "daddiu",
    }
}

pub fn mul_name(op: Mul) -> &'static str {
    match op {
        Mul::Mult => "mult",
        Mul::Multu => "multu",
        Mul::Madd => "madd",
        Mul::Maddu => "maddu",
        Mul::Mult1 => "mult1",
        Mul::Multu1 => "multu1",
        Mul::Madd1 => "madd1",
        Mul::Maddu1 => "maddu1",
    }
}

pub fn mem_name(op: Mem) -> &'static str {
    match op {
        Mem::Lb => "lb",
        Mem::Lbu => "lbu",
        Mem::Lh => "lh",
        Mem::Lhu => "lhu",
        Mem::Lw => "lw",
        Mem::Lwu => "lwu",
        Mem::Ld => "ld",
        Mem::Sb => "sb",
        Mem::Sh => "sh",
        Mem::Sw => "sw",
        Mem::Sd => "sd",
        Mem::Lwl => "lwl",
        Mem::Lwr => "lwr",
        Mem::Swl => "swl",
        Mem::Swr => "swr",
        Mem::Ldl => "ldl",
        Mem::Ldr => "ldr",
        Mem::Sdl => "sdl",
        Mem::Sdr => "sdr",
        Mem::Lq => "lq",
        Mem::Sq => "sq",
        Mem::Lwc1 => "lwc1",
        Mem::Swc1 => "swc1",
        Mem::Lqc2 => "lqc2",
        Mem::Sqc2 => "sqc2",
    }
}

pub fn br2_name(op: Br2) -> &'static str {
    match op {
        Br2::Beq => "beq",
        Br2::Bne => "bne",
        Br2::Beql => "beql",
        Br2::Bnel => "bnel",
    }
}

pub fn br1_name(op: Br1) -> &'static str {
    match op {
        Br1::Blez => "blez",
        Br1::Bgtz => "bgtz",
        Br1::Bltz => "bltz",
        Br1::Bgez => "bgez",
        Br1::Bltzal => "bltzal",
        Br1::Bgezal => "bgezal",
        Br1::Blezl => "blezl",
        Br1::Bgtzl => "bgtzl",
        Br1::Bltzl => "bltzl",
        Br1::Bgezl => "bgezl",
        Br1::Bltzall => "bltzall",
        Br1::Bgezall => "bgezall",
    }
}

pub fn trapr_name(op: TrapR) -> &'static str {
    match op {
        TrapR::Tge => "tge",
        TrapR::Tgeu => "tgeu",
        TrapR::Tlt => "tlt",
        TrapR::Tltu => "tltu",
        TrapR::Teq => "teq",
        TrapR::Tne => "tne",
    }
}

pub fn trapi_name(op: TrapI) -> &'static str {
    match op {
        TrapI::Tgei => "tgei",
        TrapI::Tgeiu => "tgeiu",
        TrapI::Tlti => "tlti",
        TrapI::Tltiu => "tltiu",
        TrapI::Teqi => "teqi",
        TrapI::Tnei => "tnei",
    }
}

/// Disassembles `op` located at `pc`. Register names are ABI names; branch and
/// jump targets are absolute hex addresses.
pub fn disasm(op: &Op, pc: u64) -> String {
    let pc32 = pc as u32;
    match *op {
        Op::Shift {
            op: Shift::Sll,
            rd: 0,
            rt: 0,
            sa: 0,
        } => "nop".into(),
        Op::Alu3 { op, rd, rs, rt } => {
            format!("{} {}, {}, {}", alu3_name(op), rn(rd), rn(rs), rn(rt))
        }
        Op::Shift { op, rd, rt, sa } => {
            format!("{} {}, {}, {}", shift_name(op), rn(rd), rn(rt), sa)
        }
        Op::ShiftV { op, rd, rt, rs } => {
            format!("{} {}, {}, {}", shiftv_name(op), rn(rd), rn(rt), rn(rs))
        }
        Op::AluImm { op, rt, rs, imm } => match op {
            AluImm::Andi | AluImm::Ori | AluImm::Xori => {
                format!("{} {}, {}, {:#x}", aluimm_name(op), rn(rt), rn(rs), imm)
            }
            _ => format!("{} {}, {}, {}", aluimm_name(op), rn(rt), rn(rs), imm as i16),
        },
        Op::Lui { rt, imm } => format!("lui {}, {:#x}", rn(rt), imm),
        Op::Mul { op, rd, rs, rt } => {
            format!("{} {}, {}, {}", mul_name(op), rn(rd), rn(rs), rn(rt))
        }
        Op::Div { op, rs, rt } => {
            let m = match op {
                Div::Div => "div",
                Div::Divu => "divu",
                Div::Div1 => "div1",
                Div::Divu1 => "divu1",
            };
            format!("{m} {}, {}", rn(rs), rn(rt))
        }
        Op::Mfhi { rd } => format!("mfhi {}", rn(rd)),
        Op::Mfhi1 { rd } => format!("mfhi1 {}", rn(rd)),
        Op::Pperm { op, rd, rs, rt } => {
            let n = crate::mmi2::perm_name(op);
            if crate::mmi2::perm_is_unary(op) {
                format!("{n} {}, {}", rn(rd), rn(rt))
            } else {
                format!("{n} {}, {}, {}", rn(rd), rn(rs), rn(rt))
            }
        }
        Op::Pshift { op, rd, rt, sa } => {
            format!(
                "{} {}, {}, {sa}",
                crate::mmi2::shift_name(op),
                rn(rd),
                rn(rt)
            )
        }
        Op::Philo { op, rd, rs, rt } => {
            let n = crate::mmi2::hilo_name(op);
            match crate::mmi2::hilo_operands(op) {
                (false, _, _) => format!("{n} {}", rn(rd)),
                (true, false, _) => format!("{n} {}", rn(rs)),
                (true, true, false) => format!("{n} {}, {}", rn(rs), rn(rt)),
                _ => format!("{n} {}, {}, {}", rn(rd), rn(rs), rn(rt)),
            }
        }
        Op::Qfsrv { rd, rs, rt } => format!("qfsrv {}, {}, {}", rn(rd), rn(rs), rn(rt)),
        Op::Mfsa { rd } => format!("mfsa {}", rn(rd)),
        Op::Mtsa { rs } => format!("mtsa {}", rn(rs)),
        Op::Mtsab { rs, imm } => format!("mtsab {}, {imm:#x}", rn(rs)),
        Op::Mtsah { rs, imm } => format!("mtsah {}, {imm:#x}", rn(rs)),
        Op::Mflo1 { rd } => format!("mflo1 {}", rn(rd)),
        Op::Mthi1 { rs } => format!("mthi1 {}", rn(rs)),
        Op::Mtlo1 { rs } => format!("mtlo1 {}", rn(rs)),
        Op::Pmfhl { rd, fmt } => {
            let f = ["lw", "uw", "slw", "lh", "sh"][fmt as usize % 5];
            format!("pmfhl.{f} {}", rn(rd))
        }
        Op::Pmthl { rs } => format!("pmthl.lw {}", rn(rs)),
        Op::Mmi { op, rd, rs, rt } => {
            format!(
                "{} {}, {}, {}",
                crate::mmi::name(op),
                rn(rd),
                rn(rs),
                rn(rt)
            )
        }
        Op::Plzcw { rd, rs } => format!("plzcw {}, {}", rn(rd), rn(rs)),
        Op::Mflo { rd } => format!("mflo {}", rn(rd)),
        Op::Mthi { rs } => format!("mthi {}", rn(rs)),
        Op::Mtlo { rs } => format!("mtlo {}", rn(rs)),
        Op::Mem {
            op: op @ (Mem::Lwc1 | Mem::Swc1),
            rt,
            base,
            imm,
        } => format!("{} $f{rt}, {}({})", mem_name(op), imm, rn(base)),
        Op::Mem {
            op: op @ (Mem::Lqc2 | Mem::Sqc2),
            rt,
            base,
            imm,
        } => format!("{} $vf{rt}, {}({})", mem_name(op), imm, rn(base)),
        Op::Mem { op, rt, base, imm } => {
            format!("{} {}, {}({})", mem_name(op), rn(rt), imm, rn(base))
        }
        Op::Br2 { op, rs, rt, off } => format!(
            "{} {}, {}, {:#x}",
            br2_name(op),
            rn(rs),
            rn(rt),
            branch_target(pc32, off)
        ),
        Op::Br1 { op, rs, off } => format!(
            "{} {}, {:#x}",
            br1_name(op),
            rn(rs),
            branch_target(pc32, off)
        ),
        Op::J { link, index } => format!(
            "{} {:#x}",
            if link { "jal" } else { "j" },
            jump_target(pc32, index)
        ),
        Op::Jr { rs } => format!("jr {}", rn(rs)),
        Op::Jalr { rd: 31, rs } => format!("jalr {}", rn(rs)),
        Op::Jalr { rd, rs } => format!("jalr {}, {}", rn(rd), rn(rs)),
        Op::Syscall { code: 0 } => "syscall".into(),
        Op::Syscall { code } => format!("syscall {code:#x}"),
        Op::Break { code: 0 } => "break".into(),
        Op::Break { code } => format!("break {code:#x}"),
        Op::Sync { stype: 0 } => "sync".into(),
        Op::Sync { stype: 0x10 } => "sync.p".into(),
        Op::Sync { stype } => format!("sync {stype:#x}"),
        Op::NoEffect { op, rt, base, imm } => {
            let m = match op {
                NoEffect::Pref => "pref",
                NoEffect::Cache => "cache",
            };
            format!("{m} {rt:#x}, {imm}({})", REG_NAMES[base as usize])
        }
        Op::Mfc0 { rt, rd } => format!("mfc0 {}, ${rd}", rn(rt)),
        Op::Mfc1 { rt, fs } => format!("mfc1 {}, $f{fs}", rn(rt)),
        Op::Qmfc2 { rt, fd, il } => {
            format!("qmfc2{} {}, $vf{fd}", if il { ".i" } else { "" }, rn(rt))
        }
        Op::Qmtc2 { rt, fd, il } => {
            format!("qmtc2{} {}, $vf{fd}", if il { ".i" } else { "" }, rn(rt))
        }
        Op::Mtc1 { rt, fs } => format!("mtc1 {}, $f{fs}", rn(rt)),
        Op::Cfc2 { rt, rd, il } => {
            format!("cfc2{} {}, $vi{rd}", if il { ".i" } else { "" }, rn(rt))
        }
        Op::Ctc2 { rt, rd, il } => {
            format!("ctc2{} {}, $vi{rd}", if il { ".i" } else { "" }, rn(rt))
        }
        Op::VuUn { op, dest, ft, fs } => {
            let m = match op {
                VuUnary::Move => "vmove".to_string(),
                VuUnary::Mr32 => "vmr32".to_string(),
                VuUnary::Abs => "vabs".to_string(),
                VuUnary::Itof(n) => {
                    format!("vitof{}", pc_port_ir::ps2vu::FIX_SHIFTS[n as usize & 3])
                }
                VuUnary::Ftoi(n) => {
                    format!("vftoi{}", pc_port_ir::ps2vu::FIX_SHIFTS[n as usize & 3])
                }
            };
            format!("{m}.{} $vf{ft}, $vf{fs}", vu_dest_name(dest))
        }
        Op::VuClip { fs, ft } => format!("vclipw.xyz $vf{fs}, $vf{ft}w"),
        Op::VuDiv {
            op,
            fs,
            fsf,
            ft,
            ftf,
        } => {
            let l = |f: u8| ["x", "y", "z", "w"][f as usize & 3];
            match op {
                VuDiv::Div => format!("vdiv Q, $vf{fs}{}, $vf{ft}{}", l(fsf), l(ftf)),
                VuDiv::Sqrt => format!("vsqrt Q, $vf{ft}{}", l(ftf)),
                VuDiv::Rsqrt => format!("vrsqrt Q, $vf{fs}{}, $vf{ft}{}", l(fsf), l(ftf)),
            }
        }
        Op::VuNop { waitq } => (if waitq { "vwaitq" } else { "vnop" }).to_string(),
        Op::VuMtir { it, fs, fsf } => {
            format!(
                "vmtir $vi{it}, $vf{fs}{}",
                ["x", "y", "z", "w"][fsf as usize & 3]
            )
        }
        Op::VuMfir { dest, ft, is } => format!("vmfir.{} $vf{ft}, $vi{is}", vu_dest_name(dest)),
        Op::VuMem { op, dest, vf, vi } => {
            let d = vu_dest_name(dest);
            match op {
                VuMemOp::Ilwr => format!("vilwr.{d} $vi{vf}, ($vi{vi})"),
                VuMemOp::Iswr => format!("viswr.{d} $vi{vf}, ($vi{vi})"),
                VuMemOp::Lqi => format!("vlqi.{d} $vf{vf}, ($vi{vi}++)"),
                VuMemOp::Sqi => format!("vsqi.{d} $vf{vf}, ($vi{vi}++)"),
                VuMemOp::Lqd => format!("vlqd.{d} $vf{vf}, (--$vi{vi})"),
                VuMemOp::Sqd => format!("vsqd.{d} $vf{vf}, (--$vi{vi})"),
            }
        }
        Op::VuR {
            op,
            dest,
            ft,
            fs,
            fsf,
        } => {
            let l = ["x", "y", "z", "w"][fsf as usize & 3];
            match op {
                VuROp::Next => format!("vrnext.{} $vf{ft}, R", vu_dest_name(dest)),
                VuROp::Get => format!("vrget.{} $vf{ft}, R", vu_dest_name(dest)),
                VuROp::Init => format!("vrinit R, $vf{fs}{l}"),
                VuROp::Xor => format!("vrxor R, $vf{fs}{l}"),
            }
        }
        Op::VuIalu { op, id, is, it } => {
            let m = match op {
                VuIalu::Add => "viadd",
                VuIalu::Sub => "visub",
                VuIalu::And => "viand",
                VuIalu::Or => "vior",
            };
            format!("{m} $vi{id}, $vi{is}, $vi{it}")
        }
        Op::VuIaddi { it, is, imm } => format!("viaddi $vi{it}, $vi{is}, {imm}"),
        Op::VuCallms { imm } => format!("vcallms {:#x}", imm as u32 * 8),
        Op::VuCallmsr => "vcallmsr $vi27".to_string(),
        Op::Cfc1 { rt, fs } => format!("cfc1 {}, ${fs}", rn(rt)),
        Op::Ctc1 { rt, fs } => format!("ctc1 {}, ${fs}", rn(rt)),
        Op::Bc1 { op, off } => format!("{} {:#x}", bc1_name(op), branch_target(pc32, off)),
        Op::Bc0 { op, off } => format!("{} {:#x}", bc0_name(op), branch_target(pc32, off)),
        Op::Mfps { rt, reg } => format!("mfps {}, {reg}", rn(rt)),
        Op::Mtps { rt, reg } => format!("mtps {}, {reg}", rn(rt)),
        Op::Mfpc { rt, reg } => format!("mfpc {}, {reg}", rn(rt)),
        Op::Mtpc { rt, reg } => format!("mtpc {}, {reg}", rn(rt)),
        Op::Vu {
            op,
            src,
            acc,
            dest,
            fd,
            fs,
            ft,
        } => {
            let d = if acc {
                "ACC".to_string()
            } else {
                format!("$vf{fd}")
            };
            let t = match src {
                VuSrc::Vec => format!("$vf{ft}"),
                VuSrc::Bc(b) => format!("$vf{ft}{}", ["x", "y", "z", "w"][b as usize & 3]),
                VuSrc::I => "I".to_string(),
                VuSrc::Q => "Q".to_string(),
            };
            format!(
                "{}.{} {d}, $vf{fs}, {t}",
                vu_name(op, src, acc),
                vu_dest_name(dest)
            )
        }
        Op::Fpu { op, fd, fs, ft } => {
            let (d, s, t) = fpu_uses(op);
            let regs: Vec<String> = [(d, fd), (s, fs), (t, ft)]
                .iter()
                .filter(|(u, _)| *u)
                .map(|(_, r)| format!("$f{r}"))
                .collect();
            format!("{} {}", fpu_name(op), regs.join(", "))
        }
        Op::Mtc0 { rt, rd } => format!("mtc0 {}, ${rd}", rn(rt)),
        Op::Ei => "ei".into(),
        Op::Di => "di".into(),
        Op::Eret => "eret".into(),
        Op::TrapR {
            op,
            rs,
            rt,
            code: 0,
        } => format!("{} {}, {}", trapr_name(op), rn(rs), rn(rt)),
        Op::TrapR { op, rs, rt, code } => {
            format!("{} {}, {}, {:#x}", trapr_name(op), rn(rs), rn(rt), code)
        }
        Op::TrapI { op, rs, imm } => format!("{} {}, {}", trapi_name(op), rn(rs), imm),
        Op::Reserved(w) => format!(".word {w:#010x}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_encodings() {
        // Canonical words, checked by hand against the MIPS/R5900 opcode maps.
        assert_eq!(
            decode(0),
            Op::Shift {
                op: Shift::Sll,
                rd: 0,
                rt: 0,
                sa: 0
            }
        );
        assert_eq!(disasm(&decode(0), 0), "nop");
        // addiu sp, sp, -16: 001001 11101 11101 0xFFF0 = 0x27BDFFF0
        assert_eq!(
            decode(0x27BD_FFF0),
            Op::AluImm {
                op: AluImm::Addiu,
                rt: 29,
                rs: 29,
                imm: 0xFFF0
            }
        );
        assert_eq!(disasm(&decode(0x27BD_FFF0), 0), "addiu sp, sp, -16");
        // jr ra: rs=31, funct 8 = 0x03E00008
        assert_eq!(decode(0x03E0_0008), Op::Jr { rs: 31 });
        assert_eq!(disasm(&decode(0x03E0_0008), 0), "jr ra");
        // lw v0, 4(sp): 100011 11101 00010 0x0004 = 0x8FA20004
        assert_eq!(disasm(&decode(0x8FA2_0004), 0), "lw v0, 4(sp)");
        // jal 0x00100000 at pc 0x1000: index = 0x40000 → 0x0C040000
        assert_eq!(disasm(&decode(0x0C04_0000), 0x1000), "jal 0x100000");
        // beq zero, zero, -1 at 0x100: target 0x100 + 4 - 4 = 0x100
        assert_eq!(disasm(&decode(0x1000_FFFF), 0x100), "beq zero, zero, 0x100");
        // madd a0, a1, a2 (MMI): 011100 00101 00110 00100 00000 000000 = 0x70A62000
        assert_eq!(
            decode(0x70A6_2000),
            Op::Mul {
                op: Mul::Madd,
                rd: 4,
                rs: 5,
                rt: 6
            }
        );
        assert_eq!(disasm(&decode(0x70A6_2001), 0), "maddu a0, a1, a2");
        // mult v0, a0, a1: SPECIAL rs=4 rt=5 rd=2 funct 0x18 = 0x00851018
        assert_eq!(disasm(&decode(0x0085_1018), 0), "mult v0, a0, a1");
        // jalr ra, t9 = 0x0320F809
        assert_eq!(disasm(&decode(0x0320_F809), 0), "jalr t9");
        assert_eq!(disasm(&decode(0x0000_000C), 0), "syscall");
        // The first instruction TyraCraft's crt0 stopped on: sq zero, 0(v0).
        assert_eq!(disasm(&decode(0x7C40_0000), 0), "sq zero, 0(v0)");
        assert_eq!(disasm(&decode(0x7800_0000), 0), "lq zero, 0(zero)");
        // The second TyraCraft stop: mfc0 v0, $12 (Status).
        assert_eq!(disasm(&decode(0x4002_6000), 0), "mfc0 v0, $12");
        assert_eq!(disasm(&decode(0x4082_6000), 0), "mtc0 v0, $12");
        // The third TyraCraft stop: lwc1 $f0, 5852(a0).
        assert_eq!(
            decode(0xC480_16DC),
            Op::Mem {
                op: Mem::Lwc1,
                rt: 0,
                base: 4,
                imm: 0x16DC
            }
        );
        assert_eq!(disasm(&decode(0xC480_16DC), 0), "lwc1 $f0, 5852(a0)");
        assert_eq!(disasm(&decode(0x4482_0000), 0), "mtc1 v0, $f0");
        // The fourth TyraCraft stop: lqc2 $vf1, 0(a1).
        assert_eq!(disasm(&decode(0xD8A1_0000), 0), "lqc2 $vf1, 0(a1)");
        assert_eq!(disasm(&decode(0x48A2_0801), 0), "qmtc2.i v0, $vf1");
        // The fifth TyraCraft stop: pmfhl.lw v0.
        assert_eq!(disasm(&decode(0x7000_1030), 0), "pmfhl.lw v0");
        assert_eq!(disasm(&decode(0x7000_10B0), 0), "pmfhl.slw v0");
        assert_eq!(decode(0x7000_1170), Op::Reserved(0x7000_1170)); // pmfhl fmt 5
                                                                    // MF0/MT0 variants of rd 24 stay reserved.
        assert_eq!(decode(0x4002_C001), Op::Reserved(0x4002_C001));
        assert_eq!(disasm(&decode(0x4002_C801), 0), "mfpc v0, 0");
    }

    #[test]
    fn targets() {
        assert_eq!(branch_target(0x10, -1), 0x10);
        assert_eq!(branch_target(0x10, 0), 0x14);
        assert_eq!(branch_target(0x0, -2), 0xFFFF_FFFC);
        assert_eq!(jump_target(0x8FFF_FFFC, 1), 0x9000_0004);
        assert_eq!(jump_target(0x1000, 0x03FF_FFFF), 0x0FFF_FFFC);
    }
}
