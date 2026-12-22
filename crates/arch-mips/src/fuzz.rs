// SPDX-License-Identifier: GPL-3.0-or-later
//! Random MIPS R5900 program generator for differential fuzzing.
//!
//! Covers all step-1 mnemonics ([`all_kinds`]), weighted towards ordinary
//! ALU/memory/branch code. Registers come mostly from a small set (including
//! `r0` and `ra`) to create data dependencies; memory accesses use bases that
//! are sometimes forced to alignment so both aligned and misaligned addresses
//! occur. Branches go forward within the program or far away (exit), so most
//! runs terminate; `jr` through a register holding a link address can still
//! loop (the difftest skips such cases). Loops are covered by hand-written
//! tests.

use crate::isa::NoEffect;
use crate::isa::{
    self, encode, Alu3, AluImm, Bc1, Br1, Br2, Div, Fpu, Mem, Mul, Op, Shift, ShiftV, TrapI, TrapR,
    VuArith, VuDiv, VuIalu, VuSrc, VuUnary,
};
use crate::ARCH_NAME;
use pc_port_core::{CodeImage, Segment, SplitMix64, Symbol};

/// One instruction kind (= one mnemonic).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Alu3(Alu3),
    Shift(Shift),
    ShiftV(ShiftV),
    AluImm(AluImm),
    Lui,
    Mul(Mul),
    Div(Div),
    Mfhi,
    Mflo,
    Mthi,
    Mtlo,
    Mfc0,
    Mtc0,
    Mfc1,
    Mtc1,
    Cfc1,
    Ctc1,
    Fpu(Fpu),
    Vu(VuArith, VuSrc, bool),
    /// VU0 move/convert (D54).
    VuUn(VuUnary),
    VuClip,
    VuDiv(VuDiv),
    /// `VNOP` (false) / `VWAITQ` (true).
    VuNop(bool),
    VuMtir,
    VuMfir,
    /// VU0 data memory (D93).
    VuMem(isa::VuMemOp),
    /// VU0 R register ops (D93).
    VuR(isa::VuROp),
    VuIalu(VuIalu),
    VuIaddi,
    /// Trap `TRAP_VU` (no microcode yet).
    VuCallms,
    VuCallmsr,
    Cfc2,
    Ctc2,
    Bc1(Bc1),
    /// DMAC CPCOND branches (D95).
    Bc0(Bc1),
    /// COP0 performance counters (D95).
    Mfps,
    Mtps,
    Mfpc,
    Mtpc,
    Qmfc2,
    Qmtc2,
    Mfhi1,
    Mflo1,
    Mthi1,
    Mtlo1,
    Pmfhl(u8),
    Pmthl,
    /// MMI part 1 lane ops (D65).
    Mmi(crate::mmi::Pmmi),
    Plzcw,
    /// MMI part 2 (D66).
    Pperm(crate::mmi2::Pperm),
    Pshift(crate::mmi2::Pshift),
    Philo(crate::mmi2::Philo),
    Qfsrv,
    Mfsa,
    Mtsa,
    Mtsab,
    Mtsah,
    Mem(Mem),
    Br2(Br2),
    Br1(Br1),
    J,
    Jal,
    Jr,
    Jalr,
    Syscall,
    Break,
    Sync,
    NoEffect(NoEffect),
    Ei,
    Di,
    TrapR(TrapR),
    TrapI(TrapI),
}

/// All instruction kinds (step-1 scope plus the VU0 macro forms).
pub fn all_kinds() -> Vec<Kind> {
    use Kind as K;
    let mut v = Vec::with_capacity(378);
    v.extend(
        [
            Alu3::Add,
            Alu3::Addu,
            Alu3::Sub,
            Alu3::Subu,
            Alu3::And,
            Alu3::Or,
            Alu3::Xor,
            Alu3::Nor,
            Alu3::Slt,
            Alu3::Sltu,
            Alu3::Dadd,
            Alu3::Daddu,
            Alu3::Dsub,
            Alu3::Dsubu,
            Alu3::Movz,
            Alu3::Movn,
        ]
        .map(K::Alu3),
    );
    v.extend(
        [
            Shift::Sll,
            Shift::Srl,
            Shift::Sra,
            Shift::Dsll,
            Shift::Dsrl,
            Shift::Dsra,
            Shift::Dsll32,
            Shift::Dsrl32,
            Shift::Dsra32,
        ]
        .map(K::Shift),
    );
    v.extend(
        [
            ShiftV::Sllv,
            ShiftV::Srlv,
            ShiftV::Srav,
            ShiftV::Dsllv,
            ShiftV::Dsrlv,
            ShiftV::Dsrav,
        ]
        .map(K::ShiftV),
    );
    v.extend(
        [
            AluImm::Addi,
            AluImm::Addiu,
            AluImm::Slti,
            AluImm::Sltiu,
            AluImm::Andi,
            AluImm::Ori,
            AluImm::Xori,
            AluImm::Daddi,
            AluImm::Daddiu,
        ]
        .map(K::AluImm),
    );
    v.push(K::Lui);
    v.extend(
        [
            Mul::Mult,
            Mul::Multu,
            Mul::Madd,
            Mul::Maddu,
            Mul::Mult1,
            Mul::Multu1,
            Mul::Madd1,
            Mul::Maddu1,
        ]
        .map(K::Mul),
    );
    v.extend([Div::Div, Div::Divu, Div::Div1, Div::Divu1].map(K::Div));
    v.extend([
        K::Mfhi,
        K::Mflo,
        K::Mthi,
        K::Mtlo,
        K::Mfc0,
        K::Mtc0,
        K::Mfc1,
        K::Mtc1,
        K::Qmfc2,
        K::Qmtc2,
        K::Mfhi1,
        K::Mflo1,
        K::Mthi1,
        K::Mtlo1,
        K::Pmfhl(0),
        K::Pmfhl(1),
        K::Pmfhl(2),
        K::Pmfhl(3),
        K::Pmfhl(4),
        K::Pmthl,
    ]);
    v.extend(crate::mmi::ALL.map(K::Mmi));
    v.push(K::Plzcw);
    v.extend(crate::mmi2::ALL_PERM.map(K::Pperm));
    v.extend(crate::mmi2::ALL_SHIFT.map(K::Pshift));
    v.extend(crate::mmi2::ALL_HILO.map(K::Philo));
    v.extend([K::Qfsrv, K::Mfsa, K::Mtsa, K::Mtsab, K::Mtsah]);
    v.extend([K::Cfc1, K::Ctc1]);
    v.extend(Fpu::ALL.map(K::Fpu));
    v.extend(isa::vu_forms().into_iter().map(|(o, s, a)| K::Vu(o, s, a)));
    v.extend(
        [VuUnary::Move, VuUnary::Mr32, VuUnary::Abs]
            .into_iter()
            .chain((0..4).map(VuUnary::Itof))
            .chain((0..4).map(VuUnary::Ftoi))
            .map(K::VuUn),
    );
    v.push(K::VuClip);
    v.extend([VuDiv::Div, VuDiv::Sqrt, VuDiv::Rsqrt].map(K::VuDiv));
    v.extend([K::VuNop(false), K::VuNop(true), K::VuMtir, K::VuMfir]);
    v.extend(
        [
            isa::VuMemOp::Ilwr,
            isa::VuMemOp::Iswr,
            isa::VuMemOp::Lqi,
            isa::VuMemOp::Sqi,
            isa::VuMemOp::Lqd,
            isa::VuMemOp::Sqd,
        ]
        .map(K::VuMem),
    );
    v.extend(
        [
            isa::VuROp::Next,
            isa::VuROp::Get,
            isa::VuROp::Init,
            isa::VuROp::Xor,
        ]
        .map(K::VuR),
    );
    v.extend([VuIalu::Add, VuIalu::Sub, VuIalu::And, VuIalu::Or].map(K::VuIalu));
    v.extend([K::VuIaddi, K::VuCallms, K::VuCallmsr, K::Cfc2, K::Ctc2]);
    v.extend([Bc1::F, Bc1::T, Bc1::Fl, Bc1::Tl].map(K::Bc1));
    v.extend([Bc1::F, Bc1::T, Bc1::Fl, Bc1::Tl].map(K::Bc0));
    v.extend([K::Mfps, K::Mtps, K::Mfpc, K::Mtpc]);
    v.extend(
        [
            Mem::Lb,
            Mem::Lbu,
            Mem::Lh,
            Mem::Lhu,
            Mem::Lw,
            Mem::Lwu,
            Mem::Ld,
            Mem::Sb,
            Mem::Sh,
            Mem::Sw,
            Mem::Lwl,
            Mem::Lwr,
            Mem::Swl,
            Mem::Swr,
            Mem::Ldl,
            Mem::Ldr,
            Mem::Sdl,
            Mem::Sdr,
            Mem::Lq,
            Mem::Sq,
            Mem::Sd,
            Mem::Lwc1,
            Mem::Swc1,
            Mem::Lqc2,
            Mem::Sqc2,
        ]
        .map(K::Mem),
    );
    v.extend([Br2::Beq, Br2::Bne, Br2::Beql, Br2::Bnel].map(K::Br2));
    v.extend(
        [
            Br1::Blez,
            Br1::Bgtz,
            Br1::Bltz,
            Br1::Bgez,
            Br1::Bltzal,
            Br1::Bgezal,
            Br1::Blezl,
            Br1::Bgtzl,
            Br1::Bltzl,
            Br1::Bgezl,
            Br1::Bltzall,
            Br1::Bgezall,
        ]
        .map(K::Br1),
    );
    v.extend([K::J, K::Jal, K::Jr, K::Jalr, K::Syscall, K::Break, K::Sync]);
    v.extend([
        K::NoEffect(NoEffect::Pref),
        K::NoEffect(NoEffect::Cache),
        K::Ei,
        K::Di,
    ]);
    v.extend(
        [
            TrapR::Tge,
            TrapR::Tgeu,
            TrapR::Tlt,
            TrapR::Tltu,
            TrapR::Teq,
            TrapR::Tne,
        ]
        .map(K::TrapR),
    );
    v.extend(
        [
            TrapI::Tgei,
            TrapI::Tgeiu,
            TrapI::Tlti,
            TrapI::Tltiu,
            TrapI::Teqi,
            TrapI::Tnei,
        ]
        .map(K::TrapI),
    );
    v
}

impl Kind {
    pub fn mnemonic(self) -> String {
        let name: &'static str = match self {
            Kind::Alu3(o) => isa::alu3_name(o),
            Kind::Shift(o) => isa::shift_name(o),
            Kind::ShiftV(o) => isa::shiftv_name(o),
            Kind::AluImm(o) => isa::aluimm_name(o),
            Kind::Lui => "lui",
            Kind::Mul(o) => isa::mul_name(o),
            Kind::Div(Div::Div) => "div",
            Kind::Div(Div::Divu) => "divu",
            Kind::Div(Div::Div1) => "div1",
            Kind::Div(Div::Divu1) => "divu1",
            Kind::Mfhi => "mfhi",
            Kind::Mflo => "mflo",
            Kind::Mthi => "mthi",
            Kind::Mtlo => "mtlo",
            Kind::Mfc0 => "mfc0",
            Kind::Mtc0 => "mtc0",
            Kind::Mfc1 => "mfc1",
            Kind::Mtc1 => "mtc1",
            Kind::Cfc1 => "cfc1",
            Kind::Ctc1 => "ctc1",
            Kind::Fpu(o) => isa::fpu_name(o),
            Kind::Vu(o, s, a) => return isa::vu_name(o, s, a),
            Kind::VuUn(VuUnary::Move) => "vmove",
            Kind::VuUn(VuUnary::Mr32) => "vmr32",
            Kind::VuUn(VuUnary::Abs) => "vabs",
            Kind::VuUn(VuUnary::Itof(n)) => {
                ["vitof0", "vitof4", "vitof12", "vitof15"][n as usize & 3]
            }
            Kind::VuUn(VuUnary::Ftoi(n)) => {
                ["vftoi0", "vftoi4", "vftoi12", "vftoi15"][n as usize & 3]
            }
            Kind::VuClip => "vclip",
            Kind::VuDiv(VuDiv::Div) => "vdiv",
            Kind::VuDiv(VuDiv::Sqrt) => "vsqrt",
            Kind::VuDiv(VuDiv::Rsqrt) => "vrsqrt",
            Kind::VuNop(false) => "vnop",
            Kind::VuNop(true) => "vwaitq",
            Kind::VuMtir => "vmtir",
            Kind::VuMfir => "vmfir",
            Kind::VuMem(isa::VuMemOp::Ilwr) => "vilwr",
            Kind::VuMem(isa::VuMemOp::Iswr) => "viswr",
            Kind::VuMem(isa::VuMemOp::Lqi) => "vlqi",
            Kind::VuMem(isa::VuMemOp::Sqi) => "vsqi",
            Kind::VuMem(isa::VuMemOp::Lqd) => "vlqd",
            Kind::VuMem(isa::VuMemOp::Sqd) => "vsqd",
            Kind::VuR(isa::VuROp::Next) => "vrnext",
            Kind::VuR(isa::VuROp::Get) => "vrget",
            Kind::VuR(isa::VuROp::Init) => "vrinit",
            Kind::VuR(isa::VuROp::Xor) => "vrxor",
            Kind::VuIalu(VuIalu::Add) => "viadd",
            Kind::VuIalu(VuIalu::Sub) => "visub",
            Kind::VuIalu(VuIalu::And) => "viand",
            Kind::VuIalu(VuIalu::Or) => "vior",
            Kind::VuIaddi => "viaddi",
            Kind::VuCallms => "vcallms",
            Kind::VuCallmsr => "vcallmsr",
            Kind::Cfc2 => "cfc2",
            Kind::Ctc2 => "ctc2",
            Kind::Bc1(o) => isa::bc1_name(o),
            Kind::Bc0(o) => isa::bc0_name(o),
            Kind::Mfps => "mfps",
            Kind::Mtps => "mtps",
            Kind::Mfpc => "mfpc",
            Kind::Mtpc => "mtpc",
            Kind::Qmfc2 => "qmfc2",
            Kind::Qmtc2 => "qmtc2",
            Kind::Mfhi1 => "mfhi1",
            Kind::Mflo1 => "mflo1",
            Kind::Mthi1 => "mthi1",
            Kind::Mtlo1 => "mtlo1",
            Kind::Pmfhl(0) => "pmfhl.lw",
            Kind::Pmfhl(1) => "pmfhl.uw",
            Kind::Pmfhl(2) => "pmfhl.slw",
            Kind::Pmfhl(4) => "pmfhl.sh",
            Kind::Pmfhl(_) => "pmfhl.lh",
            Kind::Pmthl => "pmthl.lw",
            Kind::Mmi(o) => crate::mmi::name(o),
            Kind::Plzcw => "plzcw",
            Kind::Pperm(o) => crate::mmi2::perm_name(o),
            Kind::Pshift(o) => crate::mmi2::shift_name(o),
            Kind::Philo(o) => crate::mmi2::hilo_name(o),
            Kind::Qfsrv => "qfsrv",
            Kind::Mfsa => "mfsa",
            Kind::Mtsa => "mtsa",
            Kind::Mtsab => "mtsab",
            Kind::Mtsah => "mtsah",
            Kind::Mem(o) => isa::mem_name(o),
            Kind::Br2(o) => isa::br2_name(o),
            Kind::Br1(o) => isa::br1_name(o),
            Kind::J => "j",
            Kind::Jal => "jal",
            Kind::Jr => "jr",
            Kind::Jalr => "jalr",
            Kind::Syscall => "syscall",
            Kind::Break => "break",
            Kind::Sync => "sync",
            Kind::NoEffect(NoEffect::Pref) => "pref",
            Kind::NoEffect(NoEffect::Cache) => "cache",
            Kind::Ei => "ei",
            Kind::Di => "di",
            Kind::TrapR(o) => isa::trapr_name(o),
            Kind::TrapI(o) => isa::trapi_name(o),
        };
        name.to_string()
    }

    /// True for branches and jumps.
    pub fn is_branch(self) -> bool {
        matches!(
            self,
            Kind::Br2(_)
                | Kind::Br1(_)
                | Kind::Bc1(_)
                | Kind::Bc0(_)
                | Kind::J
                | Kind::Jal
                | Kind::Jr
                | Kind::Jalr
        )
    }

    /// Builds an instruction of this kind with random operands. `off` is the
    /// branch offset (in words) and `jump_index` the 26-bit `j`/`jal` index.
    pub fn build(self, rng: &mut SplitMix64, off: i16, jump_index: u32) -> Op {
        let (rd, rs, rt) = (reg(rng), reg(rng), reg(rng));
        match self {
            Kind::Alu3(op) => Op::Alu3 { op, rd, rs, rt },
            Kind::Shift(op) => Op::Shift {
                op,
                rd,
                rt,
                sa: rng.below(32) as u8,
            },
            Kind::ShiftV(op) => Op::ShiftV { op, rd, rt, rs },
            Kind::AluImm(op) => Op::AluImm {
                op,
                rt,
                rs,
                imm: imm16(rng),
            },
            Kind::Lui => Op::Lui {
                rt,
                imm: imm16(rng),
            },
            Kind::Mul(op) => Op::Mul { op, rd, rs, rt },
            Kind::Div(op) => Op::Div { op, rs, rt },
            Kind::Mfhi => Op::Mfhi { rd },
            Kind::Mflo => Op::Mflo { rd },
            Kind::Mthi => Op::Mthi { rs },
            Kind::Mtlo => Op::Mtlo { rs },
            // rd 25 is the performance counters' encoding (D95).
            Kind::Mfc0 => Op::Mfc0 { rt, rd: not25(rd) },
            Kind::Mtc0 => Op::Mtc0 { rt, rd: not25(rd) },
            Kind::Mfps => Op::Mfps { rt, reg: preg(rng) },
            Kind::Mtps => Op::Mtps { rt, reg: preg(rng) },
            Kind::Mfpc => Op::Mfpc { rt, reg: preg(rng) },
            Kind::Mtpc => Op::Mtpc { rt, reg: preg(rng) },
            Kind::Mfc1 => Op::Mfc1 { rt, fs: rd },
            Kind::Mtc1 => Op::Mtc1 { rt, fs: rd },
            // FPU register fields: mostly a small set (data dependencies and
            // equal operands), sometimes any.
            Kind::Cfc1 => Op::Cfc1 {
                rt,
                fs: [0, 31, 31, 1, rng.below(32) as u8][rng.below(5) as usize],
            },
            Kind::Ctc1 => Op::Ctc1 {
                rt,
                fs: [0, 31, 31, 1, rng.below(32) as u8][rng.below(5) as usize],
            },
            Kind::Fpu(op) => isa::fpu_op(op, freg(rng), freg(rng), freg(rng)),
            Kind::Vu(op, src, acc) => {
                let dest = if op == VuArith::Op {
                    isa::VU_DEST_XYZ
                } else {
                    rng.below(16) as u8
                };
                isa::vu_op(op, src, acc, dest, vfreg(rng), vfreg(rng), vfreg(rng))
            }
            Kind::VuUn(op) => {
                let dest = rng.below(16) as u8;
                isa::vu_un(op, dest, vfreg(rng), vfreg(rng))
            }
            Kind::VuClip => Op::VuClip {
                fs: vfreg(rng),
                ft: vfreg(rng),
            },
            Kind::VuDiv(op) => isa::vu_div(
                op,
                vfreg(rng),
                rng.below(4) as u8,
                vfreg(rng),
                rng.below(4) as u8,
            ),
            Kind::VuNop(waitq) => Op::VuNop { waitq },
            Kind::VuMtir => Op::VuMtir {
                it: vireg(rng),
                fs: vfreg(rng),
                fsf: rng.below(4) as u8,
            },
            Kind::VuMfir => Op::VuMfir {
                dest: rng.below(16) as u8,
                ft: vfreg(rng),
                is: vireg(rng),
            },
            Kind::VuMem(op) => Op::VuMem {
                op,
                dest: rng.below(16) as u8,
                vf: if matches!(op, isa::VuMemOp::Ilwr | isa::VuMemOp::Iswr) {
                    vireg(rng)
                } else {
                    vfreg(rng)
                },
                vi: vireg(rng),
            },
            Kind::VuR(op) => {
                let init = matches!(op, isa::VuROp::Init | isa::VuROp::Xor);
                Op::VuR {
                    op,
                    dest: if init { 0 } else { rng.below(16) as u8 },
                    ft: if init { 0 } else { vfreg(rng) },
                    fs: if init { vfreg(rng) } else { 0 },
                    fsf: if init { rng.below(4) as u8 } else { 0 },
                }
            }
            Kind::VuIalu(op) => isa::vu_ialu(op, vireg(rng), vireg(rng), vireg(rng)),
            Kind::VuIaddi => Op::VuIaddi {
                it: vireg(rng),
                is: vireg(rng),
                imm: (rng.below(32) as i8) - 16,
            },
            Kind::VuCallms => Op::VuCallms {
                imm: rng.below(1 << 15) as u16,
            },
            Kind::VuCallmsr => Op::VuCallmsr,
            // Control registers: mostly the defined ones (0..=22), sometimes
            // an undefined one (23..=30). Never 31 here: it traps (tested by
            // hand).
            Kind::Cfc2 => Op::Cfc2 {
                rt,
                rd: ctrl2_reg(rng),
                il: rng.below(2) == 1,
            },
            Kind::Ctc2 => Op::Ctc2 {
                rt,
                rd: ctrl2_reg(rng),
                il: rng.below(2) == 1,
            },
            Kind::Bc1(op) => Op::Bc1 { op, off },
            Kind::Bc0(op) => Op::Bc0 { op, off },
            Kind::Mfhi1 => Op::Mfhi1 { rd },
            Kind::Mflo1 => Op::Mflo1 { rd },
            Kind::Mthi1 => Op::Mthi1 { rs },
            Kind::Mtlo1 => Op::Mtlo1 { rs },
            Kind::Pmfhl(fmt) => Op::Pmfhl { rd, fmt },
            Kind::Pmthl => Op::Pmthl { rs },
            Kind::Mmi(op) => Op::Mmi { op, rd, rs, rt },
            Kind::Plzcw => Op::Plzcw { rd, rs },
            Kind::Pperm(op) => Op::Pperm { op, rd, rs, rt },
            Kind::Pshift(op) => Op::Pshift {
                op,
                rd,
                rt,
                sa: rng.below(32) as u8,
            },
            Kind::Philo(op) => Op::Philo { op, rd, rs, rt },
            Kind::Qfsrv => Op::Qfsrv { rd, rs, rt },
            Kind::Mfsa => Op::Mfsa { rd },
            Kind::Mtsa => Op::Mtsa { rs },
            Kind::Mtsab => Op::Mtsab {
                rs,
                imm: imm16(rng),
            },
            Kind::Mtsah => Op::Mtsah {
                rs,
                imm: imm16(rng),
            },
            Kind::Qmfc2 => Op::Qmfc2 {
                rt,
                fd: rd,
                il: rng.below(2) == 1,
            },
            Kind::Qmtc2 => Op::Qmtc2 {
                rt,
                fd: rd,
                il: rng.below(2) == 1,
            },
            Kind::Mem(op) => Op::Mem {
                op,
                rt,
                base: rs,
                imm: mem_imm(rng),
            },
            Kind::Br2(op) => Op::Br2 { op, rs, rt, off },
            Kind::Br1(op) => Op::Br1 { op, rs, off },
            Kind::J => Op::J {
                link: false,
                index: jump_index,
            },
            Kind::Jal => Op::J {
                link: true,
                index: jump_index,
            },
            Kind::Jr => Op::Jr { rs },
            Kind::Jalr => Op::Jalr { rd, rs },
            Kind::Syscall => Op::Syscall {
                code: rng.below(1 << 20) as u32,
            },
            Kind::Break => Op::Break {
                code: rng.below(1 << 20) as u32,
            },
            Kind::Sync => Op::Sync {
                stype: if rng.below(2) == 0 { 0 } else { 0x10 },
            },
            Kind::NoEffect(op) => Op::NoEffect {
                op,
                rt: rng.below(32) as u8,
                base: rs,
                imm: mem_imm(rng),
            },
            Kind::Ei => Op::Ei,
            Kind::Di => Op::Di,
            Kind::TrapR(op) => Op::TrapR {
                op,
                rs,
                rt,
                code: rng.below(1 << 10) as u16,
            },
            Kind::TrapI(op) => Op::TrapI {
                op,
                rs,
                imm: imm16(rng) as i16,
            },
        }
    }
}

/// Small register set (more data dependencies): zero, v0, a0, a1, t0, ra.
const SMALL_REGS: [u8; 6] = [0, 2, 4, 5, 8, 31];

fn reg(r: &mut SplitMix64) -> u8 {
    if r.below(5) == 0 {
        r.below(32) as u8
    } else {
        SMALL_REGS[r.below(SMALL_REGS.len() as u64) as usize]
    }
}

fn not25(rd: u8) -> u8 {
    if rd == 25 {
        24
    } else {
        rd
    }
}

/// A performance register number: mostly 0 (MTPS ignores the others), 1, any.
fn preg(r: &mut SplitMix64) -> u8 {
    match r.below(4) {
        0 | 1 => 0,
        2 => 1,
        _ => r.below(32) as u8,
    }
}

/// A vector register: vf0 about one time in eight, else mostly a few low
/// registers so operands collide often.
fn vfreg(r: &mut SplitMix64) -> u8 {
    match r.below(8) {
        0 => 0,
        1 => r.below(32) as u8,
        _ => 1 + r.below(4) as u8,
    }
}

/// A VU0 integer register: vi0 about one time in eight, mostly vi1..vi4.
fn vireg(r: &mut SplitMix64) -> u8 {
    match r.below(8) {
        0 => 0,
        1 => r.below(16) as u8,
        _ => 1 + r.below(4) as u8,
    }
}

/// CFC2/CTC2 control register number (never 31).
fn ctrl2_reg(r: &mut SplitMix64) -> u8 {
    if r.below(8) == 0 {
        23 + r.below(8) as u8
    } else {
        r.below(23) as u8
    }
}

fn freg(r: &mut SplitMix64) -> u8 {
    if r.below(4) == 0 {
        r.below(32) as u8
    } else {
        r.below(4) as u8
    }
}

fn imm16(r: &mut SplitMix64) -> u16 {
    r.interesting(0xffff) as u16
}

/// Memory offsets: mostly multiples of 8 (aligned if the base is), sometimes any.
fn mem_imm(r: &mut SplitMix64) -> i16 {
    if r.below(2) == 0 {
        (r.next_u64() as i16) & !7
    } else {
        imm16(r) as i16
    }
}

/// Weighted category choice; every kind is reachable.
fn pick_kind(rng: &mut SplitMix64, kinds: &[Kind]) -> Kind {
    let in_cat = |rng: &mut SplitMix64, f: &dyn Fn(&Kind) -> bool| -> Kind {
        let c: Vec<Kind> = kinds.iter().copied().filter(|k| f(k)).collect();
        c[rng.below(c.len() as u64) as usize]
    };
    let trapping_alu = |k: &Kind| {
        matches!(
            k,
            Kind::Alu3(Alu3::Add | Alu3::Sub | Alu3::Dadd | Alu3::Dsub)
                | Kind::AluImm(AluImm::Addi | AluImm::Daddi)
        )
    };
    match rng.below(100) {
        0..=34 => in_cat(rng, &|k| {
            matches!(
                k,
                Kind::Alu3(_) | Kind::Shift(_) | Kind::ShiftV(_) | Kind::AluImm(_) | Kind::Lui
            ) && !trapping_alu(k)
        }),
        35..=38 => in_cat(rng, &trapping_alu),
        39..=56 => in_cat(rng, &|k| matches!(k, Kind::Mem(_))),
        57..=65 => in_cat(rng, &|k| {
            matches!(
                k,
                Kind::Mul(_)
                    | Kind::Div(_)
                    | Kind::Mfhi
                    | Kind::Mflo
                    | Kind::Mthi
                    | Kind::Mtlo
                    | Kind::Mfc0
                    | Kind::Mtc0
                    | Kind::Mfps
                    | Kind::Mtps
                    | Kind::Mfpc
                    | Kind::Mtpc
                    | Kind::Mfc1
                    | Kind::Mtc1
                    | Kind::Cfc1
                    | Kind::Ctc1
                    | Kind::Qmfc2
                    | Kind::Qmtc2
                    | Kind::Mfhi1
                    | Kind::Mflo1
                    | Kind::Mthi1
                    | Kind::Mtlo1
                    | Kind::Pmfhl(_)
                    | Kind::Pmthl
                    | Kind::Mmi(_)
                    | Kind::Plzcw
                    | Kind::Pperm(_)
                    | Kind::Pshift(_)
                    | Kind::Philo(_)
                    | Kind::Qfsrv
                    | Kind::Mfsa
                    | Kind::Mtsa
                    | Kind::Mtsab
                    | Kind::Mtsah
            )
        }),
        66..=83 => in_cat(rng, &|k| {
            matches!(k, Kind::Br1(_) | Kind::Br2(_) | Kind::Bc1(_) | Kind::Bc0(_))
        }),
        84..=88 => in_cat(rng, &|k| {
            matches!(k, Kind::J | Kind::Jal | Kind::Jr | Kind::Jalr)
        }),
        89..=91 => in_cat(rng, &|k| matches!(k, Kind::TrapR(_) | Kind::TrapI(_))),
        92 => in_cat(rng, &|k| {
            matches!(
                k,
                Kind::Syscall | Kind::Break | Kind::Sync | Kind::NoEffect(_) | Kind::Ei | Kind::Di
            )
        }),
        // FPU arithmetic, compares and the C-bit branches.
        93..=96 => in_cat(rng, &|k| {
            matches!(
                k,
                Kind::Fpu(_)
                    | Kind::Vu(..)
                    | Kind::VuUn(_)
                    | Kind::VuClip
                    | Kind::VuDiv(_)
                    | Kind::VuNop(_)
                    | Kind::VuMtir
                    | Kind::VuMfir
                    | Kind::VuMem(_)
                    | Kind::VuR(_)
                    | Kind::VuIalu(_)
                    | Kind::VuIaddi
                    | Kind::VuCallms
                    | Kind::VuCallmsr
                    | Kind::Cfc2
                    | Kind::Ctc2
                    | Kind::Bc1(_)
            )
        }),
        // Uniform over all kinds.
        _ => kinds[rng.below(kinds.len() as u64) as usize],
    }
}

/// A reserved word (opcode 0x13 = COP3, which the EE does not have).
fn reserved_word(rng: &mut SplitMix64) -> u32 {
    let w = (0x13 << 26) | rng.below(1 << 26) as u32;
    debug_assert!(matches!(isa::decode(w), Op::Reserved(_)));
    w
}

/// Generates `n` (>= 1) instruction words placed at `start`.
fn random_code(rng: &mut SplitMix64, kinds: &[Kind], start: u32, n: usize) -> Vec<u32> {
    let mut code: Vec<u32> = Vec::with_capacity(n + 2);
    while code.len() < n {
        let i = code.len();
        // Occasionally: a reserved word.
        if rng.below(100) == 0 {
            code.push(reserved_word(rng));
            continue;
        }
        let kind = pick_kind(rng, kinds);
        // Forward within the program (target index i+1..=n), or far away (exit).
        let off = if rng.below(8) == 0 {
            (1000 + rng.below(1000)) as i16
        } else {
            rng.below((n - i) as u64) as i16
        };
        let jump_index = if rng.below(3) == 0 {
            rng.below(1 << 26) as u32 // almost surely outside the program
        } else {
            let t = start.wrapping_add(4 * (i as u32 + 1 + rng.below((n - i) as u64) as u32));
            (t >> 2) & 0x03FF_FFFF
        };
        let op = kind.build(rng, off, jump_index);
        // Make roughly half of the memory accesses use an 8-aligned base.
        if let Op::Mem { base, .. } = op {
            if base != 0 && rng.below(2) == 0 && code.len() + 1 < n {
                let src = reg(rng);
                code.push(encode(&Op::AluImm {
                    op: AluImm::Andi,
                    rt: base,
                    rs: src,
                    imm: 0xFFF8,
                }));
            }
        }
        code.push(encode(&op));
    }
    // Often end with an indirect jump, so the last branch's delay slot
    // exists. Through t9, not ra: `ra` often holds a link address inside the
    // program (`bltzal` not taken), and `jr ra` would then loop forever.
    if rng.below(4) != 0 {
        code.push(encode(&Op::Jr { rs: 25 }));
        code.push(0);
    }
    code
}

/// Base address of generated images (plus a random 4-aligned offset).
pub const IMAGE_BASE: u32 = 0x0010_0000;

/// Builds a code image from instruction words at `base` with extra function
/// entries (symbols) at `entries`.
pub fn image_from_words(base: u32, words: &[u32], entries: &[u32]) -> CodeImage {
    CodeImage {
        arch: ARCH_NAME.into(),
        format: "fuzz".into(),
        entry: base as u64,
        segments: vec![Segment {
            name: "code".into(),
            addr: base as u64,
            bytes: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
            executable: true,
        }],
        symbols: entries
            .iter()
            .enumerate()
            .map(|(i, &a)| Symbol {
                addr: a as u64,
                name: format!("f{i}"),
            })
            .collect(),
        strings: vec![],
    }
}

/// [`image_from_words`] for decoded instructions.
pub fn image_from_ops(base: u32, ops: &[Op], entries: &[u32]) -> CodeImage {
    let words: Vec<u32> = ops.iter().map(encode).collect();
    image_from_words(base, &words, entries)
}

/// Generates a random image with one program of about `n` instructions.
pub fn random_image(rng: &mut SplitMix64, n: usize) -> CodeImage {
    random_multi_image(rng, 1, n)
}

/// Generates `k` independent random programs of about `n` instructions laid
/// out back to back, each starting at a symbol (= function entry), plus a few
/// random extra symbols. One image with many functions means one C compile
/// for many functions in tests.
pub fn random_multi_image(rng: &mut SplitMix64, k: usize, n: usize) -> CodeImage {
    let kinds = all_kinds();
    let base = IMAGE_BASE + 4 * rng.below(64) as u32;
    let mut code: Vec<u32> = Vec::new();
    let mut entries = Vec::new();
    for j in 0..k.max(1) {
        let at = base + 4 * code.len() as u32;
        if j > 0 {
            entries.push(at);
        }
        code.extend(random_code(rng, &kinds, at, n.max(1)));
    }
    for _ in 0..rng.below(3) {
        entries.push(base + 4 * rng.below(code.len() as u64) as u32);
    }
    image_from_words(base, &code, &entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_are_complete_and_distinct() {
        let k = all_kinds();
        assert_eq!(k.len(), 386);
        let mut names: Vec<String> = k.iter().map(|k| k.mnemonic()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 386);
        // Built instructions decode back to the same kind's mnemonic.
        let mut rng = SplitMix64::new(5);
        for kind in k {
            let op = kind.build(&mut rng, 1, 0x100);
            assert_eq!(isa::decode(encode(&op)), op, "{kind:?}");
            assert!(!matches!(op, Op::Reserved(_)));
            assert_eq!(op.is_branch(), kind.is_branch());
        }
    }

    #[test]
    fn generator_reaches_every_kind() {
        let kinds = all_kinds();
        let mut seen = vec![false; kinds.len()];
        let mut rng = SplitMix64::new(9);
        for _ in 0..40_000 {
            let k = pick_kind(&mut rng, &kinds);
            seen[kinds.iter().position(|x| *x == k).unwrap()] = true;
        }
        let missed: Vec<_> = kinds.iter().zip(&seen).filter(|(_, &s)| !s).collect();
        assert!(missed.is_empty(), "{missed:?}");
    }
}
